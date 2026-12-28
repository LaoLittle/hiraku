use super::components::{CodeEditorLineText, CodeEditorMetricProbe, CodeEditorWideMetricProbe};
use super::state::{
    CodeViewportPool, OpenCodeBuffer, ScriptEditorState, estimate_inlay_hint_pixel_width,
    estimate_line_pixel_width, estimate_text_pixel_width,
};
use super::{CODE_PAD_X, CODE_PAD_Y, WIDE_METRIC_PROBE_CHARS};
use crate::model::code_buffer::{char_visual_width, clamp_to_char_boundary};
use bevy::prelude::{
    AssetServer, Changed, ComputedNode, Entity, MessageWriter, Query, Res, ResMut, TextFont,
    UiGlobalTransform, Vec2, With,
};
use bevy::text::{ComputedTextBlock, TextLayoutInfo};
use bevy::window::RequestRedraw;
use hiraku_lsp::{DocumentKind, InlayHint, InlayHintKind};
use std::borrow::Cow;

/// Affinity at a raw UTF-8 byte boundary where virtual inline runs (inlay hints / IME preedit)
/// may be spliced in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ByteAffinity {
    /// Immediately after the preceding source character, BEFORE all virtual runs at `raw_rel_byte`
    /// (used for `span.end` of non-empty highlights/selections so trailing hints are excluded).
    BeforeAll,
    /// Caret position before active IME preedit:
    /// - When `Type` hints exist at `raw_rel_byte`: before `Preedit` and `Type` hints.
    /// - Otherwise: after `Parameter` hints, before `Preedit`.
    CaretBeforePreedit,
    /// Natural collapsed caret position (after active IME preedit):
    /// - Sits **BEFORE** `InlayHintKind::Type` (`let akari|: Actor = ...`)
    /// - Sits **AFTER** `InlayHintKind::Parameter` (`.tint(red: |255)`)
    Caret,
    /// Immediately before the following source character, AFTER all virtual runs at `raw_rel_byte`
    /// (used for `span.start` of non-empty highlights/selections so leading hints are excluded).
    AfterAll,
}

/// One visible inlay hint projected onto a single logical line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LineInlayHint<'a> {
    /// Index into `OpenCodeBuffer::inlay_hints`.
    pub(super) hint_index: usize,
    /// Valid UTF-8 byte offset relative to `line_text` (`0 <= rel_off <= line_text.len()`).
    pub(super) rel_off: usize,
    pub(super) kind: InlayHintKind,
    /// Deterministic rendered text (tabs expanded + optional `padding_left` / `padding_right`).
    pub(super) rendered: Cow<'a, str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineSpliceKind {
    InlayHint {
        hint_index: usize,
        kind: InlayHintKind,
    },
    Preedit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LineVirtualSplice<'a> {
    pub(super) raw_off: usize,
    pub(super) kind: LineSpliceKind,
    pub(super) rendered: Cow<'a, str>,
    pub(super) before_caret_preedit_start: bool,
    pub(super) before_caret: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HoveredInlayHint {
    pub(super) hint_index: usize,
    pub(super) hint: InlayHint,
    pub(super) doc_x: f32,
    pub(super) line: usize,
    pub(super) sub_row: usize,
}

/// Formats an inlay hint's rendered display label deterministically, expanding any `\t` and
/// applying `padding_left` / `padding_right` without introducing duplicate spaces when the
/// adjacent source character is already horizontal whitespace.
pub(super) fn format_rendered_inlay_hint<'a>(
    line_text: &str,
    rel_off: usize,
    hint: &'a InlayHint,
) -> Cow<'a, str> {
    if hint.label.is_empty() {
        return Cow::Borrowed("");
    }
    let clamped = clamp_to_char_boundary(line_text, rel_off);
    let has_tabs = hint.label.contains('\t');
    let need_pad_left = hint.padding_left
        && !hint.label.starts_with([' ', '\t'])
        && !(clamped > 0 && line_text[..clamped].ends_with([' ', '\t']));
    let need_pad_right = hint.padding_right
        && !hint.label.ends_with([' ', '\t'])
        && !(clamped < line_text.len() && line_text[clamped..].starts_with([' ', '\t']));
    if !has_tabs && !need_pad_left && !need_pad_right {
        return Cow::Borrowed(hint.label.as_str());
    }
    let mut out = String::with_capacity(hint.label.len() + 6);
    if need_pad_left {
        out.push(' ');
    }
    if has_tabs {
        out.push_str(&hint.label.replace('\t', "    "));
    } else {
        out.push_str(&hint.label);
    }
    if need_pad_right {
        out.push(' ');
    }
    Cow::Owned(out)
}

