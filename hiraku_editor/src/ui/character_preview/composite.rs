use super::*;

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
        if size[0] <= 0.0 || size[1] <= 0.0 {
            continue;
        }
        let half_w = size[0] * 0.5;
        let half_h = size[1] * 0.5;
        min_x = min_x.min(offset[0] - half_w);
        max_x = max_x.max(offset[0] + half_w);
        min_y = min_y.min(offset[1] - half_h);
        max_y = max_y.max(offset[1] + half_h);
    }

    if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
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
}

fn srgb_to_linear_lut() -> &'static [f32; 256] {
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

fn linear_to_srgb_u8(linear: f32) -> u8 {
    let x = linear.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Bilinearly samples a premultiplied linear RGBA texel from `src` within `src_rect = [x, y, w, h]`.
fn sample_premul_linear(
    src: &DecodedRgbaImage,
    src_rect: [f32; 4],
    u: f32,
    v: f32,
    lut: &[f32; 256],
) -> [f32; 4] {
    let [rx, ry, rw, rh] = src_rect;
    let fx = rx + (u * rw).clamp(0.5, (rw - 0.5).max(0.5)) - 0.5;
    let fy = ry + (v * rh).clamp(0.5, (rh - 0.5).max(0.5)) - 0.5;

    let x0 = (fx.floor() as i32).clamp(0, src.width.saturating_sub(1) as i32) as u32;
    let y0 = (fy.floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
    let max_x = ((rx + rw - 1.0).floor() as i32).clamp(0, src.width.saturating_sub(1) as i32) as u32;
    let max_y =
        ((ry + rh - 1.0).floor() as i32).clamp(0, src.height.saturating_sub(1) as i32) as u32;
    let x1 = (x0 + 1).min(max_x);
    let y1 = (y0 + 1).min(max_y);

    let tx = (fx - fx.floor()).clamp(0.0, 1.0);
    let ty = (fy - fy.floor()).clamp(0.0, 1.0);

    let fetch = |px: u32, py: u32| -> [f32; 4] {
        let idx = ((py * src.width + px) * 4) as usize;
        let a = src.rgba[idx + 3] as f32 / 255.0;
        if a <= 0.0 {
            return [0.0; 4];
        }
        [
            lut[src.rgba[idx] as usize] * a,
            lut[src.rgba[idx + 1] as usize] * a,
            lut[src.rgba[idx + 2] as usize] * a,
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

/// Premultiplied linear compose matching `hiraku_sprite3d/src/sprite3d.wesl`.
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

/// Pure CPU multi-layer compositor (returns straight-alpha sRGB RGBA8 buffer of size `out_w × out_h`).
pub fn composite_layers_rgba(
    layers: &[(&CharacterPreviewLayer, &DecodedRgbaImage)],
    max_dim: u32,
    backdrop: PreviewBackdrop,
) -> Result<(Vec<u8>, UVec2, UVec2), String> {
    if layers.is_empty() {
        return Err("character pose has no visible layers".to_string());
    }

    let mut layer_extents = Vec::with_capacity(layers.len());
    let mut resolved_rects = Vec::with_capacity(layers.len());
    for (layer, src) in layers {
        let rect = layer
            .rect
            .unwrap_or([0.0, 0.0, src.width as f32, src.height as f32]);
        resolved_rects.push(rect);
        layer_extents.push((layer.offset, [rect[2], rect[3]]));
    }

    let bounds = compute_composite_bounds(&layer_extents)
        .ok_or_else(|| "character layers have empty bounds".to_string())?;
    let src_w = bounds.width().ceil().max(1.0) as u32;
    let src_h = bounds.height().ceil().max(1.0) as u32;
    let scale = (max_dim as f32 / src_w.max(src_h) as f32).min(1.0);
    let out_w = ((bounds.width() * scale).round() as u32).max(1);
    let out_h = ((bounds.height() * scale).round() as u32).max(1);

    let prepared: Vec<PreparedLayer<'_>> = layers
        .iter()
        .zip(resolved_rects)
        .map(|((layer, src), src_rect)| {
            let canvas_rect = bounds.layer_canvas_rect(layer.offset, [src_rect[2], src_rect[3]]);
            PreparedLayer {
                source: src,
                src_rect,
                dst_rect: [
                    canvas_rect[0] * scale,
                    canvas_rect[1] * scale,
                    canvas_rect[2] * scale,
                    canvas_rect[3] * scale,
                ],
                blend: layer.blend,
                mask: layer.mask,
                color: layer.color,
            }
        })
        .collect();

    let lut = srgb_to_linear_lut();
    let pixel_count = (out_w as usize) * (out_h as usize);
    let mut accum = vec![[0.0f32; 4]; pixel_count];

    let has_masks = prepared.iter().any(|l| l.mask.is_some());
    let mut masks = if has_masks {
        vec![[0.0f32; 8]; pixel_count]
    } else {
        Vec::new()
    };

    for layer in &prepared {
        let [dx, dy, dw, dh] = layer.dst_rect;
        if dw <= 0.0 || dh <= 0.0 {
            continue;
        }
        let x_start = (dx.floor() as i32).clamp(0, out_w as i32) as u32;
        let x_end = ((dx + dw).ceil() as i32).clamp(0, out_w as i32) as u32;
        let y_start = (dy.floor() as i32).clamp(0, out_h as i32) as u32;
        let y_end = ((dy + dh).ceil() as i32).clamp(0, out_h as i32) as u32;

        let tint_a = layer.color[3] as f32 / 255.0;
        let tint_r = lut[layer.color[0] as usize] * tint_a;
        let tint_g = lut[layer.color[1] as usize] * tint_a;
        let tint_b = lut[layer.color[2] as usize] * tint_a;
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
                let texel = sample_premul_linear(layer.source, layer.src_rect, u, v, lut);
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

    let out = finalize_with_backdrop(&accum, out_w, out_h, backdrop, lut);
    Ok((out, UVec2::new(out_w, out_h), UVec2::new(src_w, src_h)))
}

fn finalize_with_backdrop(
    accum: &[[f32; 4]],
    width: u32,
    height: u32,
    backdrop: PreviewBackdrop,
    lut: &[f32; 256],
) -> Vec<u8> {
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let tile = 14u32;
    let checker_a = lut[42];
    let checker_b = lut[58];
    let dark = lut[22];
    let light = lut[224];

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
            out[o] = linear_to_srgb_u8(r);
            out[o + 1] = linear_to_srgb_u8(g);
            out[o + 2] = linear_to_srgb_u8(b);
            out[o + 3] = 255;
        }
    }
    out
}

pub(super) fn render_character_preview_image(
    spec: &CharacterPreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
) -> Result<(Image, UVec2), String> {
    let needed = spec.layers.len().max(MAX_CACHED_SOURCE_IMAGES);
    for layer in &spec.layers {
        let _ = cache.get_or_load_with_capacity(&layer.image_path, needed)?;
    }
    let mut borrowed: Vec<(&CharacterPreviewLayer, &DecodedRgbaImage)> =
        Vec::with_capacity(spec.layers.len());
    for layer in &spec.layers {
        let img = cache.entries.get(&layer.image_path).ok_or_else(|| {
            format!(
                "layer image `{}` was evicted before composition",
                layer.image_path.display()
            )
        })?;
        borrowed.push((layer, img));
    }
    let (rgba, out_size, src_size) =
        composite_layers_rgba(&borrowed, MAX_COMPOSITE_DIM, backdrop)?;
    Ok((make_bevy_ui_image(rgba, out_size), src_size))
}

pub(super) fn render_texture_preview_image(
    spec: &TexturePreviewSpec,
    backdrop: PreviewBackdrop,
    cache: &mut DecodedImageCache,
) -> Result<(Image, UVec2), String> {
    let _ = cache.get_or_load(&spec.image_path)?;
    let src = cache
        .entries
        .get(&spec.image_path)
        .expect("preloaded texture source image");
    let single_layer = CharacterPreviewLayer {
        part_id: spec.texture_id.clone(),
        slot_name: None,
        texture_id: spec.texture_id.clone(),
        image_path: spec.image_path.clone(),
        rect: spec.rect,
        offset: [0.0, 0.0],
        layer: 0.0,
        blend: PreviewBlendMode::Normal,
        mask: None,
        color: [255, 255, 255, 255],
    };
    let (rgba, out_size, src_size) =
        composite_layers_rgba(&[(&single_layer, src)], MAX_TEXTURE_LIGHTBOX_DIM, backdrop)?;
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
