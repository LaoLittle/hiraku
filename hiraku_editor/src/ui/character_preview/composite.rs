use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::model::texture_decode::{
    MAX_IMAGE_DIMENSION, MAX_REQUEST_DECODED_BYTES, checked_rgba_byte_len, linear_to_srgb_f32,
    linear_to_srgb_u8, resolve_authoritative_color_metadata, srgb_to_linear_lut,
    validate_atlas_rect_in_bounds,
};

use super::*;

/// Maximum aggregate live RGBA bytes retained across pinned layer images during a single
/// character preview composition request (`256 MiB`).
pub const MAX_CHARACTER_PREVIEW_LIVE_BYTES: usize = MAX_REQUEST_DECODED_BYTES;

// ---------------------------------------------------------------------------
// CPU Compositing Engine (matches hiraku_sprite3d & character_composite.rs 1:1)
// ---------------------------------------------------------------------------

/// Axis-aligned composite bounding box in Hiraku Y-up world pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompositeBounds {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl CompositeBounds {
    pub fn width(self) -> f32 {
        (self.max_x - self.min_x).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.max_y - self.min_y).max(0.0)
    }

    /// Maps a layer positioned at Hiraku Y-up center `offset` with size `(w, h)` into
    /// top-left canvas pixel coordinates `[left, top, width, height]`.
    pub fn layer_canvas_rect(self, offset: [f32; 2], size: [f32; 2]) -> [f32; 4] {
        let half_w = size[0] * 0.5;
        let half_h = size[1] * 0.5;
        let layer_min_x = offset[0] - half_w;
        let layer_max_y = offset[1] + half_h;
        [
            layer_min_x - self.min_x,
            self.max_y - layer_max_y,
            size[0],
            size[1],
        ]
    }
}

