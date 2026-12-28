use super::components::{
    CodeEditorContentLayer, CodeEditorGutterLayer, CodeEditorLineText, CodeEditorTextViewport,
};
use super::explorer::active_palette;
use super::overlays::selection_gutter_line_range;
use super::pointer_input::compute_horizontal_scroll_metrics;
use super::state::{OpenCodeBuffer, PooledCodeRow, ScriptEditorState};
use super::text_layout::{
    LineInlayHint, LineSpliceKind, build_line_virtual_splices, collect_line_inlay_hints,
};
use super::{
    CODE_FONT_SIZE, CODE_GUTTER_WIDTH, CODE_INLAY_FONT_SIZE, CODE_LINE_HEIGHT, CODE_PAD_X,
    CODE_PAD_Y, VISIBLE_OVERSCAN_LINES,
};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::code_buffer::{
    LineHighlightSegment, clamp_to_char_boundary, slice_highlights_for_line,
};
use crate::theme::{ThemeManager, colors};
use bevy::feathers::constants::fonts;
use bevy::prelude::{
    AlignItems, AssetServer, BackgroundColor, BorderRadius, Children, Color, Commands,
    CommandsSceneExt, ComputedNode, Display, Entity, FlexDirection, FontSize, Justify,
    JustifyContent, LineBreak, MessageWriter, Node, Pickable, PositionType, Query, Res, ResMut,
    Text, TextColor, TextFont, TextLayout, TextSpan, UiRect, Val, Vec2, With, bsn, default, px,
};
use bevy::text::{FontSource, FontSourceTemplate, LineHeight};
use bevy::window::RequestRedraw;
use hiraku_lsp::{HighlightKind, HighlightToken, InlayHintKind, Severity, highlight_range};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Virtualized Syntax-Highlighted Code & Gutter Renderer
// ---------------------------------------------------------------------------

pub(super) fn highlight_color(kind: HighlightKind) -> Color {
    match kind {
        HighlightKind::Plain => colors::SYN_PLAIN,
        HighlightKind::Keyword => colors::SYN_KEYWORD,
        HighlightKind::Type => colors::SYN_TYPE,
        HighlightKind::Function => colors::SYN_FUNCTION,
        HighlightKind::Method => colors::SYN_METHOD,
        HighlightKind::Variable => colors::SYN_VARIABLE,
        HighlightKind::Property => colors::SYN_PROPERTY,
        HighlightKind::Module => colors::SYN_MODULE,
        HighlightKind::String => colors::SYN_STRING,
        HighlightKind::StringInterpolation => colors::SYN_INTERPOLATION,
        HighlightKind::Number => colors::SYN_NUMBER,
        HighlightKind::Duration => colors::SYN_DURATION,
        HighlightKind::Boolean => colors::SYN_BOOLEAN,
        HighlightKind::Comment => colors::SYN_COMMENT,
        HighlightKind::Operator => colors::SYN_OPERATOR,
        HighlightKind::Punctuation => colors::SYN_PUNCTUATION,
        HighlightKind::Error => colors::SYN_ERROR,
    }
}