/// Collects all visible inlay hints on `line_idx` in `O(log H + K_line)` time, filtered by
/// `entry.inlay_config` and clamped cleanly to UTF-8 character boundaries on `line_text`.
pub(super) fn collect_line_inlay_hints<'a>(
    entry: &'a OpenCodeBuffer,
    line_idx: usize,
) -> Vec<LineInlayHint<'a>> {
    if !entry.inlay_config.enabled
        || entry.inlay_hints.is_empty()
        || entry.kind != DocumentKind::Hks
        || line_idx >= entry.buffer.line_count()
    {
        return Vec::new();
    }
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r.clone()];
    let first = entry
        .inlay_hints
        .partition_point(|h| h.offset < line_r.start);
    let mut out = Vec::new();
    for (idx, h) in entry.inlay_hints[first..].iter().enumerate() {
        if h.offset > line_r.end {
            break;
        }
        if !entry.inlay_config.allows(h.kind) {
            continue;
        }
        let rel_off = clamp_to_char_boundary(line_text, h.offset - line_r.start);
        let rendered = format_rendered_inlay_hint(line_text, rel_off, h);
        if rendered.is_empty() {
            continue;
        }
        out.push(LineInlayHint {
            hint_index: first + idx,
            rel_off,
            kind: h.kind,
            rendered,
        });
    }
    out.sort_by(|a, b| a.rel_off.cmp(&b.rel_off).then_with(|| a.kind.cmp(&b.kind)));
    out
}

/// Builds the unified ordered sequence of virtual inline splices (inlay hints + active IME preedit)
/// for `line_text`. Every consumer (`populate_line_spans`, `expected_rendered_line_len`,
/// `raw_byte_to_rendered_byte`, `rendered_byte_to_raw_byte`, `measure_line_byte_pos`,
/// `hit_test_line_xy`, and `hit_test_inlay_hint_xy`) uses this single order.
pub(super) fn build_line_virtual_splices<'a>(
    line_text: &str,
    preedit_rel: Option<(usize, &'a str)>,
    line_hints: &'a [LineInlayHint<'a>],
) -> Vec<LineVirtualSplice<'a>> {
    let preedit_clean = preedit_rel
        .filter(|(_, p)| !p.is_empty())
        .map(|(off, p)| (clamp_to_char_boundary(line_text, off), p));
    if line_hints.is_empty() && preedit_clean.is_none() {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(line_hints.len() + usize::from(preedit_clean.is_some()));
    let mut hint_idx = 0usize;
    let mut pre_used = preedit_clean.is_none();

    // Normalized sorted copy of hint offsets in case a unit test passed unsorted `line_hints`.
    let mut ordered_hints: Vec<(usize, &'a LineInlayHint<'a>)> = line_hints
        .iter()
        .map(|h| (clamp_to_char_boundary(line_text, h.rel_off), h))
        .filter(|(_, h)| !h.rendered.is_empty())
        .collect();
    ordered_hints.sort_by(|(off_a, a), (off_b, b)| {
        off_a.cmp(off_b).then_with(|| a.kind.cmp(&b.kind))
    });

    while hint_idx < ordered_hints.len() || !pre_used {
        let next_hint_off = ordered_hints.get(hint_idx).map(|(off, _)| *off);
        let next_pre_off = (!pre_used).then(|| preedit_clean.unwrap().0);
        let off = match (next_hint_off, next_pre_off) {
            (Some(ho), Some(po)) => ho.min(po),
            (Some(ho), None) => ho,
            (None, Some(po)) => po,
            (None, None) => break,
        };

        let group_start = hint_idx;
        while hint_idx < ordered_hints.len() && ordered_hints[hint_idx].0 == off {
            hint_idx += 1;
        }
        let group = &ordered_hints[group_start..hint_idx];
        let pre_here = (!pre_used && preedit_clean.is_some_and(|(po, _)| po == off)).then(|| {
            pre_used = true;
            preedit_clean.unwrap().1
        });

        let has_type_hint = group.iter().any(|(_, h)| h.kind == InlayHintKind::Type);
        if has_type_hint {
            // Caret (and any active IME preedit) sits BEFORE `: Type` hints, and `Type` precedes `Parameter`.
            if let Some(pre) = pre_here {
                out.push(LineVirtualSplice {
                    raw_off: off,
                    kind: LineSpliceKind::Preedit,
                    rendered: Cow::Borrowed(pre),
                    before_caret_preedit_start: false,
                    before_caret: true,
                });
            }
            for (_, h) in group.iter().filter(|(_, h)| h.kind == InlayHintKind::Type) {
                out.push(LineVirtualSplice {
                    raw_off: off,
                    kind: LineSpliceKind::InlayHint {
                        hint_index: h.hint_index,
                        kind: h.kind,
                    },
                    rendered: Cow::Borrowed(h.rendered.as_ref()),
                    before_caret_preedit_start: false,
                    before_caret: false,
                });
            }
            for (_, h) in group
                .iter()
                .filter(|(_, h)| h.kind == InlayHintKind::Parameter)
            {
                out.push(LineVirtualSplice {
                    raw_off: off,
                    kind: LineSpliceKind::InlayHint {
                        hint_index: h.hint_index,
                        kind: h.kind,
                    },
                    rendered: Cow::Borrowed(h.rendered.as_ref()),
                    before_caret_preedit_start: false,
                    before_caret: false,
                });
            }
        } else {
            // Only `Parameter` hints (and/or IME preedit): caret sits AFTER `param: ` hints.
            for (_, h) in group {
                out.push(LineVirtualSplice {
                    raw_off: off,
                    kind: LineSpliceKind::InlayHint {
                        hint_index: h.hint_index,
                        kind: h.kind,
                    },
                    rendered: Cow::Borrowed(h.rendered.as_ref()),
                    before_caret_preedit_start: true,
                    before_caret: true,
                });
            }
            if let Some(pre) = pre_here {
                out.push(LineVirtualSplice {
                    raw_off: off,
                    kind: LineSpliceKind::Preedit,
                    rendered: Cow::Borrowed(pre),
                    before_caret_preedit_start: false,
                    before_caret: true,
                });
            }
        }
    }

    out
}

