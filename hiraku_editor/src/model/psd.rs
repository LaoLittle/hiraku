//! Adobe Photoshop PSD (version 1) reader and `temp/psd_cache/` asset generator.
//!
//! Parses 8-bit RGB/RGBA/Grayscale PSD files (Raw & PackBits RLE compression, Unicode `luni`
//! layer names, `lsct`/`lsdk` layer groups, blend modes, opacity, and visibility flags) and
//! exports standard PNG images plus `.texture.hson` / `.char.hson` descriptors into the
//! workspace's `temp/psd_cache/` directory. Those generated files are mounted via `VfsOverlay`
//! for live editing/preview and included during HDP packaging while raw `.psd` files are excluded.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use hiraku_engine::VfsOverlay;
use image::{ImageBuffer, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::model::asset_import::normalize_asset_slug;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsdBlendMode {
    Normal,
    Multiply,
    Other,
}

#[derive(Clone, Debug)]
pub struct PsdLayer {
    pub name: String,
    pub group_path: Vec<String>,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub opacity: u8,
    pub visible: bool,
    pub blend: PsdBlendMode,
    pub width: u32,
    pub height: u32,
    /// Tight RGBA8 pixel buffer (`width * height * 4`), empty for group dividers or 0-sized layers.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct PsdDocument {
    pub width: u32,
    pub height: u32,
    pub channels: u16,
    pub depth: u16,
    pub color_mode: u16,
    /// Layers ordered back-to-front (bottom layer first, matching Photoshop & Hiraku z-order).
    pub layers: Vec<PsdLayer>,
    /// Optional flattened full-canvas RGBA8 composite (`width * height * 4`).
    pub composite_rgba: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct PsdCacheSyncResult {
    /// Virtual path (e.g. `textures/frame.png`, `characters/hero.char.hson`) -> disk path inside `temp/psd_cache/`.
    pub virtual_files: BTreeMap<String, PathBuf>,
    /// Source `.psd` files discovered under `project/` (relative virtual paths).
    pub source_psds: Vec<String>,
    /// Non-fatal warnings encountered while parsing PSDs.
    pub warnings: Vec<String>,
}

impl PsdCacheSyncResult {
    pub fn to_vfs_overlay(&self) -> VfsOverlay {
        let mut overlay = VfsOverlay::default();
        for (virt, disk) in &self.virtual_files {
            overlay.redirect_file(virt, disk.clone());
        }
        overlay
    }
}

#[derive(Serialize, Deserialize)]
struct PsdCacheManifest {
    source_rel: String,
    source_len: u64,
    source_mtime_secs: u64,
    source_mtime_nanos: u32,
    outputs: Vec<String>,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| "PSD offset overflow".to_string())?;
        if end > self.data.len() {
            return Err(format!(
                "unexpected EOF in PSD at byte {} (needed {} bytes, remaining {})",
                self.pos,
                n,
                self.remaining()
            ));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, n: usize) -> Result<(), String> {
        let _ = self.read_bytes(n)?;
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_i16(&mut self) -> Result<i16, String> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, String> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// Parse an Adobe Photoshop `.psd` (version 1, 8-bit RGB/Grayscale) byte buffer.
pub fn parse_psd(bytes: &[u8]) -> Result<PsdDocument, String> {
    let mut cur = Cursor::new(bytes);

    // 1. File Header Section (26 bytes)
    let sig = cur.read_bytes(4)?;
    if sig != b"8BPS" {
        return Err("invalid PSD signature (expected 8BPS)".to_string());
    }
    let version = cur.read_u16()?;
    if version != 1 {
        return Err(format!(
            "unsupported Photoshop version {version} (only standard PSD v1 is supported)"
        ));
    }
    cur.skip(6)?; // reserved
    let channels = cur.read_u16()?;
    let height = cur.read_u32()?;
    let width = cur.read_u32()?;
    let depth = cur.read_u16()?;
    let color_mode = cur.read_u16()?;

    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return Err(format!("invalid PSD dimensions {width}x{height}"));
    }
    if depth != 8 {
        return Err(format!(
            "unsupported PSD bit depth {depth} (only 8-bit per channel is supported)"
        ));
    }
    if color_mode != 3 && color_mode != 1 {
        return Err(format!(
            "unsupported PSD color mode {color_mode} (only RGB=3 and Grayscale=1 are supported)"
        ));
    }

    // 2. Color Mode Data Section
    let color_mode_len = cur.read_u32()? as usize;
    cur.skip(color_mode_len)?;

    // 3. Image Resources Section
    let resources_len = cur.read_u32()? as usize;
    cur.skip(resources_len)?;

    // 4. Layer and Mask Information Section
    let layer_mask_len = cur.read_u32()? as usize;
    let layer_mask_start = cur.pos;
    let layer_mask_end = layer_mask_start
        .checked_add(layer_mask_len)
        .ok_or_else(|| "PSD layer/mask section overflow".to_string())?;
    if layer_mask_end > bytes.len() {
        return Err("PSD layer/mask section exceeds file size".to_string());
    }

    let mut raw_layers: Vec<RawLayerMeta> = Vec::new();
    let mut layers: Vec<PsdLayer> = Vec::new();

    if layer_mask_len >= 4 {
        let layer_info_len = cur.read_u32()? as usize;
        if layer_info_len > 0 {
            let layer_info_end = (cur.pos + layer_info_len).min(layer_mask_end);
            let raw_count = cur.read_i16()?;
            let layer_count = raw_count.unsigned_abs() as usize;

            for _ in 0..layer_count {
                if cur.pos >= layer_info_end {
                    break;
                }
                let top = cur.read_i32()?;
                let left = cur.read_i32()?;
                let bottom = cur.read_i32()?;
                let right = cur.read_i32()?;
                let ch_count = cur.read_u16()? as usize;
                let mut channel_infos = Vec::with_capacity(ch_count);
                for _ in 0..ch_count {
                    let ch_id = cur.read_i16()?;
                    let ch_len = cur.read_u32()? as usize;
                    channel_infos.push((ch_id, ch_len));
                }
                let blend_sig = cur.read_bytes(4)?;
                if blend_sig != b"8BIM" {
                    return Err("invalid PSD layer blend signature".to_string());
                }
                let blend_key = cur.read_bytes(4)?;
                let blend = match blend_key {
                    b"norm" => PsdBlendMode::Normal,
                    b"mul " => PsdBlendMode::Multiply,
                    _ => PsdBlendMode::Other,
                };
                let opacity = cur.read_u8()?;
                let _clipping = cur.read_u8()?;
                let flags = cur.read_u8()?;
                let visible = (flags & 0x02) == 0;
                let _filler = cur.read_u8()?;

                let extra_len = cur.read_u32()? as usize;
                let extra_end = (cur.pos + extra_len).min(layer_info_end);

                // Layer mask data
                let mask_len = cur.read_u32()? as usize;
                cur.skip(mask_len)?;

                // Layer blending ranges
                let ranges_len = cur.read_u32()? as usize;
                cur.skip(ranges_len)?;

                // Pascal layer name padded to multiple of 4 bytes
                let name_len = cur.read_u8()? as usize;
                let name_bytes = cur.read_bytes(name_len)?;
                let mut name = String::from_utf8_lossy(name_bytes).into_owned();
                let padded_total = ((name_len + 1) + 3) & !3;
                let pad_skip = padded_total.saturating_sub(name_len + 1);
                cur.skip(pad_skip)?;

                // Additional Layer Information tagged blocks (`luni`, `lsct`, `lsdk`)
                let mut divider_type: Option<u32> = None;
                while cur.pos + 12 <= extra_end {
                    let tag_sig = cur.read_bytes(4)?;
                    if tag_sig != b"8BIM" && tag_sig != b"8B64" {
                        break;
                    }
                    let tag_key = cur.read_bytes(4)?;
                    let tag_len = cur.read_u32()? as usize;
                    let padded_tag_len = (tag_len + 1) & !1;
                    if cur.pos + tag_len > extra_end {
                        break;
                    }
                    let payload = cur.read_bytes(tag_len)?;
                    if padded_tag_len > tag_len && cur.pos < extra_end {
                        cur.skip(padded_tag_len - tag_len)?;
                    }
                    if tag_key == b"luni" && payload.len() >= 4 {
                        let utf16_len = u32::from_be_bytes([
                            payload[0], payload[1], payload[2], payload[3],
                        ]) as usize;
                        let mut code_units = Vec::with_capacity(utf16_len);
                        for i in 0..utf16_len {
                            let off = 4 + i * 2;
                            if off + 1 >= payload.len() {
                                break;
                            }
                            let cu = u16::from_be_bytes([payload[off], payload[off + 1]]);
                            if cu != 0 {
                                code_units.push(cu);
                            }
                        }
                        if !code_units.is_empty() {
                            name = String::from_utf16_lossy(&code_units);
                        }
                    } else if (tag_key == b"lsct" || tag_key == b"lsdk") && payload.len() >= 4 {
                        divider_type = Some(u32::from_be_bytes([
                            payload[0], payload[1], payload[2], payload[3],
                        ]));
                    }
                }
                cur.pos = extra_end;

                raw_layers.push(RawLayerMeta {
                    name,
                    top,
                    left,
                    bottom,
                    right,
                    opacity,
                    visible,
                    blend,
                    divider_type,
                    channel_infos,
                });
            }

            // Decode per-layer channel image data (stored in the exact same layer order).
            let mut decoded_layers: Vec<(RawLayerMeta, Vec<u8>)> =
                Vec::with_capacity(raw_layers.len());
            for meta in raw_layers {
                let lw = (meta.right - meta.left).max(0) as u32;
                let lh = (meta.bottom - meta.top).max(0) as u32;
                let pixel_count = (lw as usize).saturating_mul(lh as usize);

                let mut ch_r: Option<Vec<u8>> = None;
                let mut ch_g: Option<Vec<u8>> = None;
                let mut ch_b: Option<Vec<u8>> = None;
                let mut ch_a: Option<Vec<u8>> = None;

                for &(ch_id, ch_len) in &meta.channel_infos {
                    if cur.pos + ch_len > layer_info_end {
                        cur.pos = layer_info_end;
                        break;
                    }
                    let ch_data = cur.read_bytes(ch_len)?;
                    if pixel_count == 0 || ch_len < 2 {
                        continue;
                    }
                    // Skip layer mask channels (-2, -3)
                    if ch_id < -1 || ch_id > 2 {
                        continue;
                    }
                    if let Ok(plane) = decode_channel_plane(ch_data, lw as usize, lh as usize) {
                        match ch_id {
                            -1 => ch_a = Some(plane),
                            0 => ch_r = Some(plane),
                            1 => ch_g = Some(plane),
                            2 => ch_b = Some(plane),
                            _ => {}
                        }
                    }
                }

                let mut rgba = Vec::new();
                if pixel_count > 0 && meta.divider_type.is_none() {
                    rgba.resize(pixel_count * 4, 255);
                    for i in 0..pixel_count {
                        let r = ch_r.as_ref().and_then(|v| v.get(i).copied()).unwrap_or(0);
                        let g = if color_mode == 1 {
                            r
                        } else {
                            ch_g.as_ref().and_then(|v| v.get(i).copied()).unwrap_or(r)
                        };
                        let b = if color_mode == 1 {
                            r
                        } else {
                            ch_b.as_ref().and_then(|v| v.get(i).copied()).unwrap_or(r)
                        };
                        let a = ch_a.as_ref().and_then(|v| v.get(i).copied()).unwrap_or(255);
                        let o = i * 4;
                        rgba[o] = r;
                        rgba[o + 1] = g;
                        rgba[o + 2] = b;
                        rgba[o + 3] = a;
                    }
                }
                decoded_layers.push((meta, rgba));
            }

            // Photoshop stores layers bottom-to-top, so group dividers appear in reverse order:
            // divider_type == 3 ("bounding section divider" / `</Layer group>`) is at the bottom,
            // divider_type == 1 | 2 (open/closed folder with group name) is at the top.
            // Walk top-to-bottom to assign clean nested group paths and folder visibility!
            let mut group_stack: Vec<(String, bool)> = Vec::new();
            let mut assigned: Vec<Option<(Vec<String>, bool)>> = vec![None; decoded_layers.len()];
            for idx in (0..decoded_layers.len()).rev() {
                let (meta, _) = &decoded_layers[idx];
                match meta.divider_type {
                    Some(1) | Some(2) => {
                        let parent_vis = group_stack.last().map_or(true, |(_, v)| *v);
                        group_stack.push((meta.name.clone(), parent_vis && meta.visible));
                    }
                    Some(3) => {
                        group_stack.pop();
                    }
                    _ => {
                        let group_path = group_stack.iter().map(|(n, _)| n.clone()).collect();
                        let parent_vis = group_stack.last().map_or(true, |(_, v)| *v);
                        assigned[idx] = Some((group_path, parent_vis && meta.visible));
                    }
                }
            }

            for (idx, (meta, rgba)) in decoded_layers.into_iter().enumerate() {
                if let Some((group_path, effective_visible)) = assigned[idx].take() {
                    let lw = (meta.right - meta.left).max(0) as u32;
                    let lh = (meta.bottom - meta.top).max(0) as u32;
                    layers.push(PsdLayer {
                        name: meta.name,
                        group_path,
                        left: meta.left,
                        top: meta.top,
                        right: meta.right,
                        bottom: meta.bottom,
                        opacity: meta.opacity,
                        visible: effective_visible,
                        blend: meta.blend,
                        width: lw,
                        height: lh,
                        rgba,
                    });
                }
            }
        }
    }
    cur.pos = layer_mask_end;

    // 5. Image Data Section (merged composite image, optional fallback)
    let composite_rgba = if cur.remaining() >= 2 {
        decode_merged_image_data(&bytes[cur.pos..], width as usize, height as usize, channels as usize, color_mode)
            .ok()
    } else {
        None
    };

    Ok(PsdDocument {
        width,
        height,
        channels,
        depth,
        color_mode,
        layers,
        composite_rgba,
    })
}

struct RawLayerMeta {
    name: String,
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
    opacity: u8,
    visible: bool,
    blend: PsdBlendMode,
    divider_type: Option<u32>,
    channel_infos: Vec<(i16, usize)>,
}

fn decode_channel_plane(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>, String> {
    if data.len() < 2 {
        return Err("truncated PSD channel header".to_string());
    }
    let compression = u16::from_be_bytes([data[0], data[1]]);
    let payload = &data[2..];
    let expected = width.saturating_mul(height);
    match compression {
        0 => {
            if payload.len() < expected {
                let mut out = vec![0u8; expected];
                let copy = payload.len().min(expected);
                out[..copy].copy_from_slice(&payload[..copy]);
                Ok(out)
            } else {
                Ok(payload[..expected].to_vec())
            }
        }
        1 => {
            // PackBits RLE: `height` 16-bit row byte counts followed by compressed scanlines
            let table_bytes = height * 2;
            if payload.len() < table_bytes {
                return Err("truncated PSD RLE scanline table".to_string());
            }
            let mut row_lens = Vec::with_capacity(height);
            for y in 0..height {
                let off = y * 2;
                row_lens.push(u16::from_be_bytes([payload[off], payload[off + 1]]) as usize);
            }
            let mut out = Vec::with_capacity(expected);
            let mut src_off = table_bytes;
            for rlen in row_lens {
                let end = (src_off + rlen).min(payload.len());
                decode_packbits_row(&payload[src_off..end], width, &mut out);
                src_off = end;
            }
            out.resize(expected, 0);
            Ok(out)
        }
        other => Err(format!("unsupported PSD channel compression {other}")),
    }
}

fn decode_merged_image_data(
    data: &[u8],
    width: usize,
    height: usize,
    channels: usize,
    color_mode: u16,
) -> Result<Vec<u8>, String> {
    if data.len() < 2 || channels == 0 {
        return Err("empty merged PSD image data".to_string());
    }
    let compression = u16::from_be_bytes([data[0], data[1]]);
    let payload = &data[2..];
    let plane_pixels = width.saturating_mul(height);
    let mut planes: Vec<Vec<u8>> = Vec::with_capacity(channels.min(4));

    match compression {
        0 => {
            for ch in 0..channels.min(4) {
                let start = ch * plane_pixels;
                let end = (start + plane_pixels).min(payload.len());
                let mut plane = vec![0u8; plane_pixels];
                if start < payload.len() {
                    plane[..(end - start)].copy_from_slice(&payload[start..end]);
                }
                planes.push(plane);
            }
        }
        1 => {
            let total_rows = height * channels;
            let table_bytes = total_rows * 2;
            if payload.len() < table_bytes {
                return Err("truncated merged RLE table".to_string());
            }
            let mut src_off = table_bytes;
            for ch in 0..channels {
                let mut plane = if ch < 4 {
                    Vec::with_capacity(plane_pixels)
                } else {
                    Vec::new()
                };
                for y in 0..height {
                    let row_idx = ch * height + y;
                    let rlen = u16::from_be_bytes([
                        payload[row_idx * 2],
                        payload[row_idx * 2 + 1],
                    ]) as usize;
                    let end = (src_off + rlen).min(payload.len());
                    if ch < 4 {
                        decode_packbits_row(&payload[src_off..end], width, &mut plane);
                    }
                    src_off = end;
                }
                if ch < 4 {
                    plane.resize(plane_pixels, 0);
                    planes.push(plane);
                }
            }
        }
        other => return Err(format!("unsupported merged PSD compression {other}")),
    }

    let mut rgba = vec![255u8; plane_pixels * 4];
    for i in 0..plane_pixels {
        let r = planes.first().map_or(0, |p| p[i]);
        let g = if color_mode == 1 {
            r
        } else {
            planes.get(1).map_or(r, |p| p[i])
        };
        let b = if color_mode == 1 {
            r
        } else {
            planes.get(2).map_or(r, |p| p[i])
        };
        let a = if color_mode == 1 {
            planes.get(1).map_or(255, |p| p[i])
        } else {
            planes.get(3).map_or(255, |p| p[i])
        };
        let o = i * 4;
        rgba[o] = r;
        rgba[o + 1] = g;
        rgba[o + 2] = b;
        rgba[o + 3] = a;
    }
    Ok(rgba)
}

fn decode_packbits_row(src: &[u8], expected_width: usize, out: &mut Vec<u8>) {
    let start_len = out.len();
    let mut i = 0usize;
    while i < src.len() && out.len() - start_len < expected_width {
        let n = src[i] as i8;
        i += 1;
        if n >= 0 {
            let count = (n as usize) + 1;
            let avail = (src.len() - i).min(count);
            let take = avail.min(expected_width - (out.len() - start_len));
            out.extend_from_slice(&src[i..i + take]);
            i += avail;
        } else if n != -128 {
            let count = ((-n) as usize) + 1;
            if i >= src.len() {
                break;
            }
            let val = src[i];
            i += 1;
            let take = count.min(expected_width - (out.len() - start_len));
            out.resize(out.len() + take, val);
        }
    }
    let written = out.len() - start_len;
    if written < expected_width {
        out.resize(start_len + expected_width, 0);
    }
}

/// Composite all visible pixel layers of a PSD into a full-canvas RGBA8 image.
pub fn composite_visible_layers(doc: &PsdDocument) -> RgbaImage {
    let mut canvas: RgbaImage = ImageBuffer::from_pixel(doc.width, doc.height, Rgba([0, 0, 0, 0]));
    let any_pixel_layers = doc.layers.iter().any(|l| l.visible && !l.rgba.is_empty());
    if !any_pixel_layers {
        if let Some(comp) = &doc.composite_rgba
            && let Some(img) = ImageBuffer::from_raw(doc.width, doc.height, comp.clone())
        {
            return img;
        }
        return canvas;
    }

    for layer in &doc.layers {
        if !layer.visible || layer.rgba.is_empty() || layer.opacity == 0 {
            continue;
        }
        let op = layer.opacity as f32 / 255.0;
        for ly in 0..layer.height {
            let cy = layer.top + ly as i32;
            if cy < 0 || cy >= doc.height as i32 {
                continue;
            }
            for lx in 0..layer.width {
                let cx = layer.left + lx as i32;
                if cx < 0 || cx >= doc.width as i32 {
                    continue;
                }
                let idx = ((ly * layer.width + lx) * 4) as usize;
                let sr = layer.rgba[idx] as f32 / 255.0;
                let sg = layer.rgba[idx + 1] as f32 / 255.0;
                let sb = layer.rgba[idx + 2] as f32 / 255.0;
                let sa = (layer.rgba[idx + 3] as f32 / 255.0) * op;
                if sa <= 0.0001 {
                    continue;
                }
                let dst = canvas.get_pixel_mut(cx as u32, cy as u32);
                let dr = dst.0[0] as f32 / 255.0;
                let dg = dst.0[1] as f32 / 255.0;
                let db = dst.0[2] as f32 / 255.0;
                let da = dst.0[3] as f32 / 255.0;

                let (br, bg, bb) = match layer.blend {
                    PsdBlendMode::Multiply => (sr * dr, sg * dg, sb * db),
                    _ => (sr, sg, sb),
                };

                let out_a = sa + da * (1.0 - sa);
                if out_a <= 0.0001 {
                    *dst = Rgba([0, 0, 0, 0]);
                } else {
                    let out_r = (br * sa + dr * da * (1.0 - sa)) / out_a;
                    let out_g = (bg * sa + dg * da * (1.0 - sa)) / out_a;
                    let out_b = (bb * sa + db * da * (1.0 - sa)) / out_a;
                    *dst = Rgba([
                        (out_r.clamp(0.0, 1.0) * 255.0).round() as u8,
                        (out_g.clamp(0.0, 1.0) * 255.0).round() as u8,
                        (out_b.clamp(0.0, 1.0) * 255.0).round() as u8,
                        (out_a.clamp(0.0, 1.0) * 255.0).round() as u8,
                    ]);
                }
            }
        }
    }
    canvas
}

/// Scans `project_root` for any `.psd` files, exports/caches their standard PNGs and `.hson`
/// descriptors under `<temp_dir>/psd_cache/`, and returns the full virtual path -> cache disk path
/// mapping suitable for both live `VfsOverlay` mounting and HDP packaging.
pub fn sync_project_psd_caches(project_root: &Path, temp_dir: &Path) -> PsdCacheSyncResult {
    let mut result = PsdCacheSyncResult::default();
    if !project_root.is_dir() {
        return result;
    }

    let mut psd_rel_paths = Vec::new();
    collect_psd_files_recursive(project_root, project_root, &mut psd_rel_paths);
    psd_rel_paths.sort();

    if psd_rel_paths.is_empty() {
        return result;
    }

    let cache_root = temp_dir.join("psd_cache");
    let manifests_dir = cache_root.join(".manifests");
    let _ = fs::create_dir_all(&manifests_dir);

    for rel in psd_rel_paths {
        result.source_psds.push(rel.clone());
        let src_abs = project_root.join(&rel);
        let meta = match fs::metadata(&src_abs) {
            Ok(m) => m,
            Err(err) => {
                result.warnings.push(format!("PSD `{rel}`: {err}"));
                continue;
            }
        };
        let src_len = meta.len();
        let (mtime_secs, mtime_nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));

        let manifest_key = rel.replace(['/', '\\', '.'], "_");
        let manifest_path = manifests_dir.join(format!("{manifest_key}.json"));

        // Reuse cached files if source length & mtime match and every output file still exists.
        if let Ok(raw) = fs::read_to_string(&manifest_path)
            && let Ok(manifest) = serde_json::from_str::<PsdCacheManifest>(&raw)
            && manifest.source_rel == rel
            && manifest.source_len == src_len
            && manifest.source_mtime_secs == mtime_secs
            && manifest.source_mtime_nanos == mtime_nanos
            && !manifest.outputs.is_empty()
            && manifest.outputs.iter().all(|v| cache_root.join(v).is_file())
        {
            for virt in manifest.outputs {
                result.virtual_files.insert(virt.clone(), cache_root.join(&virt));
            }
            continue;
        }

        // Parse & export fresh cache artifacts into `temp/psd_cache/`.
        match export_single_psd_to_cache(&src_abs, &rel, &cache_root) {
            Ok(outputs) => {
                let manifest = PsdCacheManifest {
                    source_rel: rel.clone(),
                    source_len: src_len,
                    source_mtime_secs: mtime_secs,
                    source_mtime_nanos: mtime_nanos,
                    outputs: outputs.clone(),
                };
                if let Ok(json) = serde_json::to_string_pretty(&manifest) {
                    let _ = fs::write(&manifest_path, json);
                }
                for virt in outputs {
                    result.virtual_files.insert(virt.clone(), cache_root.join(&virt));
                }
            }
            Err(err) => {
                result.warnings.push(format!("PSD `{rel}`: {err}"));
            }
        }
    }

    result
}

fn export_single_psd_to_cache(
    src_abs: &Path,
    rel: &str,
    cache_root: &Path,
) -> Result<Vec<String>, String> {
    let bytes = fs::read(src_abs).map_err(|e| format!("failed to read PSD: {e}"))?;
    let doc = parse_psd(&bytes)?;

    let stem = Path::new(rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("psd_asset");
    let slug = normalize_asset_slug(stem);
    let is_character = rel.starts_with("characters/");

    let mut outputs = Vec::new();
    let pixel_layers: Vec<&PsdLayer> = doc
        .layers
        .iter()
        .filter(|l| !l.rgba.is_empty() && l.width > 0 && l.height > 0)
        .collect();

    if is_character && !pixel_layers.is_empty() {
        // Export every layer as PNG + `.texture.hson` and synthesize a complete `.char.hson`!
        let mut used_ids: BTreeSet<String> = BTreeSet::new();
        let mut slot_order: Vec<String> = Vec::new();
        let mut slot_members: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut parts_hson: Vec<String> = Vec::new();
        let mut basis_parts: Vec<String> = Vec::new();
        let mut expressions_hson: Vec<String> = Vec::new();

        let half_w = doc.width as f32 * 0.5;
        let half_h = doc.height as f32 * 0.5;

        for (idx, layer) in pixel_layers.iter().enumerate() {
            let group_slot = layer
                .group_path
                .last()
                .map(|g| normalize_asset_slug(g));

            let base_part_slug = normalize_asset_slug(&layer.name);
            let mut part_id = match &group_slot {
                Some(gs) => format!("{gs}_{base_part_slug}"),
                None => base_part_slug.clone(),
            };
            let mut suffix = 2usize;
            while !used_ids.insert(part_id.clone()) {
                part_id = format!("{base_part_slug}_{suffix}");
                suffix += 1;
            }
            // Grouped layers share their Photoshop folder as a mutually exclusive slot;
            // ungrouped root layers get their own slot so all visible root layers stack together.
            let slot_slug = group_slot.unwrap_or_else(|| part_id.clone());
            if !slot_order.contains(&slot_slug) {
                slot_order.push(slot_slug.clone());
            }

            let png_virt = format!("textures/{slug}/{part_id}.png");
            let tex_hson_virt = format!("textures/{slug}/{part_id}.texture.hson");
            let tex_id = format!("{slug}/{part_id}");

            let png_abs = cache_root.join(&png_virt);
            if let Some(parent) = png_abs.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
            }
            let img: RgbaImage =
                ImageBuffer::from_raw(layer.width, layer.height, layer.rgba.clone())
                    .ok_or_else(|| format!("invalid pixel buffer for layer `{}`", layer.name))?;
            img.save(&png_abs)
                .map_err(|e| format!("failed to write PNG `{png_virt}`: {e}"))?;

            let tex_hson = format!(
                ".{{ name: \"{tex_id}\", image: \"{part_id}.png\" }}\n"
            );
            fs::write(cache_root.join(&tex_hson_virt), tex_hson)
                .map_err(|e| format!("failed to write `{tex_hson_virt}`: {e}"))?;
            outputs.push(png_virt);
            outputs.push(tex_hson_virt);

            let cx = layer.left as f32 + layer.width as f32 * 0.5;
            let cy = layer.top as f32 + layer.height as f32 * 0.5;
            let ox = cx - half_w;
            let oy = half_h - cy;
            let z = (idx + 1) as f32;

            let mut extras = String::new();
            if layer.blend == PsdBlendMode::Multiply {
                extras.push_str(", blend: \"multiply\"");
            }
            if layer.opacity < 255 {
                extras.push_str(&format!(", color: [255, 255, 255, {}]", layer.opacity));
            }
            parts_hson.push(format!(
                "        \"{part_id}\": .{{ texture: \"{tex_id}\", slot: \"{slot_slug}\", offset: ({ox:.1}, {oy:.1}), layer: {z:.1}{extras} }},"
            ));
            slot_members
                .entry(slot_slug.clone())
                .or_default()
                .push(part_id.clone());

            if layer.visible {
                basis_parts.push(part_id.clone());
            }

            // Expose each layer as a toggleable pose expression (sanitized name).
            let pose_name = sanitize_pose_name(&layer.name, &part_id);
            expressions_hson.push(format!(
                "        \"{pose_name}\": .{{ parts: [\"{part_id}\"] }},"
            ));
        }

        if basis_parts.is_empty()
            && let Some(first_slot) = slot_order.first()
            && let Some(first_part) = slot_members.get(first_slot).and_then(|v| v.first())
        {
            basis_parts.push(first_part.clone());
        }

        let slots_list = slot_order
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let basis_list = basis_parts
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ");

        let char_virt = format!("characters/{slug}.char.hson");
        let char_abs = cache_root.join(&char_virt);
        if let Some(parent) = char_abs.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        let char_hson = format!(
            ".{{\n    id: \"{slug}\",\n    name: \"{stem}\",\n    slots: [{slots_list}],\n    basis: [{basis_list}],\n    parts: .{{\n{}\n    }},\n    expressions: .{{\n        \"Default\": .{{ parts: [{basis_list}] }},\n{}\n    }},\n}}\n",
            parts_hson.join("\n"),
            expressions_hson.join("\n"),
        );
        fs::write(&char_abs, char_hson)
            .map_err(|e| format!("failed to write `{char_virt}`: {e}"))?;
        outputs.push(char_virt);
    } else {
        // Texture / UI / Background PSD: export flattened composite PNG + `.texture.hson`,
        // AND individual named pixel layers under `<rel_stem>/<layer>.png` for UI/layer reuse.
        let rel_no_ext = rel.strip_suffix(".psd").or_else(|| rel.strip_suffix(".PSD")).unwrap_or(rel);
        let tex_rel_base = rel_no_ext
            .strip_prefix("textures/")
            .unwrap_or(rel_no_ext);
        let tex_id = normalize_relative_id(tex_rel_base);
        let flat_png_virt = format!("textures/{tex_id}.png");
        let flat_hson_virt = format!("textures/{tex_id}.texture.hson");
        let flat_file_name = Path::new(&flat_png_virt)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("psd.png");

        let flat_png_abs = cache_root.join(&flat_png_virt);
        if let Some(parent) = flat_png_abs.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        let composite = composite_visible_layers(&doc);
        composite
            .save(&flat_png_abs)
            .map_err(|e| format!("failed to write composite PNG `{flat_png_virt}`: {e}"))?;

        let flat_hson = format!(
            ".{{ name: \"{tex_id}\", image: \"{flat_file_name}\" }}\n"
        );
        fs::write(cache_root.join(&flat_hson_virt), flat_hson)
            .map_err(|e| format!("failed to write `{flat_hson_virt}`: {e}"))?;
        outputs.push(flat_png_virt);
        outputs.push(flat_hson_virt);

        // Export individual named pixel layers when there are multiple layers.
        if pixel_layers.len() > 1 {
            let mut used = BTreeSet::new();
            for layer in pixel_layers {
                let mut lslug = normalize_asset_slug(&layer.name);
                let mut suffix = 2usize;
                while !used.insert(lslug.clone()) {
                    lslug = format!("{}_{suffix}", normalize_asset_slug(&layer.name));
                    suffix += 1;
                }
                let layer_png_virt = format!("textures/{tex_id}/{lslug}.png");
                let layer_hson_virt = format!("textures/{tex_id}/{lslug}.texture.hson");
                let layer_png_abs = cache_root.join(&layer_png_virt);
                if let Some(parent) = layer_png_abs.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
                }
                if let Some(img) =
                    ImageBuffer::<Rgba<u8>, _>::from_raw(layer.width, layer.height, layer.rgba.clone())
                {
                    img.save(&layer_png_abs)
                        .map_err(|e| format!("failed to write layer PNG `{layer_png_virt}`: {e}"))?;
                    let lhson = format!(
                        ".{{ name: \"{tex_id}/{lslug}\", image: \"{lslug}.png\" }}\n"
                    );
                    fs::write(cache_root.join(&layer_hson_virt), lhson)
                        .map_err(|e| format!("failed to write `{layer_hson_virt}`: {e}"))?;
                    outputs.push(layer_png_virt);
                    outputs.push(layer_hson_virt);
                }
            }
        }
    }

    Ok(outputs)
}

fn sanitize_pose_name(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim().replace(['"', '\\', '\n', '\r'], "");
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

fn normalize_relative_id(rel: &str) -> String {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .map(normalize_asset_slug)
        .collect::<Vec<_>>()
        .join("/")
}

fn collect_psd_files_recursive(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_psd_files_recursive(root, &path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("psd"))
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid 2-layer 8-bit RGBA PSD in memory (1 Raw layer, 1 PackBits RLE layer
    /// with UTF-16BE `luni` Japanese name & Multiply blend mode).
    fn build_synthetic_character_psd() -> Vec<u8> {
        let mut buf = Vec::new();
        // Header: 8BPS, version 1, 6 zero bytes, 4 channels, height=8, width=8, depth=8, RGB=3
        buf.extend_from_slice(b"8BPS");
        buf.extend_from_slice(&1u16.to_be_bytes());
        buf.extend_from_slice(&[0u8; 6]);
        buf.extend_from_slice(&4u16.to_be_bytes());
        buf.extend_from_slice(&8u32.to_be_bytes());
        buf.extend_from_slice(&8u32.to_be_bytes());
        buf.extend_from_slice(&8u16.to_be_bytes());
        buf.extend_from_slice(&3u16.to_be_bytes());

        // Color mode data (0) & Image resources (0)
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());

        // Layer Info section
        let mut layer_info = Vec::new();
        layer_info.extend_from_slice(&2i16.to_be_bytes()); // 2 layers

        // Layer 1: "Body" (4x4 at [2,2..6,6], Raw compression, Normal blend, visible)
        let ch_raw_len = 2 + 16; // 2-byte compression=0 + 4*4 pixels
        write_layer_record(&mut layer_info, 2, 2, 6, 6, b"norm", 255, 0x00, "Body", None, &[(-1, ch_raw_len), (0, ch_raw_len), (1, ch_raw_len), (2, ch_raw_len)]);

        // Layer 2: "Smile" with Unicode `luni` "笑顔" (2x2 at [3,1..5,3], RLE compression, Multiply, visible)
        // PackBits RLE for 2 rows of 2 identical bytes: row table (2*2=4 bytes) + 2 rows of [0xFF, val] (2 bytes each)
        let ch_rle_len = 2 + 4 + 4;
        write_layer_record(&mut layer_info, 1, 3, 3, 5, b"mul ", 200, 0x00, "Smile", Some("笑顔"), &[(-1, ch_rle_len), (0, ch_rle_len), (1, ch_rle_len), (2, ch_rle_len)]);

        // Layer 1 channel image data (Raw RGBA: solid red)
        for ch_val in [255u8, 220, 40, 40] {
            layer_info.extend_from_slice(&0u16.to_be_bytes());
            layer_info.extend_from_slice(&[ch_val; 16]);
        }
        // Layer 2 channel image data (RLE RGBA: solid blue)
        for ch_val in [255u8, 30, 80, 240] {
            layer_info.extend_from_slice(&1u16.to_be_bytes()); // RLE
            layer_info.extend_from_slice(&2u16.to_be_bytes()); // row 0 len
            layer_info.extend_from_slice(&2u16.to_be_bytes()); // row 1 len
            layer_info.extend_from_slice(&[0xFF, ch_val, 0xFF, ch_val]);
        }
        if layer_info.len() % 2 == 1 {
            layer_info.push(0);
        }

        let layer_mask_len = (4 + layer_info.len()) as u32;
        buf.extend_from_slice(&layer_mask_len.to_be_bytes());
        buf.extend_from_slice(&(layer_info.len() as u32).to_be_bytes());
        buf.extend_from_slice(&layer_info);

        // Image data section (Raw 8x8 RGBA)
        buf.extend_from_slice(&0u16.to_be_bytes());
        buf.extend_from_slice(&vec![128u8; 8 * 8 * 4]);
        buf
    }

    #[allow(clippy::too_many_arguments)]
    fn write_layer_record(
        out: &mut Vec<u8>,
        top: i32,
        left: i32,
        bottom: i32,
        right: i32,
        blend: &[u8; 4],
        opacity: u8,
        flags: u8,
        pascal_name: &str,
        unicode_name: Option<&str>,
        channels: &[(i16, usize)],
    ) {
        out.extend_from_slice(&top.to_be_bytes());
        out.extend_from_slice(&left.to_be_bytes());
        out.extend_from_slice(&bottom.to_be_bytes());
        out.extend_from_slice(&right.to_be_bytes());
        out.extend_from_slice(&(channels.len() as u16).to_be_bytes());
        for &(id, len) in channels {
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&(len as u32).to_be_bytes());
        }
        out.extend_from_slice(b"8BIM");
        out.extend_from_slice(blend);
        out.push(opacity);
        out.push(0); // clipping
        out.push(flags);
        out.push(0); // filler

        let mut extra = Vec::new();
        extra.extend_from_slice(&0u32.to_be_bytes()); // mask data len
        extra.extend_from_slice(&0u32.to_be_bytes()); // blending ranges len
        let name_b = pascal_name.as_bytes();
        extra.push(name_b.len() as u8);
        extra.extend_from_slice(name_b);
        let padded = ((name_b.len() + 1) + 3) & !3;
        for _ in 0..(padded - (name_b.len() + 1)) {
            extra.push(0);
        }
        if let Some(uni) = unicode_name {
            let units: Vec<u16> = uni.encode_utf16().collect();
            let mut payload = Vec::new();
            payload.extend_from_slice(&(units.len() as u32).to_be_bytes());
            for cu in units {
                payload.extend_from_slice(&cu.to_be_bytes());
            }
            extra.extend_from_slice(b"8BIM");
            extra.extend_from_slice(b"luni");
            extra.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            extra.extend_from_slice(&payload);
            if payload.len() % 2 == 1 {
                extra.push(0);
            }
        }
        out.extend_from_slice(&(extra.len() as u32).to_be_bytes());
        out.extend_from_slice(&extra);
    }

    #[test]
    fn parses_synthetic_multilayer_psd_and_mounts_via_vfs_overlay() {
        let psd_bytes = build_synthetic_character_psd();
        let doc = parse_psd(&psd_bytes).expect("parse synthetic PSD");
        assert_eq!((doc.width, doc.height), (8, 8));
        assert_eq!(doc.layers.len(), 2);
        assert_eq!(doc.layers[0].name, "Body");
        assert_eq!(doc.layers[1].name, "笑顔");
        assert_eq!(doc.layers[1].blend, PsdBlendMode::Multiply);
        assert_eq!(doc.layers[1].opacity, 200);

        let tmp = std::env::temp_dir().join(format!("hiraku_psd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let project = tmp.join("project");
        let temp = tmp.join("temp");
        fs::create_dir_all(project.join("characters")).unwrap();
        fs::write(project.join("characters/hero.psd"), &psd_bytes).unwrap();

        let sync = sync_project_psd_caches(&project, &temp);
        assert!(sync.warnings.is_empty(), "warnings: {:?}", sync.warnings);
        assert_eq!(sync.source_psds, vec!["characters/hero.psd"]);
        assert!(sync.virtual_files.contains_key("characters/hero.char.hson"));

        // Verify hiraku_engine's overlay-aware preview catalog resolves the PSD character cleanly!
        let overlay = sync.to_vfs_overlay();
        let catalog = hiraku_engine::authoring::AuthoringPreviewCatalog::load_with_overlay(
            &project, &overlay,
        )
        .expect("load overlay preview catalog");
        let spec = catalog
            .compose_character("hero", &[])
            .expect("compose PSD character");
        assert_eq!(spec.layers.len(), 2);
        assert!(spec.layers[0].image_path.is_file());
        assert_eq!(
            spec.layers[1].blend,
            hiraku_engine::authoring::PreviewBlendMode::Multiply
        );

        let _ = fs::remove_dir_all(&tmp);
    }

}
