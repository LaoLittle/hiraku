//! Shared CPU texture & `.texture.hson` descriptor decoder for editor previews.
//!
//! Resolves both raw raster images (`.png`, `.jpg`, `.jpeg`, `.uastc.ktx2`) and
//! `.texture.hson` descriptors — including single-image descriptors, atlas-region
//! descriptors (`regions`), and multi-layer differential composite textures (`layers` with
//! `offset`, `rect`, `blend: "normal" | "replace" | "multiply" | "add"`, `opacity`, `color`,
//! `textureType`, `colorSpace`) — matching `hiraku_engine::texture::composite` 1:1.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::BuildHasher;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use bevy::{
    prelude::*,
    render::render_resource::{TextureDimension, TextureFormat},
};
use hiraku_engine::{
    VfsOverlay,
    authoring::{
        PreviewColorSpace, PreviewTextureType, TexturePreviewSpec,
        is_texture_hson_str as engine_is_texture_hson_str, normalize_virtual_asset_path,
        resolve_composite_layer_virtual_path, validate_texture_image_reference,
    },
};
use hiraku_script::hson;
use serde::Deserialize;

/// Maximum allowed single-axis pixel dimension for decoded/composited preview textures.
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;
/// Maximum allowed pixel count for any single decoded image or composite canvas (`8192 * 8192`).
pub const MAX_IMAGE_PIXELS: u64 = 67_108_864;
/// Maximum allowed RGBA8 byte size for any single decoded image or composite canvas (`256 MiB`).
pub const MAX_IMAGE_RGBA_BYTES: usize = 256 * 1024 * 1024;
/// Maximum encoded byte length permitted for a single raster asset read from disk or overlay (`128 MiB`).
pub const MAX_ENCODED_IMAGE_BYTES: usize = 128 * 1024 * 1024;
/// Maximum byte length permitted for a `.texture.hson` descriptor text file (`4 MiB`).
pub const MAX_DESCRIPTOR_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of layers permitted inside a single `.texture.hson` composite descriptor.
pub const MAX_COMPOSITE_LAYERS: usize = 128;
/// Maximum deterministic per-request composite budget across canvas + unique layers (`256 MiB`).
pub const MAX_REQUEST_DECODED_BYTES: usize = 256 * 1024 * 1024;
/// Maximum memory budget passed to `image::Limits` before decoding raster payloads.
pub const MAX_DECODER_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
/// Default entry cap for [`DecodedImageCache`].
pub const DEFAULT_CACHE_MAX_ENTRIES: usize = 64;
/// Default byte cap for [`DecodedImageCache`] (`128 MiB`).
pub const DEFAULT_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;

/// Raster file extensions supported by the editor decoder (in addition to `.uastc.ktx2`).
pub const SUPPORTED_RASTER_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg"];

/// Authoritative texture color-metadata precedence shared across Character Preview and UI Editor.
///
/// Matches runtime `hiraku_engine::texture::artwork::TextureMetadata::canonical`:
/// catalog/descriptor metadata (`catalog_type`, `catalog_space`) takes precedence over any
/// default raw-file assumption, and `PreviewTextureType::Data` is always `PreviewColorSpace::Linear`.
pub fn resolve_authoritative_color_metadata(
    catalog_type: PreviewTextureType,
    catalog_space: PreviewColorSpace,
) -> (PreviewTextureType, PreviewColorSpace) {
    let color_space = if catalog_type == PreviewTextureType::Data {
        PreviewColorSpace::Linear
    } else {
        catalog_space
    };
    (catalog_type, color_space)
}

/// CPU-decoded straight-alpha RGBA8 image buffer used by editor preview compositors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedRgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub texture_type: PreviewTextureType,
    pub color_space: PreviewColorSpace,
}

impl DecodedRgbaImage {
    /// Returns a copy carrying the supplied authoritative texture color metadata using the
    /// shared precedence policy ([`resolve_authoritative_color_metadata`]).
    pub fn with_color_metadata(
        mut self,
        texture_type: PreviewTextureType,
        color_space: PreviewColorSpace,
    ) -> Self {
        let (effective_type, effective_space) =
            resolve_authoritative_color_metadata(texture_type, color_space);
        self.texture_type = effective_type;
        self.color_space = effective_space;
        self
    }

    /// Returns the matching Bevy GPU texture format (`Rgba8UnormSrgb` vs `Rgba8Unorm`).
    pub fn bevy_texture_format(&self) -> TextureFormat {
        match self.color_space {
            PreviewColorSpace::Srgb => TextureFormat::Rgba8UnormSrgb,
            PreviewColorSpace::Linear => TextureFormat::Rgba8Unorm,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CompositeBlendMode {
    /// Standard straight-alpha Porter-Duff source-over compositing.
    #[default]
    Normal,
    /// Multiplies source and destination RGB channels weighted by source alpha.
    Multiply,
    /// Coverage-aware premultiplied addition onto destination RGB.
    Add,
    /// Overwrites destination RGBA directly with the tinted source pixel.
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

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum DescriptorTextureType {
    #[default]
    Color,
    Mask,
    Data,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum DescriptorColorSpace {
    Srgb,
    Linear,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextureDescriptorFile {
    #[serde(default)]
    texture_type: DescriptorTextureType,
    #[serde(default)]
    color_space: Option<DescriptorColorSpace>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    size: Option<[u32; 2]>,
    #[serde(default)]
    layers: Option<Vec<CompositeLayerFile>>,
}

impl TextureDescriptorFile {
    fn canonical_color_metadata(&self) -> (PreviewTextureType, PreviewColorSpace) {
        let texture_type = match self.texture_type {
            DescriptorTextureType::Color => PreviewTextureType::Color,
            DescriptorTextureType::Mask => PreviewTextureType::Mask,
            DescriptorTextureType::Data => PreviewTextureType::Data,
        };
        let color_space = if texture_type == PreviewTextureType::Data {
            PreviewColorSpace::Linear
        } else {
            match self.color_space {
                Some(DescriptorColorSpace::Srgb) => PreviewColorSpace::Srgb,
                Some(DescriptorColorSpace::Linear) => PreviewColorSpace::Linear,
                None => {
                    if texture_type == PreviewTextureType::Color {
                        PreviewColorSpace::Srgb
                    } else {
                        PreviewColorSpace::Linear
                    }
                }
            }
        };
        (texture_type, color_space)
    }
}

/// Returns true when `path` refers to a Hiraku `.texture.hson` descriptor file.
pub fn is_texture_hson_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_texture_hson_str)
}

/// Returns true when a virtual or file path string refers to a `.texture.hson` descriptor
/// (ignoring any `#label` suffix, matching runtime `composite::is_texture_hson_str` 1:1).
pub fn is_texture_hson_str(path: &str) -> bool {
    engine_is_texture_hson_str(path)
}

/// Checked byte-length computation for an RGBA8 image buffer enforcing dimension, pixel,
/// and byte budgets before any allocation occurs.
pub fn checked_rgba_byte_len(width: u32, height: u32) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err(format!("image dimensions {width}x{height} must be non-zero"));
    }
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(format!(
            "image dimensions {width}x{height} exceed maximum {MAX_IMAGE_DIMENSION}"
        ));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| format!("image pixel count overflow for {width}x{height}"))?;
    if pixels > MAX_IMAGE_PIXELS {
        return Err(format!(
            "image dimensions {width}x{height} ({pixels} px) exceed maximum pixel budget ({MAX_IMAGE_PIXELS} px)"
        ));
    }
    let bytes = usize::try_from(pixels)
        .ok()
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| format!("image byte size overflow for {width}x{height}"))?;
    if bytes > MAX_IMAGE_RGBA_BYTES {
        return Err(format!(
            "image dimensions {width}x{height} ({bytes} bytes) exceed maximum byte budget ({MAX_IMAGE_RGBA_BYTES} bytes)"
        ));
    }
    Ok(bytes)
}

/// Validates an atlas sub-rectangle `[x, y, w, h]` against a source image of size `(src_w, src_h)`
/// and returns safe integer pixel crop bounds `[x0, y0, crop_w, crop_h]`.
///
/// Supports fractional Unity SpriteAtlas coordinates by taking `floor(x, y)` and `ceil(x + w, y + h)`
/// clamped to `(src_w, src_h)` with guaranteed `crop_w >= 1` and `crop_h >= 1`, while rejecting
/// non-finite, negative, non-positive-size, or out-of-bounds rectangles.
pub fn validate_atlas_rect_in_bounds(
    rect: [f32; 4],
    src_w: u32,
    src_h: u32,
    label: &str,
) -> Result<[u32; 4], String> {
    if rect.iter().any(|v| !v.is_finite() || *v < 0.0) {
        return Err(format!(
            "invalid atlas rect {rect:?} for `{label}`: coordinates must be finite and non-negative"
        ));
    }
    let [rx, ry, rw, rh] = rect;
    if rw <= 0.0 || rh <= 0.0 {
        return Err(format!(
            "invalid atlas rect {rect:?} for `{label}`: width and height must be positive"
        ));
    }
    if src_w == 0 || src_h == 0 {
        return Err(format!(
            "atlas rect {rect:?} for `{label}` exceeds source image {src_w}x{src_h}"
        ));
    }
    const BOUND_EPS: f64 = 1e-3;
    let x_f = f64::from(rx);
    let y_f = f64::from(ry);
    let end_x_f = x_f + f64::from(rw);
    let end_y_f = y_f + f64::from(rh);
    let src_w_f = f64::from(src_w);
    let src_h_f = f64::from(src_h);
    if !end_x_f.is_finite()
        || !end_y_f.is_finite()
        || x_f >= src_w_f
        || y_f >= src_h_f
        || end_x_f > src_w_f + BOUND_EPS
        || end_y_f > src_h_f + BOUND_EPS
    {
        return Err(format!(
            "atlas rect {rect:?} for `{label}` exceeds source image {src_w}x{src_h}"
        ));
    }
    let x0 = (x_f.floor() as u64).min(u64::from(src_w - 1)) as u32;
    let y0 = (y_f.floor() as u64).min(u64::from(src_h - 1)) as u32;
    let x1 = ((end_x_f - BOUND_EPS).max(0.0).ceil() as u64)
        .clamp(u64::from(x0) + 1, u64::from(src_w)) as u32;
    let y1 = ((end_y_f - BOUND_EPS).max(0.0).ceil() as u64)
        .clamp(u64::from(y0) + 1, u64::from(src_h)) as u32;
    Ok([x0, y0, x1 - x0, y1 - y0])
}

/// Crops a decoded RGBA8 image to a validated atlas rectangle `[x, y, w, h]`.
pub fn crop_decoded_rgba(
    src: &DecodedRgbaImage,
    rect: [f32; 4],
    label: &str,
) -> Result<DecodedRgbaImage, String> {
    let expected_src = checked_rgba_byte_len(src.width, src.height)?;
    if src.rgba.len() != expected_src {
        return Err(format!(
            "source image `{label}` buffer length {} does not match {}x{}",
            src.rgba.len(),
            src.width,
            src.height
        ));
    }
    let [x, y, w, h] = validate_atlas_rect_in_bounds(rect, src.width, src.height, label)?;
    let out_bytes = checked_rgba_byte_len(w, h)?;
    let mut rgba = vec![0u8; out_bytes];
    let src_stride = (src.width as usize) * 4;
    let dst_stride = (w as usize) * 4;
    for row in 0..(h as usize) {
        let sy = (y as usize) + row;
        let src_start = sy * src_stride + (x as usize) * 4;
        let dst_start = row * dst_stride;
        rgba[dst_start..dst_start + dst_stride]
            .copy_from_slice(&src.rgba[src_start..src_start + dst_stride]);
    }
    Ok(DecodedRgbaImage {
        width: w,
        height: h,
        rgba,
        texture_type: src.texture_type,
        color_space: src.color_space,
    })
}

pub(crate) fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *slot = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

#[inline]
pub(crate) fn srgb_to_linear_f32(srgb: f32) -> f32 {
    let c = srgb.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub(crate) fn linear_to_srgb_f32(linear: f32) -> f32 {
    let x = linear.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub(crate) fn linear_to_srgb_u8(linear: f32) -> u8 {
    float_to_u8(linear_to_srgb_f32(linear))
}

#[inline]
fn float_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Converts a single source row `sy` into premultiplied linear/working space and applies the
/// horizontal separable filter into `out_horiz` (length `dw`), using only `O(src_w + dst_w)` scratch.
#[allow(clippy::too_many_arguments)]
fn filter_source_row_horizontal(
    src_rgba: &[u8],
    src_w: usize,
    sy: usize,
    is_srgb: bool,
    lut: &[f32; 256],
    x_taps: &[Vec<(usize, f32)>],
    row_premul: &mut [[f32; 4]],
    out_horiz: &mut [[f32; 4]],
) {
    let row_byte_start = sy * src_w * 4;
    for sx in 0..src_w {
        let o = row_byte_start + sx * 4;
        let a = f32::from(src_rgba[o + 3]) / 255.0;
        if a <= 0.0 {
            row_premul[sx] = [0.0; 4];
            continue;
        }
        let (r, g, b) = if is_srgb {
            (
                lut[src_rgba[o] as usize],
                lut[src_rgba[o + 1] as usize],
                lut[src_rgba[o + 2] as usize],
            )
        } else {
            (
                f32::from(src_rgba[o]) / 255.0,
                f32::from(src_rgba[o + 1]) / 255.0,
                f32::from(src_rgba[o + 2]) / 255.0,
            )
        };
        row_premul[sx] = [r * a, g * a, b * a, a];
    }

    for (x, weights) in x_taps.iter().enumerate() {
        let mut acc = [0.0f32; 4];
        for &(sx, w) in weights {
            let p = row_premul[sx];
            acc[0] += p[0] * w;
            acc[1] += p[1] * w;
            acc[2] += p[2] * w;
            acc[3] += p[3] * w;
        }
        out_horiz[x] = acc;
    }
}

#[inline]
fn encode_unpremul_pixel(acc: [f32; 4], is_srgb: bool, dst: &mut [u8]) {
    let a = acc[3].clamp(0.0, 1.0);
    if a <= 1e-6 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
    } else {
        let inv_a = 1.0 / a;
        let r = (acc[0] * inv_a).clamp(0.0, 1.0);
        let g = (acc[1] * inv_a).clamp(0.0, 1.0);
        let b = (acc[2] * inv_a).clamp(0.0, 1.0);
        if is_srgb {
            dst[0] = linear_to_srgb_u8(r);
            dst[1] = linear_to_srgb_u8(g);
            dst[2] = linear_to_srgb_u8(b);
        } else {
            dst[0] = float_to_u8(r);
            dst[1] = float_to_u8(g);
            dst[2] = float_to_u8(b);
        }
        dst[3] = float_to_u8(a);
    }
}

/// Resizes a straight-alpha RGBA8 image using a streaming row-band separable premultiplied-linear
/// triangle filter, avoiding dark transparent-edge fringes, gamma-incorrect darkening, AND
/// full-image `f32` scratch allocations (peak scratch is `O(src_w + dst_w * min(kernel_rows, 64))`).
///
/// Preserves `src.texture_type` and `src.color_space`: sRGB inputs are decoded to linear before
/// premultiplication and re-encoded to sRGB after unpremultiplication; linear inputs remain linear.
pub fn resize_rgba_premultiplied_linear(
    src: &DecodedRgbaImage,
    dst_w: u32,
    dst_h: u32,
) -> Result<DecodedRgbaImage, String> {
    let expected_src = checked_rgba_byte_len(src.width, src.height)?;
    if src.rgba.len() != expected_src {
        return Err(format!(
            "resize source buffer length {} does not match {}x{}",
            src.rgba.len(),
            src.width,
            src.height
        ));
    }
    let out_bytes = checked_rgba_byte_len(dst_w, dst_h)?;
    if src.width == dst_w && src.height == dst_h {
        return Ok(src.clone());
    }

    let src_w = src.width as usize;
    let src_h = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    let is_srgb = src.color_space == PreviewColorSpace::Srgb;
    let lut = srgb_to_linear_lut();

    // Precompute horizontal filter taps (size O(src_w + dst_w)).
    let x_ratio = src_w as f32 / dw as f32;
    let x_support = x_ratio.max(1.0);
    let mut x_taps: Vec<Vec<(usize, f32)>> = Vec::with_capacity(dw);
    for x in 0..dw {
        let center = (x as f32 + 0.5) * x_ratio - 0.5;
        let left = (center - x_support).floor().max(0.0) as usize;
        let right = (center + x_support)
            .ceil()
            .min((src_w.saturating_sub(1)) as f32) as usize;
        let mut weights = Vec::with_capacity(right.saturating_sub(left) + 1);
        let mut sum = 0.0f32;
        for sx in left..=right {
            let w = (1.0 - ((sx as f32 - center).abs() / x_support)).max(0.0);
            if w > 0.0 {
                weights.push((sx, w));
                sum += w;
            }
        }
        if sum > 0.0 {
            let inv = 1.0 / sum;
            for (_, w) in &mut weights {
                *w *= inv;
            }
        } else {
            let nearest = center.round().clamp(0.0, (src_w - 1) as f32) as usize;
            weights.push((nearest, 1.0));
        }
        x_taps.push(weights);
    }

    // Streaming vertical pass with bounded row-band scratch (`MAX_BAND_ROWS` ring buffer when the
    // vertical filter window fits, or single-row streaming accumulator for extreme downscales).
    const MAX_BAND_ROWS: usize = 64;
    let y_ratio = src_h as f32 / dh as f32;
    let y_support = y_ratio.max(1.0);
    let window_rows = (2.0 * y_support).ceil() as usize + 3;

    let mut row_premul = vec![[0.0f32; 4]; src_w];
    let mut out = vec![0u8; out_bytes];
    let mut y_weights: Vec<(usize, f32)> = Vec::new();

    if window_rows <= MAX_BAND_ROWS {
        let band_cap = window_rows.min(src_h).max(1);
        let band_pixels = band_cap
            .checked_mul(dw)
            .ok_or_else(|| "resize row-band scratch overflow".to_string())?;
        let mut band = vec![[0.0f32; 4]; band_pixels];
        let mut band_sy: Vec<Option<usize>> = vec![None; band_cap];

        for y in 0..dh {
            let center = (y as f32 + 0.5) * y_ratio - 0.5;
            let top = (center - y_support).floor().max(0.0) as usize;
            let bottom = (center + y_support)
                .ceil()
                .min((src_h.saturating_sub(1)) as f32) as usize;
            y_weights.clear();
            let mut sum = 0.0f32;
            for sy in top..=bottom {
                let w = (1.0 - ((sy as f32 - center).abs() / y_support)).max(0.0);
                if w > 0.0 {
                    y_weights.push((sy, w));
                    sum += w;
                }
            }
            if sum > 0.0 {
                let inv = 1.0 / sum;
                for (_, w) in &mut y_weights {
                    *w *= inv;
                }
            } else {
                let nearest = center.round().clamp(0.0, (src_h - 1) as f32) as usize;
                y_weights.push((nearest, 1.0));
            }

            // Ensure every source row referenced by this output row is populated in the ring band.
            for &(sy, _) in &y_weights {
                let slot = sy % band_cap;
                if band_sy[slot] != Some(sy) {
                    let row_slice = &mut band[slot * dw..(slot + 1) * dw];
                    filter_source_row_horizontal(
                        &src.rgba,
                        src_w,
                        sy,
                        is_srgb,
                        lut,
                        &x_taps,
                        &mut row_premul,
                        row_slice,
                    );
                    band_sy[slot] = Some(sy);
                }
            }

            let dst_row = y * dw;
            for x in 0..dw {
                let mut acc = [0.0f32; 4];
                for &(sy, w) in &y_weights {
                    let slot = sy % band_cap;
                    let p = band[slot * dw + x];
                    acc[0] += p[0] * w;
                    acc[1] += p[1] * w;
                    acc[2] += p[2] * w;
                    acc[3] += p[3] * w;
                }
                let o = (dst_row + x) * 4;
                encode_unpremul_pixel(acc, is_srgb, &mut out[o..o + 4]);
            }
        }
    } else {
        // Extreme vertical downscale: stream one source row at a time into `horiz_row` and
        // accumulate directly into `acc_row`, keeping scratch strictly O(src_w + dst_w).
        let mut horiz_row = vec![[0.0f32; 4]; dw];
        let mut acc_row = vec![[0.0f32; 4]; dw];

        for y in 0..dh {
            let center = (y as f32 + 0.5) * y_ratio - 0.5;
            let top = (center - y_support).floor().max(0.0) as usize;
            let bottom = (center + y_support)
                .ceil()
                .min((src_h.saturating_sub(1)) as f32) as usize;
            y_weights.clear();
            let mut sum = 0.0f32;
            for sy in top..=bottom {
                let w = (1.0 - ((sy as f32 - center).abs() / y_support)).max(0.0);
                if w > 0.0 {
                    y_weights.push((sy, w));
                    sum += w;
                }
            }
            if sum > 0.0 {
                let inv = 1.0 / sum;
                for (_, w) in &mut y_weights {
                    *w *= inv;
                }
            } else {
                let nearest = center.round().clamp(0.0, (src_h - 1) as f32) as usize;
                y_weights.push((nearest, 1.0));
            }

            acc_row.fill([0.0; 4]);
            for &(sy, w) in &y_weights {
                filter_source_row_horizontal(
                    &src.rgba,
                    src_w,
                    sy,
                    is_srgb,
                    lut,
                    &x_taps,
                    &mut row_premul,
                    &mut horiz_row,
                );
                for x in 0..dw {
                    let p = horiz_row[x];
                    acc_row[x][0] += p[0] * w;
                    acc_row[x][1] += p[1] * w;
                    acc_row[x][2] += p[2] * w;
                    acc_row[x][3] += p[3] * w;
                }
            }

            let dst_row = y * dw;
            for (x, &acc) in acc_row.iter().enumerate() {
                let o = (dst_row + x) * 4;
                encode_unpremul_pixel(acc, is_srgb, &mut out[o..o + 4]);
            }
        }
    }

    Ok(DecodedRgbaImage {
        width: dst_w,
        height: dst_h,
        rgba: out,
        texture_type: src.texture_type,
        color_space: src.color_space,
    })
}

fn validate_composite_definition(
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
        checked_rgba_byte_len(w, h)?;
    }
    for (index, layer) in layers.iter().enumerate() {
        let trimmed = layer.image.trim();
        validate_texture_image_reference(trimmed, None)
            .map_err(|msg| format!("composite layer {index}: {msg}"))?;
        let _ = classify_raster_format(trimmed)
            .map_err(|msg| format!("composite layer {index} (`{trimmed}`): {msg}"))?;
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

fn validate_layer_source_rect(
    layer: &CompositeLayerFile,
    src_w: u32,
    src_h: u32,
) -> Result<(u32, u32, u32, u32), String> {
    match layer.rect {
        Some([x, y, w, h]) => {
            if w == 0 || h == 0 {
                return Err(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] has zero dimensions",
                    layer.image
                ));
            }
            let x_end = x.checked_add(w).ok_or_else(|| {
                format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] overflows u32 bounds",
                    layer.image
                )
            })?;
            let y_end = y.checked_add(h).ok_or_else(|| {
                format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] overflows u32 bounds",
                    layer.image
                )
            })?;
            if x_end > src_w || y_end > src_h {
                return Err(format!(
                    "composite layer `{}` rect [{x}, {y}, {w}, {h}] exceeds source image {src_w}x{src_h}",
                    layer.image
                ));
            }
            Ok((x, y, w, h))
        }
        None => Ok((0, 0, src_w, src_h)),
    }
}