#[inline]
pub(super) fn splice_precedes(
    sp: &LineVirtualSplice<'_>,
    clamped_raw_off: usize,
    affinity: ByteAffinity,
) -> bool {
    if sp.raw_off < clamped_raw_off {
        return true;
    }
    if sp.raw_off > clamped_raw_off {
        return false;
    }
    match affinity {
        ByteAffinity::BeforeAll => false,
        ByteAffinity::CaretBeforePreedit => sp.before_caret_preedit_start,
        ByteAffinity::Caret => sp.before_caret,
        ByteAffinity::AfterAll => true,
    }
}

fn estimate_splice_pixel_width(sp: &LineVirtualSplice<'_>, cell_w: f32, wide_w: f32) -> f32 {
    match sp.kind {
        LineSpliceKind::InlayHint { .. } => {
            estimate_inlay_hint_pixel_width(sp.rendered.as_ref(), cell_w, wide_w)
        }
        LineSpliceKind::Preedit => estimate_text_pixel_width(sp.rendered.as_ref(), cell_w, wide_w),
    }
}

// ---------------------------------------------------------------------------
// Monospace Cell Width Calibration
// ---------------------------------------------------------------------------

#[allow(clippy::type_complexity)]
pub(super) fn calibrate_code_cell_width(
    asset_server: Option<Res<AssetServer>>,
    q_probe: Query<(&TextLayoutInfo, &ComputedNode), With<CodeEditorMetricProbe>>,
    mut q_wide_probe: Query<
        (Entity, &TextLayoutInfo, &ComputedNode, &mut TextFont),
        With<CodeEditorWideMetricProbe>,
    >,
    q_changed_lines: Query<(), (With<CodeEditorLineText>, Changed<TextLayoutInfo>)>,
    q_line_layouts: Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    mut state: ResMut<ScriptEditorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok((info, computed)) = q_probe.single()
        && info.size.x > 1.0
    {
        let inv_scale = computed.inverse_scale_factor();
        let measured = (info.size.x * inv_scale) / 20.0;
        if (4.0..=16.0).contains(&measured) && (measured - state.cell_width).abs() > 0.02 {
            state.cell_width = measured;
            state.content_dirty = true;
            state.overlay_dirty = true;
            state.completion_dirty = true;
            redraw.write(RequestRedraw);
        }
    }
    if let Ok((probe_ent, info, computed, mut text_font)) = q_wide_probe.single_mut() {
        let mut font_just_synced = false;
        if state.viewport_pool.synced_wide_probe != Some(probe_ent) {
            if let Some(ref server) = asset_server {
                let (code_font, _) = state.viewport_pool.ensure_fonts(server);
                text_font.font = code_font;
                state.viewport_pool.synced_wide_probe = Some(probe_ent);
                font_just_synced = true;
            } else if let Some(code_font) = state.viewport_pool.cached_code_font.clone() {
                text_font.font = code_font;
                state.viewport_pool.synced_wide_probe = Some(probe_ent);
                font_just_synced = true;
            }
        }
        let probe_ready = cfg!(target_arch = "wasm32")
            || (!font_just_synced && state.viewport_pool.synced_wide_probe == Some(probe_ent))
            || (asset_server.is_none() && state.viewport_pool.cached_code_font.is_none());
        if probe_ready && info.size.x > 1.0 {
            let inv_scale = computed.inverse_scale_factor();
            let measured = (info.size.x * inv_scale) / WIDE_METRIC_PROBE_CHARS;
            if (8.0..=26.0).contains(&measured) && (measured - state.wide_cell_width).abs() > 0.02
            {
                state.wide_cell_width = measured;
                state.content_dirty = true;
                state.overlay_dirty = true;
                state.completion_dirty = true;
                redraw.write(RequestRedraw);
            }
        }
    }
    // Whenever Bevy's TextPipeline finishes shaping any visible code line (after typing,
    // scrolling, font load, wrap-width resize, or DPI change), reconcile exact wrapped sub-row
    // counts and re-sync caret/selection/highlights to exact Parley glyph advances.
    if !q_changed_lines.is_empty() {
        if state.word_wrap
            && let Some(active_path) = state.active_file.clone()
        {
            let state_ref = &mut *state;
            let pool = &state_ref.viewport_pool;
            let mut wrap_changed = false;
            if let Some(entry) = state_ref.buffers.get_mut(&active_path)
                && entry.is_wrapped()
            {
                let expected_wrap_w_q = entry.wrap_cache_key.wrap_w_q;
                for row in &pool.rows {
                    if row.line_idx >= entry.wrap_line_rows.len()
                        || !row.wrapped
                        || (row.wrap_width_px.max(1.0) * 10.0).round() as u32 != expected_wrap_w_q
                    {
                        continue;
                    }
                    let Ok((computed, info)) = q_line_layouts.get(row.line_root) else {
                        continue;
                    };
                    if info.scale_factor <= 0.001 {
                        continue;
                    }
                    let line_r = entry.buffer.line_range(row.line_idx);
                    let line_text = &entry.buffer.text()[line_r];
                    let pre = active_line_preedit(entry, row.line_idx);
                    let expected_len = {
                        let line_hints = collect_line_inlay_hints(entry, row.line_idx);
                        expected_rendered_line_len(line_text, pre, &line_hints)
                    };
                    let actual_rows = if expected_len == 0 {
                        1u16
                    } else if computed
                        .buffer()
                        .lines()
                        .last()
                        .is_some_and(|l| l.text_range().end == expected_len)
                    {
                        computed.buffer().lines().count().clamp(1, 4096) as u16
                    } else {
                        continue;
                    };
                    if entry.record_exact_wrapped_rows(row.line_idx, actual_rows) {
                        wrap_changed = true;
                    }
                }
                if wrap_changed {
                    entry.rebuild_wrap_prefix();
                }
            }
            if wrap_changed {
                state.content_dirty = true;
            }
        }
        state.overlay_dirty = true;
        if state.completion.open {
            state.completion_dirty = true;
        }
        redraw.write(RequestRedraw);
    }
}