/// Computes the exact Y-up bounding box union across all layers `(offset, [width, height])`.
pub fn compute_composite_bounds(layers: &[([f32; 2], [f32; 2])]) -> Option<CompositeBounds> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for &(offset, size) in layers {
        if !offset[0].is_finite()
            || !offset[1].is_finite()
            || !size[0].is_finite()
            || !size[1].is_finite()
            || size[0] <= 0.0
            || size[1] <= 0.0
        {
            continue;
        }
        let half_w = size[0] * 0.5;
        let half_h = size[1] * 0.5;
        min_x = min_x.min(offset[0] - half_w);
        max_x = max_x.max(offset[0] + half_w);
        min_y = min_y.min(offset[1] - half_h);
        max_y = max_y.max(offset[1] + half_h);
    }

    if !min_x.is_finite()
        || !min_y.is_finite()
        || !max_x.is_finite()
        || !max_y.is_finite()
        || max_x <= min_x
        || max_y <= min_y
    {
        return None;
    }
    Some(CompositeBounds {
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

/// Computes scaled display dimensions inside `stage_size` preserving aspect ratio.
pub fn compute_display_dimensions(
    image_size: UVec2,
    stage_size: Vec2,
    fit_to_stage: bool,
    zoom: f32,
) -> (f32, f32) {
    if image_size.x == 0 || image_size.y == 0 {
        return (0.0, 0.0);
    }
    let iw = image_size.x as f32;
    let ih = image_size.y as f32;
    let fit_scale = (stage_size.x / iw).min(stage_size.y / ih);
    let scale = if fit_to_stage {
        fit_scale
    } else {
        fit_scale * zoom.clamp(CHAR_MIN_ZOOM, CHAR_MAX_ZOOM)
    };
    ((iw * scale).max(1.0), (ih * scale).max(1.0))
}

struct PreparedLayer<'a> {
    source: &'a DecodedRgbaImage,
    src_rect: [f32; 4],
    dst_rect: [f32; 4],
    blend: PreviewBlendMode,
    mask: Option<CharacterPreviewMask>,
    color: [u8; 4],
    texture_type: PreviewTextureType,
    color_space: PreviewColorSpace,
}

#[inline]
fn decode_channel_to_working(
    byte: u8,
    texture_type: PreviewTextureType,
    color_space: PreviewColorSpace,
    blend_space: BlendSpace,
    lut: &[f32; 256],
) -> f32 {
    match blend_space {
        BlendSpace::Linear => match color_space {
            PreviewColorSpace::Srgb => lut[byte as usize],
            PreviewColorSpace::Linear => f32::from(byte) / 255.0,
        },
        BlendSpace::Srgb => match color_space {
            PreviewColorSpace::Srgb => f32::from(byte) / 255.0,
            PreviewColorSpace::Linear => {
                let lin = f32::from(byte) / 255.0;
                if texture_type == PreviewTextureType::Color {
                    linear_to_srgb_f32(lin)
                } else {
                    lin
                }
            }
        },
    }
}

/// Bilinearly samples a premultiplied working-space RGBA texel from `src` within
/// `src_rect = [x, y, w, h]`, respecting both texture color metadata and project `BlendSpace`.
fn sample_premul_working(
    src: &DecodedRgbaImage,
    src_rect: [f32; 4],
    u: f32,
    v: f32,
    texture_type: PreviewTextureType,
    color_space: PreviewColorSpace,
    blend_space: BlendSpace,
    lut: &[f32; 256],
) -> [f32; 4] {
    let [rx, ry, rw, rh] = src_rect;
    let fx = rx + (u * rw).clamp(0.5, (rw - 0.5).max(0.5)) - 0.5;
    let fy = ry + (v * rh).clamp(0.5, (rh - 0.5).max(0.5)) - 0.5;

    let x0 = (fx.floor() as i32).clamp(0, src.width.saturating_sub(1) as i32) as u32;
    let y0 = (fy.floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
    let max_x =
        ((rx + rw - 1.0).floor() as i32).clamp(0, src.width.saturating_sub(1) as i32) as u32;
    let max_y =
        ((ry + rh - 1.0).floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
    let x1 = (x0 + 1).min(max_x);
    let y1 = (y0 + 1).min(max_y);

    let tx = (fx - fx.floor()).clamp(0.0, 1.0);
    let ty = (fy - fy.floor()).clamp(0.0, 1.0);

    let fetch = |px: u32, py: u32| -> [f32; 4] {
        let idx = ((py * src.width + px) * 4) as usize;
        let a = f32::from(src.rgba[idx + 3]) / 255.0;
        if a <= 0.0 {
            return [0.0; 4];
        }
        [
            decode_channel_to_working(src.rgba[idx], texture_type, color_space, blend_space, lut)
                * a,
            decode_channel_to_working(
                src.rgba[idx + 1],
                texture_type,
                color_space,
                blend_space,
                lut,
            ) * a,
            decode_channel_to_working(
                src.rgba[idx + 2],
                texture_type,
                color_space,
                blend_space,
                lut,
            ) * a,
            a,
        ]
    };

    let c00 = fetch(x0, y0);
    let c10 = fetch(x1, y0);
    let c01 = fetch(x0, y1);
    let c11 = fetch(x1, y1);

    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

/// Premultiplied compose matching `hiraku_sprite3d/src/sprite3d.wesl`.
fn compose_premul_pixel(dst: [f32; 4], src: [f32; 4], multiply: bool) -> [f32; 4] {
    let alpha = src[3] + dst[3] * (1.0 - src[3]);
    if multiply {
        [
            src[0] * (1.0 - dst[3]) + dst[0] * (1.0 - src[3]) + src[0] * dst[0],
            src[1] * (1.0 - dst[3]) + dst[1] * (1.0 - src[3]) + src[1] * dst[1],
            src[2] * (1.0 - dst[3]) + dst[2] * (1.0 - src[3]) + src[2] * dst[2],
            alpha,
        ]
    } else {
        [
            src[0] + dst[0] * (1.0 - src[3]),
            src[1] + dst[1] * (1.0 - src[3]),
            src[2] + dst[2] * (1.0 - src[3]),
            alpha,
        ]
    }
}

/// Pure CPU multi-layer compositor using the default `BlendSpace::Linear`
/// (returns straight-alpha sRGB RGBA8 buffer of size `out_w × out_h`).
pub fn composite_layers_rgba(
    layers: &[(&CharacterPreviewLayer, &DecodedRgbaImage)],
    max_dim: u32,
    backdrop: PreviewBackdrop,
) -> Result<(Vec<u8>, UVec2, UVec2), String> {
    composite_layers_rgba_with_blend_space(layers, max_dim, backdrop, BlendSpace::Linear)
}

/// Pure CPU multi-layer compositor honoring both per-layer texture color metadata and project
/// `blend_space`, validating all atlas rectangles and enforcing checked hard-capped allocations.
pub fn composite_layers_rgba_with_blend_space(
    layers: &[(&CharacterPreviewLayer, &DecodedRgbaImage)],
    max_dim: u32,
    backdrop: PreviewBackdrop,
    blend_space: BlendSpace,
) -> Result<(Vec<u8>, UVec2, UVec2), String> {
    if layers.is_empty() {
        return Err("character pose has no visible layers".to_string());
    }
    if max_dim == 0 {
        return Err("preview max_dim must be non-zero".to_string());
    }
    let capped_max_dim = max_dim.min(MAX_IMAGE_DIMENSION);

    let mut layer_extents = Vec::with_capacity(layers.len());
    let mut resolved_rects = Vec::with_capacity(layers.len());
    for (layer, src) in layers {
        if !layer.offset[0].is_finite() || !layer.offset[1].is_finite() {
            return Err(format!(
                "layer `{}` has non-finite offset {:?}",
                layer.part_id, layer.offset
            ));
        }
        let expected_src = checked_rgba_byte_len(src.width, src.height)?;
        if src.rgba.len() != expected_src {
            return Err(format!(
                "layer `{}` image buffer length {} does not match {}x{}",
                layer.part_id,
                src.rgba.len(),
                src.width,
                src.height
            ));
        }
        let rect = match layer.rect {
            Some(r) => {
                let [x, y, w, h] =
                    validate_atlas_rect_in_bounds(r, src.width, src.height, &layer.part_id)?;
                [x as f32, y as f32, w as f32, h as f32]
            }
            None => [0.0, 0.0, src.width as f32, src.height as f32],
        };
        resolved_rects.push(rect);
        layer_extents.push((layer.offset, [rect[2], rect[3]]));
    }

    let bounds = compute_composite_bounds(&layer_extents)
        .ok_or_else(|| "character layers have empty bounds".to_string())?;
    let bw = f64::from(bounds.max_x) - f64::from(bounds.min_x);
    let bh = f64::from(bounds.max_y) - f64::from(bounds.min_y);
    if !bw.is_finite()
        || !bh.is_finite()
        || bw <= 0.0
        || bh <= 0.0
        || bw > u32::MAX as f64
        || bh > u32::MAX as f64
    {
        return Err(format!(
            "character composite bounds {bw}x{bh} exceed supported range"
        ));
    }
    let src_w = bw.ceil().max(1.0) as u32;
    let src_h = bh.ceil().max(1.0) as u32;
    let max_axis = f64::from(src_w.max(src_h));
    let scale = (f64::from(capped_max_dim) / max_axis).min(1.0);
    let out_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, capped_max_dim);
    let out_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, capped_max_dim);

    // Checked allocation products before creating accumulators.
    let _out_bytes = checked_rgba_byte_len(out_w, out_h)?;
    let pixel_count = (out_w as usize)
        .checked_mul(out_h as usize)
        .ok_or_else(|| format!("preview output pixel count overflow for {out_w}x{out_h}"))?;
    let scale_f32 = scale as f32;

    let prepared: Vec<PreparedLayer<'_>> = layers
        .iter()
        .zip(resolved_rects)
        .map(|((layer, src), src_rect)| {
            let canvas_rect = bounds.layer_canvas_rect(layer.offset, [src_rect[2], src_rect[3]]);
            let (texture_type, color_space) =
                resolve_authoritative_color_metadata(layer.texture_type, layer.color_space);
            PreparedLayer {
                source: src,
                src_rect,
                dst_rect: [
                    canvas_rect[0] * scale_f32,
                    canvas_rect[1] * scale_f32,
                    canvas_rect[2] * scale_f32,
                    canvas_rect[3] * scale_f32,
                ],
                blend: layer.blend,
                mask: layer.mask,
                color: layer.color,
                texture_type,
                color_space,
            }
        })
        .collect();

    let lut = srgb_to_linear_lut();
    let mut accum = vec![[0.0f32; 4]; pixel_count];

    let has_masks = prepared.iter().any(|l| l.mask.is_some());
    let mut masks = if has_masks {
        vec![[0.0f32; 8]; pixel_count]
    } else {
        Vec::new()
    };

    for layer in &prepared {
        blend_prepared_layer_into_accum(
            layer,
            out_w,
            out_h,
            blend_space,
            lut,
            &mut accum,
            &mut masks,
        );
    }

    let out = finalize_with_backdrop(&accum, out_w, out_h, backdrop, blend_space, lut);
    Ok((out, UVec2::new(out_w, out_h), UVec2::new(src_w, src_h)))
}

fn blend_prepared_layer_into_accum(
    layer: &PreparedLayer<'_>,
    out_w: u32,
    out_h: u32,
    blend_space: BlendSpace,
    lut: &[f32; 256],
    accum: &mut [[f32; 4]],
    masks: &mut [[f32; 8]],
) {
    let [dx, dy, dw, dh] = layer.dst_rect;
    if dw <= 0.0 || dh <= 0.0 {
        return;
    }
    let x_start = (dx.floor() as i32).clamp(0, out_w as i32) as u32;
    let x_end = ((dx + dw).ceil() as i32).clamp(0, out_w as i32) as u32;
    let y_start = (dy.floor() as i32).clamp(0, out_h as i32) as u32;
    let y_end = ((dy + dh).ceil() as i32).clamp(0, out_h as i32) as u32;

    let tint_a = f32::from(layer.color[3]) / 255.0;
    let (tint_r, tint_g, tint_b) = match blend_space {
        BlendSpace::Linear => (
            lut[layer.color[0] as usize] * tint_a,
            lut[layer.color[1] as usize] * tint_a,
            lut[layer.color[2] as usize] * tint_a,
        ),
        BlendSpace::Srgb => (
            (f32::from(layer.color[0]) / 255.0) * tint_a,
            (f32::from(layer.color[1]) / 255.0) * tint_a,
            (f32::from(layer.color[2]) / 255.0) * tint_a,
        ),
    };
    let multiply = layer.blend == PreviewBlendMode::Multiply;

    for py in y_start..y_end {
        let v = (py as f32 + 0.5 - dy) / dh;
        if !(0.0..=1.0).contains(&v) {
            continue;
        }
        let row_offset = (py * out_w) as usize;
        for px in x_start..x_end {
            let u = (px as f32 + 0.5 - dx) / dw;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let texel = sample_premul_working(
                layer.source,
                layer.src_rect,
                u,
                v,
                layer.texture_type,
                layer.color_space,
                blend_space,
                lut,
            );
            if texel[3] <= 0.0 {
                continue;
            }
            let mut sample = [
                texel[0] * tint_r,
                texel[1] * tint_g,
                texel[2] * tint_b,
                texel[3] * tint_a,
            ];
            let idx = row_offset + px as usize;
            let mut visible = true;

            if let Some(mask) = layer.mask
                && (1..=8).contains(&mask.reference)
            {
                let slot = (mask.reference - 1) as usize;
                match mask.kind {
                    PreviewMaskKind::Read => {
                        let cov = masks[idx][slot];
                        sample[0] *= cov;
                        sample[1] *= cov;
                        sample[2] *= cov;
                        sample[3] *= cov;
                    }
                    PreviewMaskKind::Write => {
                        let cov = match mask.coverage {
                            PreviewMaskCoverage::Stencil => {
                                if texel[3] > (1.0 / 255.0) {
                                    1.0
                                } else {
                                    0.0
                                }
                            }
                            PreviewMaskCoverage::Alpha => sample[3],
                        };
                        masks[idx][slot] = masks[idx][slot].max(cov);
                        visible = mask.visible;
                    }
                }
            }

            if visible && sample[3] > 0.0 {
                accum[idx] = compose_premul_pixel(accum[idx], sample, multiply);
            }
        }
    }
}

fn finalize_with_backdrop(
    accum: &[[f32; 4]],
    width: u32,
    height: u32,
    backdrop: PreviewBackdrop,
    blend_space: BlendSpace,
    lut: &[f32; 256],
) -> Vec<u8> {
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let tile = 14u32;
    let (checker_a, checker_b, dark, light) = match blend_space {
        BlendSpace::Linear => (lut[42], lut[58], lut[22], lut[224]),
        BlendSpace::Srgb => (42.0 / 255.0, 58.0 / 255.0, 22.0 / 255.0, 224.0 / 255.0),
    };

    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) as usize;
            let fg = accum[idx];
            let bg_v = match backdrop {
                PreviewBackdrop::Checker => {
                    if ((x / tile) + (y / tile)) % 2 == 0 {
                        checker_a
                    } else {
                        checker_b
                    }
                }
                PreviewBackdrop::Dark => dark,
                PreviewBackdrop::Light => light,
            };
            let inv_a = 1.0 - fg[3].clamp(0.0, 1.0);
            let r = fg[0] + bg_v * inv_a;
            let g = fg[1] + bg_v * inv_a;
            let b = fg[2] + bg_v * inv_a;

            let o = idx * 4;
            match blend_space {
                BlendSpace::Linear => {
                    out[o] = linear_to_srgb_u8(r);
                    out[o + 1] = linear_to_srgb_u8(g);
                    out[o + 2] = linear_to_srgb_u8(b);
                }
                BlendSpace::Srgb => {
                    out[o] = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    out[o + 1] = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    out[o + 2] = (b.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
            out[o + 3] = 255;
        }
    }
    out
}

fn canonical_layer_key(
    virtual_path: &str,
    image_path: &Path,
    asset_root: Option<&Path>,
) -> Result<String, String> {
    if let Some(root) = asset_root {
        let raw = if !virtual_path.trim().is_empty() {
            virtual_path.to_string()
        } else {
            image_path
                .strip_prefix(root)
                .map_err(|_| {
                    format!(
                        "layer path `{}` escapes asset root `{}`",
                        image_path.display(),
                        root.display()
                    )
                })?
                .to_string_lossy()
                .replace('\\', "/")
        };
        return hiraku_engine::authoring::normalize_virtual_asset_path(&raw);
    }
    Ok(image_path.to_string_lossy().replace('\\', "/"))
}

fn measure_layer_dimensions_and_work_bytes(
    layer_key: &str,
    image_path: &Path,
    cache: &mut DecodedImageCache,
    asset_root: Option<&Path>,
    overlay: Option<&hiraku_engine::VfsOverlay>,
    assets_revision: u64,
) -> Result<((u32, u32), usize), String> {
    if let Some(root) = asset_root {
        return cache.get_or_measure_virtual_dimensions_and_work_bytes(
            layer_key,
            root,
            overlay,
            assets_revision,
        );
    }
    let parent = image_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = image_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid texture path `{}`", image_path.display()))?;
    crate::model::texture_decode::measure_virtual_texture_dimensions_and_work_bytes(
        file_name, parent, None,
    )
}

fn load_layer_pinned_with_budget(
    virtual_path: &str,
    image_path: &Path,
    cache: &mut DecodedImageCache,
    asset_root: Option<&Path>,
    overlay: Option<&hiraku_engine::VfsOverlay>,
    assets_revision: u64,
    max_request_bytes: usize,
) -> Result<Arc<DecodedRgbaImage>, String> {
    if let Some(root) = asset_root {
        let vpath = canonical_layer_key(virtual_path, image_path, Some(root))?;
        return cache.get_or_load_virtual_with_budget(
            &vpath,
            root,
            overlay,
            assets_revision,
            max_request_bytes,
        );
    }
    let decoded = crate::model::texture_decode::decode_texture_rgba_with_overlay_and_budget(
        image_path,
        None,
        overlay,
        max_request_bytes,
    )?;
    Ok(Arc::new(decoded))
}

fn unique_retained_ptrs_and_bytes(
    retained: &HashMap<String, Arc<DecodedRgbaImage>>,
) -> (HashSet<usize>, usize) {
    let mut ptrs = HashSet::with_capacity(retained.len());
    let mut bytes = 0usize;
    for arc in retained.values() {
        if ptrs.insert(Arc::as_ptr(arc) as usize) {
            bytes = bytes.saturating_add(arc.rgba.len());
        }
    }
    (ptrs, bytes)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CharacterCompositeStats {
    pub(super) unique_decodes: usize,
    pub(super) peak_live_layer_bytes: usize,
}

pub(super) fn render_character_preview_image(
    spec: &CharacterPreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
    asset_root: Option<&Path>,
    overlay: Option<&hiraku_engine::VfsOverlay>,
    assets_revision: u64,
    blend_space: BlendSpace,
) -> Result<(Image, UVec2), String> {
    let (img, src_size, _) = render_character_preview_image_with_budget(
        spec,
        backdrop,
        cache,
        asset_root,
        overlay,
        assets_revision,
        blend_space,
        MAX_CHARACTER_PREVIEW_LIVE_BYTES,
    )?;
    Ok((img, src_size))
}

/// Streams character preview layers sequentially into the output accumulator while deduplicating
/// repeated layer paths per request and enforcing a hard `max_live_layer_bytes` budget across
/// all live/retained decoded layer buffers (T1-a + T7).
#[allow(clippy::too_many_arguments)]
pub(super) fn render_character_preview_image_with_budget(
    spec: &CharacterPreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
    asset_root: Option<&Path>,
    overlay: Option<&hiraku_engine::VfsOverlay>,
    assets_revision: u64,
    blend_space: BlendSpace,
    max_live_layer_bytes: usize,
) -> Result<(Image, UVec2, CharacterCompositeStats), String> {
    if spec.layers.is_empty() {
        return Err("character pose has no visible layers".to_string());
    }
    let capped_max_dim = MAX_COMPOSITE_DIM.min(MAX_IMAGE_DIMENSION);

    // Pass 1 (Preflight): deduplicate unique layer keys, measure dimensions & nested composite
    // decode work footprints without decoding pixels, validate offsets & atlas rects, and compute
    // exact output canvas bounds.
    let mut layer_keys: Vec<String> = Vec::with_capacity(spec.layers.len());
    let mut unique_dims: HashMap<String, (u32, u32)> = HashMap::new();
    let mut unique_work_bytes: HashMap<String, usize> = HashMap::new();
    let mut last_use: HashMap<String, usize> = HashMap::new();
    let mut resolved_rects: Vec<[f32; 4]> = Vec::with_capacity(spec.layers.len());
    let mut layer_extents: Vec<([f32; 2], [f32; 2])> = Vec::with_capacity(spec.layers.len());

    for (index, layer) in spec.layers.iter().enumerate() {
        if !layer.offset[0].is_finite() || !layer.offset[1].is_finite() {
            return Err(format!(
                "layer `{}` has non-finite offset {:?}",
                layer.part_id, layer.offset
            ));
        }
        let key = canonical_layer_key(&layer.virtual_path, &layer.image_path, asset_root)?;
        last_use.insert(key.clone(), index);
        let (src_w, src_h) = if let Some(&dims) = unique_dims.get(&key) {
            dims
        } else {
            let (dims, work_bytes) = measure_layer_dimensions_and_work_bytes(
                &key,
                &layer.image_path,
                cache,
                asset_root,
                overlay,
                assets_revision,
            )?;
            let layer_bytes = checked_rgba_byte_len(dims.0, dims.1)?;
            let required_bytes = work_bytes.max(layer_bytes);
            if required_bytes > max_live_layer_bytes {
                return Err(format!(
                    "character layer `{}` ({required_bytes} bytes) exceeds live preview memory budget ({max_live_layer_bytes} bytes)",
                    layer.part_id
                ));
            }
            unique_dims.insert(key.clone(), dims);
            unique_work_bytes.insert(key.clone(), required_bytes);
            dims
        };
        let rect = match layer.rect {
            Some(r) => {
                let [x, y, w, h] = validate_atlas_rect_in_bounds(r, src_w, src_h, &layer.part_id)?;
                [x as f32, y as f32, w as f32, h as f32]
            }
            None => [0.0, 0.0, src_w as f32, src_h as f32],
        };
        resolved_rects.push(rect);
        layer_extents.push((layer.offset, [rect[2], rect[3]]));
        layer_keys.push(key);
    }

    let bounds = compute_composite_bounds(&layer_extents)
        .ok_or_else(|| "character layers have empty bounds".to_string())?;
    let bw = f64::from(bounds.max_x) - f64::from(bounds.min_x);
    let bh = f64::from(bounds.max_y) - f64::from(bounds.min_y);
    if !bw.is_finite()
        || !bh.is_finite()
        || bw <= 0.0
        || bh <= 0.0
        || bw > u32::MAX as f64
        || bh > u32::MAX as f64
    {
        return Err(format!(
            "character composite bounds {bw}x{bh} exceed supported range"
        ));
    }
    let src_w = bw.ceil().max(1.0) as u32;
    let src_h = bh.ceil().max(1.0) as u32;
    let max_axis = f64::from(src_w.max(src_h));
    let scale = (f64::from(capped_max_dim) / max_axis).min(1.0);
    let out_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, capped_max_dim);
    let out_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, capped_max_dim);

    let _out_bytes = checked_rgba_byte_len(out_w, out_h)?;
    let pixel_count = (out_w as usize)
        .checked_mul(out_h as usize)
        .ok_or_else(|| format!("preview output pixel count overflow for {out_w}x{out_h}"))?;
    let scale_f32 = scale as f32;

    let lut = srgb_to_linear_lut();
    let mut accum = vec![[0.0f32; 4]; pixel_count];
    let has_masks = spec.layers.iter().any(|l| l.mask.is_some());
    let mut masks = if has_masks {
        vec![[0.0f32; 8]; pixel_count]
    } else {
        Vec::new()
    };

    // Pass 2 (Streaming compose): retain only repeated layers still needed later, accounting for
    // unique live `Arc<DecodedRgbaImage>` allocations across BOTH `retained` AND `DecodedImageCache`
    // (`max_live_layer_bytes`), pre-evicting LRU cache entries before decoding when needed (P1-5 / Reg2).
    let mut retained: HashMap<String, Arc<DecodedRgbaImage>> = HashMap::new();
    let mut retained_order: Vec<String> = Vec::new();
    let mut stats = CharacterCompositeStats::default();

    for (index, ((layer, key), src_rect)) in spec
        .layers
        .iter()
        .zip(layer_keys.iter())
        .zip(resolved_rects.into_iter())
        .enumerate()
    {
        let keep_after = last_use.get(key).copied().unwrap_or(index) > index;
        let img: Arc<DecodedRgbaImage> = if let Some(pinned) = retained.get(key) {
            let cloned = Arc::clone(pinned);
            let (ptrs, ret_unique) = unique_retained_ptrs_and_bytes(&retained);
            let total_live = ret_unique.saturating_add(cache.unpinned_cached_bytes(&ptrs));
            stats.peak_live_layer_bytes = stats.peak_live_layer_bytes.max(total_live);
            cloned
        } else if let Some(cached_hit) =
            asset_root.and_then(|root| cache.get_fresh_if_cached(key, root, overlay, assets_revision))
        {
            let hit_ptr = Arc::as_ptr(&cached_hit) as usize;
            let hit_bytes = cached_hit.rgba.len();
            if hit_bytes > max_live_layer_bytes {
                return Err(format!(
                    "character layer `{}` ({hit_bytes} bytes) exceeds live preview memory budget ({max_live_layer_bytes} bytes)",
                    layer.part_id
                ));
            }
            loop {
                let (mut ptrs, mut unique_bytes) = unique_retained_ptrs_and_bytes(&retained);
                if ptrs.insert(hit_ptr) {
                    unique_bytes = unique_bytes.saturating_add(hit_bytes);
                }
                let cache_extra = cache.unpinned_cached_bytes(&ptrs);
                if unique_bytes.saturating_add(cache_extra) <= max_live_layer_bytes {
                    break;
                }
                if cache.evict_oldest_unpinned(&ptrs) {
                    continue;
                }
                if let Some(evict_key) = retained_order.first().cloned() {
                    retained_order.remove(0);
                    if let Some(removed) = retained.remove(&evict_key) {
                        let removed_ptr = Arc::as_ptr(&removed) as usize;
                        drop(removed);
                        if removed_ptr != hit_ptr {
                            cache.evict_key_and_ptr(&evict_key, removed_ptr);
                        }
                    }
                    continue;
                }
                break;
            }
            let (mut ptrs, mut unique_bytes) = unique_retained_ptrs_and_bytes(&retained);
            if ptrs.insert(hit_ptr) {
                unique_bytes = unique_bytes.saturating_add(hit_bytes);
            }
            let total_live = unique_bytes.saturating_add(cache.unpinned_cached_bytes(&ptrs));
            stats.peak_live_layer_bytes = stats.peak_live_layer_bytes.max(total_live);
            if keep_after && total_live <= max_live_layer_bytes {
                retained.insert(key.clone(), Arc::clone(&cached_hit));
                retained_order.push(key.clone());
            }
            cached_hit
        } else {
            let expected_dims = unique_dims[key];
            let incoming_output_bytes = checked_rgba_byte_len(expected_dims.0, expected_dims.1)?;
            let required_work_bytes = unique_work_bytes
                .get(key)
                .copied()
                .unwrap_or(incoming_output_bytes)
                .max(incoming_output_bytes);
            // Pre-evict unpinned LRU entries in `cache` FIRST, then evict retained layers from BOTH
            // `retained` AND `cache` (`evict_key_and_ptr`) so cache-owned strong `Arc`s cannot keep
            // evicted buffers alive while decoding `key` (P1-5 / Reg2).
            loop {
                let (ptrs, ret_unique) = unique_retained_ptrs_and_bytes(&retained);
                let cache_extra = cache.unpinned_cached_bytes(&ptrs);
                if ret_unique
                    .saturating_add(cache_extra)
                    .saturating_add(required_work_bytes)
                    <= max_live_layer_bytes
                {
                    break;
                }
                if cache.evict_oldest_unpinned(&ptrs) {
                    continue;
                }
                if let Some(evict_key) = retained_order.first().cloned() {
                    retained_order.remove(0);
                    if let Some(removed) = retained.remove(&evict_key) {
                        let removed_ptr = Arc::as_ptr(&removed) as usize;
                        drop(removed);
                        cache.evict_key_and_ptr(&evict_key, removed_ptr);
                    }
                    continue;
                }
                break;
            }
            let (ptrs_before, ret_unique_before) = unique_retained_ptrs_and_bytes(&retained);
            let live_before_decode =
                ret_unique_before.saturating_add(cache.unpinned_cached_bytes(&ptrs_before));
            let remaining_budget = max_live_layer_bytes.saturating_sub(live_before_decode);
            if required_work_bytes > remaining_budget {
                return Err(format!(
                    "character layer `{}` ({required_work_bytes} bytes) exceeds live preview memory budget ({max_live_layer_bytes} bytes)",
                    layer.part_id
                ));
            }
            stats.unique_decodes += 1;
            let loaded = load_layer_pinned_with_budget(
                key,
                &layer.image_path,
                cache,
                asset_root,
                overlay,
                assets_revision,
                remaining_budget,
            )?;
            let loaded_bytes = loaded.rgba.len();
            let peak_during_decode =
                live_before_decode.saturating_add(required_work_bytes.max(loaded_bytes));
            let (mut ptrs_after, mut unique_after) = unique_retained_ptrs_and_bytes(&retained);
            if ptrs_after.insert(Arc::as_ptr(&loaded) as usize) {
                unique_after = unique_after.saturating_add(loaded_bytes);
            }
            let live_after = unique_after.saturating_add(cache.unpinned_cached_bytes(&ptrs_after));
            stats.peak_live_layer_bytes = stats
                .peak_live_layer_bytes
                .max(peak_during_decode)
                .max(live_after);
            if keep_after && live_after <= max_live_layer_bytes {
                retained.insert(key.clone(), Arc::clone(&loaded));
                retained_order.push(key.clone());
            }
            loaded
        };

        let expected_src = checked_rgba_byte_len(img.width, img.height)?;
        if img.rgba.len() != expected_src {
            return Err(format!(
                "layer `{}` image buffer length {} does not match {}x{}",
                layer.part_id,
                img.rgba.len(),
                img.width,
                img.height
            ));
        }

        let canvas_rect = bounds.layer_canvas_rect(layer.offset, [src_rect[2], src_rect[3]]);
        let (texture_type, color_space) =
            resolve_authoritative_color_metadata(layer.texture_type, layer.color_space);
        let prepared = PreparedLayer {
            source: img.as_ref(),
            src_rect,
            dst_rect: [
                canvas_rect[0] * scale_f32,
                canvas_rect[1] * scale_f32,
                canvas_rect[2] * scale_f32,
                canvas_rect[3] * scale_f32,
            ],
            blend: layer.blend,
            mask: layer.mask,
            color: layer.color,
            texture_type,
            color_space,
        };
        blend_prepared_layer_into_accum(
            &prepared,
            out_w,
            out_h,
            blend_space,
            lut,
            &mut accum,
            &mut masks,
        );

        if !keep_after && retained.remove(key).is_some() {
            retained_order.retain(|k| k != key);
        }
    }

    let out = finalize_with_backdrop(&accum, out_w, out_h, backdrop, blend_space, lut);
    Ok((
        make_bevy_ui_image(out, UVec2::new(out_w, out_h)),
        UVec2::new(src_w, src_h),
        stats,
    ))
}

pub(super) fn render_texture_preview_image(
    spec: &TexturePreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
    asset_root: Option<&Path>,
    overlay: Option<&hiraku_engine::VfsOverlay>,
    assets_revision: u64,
    blend_space: BlendSpace,
) -> Result<(Image, UVec2), String> {
    let src = load_layer_pinned_with_budget(
        &spec.virtual_path,
        &spec.image_path,
        cache,
        asset_root,
        overlay,
        assets_revision,
        MAX_CHARACTER_PREVIEW_LIVE_BYTES,
    )?;
    let single_layer = CharacterPreviewLayer {
        part_id: spec.texture_id.clone(),
        slot_name: None,
        texture_id: spec.texture_id.clone(),
        virtual_path: spec.virtual_path.clone(),
        descriptor_path: spec.descriptor_path.clone(),
        image_path: spec.image_path.clone(),
        rect: spec.rect,
        offset: [0.0, 0.0],
        layer: 0.0,
        blend: PreviewBlendMode::Normal,
        mask: None,
        color: [255, 255, 255, 255],
        texture_type: spec.texture_type,
        color_space: spec.color_space,
    };
    let (rgba, out_size, src_size) = composite_layers_rgba_with_blend_space(
        &[(&single_layer, src.as_ref())],
        MAX_TEXTURE_LIGHTBOX_DIM,
        backdrop,
        blend_space,
    )?;
    Ok((make_bevy_ui_image(rgba, out_size), src_size))
}

pub(super) fn make_bevy_ui_image(rgba: Vec<u8>, size: UVec2) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: size.x,
            height: size.y,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}