/// Lightweight file freshness fingerprint used to detect same-path disk edits,
/// redirect-target edits, overlay changes, and newly created previously-missing assets.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FileStamp {
    Missing,
    DeletedInOverlay,
    OverlayBytes {
        len: usize,
        content_hash: u64,
    },
    Disk {
        path: PathBuf,
        len: u64,
        modified_secs: u64,
        modified_nanos: u32,
        #[cfg(unix)]
        ino: u64,
        #[cfg(unix)]
        ctime_secs: i64,
        #[cfg(unix)]
        ctime_nanos: i64,
    },
    Escaped,
}

/// Probes lightweight filesystem metadata for an on-disk path (file or directory).
pub fn probe_disk_file_stamp(path: &Path) -> FileStamp {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let Ok(meta) = std::fs::metadata(path) else {
            return FileStamp::Missing;
        };
        let (modified_secs, modified_nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
        #[cfg(unix)]
        let (ino, ctime_secs, ctime_nanos) = {
            use std::os::unix::fs::MetadataExt;
            (meta.ino(), meta.ctime(), meta.ctime_nsec())
        };
        FileStamp::Disk {
            path: path.to_path_buf(),
            len: meta.len(),
            modified_secs,
            modified_nanos,
            #[cfg(unix)]
            ino,
            #[cfg(unix)]
            ctime_secs,
            #[cfg(unix)]
            ctime_nanos,
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        FileStamp::Missing
    }
}

/// Probes a lightweight freshness stamp for a project's `textures/` directory so newly added
/// `.texture.hson` descriptors invalidate cached `None` lookups.
pub fn probe_textures_dir_stamp(asset_root: &Path) -> FileStamp {
    probe_disk_file_stamp(&asset_root.join("textures"))
}

/// Computes a deterministic freshness fingerprint over the project's `settings.hson`, configured
/// `texturesDir` (from `settings.hson`, defaulting to `"textures"`), all contained nested
/// subdirectories and `.texture.hson` descriptor files under `texturesDir`, and any overlay
/// `.texture.hson` overrides/redirects/deletions (T6).
pub fn probe_texture_catalog_stamp(asset_root: &Path, overlay: Option<&VfsOverlay>) -> u64 {
    let hasher = foldhash::fast::FixedState::with_seed(0x9e37_79b9_7f4a_7c15);
    let mut acc = 0x517c_c1b7_2722_0a95u64;
    let mix = |acc: &mut u64, v: u64| {
        *acc = acc.rotate_left(13) ^ v.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    };

    // 1. Track settings.hson itself so editing `texturesDir` invalidates immediately.
    let settings_stamp = probe_virtual_file_stamp("settings.hson", asset_root, overlay);
    mix(&mut acc, hasher.hash_one(&settings_stamp));

    // 2. Resolve configured `texturesDir` using exact runtime rules.
    let textures_dir =
        hiraku_engine::authoring::resolve_textures_dir_virtual_path(asset_root, overlay);
    mix(&mut acc, hasher.hash_one(textures_dir.as_str()));

    // 3. Walk contained directories and `.texture.hson` descriptors recursively on disk.
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Ok(canonical_root) = std::fs::canonicalize(asset_root) {
            let mut entries: Vec<(String, FileStamp)> = Vec::new();
            let mut visited = HashSet::new();
            collect_catalog_dir_stamps(
                &canonical_root,
                asset_root,
                &textures_dir,
                &mut visited,
                &mut entries,
            );
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            mix(&mut acc, entries.len() as u64);
            for (rel, stamp) in entries {
                mix(&mut acc, hasher.hash_one(rel.as_str()));
                mix(&mut acc, hasher.hash_one(&stamp));
            }
        }
    }

    // 4. Track overlay `.texture.hson` entries under `textures_dir`.
    if let Some(ov) = overlay
        && !ov.is_empty()
    {
        let matches_dir = |k: &str| {
            textures_dir.is_empty()
                || k == textures_dir
                || k.strip_prefix(&textures_dir)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let mut ov_keys: Vec<&String> = ov
            .files
            .keys()
            .chain(ov.redirects.keys())
            .chain(ov.deleted.iter())
            .filter(|k| k.ends_with(".texture.hson") && matches_dir(k))
            .collect();
        ov_keys.sort();
        ov_keys.dedup();
        mix(&mut acc, (ov_keys.len() as u64) ^ 0x4444_5555);
        for k in ov_keys {
            mix(&mut acc, hasher.hash_one(k.as_str()));
            let stamp = probe_virtual_file_stamp(k, asset_root, overlay);
            mix(&mut acc, hasher.hash_one(&stamp));
        }
    }

    acc
}

#[cfg(not(target_arch = "wasm32"))]
fn collect_catalog_dir_stamps(
    canonical_root: &Path,
    asset_root: &Path,
    rel_dir: &str,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, FileStamp)>,
) {
    let dir_candidate = if rel_dir.is_empty() {
        asset_root.to_path_buf()
    } else {
        asset_root.join(rel_dir)
    };
    if std::fs::symlink_metadata(&dir_candidate).is_err() {
        out.push((rel_dir.to_string(), FileStamp::Missing));
        return;
    }
    let Ok(canonical_dir) = std::fs::canonicalize(&dir_candidate) else {
        out.push((rel_dir.to_string(), FileStamp::Missing));
        return;
    };
    if !canonical_dir.starts_with(canonical_root) {
        out.push((rel_dir.to_string(), FileStamp::Escaped));
        return;
    }
    if !visited.insert(canonical_dir.clone()) {
        return;
    }
    out.push((rel_dir.to_string(), probe_disk_file_stamp(&canonical_dir)));
    let Ok(read_dir) = std::fs::read_dir(&canonical_dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_rel = if rel_dir.is_empty() {
            name
        } else {
            format!("{rel_dir}/{name}")
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            match std::fs::canonicalize(entry.path()) {
                Ok(canonical_child) if canonical_child.starts_with(canonical_root) => {
                    if let Ok(meta) = std::fs::metadata(&canonical_child) {
                        if meta.is_dir() {
                            collect_catalog_dir_stamps(
                                canonical_root,
                                asset_root,
                                &child_rel,
                                visited,
                                out,
                            );
                        } else if meta.is_file() && child_rel.ends_with(".texture.hson") {
                            out.push((child_rel, probe_disk_file_stamp(&canonical_child)));
                        }
                    }
                }
                Ok(_) => {
                    out.push((child_rel, FileStamp::Escaped));
                }
                Err(_) => {}
            }
        } else if ft.is_dir() {
            collect_catalog_dir_stamps(canonical_root, asset_root, &child_rel, visited, out);
        } else if ft.is_file() && child_rel.ends_with(".texture.hson") {
            out.push((child_rel, probe_disk_file_stamp(&entry.path())));
        }
    }
}

/// Memoized per-pass wrapper around [`probe_texture_catalog_stamp`] so callers checking multiple
/// entries (or character + lightbox state in the same update) compute the project's texture
/// catalog stamp at most once without re-walking `texturesDir` or cloning [`VfsOverlay`].
#[derive(Clone, Copy, Debug, Default)]
pub struct TextureCatalogStampMemo {
    cached: Option<u64>,
}

impl TextureCatalogStampMemo {
    pub fn new() -> Self {
        Self { cached: None }
    }

    pub fn get(&mut self, asset_root: &Path, overlay: Option<&VfsOverlay>) -> u64 {
        *self
            .cached
            .get_or_insert_with(|| probe_texture_catalog_stamp(asset_root, overlay))
    }
}

/// Collects lightweight freshness stamps for a [`TexturePreviewSpec`], including `settings.hson`
/// (so editing `texturesDir` invalidates previously-succeeded previews), its originating alias
/// `.texture.hson` descriptor (when present), and its resolved raster or composite transitive
/// layer dependencies (T6).
pub fn collect_texture_preview_dependency_stamps(
    spec: &TexturePreviewSpec,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Vec<(String, FileStamp)> {
    let mut out = collect_virtual_texture_dependency_stamps(&spec.virtual_path, asset_root, overlay);
    if let Some(desc) = spec.descriptor_path.as_deref()
        && let Ok(norm_desc) = normalize_virtual_asset_path(desc)
        && !out.iter().any(|(k, _)| k == &norm_desc)
    {
        let stamp = probe_virtual_file_stamp(&norm_desc, asset_root, overlay);
        out.push((norm_desc, stamp));
    }
    if !out.iter().any(|(k, _)| k == "settings.hson") {
        let settings_stamp = probe_virtual_file_stamp("settings.hson", asset_root, overlay);
        out.push(("settings.hson".to_string(), settings_stamp));
    }
    out
}

/// Resolves a normalized virtual key inside `asset_root` and enforces canonicalized filesystem
/// containment on native targets so symlinks inside `asset_root` cannot escape the project root.
fn resolve_contained_disk_path(asset_root: &Path, key: &str) -> Result<PathBuf, String> {
    let candidate = asset_root.join(key);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let canonical_root = std::fs::canonicalize(asset_root).map_err(|err| {
            format!(
                "failed to canonicalize asset root `{}`: {err}",
                asset_root.display()
            )
        })?;
        let canonical_path = std::fs::canonicalize(&candidate).map_err(|err| {
            format!("failed to read `{}`: {err}", candidate.display())
        })?;
        if !canonical_path.starts_with(&canonical_root) {
            return Err(format!(
                "texture path `{key}` escapes project asset root `{}` via symlink",
                asset_root.display()
            ));
        }
        Ok(canonical_path)
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(candidate)
    }
}