pub(super) fn visible_line_window(entry: &OpenCodeBuffer, vp_height: f32) -> (usize, usize) {
    let total = entry.buffer.line_count();
    if total == 0 {
        return (0, 0);
    }
    let first_doc_y = (entry.scroll_y - CODE_PAD_Y).max(0.0);
    let end_doc_y = first_doc_y + vp_height.max(CODE_LINE_HEIGHT);
    let (first_raw, _) = entry.doc_y_to_line_and_subrow(first_doc_y);
    let (end_raw, _) = entry.doc_y_to_line_and_subrow(end_doc_y);
    let first = first_raw.saturating_sub(VISIBLE_OVERSCAN_LINES);
    let end = (end_raw + VISIBLE_OVERSCAN_LINES + 2).min(total);
    (first, end)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RenderedLineRun {
    pub(super) text: String,
    pub(super) color: Color,
    pub(super) font_size: f32,
}

pub(super) fn hash_line_content(
    line_text: &str,
    segments: &[LineHighlightSegment],
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
    inlay_type_fg: Color,
    inlay_param_fg: Color,
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut hasher = foldhash::fast::FixedState::with_seed(0).build_hasher();
    line_text.hash(&mut hasher);
    segments.len().hash(&mut hasher);
    for seg in segments {
        seg.start.hash(&mut hasher);
        seg.end.hash(&mut hasher);
        (seg.kind as u8).hash(&mut hasher);
    }
    preedit_rel.hash(&mut hasher);
    line_hints.len().hash(&mut hasher);
    for h in line_hints {
        h.rel_off.hash(&mut hasher);
        (h.kind as u8).hash(&mut hasher);
        h.rendered.as_ref().hash(&mut hasher);
    }
    if !line_hints.is_empty() {
        let t = inlay_type_fg.to_srgba();
        let p = inlay_param_fg.to_srgba();
        [
            t.red.to_bits(),
            t.green.to_bits(),
            t.blue.to_bits(),
            t.alpha.to_bits(),
            p.red.to_bits(),
            p.green.to_bits(),
            p.blue.to_bits(),
            p.alpha.to_bits(),
        ]
        .hash(&mut hasher);
    }
    hasher.finish()
}

/// Builds the exact sequence of `TextSpan` runs for `line_text`, splicing visible inlay hints
/// (`CODE_INLAY_FONT_SIZE`) and active IME `preedit` (`CODE_FONT_SIZE`) at their exact UTF-8
/// offsets in lockstep with `expected_rendered_line_len`.
pub(super) fn build_rendered_line_runs(
    line_text: &str,
    segments: &[LineHighlightSegment],
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
    inlay_type_fg: Color,
    inlay_param_fg: Color,
) -> Vec<RenderedLineRun> {
    let splices = build_line_virtual_splices(line_text, preedit_rel, line_hints);
    let mut runs = Vec::with_capacity(segments.len() + splices.len() + 2);
    let mut splice_idx = 0usize;
    let mut raw_cursor = 0usize;

    let push_splice = |sp: &super::text_layout::LineVirtualSplice<'_>, out: &mut Vec<RenderedLineRun>| {
        let (color, font_size) = match sp.kind {
            LineSpliceKind::InlayHint {
                kind: InlayHintKind::Type,
                ..
            } => (inlay_type_fg, CODE_INLAY_FONT_SIZE),
            LineSpliceKind::InlayHint {
                kind: InlayHintKind::Parameter,
                ..
            } => (inlay_param_fg, CODE_INLAY_FONT_SIZE),
            LineSpliceKind::Preedit => (colors::SYN_INTERPOLATION, CODE_FONT_SIZE),
        };
        out.push(RenderedLineRun {
            text: sp.rendered.to_string(),
            color,
            font_size,
        });
    };

    while splice_idx < splices.len() && splices[splice_idx].raw_off == 0 {
        push_splice(&splices[splice_idx], &mut runs);
        splice_idx += 1;
    }

    let advance_to = |target_end: usize,
                      color: Color,
                      raw_cursor: &mut usize,
                      splice_idx: &mut usize,
                      runs: &mut Vec<RenderedLineRun>| {
        while *splice_idx < splices.len() && splices[*splice_idx].raw_off < target_end {
            let sp = &splices[*splice_idx];
            if sp.raw_off > *raw_cursor {
                runs.push(RenderedLineRun {
                    text: expand_tabs(&line_text[*raw_cursor..sp.raw_off]),
                    color,
                    font_size: CODE_FONT_SIZE,
                });
                *raw_cursor = sp.raw_off;
            }
            push_splice(sp, runs);
            *splice_idx += 1;
        }
        if target_end > *raw_cursor {
            runs.push(RenderedLineRun {
                text: expand_tabs(&line_text[*raw_cursor..target_end]),
                color,
                font_size: CODE_FONT_SIZE,
            });
            *raw_cursor = target_end;
        }
        while *splice_idx < splices.len() && splices[*splice_idx].raw_off == *raw_cursor {
            push_splice(&splices[*splice_idx], runs);
            *splice_idx += 1;
        }
    };

    for seg in segments {
        let s = clamp_to_char_boundary(line_text, seg.start).max(raw_cursor);
        let e = clamp_to_char_boundary(line_text, seg.end).max(s);
        if s > raw_cursor {
            advance_to(
                s,
                colors::SYN_PLAIN,
                &mut raw_cursor,
                &mut splice_idx,
                &mut runs,
            );
        }
        if e > raw_cursor {
            advance_to(
                e,
                highlight_color(seg.kind),
                &mut raw_cursor,
                &mut splice_idx,
                &mut runs,
            );
        }
    }
    if raw_cursor < line_text.len() {
        advance_to(
            line_text.len(),
            colors::SYN_PLAIN,
            &mut raw_cursor,
            &mut splice_idx,
            &mut runs,
        );
    }
    while splice_idx < splices.len() {
        push_splice(&splices[splice_idx], &mut runs);
        splice_idx += 1;
    }

    runs
}

