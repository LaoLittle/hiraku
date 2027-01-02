use super::{MAX_UI_PREVIEW_SLICE_BYTES, MAX_UI_PREVIEW_TEXTURE_DIM, MAX_UI_TEXTURE_CACHE};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::authoring::AuthoringIndex;
use crate::model::texture_decode::{
    DecodedRgbaImage, FileStamp, collect_texture_preview_dependency_stamps, crop_decoded_rgba,
    decode_virtual_texture_rgba, dependency_stamps_changed, linear_to_srgb_f32, linear_to_srgb_u8,
    measure_texture_preview_dimensions, overlay_fingerprint, probe_texture_catalog_stamp,
    probe_virtual_file_stamp, resize_rgba_premultiplied_linear,
    resolve_authoritative_color_metadata, srgb_to_linear_f32,
};
use crate::model::ui_document::{
    FlowMainAxis, UiDocumentModel, UiModifierCategory, UiPreviewEnvironment,
    collect_ui_image_texture_ids, parse_ui_document_entry_with_env,
};
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};
use crate::ui::start_screen::AppViewMode;
use bevy::asset::RenderAssetUsages;
use bevy::image::Image as BevyImage;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use hiraku_engine::BlendSpace;
use hiraku_engine::authoring::{AuthoringPreviewCatalog, PreviewColorSpace, PreviewTextureType};
use hiraku_script::ScriptSource;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiPreviewState {
    #[default]
    Normal,
    Hovered,
    Pressed,
    Disabled,
}