/// Probes the freshness stamp of a virtual asset path, honoring `VfsOverlay` overrides/redirects
/// and canonicalized asset-root containment.
pub fn probe_virtual_file_stamp(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> FileStamp {
    let Ok(key) = normalize_virtual_asset_path(virtual_path) else {
        return FileStamp::Escaped;
    };
    if let Some(ov) = overlay
        && !ov.is_empty()
    {
        if ov.deleted.contains(&key) {
            return FileStamp::DeletedInOverlay;
        }
        if let Some(bytes) = ov.files.get(&key) {
            let hasher_state = foldhash::fast::FixedState::with_seed(0x517c_c1b7_2722_0a95);
            return FileStamp::OverlayBytes {
                len: bytes.len(),
                content_hash: hasher_state.hash_one(bytes.as_slice()),
            };
        }
        if let Some(redirect) = ov.redirects.get(&key) {
            return probe_disk_file_stamp(redirect);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let candidate = asset_root.join(&key);
        if std::fs::symlink_metadata(&candidate).is_err() {
            return FileStamp::Missing;
        }
        match resolve_contained_disk_path(asset_root, &key) {
            Ok(canonical_path) => probe_disk_file_stamp(&canonical_path),
            Err(_) => FileStamp::Escaped,
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = asset_root;
        FileStamp::Missing
    }
}

/// Collects lightweight freshness stamps for a virtual texture path and (when it is a
/// `.texture.hson` descriptor) all of its transitive layer paths, including missing-file stamps.
pub fn collect_virtual_texture_dependency_stamps(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Vec<(String, FileStamp)> {
    let Ok(key) = normalize_virtual_asset_path(virtual_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    out.push((
        key.clone(),
        probe_virtual_file_stamp(&key, asset_root, overlay),
    ));
    if is_texture_hson_str(&key)
        && let Ok(prepared) = prepare_virtual_texture_descriptor(&key, asset_root, overlay)
    {
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(key);
        for (layer_key, _) in prepared.layers {
            if seen.insert(layer_key.clone()) {
                let stamp = probe_virtual_file_stamp(&layer_key, asset_root, overlay);
                out.push((layer_key, stamp));
            }
        }
    }
    out
}

/// Returns true when any recorded `(virtual_path, FileStamp)` dependency no longer matches disk/overlay.
pub fn dependency_stamps_changed(
    stamps: &[(String, FileStamp)],
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> bool {
    stamps
        .iter()
        .any(|(key, expected)| probe_virtual_file_stamp(key, asset_root, overlay) != *expected)
}

/// Reads a file from disk while enforcing `max_bytes` via metadata preflight AND bounded `take()`
/// reading so oversized files can never be read into memory.
fn read_file_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "asset `{}` size {} bytes exceeds maximum allowed {max_bytes} bytes",
            path.display(),
            meta.len()
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;
    let cap = usize::try_from(meta.len()).unwrap_or(0).min(max_bytes);
    let mut buf = Vec::with_capacity(cap);
    let limit = (max_bytes as u64).saturating_add(1);
    file.take(limit)
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read `{}`: {err}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "asset `{}` exceeds maximum allowed {max_bytes} bytes",
            path.display()
        ));
    }
    Ok(buf)
}

/// Converts a filesystem path into a validated virtual key inside `asset_root`, rejecting
/// paths outside `asset_root` or containing `..` escapes.
fn disk_path_to_virtual_key(path: &Path, asset_root: &Path) -> Result<String, String> {
    let rel = path.strip_prefix(asset_root).map_err(|_| {
        format!(
            "texture path `{}` escapes project asset root `{}`",
            path.display(),
            asset_root.display()
        )
    })?;
    let rel_str = rel.to_string_lossy();
    normalize_virtual_asset_path(&rel_str)
}

/// Reads bytes for a validated virtual path within `asset_root`, enforcing encoded size caps,
/// canonicalized symlink containment for project files, and applying explicit `VfsOverlay`
/// deletions, in-memory file overrides, and authorized redirects ONLY at final byte read.
fn read_virtual_bytes(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Result<Vec<u8>, String> {
    let key = normalize_virtual_asset_path(virtual_path)?;
    let max_bytes = if is_texture_hson_str(&key) {
        MAX_DESCRIPTOR_BYTES
    } else {
        MAX_ENCODED_IMAGE_BYTES
    };
    if let Some(ov) = overlay
        && !ov.is_empty()
    {
        if ov.deleted.contains(&key) {
            return Err(format!("asset `{key}` is marked deleted in editor overlay"));
        }
        if let Some(bytes) = ov.files.get(&key) {
            if bytes.len() > max_bytes {
                return Err(format!(
                    "overlay asset `{key}` size {} bytes exceeds maximum allowed {max_bytes} bytes",
                    bytes.len()
                ));
            }
            return Ok(bytes.clone());
        }
        if let Some(redirect) = ov.redirects.get(&key) {
            return read_file_bounded(redirect, max_bytes);
        }
    }
    let canonical_path = resolve_contained_disk_path(asset_root, &key)?;
    read_file_bounded(&canonical_path, max_bytes)
}

fn image_decoder_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODER_ALLOC_BYTES);
    limits
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SupportedRasterFormat {
    Png,
    Jpeg,
    UastcKtx2,
}

fn classify_raster_format(path_label: &str) -> Result<SupportedRasterFormat, String> {
    let lower = path_label.trim().to_ascii_lowercase();
    if lower.ends_with(".uastc.ktx2") {
        return Ok(SupportedRasterFormat::UastcKtx2);
    }
    let ext = Path::new(&lower)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    match ext {
        "png" => Ok(SupportedRasterFormat::Png),
        "jpg" | "jpeg" => Ok(SupportedRasterFormat::Jpeg),
        "" => Err(format!(
            "unsupported texture format for `{path_label}` (missing extension; supported: .png, .jpg, .jpeg, .uastc.ktx2)"
        )),
        other => Err(format!(
            "unsupported texture format `.{other}` for `{path_label}` (supported: .png, .jpg, .jpeg, .uastc.ktx2)"
        )),
    }
}

fn preflight_uastc_ktx2_dimensions(path_label: &str, bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 80 || !bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        return Err(format!(
            "failed to decode `{path_label}`: expected valid KTX2 container"
        ));
    }
    let width = u32::from_le_bytes(bytes[20..24].try_into().expect("4 bytes"));
    let height = u32::from_le_bytes(bytes[24..28].try_into().expect("4 bytes"));
    let depth = u32::from_le_bytes(bytes[28..32].try_into().expect("4 bytes"));
    let layer_count = u32::from_le_bytes(bytes[32..36].try_into().expect("4 bytes"));
    let face_count = u32::from_le_bytes(bytes[36..40].try_into().expect("4 bytes"));
    if depth > 1 || layer_count > 1 || face_count != 1 {
        return Err(format!(
            "failed to decode `{path_label}`: only single-layer 2D UASTC textures are supported"
        ));
    }
    let _ = checked_rgba_byte_len(width, height)?;
    Ok((width, height))
}

/// Reads natural `(width, height)` dimensions from raw raster bytes without decoding pixel data,
/// enforcing encoded byte cap, decoder dimension, and allocation limits.
pub fn measure_image_dimensions_from_bytes(
    path_label: &str,
    bytes: &[u8],
) -> Result<(u32, u32), String> {
    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err(format!(
            "encoded image `{path_label}` size {} bytes exceeds maximum {MAX_ENCODED_IMAGE_BYTES} bytes",
            bytes.len()
        ));
    }
    match classify_raster_format(path_label)? {
        SupportedRasterFormat::UastcKtx2 => preflight_uastc_ktx2_dimensions(path_label, bytes),
        SupportedRasterFormat::Png => {
            let mut reader =
                image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
            reader.limits(image_decoder_limits());
            let (w, h) = reader
                .into_dimensions()
                .map_err(|err| format!("failed to inspect `{path_label}`: {err}"))?;
            let _ = checked_rgba_byte_len(w, h)?;
            Ok((w, h))
        }
        SupportedRasterFormat::Jpeg => {
            let mut reader =
                image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
            reader.limits(image_decoder_limits());
            let (w, h) = reader
                .into_dimensions()
                .map_err(|err| format!("failed to inspect `{path_label}`: {err}"))?;
            let _ = checked_rgba_byte_len(w, h)?;
            Ok((w, h))
        }
    }
}

/// Header-only decode memory footprint of a raw raster asset (R4b P1).
///
/// `peak_bytes` is the true simultaneous live pixel-buffer peak while decoding AND converting to
/// straight-alpha RGBA8: e.g. a 16-bit RGBA PNG holds its full `Rgba16` source buffer and the
/// `Rgba8` destination at the same time inside `DynamicImage::into_rgba8()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RasterDecodeFootprint {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Final straight-alpha RGBA8 output bytes (`checked_rgba_byte_len(width, height)`).
    pub(crate) output_bytes: usize,
    /// Native decoder source pixel buffer bytes (`ImageDecoder::total_bytes`).
    pub(crate) source_bytes: usize,
    /// Peak simultaneous live pixel bytes during decode + RGBA8 conversion.
    pub(crate) peak_bytes: usize,
}

impl RasterDecodeFootprint {
    /// Transient bytes live during decode beyond the retained RGBA8 output.
    pub(crate) fn conversion_overhead_bytes(&self) -> usize {
        self.peak_bytes.saturating_sub(self.output_bytes)
    }
}

/// How a decoder's native pixel layout becomes straight-alpha RGBA8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rgba8Conversion {
    /// Source is already RGBA8: decoded directly into the output buffer.
    Passthrough,
    /// 8-bit `L8` / `La8` / `Rgb8` with `channels` per pixel: decoded into the prefix of the
    /// RGBA8 output buffer and expanded in place back-to-front (peak == output bytes).
    ExpandInPlace { channels: usize },
    /// Any other layout (16-bit / f32): `DynamicImage::into_rgba8()` holds the full source buffer
    /// AND the RGBA8 destination simultaneously (peak == source + output bytes).
    CopyConvert,
}

fn rgba8_conversion_for(color: image::ColorType) -> Rgba8Conversion {
    match color {
        image::ColorType::Rgba8 => Rgba8Conversion::Passthrough,
        image::ColorType::L8 => Rgba8Conversion::ExpandInPlace { channels: 1 },
        image::ColorType::La8 => Rgba8Conversion::ExpandInPlace { channels: 2 },
        image::ColorType::Rgb8 => Rgba8Conversion::ExpandInPlace { channels: 3 },
        _ => Rgba8Conversion::CopyConvert,
    }
}

/// Computes the decode peak for a native source layout (`source_bytes`) converted to RGBA8
/// (`output_bytes`).
fn decode_peak_bytes(
    path_label: &str,
    conversion: Rgba8Conversion,
    source_bytes: usize,
    output_bytes: usize,
) -> Result<usize, String> {
    match conversion {
        Rgba8Conversion::Passthrough | Rgba8Conversion::ExpandInPlace { .. } => {
            Ok(source_bytes.max(output_bytes))
        }
        Rgba8Conversion::CopyConvert => source_bytes
            .checked_add(output_bytes)
            .ok_or_else(|| format!("decode footprint overflow for `{path_label}`")),
    }
}

fn open_png_or_jpeg_decoder<'a>(
    path_label: &str,
    bytes: &'a [u8],
    format: SupportedRasterFormat,
) -> Result<impl image::ImageDecoder + 'a, String> {
    let img_fmt = if format == SupportedRasterFormat::Png {
        image::ImageFormat::Png
    } else {
        image::ImageFormat::Jpeg
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), img_fmt);
    reader.limits(image_decoder_limits());
    reader
        .into_decoder()
        .map_err(|err| format!("failed to inspect `{path_label}`: {err}"))
}

fn footprint_from_decoder(
    path_label: &str,
    decoder: &impl image::ImageDecoder,
) -> Result<(RasterDecodeFootprint, Rgba8Conversion), String> {
    let (width, height) = decoder.dimensions();
    let output_bytes = checked_rgba_byte_len(width, height)?;
    let total = decoder.total_bytes();
    if total > MAX_DECODER_ALLOC_BYTES {
        return Err(format!(
            "image `{path_label}` native decode buffer ({total} bytes) exceeds decoder allocation limit ({MAX_DECODER_ALLOC_BYTES} bytes)"
        ));
    }
    let source_bytes = usize::try_from(total)
        .map_err(|_| format!("image `{path_label}` native decode buffer size overflow"))?;
    let conversion = rgba8_conversion_for(decoder.color_type());
    let peak_bytes = decode_peak_bytes(path_label, conversion, source_bytes, output_bytes)?;
    Ok((
        RasterDecodeFootprint {
            width,
            height,
            output_bytes,
            source_bytes,
            peak_bytes,
        },
        conversion,
    ))
}

/// Measures a raw raster asset's decode memory footprint from its header only (never decoding
/// pixel data), preflighting the native source pixel format so admission accounts for the
/// source buffer + RGBA8 conversion overlap (R4b P1).
pub(crate) fn measure_raster_decode_footprint(
    path_label: &str,
    bytes: &[u8],
) -> Result<RasterDecodeFootprint, String> {
    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err(format!(
            "encoded image `{path_label}` size {} bytes exceeds maximum {MAX_ENCODED_IMAGE_BYTES} bytes",
            bytes.len()
        ));
    }
    match classify_raster_format(path_label)? {
        SupportedRasterFormat::UastcKtx2 => {
            let (width, height) = preflight_uastc_ktx2_dimensions(path_label, bytes)?;
            let output_bytes = checked_rgba_byte_len(width, height)?;
            // UASTC transcodes straight to an RGBA8 base level which is truncated in place.
            Ok(RasterDecodeFootprint {
                width,
                height,
                output_bytes,
                source_bytes: output_bytes,
                peak_bytes: output_bytes,
            })
        }
        format @ (SupportedRasterFormat::Png | SupportedRasterFormat::Jpeg) => {
            let decoder = open_png_or_jpeg_decoder(path_label, bytes, format)?;
            footprint_from_decoder(path_label, &decoder).map(|(fp, _)| fp)
        }
    }
}

/// Expands tightly packed 8-bit `channels`-per-pixel data occupying the prefix of `buf` into
/// straight-alpha RGBA8 in place (back-to-front), matching `image`'s `to_rgba8()` semantics
/// (`L8 -> (l,l,l,255)`, `La8 -> (l,l,l,a)`, `Rgb8 -> (r,g,b,255)`).
fn expand_8bit_prefix_to_rgba_in_place(buf: &mut [u8], pixels: usize, channels: usize) {
    debug_assert!(buf.len() >= pixels * 4);
    for i in (0..pixels).rev() {
        let s = i * channels;
        let px = match channels {
            1 => [buf[s], buf[s], buf[s], 255],
            2 => [buf[s], buf[s], buf[s], buf[s + 1]],
            _ => [buf[s], buf[s + 1], buf[s + 2], 255],
        };
        let d = i * 4;
        buf[d..d + 4].copy_from_slice(&px);
    }
}

/// Decodes raw raster image bytes (`.png`, `.jpg`, `.jpeg`, or `.uastc.ktx2`) into straight-alpha
/// RGBA8 after preflight dimension/budget validation and strict decoder limits.
pub fn decode_raw_image_bytes(path_label: &str, bytes: &[u8]) -> Result<DecodedRgbaImage, String> {
    decode_raw_image_bytes_with_budget(path_label, bytes, usize::MAX)
}

/// Decodes raw raster image bytes after rejecting inputs whose true decode peak (native source
/// buffer + RGBA8 conversion overlap) exceeds `max_peak_bytes` BEFORE allocating any pixels.
pub(crate) fn decode_raw_image_bytes_with_budget(
    path_label: &str,
    bytes: &[u8],
    max_peak_bytes: usize,
) -> Result<DecodedRgbaImage, String> {
    let footprint = measure_raster_decode_footprint(path_label, bytes)?;
    check_decode_footprint_budget(path_label, &footprint, max_peak_bytes)?;
    decode_raw_image_bytes_with_footprint(path_label, bytes, &footprint)
}

fn check_decode_footprint_budget(
    path_label: &str,
    footprint: &RasterDecodeFootprint,
    max_peak_bytes: usize,
) -> Result<(), String> {
    if footprint.peak_bytes > max_peak_bytes {
        return Err(format!(
            "texture `{path_label}` ({} bytes decode peak: {} source + {} RGBA8) exceeds remaining decode budget ({max_peak_bytes} bytes)",
            footprint.peak_bytes, footprint.source_bytes, footprint.output_bytes
        ));
    }
    Ok(())
}

/// Decodes raw raster bytes whose header footprint was already measured and admitted.
fn decode_raw_image_bytes_with_footprint(
    path_label: &str,
    bytes: &[u8],
    footprint: &RasterDecodeFootprint,
) -> Result<DecodedRgbaImage, String> {
    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err(format!(
            "encoded image `{path_label}` size {} bytes exceeds maximum {MAX_ENCODED_IMAGE_BYTES} bytes",
            bytes.len()
        ));
    }
    let format = classify_raster_format(path_label)?;
    let (w, h) = (footprint.width, footprint.height);
    let expected = footprint.output_bytes;

    match format {
        SupportedRasterFormat::UastcKtx2 => {
            let decoded = hiraku_uastc::decode_uastc_ktx2_base_mip(
                bytes,
                MAX_IMAGE_DIMENSION,
                MAX_IMAGE_PIXELS,
            )
            .map_err(|err| format!("failed to decode `{path_label}`: {err}"))?;
            bevy_image_to_rgba8(path_label, decoded)
        }
        SupportedRasterFormat::Png | SupportedRasterFormat::Jpeg => {
            let decoder = open_png_or_jpeg_decoder(path_label, bytes, format)?;
            let (actual, conversion) = footprint_from_decoder(path_label, &decoder)?;
            if actual != *footprint {
                return Err(format!(
                    "decoded image `{path_label}` header changed between preflight and decode"
                ));
            }
            let decode_err = |err: image::ImageError| format!("failed to decode `{path_label}`: {err}");
            let (dw, dh, raw) = match conversion {
                Rgba8Conversion::Passthrough => {
                    let mut buf = vec![0u8; actual.source_bytes];
                    image::ImageDecoder::read_image(decoder, &mut buf).map_err(decode_err)?;
                    (w, h, buf)
                }
                Rgba8Conversion::ExpandInPlace { channels } => {
                    let pixels = expected / 4;
                    if pixels.checked_mul(channels) != Some(actual.source_bytes) {
                        return Err(format!(
                            "decoded image `{path_label}` native buffer size {} does not match {w}x{h}",
                            actual.source_bytes
                        ));
                    }
                    let mut buf = vec![0u8; expected];
                    image::ImageDecoder::read_image(decoder, &mut buf[..actual.source_bytes])
                        .map_err(decode_err)?;
                    expand_8bit_prefix_to_rgba_in_place(&mut buf, pixels, channels);
                    (w, h, buf)
                }
                Rgba8Conversion::CopyConvert => {
                    let rgba = image::DynamicImage::from_decoder(decoder)
                        .map_err(decode_err)?
                        .into_rgba8();
                    let (dw, dh) = rgba.dimensions();
                    (dw, dh, rgba.into_raw())
                }
            };
            if dw != w || dh != h || raw.len() != expected {
                return Err(format!(
                    "decoded image `{path_label}` dimensions {dw}x{} ({} bytes) do not match header {w}x{h} ({expected} bytes)",
                    dh,
                    raw.len()
                ));
            }
            Ok(DecodedRgbaImage {
                width: dw,
                height: dh,
                rgba: raw,
                texture_type: PreviewTextureType::Color,
                color_space: PreviewColorSpace::Srgb,
            })
        }
    }
}

/// Extracts the exact base-level RGBA8 bytes from a Bevy `Image`, validating texture dimension,
/// array layer count, format, and checked base-level byte length (dropping trailing mip levels).
pub(crate) fn bevy_image_to_rgba8(
    path_label: &str,
    decoded: Image,
) -> Result<DecodedRgbaImage, String> {
    if decoded.texture_descriptor.dimension != TextureDimension::D2
        || decoded.texture_descriptor.size.depth_or_array_layers != 1
    {
        return Err(format!(
            "unsupported texture dimensionality in `{path_label}`: expected single-layer 2D image"
        ));
    }
    let width = decoded.width();
    let height = decoded.height();
    let expected = checked_rgba_byte_len(width, height)?;
    let color_space = if decoded.texture_descriptor.format.is_srgb() {
        PreviewColorSpace::Srgb
    } else {
        PreviewColorSpace::Linear
    };
    let rgba_img = match decoded.texture_descriptor.format {
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm => decoded,
        _ => {
            let target = if color_space == PreviewColorSpace::Srgb {
                TextureFormat::Rgba8UnormSrgb
            } else {
                TextureFormat::Rgba8Unorm
            };
            decoded
                .convert(target)
                .ok_or_else(|| format!("unsupported image format in `{path_label}`"))?
        }
    };
    let mut rgba = rgba_img
        .data
        .ok_or_else(|| format!("decoded image `{path_label}` has no CPU pixel data"))?;
    if rgba.len() < expected {
        return Err(format!(
            "decoded image `{path_label}` byte length {} is smaller than expected {expected}",
            rgba.len()
        ));
    }
    // Slice exact base-level byte range, discarding any trailing mip levels (e.g. multi-mip UASTC).
    rgba.truncate(expected);
    Ok(DecodedRgbaImage {
        width,
        height,
        rgba,
        texture_type: PreviewTextureType::Color,
        color_space,
    })
}

struct PreparedCompositeDescriptor {
    size: Option<[u32; 2]>,
    layers: Vec<(String, CompositeLayerFile)>,
    texture_type: PreviewTextureType,
    color_space: PreviewColorSpace,
}