// ---------------------------------------------------------------------------
// Exact Parley Glyph Layout Measurement & Hit-Testing
// ---------------------------------------------------------------------------

pub(super) fn count_tabs(s: &str) -> usize {
    s.bytes().filter(|&b| b == b'\t').count()
}

pub(super) fn active_line_preedit(entry: &OpenCodeBuffer, line_idx: usize) -> Option<(usize, &str)> {
    let pre = entry.buffer.preedit.as_deref()?;
    let (active_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    if active_line != line_idx {
        return None;
    }
    let line_r = entry.buffer.line_range(line_idx);
    let cursor = entry.buffer.cursor;
    (cursor >= line_r.start && cursor <= line_r.end).then_some((cursor - line_r.start, pre))
}

pub(super) fn expected_rendered_line_len(
    line_text: &str,
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
) -> usize {
    let hints_len: usize = line_hints.iter().map(|h| h.rendered.len()).sum();
    line_text.len()
        + 3 * count_tabs(line_text)
        + preedit_rel.map_or(0, |(_, p)| p.len())
        + hints_len
}

/// Maps a raw UTF-8 byte offset relative to `line_text` into the rendered byte offset
/// (where `\t` is expanded to 4 spaces and visible inlay hints + optional IME `preedit`
/// are spliced in at their exact line-relative byte offsets according to `affinity`).
pub(super) fn raw_byte_to_rendered_byte(
    line_text: &str,
    raw_rel_byte: usize,
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
    affinity: ByteAffinity,
) -> usize {
    let clamped = clamp_to_char_boundary(line_text, raw_rel_byte);
    let mut rendered = clamped + 3 * count_tabs(&line_text[..clamped]);
    if line_hints.is_empty() {
        if let Some((pre_off, pre)) = preedit_rel
            && !pre.is_empty()
        {
            let pre_clamped = clamp_to_char_boundary(line_text, pre_off);
            let include_pre = clamped > pre_clamped
                || (clamped == pre_clamped
                    && matches!(affinity, ByteAffinity::Caret | ByteAffinity::AfterAll));
            if include_pre {
                rendered += pre.len();
            }
        }
        return rendered;
    }
    let splices = build_line_virtual_splices(line_text, preedit_rel, line_hints);
    for sp in &splices {
        if splice_precedes(sp, clamped, affinity) {
            rendered += sp.rendered.len();
        } else if sp.raw_off > clamped {
            break;
        }
    }
    rendered
}

/// Maps a rendered byte offset (after `\t` -> `"    "` expansion, inlay hints, and optional
/// IME preedit) back to a valid UTF-8 character boundary byte offset in `line_text`.
/// Clicking anywhere inside a virtual inlay hint or IME preedit snaps cleanly to its `raw_off`.
pub(super) fn rendered_byte_to_raw_byte(
    line_text: &str,
    rendered_byte: usize,
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
) -> usize {
    let splices = build_line_virtual_splices(line_text, preedit_rel, line_hints);
    let mut acc = 0usize;
    let mut splice_idx = 0usize;

    for (raw_idx, ch) in line_text.char_indices() {
        while splice_idx < splices.len() && splices[splice_idx].raw_off <= raw_idx {
            let sp = &splices[splice_idx];
            let sp_len = sp.rendered.len();
            if rendered_byte < acc + sp_len {
                return sp.raw_off;
            }
            acc += sp_len;
            splice_idx += 1;
        }
        let adv = if ch == '\t' { 4 } else { ch.len_utf8() };
        if rendered_byte < acc + adv {
            if ch == '\t' {
                return if rendered_byte < acc + 2 {
                    raw_idx
                } else {
                    raw_idx + 1
                };
            }
            return raw_idx;
        }
        acc += adv;
    }

    while splice_idx < splices.len() {
        let sp = &splices[splice_idx];
        let sp_len = sp.rendered.len();
        if rendered_byte < acc + sp_len {
            return sp.raw_off;
        }
        acc += sp_len;
        splice_idx += 1;
    }

    line_text.len()
}

/// If `rendered_byte` falls strictly inside a rendered inlay hint span on `line_text`,
/// returns `Some((hint_index, hint_rendered_start_byte))`.
pub(super) fn rendered_byte_inlay_hint_span(
    line_text: &str,
    rendered_byte: usize,
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
) -> Option<(usize, usize)> {
    if line_hints.is_empty() {
        return None;
    }
    let splices = build_line_virtual_splices(line_text, preedit_rel, line_hints);
    let mut acc = 0usize;
    let mut splice_idx = 0usize;

    for (raw_idx, ch) in line_text.char_indices() {
        while splice_idx < splices.len() && splices[splice_idx].raw_off <= raw_idx {
            let sp = &splices[splice_idx];
            let sp_len = sp.rendered.len();
            if rendered_byte < acc + sp_len {
                return match sp.kind {
                    LineSpliceKind::InlayHint { hint_index, .. } => Some((hint_index, acc)),
                    LineSpliceKind::Preedit => None,
                };
            }
            acc += sp_len;
            splice_idx += 1;
        }
        let adv = if ch == '\t' { 4 } else { ch.len_utf8() };
        if rendered_byte < acc + adv {
            return None;
        }
        acc += adv;
    }

    while splice_idx < splices.len() {
        let sp = &splices[splice_idx];
        let sp_len = sp.rendered.len();
        if rendered_byte < acc + sp_len {
            return match sp.kind {
                LineSpliceKind::InlayHint { hint_index, .. } => Some((hint_index, acc)),
                LineSpliceKind::Preedit => None,
            };
        }
        acc += sp_len;
        splice_idx += 1;
    }

    None
}

pub(super) fn find_pooled_line_root(pool: &CodeViewportPool, line_idx: usize) -> Option<Entity> {
    pool.rows
        .binary_search_by_key(&line_idx, |r| r.line_idx)
        .ok()
        .map(|i| pool.rows[i].line_root)
}

/// Measures the exact `(x_logical, sub_row)` of `rendered_byte` across one or more Parley
/// visual sub-rows on `line_root`. Returns `None` if the layout is stale or not yet shaped.
pub(super) fn measure_rendered_byte_pos(
    computed: &ComputedTextBlock,
    info: &TextLayoutInfo,
    rendered_byte: usize,
    expected_rendered_len: usize,
) -> Option<(f32, usize)> {
    if expected_rendered_len == 0 {
        return Some((0.0, 0));
    }
    let scale = info.scale_factor;
    if scale <= 0.001 {
        return None;
    }
    let line_count = computed.buffer().lines().count();
    if line_count == 0 {
        return None;
    }
    let last_line = computed.buffer().lines().last()?;
    if last_line.text_range().end != expected_rendered_len {
        return None;
    }
    let last_idx = line_count - 1;
    for (sub_row, line) in computed.buffer().lines().enumerate() {
        if rendered_byte < line.text_range().end || sub_row == last_idx {
            let mut x = line.metrics().offset;
            if rendered_byte <= line.text_range().start {
                return Some((x / scale, sub_row));
            }
            for run in line.runs() {
                for cluster in run.visual_clusters() {
                    let r = cluster.text_range();
                    let adv = cluster.advance();
                    if rendered_byte <= r.start {
                        return Some((x / scale, sub_row));
                    }
                    if rendered_byte < r.end {
                        let frac =
                            (rendered_byte - r.start) as f32 / (r.end - r.start).max(1) as f32;
                        return Some(((x + adv * frac) / scale, sub_row));
                    }
                    x += adv;
                }
            }
            return Some((x / scale, sub_row));
        }
    }
    Some((0.0, 0))
}

/// Measures the right-edge logical X of a specific visual `sub_row` on `line_idx`.
pub(super) fn measure_subrow_end_x(
    line_idx: usize,
    sub_row: usize,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
    wrap_w: f32,
) -> f32 {
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r];
    let preedit_rel = active_line_preedit(entry, line_idx);
    let line_hints = collect_line_inlay_hints(entry, line_idx);
    let expected_len = expected_rendered_line_len(line_text, preedit_rel, &line_hints);
    if expected_len == 0 {
        return 0.0;
    }
    if let Some(line_root) = find_pooled_line_root(pool, line_idx)
        && let Ok((computed, info)) = q_line_layouts.get(line_root)
        && info.scale_factor > 0.001
        && computed
            .buffer()
            .lines()
            .last()
            .is_some_and(|l| l.text_range().end == expected_len)
        && let Some(pl) = computed
            .buffer()
            .lines()
            .nth(sub_row)
            .or_else(|| computed.buffer().lines().last())
    {
        let mut x = pl.metrics().offset;
        for run in pl.runs() {
            for cluster in run.visual_clusters() {
                x += cluster.advance();
            }
        }
        return x / info.scale_factor;
    }
    if entry.is_wrapped() && sub_row + 1 < entry.line_visual_rows(line_idx) {
        wrap_w
    } else {
        let wide_w = entry.effective_wide_width();
        estimate_line_pixel_width(
            line_text,
            preedit_rel.map(|(_, p)| p),
            &line_hints,
            cell_width,
            wide_w,
        )
    }
}

