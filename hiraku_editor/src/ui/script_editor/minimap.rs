use super::components::{
    CodeEditorMinimapCanvas, CodeEditorMinimapViewportFrame, CodeEditorRightRail,
    CodeEditorTextViewport,
};
use super::pointer_input::compute_minimap_lens_geometry;
use super::state::{MinimapRenderKey, OpenCodeBuffer, ScriptEditorState};
use super::{MINIMAP_LINE_STEP, MINIMAP_PAD_Y, MINIMAP_TEX_SCALE, MINIMAP_TEX_WIDTH};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::code_buffer::{char_visual_width, slice_highlights_for_line};
use crate::theme::{EditorPalette, ThemeManager};
use bevy::asset::RenderAssetUsages;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::{
    Assets, BackgroundColor, BorderColor, Color, ComputedNode, Display, Image, ImageNode, Node,
    Query, Res, ResMut, With, Without, px,
};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::SystemCursorIcon;
use hiraku_lsp::{HighlightKind, HighlightToken, Severity, highlight_range};

// ---------------------------------------------------------------------------
// Code Minimap Renderer (2x Supersampled CPU Rasterizer -> 1 ImageNode)
// ---------------------------------------------------------------------------

pub(super) fn palette_highlight_rgba(palette: &EditorPalette, kind: HighlightKind) -> [u8; 4] {
    let col = match kind {
        HighlightKind::Plain => palette.syn_plain,
        HighlightKind::Keyword => palette.syn_keyword,
        HighlightKind::Type => palette.syn_type,
        HighlightKind::Function => palette.syn_function,
        HighlightKind::Method => palette.syn_method,
        HighlightKind::Variable => palette.syn_variable,
        HighlightKind::Property => palette.syn_property,
        HighlightKind::Module => palette.syn_module,
        HighlightKind::String => palette.syn_string,
        HighlightKind::StringInterpolation => palette.syn_interpolation,
        HighlightKind::Number => palette.syn_number,
        HighlightKind::Duration => palette.syn_duration,
        HighlightKind::Boolean => palette.syn_boolean,
        HighlightKind::Comment => palette.syn_comment,
        HighlightKind::Operator => palette.syn_operator,
        HighlightKind::Punctuation => palette.syn_punctuation,
        HighlightKind::Error => palette.syn_error,
    };
    let s = col.to_srgba();
    let muted = palette.text_muted.to_srgba();
    let blend = 0.28f32;
    let mix = |c: f32, m: f32| {
        (c.clamp(0.0, 1.0) * (1.0 - blend) + m.clamp(0.0, 1.0) * blend).clamp(0.0, 1.0)
    };
    let alpha = if kind == HighlightKind::Comment {
        58
    } else if palette.is_dark {
        94
    } else {
        104
    };
    [
        (mix(s.red, muted.red) * 255.0).round() as u8,
        (mix(s.green, muted.green) * 255.0).round() as u8,
        (mix(s.blue, muted.blue) * 255.0).round() as u8,
        alpha,
    ]
}