fn parse_texture_descriptor_from_bytes(
    label: &str,
    bytes: Vec<u8>,
) -> Result<TextureDescriptorFile, String> {
    let source = String::from_utf8(bytes)
        .map_err(|err| format!("texture descriptor `{label}` is not UTF-8: {err}"))?;
    hson::from_str::<TextureDescriptorFile>(&source).map_err(|err| {
        format!(
            "invalid texture descriptor `{label}`: {}",
            err.render_with_options(label, &source, hiraku_script::RenderOptions::terminal())
        )
    })
}

fn prepare_virtual_texture_descriptor(
    descriptor_virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Result<PreparedCompositeDescriptor, String> {
    let norm_desc = normalize_virtual_asset_path(descriptor_virtual_path)?;
    let bytes = read_virtual_bytes(&norm_desc, asset_root, overlay)?;
    let file = parse_texture_descriptor_from_bytes(&norm_desc, bytes)?;
    let (texture_type, color_space) = file.canonical_color_metadata();
    let raw_layers = match (file.image, file.layers) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "invalid texture descriptor `{norm_desc}`: texture cannot define both `image` and `layers`"
            ));
        }
        (None, Some(layers)) => {
            validate_composite_definition(file.size, &layers)
                .map_err(|err| format!("invalid texture descriptor `{norm_desc}`: {err}"))?;
            layers
        }
        (Some(image), None) => {
            if file.size.is_some() {
                return Err(format!(
                    "invalid texture descriptor `{norm_desc}`: `size` is only supported on composite textures with `layers`"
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
                .map_err(|err| format!("invalid texture descriptor `{norm_desc}`: {err}"))?;
            single
        }
        (None, None) => {
            return Err(format!(
                "invalid texture descriptor `{norm_desc}`: texture must define either `image` or `layers`"
            ));
        }
    };

    let mut layers = Vec::with_capacity(raw_layers.len());
    for (index, layer) in raw_layers.into_iter().enumerate() {
        let resolved = resolve_composite_layer_virtual_path(&norm_desc, &layer.image)?;
        validate_texture_image_reference(&layer.image, Some(&resolved)).map_err(|msg| {
            format!("invalid texture descriptor `{norm_desc}`: composite layer {index}: {msg}")
        })?;
        let _ = classify_raster_format(&resolved).map_err(|msg| {
            format!("invalid texture descriptor `{norm_desc}`: composite layer {index}: {msg}")
        })?;
        layers.push((resolved, layer));
    }

    Ok(PreparedCompositeDescriptor {
        size: file.size,
        layers,
        texture_type,
        color_space,
    })
}

/// Blends a single composite layer into `canvas` using the exact straight-alpha math
/// from `hiraku_engine::texture::composite::blend_layer_into_canvas`.
pub(crate) fn blend_layer_into_canvas(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    src: &DecodedRgbaImage,
    layer: &CompositeLayerFile,
) -> Result<(), String> {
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
    let identity_tint =
        layer.color == [255, 255, 255, 255] && (layer.opacity - 1.0).abs() < 1e-6;

    for dst_y in dst_y_start..dst_y_end {
        let sy = src_y0 + (dst_y - off_y) as u32;
        let dst_row = (dst_y as usize) * (canvas_w as usize);
        let src_row = (sy as usize) * (src.width as usize);
        for dst_x in dst_x_start..dst_x_end {
            let sx = src_x0 + (dst_x - off_x) as u32;
            let si = (src_row + sx as usize) * 4;
            let di = (dst_row + dst_x as usize) * 4;

            let sr_u8 = src.rgba[si];
            let sg_u8 = src.rgba[si + 1];
            let sb_u8 = src.rgba[si + 2];
            let sa_u8 = src.rgba[si + 3];

            if identity_tint {
                match layer.blend {
                    CompositeBlendMode::Replace => {
                        canvas[di..di + 4].copy_from_slice(&src.rgba[si..si + 4]);
                        continue;
                    }
                    CompositeBlendMode::Normal if sa_u8 == 0 => continue,
                    CompositeBlendMode::Normal if sa_u8 == 255 => {
                        canvas[di..di + 4].copy_from_slice(&src.rgba[si..si + 4]);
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
                            (blend_r * sa * da + sr * sa * (1.0 - da) + dr * da * (1.0 - sa))
                                * inv,
                            (blend_g * sa * da + sg * sa * (1.0 - da) + dg * da * (1.0 - sa))
                                * inv,
                            (blend_b * sa * da + sb * sa * (1.0 - da) + db * da * (1.0 - sa))
                                * inv,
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

/// Deterministic composite admission preflight shared across BOTH cached and uncached decode
/// paths so accept/reject decisions never depend on cache warmth (N3).
///
/// Accounts for the composite canvas plus every unique layer's decoded RGBA footprint against
/// `max_request_bytes` BEFORE allocating the canvas or decoding any layer pixels.
///
/// `max_layer_decode_overhead` is the largest transient per-layer decode overhead (native source
/// buffer live alongside the RGBA8 output, e.g. 16-bit PNGs) since at most one layer decodes at a
/// time while the canvas and other retained layers stay live (R4b P1).
fn preflight_composite_request_budget(
    key: &str,
    canvas_w: u32,
    canvas_h: u32,
    unique_dims: &HashMap<String, (u32, u32)>,
    max_layer_decode_overhead: usize,
    max_request_bytes: usize,
) -> Result<(usize, usize), String> {
    let canvas_bytes = checked_rgba_byte_len(canvas_w, canvas_h)?;
    let mut total_work_bytes = canvas_bytes;
    if total_work_bytes > max_request_bytes {
        return Err(format!(
            "composite `{key}` exceeds per-request decode budget ({max_request_bytes} bytes)"
        ));
    }
    for &(lw, lh) in unique_dims.values() {
        let layer_bytes = checked_rgba_byte_len(lw, lh)?;
        total_work_bytes = total_work_bytes
            .checked_add(layer_bytes)
            .ok_or_else(|| format!("composite `{key}` decoded byte budget overflow"))?;
        if total_work_bytes > max_request_bytes {
            return Err(format!(
                "composite `{key}` exceeds per-request decode budget ({max_request_bytes} bytes)"
            ));
        }
    }
    total_work_bytes = total_work_bytes
        .checked_add(max_layer_decode_overhead)
        .ok_or_else(|| format!("composite `{key}` decoded byte budget overflow"))?;
    if total_work_bytes > max_request_bytes {
        return Err(format!(
            "composite `{key}` exceeds per-request decode budget ({max_request_bytes} bytes) including {max_layer_decode_overhead} bytes of transient layer decode overhead"
        ));
    }
    Ok((canvas_bytes, total_work_bytes))
}

/// Decodes a validated virtual path (raw raster image or `.texture.hson` composite descriptor)
/// inside `asset_root` without persistent caching.
///
/// Preflight-validates all unique layer dimensions, deterministic request work budget, and source
/// rectangles BEFORE allocating the composite canvas, deduplicates repeated layer paths, and
/// streams single-use layers directly into the canvas under strict per-request memory budgets.
pub fn decode_virtual_texture_rgba(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Result<DecodedRgbaImage, String> {
    decode_virtual_texture_rgba_with_budget(
        virtual_path,
        asset_root,
        overlay,
        MAX_REQUEST_DECODED_BYTES,
    )
}

pub(crate) fn decode_virtual_texture_rgba_with_budget(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
    max_request_bytes: usize,
) -> Result<DecodedRgbaImage, String> {
    let key = normalize_virtual_asset_path(virtual_path)?;
    if !is_texture_hson_str(&key) {
        // R4b P1: admit the TRUE decode peak (native source + RGBA8 overlap) before decoding.
        let bytes = read_virtual_bytes(&key, asset_root, overlay)?;
        return decode_raw_image_bytes_with_budget(&key, &bytes, max_request_bytes);
    }

    let prepared = prepare_virtual_texture_descriptor(&key, asset_root, overlay)?;

    // Step 1: Preflight unique layer dimensions, native decode footprints & validate ALL source
    // rects BEFORE allocating canvas.
    let mut unique_dims: HashMap<String, (u32, u32)> = HashMap::new();
    let mut max_layer_overhead = 0usize;
    let mut last_use: HashMap<String, usize> = HashMap::new();
    for (index, (layer_virtual, layer)) in prepared.layers.iter().enumerate() {
        last_use.insert(layer_virtual.clone(), index);
        let (lw, lh) = if let Some(&dims) = unique_dims.get(layer_virtual) {
            dims
        } else {
            let bytes = read_virtual_bytes(layer_virtual, asset_root, overlay)?;
            let fp = measure_raster_decode_footprint(layer_virtual, &bytes)?;
            max_layer_overhead = max_layer_overhead.max(fp.conversion_overhead_bytes());
            let dims = (fp.width, fp.height);
            unique_dims.insert(layer_virtual.clone(), dims);
            dims
        };
        validate_layer_source_rect(layer, lw, lh)?;
    }

    // Step 2: Deterministic request admission & canvas budget check BEFORE allocating canvas.
    let (canvas_w, canvas_h) = if let Some([w, h]) = prepared.size {
        (w, h)
    } else {
        let (first_path, first_layer) = prepared
            .layers
            .first()
            .ok_or_else(|| format!("composite texture `{key}` has no layers"))?;
        if let Some([_, _, rw, rh]) = first_layer.rect {
            (rw, rh)
        } else {
            unique_dims[first_path]
        }
    };
    let (canvas_bytes, _) = preflight_composite_request_budget(
        &key,
        canvas_w,
        canvas_h,
        &unique_dims,
        max_layer_overhead,
        max_request_bytes,
    )?;
    let mut canvas = vec![0u8; canvas_bytes];

    // Step 3: Stream layers into canvas, caching ONLY repeated layer paths until their last use
    // while bounding peak live retained RAM.
    let mut retained: HashMap<String, DecodedRgbaImage> = HashMap::new();
    let mut retained_bytes = canvas_bytes;

    for (index, (layer_virtual, layer)) in prepared.layers.iter().enumerate() {
        let keep_after = last_use.get(layer_virtual).copied().unwrap_or(index) > index;
        let owned_img;
        let src: &DecodedRgbaImage = if let Some(cached) = retained.get(layer_virtual) {
            cached
        } else {
            let bytes = read_virtual_bytes(layer_virtual, asset_root, overlay)?;
            let decoded = decode_raw_image_bytes_with_budget(
                layer_virtual,
                &bytes,
                max_request_bytes.saturating_sub(retained_bytes),
            )?;
            if keep_after && retained_bytes.saturating_add(decoded.rgba.len()) <= max_request_bytes {
                retained_bytes += decoded.rgba.len();
                retained.insert(layer_virtual.clone(), decoded);
                retained
                    .get(layer_virtual)
                    .expect("newly retained layer image")
            } else {
                owned_img = decoded;
                &owned_img
            }
        };

        blend_layer_into_canvas(&mut canvas, canvas_w, canvas_h, src, layer)?;

        if !keep_after
            && let Some(removed) = retained.remove(layer_virtual)
        {
            retained_bytes = retained_bytes.saturating_sub(removed.rgba.len());
        }
    }

    Ok(DecodedRgbaImage {
        width: canvas_w,
        height: canvas_h,
        rgba: canvas,
        texture_type: prepared.texture_type,
        color_space: prepared.color_space,
    })
}

/// Decodes a single image or `.texture.hson` descriptor into straight-alpha RGBA8 without caching.
///
/// When `asset_root` is `Some(root)`, `path` must reside strictly inside `root` (otherwise an
/// asset-root containment error is returned). When `asset_root` is `None`, the file's parent
/// directory acts as the containment root.
pub fn decode_texture_rgba_with_overlay(
    path: &Path,
    asset_root: Option<&Path>,
    overlay: Option<&VfsOverlay>,
) -> Result<DecodedRgbaImage, String> {
    decode_texture_rgba_with_overlay_and_budget(
        path,
        asset_root,
        overlay,
        MAX_REQUEST_DECODED_BYTES,
    )
}

pub(crate) fn decode_texture_rgba_with_overlay_and_budget(
    path: &Path,
    asset_root: Option<&Path>,
    overlay: Option<&VfsOverlay>,
    max_request_bytes: usize,
) -> Result<DecodedRgbaImage, String> {
    if let Some(root) = asset_root {
        let virtual_path = disk_path_to_virtual_key(path, root)?;
        return decode_virtual_texture_rgba_with_budget(
            &virtual_path,
            root,
            overlay,
            max_request_bytes,
        );
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid texture path `{}`", path.display()))?;
    decode_virtual_texture_rgba_with_budget(file_name, parent, None, max_request_bytes)
}

/// Measures the natural pixel dimensions `(width, height)` of a `TexturePreviewSpec` using
/// overlay-aware virtual byte reads (never stale disk `image::image_dimensions`), validating
/// atlas rects against actual source dimensions and enforcing nested `.texture.hson` rejection.
pub fn measure_texture_preview_dimensions(
    spec: &TexturePreviewSpec,
    asset_root: Option<&Path>,
    overlay: Option<&VfsOverlay>,
) -> Option<Vec2> {
    let source_dims = measure_source_dimensions_for_spec(spec, asset_root, overlay)?;
    if let Some(rect) = spec.rect {
        let [_, _, w, h] =
            validate_atlas_rect_in_bounds(rect, source_dims.0, source_dims.1, &spec.texture_id)
                .ok()?;
        return Some(Vec2::new(w as f32, h as f32));
    }
    Some(Vec2::new(source_dims.0 as f32, source_dims.1 as f32))
}

fn measure_source_dimensions_for_spec(
    spec: &TexturePreviewSpec,
    asset_root: Option<&Path>,
    overlay: Option<&VfsOverlay>,
) -> Option<(u32, u32)> {
    if let Some(root) = asset_root {
        let virtual_path = normalize_virtual_asset_path(&spec.virtual_path).ok()?;
        return measure_virtual_texture_dimensions(&virtual_path, root, overlay).ok();
    }
    let parent = spec.image_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = spec.image_path.file_name()?.to_str()?;
    measure_virtual_texture_dimensions(file_name, parent, None).ok()
}

pub(crate) fn measure_virtual_texture_dimensions(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Result<(u32, u32), String> {
    let (dims, _) = measure_virtual_texture_dimensions_and_work_bytes(virtual_path, asset_root, overlay)?;
    Ok(dims)
}

/// Measures a virtual texture's `(width, height)` AND its deterministic decode work footprint in
/// bytes without decoding any pixel payloads (Reg2 + N3).
///
/// For a plain raster image this equals its true decode peak (`RasterDecodeFootprint::peak_bytes`:
/// RGBA8 output, plus the native source buffer when conversion copies, e.g. 16-bit PNGs).
/// For a `.texture.hson` composite this equals
/// `canvas_bytes + sum(unique_layer_rgba_bytes) + max(unique_layer_decode_overhead)`
/// (matching [`preflight_composite_request_budget`] deterministically regardless of cache warmth).
pub(crate) fn measure_virtual_texture_dimensions_and_work_bytes(
    virtual_path: &str,
    asset_root: &Path,
    overlay: Option<&VfsOverlay>,
) -> Result<((u32, u32), usize), String> {
    let key = normalize_virtual_asset_path(virtual_path)?;
    if is_texture_hson_str(&key) {
        let prepared = prepare_virtual_texture_descriptor(&key, asset_root, overlay)?;
        let mut unique_dims: HashMap<String, (u32, u32)> = HashMap::new();
        let mut max_layer_overhead = 0usize;
        for (layer_key, layer) in &prepared.layers {
            let (lw, lh) = if let Some(&dims) = unique_dims.get(layer_key) {
                dims
            } else {
                let bytes = read_virtual_bytes(layer_key, asset_root, overlay)?;
                let fp = measure_raster_decode_footprint(layer_key, &bytes)?;
                max_layer_overhead = max_layer_overhead.max(fp.conversion_overhead_bytes());
                let dims = (fp.width, fp.height);
                unique_dims.insert(layer_key.clone(), dims);
                dims
            };
            validate_layer_source_rect(layer, lw, lh)?;
        }
        let (canvas_w, canvas_h) = if let Some([w, h]) = prepared.size {
            (w, h)
        } else {
            let (first_path, first_layer) = prepared
                .layers
                .first()
                .ok_or_else(|| format!("composite texture `{key}` has no layers"))?;
            if let Some([_, _, rw, rh]) = first_layer.rect {
                (rw, rh)
            } else {
                unique_dims[first_path]
            }
        };
        let canvas_bytes = checked_rgba_byte_len(canvas_w, canvas_h)?;
        let mut total_work = canvas_bytes;
        for &(lw, lh) in unique_dims.values() {
            let layer_bytes = checked_rgba_byte_len(lw, lh)?;
            total_work = total_work
                .checked_add(layer_bytes)
                .ok_or_else(|| format!("composite `{key}` decoded byte budget overflow"))?;
        }
        total_work = total_work
            .checked_add(max_layer_overhead)
            .ok_or_else(|| format!("composite `{key}` decoded byte budget overflow"))?;
        return Ok(((canvas_w, canvas_h), total_work));
    }
    let bytes = read_virtual_bytes(&key, asset_root, overlay)?;
    let fp = measure_raster_decode_footprint(&key, &bytes)?;
    Ok(((fp.width, fp.height), fp.peak_bytes))
}

/// Computes a deterministic fingerprint of a [`VfsOverlay`] so cache entries invalidate
/// whenever any overlay file content, redirect target, or deletion set changes.
pub fn overlay_fingerprint(overlay: Option<&VfsOverlay>) -> u64 {
    let Some(ov) = overlay else {
        return 0;
    };
    if ov.is_empty() {
        return 0;
    }
    let hasher_state = foldhash::fast::FixedState::with_seed(0x517c_c1b7_2722_0a95);
    let mut keys_files: Vec<&String> = ov.files.keys().collect();
    keys_files.sort();
    let mut keys_redirects: Vec<&String> = ov.redirects.keys().collect();
    keys_redirects.sort();
    let mut keys_deleted: Vec<&String> = ov.deleted.iter().collect();
    keys_deleted.sort();

    let mut acc = 0x9e37_79b9_7f4a_7c15u64;
    let mix = |acc: &mut u64, v: u64| {
        *acc = acc.rotate_left(13) ^ v.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    };

    mix(&mut acc, keys_files.len() as u64);
    for k in keys_files {
        mix(&mut acc, hasher_state.hash_one(k.as_str()));
        if let Some(bytes) = ov.files.get(k) {
            mix(&mut acc, bytes.len() as u64);
            mix(&mut acc, hasher_state.hash_one(bytes.as_slice()));
        }
    }
    mix(&mut acc, (keys_redirects.len() as u64) ^ 0x1111_2222);
    for k in keys_redirects {
        mix(&mut acc, hasher_state.hash_one(k.as_str()));
        if let Some(target) = ov.redirects.get(k) {
            mix(&mut acc, hasher_state.hash_one(target.as_os_str()));
            let stamp = probe_disk_file_stamp(target);
            mix(&mut acc, hasher_state.hash_one(&stamp));
        }
    }
    mix(&mut acc, (keys_deleted.len() as u64) ^ 0x3333_4444);
    for k in keys_deleted {
        mix(&mut acc, hasher_state.hash_one(k.as_str()));
    }
    acc
}

struct CachedImageEntry {
    image: Arc<DecodedRgbaImage>,
    bytes: usize,
    /// Deterministic decode work footprint recorded at admission (raw: true decode peak incl.
    /// native source buffer; composite: canvas + unique layers + max layer overhead) so warm-cache
    /// admission matches cold admission (N3 + R4b P1).
    work_bytes: usize,
    /// Freshness stamps for this entry and all of its transitive layer dependencies.
    stamps: Vec<(String, FileStamp)>,
}

/// Byte- and entry-bounded LRU cache of `Arc`-pinned decoded RGBA8 images & composed
/// `.texture.hson` textures, keyed by normalized virtual path and validated against project
/// asset/overlay revisions AND on-disk/redirect freshness stamps with transitive
/// descriptor->layer dependency invalidation.
pub struct DecodedImageCache {
    entries: HashMap<String, CachedImageEntry>,
    lru: VecDeque<String>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    max_request_bytes: usize,
    cache_root: Option<PathBuf>,
    cache_revision: u64,
    cache_overlay_sig: u64,
    /// Maps descriptor virtual path -> layer virtual paths it depends on.
    dependencies: HashMap<String, Vec<String>>,
    /// Reverse index: layer virtual path -> descriptor virtual paths depending on it.
    dependents: HashMap<String, HashSet<String>>,
}

impl Default for DecodedImageCache {
    fn default() -> Self {
        Self::with_limits(DEFAULT_CACHE_MAX_ENTRIES, DEFAULT_CACHE_MAX_BYTES)
    }
}

impl DecodedImageCache {
    /// Creates a cache with explicit entry and byte limits (useful for bounded-eviction tests).
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            lru: VecDeque::new(),
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            max_request_bytes: MAX_REQUEST_DECODED_BYTES,
            cache_root: None,
            cache_revision: u64::MAX,
            cache_overlay_sig: 0,
            dependencies: HashMap::new(),
            dependents: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_request_budget(mut self, max_request_bytes: usize) -> Self {
        self.max_request_bytes = max_request_bytes;
        self
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(crate) fn dependency_metadata_counts(&self) -> (usize, usize) {
        (self.dependencies.len(), self.dependents.len())
    }

    /// Returns a cloned `Arc` handle for `virtual_path` if cached (without re-statting disk).
    pub fn get(&self, virtual_path: &str) -> Option<Arc<DecodedRgbaImage>> {
        let key = normalize_virtual_asset_path(virtual_path).ok()?;
        self.entries.get(&key).map(|e| Arc::clone(&e.image))
    }

    /// Synchronizes revision state and returns a fresh cached `Arc` if `virtual_path` is already
    /// resident and all recorded dependency stamps still match disk/overlay (never decoding).
    pub fn get_fresh_if_cached(
        &mut self,
        virtual_path: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        assets_revision: u64,
    ) -> Option<Arc<DecodedRgbaImage>> {
        self.sync_revision(asset_root, assets_revision, overlay);
        let key = normalize_virtual_asset_path(virtual_path).ok()?;
        self.get_fresh_cached(&key, asset_root, overlay)
    }

    /// Sums the decoded byte size of all cached entries whose `Arc` allocation address is NOT
    /// already present in `pinned_ptrs` so unique live allocations across caller-pinned handles
    /// and this LRU cache are counted without double-counting shared `Arc`s (P1-5 / Reg2).
    pub fn unpinned_cached_bytes(&self, pinned_ptrs: &HashSet<usize>) -> usize {
        self.entries
            .values()
            .filter(|e| !pinned_ptrs.contains(&(Arc::as_ptr(&e.image) as usize)))
            .map(|e| e.bytes)
            .sum()
    }

    /// Evicts the oldest LRU entry whose `Arc` allocation address is NOT in `pinned_ptrs`.
    /// Returns `true` if an unpinned cached entry was evicted.
    pub fn evict_oldest_unpinned(&mut self, pinned_ptrs: &HashSet<usize>) -> bool {
        let victim = self
            .lru
            .iter()
            .find(|k| {
                self.entries
                    .get(*k)
                    .is_some_and(|e| !pinned_ptrs.contains(&(Arc::as_ptr(&e.image) as usize)))
            })
            .cloned();
        if let Some(key) = victim {
            self.remove_entry(&key);
            true
        } else {
            false
        }
    }

    /// Evicts any cached entry matching `virtual_path` OR sharing `arc_ptr` so dropping a
    /// caller's retained `Arc` releases cache ownership of that allocation immediately (P1-5).
    pub fn evict_key_and_ptr(&mut self, virtual_path: &str, arc_ptr: usize) {
        self.invalidate_path(virtual_path);
        let matching: Vec<String> = self
            .entries
            .iter()
            .filter_map(|(k, e)| {
                ((Arc::as_ptr(&e.image) as usize) == arc_ptr).then(|| k.clone())
            })
            .collect();
        for k in matching {
            self.remove_entry(&k);
        }
    }

    /// Returns a fresh cached entry if present and all recorded transitive dependency stamps still match.
    /// Automatically invalidates stale entries (and their dependents) when any file stamp changed.
    fn get_fresh_cached(
        &mut self,
        key: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
    ) -> Option<Arc<DecodedRgbaImage>> {
        let stale_deps: Vec<String> = {
            let entry = self.entries.get(key)?;
            entry
                .stamps
                .iter()
                .filter_map(|(dep_key, expected)| {
                    (probe_virtual_file_stamp(dep_key, asset_root, overlay) != *expected)
                        .then(|| dep_key.clone())
                })
                .collect()
        };
        if !stale_deps.is_empty() {
            for dep in stale_deps {
                self.invalidate_path(&dep);
            }
            self.invalidate_path(key);
            return None;
        }
        let img = self.entries.get(key).map(|e| Arc::clone(&e.image))?;
        self.touch(key);
        Some(img)
    }

    /// Returns the deterministic decode work footprint recorded when `key` was admitted.
    fn cached_work_bytes(&self, key: &str) -> Option<usize> {
        self.entries.get(key).map(|e| e.work_bytes.max(e.bytes))
    }

    /// Returns `(width, height)` for `virtual_path` using a fresh cache hit when available,
    /// or header-only dimension preflight otherwise (never decoding pixel data).
    pub fn get_or_measure_virtual_dimensions(
        &mut self,
        virtual_path: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        assets_revision: u64,
    ) -> Result<(u32, u32), String> {
        self.sync_revision(asset_root, assets_revision, overlay);
        let key = normalize_virtual_asset_path(virtual_path)?;
        if let Some(img) = self.get_fresh_cached(&key, asset_root, overlay) {
            return Ok((img.width, img.height));
        }
        measure_virtual_texture_dimensions(&key, asset_root, overlay)
    }

    /// Returns `((width, height), deterministic_work_bytes)` for `virtual_path` without decoding
    /// pixel data, so callers (e.g. character composition) can account for nested composite backing
    /// rasters before retaining or decoding layers (Reg2).
    pub fn get_or_measure_virtual_dimensions_and_work_bytes(
        &mut self,
        virtual_path: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        assets_revision: u64,
    ) -> Result<((u32, u32), usize), String> {
        self.sync_revision(asset_root, assets_revision, overlay);
        let key = normalize_virtual_asset_path(virtual_path)?;
        if !is_texture_hson_str(&key)
            && let Some(img) = self.get_fresh_cached(&key, asset_root, overlay)
        {
            // R4b P1: report the recorded true decode peak (not just RGBA8 output) so callers that
            // may re-decode after evicting this entry never undercount live memory.
            let work = self.cached_work_bytes(&key).unwrap_or(img.rgba.len());
            return Ok(((img.width, img.height), work));
        }
        measure_virtual_texture_dimensions_and_work_bytes(&key, asset_root, overlay)
    }

    /// Synchronizes cache state with the project root, asset revision, and overlay fingerprint,
    /// clearing stale entries whenever any of them changed.
    pub fn sync_revision(
        &mut self,
        asset_root: &Path,
        assets_revision: u64,
        overlay: Option<&VfsOverlay>,
    ) {
        let ov_sig = overlay_fingerprint(overlay);
        if self.cache_root.as_deref() != Some(asset_root)
            || self.cache_revision != assets_revision
            || self.cache_overlay_sig != ov_sig
        {
            self.clear();
            self.cache_root = Some(asset_root.to_path_buf());
            self.cache_revision = assets_revision;
            self.cache_overlay_sig = ov_sig;
        }
    }

    /// Invalidates a single virtual path and transitively invalidates every cached composite
    /// descriptor that depends on it.
    pub fn invalidate_path(&mut self, virtual_path: &str) {
        let Ok(key) = normalize_virtual_asset_path(virtual_path) else {
            return;
        };
        self.remove_entry(&key);
        if let Some(parents) = self.dependents.remove(&key) {
            for parent in parents {
                self.remove_entry(&parent);
            }
        }
    }

    /// Loads (or retrieves from cache) a validated virtual texture path, returning an `Arc`
    /// that stays pinned for the caller even if subsequent loads evict cache ownership.
    pub fn get_or_load_virtual(
        &mut self,
        virtual_path: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        assets_revision: u64,
    ) -> Result<Arc<DecodedRgbaImage>, String> {
        let budget = self.max_request_bytes;
        self.get_or_load_virtual_with_budget(
            virtual_path,
            asset_root,
            overlay,
            assets_revision,
            budget,
        )
    }

    /// Loads (or retrieves from cache) a validated virtual texture path while capping its decode
    /// work budget to `max_request_bytes` (intersected with `self.max_request_bytes`) so nested
    /// composite decoding cannot bypass an outer caller's aggregate live-memory budget (Reg2).
    pub fn get_or_load_virtual_with_budget(
        &mut self,
        virtual_path: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        assets_revision: u64,
        max_request_bytes: usize,
    ) -> Result<Arc<DecodedRgbaImage>, String> {
        self.sync_revision(asset_root, assets_revision, overlay);
        let key = normalize_virtual_asset_path(virtual_path)?;
        let effective_budget = self.max_request_bytes.min(max_request_bytes);
        self.get_or_load_checked(&key, asset_root, overlay, true, effective_budget)
    }

    /// Loads a raw raster layer image for a composite descriptor, rejecting nested `.texture.hson`
    /// descriptors BEFORE consulting cache hits.
    fn get_or_load_layer(
        &mut self,
        layer_virtual_path: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        max_request_bytes: usize,
    ) -> Result<Arc<DecodedRgbaImage>, String> {
        let key = normalize_virtual_asset_path(layer_virtual_path)?;
        self.get_or_load_checked(&key, asset_root, overlay, false, max_request_bytes)
    }

    fn get_or_load_checked(
        &mut self,
        key: &str,
        asset_root: &Path,
        overlay: Option<&VfsOverlay>,
        allow_descriptor: bool,
        max_request_bytes: usize,
    ) -> Result<Arc<DecodedRgbaImage>, String> {
        // Check nested descriptor rejection BEFORE any cache lookup so warm cache cannot bypass T9.
        if !allow_descriptor && is_texture_hson_str(key) {
            return Err(format!(
                "nested `.texture.hson` composite layer `{key}` is not supported"
            ));
        }

        if let Some(img) = self.get_fresh_cached(key, asset_root, overlay) {
            let work = self.cached_work_bytes(key).unwrap_or(img.rgba.len());
            if work > max_request_bytes {
                return Err(format!(
                    "texture `{key}` ({work} bytes) exceeds remaining decode budget ({max_request_bytes} bytes)"
                ));
            }
            return Ok(img);
        }

        if is_texture_hson_str(key) {
            let desc_stamp = probe_virtual_file_stamp(key, asset_root, overlay);
            let prepared = prepare_virtual_texture_descriptor(key, asset_root, overlay)?;

            // Step 1: Preflight unique layer dimensions & validate ALL source rects BEFORE canvas alloc.
            let mut unique_dims: HashMap<String, (u32, u32)> = HashMap::new();
            let mut max_layer_overhead = 0usize;
            let mut cached_sub_ptrs: HashSet<usize> = HashSet::new();
            let mut last_use: HashMap<String, usize> = HashMap::new();
            let mut dep_list: Vec<String> = Vec::new();
            let mut stamps: Vec<(String, FileStamp)> = vec![(key.to_string(), desc_stamp)];
            for (index, (layer_key, layer)) in prepared.layers.iter().enumerate() {
                last_use.insert(layer_key.clone(), index);
                let (lw, lh) = if let Some(&dims) = unique_dims.get(layer_key) {
                    dims
                } else {
                    dep_list.push(layer_key.clone());
                    let layer_stamp = probe_virtual_file_stamp(layer_key, asset_root, overlay);
                    stamps.push((layer_key.clone(), layer_stamp));
                    let dims = if let Some(cached) =
                        self.get_fresh_cached(layer_key, asset_root, overlay)
                    {
                        cached_sub_ptrs.insert(Arc::as_ptr(&cached) as usize);
                        // N3 + R4b P1: use the recorded decode peak so warm and cold admission match.
                        let work = self
                            .cached_work_bytes(layer_key)
                            .unwrap_or(cached.rgba.len());
                        max_layer_overhead =
                            max_layer_overhead.max(work.saturating_sub(cached.rgba.len()));
                        (cached.width, cached.height)
                    } else {
                        let bytes = read_virtual_bytes(layer_key, asset_root, overlay)?;
                        let fp = measure_raster_decode_footprint(layer_key, &bytes)?;
                        max_layer_overhead = max_layer_overhead.max(fp.conversion_overhead_bytes());
                        (fp.width, fp.height)
                    };
                    unique_dims.insert(layer_key.clone(), dims);
                    dims
                };
                validate_layer_source_rect(layer, lw, lh)?;
            }

            // Step 2: Deterministic request admission & canvas budget check (independent of cache warmth: N3).
            let (canvas_w, canvas_h) = if let Some([w, h]) = prepared.size {
                (w, h)
            } else {
                let (first_path, first_layer) = prepared
                    .layers
                    .first()
                    .ok_or_else(|| format!("composite texture `{key}` has no layers"))?;
                if let Some([_, _, rw, rh]) = first_layer.rect {
                    (rw, rh)
                } else {
                    unique_dims[first_path]
                }
            };
            let (canvas_bytes, total_work_bytes) = preflight_composite_request_budget(
                key,
                canvas_w,
                canvas_h,
                &unique_dims,
                max_layer_overhead,
                max_request_bytes,
            )?;
            // P1-5 / Reg2: Pre-evict unrelated LRU entries BEFORE allocating canvas / sub-layers
            // whenever cache-resident allocations + composite work would exceed `max_request_bytes`.
            while self
                .unpinned_cached_bytes(&cached_sub_ptrs)
                .saturating_add(total_work_bytes)
                > max_request_bytes
            {
                if !self.evict_oldest_unpinned(&cached_sub_ptrs) {
                    break;
                }
            }
            let mut canvas = vec![0u8; canvas_bytes];

            // Step 3: Stream layers into canvas via Arc-pinned handles; keep repeated layers pinned
            // until their last use (bounded by max_request_bytes) so LRU eviction can never break
            // active composition (T1 + T7).
            let mut pinned_repeated: HashMap<String, Arc<DecodedRgbaImage>> = HashMap::new();
            let mut retained_bytes = canvas_bytes;

            for (index, (layer_key, layer)) in prepared.layers.iter().enumerate() {
                let keep_after = last_use.get(layer_key).copied().unwrap_or(index) > index;
                let img: Arc<DecodedRgbaImage> = if let Some(pinned) = pinned_repeated.get(layer_key)
                {
                    Arc::clone(pinned)
                } else {
                    let layer_budget = max_request_bytes.saturating_sub(retained_bytes);
                    let loaded =
                        self.get_or_load_layer(layer_key, asset_root, overlay, layer_budget)?;
                    if keep_after
                        && retained_bytes.saturating_add(loaded.rgba.len()) <= max_request_bytes
                    {
                        retained_bytes += loaded.rgba.len();
                        pinned_repeated.insert(layer_key.clone(), Arc::clone(&loaded));
                    }
                    loaded
                };

                blend_layer_into_canvas(&mut canvas, canvas_w, canvas_h, &img, layer)?;

                if !keep_after
                    && let Some(removed) = pinned_repeated.remove(layer_key)
                {
                    retained_bytes = retained_bytes.saturating_sub(removed.rgba.len());
                }
            }

            let composed = Arc::new(DecodedRgbaImage {
                width: canvas_w,
                height: canvas_h,
                rgba: canvas,
                texture_type: prepared.texture_type,
                color_space: prepared.color_space,
            });
            // Reg3: Register dependency metadata ONLY after successful cache admission so
            // oversized uncached composites never accumulate unbounded metadata outside LRU bounds.
            if self.insert_entry(key.to_string(), Arc::clone(&composed), total_work_bytes, stamps) {
                self.record_dependencies(key, dep_list);
            }
            return Ok(composed);
        }

        let stamp = probe_virtual_file_stamp(key, asset_root, overlay);
        let bytes = read_virtual_bytes(key, asset_root, overlay)?;
        // R4b P1: preflight the native source pixel format so admission reflects the TRUE decode
        // peak (e.g. Rgba16 source + Rgba8 destination live simultaneously), not just RGBA8 output.
        let footprint = measure_raster_decode_footprint(key, &bytes)?;
        let needed = footprint.output_bytes;
        let peak = footprint.peak_bytes;
        check_decode_footprint_budget(key, &footprint, max_request_bytes)?;
        // Pre-evict LRU entries BEFORE allocating `decoded` whenever cache-resident bytes +
        // `needed` would exceed `self.max_bytes` (when cacheable) or cache-resident bytes + the
        // true decode `peak` would exceed `max_request_bytes` (top-level).
        if needed <= self.max_bytes {
            while self.entries.len() >= self.max_entries
                || (self.total_bytes.saturating_add(needed) > self.max_bytes && !self.lru.is_empty())
            {
                if let Some(evict) = self.lru.pop_front() {
                    self.remove_entry(&evict);
                } else {
                    break;
                }
            }
        }
        if allow_descriptor {
            while self.total_bytes.saturating_add(peak) > max_request_bytes && !self.lru.is_empty()
            {
                if let Some(evict) = self.lru.pop_front() {
                    self.remove_entry(&evict);
                } else {
                    break;
                }
            }
        }
        let decoded = Arc::new(decode_raw_image_bytes_with_footprint(key, &bytes, &footprint)?);
        let _ = self.insert_entry(
            key.to_string(),
            Arc::clone(&decoded),
            peak,
            vec![(key.to_string(), stamp)],
        );
        Ok(decoded)
    }

    fn record_dependencies(&mut self, descriptor_key: &str, layers: Vec<String>) {
        if let Some(old_deps) = self.dependencies.remove(descriptor_key) {
            for dep in old_deps {
                if let Some(set) = self.dependents.get_mut(&dep) {
                    set.remove(descriptor_key);
                    if set.is_empty() {
                        self.dependents.remove(&dep);
                    }
                }
            }
        }
        for dep in &layers {
            self.dependents
                .entry(dep.clone())
                .or_default()
                .insert(descriptor_key.to_string());
        }
        self.dependencies.insert(descriptor_key.to_string(), layers);
    }

    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.lru.iter().position(|p| p == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key.to_string());
    }

    fn remove_entry(&mut self, key: &str) {
        if let Some(removed) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        }
        if let Some(pos) = self.lru.iter().position(|p| p == key) {
            self.lru.remove(pos);
        }
        if let Some(old_deps) = self.dependencies.remove(key) {
            for dep in old_deps {
                if let Some(set) = self.dependents.get_mut(&dep) {
                    set.remove(key);
                    if set.is_empty() {
                        self.dependents.remove(&dep);
                    }
                }
            }
        }
    }

    fn insert_entry(
        &mut self,
        key: String,
        value: Arc<DecodedRgbaImage>,
        work_bytes: usize,
        stamps: Vec<(String, FileStamp)>,
    ) -> bool {
        let value_bytes = value.rgba.len();
        // If a single image exceeds the entire cache byte budget, don't evict everything only to
        // fail caching it — remove any stale entry + dependency metadata and return uncached.
        if value_bytes > self.max_bytes {
            self.remove_entry(&key);
            return false;
        }

        if let Some(existing) = self.entries.get_mut(&key) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(existing.bytes)
                .saturating_add(value_bytes);
            existing.image = value;
            existing.bytes = value_bytes;
            existing.work_bytes = work_bytes;
            existing.stamps = stamps;
            self.touch(&key);
            self.evict_over_budget();
            return self.entries.contains_key(&key);
        }

        while self.entries.len() >= self.max_entries
            || (self.total_bytes.saturating_add(value_bytes) > self.max_bytes
                && !self.lru.is_empty())
        {
            if let Some(evict) = self.lru.pop_front() {
                self.remove_entry(&evict);
            } else {
                break;
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(value_bytes);
        self.lru.push_back(key.clone());
        self.entries.insert(
            key,
            CachedImageEntry {
                image: value,
                bytes: value_bytes,
                work_bytes,
                stamps,
            },
        );
        true
    }

    fn evict_over_budget(&mut self) {
        while self.entries.len() > self.max_entries
            || (self.total_bytes > self.max_bytes && self.lru.len() > 1)
        {
            if let Some(evict) = self.lru.pop_front() {
                self.remove_entry(&evict);
            } else {
                break;
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.clear();
        self.total_bytes = 0;
        self.dependencies.clear();
        self.dependents.clear();
    }
}

/// Builds a header-only PNG (valid signature + IHDR + IDAT chunk start, no decodable pixel data)
/// so decode-footprint admission can be tested for huge inputs without encoding huge images.
#[cfg(test)]
pub(crate) fn png_header_only_test_bytes(
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc_input = kind.to_vec();
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc_input);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[bit_depth, color_type, 0, 0, 0]);
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &[0x78, 0x9c]);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hiraku_editor_tex_decode_{prefix}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_solid_png(path: &Path, width: u32, height: u32, rgba: [u8; 4]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create png parent dir");
        }
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        img.save(path).expect("save png");
    }

    fn encode_png_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    #[test]
    fn decode_composite_texture_hson_applies_replace_multiply_normal_and_offset() {
        let dir = unique_temp_dir("composite");
        let stand_dir = dir.join("textures/stand");
        write_solid_png(&stand_dir.join("bases/base.png"), 8, 8, [200, 100, 50, 255]);
        let mut diff = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 220, 40, 255]));
        diff.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        fs::create_dir_all(stand_dir.join("diffs")).unwrap();
        diff.save(stand_dir.join("diffs/diff.png")).unwrap();
        write_solid_png(&stand_dir.join("diffs/mul.png"), 4, 4, [128, 255, 255, 255]);

        let desc_path = stand_dir.join("pose_01.texture.hson");
        fs::write(
            &desc_path,
            r#".{
                name: "stand/pose_01",
                layers: [
                    .{ image: "bases/base.png" },
                    .{ image: "diffs/diff.png", offset: (2, 3), blend: "replace" },
                    .{ image: "diffs/mul.png", offset: (4, 0), blend: "multiply" },
                ],
            }"#,
        )
        .unwrap();

        let mut cache = DecodedImageCache::default();
        let decoded = cache
            .get_or_load_virtual("textures/stand/pose_01.texture.hson", &dir, None, 1)
            .expect("composite .texture.hson decodes");
        assert_eq!((decoded.width, decoded.height), (8, 8));

        let px = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * decoded.width + x) * 4) as usize;
            [
                decoded.rgba[i],
                decoded.rgba[i + 1],
                decoded.rgba[i + 2],
                decoded.rgba[i + 3],
            ]
        };

        assert_eq!(px(0, 0), [200, 100, 50, 255]);
        assert_eq!(px(2, 3), [0, 0, 0, 0]);
        assert_eq!(px(3, 4), [20, 220, 40, 255]);
        let mul_px = px(5, 1);
        assert!((mul_px[0] as i32 - 100).abs() <= 1, "mul_px={mul_px:?}");
        assert_eq!(mul_px[1], 100);
        assert_eq!(mul_px[2], 50);
        assert_eq!(mul_px[3], 255);

        // Shared base image stayed cached in LRU under its virtual key.
        assert!(cache.get("textures/stand/bases/base.png").is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t1_rejects_oversized_canvas_and_enforces_byte_bounded_cache_and_layer_cap() {
        // 16384 x 16384 = 1 GiB exceeds 256 MiB pixel/byte budget.
        assert!(checked_rgba_byte_len(16_384, 16_384).is_err());
        // 8192 x 8192 = 256 MiB fits budget.
        assert_eq!(checked_rgba_byte_len(8192, 8192).unwrap(), 256 * 1024 * 1024);

        // Exceeding MAX_COMPOSITE_LAYERS is rejected.
        let too_many: Vec<CompositeLayerFile> = (0..=MAX_COMPOSITE_LAYERS)
            .map(|_| CompositeLayerFile {
                image: "a.png".into(),
                offset: [0, 0],
                rect: None,
                blend: CompositeBlendMode::Normal,
                opacity: 1.0,
                color: [255, 255, 255, 255],
            })
            .collect();
        assert!(validate_composite_definition(None, &too_many).is_err());

        // Byte-bounded cache eviction drops older entries when total_bytes exceeds max_bytes.
        let dir = unique_temp_dir("byte_cache");
        write_solid_png(&dir.join("textures/a.png"), 10, 10, [10, 20, 30, 255]); // 400 B
        write_solid_png(&dir.join("textures/b.png"), 10, 10, [40, 50, 60, 255]); // 400 B
        write_solid_png(&dir.join("textures/c.png"), 10, 10, [70, 80, 90, 255]); // 400 B

        let mut cache = DecodedImageCache::with_limits(64, 900); // fits at most 2 * 400 B = 800 B
        let a = cache
            .get_or_load_virtual("textures/a.png", &dir, None, 1)
            .unwrap();
        let b = cache
            .get_or_load_virtual("textures/b.png", &dir, None, 1)
            .unwrap();
        assert_eq!(cache.entry_count(), 2);
        assert_eq!(cache.total_bytes(), 800);
        let _c = cache
            .get_or_load_virtual("textures/c.png", &dir, None, 1)
            .unwrap();
        assert_eq!(cache.entry_count(), 2);
        assert!(cache.total_bytes() <= 900);
        assert!(cache.get("textures/a.png").is_none());
        // T7: pinned Arc `a` and `b` remain valid even after eviction.
        assert_eq!(a.rgba[0], 10);
        assert_eq!(b.rgba[0], 40);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t1_validates_source_rects_before_canvas_allocation_and_deduplicates_layers() {
        let dir = unique_temp_dir("rect_preflight");
        write_solid_png(&dir.join("textures/small.png"), 4, 4, [10, 20, 30, 255]);
        fs::write(
            dir.join("textures/bad_rect.texture.hson"),
            r#".{
                name: "bad_rect",
                size: (4096, 4096),
                layers: [
                    .{ image: "small.png", rect: [2, 2, 10, 10] },
                ],
            }"#,
        )
        .unwrap();
        let err = decode_virtual_texture_rgba("textures/bad_rect.texture.hson", &dir, None)
            .expect_err("out-of-bounds layer rect must fail before canvas allocation");
        assert!(err.contains("exceeds source image"));

        // Repeated references to the same layer decode cleanly and reuse the decoded image.
        let repeated_layers: String = (0..16)
            .map(|i| format!(".{{ image: \"small.png\", offset: ({}, 0) }}", i % 4))
            .collect::<Vec<_>>()
            .join(",\n");
        fs::write(
            dir.join("textures/repeated.texture.hson"),
            format!(".{{ name: \"repeated\", layers: [ {repeated_layers} ] }}"),
        )
        .unwrap();
        let img = decode_virtual_texture_rgba("textures/repeated.texture.hson", &dir, None)
            .expect("repeated layer paths decode cleanly");
        assert_eq!((img.width, img.height), (4, 4));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t3_bevy_image_to_rgba8_slices_exact_base_mip_level_and_rejects_arrays() {
        // Multi-mip 4x4 image: level 0 = 64 bytes, level 1 (2x2) = 16 bytes, level 2 (1x1) = 4 bytes = 84 bytes total.
        let mut data = vec![200u8; 64];
        data.extend_from_slice(&[55u8; 20]); // trailing mip levels
        let mut multi_mip = Image::new_uninit(
            bevy::render::render_resource::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            TextureFormat::Rgba8UnormSrgb,
            bevy::asset::RenderAssetUsages::MAIN_WORLD,
        );
        multi_mip.texture_descriptor.mip_level_count = 3;
        multi_mip.data = Some(data);

        let decoded = bevy_image_to_rgba8("test.uastc.ktx2", multi_mip)
            .expect("multi-mip UASTC image slices cleanly");
        assert_eq!((decoded.width, decoded.height), (4, 4));
        assert_eq!(decoded.rgba.len(), 64, "trailing mip bytes must be sliced off");
        assert_eq!(decoded.color_space, PreviewColorSpace::Srgb);

        // Resulting buffer must construct a 1-level Bevy Image without panicking.
        let bevy_img = Image::new(
            bevy::render::render_resource::Extent3d {
                width: decoded.width,
                height: decoded.height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            decoded.rgba.clone(),
            decoded.bevy_texture_format(),
            bevy::asset::RenderAssetUsages::RENDER_WORLD,
        );
        assert_eq!(bevy_img.size(), UVec2::new(4, 4));

        // Linear UASTC preserves PreviewColorSpace::Linear.
        let linear_img = Image::new(
            bevy::render::render_resource::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            vec![128u8; 16],
            TextureFormat::Rgba8Unorm,
            bevy::asset::RenderAssetUsages::MAIN_WORLD,
        );
        let decoded_linear = bevy_image_to_rgba8("mask.uastc.ktx2", linear_img).unwrap();
        assert_eq!(decoded_linear.color_space, PreviewColorSpace::Linear);

        // 2D array texture must be rejected.
        let mut array_img = Image::new_uninit(
            bevy::render::render_resource::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 2,
            },
            TextureDimension::D2,
            TextureFormat::Rgba8UnormSrgb,
            bevy::asset::RenderAssetUsages::MAIN_WORLD,
        );
        array_img.data = Some(vec![0u8; 32]);
        assert!(bevy_image_to_rgba8("array.ktx2", array_img).is_err());
    }

    #[test]
    fn t4_t5_t8_authoritative_catalog_path_containment_and_overlay_consistency() {
        let dir = unique_temp_dir("t4_t5_t8");
        let outside = unique_temp_dir("t4_outside");
        fs::write(dir.join("settings.hson"), ".{}\n").unwrap();
        write_solid_png(&outside.join("secret.png"), 4, 4, [255, 0, 255, 255]);
        write_solid_png(&dir.join("textures/stand/base.png"), 8, 8, [10, 20, 30, 255]);
        write_solid_png(&dir.join("textures/stand/diff.png"), 4, 4, [240, 10, 10, 255]);

        // T5: Custom `name` and atlas `regions` on a composite descriptor whose filename does NOT
        // match the logical texture ID.
        fs::write(
            dir.join("textures/stand/actual_file.texture.hson"),
            r#".{
                name: "aliases/custom_hero",
                textureType: "color",
                colorSpace: "linear",
                layers: [
                    .{ image: "base.png" },
                    .{ image: "diff.png", offset: (4, 0), blend: "replace" },
                ],
                regions: .{
                    "aliases/right_half": [4, 0, 4, 4],
                },
            }"#,
        )
        .unwrap();

        let catalog = hiraku_engine::authoring::AuthoringPreviewCatalog::load(&dir)
            .expect("load preview catalog");

        let spec_alias = catalog
            .resolve_texture("aliases/custom_hero")
            .expect("custom alias resolves authoritatively");
        assert_eq!(
            spec_alias.virtual_path,
            "textures/stand/actual_file.texture.hson"
        );
        assert_eq!(spec_alias.rect, None);
        assert_eq!(spec_alias.color_space, PreviewColorSpace::Linear);
        assert_eq!(spec_alias.texture_type, PreviewTextureType::Color);

        let spec_region = catalog
            .resolve_texture("aliases/right_half")
            .expect("composite atlas region resolves authoritatively");
        assert_eq!(
            spec_region.virtual_path,
            "textures/stand/actual_file.texture.hson"
        );
        assert_eq!(spec_region.rect, Some([4.0, 0.0, 4.0, 4.0]));
        assert_eq!(spec_region.color_space, PreviewColorSpace::Linear);

        let composed = decode_virtual_texture_rgba(&spec_region.virtual_path, &dir, None)
            .expect("decode composite");
        assert_eq!(composed.color_space, PreviewColorSpace::Linear);
        let cropped = crop_decoded_rgba(&composed, spec_region.rect.unwrap(), &spec_region.texture_id)
            .expect("crop composite atlas region");
        assert_eq!((cropped.width, cropped.height), (4, 4));
        assert_eq!(&cropped.rgba[0..4], &[240, 10, 10, 255]);

        // T4: Reject path traversal and rooted paths (matching engine composite.rs).
        assert!(decode_virtual_texture_rgba("../secret.png", &dir, None).is_err());
        assert!(decode_virtual_texture_rgba("/textures/stand/base.png", &dir, None).is_err());
        assert!(
            decode_texture_rgba_with_overlay(&outside.join("secret.png"), Some(&dir), None)
                .is_err()
        );

        fs::write(
            dir.join("textures/stand/escape.texture.hson"),
            r#".{ name: "bad/escape", layers: [ .{ image: "../../../secret.png" } ] }"#,
        )
        .unwrap();
        assert!(
            decode_virtual_texture_rgba("textures/stand/escape.texture.hson", &dir, None).is_err()
        );

        fs::write(
            dir.join("textures/stand/rooted.texture.hson"),
            r#".{ name: "bad/rooted", layers: [ .{ image: "/textures/stand/base.png" } ] }"#,
        )
        .unwrap();
        assert!(
            decode_virtual_texture_rgba("textures/stand/rooted.texture.hson", &dir, None).is_err()
        );

        // T8: Redirected descriptor keeps virtual parent for relative layers, AND dimension
        // measurement reads overlay-aware bytes instead of stale disk dimensions!
        let redirected_desc = outside.join("redirected_pose.texture.hson");
        fs::write(
            &redirected_desc,
            r#".{
                name: "aliases/redirected",
                layers: [
                    .{ image: "base.png" },
                    .{ image: "diff.png", offset: (0, 0), blend: "replace" },
                ],
            }"#,
        )
        .unwrap();
        let mut overlay = VfsOverlay::default();
        overlay.redirect_file("textures/stand/redirected.texture.hson", redirected_desc);
        // Replace base.png in-memory overlay with 16x12 green PNG (disk still has 8x8!).
        overlay.insert_bytes(
            "textures/stand/base.png",
            encode_png_bytes(16, 12, [0, 255, 0, 255]),
        );

        let redirected_spec = TexturePreviewSpec {
            texture_id: "aliases/redirected".into(),
            virtual_path: "textures/stand/redirected.texture.hson".into(),
            descriptor_path: Some("textures/stand/redirected.texture.hson".into()),
            image_path: outside.join("redirected_pose.texture.hson"),
            rect: None,
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };
        let measured = measure_texture_preview_dimensions(&redirected_spec, Some(&dir), Some(&overlay))
            .expect("overlay-aware measurement succeeds");
        assert_eq!(
            measured,
            Vec2::new(16.0, 12.0),
            "must measure overlay 16x12 base, not stale 8x8 disk base"
        );
        let decoded_redir = decode_virtual_texture_rgba(
            "textures/stand/redirected.texture.hson",
            &dir,
            Some(&overlay),
        )
        .expect("redirected descriptor resolves relative layers in virtual namespace");
        assert_eq!((decoded_redir.width, decoded_redir.height), (16, 12));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn t6_cache_invalidates_on_revision_change_and_transitive_layer_invalidation() {
        let dir = unique_temp_dir("t6_invalidation");
        write_solid_png(&dir.join("textures/base.png"), 4, 4, [10, 20, 30, 255]);
        write_solid_png(&dir.join("textures/diff.png"), 4, 4, [200, 0, 0, 255]);
        fs::write(
            dir.join("textures/comp.texture.hson"),
            r#".{
                name: "comp",
                layers: [
                    .{ image: "base.png" },
                    .{ image: "diff.png", blend: "replace" },
                ],
            }"#,
        )
        .unwrap();

        let mut cache = DecodedImageCache::default();
        let v1 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, None, 1)
            .unwrap();
        assert_eq!(&v1.rgba[0..4], &[200, 0, 0, 255]);

        // Same-path edit on diff.png.
        write_solid_png(&dir.join("textures/diff.png"), 4, 4, [0, 220, 50, 255]);

        // Transitive invalidation of `textures/diff.png` invalidates `textures/comp.texture.hson` too!
        cache.invalidate_path("textures/diff.png");
        assert!(cache.get("textures/diff.png").is_none());
        assert!(cache.get("textures/comp.texture.hson").is_none());

        let v2 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, None, 1)
            .unwrap();
        assert_eq!(&v2.rgba[0..4], &[0, 220, 50, 255]);

        // Revision bump also invalidates same-path edits cleanly.
        write_solid_png(&dir.join("textures/diff.png"), 4, 4, [10, 10, 240, 255]);
        let v3 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, None, 2)
            .unwrap();
        assert_eq!(&v3.rgba[0..4], &[10, 10, 240, 255]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t9_rejects_nested_texture_hson_even_with_warm_cache() {
        let dir = unique_temp_dir("t9_nested");
        write_solid_png(&dir.join("textures/base.png"), 4, 4, [10, 20, 30, 255]);
        fs::write(
            dir.join("textures/inner.texture.hson"),
            r#".{ name: "inner", layers: [ .{ image: "base.png" } ] }"#,
        )
        .unwrap();
        fs::write(
            dir.join("textures/outer.texture.hson"),
            r#".{ name: "outer", layers: [ .{ image: "inner.texture.hson" } ] }"#,
        )
        .unwrap();

        // Warm the cache with `inner.texture.hson` first.
        let mut cache = DecodedImageCache::default();
        let _ = cache
            .get_or_load_virtual("textures/inner.texture.hson", &dir, None, 1)
            .expect("top-level inner descriptor decodes");
        assert!(cache.get("textures/inner.texture.hson").is_some());

        // Nested `.texture.hson` must still be rejected even with warm cache.
        let err = cache
            .get_or_load_virtual("textures/outer.texture.hson", &dir, None, 1)
            .expect_err("nested .texture.hson layer must be rejected");
        assert!(err.contains("nested `.texture.hson`"));

        // Direct uncached path also rejects nested `.texture.hson`.
        assert!(
            decode_virtual_texture_rgba("textures/outer.texture.hson", &dir, None).is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t11_premultiplied_linear_resize_avoids_dark_fringes_and_respects_color_space() {
        // 4x2 image: left 2 cols opaque white, right 2 cols transparent black.
        let mut rgba = Vec::with_capacity(4 * 2 * 4);
        for _y in 0..2 {
            for x in 0..4 {
                if x < 2 {
                    rgba.extend_from_slice(&[255, 255, 255, 255]);
                } else {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        let src = DecodedRgbaImage {
            width: 4,
            height: 2,
            rgba,
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };
        let resized = resize_rgba_premultiplied_linear(&src, 1, 1).expect("resize succeeds");
        assert_eq!((resized.width, resized.height), (1, 1));
        // Premultiplied unpremultiply preserves pure white RGB [255, 255, 255] with ~50% alpha,
        // NOT dark grey [128, 128, 128] fringe!
        assert!(resized.rgba[0] >= 250, "r={}", resized.rgba[0]);
        assert!(resized.rgba[1] >= 250, "g={}", resized.rgba[1]);
        assert!(resized.rgba[2] >= 250, "b={}", resized.rgba[2]);
        assert!((resized.rgba[3] as i32 - 128).abs() <= 2, "a={}", resized.rgba[3]);

        // Opaque 2x1 white + black: sRGB linear average -> 0.5 linear -> ~188 sRGB;
        // Linear texture average -> 0.5 linear -> ~128 linear!
        let bw_srgb = DecodedRgbaImage {
            width: 2,
            height: 1,
            rgba: vec![255, 255, 255, 255, 0, 0, 0, 255],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };
        let srgb_mid = resize_rgba_premultiplied_linear(&bw_srgb, 1, 1).unwrap();
        assert!((srgb_mid.rgba[0] as i32 - 188).abs() <= 2, "srgb_mid={:?}", srgb_mid.rgba);

        let bw_linear = DecodedRgbaImage {
            width: 2,
            height: 1,
            rgba: vec![255, 255, 255, 255, 0, 0, 0, 255],
            texture_type: PreviewTextureType::Data,
            color_space: PreviewColorSpace::Linear,
        };
        let lin_mid = resize_rgba_premultiplied_linear(&bw_linear, 1, 1).unwrap();
        assert!((lin_mid.rgba[0] as i32 - 128).abs() <= 1, "lin_mid={:?}", lin_mid.rgba);
        assert_eq!(lin_mid.color_space, PreviewColorSpace::Linear);
    }

    #[test]
    fn t12_additive_blend_ignores_invisible_destination_rgb_and_matches_engine() {
        // Destination pixel has hidden red RGB [255, 0, 0] with alpha 0 (completely invisible!).
        let mut canvas = vec![255u8, 0, 0, 0];
        let src = DecodedRgbaImage {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 255, 128],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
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
        // Hidden red must NOT be revived; output should be pure blue with alpha ~128.
        assert_eq!(canvas[0], 0, "invisible dest R must not revive: {canvas:?}");
        assert_eq!(canvas[1], 0);
        assert_eq!(canvas[2], 255);
        assert_eq!(canvas[3], 128);

        // On an opaque destination [100, 50, 20, 255], adding [100, 100, 100, 128] adds ~50.
        let mut opaque_canvas = vec![100u8, 50, 20, 255];
        let glow = DecodedRgbaImage {
            width: 1,
            height: 1,
            rgba: vec![100, 100, 100, 128],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };
        blend_layer_into_canvas(&mut opaque_canvas, 1, 1, &glow, &layer).unwrap();
        assert!((opaque_canvas[0] as i32 - 150).abs() <= 1, "{opaque_canvas:?}");
        assert!((opaque_canvas[1] as i32 - 100).abs() <= 1, "{opaque_canvas:?}");
        assert!((opaque_canvas[2] as i32 - 70).abs() <= 1, "{opaque_canvas:?}");
        assert_eq!(opaque_canvas[3], 255);
    }

    #[test]
    fn t13_rejects_unconfigured_formats_cleanly() {
        for bad in ["sprite.webp", "sprite.bmp", "sprite.tga", "sprite.ktx2"] {
            let err = decode_raw_image_bytes(bad, &[0u8; 32])
                .expect_err("unconfigured format must fail cleanly");
            assert!(err.contains("unsupported texture format"), "{bad}: {err}");
        }
    }

    #[test]
    fn n3_composite_admission_is_deterministic_independent_of_cache_warmth() {
        let dir = unique_temp_dir("n3_warm_vs_cold");
        // Four unique 16x16 layers (1024 B each) + 16x16 canvas (1024 B) = 5120 B total.
        // With a 4096 B request budget, BOTH cold and warm caches must reject identically!
        // With a 5120 B request budget, BOTH cold and warm caches must accept identically!
        for name in ["l1.png", "l2.png", "l3.png", "l4.png"] {
            write_solid_png(&dir.join("textures").join(name), 16, 16, [100, 120, 140, 255]);
        }
        fs::write(
            dir.join("textures/over_budget.texture.hson"),
            r#".{
                name: "over_budget",
                size: (16, 16),
                layers: [
                    .{ image: "l1.png" },
                    .{ image: "l2.png" },
                    .{ image: "l3.png" },
                    .{ image: "l4.png" },
                ],
            }"#,
        )
        .unwrap();

        // Cold uncached path rejects at 4096 B budget.
        assert!(
            decode_virtual_texture_rgba_with_budget(
                "textures/over_budget.texture.hson",
                &dir,
                None,
                4096,
            )
            .is_err()
        );

        // Cold cached path rejects at 4096 B budget.
        let mut cold_cache = DecodedImageCache::with_limits(64, 1024 * 1024).with_request_budget(4096);
        assert!(
            cold_cache
                .get_or_load_virtual("textures/over_budget.texture.hson", &dir, None, 1)
                .is_err()
        );

        // Warm cached path: pre-warm ALL 4 layers in cache first!
        let mut warm_cache = DecodedImageCache::with_limits(64, 1024 * 1024).with_request_budget(4096);
        for name in ["l1.png", "l2.png", "l3.png", "l4.png"] {
            let key = format!("textures/{name}");
            warm_cache
                .get_or_load_virtual(&key, &dir, None, 1)
                .expect("individual layer pre-warms");
            assert!(warm_cache.get(&key).is_some());
        }
        // Even with every layer warm in cache, admission MUST still reject identically to cold!
        let warm_err = warm_cache
            .get_or_load_virtual("textures/over_budget.texture.hson", &dir, None, 1)
            .expect_err("warm cache must produce the exact same reject decision as cold cache");
        assert!(warm_err.contains("exceeds per-request decode budget"));

        // At 5120 B budget, BOTH cold and warm accept identically.
        assert!(
            decode_virtual_texture_rgba_with_budget(
                "textures/over_budget.texture.hson",
                &dir,
                None,
                5120,
            )
            .is_ok()
        );
        let mut warm_ok = DecodedImageCache::with_limits(64, 1024 * 1024).with_request_budget(5120);
        for name in ["l1.png", "l2.png", "l3.png", "l4.png"] {
            warm_ok
                .get_or_load_virtual(&format!("textures/{name}"), &dir, None, 1)
                .unwrap();
        }
        assert!(
            warm_ok
                .get_or_load_virtual("textures/over_budget.texture.hson", &dir, None, 1)
                .is_ok()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn t4_rejects_symlink_escaping_asset_root_while_allowing_explicit_overlay_redirect() {
        use std::os::unix::fs::symlink;

        let dir = unique_temp_dir("t4_symlink_root");
        let outside = unique_temp_dir("t4_symlink_outside");
        let secret = outside.join("secret.png");
        write_solid_png(&secret, 4, 4, [255, 0, 128, 255]);
        fs::create_dir_all(dir.join("textures")).unwrap();

        // Direct file symlink inside asset_root pointing outside asset_root.
        symlink(&secret, dir.join("textures/escape_link.png")).expect("create file symlink");
        let file_err = decode_virtual_texture_rgba("textures/escape_link.png", &dir, None)
            .expect_err("file symlink escaping asset_root must be rejected");
        assert!(file_err.contains("escapes project asset root"), "{file_err}");

        // Directory symlink inside asset_root pointing outside asset_root.
        symlink(&outside, dir.join("textures/escape_dir")).expect("create dir symlink");
        let dir_err = decode_virtual_texture_rgba("textures/escape_dir/secret.png", &dir, None)
            .expect_err("dir symlink escaping asset_root must be rejected");
        assert!(dir_err.contains("escapes project asset root"), "{dir_err}");

        // Explicit authorized VfsOverlay redirect to outside file IS allowed.
        let mut overlay = VfsOverlay::default();
        overlay.redirect_file("textures/authorized.png", secret);
        let decoded = decode_virtual_texture_rgba("textures/authorized.png", &dir, Some(&overlay))
            .expect("explicit overlay redirect remains authorized");
        assert_eq!(&decoded.rgba[0..4], &[255, 0, 128, 255]);

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn t6_freshness_stamps_detect_same_path_disk_edit_redirect_edit_and_late_file_creation() {
        let dir = unique_temp_dir("t6_freshness");
        let outside = unique_temp_dir("t6_redirect_target");
        write_solid_png(&dir.join("textures/base.png"), 4, 4, [10, 20, 30, 255]);
        write_solid_png(&dir.join("textures/diff.png"), 4, 4, [200, 10, 10, 255]);
        fs::write(
            dir.join("textures/comp.texture.hson"),
            r#".{
                name: "comp",
                layers: [
                    .{ image: "base.png" },
                    .{ image: "diff.png", blend: "replace" },
                ],
            }"#,
        )
        .unwrap();

        let mut cache = DecodedImageCache::default();
        let v1 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, None, 1)
            .unwrap();
        assert_eq!(&v1.rgba[0..4], &[200, 10, 10, 255]);

        // 1. Same-path disk edit WITHOUT bumping assets_revision (change pixel pattern so byte
        // length + mtime both change deterministically on every filesystem).
        let mut edited_diff = image::RgbaImage::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                edited_diff.put_pixel(x, y, image::Rgba([0, 230, (x * 40 + y * 20) as u8, 255]));
            }
        }
        edited_diff.save(dir.join("textures/diff.png")).unwrap();

        let v2 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, None, 1)
            .expect("same-path disk edit invalidates cached composite automatically");
        assert_eq!(v2.rgba[0], 0);
        assert_eq!(v2.rgba[1], 230);

        // 2. Redirect-target edit changes overlay_fingerprint AND invalidates DecodedImageCache!
        let redir_target = outside.join("temp_layer.png");
        write_solid_png(&redir_target, 4, 4, [10, 10, 240, 255]);
        let mut overlay = VfsOverlay::default();
        overlay.redirect_file("textures/diff.png", redir_target.clone());
        let fp1 = overlay_fingerprint(Some(&overlay));
        let r1 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, Some(&overlay), 1)
            .unwrap();
        assert_eq!(&r1.rgba[0..4], &[10, 10, 240, 255]);

        // Edit redirect target file in place (no change to overlay map, no revision bump!).
        let mut edited_redir = image::RgbaImage::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                edited_redir.put_pixel(x, y, image::Rgba([250, 200, (x * 30 + y * 50) as u8, 255]));
            }
        }
        edited_redir.save(&redir_target).unwrap();
        let fp2 = overlay_fingerprint(Some(&overlay));
        assert_ne!(fp1, fp2, "overlay_fingerprint must track redirect target file freshness");
        let r2 = cache
            .get_or_load_virtual("textures/comp.texture.hson", &dir, Some(&overlay), 1)
            .unwrap();
        assert_eq!(r2.rgba[0], 250);
        assert_eq!(r2.rgba[1], 200);

        // 3. Missing-then-created file transitions FileStamp::Missing -> FileStamp::Disk.
        let missing_stamps =
            collect_virtual_texture_dependency_stamps("textures/late.png", &dir, None);
        assert_eq!(missing_stamps[0].1, FileStamp::Missing);
        assert!(!dependency_stamps_changed(&missing_stamps, &dir, None));
        write_solid_png(&dir.join("textures/late.png"), 2, 2, [42, 84, 126, 255]);
        assert!(dependency_stamps_changed(&missing_stamps, &dir, None));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn t1_streaming_resize_handles_extreme_downscale_and_encoded_size_cap() {
        // Test extreme vertical downscale (> 64x) hitting the streaming single-row accumulator path.
        let mut tall = Vec::with_capacity(4 * 256 * 4);
        for y in 0..256 {
            for _x in 0..4 {
                if y < 128 {
                    tall.extend_from_slice(&[255, 255, 255, 255]);
                } else {
                    tall.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        let src = DecodedRgbaImage {
            width: 4,
            height: 256,
            rgba: tall,
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };
        let tiny = resize_rgba_premultiplied_linear(&src, 1, 1).expect("extreme downscale succeeds");
        assert!(tiny.rgba[0] >= 250 && tiny.rgba[1] >= 250 && tiny.rgba[2] >= 250);
        assert!((tiny.rgba[3] as i32 - 128).abs() <= 2, "a={}", tiny.rgba[3]);

        // T1-b: Encoded descriptor cap enforced BEFORE cloning overlay bytes.
        let dir = unique_temp_dir("t1_encoded_cap");
        let mut overlay = VfsOverlay::default();
        overlay.insert_bytes(
            "textures/huge.texture.hson",
            vec![b' '; MAX_DESCRIPTOR_BYTES + 1],
        );
        let err = decode_virtual_texture_rgba("textures/huge.texture.hson", &dir, Some(&overlay))
            .expect_err("oversized descriptor overlay must be rejected");
        assert!(err.contains("exceeds maximum allowed"), "{err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t10_authoritative_color_metadata_precedence_is_consistent() {
        // Explicit sRGB overrides linear default; Data always forces Linear.
        assert_eq!(
            resolve_authoritative_color_metadata(
                PreviewTextureType::Color,
                PreviewColorSpace::Srgb,
            ),
            (PreviewTextureType::Color, PreviewColorSpace::Srgb)
        );
        assert_eq!(
            resolve_authoritative_color_metadata(
                PreviewTextureType::Color,
                PreviewColorSpace::Linear,
            ),
            (PreviewTextureType::Color, PreviewColorSpace::Linear)
        );
        assert_eq!(
            resolve_authoritative_color_metadata(
                PreviewTextureType::Data,
                PreviewColorSpace::Srgb,
            ),
            (PreviewTextureType::Data, PreviewColorSpace::Linear)
        );
        // Applying authoritative sRGB metadata to a linear decoded image preserves sRGB (does NOT force Linear).
        let linear_decoded = DecodedRgbaImage {
            width: 1,
            height: 1,
            rgba: vec![128, 128, 128, 255],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Linear,
        };
        let overridden = linear_decoded
            .with_color_metadata(PreviewTextureType::Color, PreviewColorSpace::Srgb);
        assert_eq!(overridden.color_space, PreviewColorSpace::Srgb);
        assert_eq!(overridden.bevy_texture_format(), TextureFormat::Rgba8UnormSrgb);
    }

    #[test]
    fn reg3_uncached_oversized_composites_do_not_accumulate_dependency_metadata() {
        let dir = unique_temp_dir("reg3_uncached_deps");
        write_solid_png(&dir.join("textures/small.png"), 4, 4, [10, 20, 30, 255]); // 64 bytes
        // Cache holds at most 128 bytes, so a 16x16 composite (1024 bytes) is NEVER admitted to LRU.
        let mut cache = DecodedImageCache::with_limits(8, 128);
        for i in 0..10 {
            let desc = format!("textures/oversized_{i}.texture.hson");
            fs::write(
                dir.join(&desc),
                format!(
                    r#".{{ name: "over_{i}", size: (16, 16), layers: [ .{{ image: "small.png" }} ] }}"#
                ),
            )
            .unwrap();
            let img = cache
                .get_or_load_virtual(&desc, &dir, None, 1)
                .expect("oversized composite still decodes uncached");
            assert_eq!((img.width, img.height), (16, 16));
        }
        assert_eq!(
            cache.dependency_metadata_counts(),
            (0, 0),
            "uncached oversized composites must never leak dependency metadata outside LRU bounds"
        );

        // A cached 4x4 composite (64 bytes) DOES register dependencies, and LRU eviction prunes them.
        fs::write(
            dir.join("textures/cached.texture.hson"),
            r#".{ name: "cached", size: (4, 4), layers: [ .{ image: "small.png" } ] }"#,
        )
        .unwrap();
        let _ = cache
            .get_or_load_virtual("textures/cached.texture.hson", &dir, None, 1)
            .expect("small composite enters cache");
        assert_eq!(cache.dependency_metadata_counts(), (1, 1));

        // Load two 8x4 = 128-byte images to evict the cached composite and verify metadata is pruned.
        write_solid_png(&dir.join("textures/evict1.png"), 8, 4, [1, 2, 3, 255]);
        let _ = cache
            .get_or_load_virtual("textures/evict1.png", &dir, None, 1)
            .unwrap();
        assert_eq!(
            cache.dependency_metadata_counts(),
            (0, 0),
            "evicting cached composite must prune its dependency metadata"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t6_catalog_stamp_tracks_custom_textures_dir_subdirs_and_inplace_repairs() {
        let dir = unique_temp_dir("t6_catalog_stamp");
        fs::create_dir_all(dir.join("art_tex/sub")).unwrap();
        fs::write(
            dir.join("settings.hson"),
            ".{ texturesDir: \"art_tex\" }\n",
        )
        .unwrap();
        fs::write(
            dir.join("art_tex/sub/broken.texture.hson"),
            ".{ invalid_syntax\n",
        )
        .unwrap();

        let stamp0 = probe_texture_catalog_stamp(&dir, None);
        assert_eq!(stamp0, probe_texture_catalog_stamp(&dir, None));

        // Repairing the broken descriptor in place inside a nested subdir of custom `texturesDir` changes stamp!
        fs::write(
            dir.join("art_tex/sub/broken.texture.hson"),
            ".{ name: \"sub/ok\", image: \"ok.png\" }\n",
        )
        .unwrap();
        let stamp1 = probe_texture_catalog_stamp(&dir, None);
        assert_ne!(
            stamp0, stamp1,
            "in-place repair of descriptor in custom texturesDir nested subdir must change catalog stamp"
        );

        // Creating a brand-new descriptor inside an existing nested subdirectory changes stamp!
        fs::write(
            dir.join("art_tex/sub/brand_new.texture.hson"),
            ".{ name: \"sub/new\", image: \"ok.png\" }\n",
        )
        .unwrap();
        let stamp2 = probe_texture_catalog_stamp(&dir, None);
        assert_ne!(
            stamp1, stamp2,
            "adding descriptor in existing nested subdirectory must change catalog stamp"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t9_direct_editor_decode_rejects_labeled_nested_descriptor_and_trailing_hash() {
        let dir = unique_temp_dir("t9_labeled_hash");
        write_solid_png(&dir.join("textures/base.png"), 4, 4, [10, 20, 30, 255]);
        fs::write(
            dir.join("textures/inner.texture.hson"),
            r#".{ name: "inner", image: "base.png" }"#,
        )
        .unwrap();

        for (slug, bad_image, expected_substr) in [
            (
                "nested_labeled_png",
                "inner.texture.hson#label.png",
                "nested `.texture.hson`",
            ),
            (
                "nested_trailing_hash",
                "inner.texture.hson#",
                "nested `.texture.hson`",
            ),
            ("trailing_hash", "base.png#", "not a valid asset path"),
            ("sub_label", "base.png#sub", "sub-asset label"),
            ("unknown_ext", "huge.bin", "unsupported texture format"),
        ] {
            let single_rel = format!("textures/{slug}_single.texture.hson");
            let layers_rel = format!("textures/{slug}_layers.texture.hson");
            fs::write(
                dir.join(&single_rel),
                format!(r#".{{ name: "{slug}_s", image: "{bad_image}" }}"#),
            )
            .unwrap();
            fs::write(
                dir.join(&layers_rel),
                format!(r#".{{ name: "{slug}_l", layers: [ .{{ image: "{bad_image}" }} ] }}"#),
            )
            .unwrap();

            let err_s = decode_virtual_texture_rgba(&single_rel, &dir, None)
                .expect_err("single-image descriptor must reject invalid image ref");
            assert!(
                err_s.contains(expected_substr),
                "{slug} single: expected `{expected_substr}` in `{err_s}`"
            );

            let err_l = decode_virtual_texture_rgba(&layers_rel, &dir, None)
                .expect_err("multi-layer descriptor must reject invalid layer ref");
            assert!(
                err_l.contains(expected_substr),
                "{slug} layers: expected `{expected_substr}` in `{err_l}`"
            );

            let mut cache = DecodedImageCache::default();
            assert!(cache.get_or_load_virtual(&single_rel, &dir, None, 1).is_err());
            assert!(cache.get_or_load_virtual(&layers_rel, &dir, None, 1).is_err());
        }

        // Direct virtual path calls also reject trailing `#` and `#label`.
        assert!(decode_virtual_texture_rgba("textures/base.png#", &dir, None).is_err());
        assert!(decode_virtual_texture_rgba("textures/base.png#sub", &dir, None).is_err());
        assert!(
            decode_virtual_texture_rgba("textures/inner.texture.hson#label.png", &dir, None)
                .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn t6_succeeded_preview_dependency_stamps_detect_settings_textures_dir_change() {
        let dir = unique_temp_dir("t6_settings_textures_dir");
        fs::write(
            dir.join("settings.hson"),
            ".{ texturesDir: \"textures\" }\n",
        )
        .unwrap();
        write_solid_png(&dir.join("textures/room.png"), 4, 4, [20, 40, 60, 255]);
        fs::write(
            dir.join("textures/room.texture.hson"),
            ".{ name: \"bg/room\", image: \"room.png\" }\n",
        )
        .unwrap();

        let catalog = hiraku_engine::authoring::AuthoringPreviewCatalog::load(&dir).unwrap();
        let spec = catalog.resolve_texture("bg/room").unwrap();
        let stamps = collect_texture_preview_dependency_stamps(&spec, &dir, None);
        assert!(
            stamps.iter().any(|(k, _)| k == "settings.hson"),
            "succeeded preview stamps must include settings.hson"
        );
        assert!(!dependency_stamps_changed(&stamps, &dir, None));

        // Change `texturesDir` in `settings.hson` on disk without touching `textures/room.*`.
        fs::create_dir_all(dir.join("alt_textures")).unwrap();
        fs::write(
            dir.join("settings.hson"),
            ".{ texturesDir: \"alt_textures\" }\n",
        )
        .unwrap();
        assert!(
            dependency_stamps_changed(&stamps, &dir, None),
            "changing texturesDir in settings.hson must invalidate succeeded preview dependency stamps"
        );

        // Also verify `settings.hson` override via VfsOverlay + `TextureCatalogStampMemo`.
        let stamps_after = collect_texture_preview_dependency_stamps(&spec, &dir, None);
        let mut overlay = VfsOverlay::default();
        overlay.insert_bytes("textures/big_psd_blob.png", vec![7u8; 64 * 1024]);
        overlay.insert_text("settings.hson", ".{ texturesDir: \"overlay_tex\" }\n");
        assert!(
            dependency_stamps_changed(&stamps_after, &dir, Some(&overlay)),
            "overlay settings.hson edit must invalidate succeeded preview dependency stamps"
        );

        let mut memo = TextureCatalogStampMemo::new();
        let s1 = memo.get(&dir, Some(&overlay));
        let s2 = memo.get(&dir, Some(&overlay));
        assert_eq!(s1, s2);
        assert_eq!(
            hiraku_engine::authoring::resolve_textures_dir_virtual_path(&dir, Some(&overlay)),
            "overlay_tex"
        );

        let _ = fs::remove_dir_all(&dir);
    }
    fn encode_dynamic_png(img: image::DynamicImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    fn gradient_rgba16_png(width: u32, height: u32) -> Vec<u8> {
        let img = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::from_fn(width, height, |x, y| {
            image::Rgba([
                (x * 9000) as u16,
                (y * 13000) as u16,
                ((x + y) * 4000) as u16,
                (60_000 - x * 1000) as u16,
            ])
        });
        encode_dynamic_png(image::DynamicImage::ImageRgba16(img))
    }

    fn gradient_rgba8(width: u32, height: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x * 37) as u8, (y * 51) as u8, ((x + y) * 17) as u8, (255 - x * 9) as u8])
        })
    }

    #[test]
    fn r4b_p1_decode_footprint_counts_native_source_plus_rgba8_destination() {
        let (w, h) = (6u32, 4u32);
        let out = (w * h * 4) as usize; // 96 B RGBA8 output
        let base = image::DynamicImage::ImageRgba8(gradient_rgba8(w, h));
        // (label, png bytes, native bytes/px, expected peak)
        let cases: Vec<(&str, Vec<u8>, usize, usize)> = vec![
            // 16-bit sources: `into_rgba8()` holds source AND destination simultaneously.
            ("rgba16", gradient_rgba16_png(w, h), 8, 8 * 24 + out),
            ("rgb16", encode_dynamic_png(image::DynamicImage::ImageRgb16(base.to_rgb16())), 6, 6 * 24 + out),
            ("la16", encode_dynamic_png(image::DynamicImage::ImageLumaA16(base.to_luma_alpha16())), 4, 4 * 24 + out),
            ("l16", encode_dynamic_png(image::DynamicImage::ImageLuma16(base.to_luma16())), 2, 2 * 24 + out),
            // RGBA8 unchanged; 8-bit sources expand in place inside the output buffer.
            ("rgba8", encode_dynamic_png(base.clone()), 4, out),
            ("rgb8", encode_dynamic_png(image::DynamicImage::ImageRgb8(base.to_rgb8())), 3, out),
            ("la8", encode_dynamic_png(image::DynamicImage::ImageLumaA8(base.to_luma_alpha8())), 2, out),
            ("l8", encode_dynamic_png(image::DynamicImage::ImageLuma8(base.to_luma8())), 1, out),
        ];
        for (label, bytes, bpp, expected_peak) in cases {
            let path = format!("{label}.png");
            let fp = measure_raster_decode_footprint(&path, &bytes).expect("footprint");
            assert_eq!((fp.width, fp.height), (w, h), "{label}");
            assert_eq!(fp.output_bytes, out, "{label}");
            assert_eq!(fp.source_bytes, bpp * 24, "{label}");
            assert_eq!(fp.peak_bytes, expected_peak, "{label}");
            assert_eq!(fp.conversion_overhead_bytes(), expected_peak - out, "{label}");

            // Decoded pixels match `image`'s own `into_rgba8()` exactly (incl. in-place expansion).
            let reference = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .unwrap()
                .into_rgba8()
                .into_raw();
            let decoded = decode_raw_image_bytes(&path, &bytes).expect("decode");
            assert_eq!(decoded.rgba, reference, "{label} RGBA8 parity");

            // Budget admission uses the true peak, rejecting BEFORE decoding.
            let err = decode_raw_image_bytes_with_budget(&path, &bytes, expected_peak - 1)
                .expect_err("one byte under true peak must reject");
            assert!(err.contains("exceeds remaining decode budget"), "{label}: {err}");
            assert!(decode_raw_image_bytes_with_budget(&path, &bytes, expected_peak).is_ok());
        }

        // Header-only highly-compressible 6144x4096 RGBA16 PNG: 192 MiB source + 96 MiB output =
        // 288 MiB peak, exceeding the 256 MiB request budget although RGBA8 output is only 96 MiB.
        let huge = png_header_only_test_bytes(6144, 4096, 16, 6);
        let fp = measure_raster_decode_footprint("huge16.png", &huge).expect("header footprint");
        assert_eq!(fp.output_bytes, 96 * 1024 * 1024);
        assert_eq!(fp.source_bytes, 192 * 1024 * 1024);
        assert_eq!(fp.peak_bytes, 288 * 1024 * 1024);
        let err = decode_raw_image_bytes_with_budget("huge16.png", &huge, MAX_REQUEST_DECODED_BYTES)
            .expect_err("288 MiB peak must exceed 256 MiB request budget");
        assert!(err.contains("exceeds remaining decode budget"), "{err}");

        let dir = unique_temp_dir("r4b_huge16");
        fs::create_dir_all(dir.join("textures")).unwrap();
        fs::write(dir.join("textures/huge16.png"), &huge).unwrap();
        let (dims, work) =
            measure_virtual_texture_dimensions_and_work_bytes("textures/huge16.png", &dir, None)
                .unwrap();
        assert_eq!(dims, (6144, 4096));
        assert_eq!(work, 288 * 1024 * 1024);
        // Uncached raw branch rejects before decode (previously decoded unconditionally).
        let err = decode_virtual_texture_rgba("textures/huge16.png", &dir, None)
            .expect_err("uncached raw branch must admit true peak");
        assert!(err.contains("exceeds remaining decode budget"), "{err}");
        // Cached branch rejects before decode too.
        let mut cache = DecodedImageCache::default();
        let err = cache
            .get_or_load_virtual("textures/huge16.png", &dir, None, 1)
            .expect_err("cached branch must admit true peak");
        assert!(err.contains("exceeds remaining decode budget"), "{err}");
        assert_eq!(cache.entry_count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r4b_p1_composite_admission_counts_rgba16_layer_overhead_cold_and_warm() {
        let dir = unique_temp_dir("r4b_composite16");
        let tex = dir.join("textures");
        fs::create_dir_all(&tex).unwrap();
        // 4x4 RGBA16 layer: 64 B output + 128 B native source (overhead 128 B).
        fs::write(tex.join("deep.png"), gradient_rgba16_png(4, 4)).unwrap();
        write_solid_png(&tex.join("flat.png"), 4, 4, [10, 20, 30, 255]);
        fs::write(
            tex.join("mix.texture.hson"),
            r#".{
                name: "mix",
                size: (4, 4),
                layers: [
                    .{ image: "flat.png" },
                    .{ image: "deep.png" },
                ],
            }"#,
        )
        .unwrap();
        // canvas 64 + flat 64 + deep 64 + max overhead 128 = 320 B.
        let (_, work) =
            measure_virtual_texture_dimensions_and_work_bytes("textures/mix.texture.hson", &dir, None)
                .unwrap();
        assert_eq!(work, 320);

        assert!(
            decode_virtual_texture_rgba_with_budget("textures/mix.texture.hson", &dir, None, 319)
                .is_err()
        );
        assert!(
            decode_virtual_texture_rgba_with_budget("textures/mix.texture.hson", &dir, None, 320)
                .is_ok()
        );

        let mut cold = DecodedImageCache::with_limits(64, 1024 * 1024).with_request_budget(319);
        let err = cold
            .get_or_load_virtual("textures/mix.texture.hson", &dir, None, 1)
            .expect_err("cold cached composite must count RGBA16 overhead");
        assert!(err.contains("exceeds per-request decode budget"), "{err}");

        // Warm cache: layers already decoded; admission must still match cold (N3 + R4b P1).
        let mut warm = DecodedImageCache::with_limits(64, 1024 * 1024).with_request_budget(319);
        for layer in ["textures/flat.png", "textures/deep.png"] {
            warm.get_or_load_virtual(layer, &dir, None, 1).unwrap();
        }
        let (_, warm_deep_work) = warm
            .get_or_measure_virtual_dimensions_and_work_bytes("textures/deep.png", &dir, None, 1)
            .unwrap();
        assert_eq!(warm_deep_work, 192, "warm raw hit must report recorded true decode peak");
        let err = warm
            .get_or_load_virtual("textures/mix.texture.hson", &dir, None, 1)
            .expect_err("warm cached composite must reject identically to cold");
        assert!(err.contains("exceeds per-request decode budget"), "{err}");

        let mut ok = DecodedImageCache::with_limits(64, 1024 * 1024).with_request_budget(320);
        assert!(ok.get_or_load_virtual("textures/mix.texture.hson", &dir, None, 1).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fractional_atlas_rect_validation_and_crop_align_safely_within_bounds() {
        // Unity SpriteAtlas regression case from project_mano book-frame.texture.hson.
        assert_eq!(
            validate_atlas_rect_in_bounds(
                [3382.0, 789.01291_f64 as f32, 697.0, 217.98709_f64 as f32],
                4096,
                2048,
                "ui/book/personoverlay",
            )
            .unwrap(),
            [3382, 789, 697, 218]
        );
        // Sub-pixel rect always produces at least 1x1 pixel crop without panic.
        assert_eq!(
            validate_atlas_rect_in_bounds([0.25, 0.25, 0.5, 0.5], 16, 16, "subpixel").unwrap(),
            [0, 0, 1, 1]
        );
        // Edge-touching fractional rect stays strictly within image bounds, including tiny f32 ULP drift.
        assert_eq!(
            validate_atlas_rect_in_bounds([15.5, 15.5, 0.5, 0.5], 16, 16, "edge").unwrap(),
            [15, 15, 1, 1]
        );
        assert_eq!(
            validate_atlas_rect_in_bounds(
                [1830.01291_f64 as f32, 0.0, 217.98709_f64 as f32, 1.0],
                2048,
                16,
                "edge_ulp",
            )
            .unwrap(),
            [1830, 0, 218, 1]
        );
        // Out-of-bounds fractional rect is still rejected.
        assert!(validate_atlas_rect_in_bounds([15.5, 0.0, 0.75, 1.0], 16, 16, "oob").is_err());

        // Crop a 16x16 image with fractional coordinates and confirm dimensions & pixels.
        let src = DecodedRgbaImage {
            width: 16,
            height: 16,
            rgba: vec![200u8; 16 * 16 * 4],
            texture_type: PreviewTextureType::Color,
            color_space: PreviewColorSpace::Srgb,
        };
        let cropped = crop_decoded_rgba(&src, [1.25, 2.75, 4.5, 3.25], "frac_crop").unwrap();
        assert_eq!((cropped.width, cropped.height), (5, 4));
        assert_eq!(cropped.rgba.len(), 5 * 4 * 4);
    }
}
