use super::components::{
    CodeEditorActiveLineBar, CodeEditorCaretNode, CodeEditorHScrollbarThumb,
    CodeEditorHScrollbarTrack, CodeEditorLineText, CodeEditorOverlayLayer,
    CodeEditorScrollbarThumb, CodeEditorScrollbarTrack, CodeEditorTextViewport,
};
use super::pointer_input::{
    compute_horizontal_scroll_metrics, compute_max_line_px, scrollbar_thumb_metrics,
};
use super::state::{CodeViewportPool, OpenCodeBuffer, ScriptEditorState};
use super::text_layout::{ByteAffinity, collect_line_inlay_hints, measure_line_byte_pos, measure_subrow_end_x};
use super::viewport::visible_line_window;
use super::{CODE_LINE_HEIGHT, CODE_PAD_X};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::code_buffer::{BracketPairMatch, CodeBuffer, clamp_to_char_boundary};
use crate::theme::colors;
use bevy::prelude::{
    BackgroundColor, BorderColor, BorderRadius, Color, Commands, ComputedNode, Display, Entity,
    MessageWriter, Node, Or, Pickable, PositionType, Query, Res, ResMut, UiRect, With, default, px,
};
use bevy::text::{ComputedTextBlock, TextLayoutInfo};
use bevy::window::RequestRedraw;
use hiraku_lsp::{DocumentHighlightKind, Severity};

// ---------------------------------------------------------------------------
// Active Line, Selection Rects, Diagnostic Underlines & Caret Positioning
// ---------------------------------------------------------------------------

pub(super) fn selection_gutter_line_range(buffer: &CodeBuffer, active_line: usize) -> (usize, usize) {
    if let Some(sel) = buffer.selection_range() {
        let (s_line, _) = buffer.offset_to_line_col(sel.start);
        // If selection ends at column 0 right after a trailing newline (e.g. triple-click),
        // don't highlight the following untouched line.
        let (e_line, _) = buffer.offset_to_line_col(sel.end.saturating_sub(1).max(sel.start));
        (s_line, e_line)
    } else {
        (active_line, active_line)
    }
}

pub(super) fn document_highlight_bg(kind: DocumentHighlightKind) -> Color {
    match kind {
        DocumentHighlightKind::Module => colors::CODE_HIGHLIGHT_MODULE_BG,
        DocumentHighlightKind::Function => colors::CODE_HIGHLIGHT_FN_BG,
        DocumentHighlightKind::Write => colors::CODE_HIGHLIGHT_WRITE_BG,
        DocumentHighlightKind::Read => colors::CODE_HIGHLIGHT_READ_BG,
    }
}

pub(super) fn bracket_pair_highlight_spans(
    pair_match: BracketPairMatch,
    preedit_at: Option<usize>,
) -> ([std::ops::Range<usize>; 2], usize, Color, Color) {
    match pair_match {
        // Adjacent empty pair (`()`, `[]`, `{}`): merge into a single unified box unless active
        // IME preedit text currently separates the two brackets on screen.
        BracketPairMatch::Matched { open, close }
            if close == open.saturating_add(1) && preedit_at != Some(close) =>
        (
            [open..close.saturating_add(1), 0..0],
            1,
            colors::CODE_BRACKET_MATCH_BG,
            colors::CODE_BRACKET_MATCH_BORDER,
        ),
        BracketPairMatch::Matched { open, close } => (
            [open..open.saturating_add(1), close..close.saturating_add(1)],
            2,
            colors::CODE_BRACKET_MATCH_BG,
            colors::CODE_BRACKET_MATCH_BORDER,
        ),
        BracketPairMatch::Unmatched { pos } => (
            [pos..pos.saturating_add(1), 0..0],
            1,
            colors::CODE_BRACKET_MISMATCH_BG,
            colors::CODE_BRACKET_MISMATCH_BORDER,
        ),
    }
}