#[allow(clippy::too_many_arguments)]
pub(super) fn populate_line_spans(
    commands: &mut Commands,
    line_root: Entity,
    line_text: &str,
    segments: &[LineHighlightSegment],
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
    inlay_type_fg: Color,
    inlay_param_fg: Color,
    code_font_source: &FontSource,
) {
    // Re-insert `Text::new("")` alongside `despawn_children()` so `Changed<Text>` always fires
    // in Bevy's `measure_text_system` — even when all `TextSpan` children are removed (which
    // removes `Children` rather than marking it changed, leaving stale ghost glyphs otherwise!).
    commands
        .entity(line_root)
        .despawn_children()
        .insert(Text::new(""));

    let runs = build_rendered_line_runs(
        line_text,
        segments,
        preedit_rel,
        line_hints,
        inlay_type_fg,
        inlay_param_fg,
    );

    for run in runs {
        let span_ent = commands
            .spawn((
                TextSpan::new(run.text),
                LineHeight::Px(CODE_LINE_HEIGHT),
                TextFont {
                    font: code_font_source.clone(),
                    font_size: FontSize::Px(run.font_size),
                    ..default()
                },
                TextColor(run.color),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(line_root).add_child(span_ent);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_code_editor_viewport(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    asset_server: Res<AssetServer>,
    theme_mgr: Option<Res<ThemeManager>>,
    mut state: ResMut<ScriptEditorState>,
    q_vp: Query<&ComputedNode, With<CodeEditorTextViewport>>,
    q_gutter: Query<Entity, With<CodeEditorGutterLayer>>,
    q_content: Query<Entity, With<CodeEditorContentLayer>>,
    mut q_nodes: Query<&mut Node>,
    mut q_texts: Query<(&mut Text, &mut TextColor)>,
    mut q_bgs: Query<&mut BackgroundColor>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *workspace_tab != WorkbenchWorkspaceTab::Script {
        return;
    }
    let Ok(gutter_ent) = q_gutter.single() else {
        return;
    };
    let Ok(content_ent) = q_content.single() else {
        return;
    };
    let (vp_w, vp_h) = q_vp
        .single()
        .map(|c| {
            let inv = c.inverse_scale_factor();
            (c.size().x * inv, c.size().y * inv)
        })
        .unwrap_or((600.0, 600.0));
    let cur_vp = Vec2::new(vp_w, vp_h);
    let vp_resized = (cur_vp - state.last_viewport_size).abs().max_element() > 0.5;
    if vp_resized {
        state.last_viewport_size = cur_vp;
        state.content_dirty = true;
        state.overlay_dirty = true;
    }
    let word_wrap = state.word_wrap;
    let wrap_w = (vp_w - CODE_PAD_X * 2.0).max(60.0);

    // Sync soft-wrap estimates and clamp scroll_x / scroll_y whenever viewport widens or longest line shrinks.
    if let Some(active_path) = state.active_file.clone() {
        let cell_w = state.cell_width;
        let wide_w = state.wide_cell_width;
        let mut clamped = false;
        if let Some(entry) = state.buffers.get_mut(&active_path) {
            entry.sync_wrap_estimates(word_wrap, wrap_w, cell_w, wide_w);
            let max_scroll_x = if word_wrap {
                0.0
            } else {
                compute_horizontal_scroll_metrics(entry.max_visual_cols() * cell_w, vp_w).1
            };
            let max_scroll_y = (entry.total_content_height() - vp_h).max(0.0);
            if entry.scroll_x > max_scroll_x + 0.5 {
                entry.scroll_x = max_scroll_x;
                clamped = true;
            }
            if entry.scroll_y > max_scroll_y + 0.5 {
                entry.scroll_y = max_scroll_y;
                clamped = true;
            }
        }
        if clamped {
            state.content_dirty = true;
            state.overlay_dirty = true;
        }
    }

    let Some((active_path_ref, entry)) = state.active_entry() else {
        if state.content_dirty || !state.viewport_pool.rows.is_empty() {
            state.content_dirty = false;
            state.viewport_pool.last_active_file = None;
            for row in state.viewport_pool.rows.drain(..) {
                commands.entity(row.gutter_row).despawn();
                commands.entity(row.line_root).despawn();
            }
            if state.viewport_pool.placeholder.is_none() {
                let placeholder = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(24),
                            top: px(24),
                        }
                        Pickable::IGNORE
                        Children [
                            Text("Select a script or .hson file on the left to start editing.")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(content_ent).add_child(placeholder);
                state.viewport_pool.placeholder = Some(placeholder);
            }
        }
        return;
    };

    let active_path = active_path_ref.to_string();
    let range = visible_line_window(entry, vp_h);
    let scroll_snap = (entry.scroll_x, entry.scroll_y);
    let (active_line, _) = entry.buffer.offset_to_line_col(entry.buffer.cursor);
    let sel_line_range = selection_gutter_line_range(&entry.buffer, active_line);
    let file_switched = state.viewport_pool.last_active_file.as_deref() != Some(active_path.as_str());

    if !state.content_dirty
        && !file_switched
        && state.last_visible_range == range
        && state.last_active_line == active_line
        && state.last_selected_line_range == sel_line_range
        && (state.last_scroll_snapshot.0 - scroll_snap.0).abs() < 0.25
        && (state.last_scroll_snapshot.1 - scroll_snap.1).abs() < 0.25
    {
        return;
    }

    let scroll_changed = (state.last_scroll_snapshot.0 - scroll_snap.0).abs() >= 0.25
        || (state.last_scroll_snapshot.1 - scroll_snap.1).abs() >= 0.25;
    state.content_dirty = false;
    state.last_visible_range = range;
    state.last_scroll_snapshot = scroll_snap;
    state.last_active_line = active_line;
    state.last_selected_line_range = sel_line_range;
    state.viewport_pool.last_active_file = Some(active_path.clone());
    if scroll_changed || file_switched {
        state.overlay_dirty = true;
    }

    // Remove placeholder if present.
    if let Some(placeholder) = state.viewport_pool.placeholder.take() {
        commands.entity(placeholder).despawn();
    }

    // Cache FontSource handles once instead of calling `asset_server.load` every frame.
    let (code_font_source, mono_font_source) = state.viewport_pool.ensure_fonts(&asset_server);
    let palette = active_palette(theme_mgr.as_deref());
    let inlay_type_fg = palette.inlay_type_fg;
    let inlay_param_fg = palette.inlay_param_fg;

    let (first_line, end_line) = range;

    // Partition existing pooled rows into `kept` (still in visible window) vs `recyclable`.
    let existing = std::mem::take(&mut state.viewport_pool.rows);
    let mut kept_map: HashMap<usize, PooledCodeRow> = HashMap::with_capacity(existing.len());
    let mut recyclable: Vec<PooledCodeRow> = Vec::new();
    for row in existing {
        if !file_switched && row.line_idx >= first_line && row.line_idx < end_line {
            kept_map.insert(row.line_idx, row);
        } else {
            recyclable.push(row);
        }
    }

    let Some((_, entry)) = state.active_entry() else {
        for row in kept_map.into_values().chain(recyclable) {
            commands.entity(row.gutter_row).despawn();
            commands.entity(row.line_root).despawn();
        }
        return;
    };

    let scroll_x = entry.scroll_x;
    let scroll_y = entry.scroll_y;
    let preedit_str = entry.buffer.preedit.as_deref();
    let cursor_byte = entry.buffer.cursor;

    // Map per-line worst diagnostic severity only for visible lines.
    let mut line_diag_severity: HashMap<usize, Severity> = HashMap::new();
    for diag in &entry.diagnostics {
        let (d_line, _) = entry.buffer.offset_to_line_col(diag.span.start);
        if d_line < first_line || d_line >= end_line {
            continue;
        }
        line_diag_severity
            .entry(d_line)
            .and_modify(|s| {
                if diag.severity == Severity::Error {
                    *s = Severity::Error;
                }
            })
            .or_insert(diag.severity);
    }

    // Two-tier highlight source:
    // - When `lsp_synced`: reuse full-file tokens in O(log N + K_line).
    // - During rapid typing on large scripts (`!lsp_synced`): run lexer-only `highlight_range`
    //   strictly over the visible byte window (< 0.05 ms even on a 10,000-line script!).
    let local_range_tokens: Vec<HighlightToken>;
    let tokens: &[HighlightToken] = if entry.lsp_synced {
        &entry.highlights
    } else if first_line < end_line {
        let vis_start = entry.buffer.line_range(first_line).start;
        let vis_end = entry.buffer.line_range(end_line - 1).end;
        local_range_tokens = highlight_range(entry.buffer.text(), vis_start..vis_end);
        &local_range_tokens
    } else {
        &[]
    };

    let mut next_rows: Vec<PooledCodeRow> = Vec::with_capacity(end_line.saturating_sub(first_line));
    let left_px = if word_wrap {
        CODE_PAD_X
    } else {
        CODE_PAD_X - scroll_x
    };
    let desired_text_layout = if word_wrap {
        TextLayout::new(Justify::Left, LineBreak::WordOrCharacter)
    } else {
        TextLayout::no_wrap()
    };

    for line_idx in first_line..end_line {
        let top_px = entry.line_top_doc_y(line_idx) - scroll_y;
        let is_cursor_line = line_idx == active_line;
        let is_active = line_idx >= sel_line_range.0 && line_idx <= sel_line_range.1;
        let diag_sev = line_diag_severity.get(&line_idx).copied();
        let dot_color = match diag_sev {
            Some(Severity::Error) => colors::ERROR_RED,
            Some(Severity::Warning) => colors::PAUSE_AMBER,
            None => Color::NONE,
        };
        let num_color = if is_active {
            colors::TEXT_PRIMARY
        } else {
            colors::TEXT_MUTED
        };

        let line_range = entry.buffer.line_range(line_idx);
        let line_text = &entry.buffer.text()[line_range.clone()];
        let segments = slice_highlights_for_line(line_range.start, line_range.end, tokens);
        let preedit_rel = preedit_str.and_then(|p| {
            (is_cursor_line && cursor_byte >= line_range.start && cursor_byte <= line_range.end)
                .then_some((cursor_byte - line_range.start, p))
        });
        let line_hints = collect_line_inlay_hints(entry, line_idx);
        let content_hash = hash_line_content(
            line_text,
            &segments,
            preedit_rel,
            &line_hints,
            inlay_type_fg,
            inlay_param_fg,
        );

        if let Some(mut slot) = kept_map.remove(&line_idx) {
            // Existing visible row: mutate position/colors in-place, ONLY rebuild spans if line changed!
            if (slot.top_px - top_px).abs() > 0.05 {
                if let Ok(mut g_node) = q_nodes.get_mut(slot.gutter_row) {
                    g_node.top = px(top_px);
                }
                if let Ok(mut l_node) = q_nodes.get_mut(slot.line_root) {
                    l_node.top = px(top_px);
                }
                slot.top_px = top_px;
            }
            if (slot.left_px - left_px).abs() > 0.05
                || slot.wrapped != word_wrap
                || (word_wrap && (slot.wrap_width_px - wrap_w).abs() > 0.25)
            {
                if let Ok(mut l_node) = q_nodes.get_mut(slot.line_root) {
                    l_node.left = px(left_px);
                    if word_wrap {
                        l_node.width = px(wrap_w);
                        l_node.height = Val::Auto;
                    } else {
                        l_node.width = Val::Auto;
                        l_node.height = px(CODE_LINE_HEIGHT);
                    }
                }
                if slot.wrapped != word_wrap {
                    commands.entity(slot.line_root).insert(desired_text_layout);
                }
                slot.left_px = left_px;
                slot.wrapped = word_wrap;
                slot.wrap_width_px = wrap_w;
            }
            if slot.is_active != is_active {
                if let Ok((_, mut col)) = q_texts.get_mut(slot.gutter_text) {
                    col.0 = num_color;
                }
                slot.is_active = is_active;
            }
            if slot.diag_severity != diag_sev {
                if let Ok(mut bg) = q_bgs.get_mut(slot.gutter_dot) {
                    bg.0 = dot_color;
                }
                slot.diag_severity = diag_sev;
            }
            if slot.content_hash != content_hash {
                populate_line_spans(
                    &mut commands,
                    slot.line_root,
                    line_text,
                    &segments,
                    preedit_rel,
                    &line_hints,
                    inlay_type_fg,
                    inlay_param_fg,
                    &code_font_source,
                );
                slot.content_hash = content_hash;
            }
            next_rows.push(slot);
        } else if let Some(mut slot) = recyclable.pop() {
            // Recycle an off-screen pooled row into this newly visible line!
            if let Ok(mut g_node) = q_nodes.get_mut(slot.gutter_row) {
                g_node.top = px(top_px);
                g_node.display = Display::Flex;
            }
            if let Ok(mut l_node) = q_nodes.get_mut(slot.line_root) {
                l_node.top = px(top_px);
                l_node.left = px(left_px);
                l_node.display = Display::Flex;
                if word_wrap {
                    l_node.width = px(wrap_w);
                    l_node.height = Val::Auto;
                } else {
                    l_node.width = Val::Auto;
                    l_node.height = px(CODE_LINE_HEIGHT);
                }
            }
            if slot.wrapped != word_wrap {
                commands.entity(slot.line_root).insert(desired_text_layout);
            }
            if let Ok((mut txt, mut col)) = q_texts.get_mut(slot.gutter_text) {
                let desired = format!("{}", line_idx + 1);
                if txt.0 != desired {
                    txt.0 = desired;
                }
                col.0 = num_color;
            }
            if let Ok(mut bg) = q_bgs.get_mut(slot.gutter_dot) {
                bg.0 = dot_color;
            }
            if slot.content_hash != content_hash {
                populate_line_spans(
                    &mut commands,
                    slot.line_root,
                    line_text,
                    &segments,
                    preedit_rel,
                    &line_hints,
                    inlay_type_fg,
                    inlay_param_fg,
                    &code_font_source,
                );
                slot.content_hash = content_hash;
            }
            slot.line_idx = line_idx;
            slot.is_active = is_active;
            slot.diag_severity = diag_sev;
            slot.top_px = top_px;
            slot.left_px = left_px;
            slot.wrapped = word_wrap;
            slot.wrap_width_px = wrap_w;
            next_rows.push(slot);
        } else {
            // Allocate a new pooled slot once when viewport grows.
            let gutter_dot = commands
                .spawn((
                    Node {
                        width: px(6),
                        height: px(6),
                        border_radius: BorderRadius::all(px(3)),
                        ..default()
                    },
                    BackgroundColor(dot_color),
                    Pickable::IGNORE,
                ))
                .id();
            let gutter_text = commands
                .spawn((
                    Text::new(format!("{}", line_idx + 1)),
                    TextLayout::no_wrap(),
                    TextFont {
                        font: mono_font_source.clone(),
                        font_size: FontSize::Px(11.5),
                        ..default()
                    },
                    TextColor(num_color),
                    Pickable::IGNORE,
                ))
                .id();
            let gutter_row = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        top: px(top_px),
                        width: px(CODE_GUTTER_WIDTH - 1.0),
                        height: px(CODE_LINE_HEIGHT),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(6)),
                        ..default()
                    },
                    Pickable::IGNORE,
                ))
                .add_children(&[gutter_dot, gutter_text])
                .id();
            commands.entity(gutter_ent).add_child(gutter_row);

            let line_root = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left_px),
                        top: px(top_px),
                        width: if word_wrap { px(wrap_w) } else { Val::Auto },
                        height: if word_wrap {
                            Val::Auto
                        } else {
                            px(CODE_LINE_HEIGHT)
                        },
                        ..default()
                    },
                    CodeEditorLineText,
                    Text::new(""),
                    LineHeight::Px(CODE_LINE_HEIGHT),
                    desired_text_layout,
                    TextFont {
                        font: code_font_source.clone(),
                        font_size: FontSize::Px(CODE_FONT_SIZE),
                        ..default()
                    },
                    TextColor(colors::SYN_PLAIN),
                    Pickable::IGNORE,
                ))
                .id();
            populate_line_spans(
                &mut commands,
                line_root,
                line_text,
                &segments,
                preedit_rel,
                &line_hints,
                inlay_type_fg,
                inlay_param_fg,
                &code_font_source,
            );
            commands.entity(content_ent).add_child(line_root);

            next_rows.push(PooledCodeRow {
                line_idx,
                gutter_row,
                gutter_dot,
                gutter_text,
                line_root,
                content_hash,
                is_active,
                diag_severity: diag_sev,
                top_px,
                left_px,
                wrapped: word_wrap,
                wrap_width_px: wrap_w,
            });
        }
    }

    // Despawn any excess pooled slots when a shorter file is opened or window shrinks.
    for excess in recyclable {
        commands.entity(excess.gutter_row).despawn();
        commands.entity(excess.line_root).despawn();
    }

    state.viewport_pool.rows = next_rows;
    redraw.write(RequestRedraw);
}

pub(super) fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') {
        s.to_string()
    } else {
        s.replace('\t', "    ")
    }
}