/// Measures `(x_logical, sub_row, used_exact_parley)` of `raw_rel_byte` on `line_idx`.
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_line_byte_pos(
    line_idx: usize,
    raw_rel_byte: usize,
    affinity: ByteAffinity,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> (f32, usize, bool) {
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r.clone()];
    let clamped = clamp_to_char_boundary(line_text, raw_rel_byte);
    let preedit_rel = active_line_preedit(entry, line_idx);
    let line_hints = collect_line_inlay_hints(entry, line_idx);
    let expected_len = expected_rendered_line_len(line_text, preedit_rel, &line_hints);
    if expected_len == 0 {
        return (0.0, 0, true);
    }
    let rendered_byte =
        raw_byte_to_rendered_byte(line_text, clamped, preedit_rel, &line_hints, affinity);
    if let Some(line_root) = find_pooled_line_root(pool, line_idx)
        && let Ok((computed, info)) = q_line_layouts.get(line_root)
        && let Some((x, sub_row)) =
            measure_rendered_byte_pos(computed, info, rendered_byte, expected_len)
    {
        return (x, sub_row, true);
    }
    // Fallback when line is off-screen or awaiting its first TextPipeline shaping pass.
    let wide_w = entry.effective_wide_width();
    let mut px_x = estimate_text_pixel_width(&line_text[..clamped], cell_width, wide_w);
    let splices = build_line_virtual_splices(line_text, preedit_rel, &line_hints);
    for sp in &splices {
        if splice_precedes(sp, clamped, affinity) {
            px_x += estimate_splice_pixel_width(sp, cell_width, wide_w);
        } else if sp.raw_off > clamped {
            break;
        }
    }
    if entry.is_wrapped() {
        let eff_wrap_w = (entry.wrap_cache_key.wrap_w_q as f32 / 10.0)
            .max(60.0)
            .max(cell_width.max(4.0) * 6.0);
        let max_sr = entry.line_visual_rows(line_idx).saturating_sub(1);
        let sr = if px_x <= 0.0 {
            0
        } else {
            ((px_x / eff_wrap_w).floor() as usize).min(max_sr)
        };
        let rem = (px_x - sr as f32 * eff_wrap_w).max(0.0);
        (rem, sr, false)
    } else {
        (px_x, 0, false)
    }
}