/// Emits `(sub_row, x0, x1)` segments for a single logical line span `[s_rel .. e_rel]`,
/// splitting cleanly across soft-wrapped visual sub-rows when `sr0 < sr1`.
///
/// For non-empty spans (`s_rel < e_rel`), `s_rel` uses [`ByteAffinity::AfterAll`] and `e_rel`
/// uses [`ByteAffinity::BeforeAll`] so adjacent inlay hints outside `[s_rel .. e_rel]` are
/// strictly excluded from token highlights, selections, and diagnostic underlines.
#[allow(clippy::too_many_arguments)]
pub(super) fn collect_line_span_subrow_rects(
    line_idx: usize,
    s_rel: usize,
    e_rel: usize,
    trailing_newline_pad: f32,
    wrap_w: f32,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_w: f32,
    mut emit: impl FnMut(usize, f32, f32),
) {
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r];
    let s_clamped = clamp_to_char_boundary(line_text, s_rel);
    let e_clamped = clamp_to_char_boundary(line_text, e_rel).max(s_clamped);
    let (start_aff, end_aff) = if s_clamped < e_clamped {
        (ByteAffinity::AfterAll, ByteAffinity::BeforeAll)
    } else {
        (ByteAffinity::Caret, ByteAffinity::Caret)
    };
    let (x0, sr0, _) = measure_line_byte_pos(
        line_idx,
        s_clamped,
        start_aff,
        entry,
        pool,
        q_line_layouts,
        cell_w,
    );
    let (mut x1, sr1, _) = measure_line_byte_pos(
        line_idx,
        e_clamped,
        end_aff,
        entry,
        pool,
        q_line_layouts,
        cell_w,
    );
    x1 += trailing_newline_pad;
    if sr0 >= sr1 {
        emit(sr0, x0, x1);
    } else {
        let first_end = measure_subrow_end_x(line_idx, sr0, entry, pool, q_line_layouts, cell_w, wrap_w)
            .max(x0 + 2.0);
        emit(sr0, x0, first_end);
        for sr in (sr0 + 1)..sr1 {
            let row_end =
                measure_subrow_end_x(line_idx, sr, entry, pool, q_line_layouts, cell_w, wrap_w)
                    .max(2.0);
            emit(sr, 0.0, row_end);
        }
        emit(sr1, 0.0, x1);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn update_code_editor_overlays(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_overlay: Query<Entity, With<CodeEditorOverlayLayer>>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut q_overlay_nodes: Query<
        (
            &mut Node,
            Option<&CodeEditorActiveLineBar>,
            Option<&CodeEditorCaretNode>,
            Option<&CodeEditorScrollbarTrack>,
            Option<&CodeEditorScrollbarThumb>,
            Option<&CodeEditorHScrollbarTrack>,
            Option<&CodeEditorHScrollbarThumb>,
        ),
        Or<(
            With<CodeEditorActiveLineBar>,
            With<CodeEditorCaretNode>,
            With<CodeEditorScrollbarTrack>,
            With<CodeEditorScrollbarThumb>,
            With<CodeEditorHScrollbarTrack>,
            With<CodeEditorHScrollbarThumb>,
        )>,
    >,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script || !state.overlay_dirty {
        return;
    }
    state.overlay_dirty = false;

    let Ok(overlay_ent) = q_overlay.single() else {
        return;
    };
    if state.overlay_has_children {
        commands.entity(overlay_ent).despawn_children();
        state.overlay_has_children = false;
    }

    let doc_highlights = state.active_document_highlights().to_vec();
    let bracket_pair = state.active_bracket_pair();

    if state.active_entry().is_none() {
        for (mut node, _, _, _, _, _, _) in &mut q_overlay_nodes {
            node.display = Display::None;
        }
        return;
    }

    let (vp_w, vp_h) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((600.0, 600.0));
    let cell_w = state.cell_width;
    let wide_w = state.wide_cell_width;
    let word_wrap = state.word_wrap;
    let wrap_w = (vp_w - CODE_PAD_X * 2.0).max(60.0);
    let total_w = if word_wrap {
        let active_path = state.active_file.clone().unwrap();
        if let Some(entry) = state.buffers.get_mut(&active_path) {
            entry.sync_wrap_estimates(true, wrap_w, cell_w, wide_w);
        }
        vp_w
    } else {
        let max_line_px = {
            let active_path = state.active_file.clone().unwrap();
            let state_ref = &mut *state;
            let pool = &state_ref.viewport_pool;
            let entry = state_ref.buffers.get_mut(&active_path).unwrap();
            entry.sync_wrap_estimates(false, wrap_w, cell_w, wide_w);
            compute_max_line_px(entry, cell_w, pool, &q_line_layouts)
        };
        compute_horizontal_scroll_metrics(max_line_px, vp_w).0
    };

    let (_, entry) = state.active_entry().unwrap();
    let (first_line, end_line) = visible_line_window(entry, vp_h);
    let pool = &state.viewport_pool;
    let scroll_x = if word_wrap { 0.0 } else { entry.scroll_x };
    let scroll_y = entry.scroll_y;

    let (cursor_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let cursor_line_r = entry.buffer.line_range(cursor_line);
    let cursor_rel = entry.buffer.cursor.saturating_sub(cursor_line_r.start);
    let has_preedit = entry
        .buffer
        .preedit
        .as_deref()
        .is_some_and(|p| !p.is_empty());

    // 1. Active line background highlight (spans full wrapped height of the logical line)
    for (mut bar, is_bar, _, _, _, _, _) in &mut q_overlay_nodes {
        if is_bar.is_some() {
            if cursor_line >= first_line && cursor_line < end_line {
                let top_px = entry.line_top_doc_y(cursor_line) - scroll_y;
                let line_h = entry.line_visual_rows(cursor_line) as f32 * CODE_LINE_HEIGHT;
                bar.top = px(top_px);
                bar.height = px(line_h);
                bar.display = Display::Flex;
            } else {
                bar.display = Display::None;
            }
        }
    }

    let mut spawned_dynamic = false;
    let selection = entry.buffer.selection_range();

    // 1b. Semantic occurrence highlights (borderless soft span background tint)
    for hl in &doc_highlights {
        let hl_range = hl.span.start..hl.span.end;
        if hl_range.start >= hl_range.end || selection.as_ref() == Some(&hl_range) {
            continue;
        }
        let (hl_start_line, _) = entry.buffer.offset_to_line_col(hl_range.start);
        let (hl_end_line, _) = entry
            .buffer
            .offset_to_line_col(hl_range.end.saturating_sub(1).max(hl_range.start));
        if hl_end_line < first_line || hl_start_line >= end_line {
            continue;
        }
        let bg = document_highlight_bg(hl.kind);
        let draw_start = hl_start_line.max(first_line);
        let draw_end = (hl_end_line + 1).min(end_line);
        for line in draw_start..draw_end {
            let line_r = entry.buffer.line_range(line);
            let s_byte = clamp_to_char_boundary(
                entry.buffer.text(),
                hl_range.start.max(line_r.start).min(line_r.end),
            );
            let e_byte = clamp_to_char_boundary(
                entry.buffer.text(),
                hl_range.end.max(s_byte).min(line_r.end),
            );
            if s_byte >= e_byte {
                continue;
            }
            let base_top = entry.line_top_doc_y(line) - scroll_y;
            collect_line_span_subrow_rects(
                line,
                s_byte - line_r.start,
                e_byte - line_r.start,
                0.0,
                wrap_w,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
                |sr, x0, x1| {
                    let w = (x1 - x0).max(2.0);
                    let left_px = CODE_PAD_X + x0 - scroll_x;
                    let top_px = base_top + sr as f32 * CODE_LINE_HEIGHT;
                    let hl_rect = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(left_px),
                                top: px(top_px),
                                width: px(w),
                                height: px(CODE_LINE_HEIGHT),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(bg),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(overlay_ent).add_child(hl_rect);
                    spawned_dynamic = true;
                },
            );
        }
    }

    // 1c. Matching bracket pair highlights (`()`, `[]`, `{}`)
    if let Some(pair_match) = bracket_pair {
        let mut virtual_split_at = has_preedit.then_some(entry.buffer.cursor);
        if let BracketPairMatch::Matched { open, close } = pair_match
            && close == open.saturating_add(1)
            && virtual_split_at != Some(close)
        {
            let (b_line, _) = entry.buffer.offset_to_line_col(close);
            let b_line_r = entry.buffer.line_range(b_line);
            let has_hint_between = collect_line_inlay_hints(entry, b_line)
                .iter()
                .any(|h| b_line_r.start + h.rel_off == close);
            if has_hint_between {
                virtual_split_at = Some(close);
            }
        }
        let (span_buf, count, bg, border) =
            bracket_pair_highlight_spans(pair_match, virtual_split_at);
        for range in &span_buf[..count] {
            let (b_line, _) = entry.buffer.offset_to_line_col(range.start);
            if b_line < first_line || b_line >= end_line {
                continue;
            }
            let line_r = entry.buffer.line_range(b_line);
            if range.start < line_r.start || range.end > line_r.end {
                continue;
            }
            let (x0, sr0, _) = measure_line_byte_pos(
                b_line,
                range.start - line_r.start,
                ByteAffinity::AfterAll,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let (x1, sr1, _) = measure_line_byte_pos(
                b_line,
                range.end - line_r.start,
                ByteAffinity::BeforeAll,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
            );
            let base_top = entry.line_top_doc_y(b_line) - scroll_y;
            if sr0 == sr1 {
                let span_chars = range.len().max(1) as f32;
                let w = (x1 - x0).max(cell_w * span_chars).max(6.0 * span_chars);
                let left_px = CODE_PAD_X + x0 - scroll_x - 0.5;
                let top_px = base_top + sr0 as f32 * CODE_LINE_HEIGHT;
                let br_rect = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(left_px),
                            top: px(top_px),
                            width: px(w + 1.0),
                            height: px(CODE_LINE_HEIGHT),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(2)),
                            ..default()
                        },
                        BackgroundColor(bg),
                        BorderColor::all(border),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(overlay_ent).add_child(br_rect);
                spawned_dynamic = true;
            } else if range.len() == 2 {
                // Empty pair split right across a soft line-wrap break: draw each bracket on its own row.
                for single in [range.start..range.start + 1, range.start + 1..range.end] {
                    let (sx0, ssr, _) = measure_line_byte_pos(
                        b_line,
                        single.start - line_r.start,
                        ByteAffinity::AfterAll,
                        entry,
                        pool,
                        &q_line_layouts,
                        cell_w,
                    );
                    let (sx1, _, _) = measure_line_byte_pos(
                        b_line,
                        single.end - line_r.start,
                        ByteAffinity::BeforeAll,
                        entry,
                        pool,
                        &q_line_layouts,
                        cell_w,
                    );
                    let w = (sx1 - sx0).max(cell_w).max(6.0);
                    let br_rect = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(CODE_PAD_X + sx0 - scroll_x - 0.5),
                                top: px(base_top + ssr as f32 * CODE_LINE_HEIGHT),
                                width: px(w + 1.0),
                                height: px(CODE_LINE_HEIGHT),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(bg),
                            BorderColor::all(border),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(overlay_ent).add_child(br_rect);
                    spawned_dynamic = true;
                }
            }
        }
    }

    // 2. Selection range rectangles across all visible lines & wrapped sub-rows
    if let Some(sel) = selection {
        let (sel_start_line, _) = entry.buffer.offset_to_line_col(sel.start);
        let (sel_end_line, _) = entry.buffer.offset_to_line_col(sel.end);
        let draw_start = sel_start_line.max(first_line);
        let draw_end = (sel_end_line + 1).min(end_line);
        for line in draw_start..draw_end {
            let line_r = entry.buffer.line_range(line);
            let s_byte = sel.start.max(line_r.start).min(line_r.end);
            let e_byte = sel.end.max(line_r.start).min(line_r.end);
            let nl_pad = if sel.end > line_r.end {
                cell_w * 0.7
            } else {
                0.0
            };
            if s_byte >= e_byte && nl_pad <= 0.0 {
                continue;
            }
            let base_top = entry.line_top_doc_y(line) - scroll_y;
            collect_line_span_subrow_rects(
                line,
                s_byte - line_r.start,
                e_byte - line_r.start,
                nl_pad,
                wrap_w,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
                |sr, x0, x1| {
                    let w = (x1 - x0).max(2.0);
                    let left_px = CODE_PAD_X + x0 - scroll_x;
                    let top_px = base_top + sr as f32 * CODE_LINE_HEIGHT;
                    let sel_rect = commands
                        .spawn((
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(left_px),
                                top: px(top_px),
                                width: px(w),
                                height: px(CODE_LINE_HEIGHT),
                                border_radius: BorderRadius::all(px(2)),
                                ..default()
                            },
                            BackgroundColor(colors::CODE_SELECTION_BG),
                            Pickable::IGNORE,
                        ))
                        .id();
                    commands.entity(overlay_ent).add_child(sel_rect);
                    spawned_dynamic = true;
                },
            );
        }
    }

    // 3. Diagnostic underlines on visible lines & wrapped sub-rows
    for diag in &entry.diagnostics {
        let (d_line, _) = entry.buffer.offset_to_line_col(diag.span.start);
        if d_line < first_line || d_line >= end_line {
            continue;
        }
        let line_r = entry.buffer.line_range(d_line);
        let s_byte = clamp_to_char_boundary(
            entry.buffer.text(),
            diag.span.start.max(line_r.start).min(line_r.end),
        );
        let e_byte = clamp_to_char_boundary(
            entry.buffer.text(),
            diag.span.end.max(s_byte).min(line_r.end),
        );
        let col = match diag.severity {
            Severity::Error => colors::ERROR_RED,
            Severity::Warning => colors::PAUSE_AMBER,
        };
        let base_top = entry.line_top_doc_y(d_line) - scroll_y;
        collect_line_span_subrow_rects(
            d_line,
            s_byte - line_r.start,
            e_byte - line_r.start,
            0.0,
            wrap_w,
            entry,
            pool,
            &q_line_layouts,
            cell_w,
            |sr, x0, x1| {
                let w = (x1 - x0).max(cell_w);
                let left_px = CODE_PAD_X + x0 - scroll_x;
                let top_px = base_top + (sr as f32 + 1.0) * CODE_LINE_HEIGHT - 2.5;
                let underline = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(left_px),
                            top: px(top_px),
                            width: px(w),
                            height: px(2.0),
                            ..default()
                        },
                        BackgroundColor(col),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(overlay_ent).add_child(underline);
                spawned_dynamic = true;
            },
        );
    }

    // 4. IME Preedit underline (exact Parley span between preedit start & end)
    let (caret_doc_x, caret_sub_row, _) = measure_line_byte_pos(
        cursor_line,
        cursor_rel,
        ByteAffinity::Caret,
        entry,
        pool,
        &q_line_layouts,
        cell_w,
    );
    if has_preedit {
        let base_top = entry.line_top_doc_y(cursor_line) - scroll_y;
        let (pre_start_x, pre_sr, _) = measure_line_byte_pos(
            cursor_line,
            cursor_rel,
            ByteAffinity::CaretBeforePreedit,
            entry,
            pool,
            &q_line_layouts,
            cell_w,
        );
        if pre_sr == caret_sub_row {
            let left_px = CODE_PAD_X + pre_start_x - scroll_x;
            let top_px = base_top + (caret_sub_row as f32 + 1.0) * CODE_LINE_HEIGHT - 2.0;
            let pre_line = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left_px),
                        top: px(top_px),
                        width: px((caret_doc_x - pre_start_x).max(2.0)),
                        height: px(1.5),
                        ..default()
                    },
                    BackgroundColor(colors::SYN_INTERPOLATION),
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(overlay_ent).add_child(pre_line);
            spawned_dynamic = true;
        } else {
            let first_end = measure_subrow_end_x(
                cursor_line,
                pre_sr,
                entry,
                pool,
                &q_line_layouts,
                cell_w,
                wrap_w,
            )
            .max(pre_start_x + 2.0);
            for (sr, sx0, sx1) in [
                (pre_sr, pre_start_x, first_end),
                (caret_sub_row, 0.0, caret_doc_x.max(2.0)),
            ] {
                let pre_line = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(CODE_PAD_X + sx0 - scroll_x),
                            top: px(base_top + (sr as f32 + 1.0) * CODE_LINE_HEIGHT - 2.0),
                            width: px((sx1 - sx0).max(2.0)),
                            height: px(1.5),
                            ..default()
                        },
                        BackgroundColor(colors::SYN_INTERPOLATION),
                        Pickable::IGNORE,
                    ))
                    .id();
                commands.entity(overlay_ent).add_child(pre_line);
                spawned_dynamic = true;
            }
        }
    }

    // 5. Caret, Vertical Scrollbar, and Horizontal Scrollbar geometry
    let total_h = entry.total_content_height();
    let v_track_h = (vp_h - 4.0).max(24.0);
    let v_metrics = scrollbar_thumb_metrics(total_h, vp_h, v_track_h);
    let h_track_w = (vp_w - 4.0).max(24.0);
    let h_metrics = if word_wrap {
        None
    } else {
        scrollbar_thumb_metrics(total_w, vp_w, h_track_w)
    };
    let caret_y =
        entry.line_top_doc_y(cursor_line) + caret_sub_row as f32 * CODE_LINE_HEIGHT + 1.0 - scroll_y;

    for (mut node, _, is_caret, is_vtrack, is_vthumb, is_htrack, is_hthumb) in &mut q_overlay_nodes
    {
        if is_caret.is_some() {
            if state.last_focus_active && state.caret_visible {
                let caret_x = CODE_PAD_X + caret_doc_x - scroll_x;
                node.left = px(caret_x);
                node.top = px(caret_y);
                node.display = if caret_y + CODE_LINE_HEIGHT >= 0.0 && caret_y <= vp_h {
                    Display::Flex
                } else {
                    Display::None
                };
            } else {
                node.display = Display::None;
            }
        } else if is_vtrack.is_some() {
            node.display = if v_metrics.is_some() {
                Display::Flex
            } else {
                Display::None
            };
        } else if is_vthumb.is_some() {
            if let Some((thumb_h, max_scroll)) = v_metrics {
                let scroll_frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
                node.height = px(thumb_h);
                node.top = px(scroll_frac * (v_track_h - thumb_h).max(0.0));
                node.display = Display::Flex;
            } else {
                node.display = Display::None;
            }
        } else if is_htrack.is_some() {
            node.display = if h_metrics.is_some() {
                Display::Flex
            } else {
                Display::None
            };
        } else if is_hthumb.is_some() {
            if let Some((thumb_w, max_scroll)) = h_metrics {
                let scroll_frac = (scroll_x / max_scroll).clamp(0.0, 1.0);
                node.width = px(thumb_w);
                node.left = px(scroll_frac * (h_track_w - thumb_w).max(0.0));
                node.display = Display::Flex;
            } else {
                node.display = Display::None;
            }
        }
    }

    state.overlay_has_children = spawned_dynamic;
    redraw.write(RequestRedraw);
}