pub(super) fn fill_minimap_rect(
    buf: &mut [u8],
    tex_w: u32,
    tex_h: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    rgba: [u8; 4],
) {
    let cx0 = x0.clamp(0, tex_w as i32) as u32;
    let cx1 = x1.clamp(0, tex_w as i32) as u32;
    let cy0 = y0.clamp(0, tex_h as i32) as u32;
    let cy1 = y1.clamp(0, tex_h as i32) as u32;
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    for y in cy0..cy1 {
        let row_base = (y * tex_w) as usize;
        for x in cx0..cx1 {
            let idx = (row_base + x as usize) * 4;
            buf[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
}

pub(super) fn render_code_minimap_rgba(
    entry: &OpenCodeBuffer,
    palette: &EditorPalette,
    cursor_line: usize,
    scroll_start_phys: i32,
    tex_w: u32,
    tex_h: u32,
) -> Vec<u8> {
    let mut pixels = vec![0u8; (tex_w * tex_h * 4) as usize];
    let line_count = entry.buffer.line_count();
    if line_count == 0 || tex_w == 0 || tex_h == 0 {
        return pixels;
    }

    let scale = MINIMAP_TEX_SCALE as i32;
    let step_phys = (MINIMAP_LINE_STEP as i32) * scale; // 6 physical px per line
    let pad_y_phys = (MINIMAP_PAD_Y as i32) * scale;
    let pad_x_phys = 4 * scale;
    let max_x_phys = (tex_w as i32) - 3 * scale;
    let col_phys_scale = 1.8f32; // ~80 columns across 168 physical px

    let first_line = ((scroll_start_phys - pad_y_phys).max(0) / step_phys) as usize;
    let end_line = (((scroll_start_phys + tex_h as i32 - pad_y_phys).max(0) / step_phys) as usize
        + 2)
    .min(line_count);
    if first_line >= end_line {
        return pixels;
    }

    // Subtle horizontal active-line highlight rule across the minimap.
    if cursor_line >= first_line && cursor_line < end_line {
        let row_y = pad_y_phys + (cursor_line as i32) * step_phys - scroll_start_phys;
        let active_rgba = if palette.is_dark {
            [140, 168, 224, 20]
        } else {
            [72, 108, 176, 16]
        };
        fill_minimap_rect(
            &mut pixels,
            tex_w,
            tex_h,
            0,
            row_y,
            tex_w as i32,
            row_y + step_phys - 1,
            active_rgba,
        );
    }

    let local_tokens: Vec<HighlightToken>;
    let tokens: &[HighlightToken] = if entry.lsp_synced {
        &entry.highlights
    } else {
        let vis_start = entry.buffer.line_range(first_line).start;
        let vis_end = entry.buffer.line_range(end_line - 1).end;
        local_tokens = highlight_range(entry.buffer.text(), vis_start..vis_end);
        &local_tokens
    };

    for line_idx in first_line..end_line {
        let row_y = pad_y_phys + (line_idx as i32) * step_phys - scroll_start_phys;
        let pill_y0 = row_y + 1;
        let pill_y1 = row_y + 4; // 3 physical px bar + 3 physical px clean inter-line gap
        if pill_y1 <= 0 || pill_y0 >= tex_h as i32 {
            continue;
        }
        let line_r = entry.buffer.line_range(line_idx);
        if line_r.start >= line_r.end {
            continue;
        }
        let line_text = &entry.buffer.text()[line_r.clone()];
        let segs = slice_highlights_for_line(line_r.start, line_r.end, tokens);
        let mut col = 0.0f32;

        'seg_loop: for seg in segs {
            let rgba = palette_highlight_rgba(palette, seg.kind);
            let slice = &line_text[seg.start..seg.end];
            let mut run_start_col: Option<f32> = None;

            for ch in slice.chars() {
                let cw = char_visual_width(ch, col);
                if ch.is_whitespace() {
                    if let Some(sc) = run_start_col.take() {
                        let x0 = pad_x_phys + (sc * col_phys_scale).round() as i32;
                        let x1 = (pad_x_phys + (col * col_phys_scale).round() as i32)
                            .max(x0 + 2)
                            .min(max_x_phys);
                        fill_minimap_rect(&mut pixels, tex_w, tex_h, x0, pill_y0, x1, pill_y1, rgba);
                    }
                } else if run_start_col.is_none() {
                    run_start_col = Some(col);
                }
                col += cw;
                if pad_x_phys + (col * col_phys_scale) as i32 >= max_x_phys {
                    if let Some(sc) = run_start_col.take() {
                        let x0 = pad_x_phys + (sc * col_phys_scale).round() as i32;
                        fill_minimap_rect(
                            &mut pixels,
                            tex_w,
                            tex_h,
                            x0,
                            pill_y0,
                            max_x_phys,
                            pill_y1,
                            rgba,
                        );
                    }
                    break 'seg_loop;
                }
            }
            if let Some(sc) = run_start_col {
                let x0 = pad_x_phys + (sc * col_phys_scale).round() as i32;
                let x1 = (pad_x_phys + (col * col_phys_scale).round() as i32)
                    .max(x0 + 2)
                    .min(max_x_phys);
                fill_minimap_rect(&mut pixels, tex_w, tex_h, x0, pill_y0, x1, pill_y1, rgba);
            }
        }
    }

    // Draw right-edge diagnostic markers (errors & warnings) so issues stand out at a glance.
    for diag in &entry.diagnostics {
        let (d_line, _) = entry.buffer.offset_to_line_col(diag.span.start);
        if d_line < first_line || d_line >= end_line {
            continue;
        }
        let row_y = pad_y_phys + (d_line as i32) * step_phys - scroll_start_phys;
        let rgba = match diag.severity {
            Severity::Error => [242, 96, 96, 170],
            Severity::Warning => [238, 184, 76, 165],
        };
        fill_minimap_rect(
            &mut pixels,
            tex_w,
            tex_h,
            (tex_w as i32) - 5,
            row_y + 1,
            (tex_w as i32) - 1,
            row_y + 5,
            rgba,
        );
    }

    pixels
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn sync_code_editor_minimap(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    theme: Res<ThemeManager>,
    mut state: ResMut<ScriptEditorState>,
    mut images: ResMut<Assets<Image>>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    mut q_rail: Query<
        &mut Node,
        (
            With<CodeEditorRightRail>,
            Without<CodeEditorMinimapViewportFrame>,
        ),
    >,
    mut q_canvas: Query<&mut ImageNode, With<CodeEditorMinimapCanvas>>,
    mut q_frame: Query<
        (
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut EntityCursor,
        ),
        With<CodeEditorMinimapViewportFrame>,
    >,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }

    let Some((active_path_ref, entry)) = state.active_entry() else {
        if let Ok(mut rail) = q_rail.single_mut()
            && rail.display != Display::None
        {
            rail.display = Display::None;
        }
        return;
    };

    if let Ok(mut rail) = q_rail.single_mut()
        && rail.display != Display::Flex
    {
        rail.display = Display::Flex;
    }

    let vp_h = q_vp
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(600.0)
        .max(32.0);
    let (lens_top, lens_h, _, minimap_scroll_y, _) = compute_minimap_lens_geometry(
        entry.buffer.line_count(),
        entry.total_content_height(),
        entry.scroll_y,
        vp_h,
    );
    let (cursor_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let tex_h_phys = ((vp_h * MINIMAP_TEX_SCALE as f32).round() as u32).clamp(32, 2400);
    let scroll_start_phys = (minimap_scroll_y * MINIMAP_TEX_SCALE as f32).round() as i32;

    let key = MinimapRenderKey {
        active_file: Some(active_path_ref.to_string()),
        buffer_rev: entry.buffer.revision(),
        lsp_synced: entry.lsp_synced,
        diag_rev: entry.diag_revision,
        cursor_line,
        scroll_start_phys,
        tex_h_phys,
        theme_rev: theme.revision,
    };

    if state.last_minimap_key != key || state.minimap_image.is_none() {
        let pixels = render_code_minimap_rgba(
            entry,
            &theme.active,
            cursor_line,
            scroll_start_phys,
            MINIMAP_TEX_WIDTH,
            tex_h_phys,
        );
        let extent = Extent3d {
            width: MINIMAP_TEX_WIDTH,
            height: tex_h_phys,
            depth_or_array_layers: 1,
        };
        let handle = if let Some(existing) = state.minimap_image.clone()
            && let Some(mut img) = images.get_mut(&existing)
        {
            img.texture_descriptor.size = extent;
            img.data = Some(pixels);
            existing
        } else {
            let img = Image::new(
                extent,
                TextureDimension::D2,
                pixels,
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::default(),
            );
            let h = images.add(img);
            state.minimap_image = Some(h.clone());
            h
        };
        if let Ok(mut canvas) = q_canvas.single_mut()
            && canvas.image != handle
        {
            canvas.image = handle;
        }
        state.last_minimap_key = key;
    }

    if let Ok((mut frame, mut bg, mut border, mut cursor)) = q_frame.single_mut() {
        let dt = px(lens_top);
        let dh = px(lens_h);
        if frame.top != dt || frame.height != dh {
            frame.top = dt;
            frame.height = dh;
        }
        let is_dark = theme.active.is_dark;
        let (desired_bg, desired_border, desired_cursor) = if state.dragging_minimap {
            if is_dark {
                (
                    Color::srgba(0.86, 0.92, 1.0, 0.14),
                    BorderColor::all(Color::srgba(0.82, 0.90, 1.0, 0.48)),
                    EntityCursor::System(SystemCursorIcon::Grabbing),
                )
            } else {
                (
                    Color::srgba(0.14, 0.34, 0.72, 0.13),
                    BorderColor::all(Color::srgba(0.16, 0.44, 0.86, 0.46)),
                    EntityCursor::System(SystemCursorIcon::Grabbing),
                )
            }
        } else if state.minimap_frame_hovered {
            if is_dark {
                (
                    Color::srgba(0.82, 0.88, 1.0, 0.09),
                    BorderColor::all(Color::srgba(0.72, 0.84, 1.0, 0.28)),
                    EntityCursor::System(SystemCursorIcon::Grab),
                )
            } else {
                (
                    Color::srgba(0.12, 0.18, 0.30, 0.085),
                    BorderColor::all(Color::srgba(0.16, 0.38, 0.76, 0.26)),
                    EntityCursor::System(SystemCursorIcon::Grab),
                )
            }
        } else if is_dark {
            (
                Color::srgba(0.78, 0.84, 0.96, 0.045),
                BorderColor::all(Color::srgba(0.78, 0.84, 0.96, 0.10)),
                EntityCursor::System(SystemCursorIcon::Grab),
            )
        } else {
            (
                Color::srgba(0.12, 0.16, 0.24, 0.045),
                BorderColor::all(Color::srgba(0.12, 0.16, 0.24, 0.09)),
                EntityCursor::System(SystemCursorIcon::Grab),
            )
        };
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if *border != desired_border {
            *border = desired_border;
        }
        if *cursor != desired_cursor {
            *cursor = desired_cursor;
        }
    }
}