/// Hit-tests `(doc_x, sub_row)` against the exact Parley cluster geometry of `line_idx`.
pub(super) fn hit_test_line_xy(
    line_idx: usize,
    doc_x: f32,
    sub_row: usize,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> usize {
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r.clone()];
    let preedit_rel = active_line_preedit(entry, line_idx);
    let line_hints = collect_line_inlay_hints(entry, line_idx);
    let expected_len = expected_rendered_line_len(line_text, preedit_rel, &line_hints);
    if expected_len == 0 {
        return line_r.start;
    }

    if let Some(line_root) = find_pooled_line_root(pool, line_idx)
        && let Ok((computed, info)) = q_line_layouts.get(line_root)
        && info.scale_factor > 0.001
        && computed
            .buffer()
            .lines()
            .last()
            .is_some_and(|l| l.text_range().end == expected_len)
        && let Some(line) = computed
            .buffer()
            .lines()
            .nth(sub_row)
            .or_else(|| computed.buffer().lines().last())
    {
        let scale = info.scale_factor;
        let target_phys = doc_x * scale;
        let mut x = line.metrics().offset;
        if target_phys <= x {
            let raw_start = rendered_byte_to_raw_byte(
                line_text,
                line.text_range().start,
                preedit_rel,
                &line_hints,
            );
            return line_r.start + raw_start;
        }
        let mut last_rendered_end = line.text_range().start;
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let r = cluster.text_range();
                last_rendered_end = r.end;
                let adv = cluster.advance();
                if target_phys < x + adv {
                    let frac = ((target_phys - x) / adv.max(0.001)).clamp(0.0, 1.0);
                    let raw_start =
                        rendered_byte_to_raw_byte(line_text, r.start, preedit_rel, &line_hints);
                    let raw_end =
                        rendered_byte_to_raw_byte(line_text, r.end, preedit_rel, &line_hints);
                    if raw_end <= raw_start {
                        return line_r.start + raw_start;
                    }
                    let slice = &line_text[raw_start..raw_end];
                    let char_count = slice.chars().count();
                    if char_count <= 1 {
                        let chosen = if frac < 0.5 { raw_start } else { raw_end };
                        return line_r.start + chosen;
                    }
                    let target_char = (frac * char_count as f32).round() as usize;
                    let rel = slice
                        .char_indices()
                        .nth(target_char)
                        .map_or(slice.len(), |(i, _)| i);
                    return line_r.start + raw_start + rel;
                }
                x += adv;
            }
        }
        // When clicking past the right end of a non-final wrapped sub-row, place cursor before
        // the line-break character so it stays on `sub_row` rather than jumping to `sub_row + 1`.
        let total_sub_rows = computed.buffer().lines().count();
        if sub_row + 1 < total_sub_rows && last_rendered_end > line.text_range().start {
            let raw_end =
                rendered_byte_to_raw_byte(line_text, last_rendered_end, preedit_rel, &line_hints);
            let prev_char = line_text[..raw_end]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            return line_r.start + prev_char;
        }
        let raw_end = rendered_byte_to_raw_byte(
            line_text,
            line.text_range().end,
            preedit_rel,
            &line_hints,
        );
        return line_r.start + raw_end;
    }

    let wide_w = entry.effective_wide_width();
    let base_px = if entry.is_wrapped() {
        let eff_wrap_w = (entry.wrap_cache_key.wrap_w_q as f32 / 10.0)
            .max(60.0)
            .max(cell_width.max(4.0) * 6.0);
        sub_row as f32 * eff_wrap_w
    } else {
        0.0
    };
    let target_px = base_px + doc_x.max(0.0);
    let narrow_w = cell_width.max(1.0);
    let splices = build_line_virtual_splices(line_text, preedit_rel, &line_hints);
    let mut splice_idx = 0usize;
    let mut acc_px = 0.0f32;
    for (raw_idx, ch) in line_text.char_indices() {
        while splice_idx < splices.len() && splices[splice_idx].raw_off <= raw_idx {
            let sp = &splices[splice_idx];
            let sp_w = estimate_splice_pixel_width(sp, narrow_w, wide_w);
            if target_px < acc_px + sp_w {
                return line_r.start + sp.raw_off;
            }
            acc_px += sp_w;
            splice_idx += 1;
        }
        let adv = if ch == '\t' {
            4.0 * narrow_w
        } else if char_visual_width(ch, 0.0) > 1.5 {
            wide_w
        } else {
            narrow_w
        };
        if target_px < acc_px + adv * 0.5 {
            return line_r.start + raw_idx;
        }
        acc_px += adv;
    }
    while splice_idx < splices.len() {
        let sp = &splices[splice_idx];
        let sp_w = estimate_splice_pixel_width(sp, narrow_w, wide_w);
        if target_px < acc_px + sp_w {
            return line_r.start + sp.raw_off;
        }
        acc_px += sp_w;
        splice_idx += 1;
    }
    line_r.end
}