impl UiPreviewState {
    pub(super) fn short_label(self) -> &'static str {
        match self {
            Self::Normal => "Norm",
            Self::Hovered => "Hov",
            Self::Pressed => "Prs",
            Self::Disabled => "Dis",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UiDragKind {
    Move,
    Resize,
}

#[derive(Clone, Debug)]
pub(super) struct ActiveUiDrag {
    pub(super) doc_path: String,
    pub(super) source_generation: u64,
    pub(super) source_hash: u64,
    pub(super) widget_id: usize,
    pub(super) kind: UiDragKind,
    pub(super) is_flow_child: bool,
    pub(super) entry_name: Option<String>,
    pub(super) callee_name: String,
    pub(super) invocation_span: std::ops::Range<usize>,
    pub(super) weighted_axis: Option<FlowMainAxis>,
    pub(super) layout_snapshot: UiDocumentModel,
    pub(super) start_cursor: Vec2,
    pub(super) start_rect: [f32; 4],
    pub(super) current_rect: [f32; 4],
}

#[derive(Clone, Debug)]
pub(super) struct CachedUiTextureEntry {
    pub(super) handle: Option<Handle<BevyImage>>,
    pub(super) decoded: Option<Arc<DecodedRgbaImage>>,
    pub(super) stamps: Vec<(String, FileStamp)>,
    pub(super) settings_stamp: FileStamp,
    pub(super) catalog_stamp: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct CachedUiSizeEntry {
    pub(super) size: Option<Vec2>,
    pub(super) stamps: Vec<(String, FileStamp)>,
    pub(super) settings_stamp: FileStamp,
    pub(super) catalog_stamp: Option<u64>,
}

/// One flushed compositor depth slice, cropped to the slice's dirty bounds (R4b-P1).
///
/// `rect` is `[x, y, width, height]` in compositor pixels; `rgba` holds exactly
/// `width * height * 4` bytes of `Rgba8UnormSrgb` data for that crop rect only.
pub(super) struct UiCanvasSliceImage {
    pub(super) rect: [u32; 4],
    pub(super) rgba: Vec<u8>,
}

impl UiCanvasSliceImage {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    pub(super) fn into_bevy_image(self) -> BevyImage {
        BevyImage::new(
            Extent3d {
                width: self.rect[2].max(1),
                height: self.rect[3].max(1),
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            self.rgba,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        )
    }
}

/// Outcome of [`UiCanvasCompositor::request_depth_flush`].
pub(super) enum UiDepthFlush {
    /// The pending slice was flushed as a cropped image.
    Slice(UiCanvasSliceImage),
    /// Nothing visible was painted since the previous flush; no slice needed (empty slices merge).
    Empty,
    /// Flushing would exceed the aggregate slice byte budget: the compositor switched to coarse
    /// merge mode and keeps accumulating into one trailing slice. The caller must paint the
    /// uncomposited visual *above* that trailing slice (see [`UiCanvasCompositor::flush_slice`]).
    Coarse,
}

/// Destination-aware UI preview canvas compositor that blends widget fills and decoded images in
/// the project's exact working [`BlendSpace`] (`BlendSpace::Linear` vs `BlendSpace::Srgb`),
/// matching runtime `crates/hiraku_engine/src/render/color_ui.rs` across arbitrary destinations
/// (over black, over white, over colored panels, and across stacked semi-transparent layers: T10).
///
/// Supports both single-pass opaque output (`finish_rgba8`, tests) and ordered depth-slice
/// flushing ([`Self::request_depth_flush`] / [`Self::flush_slice`] +
/// [`Self::mark_uncomposited_rect`]) so non-composited Bevy UI nodes (`Text`, input placeholders,
/// slider/checkbox indicators) interleave with earlier and later artwork in exact authored paint
/// order without sacrificing working-space destination math.
///
/// Memory (R4b-P1): every overlay slice is cropped to its dirty bounds, empty slices are skipped,
/// and the aggregate emitted bytes are capped by a slice byte budget (falling back to one coarse
/// trailing slice when exceeded). The scratch buffers can be [`Self::reset`] and reused across
/// live-drag frames.
pub(super) struct UiCanvasCompositor {
    width: u32,
    height: u32,
    blend_space: BlendSpace,
    /// Cumulative ground-truth working RGB accumulator across the entire paint stack:
    /// linear RGB when `BlendSpace::Linear`, sRGB `[0..1]` when `BlendSpace::Srgb`.
    pixels: Vec<[f32; 3]>,
    /// True until the initial opaque backdrop slice (Slice 0) has been flushed.
    is_base_slice: bool,
    /// Dirty bounds `[x0, y0, x1, y1)` of the active slice (always the full canvas for Slice 0);
    /// `None` when nothing was painted since the previous flush.
    slice_bounds: Option<[u32; 4]>,
    /// Per-pixel accumulated Porter-Duff source-over coverage in the active overlay slice.
    slice_alpha: Vec<f32>,
    /// Per-pixel accumulated working-space premultiplied RGB in the active overlay slice.
    slice_premul: Vec<[f32; 3]>,
    /// Per-pixel mask tracking where an uncomposited Bevy UI visual widget (such as `Text`)
    /// sits above the last opaque pixel and below the active overlay slice.
    uncomposited_mask: Vec<bool>,
    /// Requested aggregate byte budget for all emitted slice images of one canvas rebuild.
    slice_byte_budget: usize,
    /// Bytes emitted so far across all flushed slices of this canvas rebuild.
    emitted_slice_bytes: usize,
    /// Coarse fallback: once the budget would be exceeded, stop flushing intermediate slices.
    coarse_merge: bool,
}

impl UiCanvasCompositor {
    pub(super) fn new(width: u32, height: u32, clear_srgb: [f32; 3], blend_space: BlendSpace) -> Self {
        let mut comp = Self {
            width: 1,
            height: 1,
            blend_space,
            pixels: Vec::new(),
            is_base_slice: true,
            slice_bounds: None,
            slice_alpha: Vec::new(),
            slice_premul: Vec::new(),
            uncomposited_mask: Vec::new(),
            slice_byte_budget: MAX_UI_PREVIEW_SLICE_BYTES,
            emitted_slice_bytes: 0,
            coarse_merge: false,
        };
        comp.reset(width, height, clear_srgb, blend_space);
        comp
    }

    /// Re-initializes the compositor for a new canvas rebuild while reusing every scratch
    /// allocation (used across live-drag frames).
    pub(super) fn reset(
        &mut self,
        width: u32,
        height: u32,
        clear_srgb: [f32; 3],
        blend_space: BlendSpace,
    ) {
        let width = width.max(1);
        let height = height.max(1);
        let init = match blend_space {
            BlendSpace::Linear => [
                srgb_to_linear_f32(clear_srgb[0]),
                srgb_to_linear_f32(clear_srgb[1]),
                srgb_to_linear_f32(clear_srgb[2]),
            ],
            BlendSpace::Srgb => [
                clear_srgb[0].clamp(0.0, 1.0),
                clear_srgb[1].clamp(0.0, 1.0),
                clear_srgb[2].clamp(0.0, 1.0),
            ],
        };
        let len = (width as usize) * (height as usize);
        self.width = width;
        self.height = height;
        self.blend_space = blend_space;
        self.pixels.clear();
        self.pixels.resize(len, init);
        // Overlay buffers are lazily (re)sized on first overlay write; clearing keeps capacity.
        self.slice_alpha.clear();
        self.slice_premul.clear();
        self.uncomposited_mask.clear();
        self.is_base_slice = true;
        self.slice_bounds = Some([0, 0, width, height]);
        self.emitted_slice_bytes = 0;
        self.coarse_merge = false;
    }

    /// Overrides the aggregate slice byte budget (clamped so the opaque base slice plus one
    /// full-canvas coarse trailing slice always fit).
    pub(super) fn set_slice_byte_budget(&mut self, bytes: usize) {
        self.slice_byte_budget = bytes;
    }

    fn canvas_bytes(&self) -> usize {
        self.pixels.len() * 4
    }

    /// Effective aggregate byte budget: never below base slice + one coarse trailing slice.
    pub(super) fn effective_slice_byte_budget(&self) -> usize {
        self.slice_byte_budget.max(self.canvas_bytes() * 2)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn emitted_slice_bytes(&self) -> usize {
        self.emitted_slice_bytes
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn is_coarse_merge(&self) -> bool {
        self.coarse_merge
    }

    fn ensure_overlay_slice_buffers(&mut self) {
        let len = self.pixels.len();
        if self.slice_alpha.len() != len {
            self.slice_alpha.clear();
            self.slice_alpha.resize(len, 0.0);
        }
        if self.slice_premul.len() != len {
            self.slice_premul.clear();
            self.slice_premul.resize(len, [0.0; 3]);
        }
    }

    fn extend_slice_bounds(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) {
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        self.slice_bounds = Some(match self.slice_bounds {
            Some([bx0, by0, bx1, by1]) => [bx0.min(x0), by0.min(y0), bx1.max(x1), by1.max(y1)],
            None => [x0, y0, x1, y1],
        });
    }

    #[inline]
    fn encode_working_rgb(blend_space: BlendSpace, rgb: [f32; 3]) -> [u8; 3] {
        match blend_space {
            BlendSpace::Linear => [
                linear_to_srgb_u8(rgb[0]),
                linear_to_srgb_u8(rgb[1]),
                linear_to_srgb_u8(rgb[2]),
            ],
            BlendSpace::Srgb => [
                (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            ],
        }
    }

    #[inline]
    fn working_to_linear(blend_space: BlendSpace, v: f32) -> f32 {
        match blend_space {
            BlendSpace::Linear => v.clamp(0.0, 1.0),
            BlendSpace::Srgb => srgb_to_linear_f32(v.clamp(0.0, 1.0)),
        }
    }

    /// Destination-aware straight-alpha encoding for a translucent overlay pixel above an
    /// uncomposited Bevy UI visual (R4b-P2).
    ///
    /// The editor UI camera blends `Rgba8UnormSrgb` overlay textures in *linear* light, while the
    /// project may composite in `BlendSpace::Srgb`. Given the known working-space backdrop
    /// (everything beneath this slice except the uncomposited glyphs, which the CPU cannot see)
    /// and the working-space target, solve for the smallest alpha `A >= slice_alpha` and a
    /// linear color `C ∈ [0, 1]` such that `C * A + backdrop_lin * (1 - A) == target_lin`.
    ///
    /// Result: every non-glyph pixel inside the uncomposited rect reproduces the exact
    /// working-space result seen outside the rect (no seam at the widget bounds), and glyph pixels
    /// are covered with at least the authored coverage (exact in `BlendSpace::Linear`, a close
    /// approximation in `BlendSpace::Srgb`).
    fn encode_destination_aware(
        blend_space: BlendSpace,
        target_work: [f32; 3],
        backdrop_work: [f32; 3],
        slice_alpha: f32,
    ) -> [u8; 4] {
        let t = target_work.map(|v| Self::working_to_linear(blend_space, v));
        let b = backdrop_work.map(|v| Self::working_to_linear(blend_space, v));
        let mut a = slice_alpha.clamp(0.0, 1.0);
        for c in 0..3 {
            if b[c] > t[c] && b[c] > 0.0 {
                a = a.max(1.0 - t[c] / b[c]);
            }
            if t[c] > b[c] && b[c] < 1.0 {
                a = a.max((t[c] - b[c]) / (1.0 - b[c]));
            }
        }
        // Round alpha UP (with a tiny epsilon) so the quantized alpha stays inside the feasible
        // range and the solved color never needs clamping.
        let a8 = ((a.clamp(0.0, 1.0) * 255.0 - 1e-3).ceil()).clamp(1.0, 255.0) as u8;
        let aq = f32::from(a8) / 255.0;
        let solve = |c: usize| ((t[c] - b[c] * (1.0 - aq)) / aq).clamp(0.0, 1.0);
        [
            linear_to_srgb_u8(solve(0)),
            linear_to_srgb_u8(solve(1)),
            linear_to_srgb_u8(solve(2)),
            a8,
        ]
    }

    pub(super) fn fill_rect(&mut self, rect: [f32; 4], color_srgba: [f32; 4]) {
        let a = color_srgba[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.clip_rect(rect) else {
            return;
        };
        let src = match self.blend_space {
            BlendSpace::Linear => [
                srgb_to_linear_f32(color_srgba[0].clamp(0.0, 1.0)),
                srgb_to_linear_f32(color_srgba[1].clamp(0.0, 1.0)),
                srgb_to_linear_f32(color_srgba[2].clamp(0.0, 1.0)),
            ],
            BlendSpace::Srgb => [
                color_srgba[0].clamp(0.0, 1.0),
                color_srgba[1].clamp(0.0, 1.0),
                color_srgba[2].clamp(0.0, 1.0),
            ],
        };
        if !self.is_base_slice {
            self.ensure_overlay_slice_buffers();
        }
        let is_overlay = !self.is_base_slice;
        let inv_a = 1.0 - a;
        let w = self.width as usize;
        for y in y0..y1 {
            let row = (y as usize) * w;
            for x in x0..x1 {
                let idx = row + x as usize;
                let dst = &mut self.pixels[idx];
                dst[0] = src[0] * a + dst[0] * inv_a;
                dst[1] = src[1] * a + dst[1] * inv_a;
                dst[2] = src[2] * a + dst[2] * inv_a;
                if is_overlay {
                    let pm = &mut self.slice_premul[idx];
                    pm[0] = src[0] * a + pm[0] * inv_a;
                    pm[1] = src[1] * a + pm[1] * inv_a;
                    pm[2] = src[2] * a + pm[2] * inv_a;
                    self.slice_alpha[idx] = a + self.slice_alpha[idx] * inv_a;
                }
            }
        }
        self.extend_slice_bounds(x0, y0, x1, y1);
    }

    pub(super) fn draw_image(
        &mut self,
        rect: [f32; 4],
        img: &DecodedRgbaImage,
        tint_srgba: [f32; 4],
    ) {
        if img.width == 0 || img.height == 0 || img.rgba.len() < (img.width as usize) * (img.height as usize) * 4 {
            return;
        }
        let tint_a = tint_srgba[3].clamp(0.0, 1.0);
        if tint_a <= 0.0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.clip_rect(rect) else {
            return;
        };
        if !self.is_base_slice {
            self.ensure_overlay_slice_buffers();
        }
        let is_overlay = !self.is_base_slice;
        let (tex_type, color_space) =
            resolve_authoritative_color_metadata(img.texture_type, img.color_space);
        let tint_rgb = match self.blend_space {
            BlendSpace::Linear => [
                srgb_to_linear_f32(tint_srgba[0].clamp(0.0, 1.0)),
                srgb_to_linear_f32(tint_srgba[1].clamp(0.0, 1.0)),
                srgb_to_linear_f32(tint_srgba[2].clamp(0.0, 1.0)),
            ],
            BlendSpace::Srgb => [
                tint_srgba[0].clamp(0.0, 1.0),
                tint_srgba[1].clamp(0.0, 1.0),
                tint_srgba[2].clamp(0.0, 1.0),
            ],
        };

        let [rx, ry, rw, rh] = rect;
        if rw <= 0.0 || rh <= 0.0 {
            return;
        }
        let sw = img.width as f32;
        let sh = img.height as f32;
        let src_w_i = (img.width - 1) as usize;
        let src_h_i = (img.height - 1) as usize;
        let src_stride = img.width as usize;
        let dst_stride = self.width as usize;
        let blend_space = self.blend_space;

        let decode_channel = |v_norm: f32| -> f32 {
            match blend_space {
                BlendSpace::Linear => match color_space {
                    PreviewColorSpace::Srgb => srgb_to_linear_f32(v_norm),
                    PreviewColorSpace::Linear => v_norm,
                },
                BlendSpace::Srgb => match (color_space, tex_type) {
                    (PreviewColorSpace::Linear, PreviewTextureType::Color) => {
                        linear_to_srgb_f32(v_norm)
                    }
                    _ => v_norm,
                },
            }
        };

        let sample_px = |px: usize, py: usize| -> [f32; 4] {
            let idx = (py * src_stride + px) * 4;
            let r = decode_channel(f32::from(img.rgba[idx]) / 255.0);
            let g = decode_channel(f32::from(img.rgba[idx + 1]) / 255.0);
            let b = decode_channel(f32::from(img.rgba[idx + 2]) / 255.0);
            let a = f32::from(img.rgba[idx + 3]) / 255.0;
            [r, g, b, a]
        };

        // Tight painted bounds (transparent image margins do not grow the slice crop).
        let (mut px0, mut py0, mut px1, mut py1) = (u32::MAX, u32::MAX, 0u32, 0u32);
        for y in y0..y1 {
            let v = (((y as f32) + 0.5 - ry) / rh).clamp(0.0, 1.0);
            let sy = (v * sh - 0.5).clamp(0.0, (img.height - 1) as f32);
            let sy0 = sy.floor() as usize;
            let sy1 = (sy0 + 1).min(src_h_i);
            let fy = sy - (sy0 as f32);

            let row = (y as usize) * dst_stride;
            for x in x0..x1 {
                let u = (((x as f32) + 0.5 - rx) / rw).clamp(0.0, 1.0);
                let sx = (u * sw - 0.5).clamp(0.0, (img.width - 1) as f32);
                let sx0 = sx.floor() as usize;
                let sx1 = (sx0 + 1).min(src_w_i);
                let fx = sx - (sx0 as f32);

                let c00 = sample_px(sx0, sy0);
                let c10 = sample_px(sx1, sy0);
                let c01 = sample_px(sx0, sy1);
                let c11 = sample_px(sx1, sy1);

                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;

                let sr = (c00[0] * w00 + c10[0] * w10 + c01[0] * w01 + c11[0] * w11) * tint_rgb[0];
                let sg = (c00[1] * w00 + c10[1] * w10 + c01[1] * w01 + c11[1] * w11) * tint_rgb[1];
                let sb = (c00[2] * w00 + c10[2] * w10 + c01[2] * w01 + c11[2] * w11) * tint_rgb[2];
                let sa = ((c00[3] * w00 + c10[3] * w10 + c01[3] * w01 + c11[3] * w11) * tint_a)
                    .clamp(0.0, 1.0);
                if sa <= 0.0 {
                    continue;
                }
                px0 = px0.min(x);
                py0 = py0.min(y);
                px1 = px1.max(x + 1);
                py1 = py1.max(y + 1);
                let inv_a = 1.0 - sa;
                let idx = row + x as usize;
                let dst = &mut self.pixels[idx];
                dst[0] = sr * sa + dst[0] * inv_a;
                dst[1] = sg * sa + dst[1] * inv_a;
                dst[2] = sb * sa + dst[2] * inv_a;
                if is_overlay {
                    let pm = &mut self.slice_premul[idx];
                    pm[0] = sr * sa + pm[0] * inv_a;
                    pm[1] = sg * sa + pm[1] * inv_a;
                    pm[2] = sb * sa + pm[2] * inv_a;
                    self.slice_alpha[idx] = sa + self.slice_alpha[idx] * inv_a;
                }
            }
        }
        self.extend_slice_bounds(px0, py0, px1, py1);
    }

    /// Marks `rect` as containing an uncomposited Bevy UI visual widget (`Text`, placeholder, etc.)
    /// emitted at the current point in the ordered paint stack so any subsequent translucent
    /// artwork slice encodes destination-aware alpha over `rect` while keeping exact opaque
    /// working-space pixels everywhere else.
    pub(super) fn mark_uncomposited_rect(&mut self, rect: [f32; 4]) {
        let Some((x0, y0, x1, y1)) = self.clip_rect(rect) else {
            return;
        };
        if self.uncomposited_mask.len() != self.pixels.len() {
            self.uncomposited_mask.clear();
            self.uncomposited_mask.resize(self.pixels.len(), false);
        }
        let w = self.width as usize;
        for y in y0..y1 {
            let row = (y as usize) * w;
            self.uncomposited_mask[row + x0 as usize..row + x1 as usize].fill(true);
        }
    }

    /// Requests an ordered depth flush before an uncomposited visual widget.
    ///
    /// Flushes the pending slice (cropped to its dirty bounds) unless doing so would push the
    /// aggregate emitted bytes past the budget (minus a reserved full-canvas trailing slice), in
    /// which case the compositor permanently enters coarse merge mode for this rebuild.
    pub(super) fn request_depth_flush(&mut self) -> UiDepthFlush {
        if self.coarse_merge {
            return UiDepthFlush::Coarse;
        }
        let Some([x0, y0, x1, y1]) = self.slice_bounds else {
            return UiDepthFlush::Empty;
        };
        let predicted = ((x1 - x0) as usize) * ((y1 - y0) as usize) * 4;
        if self.emitted_slice_bytes + predicted + self.canvas_bytes()
            > self.effective_slice_byte_budget()
        {
            self.coarse_merge = true;
            return UiDepthFlush::Coarse;
        }
        self.flush_slice()
            .map_or(UiDepthFlush::Empty, UiDepthFlush::Slice)
    }

    /// Unconditionally flushes the pending slice cropped to its dirty bounds (always flushing the
    /// opaque full-canvas Slice 0 first). Returns `None` when nothing visible is pending.
    ///
    /// Always within budget: [`Self::request_depth_flush`] reserves one full canvas for this.
    pub(super) fn flush_slice(&mut self) -> Option<UiCanvasSliceImage> {
        let [x0, y0, x1, y1] = self.slice_bounds.take()?;
        let crop_w = x1 - x0;
        let crop_h = y1 - y0;
        let mut out = Vec::with_capacity((crop_w as usize) * (crop_h as usize) * 4);
        let blend_space = self.blend_space;
        let stride = self.width as usize;
        if self.is_base_slice {
            for y in y0..y1 {
                let row = (y as usize) * stride;
                for x in x0..x1 {
                    let [r8, g8, b8] =
                        Self::encode_working_rgb(blend_space, self.pixels[row + x as usize]);
                    out.extend_from_slice(&[r8, g8, b8, 255]);
                }
            }
            self.is_base_slice = false;
            self.emitted_slice_bytes += out.len();
            return Some(UiCanvasSliceImage {
                rect: [x0, y0, crop_w, crop_h],
                rgba: out,
            });
        }

        self.ensure_overlay_slice_buffers();
        let mut any_visible = false;
        for y in y0..y1 {
            let row = (y as usize) * stride;
            for x in x0..x1 {
                let idx = row + x as usize;
                let sa = self.slice_alpha[idx].clamp(0.0, 1.0);
                let pm = self.slice_premul[idx];
                self.slice_alpha[idx] = 0.0;
                self.slice_premul[idx] = [0.0; 3];
                if sa <= 0.0 {
                    out.extend_from_slice(&[0, 0, 0, 0]);
                    continue;
                }
                any_visible = true;
                let over_uncomposited = self
                    .uncomposited_mask
                    .get(idx)
                    .copied()
                    .unwrap_or(false);
                let target = self.pixels[idx];
                if sa >= 1.0 - 1e-5 || !over_uncomposited {
                    let [r8, g8, b8] = Self::encode_working_rgb(blend_space, target);
                    out.extend_from_slice(&[r8, g8, b8, 255]);
                    if sa >= 1.0 - 1e-5 && over_uncomposited {
                        self.uncomposited_mask[idx] = false;
                    }
                } else {
                    // Working-space backdrop beneath this slice (excluding uncomposited glyphs).
                    let inv = 1.0 - sa;
                    let backdrop = [
                        ((target[0] - pm[0]) / inv).clamp(0.0, 1.0),
                        ((target[1] - pm[1]) / inv).clamp(0.0, 1.0),
                        ((target[2] - pm[2]) / inv).clamp(0.0, 1.0),
                    ];
                    out.extend_from_slice(&Self::encode_destination_aware(
                        blend_space,
                        target,
                        backdrop,
                        sa,
                    ));
                }
            }
        }
        if !any_visible {
            return None;
        }
        self.emitted_slice_bytes += out.len();
        Some(UiCanvasSliceImage {
            rect: [x0, y0, crop_w, crop_h],
            rgba: out,
        })
    }

    #[cfg(test)]
    pub(super) fn finish_rgba8(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        let blend_space = self.blend_space;
        for rgb in self.pixels {
            let [r8, g8, b8] = Self::encode_working_rgb(blend_space, rgb);
            out.extend_from_slice(&[r8, g8, b8, 255]);
        }
        out
    }

    fn clip_rect(&self, rect: [f32; 4]) -> Option<(u32, u32, u32, u32)> {
        let [rx, ry, rw, rh] = rect;
        if rw <= 0.0 || rh <= 0.0 {
            return None;
        }
        let x0 = rx.floor().max(0.0) as u32;
        let y0 = ry.floor().max(0.0) as u32;
        let x1 = (rx + rw).ceil().clamp(0.0, self.width as f32) as u32;
        let y1 = (ry + rh).ceil().clamp(0.0, self.height as f32) as u32;
        (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
    }
}

#[derive(Resource)]
pub struct UiEditorState {
    pub active_doc: Option<String>,
    pub active_entry: Option<String>,
    pub selected_widget: Option<usize>,
    pub code_mode: bool,
    pub on_click_code_mode: bool,
    pub show_grid: bool,
    pub zoom: f32,
    pub preview_state: UiPreviewState,
    pub modifier_category: UiModifierCategory,
    pub screen_drawer_open: bool,
    pub model: UiDocumentModel,
    pub diagnostics: Vec<String>,
    pub(super) custom_screen_name: String,
    pub(super) screen_status_msg: Option<String>,
    pub(super) texture_filter: String,
    pub(super) draft_param_name: String,
    pub(super) draft_param_type: String,
    pub(super) draft_import_names: String,
    pub(super) draft_import_module: String,
    pub(super) draft_var_name: String,
    pub(super) draft_var_type: String,
    pub(super) draft_var_init: String,
    pub(super) draft_helper_name: String,
    pub(super) draft_helper_params: String,
    pub(super) draft_helper_ret: String,
    pub(super) draft_helper_body: String,
    pub(super) last_project_revision: u64,
    pub(super) last_assets_revision: u64,
    pub(super) last_overlay_sig: u64,
    pub(super) last_blend_space: BlendSpace,
    pub(super) last_active_doc: Option<String>,
    pub(super) last_active_entry: Option<String>,
    pub(super) last_doc_source_hash: u64,
    pub(super) last_asset_count: usize,
    pub(super) left_dirty: bool,
    pub(super) canvas_dirty: bool,
    pub(super) inspector_dirty: bool,
    pub(super) diag_dirty: bool,
    pub(super) pending_code_seed: bool,
    pub(super) pending_field_seed: bool,
    pub(super) drag: Option<ActiveUiDrag>,
    /// Tracks the last project root synchronized with `sync_asset_caches` independently of the
    /// lazily-loaded `catalog` / `catalog_root` so image-free UI documents stabilize after one sync (N2).
    pub(super) synced_project_root: Option<PathBuf>,
    pub(super) catalog: Option<AuthoringPreviewCatalog>,
    pub(super) catalog_root: Option<PathBuf>,
    pub(super) catalog_settings_stamp: Option<FileStamp>,
    pub(super) texture_handles: HashMap<String, CachedUiTextureEntry>,
    pub(super) texture_cache_order: VecDeque<String>,
    pub(super) preview_image_sizes: HashMap<String, CachedUiSizeEntry>,
    pub(super) composited_canvas_handles: Vec<Handle<BevyImage>>,
    /// Compositor scratch buffers retained only while a live canvas drag is active so per-frame
    /// drag rebuilds reuse their allocations (R4b-P1); dropped once the drag ends.
    pub(super) compositor_scratch: Option<UiCanvasCompositor>,
    pub preview_viewport_size: Option<(u32, u32)>,
    pub preview_safe_area_insets: [f32; 4],
    pub(super) canvas_scale: f32,
    pub(super) authoring_index: AuthoringIndex,
}

impl Default for UiEditorState {
    fn default() -> Self {
        Self {
            active_doc: None,
            active_entry: None,
            selected_widget: None,
            code_mode: false,
            on_click_code_mode: false,
            show_grid: true,
            zoom: 1.0,
            preview_state: UiPreviewState::Normal,
            modifier_category: UiModifierCategory::Layout,
            screen_drawer_open: false,
            model: UiDocumentModel::default(),
            diagnostics: Vec::new(),
            custom_screen_name: String::new(),
            screen_status_msg: None,
            texture_filter: String::new(),
            draft_param_name: String::new(),
            draft_param_type: "Int".to_string(),
            draft_import_names: String::new(),
            draft_import_module: "@ui.locale".to_string(),
            draft_var_name: String::new(),
            draft_var_type: "Int".to_string(),
            draft_var_init: "0".to_string(),
            draft_helper_name: String::new(),
            draft_helper_params: String::new(),
            draft_helper_ret: "String".to_string(),
            draft_helper_body: "\"\"".to_string(),
            last_project_revision: u64::MAX,
            last_assets_revision: u64::MAX,
            last_overlay_sig: 0,
            last_blend_space: BlendSpace::Linear,
            last_active_doc: None,
            last_active_entry: None,
            last_doc_source_hash: 0,
            last_asset_count: usize::MAX,
            left_dirty: true,
            canvas_dirty: true,
            inspector_dirty: true,
            diag_dirty: false,
            pending_code_seed: false,
            pending_field_seed: false,
            drag: None,
            synced_project_root: None,
            catalog: None,
            catalog_root: None,
            catalog_settings_stamp: None,
            texture_handles: HashMap::new(),
            texture_cache_order: VecDeque::new(),
            preview_image_sizes: HashMap::new(),
            composited_canvas_handles: Vec::new(),
            compositor_scratch: None,
            preview_viewport_size: None,
            preview_safe_area_insets: [0.0; 4],
            canvas_scale: 0.35,
            authoring_index: AuthoringIndex::default(),
        }
    }
}

impl UiEditorState {
    pub(super) fn effective_index<'a>(&'a self, project: &'a EditorProject) -> &'a AuthoringIndex {
        if self.authoring_index.index_generation >= project.authoring_index.index_generation
            && !self.authoring_index.documents.is_empty()
        {
            &self.authoring_index
        } else {
            &project.authoring_index
        }
    }

    pub(super) fn invalidate_textures(&mut self) {
        self.catalog = None;
        self.catalog_root = None;
        self.catalog_settings_stamp = None;
        self.texture_handles.clear();
        self.texture_cache_order.clear();
        self.preview_image_sizes.clear();
    }

    pub(super) fn sync_asset_caches(&mut self, project: &EditorProject) -> bool {
        let mut pass = FreshnessPass::default();
        self.sync_asset_caches_with(project, &mut pass)
    }

    /// Synchronizes texture caches once and returns the shared [`FreshnessPass`] (one lazy
    /// `settings.hson` probe, one lazy catalog stamp) that every texture/size resolution in the
    /// same canvas rebuild reuses, instead of re-syncing and re-probing per resolved texture
    /// (R4b-P2).
    pub(super) fn begin_texture_pass(&mut self, project: &EditorProject) -> FreshnessPass {
        let mut pass = FreshnessPass::default();
        let _ = self.sync_asset_caches_with(project, &mut pass);
        pass
    }

    /// Core cache synchronization. On return, every entry still cached has been verified fresh
    /// against `pass` (`pass.cache_verified`), so callers sharing `pass` skip re-checking them.
    pub(super) fn sync_asset_caches_with(
        &mut self,
        project: &EditorProject,
        pass: &mut FreshnessPass,
    ) -> bool {
        let asset_sig =
            project.assets.engine_catalog.textures.len() ^ (project.psd_sources.len() << 16);
        let ov_sig = overlay_fingerprint(Some(&project.psd_overlay));
        let changed = self.last_assets_revision != project.assets_revision
            || self.last_overlay_sig != ov_sig
            || self.last_asset_count != asset_sig
            || self.last_blend_space != project.blend_space
            || self.synced_project_root.as_deref() != Some(project.root.as_path());
        if changed {
            self.invalidate_textures();
            self.synced_project_root = Some(project.root.clone());
            self.last_assets_revision = project.assets_revision;
            self.last_overlay_sig = ov_sig;
            self.last_asset_count = asset_sig;
            self.last_blend_space = project.blend_space;
            pass.cache_verified = true;
            return true;
        }

        if pass.cache_verified {
            return false;
        }

        if self.catalog.is_none()
            && self.texture_handles.is_empty()
            && self.preview_image_sizes.is_empty()
        {
            pass.cache_verified = true;
            return false;
        }

        // T6: Compute one shared `settings.hson` stamp and (at most one lazy) catalog directory
        // stamp across the entire freshness pass instead of walking `texturesDir` per entry,
        // and check `settings.hson` freshness for successful previews too so changing `texturesDir`
        // invalidates cached UI editor previews immediately.
        let settings_stamp = pass.settings_stamp(project).clone();
        if self
            .catalog_settings_stamp
            .as_ref()
            .is_some_and(|prev| *prev != settings_stamp)
        {
            self.invalidate_textures();
            pass.cache_verified = true;
            return true;
        }

        let stale_handles: Vec<String> = self
            .texture_handles
            .iter()
            .filter(|(_, entry)| {
                pass.is_entry_stale(
                    &entry.stamps,
                    &entry.settings_stamp,
                    entry.catalog_stamp,
                    project,
                )
            })
            .map(|(k, _)| k.clone())
            .collect();
        let stale_sizes: Vec<String> = self
            .preview_image_sizes
            .iter()
            .filter(|(_, entry)| {
                pass.is_entry_stale(
                    &entry.stamps,
                    &entry.settings_stamp,
                    entry.catalog_stamp,
                    project,
                )
            })
            .map(|(k, _)| k.clone())
            .collect();
        if !stale_handles.is_empty() || !stale_sizes.is_empty() {
            let mut need_catalog_reload = false;
            for k in &stale_handles {
                if let Some(removed) = self.texture_handles.remove(k)
                    && (removed.settings_stamp != settings_stamp
                        || removed.catalog_stamp.is_some()
                        || removed
                            .stamps
                            .iter()
                            .any(|(p, _)| p.ends_with(".texture.hson")))
                {
                    need_catalog_reload = true;
                }
                self.texture_cache_order.retain(|item| item != k);
            }
            for k in &stale_sizes {
                if let Some(removed) = self.preview_image_sizes.remove(k)
                    && (removed.settings_stamp != settings_stamp
                        || removed.catalog_stamp.is_some()
                        || removed
                            .stamps
                            .iter()
                            .any(|(p, _)| p.ends_with(".texture.hson")))
                {
                    need_catalog_reload = true;
                }
            }
            if need_catalog_reload {
                self.catalog = None;
                self.catalog_root = None;
                self.catalog_settings_stamp = None;
            }
            pass.cache_verified = true;
            return true;
        }
        pass.cache_verified = true;
        false
    }

    /// Builds the authoritative [`UiPreviewEnvironment`] from the live project design canvas,
    /// preview viewport/safe-area configuration, and resolved intrinsic image dimensions (R2-P2-7).
    pub fn build_preview_environment(
        &mut self,
        project: &EditorProject,
        source: &str,
    ) -> UiPreviewEnvironment {
        let mut pass = self.begin_texture_pass(project);
        let viewport_size = self.preview_viewport_size.unwrap_or(project.canvas_size);
        let mut env = UiPreviewEnvironment::from_canvas(viewport_size)
            .with_design_size(project.canvas_size)
            .with_safe_area_insets(self.preview_safe_area_insets);

        let image_ids = collect_ui_image_texture_ids(source);
        if !image_ids.is_empty() {
            let settings_stamp = pass.settings_stamp(project).clone();
            if self.catalog.is_none()
                || self.catalog_root.as_deref() != Some(project.root.as_path())
                || self.catalog_settings_stamp.as_ref() != Some(&settings_stamp)
            {
                self.catalog = AuthoringPreviewCatalog::load_with_overlay(
                    &project.root,
                    &project.psd_overlay,
                )
                .ok();
                self.catalog_root = Some(project.root.clone());
                self.catalog_settings_stamp = Some(settings_stamp.clone());
                self.preview_image_sizes.clear();
            }
            let mut resolved = HashMap::new();
            for tex_id in image_ids {
                let cached = if let Some(entry) = self.preview_image_sizes.get(&tex_id)
                    && (pass.cache_verified
                        || !pass.is_entry_stale(
                            &entry.stamps,
                            &entry.settings_stamp,
                            entry.catalog_stamp,
                            project,
                        ))
                {
                    entry.size
                } else {
                    let spec_opt = self
                        .catalog
                        .as_ref()
                        .and_then(|cat| cat.resolve_texture(&tex_id).ok());
                    let (measured, stamps, catalog_stamp) = if let Some(spec) = spec_opt {
                        let st = collect_texture_preview_dependency_stamps(
                            &spec,
                            &project.root,
                            Some(&project.psd_overlay),
                        );
                        let m = measure_texture_preview_dimensions(
                            &spec,
                            Some(&project.root),
                            Some(&project.psd_overlay),
                        );
                        let cat_st = if m.is_none() {
                            Some(pass.catalog_stamp(project))
                        } else {
                            None
                        };
                        (m, st, cat_st)
                    } else {
                        (None, Vec::new(), Some(pass.catalog_stamp(project)))
                    };
                    self.preview_image_sizes.insert(
                        tex_id.clone(),
                        CachedUiSizeEntry {
                            size: measured,
                            stamps,
                            settings_stamp: settings_stamp.clone(),
                            catalog_stamp,
                        },
                    );
                    measured
                };
                if let Some(dim) = cached {
                    resolved.insert(tex_id, dim);
                }
            }
            env = env.with_image_sizes(resolved);
        }
        env
    }

    fn resolve_texture_entry(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
    ) -> (Option<Handle<BevyImage>>, Option<Arc<DecodedRgbaImage>>) {
        let mut pass = self.begin_texture_pass(project);
        self.resolve_texture_entry_with(texture_id, project, images, &mut pass)
    }

    /// Resolves one widget texture reusing a shared [`FreshnessPass`] from
    /// [`Self::begin_texture_pass`] (one cache sync + one `settings.hson` probe per canvas
    /// rebuild rather than per resolved texture).
    fn resolve_texture_entry_with(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
        pass: &mut FreshnessPass,
    ) -> (Option<Handle<BevyImage>>, Option<Arc<DecodedRgbaImage>>) {
        if let Some(entry) = self.texture_handles.get(texture_id)
            && (pass.cache_verified
                || !pass.is_entry_stale(
                    &entry.stamps,
                    &entry.settings_stamp,
                    entry.catalog_stamp,
                    project,
                ))
        {
            let cached = (entry.handle.clone(), entry.decoded.clone());
            if let Some(pos) = self
                .texture_cache_order
                .iter()
                .position(|k| k.as_str() == texture_id)
            {
                self.texture_cache_order.remove(pos);
            }
            self.texture_cache_order.push_back(texture_id.to_string());
            return cached;
        }
        let settings_stamp = pass.settings_stamp(project).clone();
        if self.catalog.is_none()
            || self.catalog_root.as_deref() != Some(project.root.as_path())
            || self.catalog_settings_stamp.as_ref() != Some(&settings_stamp)
        {
            self.catalog =
                AuthoringPreviewCatalog::load_with_overlay(&project.root, &project.psd_overlay)
                    .ok();
            self.catalog_root = Some(project.root.clone());
            self.catalog_settings_stamp = Some(settings_stamp.clone());
        }
        let spec_opt = self
            .catalog
            .as_ref()
            .and_then(|cat| cat.resolve_texture(texture_id).ok());
        let (loaded_handle, loaded_decoded, stamps, catalog_stamp) = if let Some(spec) = spec_opt {
            let stamps = collect_texture_preview_dependency_stamps(
                &spec,
                &project.root,
                Some(&project.psd_overlay),
            );
            let decoded_opt: Option<Arc<DecodedRgbaImage>> = (|| {
                let mut decoded = decode_virtual_texture_rgba(
                    &spec.virtual_path,
                    &project.root,
                    Some(&project.psd_overlay),
                )
                .ok()?
                .with_color_metadata(spec.texture_type, spec.color_space);
                if let Some(rect) = spec.rect {
                    decoded = crop_decoded_rgba(&decoded, rect, texture_id).ok()?;
                }
                let (w, h) = (decoded.width, decoded.height);
                if w == 0 || h == 0 {
                    return None;
                }
                if w > MAX_UI_PREVIEW_TEXTURE_DIM || h > MAX_UI_PREVIEW_TEXTURE_DIM {
                    let scale =
                        (f64::from(MAX_UI_PREVIEW_TEXTURE_DIM) / f64::from(w.max(h))).min(1.0);
                    let nw = ((f64::from(w) * scale).round() as u32)
                        .clamp(1, MAX_UI_PREVIEW_TEXTURE_DIM);
                    let nh = ((f64::from(h) * scale).round() as u32)
                        .clamp(1, MAX_UI_PREVIEW_TEXTURE_DIM);
                    decoded = resize_rgba_premultiplied_linear(&decoded, nw, nh).ok()?;
                }
                Some(Arc::new(decoded))
            })();
            let handle_opt = decoded_opt.as_ref().map(|decoded| {
                let bevy_img = BevyImage::new(
                    Extent3d {
                        width: decoded.width,
                        height: decoded.height,
                        depth_or_array_layers: 1,
                    },
                    TextureDimension::D2,
                    decoded.rgba.clone(),
                    decoded.bevy_texture_format(),
                    RenderAssetUsages::RENDER_WORLD,
                );
                images.add(bevy_img)
            });
            let cat_stamp = if decoded_opt.is_none() {
                Some(pass.catalog_stamp(project))
            } else {
                None
            };
            (handle_opt, decoded_opt, stamps, cat_stamp)
        } else {
            (None, None, Vec::new(), Some(pass.catalog_stamp(project)))
        };

        self.texture_handles.insert(
            texture_id.to_string(),
            CachedUiTextureEntry {
                handle: loaded_handle.clone(),
                decoded: loaded_decoded.clone(),
                stamps,
                settings_stamp,
                catalog_stamp,
            },
        );
        self.texture_cache_order.retain(|k| k != texture_id);
        self.texture_cache_order.push_back(texture_id.to_string());
        while self.texture_handles.len() > MAX_UI_TEXTURE_CACHE {
            if let Some(oldest) = self.texture_cache_order.pop_front() {
                self.texture_handles.remove(&oldest);
            } else {
                break;
            }
        }
        (loaded_handle, loaded_decoded)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn resolve_decoded_texture(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
    ) -> Option<Arc<DecodedRgbaImage>> {
        self.resolve_texture_entry(texture_id, project, images).1
    }

    /// [`Self::resolve_decoded_texture`] sharing one per-rebuild [`FreshnessPass`].
    pub(super) fn resolve_decoded_texture_with(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
        pass: &mut FreshnessPass,
    ) -> Option<Arc<DecodedRgbaImage>> {
        self.resolve_texture_entry_with(texture_id, project, images, pass)
            .1
    }

    #[cfg(test)]
    pub(super) fn resolve_texture_handle_with(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
        pass: &mut FreshnessPass,
    ) -> Option<Handle<BevyImage>> {
        self.resolve_texture_entry_with(texture_id, project, images, pass)
            .0
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn resolve_texture_handle(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
    ) -> Option<Handle<BevyImage>> {
        self.resolve_texture_entry(texture_id, project, images).0
    }
}

/// One shared freshness context for a cache sync + every texture/size resolution of one canvas
/// rebuild: `settings.hson` and the texture catalog directory are each probed lazily at most once.
#[derive(Default)]
pub(super) struct FreshnessPass {
    settings_stamp: Option<FileStamp>,
    catalog_stamp: Option<u64>,
    /// True once [`UiEditorState::sync_asset_caches_with`] verified every cached entry fresh
    /// against this pass, so subsequent lookups skip per-entry dependency re-checks.
    pub(super) cache_verified: bool,
    #[cfg(test)]
    pub(super) settings_probes: u32,
}

impl FreshnessPass {
    pub(super) fn settings_stamp(&mut self, project: &EditorProject) -> &FileStamp {
        #[cfg(test)]
        if self.settings_stamp.is_none() {
            self.settings_probes += 1;
        }
        self.settings_stamp.get_or_insert_with(|| {
            probe_virtual_file_stamp("settings.hson", &project.root, Some(&project.psd_overlay))
        })
    }

    pub(super) fn catalog_stamp(&mut self, project: &EditorProject) -> u64 {
        *self.catalog_stamp.get_or_insert_with(|| {
            probe_texture_catalog_stamp(&project.root, Some(&project.psd_overlay))
        })
    }

    pub(super) fn is_entry_stale(
        &mut self,
        stamps: &[(String, FileStamp)],
        entry_settings_stamp: &FileStamp,
        entry_catalog_stamp: Option<u64>,
        project: &EditorProject,
    ) -> bool {
        if entry_settings_stamp != self.settings_stamp(project) {
            return true;
        }
        if let Some(prev_cat) = entry_catalog_stamp
            && self.catalog_stamp(project) != prev_cat
        {
            return true;
        }
        !stamps.is_empty()
            && dependency_stamps_changed(stamps, &project.root, Some(&project.psd_overlay))
    }
}

pub(super) fn quick_hash(s: &str) -> u64 {
    use std::hash::BuildHasher;
    foldhash::fast::FixedState::with_seed(0).hash_one(s)
}

pub(super) fn collect_ui_doc_paths(project: &EditorProject) -> Vec<String> {
    let mut paths: Vec<String> = project
        .documents
        .iter()
        .filter(|(p, d)| p.ends_with(".hks") && d.is_ui_script)
        .map(|(p, _)| p.clone())
        .collect();
    paths.sort();
    paths
}

pub(super) fn normalize_custom_ui_path(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    let base = if cleaned.is_empty() {
        "ui/custom_screen.hks".to_string()
    } else if cleaned.starts_with("ui/") {
        cleaned
    } else {
        format!("ui/{cleaned}")
    };
    if base.ends_with(".hks") {
        base
    } else {
        format!("{base}.hks")
    }
}

pub(super) fn title_from_ui_path(path: &str) -> String {
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .strip_suffix(".hks")
        .unwrap_or(path);
    stem.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn sync_ui_editor_model(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        return;
    }

    let doc_missing = state
        .active_doc
        .as_deref()
        .is_none_or(|p| !project.documents.contains_key(p));
    if doc_missing {
        let ui_paths = collect_ui_doc_paths(&project);
        state.active_doc = ui_paths
            .iter()
            .find(|p| p.ends_with("dialogue.hks"))
            .or_else(|| ui_paths.first())
            .cloned();
        state.active_entry = None;
        state.selected_widget = None;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
    }

    let source_hash = state
        .active_doc
        .as_deref()
        .and_then(|p| project.documents.get(p))
        .map(|d| quick_hash(&d.source))
        .unwrap_or(0);

    // Cancel any in-flight canvas drag immediately if the active document, source generation,
    // source content, or active entry changed underneath it (e.g. Cmd+Z undo during drag: R2-P0-1).
    if let Some(drag) = state.drag.as_ref() {
        let stale = state.active_doc.as_deref() != Some(drag.doc_path.as_str())
            || project.documents.get(&drag.doc_path).is_none_or(|d| {
                d.source_generation != drag.source_generation
                    || quick_hash(&d.source) != drag.source_hash
            })
            || (state.active_entry.is_some()
                && drag.entry_name.is_some()
                && state.active_entry != drag.entry_name);
        if stale {
            state.drag = None;
            state.canvas_dirty = true;
        }
    }

    let assets_changed = state.sync_asset_caches(&project);
    if assets_changed {
        state.canvas_dirty = true;
    }

    let project_changed = state.last_project_revision != project.revision;
    let doc_changed = state.last_active_doc != state.active_doc
        || state.last_active_entry != state.active_entry
        || state.last_doc_source_hash != source_hash;
    let tab_changed = workspace_tab.is_changed();

    if project_changed || doc_changed || tab_changed || assets_changed {
        state.last_project_revision = project.revision;
        state.authoring_index.sync_project(&project);
        if project_changed {
            state.left_dirty = true;
        }
        if doc_changed || tab_changed || assets_changed {
            state.last_active_doc = state.active_doc.clone();
            state.last_active_entry = state.active_entry.clone();
            state.last_doc_source_hash = source_hash;

            if let Some(path) = state.active_doc.clone()
                && let Some(doc) = project.documents.get(&path)
            {
                let env = state.build_preview_environment(&project, &doc.source);
                state.model = parse_ui_document_entry_with_env(
                    &doc.source,
                    &env,
                    state.active_entry.as_deref(),
                );
                state.active_entry = state.model.outline.active_entry_name.clone();
                state.last_active_entry = state.active_entry.clone();
                if state
                    .selected_widget
                    .is_some_and(|id| id >= state.model.nodes.len())
                {
                    state.selected_widget = state.model.nodes.first().map(|n| n.id);
                }
                if state.selected_widget.is_none() {
                    state.selected_widget = state
                        .model
                        .nodes
                        .iter()
                        .find(|n| !n.is_root_widget())
                        .or_else(|| state.model.nodes.first())
                        .map(|n| n.id);
                }
                state.diag_dirty = true;
            } else {
                state.model = UiDocumentModel::default();
                state.diagnostics.clear();
                state.selected_widget = None;
                state.diag_dirty = false;
            }
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_field_seed = true;
            if !state.code_mode {
                state.pending_code_seed = true;
            }
        }
    }

    // Validate only the active UI `.hks` entry (plus its transitive UI/declaration `@` closure)
    // once editing/dragging settles, avoiding full-project Story+UI compilation stalls.
    if state.diag_dirty && state.drag.is_none() {
        state.diag_dirty = false;
        if let Some(path) = state.active_doc.clone()
            && project.documents.contains_key(&path)
        {
            let relevant_sources: Vec<ScriptSource> = project
                .documents
                .values()
                .map(|d| ScriptSource {
                    path: d.path.clone(),
                    namespace: None,
                    source: d.source.clone(),
                })
                .collect();
            let diags = hiraku_engine::authoring::check_ui_entry_source(&path, &relevant_sources);
            let next_diags: Vec<String> = diags
                .into_iter()
                .filter(|d| {
                    d.labels
                        .first()
                        .is_none_or(|l| l.source.as_str() == path.as_str())
                })
                .map(|d| d.message)
                .collect();
            if state.diagnostics != next_diags {
                state.diagnostics = next_diags;
                state.inspector_dirty = true;
            }
        }
    }
}

pub(super) fn apply_ui_source_edit(project: &mut EditorProject, state: &mut UiEditorState, new_source: String) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let env = state.build_preview_environment(project, &new_source);
    state.model = parse_ui_document_entry_with_env(
        &new_source,
        &env,
        state.active_entry.as_deref(),
    );
    state.last_doc_source_hash = quick_hash(&new_source);
    project.update_raw_source(&path, new_source);
    project.sync_authoring_index();
    state.authoring_index.sync_project(project);
    state.left_dirty = true;
    state.canvas_dirty = true;
    state.inspector_dirty = true;
    state.diag_dirty = true;
    state.pending_field_seed = true;
}