/// Hit-tests whether `(doc_x, sub_row)` on `line_idx` lies directly over a rendered inlay hint span.
pub(super) fn hit_test_inlay_hint_xy(
    line_idx: usize,
    doc_x: f32,
    sub_row: usize,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> Option<HoveredInlayHint> {
    if doc_x < 0.0 || line_idx >= entry.buffer.line_count() {
        return None;
    }
    let line_hints = collect_line_inlay_hints(entry, line_idx);
    if line_hints.is_empty() {
        return None;
    }
    let line_r = entry.buffer.line_range(line_idx);
    let line_text = &entry.buffer.text()[line_r];
    let preedit_rel = active_line_preedit(entry, line_idx);
    let expected_len = expected_rendered_line_len(line_text, preedit_rel, &line_hints);
    if expected_len == 0 {
        return None;
    }

    if let Some(line_root) = find_pooled_line_root(pool, line_idx)
        && let Ok((computed, info)) = q_line_layouts.get(line_root)
        && info.scale_factor > 0.001
        && computed
            .buffer()
            .lines()
            .last()
            .is_some_and(|l| l.text_range().end == expected_len)
    {
        let line = computed.buffer().lines().nth(sub_row)?;
        let scale = info.scale_factor;
        let target_phys = doc_x * scale;
        let mut x = line.metrics().offset;
        if target_phys < x {
            return None;
        }
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let r = cluster.text_range();
                let adv = cluster.advance();
                if target_phys >= x && target_phys < x + adv {
                    let (hint_index, hint_rendered_start) = rendered_byte_inlay_hint_span(
                        line_text,
                        r.start,
                        preedit_rel,
                        &line_hints,
                    )?;
                    let hint = entry.inlay_hints.get(hint_index)?.clone();
                    let (hint_doc_x, hint_sr) =
                        measure_rendered_byte_pos(computed, info, hint_rendered_start, expected_len)
                            .unwrap_or((x / scale, sub_row));
                    return Some(HoveredInlayHint {
                        hint_index,
                        hint,
                        doc_x: if hint_sr == sub_row {
                            hint_doc_x
                        } else {
                            x / scale
                        },
                        line: line_idx,
                        sub_row,
                    });
                }
                x += adv;
            }
        }
        return None;
    }

    // Fallback geometric hit-test when Parley layout is not yet shaped (e.g. headless ECS tests).
    let wide_w = entry.effective_wide_width();
    let eff_wrap_w = (entry.wrap_cache_key.wrap_w_q as f32 / 10.0)
        .max(60.0)
        .max(cell_width.max(4.0) * 6.0);
    let base_px = if entry.is_wrapped() {
        sub_row as f32 * eff_wrap_w
    } else {
        0.0
    };
    let target_px = base_px + doc_x;
    let narrow_w = cell_width.max(1.0);
    let splices = build_line_virtual_splices(line_text, preedit_rel, &line_hints);
    let mut splice_idx = 0usize;
    let mut acc_px = 0.0f32;

    let check_splice = |sp: &LineVirtualSplice<'_>, start_px: f32, sp_w: f32| -> Option<HoveredInlayHint> {
        if target_px >= start_px && target_px < start_px + sp_w {
            if let LineSpliceKind::InlayHint { hint_index, .. } = sp.kind {
                let hint = entry.inlay_hints.get(hint_index)?.clone();
                let hint_doc_x = if entry.is_wrapped() {
                    (start_px - base_px).max(0.0)
                } else {
                    start_px
                };
                return Some(HoveredInlayHint {
                    hint_index,
                    hint,
                    doc_x: hint_doc_x,
                    line: line_idx,
                    sub_row,
                });
            }
        }
        None
    };

    for (raw_idx, ch) in line_text.char_indices() {
        while splice_idx < splices.len() && splices[splice_idx].raw_off <= raw_idx {
            let sp = &splices[splice_idx];
            let sp_w = estimate_splice_pixel_width(sp, narrow_w, wide_w);
            if target_px < acc_px + sp_w {
                return check_splice(sp, acc_px, sp_w);
            }
            acc_px += sp_w;
            splice_idx += 1;
        }
        let adv = if ch == '\t' {
            4.0 * narrow_w
        } else if char_visual_width(ch, 0.0) > 1.5 {
            wide_w
        } else {
            narrow_w
        };
        if target_px < acc_px + adv {
            return None;
        }
        acc_px += adv;
    }

    while splice_idx < splices.len() {
        let sp = &splices[splice_idx];
        let sp_w = estimate_splice_pixel_width(sp, narrow_w, wide_w);
        if target_px < acc_px + sp_w {
            return check_splice(sp, acc_px, sp_w);
        }
        acc_px += sp_w;
        splice_idx += 1;
    }

    None
}

pub(super) fn hit_test_inlay_hint_at_pointer(
    pointer_logical: Vec2,
    viewport_computed: &ComputedNode,
    viewport_tf: &UiGlobalTransform,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> Option<HoveredInlayHint> {
    let inv = viewport_computed.inverse_scale_factor();
    let (_, _, center_phys) = viewport_tf.to_scale_angle_translation();
    let half_phys = viewport_computed.size() * 0.5;
    let top_left = Vec2::new(
        (center_phys.x - half_phys.x) * inv,
        (center_phys.y - half_phys.y) * inv,
    );
    let local = pointer_logical - top_left;
    let doc_x = local.x - CODE_PAD_X + entry.scroll_x;
    let doc_y = local.y - CODE_PAD_Y + entry.scroll_y;
    if doc_x < 0.0 || doc_y < 0.0 {
        return None;
    }
    let (line, sub_row) = entry.doc_y_to_line_and_subrow(doc_y);
    hit_test_inlay_hint_xy(line, doc_x, sub_row, entry, pool, q_line_layouts, cell_width)
}

pub(super) fn pointer_to_code_offset(
    pointer_logical: Vec2,
    viewport_computed: &ComputedNode,
    viewport_tf: &UiGlobalTransform,
    entry: &OpenCodeBuffer,
    pool: &CodeViewportPool,
    q_line_layouts: &Query<(&ComputedTextBlock, &TextLayoutInfo), With<CodeEditorLineText>>,
    cell_width: f32,
) -> usize {
    let inv = viewport_computed.inverse_scale_factor();
    let (_, _, center_phys) = viewport_tf.to_scale_angle_translation();
    let half_phys = viewport_computed.size() * 0.5;
    let top_left = Vec2::new(
        (center_phys.x - half_phys.x) * inv,
        (center_phys.y - half_phys.y) * inv,
    );
    let local = pointer_logical - top_left;
    let doc_x = local.x - CODE_PAD_X + entry.scroll_x;
    let doc_y = local.y - CODE_PAD_Y + entry.scroll_y;
    let (line, sub_row) = entry.doc_y_to_line_and_subrow(doc_y);
    hit_test_line_xy(line, doc_x, sub_row, entry, pool, q_line_layouts, cell_width)
}
