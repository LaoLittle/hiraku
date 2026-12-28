use super::explorer::parent_folder;
use super::host_symbols::{build_host_builtin_sources, build_host_completion_symbols};
use super::keyboard_ime::{after_buffer_mutated, sync_edit_to_project};
use super::lsp::{
    canonical_module_name, diag_error_warn_counts, document_kind_for_path, load_file_source,
};
use super::template_support::overlay_template_highlights;
use super::text_layout::{
    LineInlayHint, active_line_preedit, collect_line_inlay_hints, count_tabs,
    format_rendered_inlay_hint,
};
use super::{
    CODE_FONT_SIZE, CODE_INLAY_FONT_SIZE, CODE_LINE_HEIGHT, CODE_PAD_Y, DEFAULT_CELL_WIDTH,
    DEFAULT_WIDE_CELL_WIDTH, DIRECTIONAL_CONE_RATIO, DIRECTIONAL_SAMPLE_MIN_PX,
    EXPLORER_DEFAULT_WIDTH, LARGE_SCRIPT_FAST_PATH_BYTES, PIXEL_GESTURE_IDLE_RESET_SECS,
};
use crate::model::EditorProject;
use crate::model::code_buffer::{
    BracketPairMatch, CodeBuffer, char_visual_width, clamp_to_char_boundary, find_bracket_pair,
    visual_width_of,
};
use bevy::clipboard::ClipboardRead;
use bevy::feathers::constants::fonts;
use bevy::prelude::{AssetServer, Entity, Font, Handle, Image, Resource, Vec2};
use bevy::text::FontSource;
use hiraku_lsp::{
    CompletionItem, Diagnostic, DocumentHighlight, DocumentKind, HighlightToken, HoverInfo,
    InlayHint, InlayHintConfig, InlayHintKind, LanguageService, NavigationLocation, Severity,
    TextTemplateSpan, is_builtin_uri,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScrollAxisLock {
    #[default]
    Undecided,
    Vertical,
    Horizontal,
    FreeDiagonal,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct DirectionalScrollLock {
    pub(super) axis: ScrollAxisLock,
    pub(super) last_event_secs: f64,
    pub(super) sample_dx: f32,
    pub(super) sample_dy: f32,
}

impl DirectionalScrollLock {
    pub(super) fn filter_pixel_delta(&mut self, now_secs: f64, raw_dx: f32, raw_dy: f32) -> (f32, f32) {
        if self.last_event_secs <= 0.0
            || (now_secs - self.last_event_secs) > PIXEL_GESTURE_IDLE_RESET_SECS
        {
            self.axis = ScrollAxisLock::Undecided;
            self.sample_dx = 0.0;
            self.sample_dy = 0.0;
        }
        self.last_event_secs = now_secs;

        if self.axis == ScrollAxisLock::Undecided {
            self.sample_dx += raw_dx;
            self.sample_dy += raw_dy;
            let ax = self.sample_dx.abs();
            let ay = self.sample_dy.abs();
            if ax + ay >= DIRECTIONAL_SAMPLE_MIN_PX {
                if ay >= ax * DIRECTIONAL_CONE_RATIO {
                    self.axis = ScrollAxisLock::Vertical;
                } else if ax >= ay * DIRECTIONAL_CONE_RATIO {
                    self.axis = ScrollAxisLock::Horizontal;
                } else {
                    self.axis = ScrollAxisLock::FreeDiagonal;
                }
            } else {
                return if ay >= ax {
                    (0.0, raw_dy)
                } else {
                    (raw_dx, 0.0)
                };
            }
        }

        match self.axis {
            ScrollAxisLock::Vertical => (0.0, raw_dy),
            ScrollAxisLock::Horizontal => (raw_dx, 0.0),
            ScrollAxisLock::FreeDiagonal | ScrollAxisLock::Undecided => (raw_dx, raw_dy),
        }
    }
}

// ---------------------------------------------------------------------------
// State & Plugin
// ---------------------------------------------------------------------------

#[inline]
pub(super) fn inlay_config_bits(cfg: InlayHintConfig) -> u8 {
    u8::from(cfg.enabled)
        | (u8::from(cfg.type_hints) << 1)
        | (u8::from(cfg.parameter_hints) << 2)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct WrapCacheKey {
    pub(super) revision: u64,
    pub(super) preedit_hash: u64,
    pub(super) inlay_hints_rev: u64,
    pub(super) inlay_config_bits: u8,
    pub(super) wrap_w_q: u32,
    pub(super) cell_w_q: u32,
    pub(super) wide_w_q: u32,
    pub(super) word_wrap: bool,
}

pub(super) fn hash_wrap_line(
    line_text: &str,
    preedit_rel: Option<(usize, &str)>,
    line_hints: &[LineInlayHint<'_>],
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut hasher = foldhash::fast::FixedState::with_seed(0x5752_4150).build_hasher();
    line_text.hash(&mut hasher);
    preedit_rel.hash(&mut hasher);
    line_hints.len().hash(&mut hasher);
    for h in line_hints {
        h.rel_off.hash(&mut hasher);
        (h.kind as u8).hash(&mut hasher);
        h.rendered.as_ref().hash(&mut hasher);
    }
    hasher.finish()
}

pub(super) fn estimate_text_pixel_width(s: &str, cell_w: f32, wide_w: f32) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    if s.is_ascii() {
        let tabs = count_tabs(s);
        return (s.len() + 3 * tabs) as f32 * cell_w;
    }
    let mut narrow_cols = 0usize;
    let mut wide_chars = 0usize;
    for ch in s.chars() {
        if ch == '\t' {
            narrow_cols += 4;
        } else if char_visual_width(ch, 0.0) > 1.5 {
            wide_chars += 1;
        } else {
            narrow_cols += 1;
        }
    }
    narrow_cols as f32 * cell_w + wide_chars as f32 * wide_w
}

pub(super) fn estimate_inlay_hint_pixel_width(rendered_hint: &str, cell_w: f32, wide_w: f32) -> f32 {
    let scale = CODE_INLAY_FONT_SIZE / CODE_FONT_SIZE;
    estimate_text_pixel_width(rendered_hint, cell_w * scale, wide_w * scale)
}

pub(super) fn estimate_line_pixel_width(
    line_text: &str,
    preedit_str: Option<&str>,
    line_hints: &[LineInlayHint<'_>],
    cell_w: f32,
    wide_w: f32,
) -> f32 {
    estimate_text_pixel_width(line_text, cell_w, wide_w)
        + preedit_str.map_or(0.0, |p| estimate_text_pixel_width(p, cell_w, wide_w))
        + line_hints
            .iter()
            .map(|h| estimate_inlay_hint_pixel_width(h.rendered.as_ref(), cell_w, wide_w))
            .sum::<f32>()
}

/// Adjusts in-flight `InlayHint` byte offsets across a single text edit (`old_text` -> `new_text`)
/// during rapid typing before the debounced LSP pass flushes (`!entry.lsp_synced`).
///
/// Guarantees:
/// - Hints on untouched lines before or after the edit never jump or vanish.
/// - Hints strictly inside a replaced/deleted span are dropped cleanly.
/// - Every surviving hint's `offset` is clamped to a valid UTF-8 character boundary on `new_text`,
///   and the resulting list remains sorted by `(offset, kind)`.
pub(super) fn adjust_inlay_hints_for_edit(
    hints: &mut Vec<InlayHint>,
    old_text: &str,
    new_text: &str,
) -> bool {
    if hints.is_empty() || old_text == new_text {
        return false;
    }
    let old_bytes = old_text.as_bytes();
    let new_bytes = new_text.as_bytes();
    let mut prefix = old_bytes
        .iter()
        .zip(new_bytes.iter())
        .take_while(|(a, b)| a == b)
        .count();
    while prefix > 0 && !old_text.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = (old_bytes.len() - prefix).min(new_bytes.len() - prefix);
    let mut suffix = 0usize;
    while suffix < max_suffix
        && old_bytes[old_bytes.len() - 1 - suffix] == new_bytes[new_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0 && !old_text.is_char_boundary(old_bytes.len() - suffix) {
        suffix -= 1;
    }

    let old_end = old_bytes.len() - suffix;
    let new_end = new_bytes.len() - suffix;
    let old_range = prefix..old_end;
    let inserted = &new_text[prefix..new_end];
    let new_len = inserted.len();
    let delta = new_len as isize - old_range.len() as isize;

    let mut changed = false;
    let mut retained = Vec::with_capacity(hints.len());
    for mut hint in hints.drain(..) {
        let orig_offset = hint.offset;
        if orig_offset < old_range.start {
            hint.offset = clamp_to_char_boundary(new_text, orig_offset);
        } else if orig_offset > old_range.end {
            let shifted = (orig_offset as isize + delta).max(0) as usize;
            hint.offset = clamp_to_char_boundary(new_text, shifted);
        } else if old_range.is_empty() {
            // Pure insertion right at `orig_offset == old_range.start`.
            let pos = old_range.start;
            match hint.kind {
                InlayHintKind::Type => {
                    let ident_len: usize = inserted
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .map(char::len_utf8)
                        .sum();
                    hint.offset = clamp_to_char_boundary(new_text, pos + ident_len);
                }
                InlayHintKind::Parameter => {
                    let ws_len: usize = inserted
                        .chars()
                        .take_while(|c| c.is_whitespace())
                        .map(char::len_utf8)
                        .sum();
                    hint.offset = clamp_to_char_boundary(new_text, pos + ws_len);
                }
            }
        } else if orig_offset > old_range.start && orig_offset < old_range.end {
            // Strictly inside deleted/replaced range -> drop.
            changed = true;
            continue;
        } else if orig_offset == old_range.start {
            match hint.kind {
                InlayHintKind::Type => {
                    hint.offset = clamp_to_char_boundary(new_text, old_range.start);
                }
                InlayHintKind::Parameter => {
                    let after_start = clamp_to_char_boundary(new_text, old_range.start);
                    let rest = &new_text[after_start..];
                    let horiz_ws: usize = rest
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .map(char::len_utf8)
                        .sum();
                    let next_ch = rest[horiz_ws..].chars().next();
                    let arg_still_present = next_ch
                        .is_some_and(|c| !matches!(c, ',' | ')' | ']' | '}' | '\n' | '\r'));
                    if new_len > 0 && !inserted.trim().is_empty() {
                        let ws_len: usize = inserted
                            .chars()
                            .take_while(|c| c.is_whitespace())
                            .map(char::len_utf8)
                            .sum();
                        hint.offset = clamp_to_char_boundary(new_text, old_range.start + ws_len);
                    } else if arg_still_present {
                        hint.offset = clamp_to_char_boundary(new_text, after_start + horiz_ws);
                    } else {
                        changed = true;
                        continue;
                    }
                }
            }
        } else {
            // `orig_offset == old_range.end`
            let repl_end = old_range.start + new_len;
            match hint.kind {
                InlayHintKind::Parameter => {
                    hint.offset = clamp_to_char_boundary(new_text, repl_end);
                }
                InlayHintKind::Type => {
                    let clamped_end = clamp_to_char_boundary(new_text, repl_end);
                    let ends_ident = clamped_end > 0
                        && new_text[..clamped_end]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    if ends_ident {
                        hint.offset = clamped_end;
                    } else {
                        changed = true;
                        continue;
                    }
                }
            }
        }
        if hint.offset != orig_offset {
            changed = true;
        }
        retained.push(hint);
    }

    retained.sort_by(|a, b| a.offset.cmp(&b.offset).then_with(|| a.kind.cmp(&b.kind)));
    *hints = retained;
    changed
}

#[derive(Clone, Debug)]
pub(super) struct OpenCodeBuffer {
    pub(super) kind: DocumentKind,
    pub(super) buffer: CodeBuffer,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) highlights: Vec<HighlightToken>,
    pub(super) text_templates: Vec<TextTemplateSpan>,
    pub(super) inlay_hints: Vec<InlayHint>,
    pub(super) inlay_hints_text: String,
    pub(super) inlay_hints_rev: u64,
    pub(super) inlay_config: InlayHintConfig,
    /// True when `LanguageService` holds the latest `buffer.text()` (full diagnostics & highlights).
    /// While `false` during rapid typing on large scripts, viewport highlighting uses fast
    /// `hiraku_lsp::highlight_range` until the short LSP debounce flushes.
    pub(super) lsp_synced: bool,
    /// True when `.hks` edits have been flushed into `EditorProject::documents`.
    pub(super) project_synced: bool,
    /// Monotonic counter incremented whenever `diagnostics` changes.
    pub(super) diag_revision: u64,
    pub(super) dirty: bool,
    /// True for read-only virtual built-in library previews (`builtin://*.hks`).
    pub(super) read_only: bool,
    pub(super) scroll_x: f32,
    pub(super) scroll_y: f32,
    pub(super) cached_width_rev: u64,
    pub(super) cached_width_inlay_key: (u64, u8),
    pub(super) cached_max_vcols: f32,
    pub(super) wrap_line_rows: Vec<u16>,
    pub(super) wrap_line_hashes: Vec<u64>,
    pub(super) wrap_line_exact: Vec<bool>,
    pub(super) wrap_row_prefix: Vec<u32>,
    pub(super) wrap_cache_key: WrapCacheKey,
    /// Last revision pushed into `EditorProject` (for `.hks` files).
    pub(super) synced_project_revision: u64,
    /// Source saved to disk (for standalone `.hson` buffers).
    pub(super) disk_source: String,
}

impl OpenCodeBuffer {
    pub(super) fn set_synced_inlay_hints(&mut self, hints: Vec<InlayHint>) {
        if self.inlay_hints != hints {
            self.inlay_hints = hints;
            self.inlay_hints_rev = self.inlay_hints_rev.wrapping_add(1);
        }
        self.inlay_hints_text.clear();
        if !self.inlay_hints.is_empty() || self.buffer.text().len() > LARGE_SCRIPT_FAST_PATH_BYTES {
            self.inlay_hints_text.push_str(self.buffer.text());
        }
    }

    pub(super) fn adjust_inlay_hints_to_current_text(&mut self) {
        if self.inlay_hints.is_empty() {
            if self.buffer.text().len() > LARGE_SCRIPT_FAST_PATH_BYTES {
                self.inlay_hints_text.clear();
                self.inlay_hints_text.push_str(self.buffer.text());
            } else {
                self.inlay_hints_text.clear();
            }
            return;
        }
        let cur_text = self.buffer.text();
        if self.inlay_hints_text.is_empty() {
            for h in &mut self.inlay_hints {
                h.offset = clamp_to_char_boundary(cur_text, h.offset);
            }
            self.inlay_hints_text.push_str(cur_text);
            self.inlay_hints_rev = self.inlay_hints_rev.wrapping_add(1);
            return;
        }
        if self.inlay_hints_text == cur_text {
            return;
        }
        if adjust_inlay_hints_for_edit(&mut self.inlay_hints, &self.inlay_hints_text, cur_text) {
            self.inlay_hints_rev = self.inlay_hints_rev.wrapping_add(1);
        }
        self.inlay_hints_text.clear();
        self.inlay_hints_text.push_str(cur_text);
    }

    pub(super) fn max_visual_cols(&mut self) -> f32 {
        let rev = self.buffer.revision();
        let inlay_key = (self.inlay_hints_rev, inlay_config_bits(self.inlay_config));
        if self.cached_width_rev != rev || self.cached_width_inlay_key != inlay_key {
            let mut max_w = self.buffer.max_line_visual_width();
            if self.inlay_config.enabled
                && !self.inlay_hints.is_empty()
                && self.kind == DocumentKind::Hks
            {
                let scale = CODE_INLAY_FONT_SIZE / CODE_FONT_SIZE;
                let text = self.buffer.text();
                let mut active_line: Option<(usize, f32)> = None;
                for h in &self.inlay_hints {
                    if !self.inlay_config.allows(h.kind) {
                        continue;
                    }
                    let clamped_doc = clamp_to_char_boundary(text, h.offset);
                    let (line_idx, _) = self.buffer.offset_to_line_col(clamped_doc);
                    let lr = self.buffer.line_range(line_idx);
                    if clamped_doc < lr.start || clamped_doc > lr.end {
                        continue;
                    }
                    let line_str = &text[lr.clone()];
                    let rendered =
                        format_rendered_inlay_hint(line_str, clamped_doc - lr.start, h);
                    let h_cols = visual_width_of(rendered.as_ref()) * scale;
                    match &mut active_line {
                        Some((cur_l, acc_cols)) if *cur_l == line_idx => {
                            *acc_cols += h_cols;
                            if *acc_cols > max_w {
                                max_w = *acc_cols;
                            }
                        }
                        _ => {
                            let total = visual_width_of(line_str) + h_cols;
                            if total > max_w {
                                max_w = total;
                            }
                            active_line = Some((line_idx, total));
                        }
                    }
                }
            }
            self.cached_max_vcols = max_w;
            self.cached_width_rev = rev;
            self.cached_width_inlay_key = inlay_key;
        }
        let mut max_cols = self.cached_max_vcols;
        if let Some(pre) = self.buffer.preedit.as_deref()
            && !pre.is_empty()
        {
            let (cur_line, _) = self.buffer.offset_to_line_col(self.buffer.cursor);
            let scale = CODE_INLAY_FONT_SIZE / CODE_FONT_SIZE;
            let hint_cols: f32 = collect_line_inlay_hints(self, cur_line)
                .iter()
                .map(|h| visual_width_of(h.rendered.as_ref()) * scale)
                .sum();
            let line_cols =
                visual_width_of(self.buffer.line_str(cur_line)) + hint_cols + visual_width_of(pre);
            if line_cols > max_cols {
                max_cols = line_cols;
            }
        }
        max_cols
    }

    pub(super) fn effective_wide_width(&self) -> f32 {
        if self.wrap_cache_key.wide_w_q > 0 {
            self.wrap_cache_key.wide_w_q as f32 / 100.0
        } else {
            DEFAULT_WIDE_CELL_WIDTH
        }
    }

    pub(super) fn sync_wrap_estimates(&mut self, word_wrap: bool, wrap_w: f32, cell_w: f32, wide_w: f32) {
        let wrap_w_q = (wrap_w.max(1.0) * 10.0).round() as u32;
        let cell_w_q = (cell_w.max(1.0) * 100.0).round() as u32;
        let wide_w_q = (wide_w.max(1.0) * 100.0).round() as u32;
        let preedit_info = self
            .buffer
            .preedit
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (cl, _) = self.buffer.offset_to_line_col(self.buffer.cursor);
                let lr = self.buffer.line_range(cl);
                let rel = self.buffer.cursor.saturating_sub(lr.start).min(lr.len());
                (cl, rel, p)
            });
        let preedit_hash = preedit_info.map_or(0, |(cl, rel, p)| {
            use std::hash::{BuildHasher, Hash, Hasher};
            let mut h = foldhash::fast::FixedState::with_seed(0x5052_4545).build_hasher();
            cl.hash(&mut h);
            rel.hash(&mut h);
            p.hash(&mut h);
            h.finish()
        });
        let key = WrapCacheKey {
            revision: self.buffer.revision(),
            preedit_hash,
            inlay_hints_rev: self.inlay_hints_rev,
            inlay_config_bits: inlay_config_bits(self.inlay_config),
            wrap_w_q,
            cell_w_q,
            wide_w_q,
            word_wrap,
        };
        if self.wrap_cache_key == key {
            return;
        }
        let prev_key = self.wrap_cache_key;
        self.wrap_cache_key = key;
        if !word_wrap {
            self.wrap_line_rows.clear();
            self.wrap_line_hashes.clear();
            self.wrap_line_exact.clear();
            self.wrap_row_prefix.clear();
            return;
        }

        let preserve_exact = prev_key.word_wrap
            && prev_key.wrap_w_q == wrap_w_q
            && self.wrap_line_rows.len() == self.wrap_line_hashes.len()
            && self.wrap_line_rows.len() == self.wrap_line_exact.len()
            && !self.wrap_line_rows.is_empty();
        let reuse_unshaped_estimates = preserve_exact
            && prev_key.cell_w_q == cell_w_q
            && prev_key.wide_w_q == wide_w_q;

        let line_count = self.buffer.line_count();
        let eff_wrap_w = wrap_w.max(cell_w.max(4.0) * 6.0);

        let mut new_hashes = Vec::with_capacity(line_count);
        {
            let text = self.buffer.text();
            for i in 0..line_count {
                let r = self.buffer.line_range(i);
                let slice = if r.start >= r.end { "" } else { &text[r] };
                let pre = preedit_info
                    .filter(|(cl, _, _)| *cl == i)
                    .map(|(_, rel, p)| (rel, p));
                let line_hints = collect_line_inlay_hints(self, i);
                new_hashes.push(hash_wrap_line(slice, pre, &line_hints));
            }
        }

        let mut new_rows = vec![1u16; line_count];
        let mut new_exact = vec![false; line_count];

        let estimate_line = |line_idx: usize| -> u16 {
            let text = self.buffer.text();
            let r = self.buffer.line_range(line_idx);
            let slice = if r.start >= r.end { "" } else { &text[r] };
            let pre_str = preedit_info
                .filter(|(cl, _, _)| *cl == line_idx)
                .map(|(_, _, p)| p);
            let line_hints = collect_line_inlay_hints(self, line_idx);
            let line_px = estimate_line_pixel_width(slice, pre_str, &line_hints, cell_w, wide_w);
            if line_px <= eff_wrap_w {
                1u16
            } else {
                (line_px / eff_wrap_w).ceil().clamp(1.0, 4096.0) as u16
            }
        };

        if !preserve_exact {
            for i in 0..line_count {
                new_rows[i] = estimate_line(i);
            }
        } else {
            let old_len = self.wrap_line_rows.len();
            let max_prefix = old_len.min(line_count);
            let mut prefix_len = 0usize;
            while prefix_len < max_prefix
                && new_hashes[prefix_len] == self.wrap_line_hashes[prefix_len]
            {
                if self.wrap_line_exact[prefix_len] {
                    new_rows[prefix_len] = self.wrap_line_rows[prefix_len];
                    new_exact[prefix_len] = true;
                } else if reuse_unshaped_estimates {
                    new_rows[prefix_len] = self.wrap_line_rows[prefix_len];
                } else {
                    new_rows[prefix_len] = estimate_line(prefix_len);
                }
                prefix_len += 1;
            }

            let max_suffix = (old_len - prefix_len).min(line_count - prefix_len);
            let mut suffix_len = 0usize;
            while suffix_len < max_suffix {
                let old_idx = old_len - 1 - suffix_len;
                let new_idx = line_count - 1 - suffix_len;
                if new_hashes[new_idx] != self.wrap_line_hashes[old_idx] {
                    break;
                }
                if self.wrap_line_exact[old_idx] {
                    new_rows[new_idx] = self.wrap_line_rows[old_idx];
                    new_exact[new_idx] = true;
                } else if reuse_unshaped_estimates {
                    new_rows[new_idx] = self.wrap_line_rows[old_idx];
                } else {
                    new_rows[new_idx] = estimate_line(new_idx);
                }
                suffix_len += 1;
            }

            let mid_end = line_count - suffix_len;
            if prefix_len < mid_end {
                let old_mid_end = old_len - suffix_len;
                let mut exact_by_hash: HashMap<u64, u16> = HashMap::new();
                for k in (prefix_len..old_mid_end)
                    .chain(0..prefix_len)
                    .chain(old_mid_end..old_len)
                {
                    if self.wrap_line_exact[k] {
                        exact_by_hash
                            .entry(self.wrap_line_hashes[k])
                            .or_insert(self.wrap_line_rows[k]);
                    }
                }
                for i in prefix_len..mid_end {
                    if let Some(&exact_rows) = exact_by_hash.get(&new_hashes[i]) {
                        new_rows[i] = exact_rows;
                        new_exact[i] = true;
                    } else {
                        new_rows[i] = estimate_line(i);
                    }
                }
            }
        }

        self.wrap_line_rows = new_rows;
        self.wrap_line_hashes = new_hashes;
        self.wrap_line_exact = new_exact;
        self.rebuild_wrap_prefix();
    }

    pub(super) fn record_exact_wrapped_rows(&mut self, line_idx: usize, actual_rows: u16) -> bool {
        if !self.is_wrapped()
            || line_idx >= self.wrap_line_rows.len()
            || line_idx >= self.wrap_line_exact.len()
            || line_idx >= self.wrap_line_hashes.len()
        {
            return false;
        }
        let line_r = self.buffer.line_range(line_idx);
        let line_text = if line_r.start >= line_r.end {
            ""
        } else {
            &self.buffer.text()[line_r]
        };
        let pre = active_line_preedit(self, line_idx).filter(|(_, p)| !p.is_empty());
        let line_hints = collect_line_inlay_hints(self, line_idx);
        self.wrap_line_hashes[line_idx] = hash_wrap_line(line_text, pre, &line_hints);
        self.wrap_line_exact[line_idx] = true;
        let clamped = actual_rows.clamp(1, 4096);
        if self.wrap_line_rows[line_idx] != clamped {
            self.wrap_line_rows[line_idx] = clamped;
            return true;
        }
        false
    }

    pub(super) fn rebuild_wrap_prefix(&mut self) {
        let n = self.wrap_line_rows.len();
        self.wrap_row_prefix.resize(n + 1, 0);
        self.wrap_row_prefix[0] = 0;
        for i in 0..n {
            self.wrap_row_prefix[i + 1] = self.wrap_row_prefix[i] + self.wrap_line_rows[i] as u32;
        }
    }

    pub(super) fn is_wrapped(&self) -> bool {
        self.wrap_cache_key.word_wrap && !self.wrap_row_prefix.is_empty()
    }

    pub(super) fn total_visual_rows(&self) -> usize {
        if self.is_wrapped() {
            (*self.wrap_row_prefix.last().unwrap_or(&0) as usize).max(1)
        } else {
            self.buffer.line_count().max(1)
        }
    }

    pub(super) fn total_content_height(&self) -> f32 {
        self.total_visual_rows() as f32 * CODE_LINE_HEIGHT + CODE_PAD_Y * 2.0
    }

    pub(super) fn line_visual_rows(&self, line: usize) -> usize {
        if self.is_wrapped() {
            self.wrap_line_rows.get(line).copied().unwrap_or(1).max(1) as usize
        } else {
            1
        }
    }

    pub(super) fn line_top_doc_y(&self, line: usize) -> f32 {
        if self.is_wrapped() {
            let idx = line.min(self.wrap_line_rows.len());
            CODE_PAD_Y + self.wrap_row_prefix[idx] as f32 * CODE_LINE_HEIGHT
        } else {
            CODE_PAD_Y + line as f32 * CODE_LINE_HEIGHT
        }
    }

    pub(super) fn doc_y_to_line_and_subrow(&self, doc_y: f32) -> (usize, usize) {
        let line_count = self.buffer.line_count();
        if line_count == 0 || doc_y <= 0.0 {
            return (0, 0);
        }
        let vrow = (doc_y / CODE_LINE_HEIGHT).floor() as u32;
        if !self.is_wrapped() {
            return ((vrow as usize).min(line_count - 1), 0);
        }
        let n = self.wrap_line_rows.len().min(line_count);
        let line = self.wrap_row_prefix[..n]
            .partition_point(|&p| p <= vrow)
            .saturating_sub(1)
            .min(line_count - 1);
        let sub = (vrow.saturating_sub(self.wrap_row_prefix[line]) as usize)
            .min(self.line_visual_rows(line).saturating_sub(1));
        (line, sub)
    }
}

#[derive(Clone, Debug)]
pub(super) struct PooledCodeRow {
    pub(super) line_idx: usize,
    pub(super) gutter_row: Entity,
    pub(super) gutter_dot: Entity,
    pub(super) gutter_text: Entity,
    pub(super) line_root: Entity,
    pub(super) content_hash: u64,
    pub(super) is_active: bool,
    pub(super) diag_severity: Option<Severity>,
    pub(super) top_px: f32,
    pub(super) left_px: f32,
    pub(super) wrapped: bool,
    pub(super) wrap_width_px: f32,
}

#[derive(Default)]
pub(super) struct CodeViewportPool {
    pub(super) rows: Vec<PooledCodeRow>,
    pub(super) placeholder: Option<Entity>,
    pub(super) cached_code_font: Option<FontSource>,
    pub(super) cached_mono_font: Option<FontSource>,
    pub(super) synced_wide_probe: Option<Entity>,
    pub(super) last_active_file: Option<String>,
}

impl CodeViewportPool {
    pub(super) fn ensure_fonts(&mut self, asset_server: &AssetServer) -> (FontSource, FontSource) {
        if self.cached_code_font.is_none() || self.cached_mono_font.is_none() {
            let mono_handle: Handle<Font> = asset_server.load(fonts::MONO);
            #[cfg(not(target_arch = "wasm32"))]
            let code_src = FontSource::List(vec![
                FontSource::Handle(mono_handle.clone()),
                FontSource::system_ui(),
            ]);
            #[cfg(target_arch = "wasm32")]
            let code_src = FontSource::Handle(mono_handle.clone());
            self.cached_code_font = Some(code_src);
            self.cached_mono_font = Some(FontSource::Handle(mono_handle));
        }
        (
            self.cached_code_font.clone().unwrap(),
            self.cached_mono_font.clone().unwrap(),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct StatusBarKey {
    pub(super) active_file: Option<String>,
    pub(super) buffer_rev: u64,
    pub(super) cursor: usize,
    pub(super) anchor: usize,
    pub(super) diag_rev: u64,
    pub(super) read_only: bool,
    pub(super) inlay_hints_enabled: bool,
    pub(super) theme_rev: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MinimapRenderKey {
    pub(super) active_file: Option<String>,
    pub(super) buffer_rev: u64,
    pub(super) lsp_synced: bool,
    pub(super) diag_rev: u64,
    pub(super) cursor_line: usize,
    pub(super) scroll_start_phys: i32,
    pub(super) tex_h_phys: u32,
    pub(super) theme_rev: u64,
}

#[derive(Clone, Debug)]
pub(super) struct FileContextMenuState {
    pub(super) target_path: String,
    pub(super) is_folder: bool,
    pub(super) pos_logical: Vec2,
}

#[derive(Clone, Debug)]
pub(super) struct CodeContextMenuState {
    pub(super) pos_logical: Vec2,
    pub(super) active_file: String,
    pub(super) symbol_name: String,
    pub(super) definition: Option<NavigationLocation>,
    pub(super) references: Vec<NavigationLocation>,
    pub(super) read_only: bool,
}

/// Floating/modal IDE-style References Popup state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferencesPopupState {
    pub open: bool,
    pub symbol_name: String,
    pub origin_file: String,
    pub references: Vec<NavigationLocation>,
    pub selected: usize,
    pub dirty: bool,
}

impl ReferencesPopupState {
    pub fn open_for(
        &mut self,
        symbol_name: impl Into<String>,
        origin_file: impl Into<String>,
        references: Vec<NavigationLocation>,
    ) {
        self.open = true;
        self.symbol_name = symbol_name.into();
        self.origin_file = origin_file.into();
        self.references = references;
        self.selected = 0;
        self.dirty = true;
    }

    pub fn close(&mut self) {
        if self.open || !self.references.is_empty() {
            self.open = false;
            self.symbol_name.clear();
            self.origin_file.clear();
            self.references.clear();
            self.selected = 0;
            self.dirty = true;
        }
    }

    pub fn select_next(&mut self) {
        if !self.references.is_empty() {
            self.selected = (self.selected + 1) % self.references.len();
            self.dirty = true;
        }
    }

    pub fn select_prev(&mut self) {
        if !self.references.is_empty() {
            self.selected = if self.selected == 0 {
                self.references.len() - 1
            } else {
                self.selected - 1
            };
            self.dirty = true;
        }
    }

    pub fn selected_location(&self) -> Option<&NavigationLocation> {
        self.references.get(self.selected)
    }
}

#[derive(Clone, Debug)]
pub(super) enum ScriptContextMenuState {
    FileTree(FileContextMenuState),
    CodeEditor(CodeContextMenuState),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum MouseSelectMode {
    #[default]
    Char,
    Word(std::ops::Range<usize>),
    Line(std::ops::Range<usize>),
}

#[derive(Clone, Debug, Default)]
pub(super) struct CodeCompletionState {
    pub(super) open: bool,
    pub(super) items: Vec<CompletionItem>,
    pub(super) selected: usize,
    pub(super) anchor_byte: usize,
}

impl CodeCompletionState {
    pub(super) fn close(&mut self) {
        self.open = false;
        self.items.clear();
        self.selected = 0;
    }
}

pub(super) const CODE_HOVER_DWELL_SECS: f64 = 0.28;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HoverTargetKey {
    Token(std::ops::Range<usize>),
    InlayHint {
        inlay_rev: u64,
        hint_index: usize,
    },
}

#[derive(Clone, Debug, Default)]
pub(super) struct CodeHoverState {
    /// Active file, buffer revision, and hovered target (word range or inlay hint index) being dwelled on.
    pub(super) pending_key: Option<(String, u64, HoverTargetKey)>,
    /// Elapsed real-time timestamp (seconds) when hovering `pending_key` began.
    pub(super) started_at_secs: f64,
    /// True once `LanguageService::hover` (or inlay hint tooltip) has already been queried for `pending_key`.
    pub(super) queried: bool,
    /// Currently visible hover signature & documentation.
    pub(super) active: Option<HoverInfo>,
    /// File + buffer revision for which `active` was computed.
    pub(super) active_file_rev: Option<(String, u64)>,
    /// Target kind for which `active` was computed.
    pub(super) active_target: Option<HoverTargetKey>,
    /// Anchor position `(token_left_px, token_top_px)` relative to `CodeEditorSurface`.
    pub(super) anchor_px: Vec2,
    /// True whenever the popup entity needs to be rebuilt or hidden.
    pub(super) dirty: bool,
}

impl CodeHoverState {
    pub(super) fn clear(&mut self) {
        self.pending_key = None;
        self.started_at_secs = 0.0;
        self.queried = false;
        self.active_target = None;
        if self.active.is_some() {
            self.active = None;
            self.active_file_rev = None;
            self.dirty = true;
        }
    }
}

#[derive(Resource)]
pub struct ScriptEditorState {
    pub service: LanguageService,
    pub(super) host_symbols_loaded: bool,
    /// Authoritative `EditorProject::root` owning all open tabs and retained `.hson` buffers.
    pub bound_project_root: std::path::PathBuf,
    pub(super) indexed_project_root: Option<std::path::PathBuf>,
    pub(super) indexed_project_revision: u64,

    pub open_tabs: Vec<String>,
    pub active_file: Option<String>,
    pub(super) buffers: BTreeMap<String, OpenCodeBuffer>,
    /// Tracks open `.hson` paths that have already pushed an Undo baseline in the active typing burst.
    pub(super) hson_burst_active_paths: BTreeSet<String>,

    /// Discovered project `.hson` relative paths (e.g. `project.hson`, `characters/.../*.hson`).
    pub(super) project_hson_files: Vec<String>,
    /// Project font asset paths synced from `EditorProject::assets.fonts` for `#family("` completion.
    pub(super) project_fonts: Vec<String>,
    pub(super) hson_scan_revision: u64,

    pub(super) explorer_width: f32,
    pub(super) dragging_splitter: bool,
    pub(super) explorer_filter: String,
    pub(super) expanded_folders: BTreeSet<String>,
    pub(super) selected_folder: Option<String>,
    pub(super) context_menu: Option<ScriptContextMenuState>,

    /// Measured monospace character advance in logical px (calibrated from `TextLayoutInfo`).
    pub(super) cell_width: f32,
    /// Measured fullwidth/CJK character advance in logical px (calibrated from `CodeEditorWideMetricProbe`).
    pub(super) wide_cell_width: f32,
    /// Soft word wrap mode synchronized from user preferences (`HubConfig::code_word_wrap`).
    pub(super) word_wrap: bool,
    /// Inline inlay hint preferences synchronized from `HubConfig::{code_inlay_hints, code_inlay_type_hints, code_inlay_parameter_hints}`.
    pub(super) inlay_hints_enabled: bool,
    pub(super) inlay_type_hints: bool,
    pub(super) inlay_parameter_hints: bool,
    /// Remembered logical X target across consecutive visual Up/Down arrow presses when wrapped.
    pub(super) preferred_wrap_x: Option<f32>,
    /// Directional cone axis lock for 2D pixel touch/trackpad scrolling when `!word_wrap`.
    pub(super) scroll_lock: DirectionalScrollLock,
    /// Mouse drag selection state inside `CodeEditorSurface`.
    pub(super) mouse_selecting: bool,
    pub(super) mouse_select_mode: MouseSelectMode,
    pub(super) mouse_drag_pos: Vec2,
    pub(super) dragging_vscroll: bool,
    pub(super) vscroll_grab_offset: f32,
    pub(super) dragging_hscroll: bool,
    pub(super) hscroll_grab_offset: f32,
    pub(super) dragging_minimap: bool,
    pub(super) minimap_grab_offset: f32,
    pub(super) minimap_frame_hovered: bool,
    pub(super) minimap_image: Option<Handle<Image>>,
    pub(super) last_minimap_key: MinimapRenderKey,
    pub(super) last_click_secs: f64,
    pub(super) last_click_pos: Vec2,
    pub(super) click_streak: u8,

    /// Memoized semantic occurrence highlights (`@module`, functions, methods, identifiers).
    pub(super) cached_doc_highlights_key: Option<(String, u64, u64, usize)>,
    pub(super) cached_doc_highlights: Vec<DocumentHighlight>,

    /// Memoized matching bracket pair (`()`, `[]`, `{}`) for the active cursor.
    pub(super) cached_bracket_pair_key: Option<(String, u64, usize)>,
    pub(super) cached_bracket_pair: Option<BracketPairMatch>,

    /// Caret blink timer (resets to 0 on movement/typing).
    pub(super) caret_blink_timer: f32,
    pub(super) caret_visible: bool,

    /// Pending async clipboard paste (used on `wasm32`, resolves immediately on native).
    pub(super) pending_paste: Option<ClipboardRead>,

    /// Debounce timer before running full AST/LSP analysis after rapid typing on large scripts.
    pub(super) pending_lsp_refresh: Option<f32>,

    /// Debounce timer before flushing `.hks` edits to `EditorProject` and rebuilding the graph.
    pub(super) pending_project_refresh: Option<f32>,

    /// Live `hiraku_lsp` autocomplete state.
    pub(super) completion: CodeCompletionState,

    /// Live `hiraku_lsp` hover signature & documentation popup state.
    pub(super) hover: CodeHoverState,

    /// Floating/modal `Go to References` popup state.
    pub references_popup: ReferencesPopupState,
    /// One-frame guard set by `handle_references_popup_input` so `Enter`/`Escape` closing the
    /// popup never leaks into `handle_code_editor_keyboard_and_ime` on the same frame.
    pub(super) references_popup_consumed_input: bool,

    /// Reusable pooled viewport line/gutter entities to avoid despawning & re-shaping unchanged lines.
    pub(super) viewport_pool: CodeViewportPool,
    /// Tracks whether `CodeEditorOverlayLayer` currently has dynamic selection/underline children.
    pub(super) overlay_has_children: bool,
    /// Tracks whether we were on the `Script` tab on the previous frame (for flushing edits on leave).
    pub(super) was_on_script_tab: bool,
    /// Memoization key for `sync_code_editor_status_bar`.
    pub(super) last_status_key: StatusBarKey,
    /// Last seen `ThemeManager::revision` so popups and banners re-theme live.
    pub(super) last_theme_rev: u64,

    // Dirty flags to avoid redundant UI rebuilds
    pub(super) tree_dirty: bool,
    pub(super) tabs_dirty: bool,
    pub(super) banner_dirty: bool,
    pub(super) content_dirty: bool,
    pub(super) overlay_dirty: bool,
    pub(super) completion_dirty: bool,
    pub(super) context_menu_dirty: bool,
    pub(super) context_menu_revision: u64,
    pub(super) last_visible_range: (usize, usize),
    pub(super) last_scroll_snapshot: (f32, f32),
    pub(super) last_viewport_size: Vec2,
    pub(super) last_active_line: usize,
    pub(super) last_selected_line_range: (usize, usize),
    pub(super) last_focus_active: bool,
}

impl Default for ScriptEditorState {
    fn default() -> Self {
        Self {
            service: LanguageService::new(),
            host_symbols_loaded: false,
            bound_project_root: std::path::PathBuf::new(),
            indexed_project_root: None,
            indexed_project_revision: u64::MAX,
            open_tabs: Vec::new(),
            active_file: None,
            buffers: BTreeMap::new(),
            hson_burst_active_paths: BTreeSet::new(),
            project_hson_files: Vec::new(),
            project_fonts: Vec::new(),
            hson_scan_revision: u64::MAX,
            explorer_width: EXPLORER_DEFAULT_WIDTH,
            dragging_splitter: false,
            explorer_filter: String::new(),
            expanded_folders: BTreeSet::new(),
            selected_folder: None,
            context_menu: None,
            cell_width: DEFAULT_CELL_WIDTH,
            wide_cell_width: DEFAULT_WIDE_CELL_WIDTH,
            word_wrap: true,
            inlay_hints_enabled: true,
            inlay_type_hints: true,
            inlay_parameter_hints: true,
            preferred_wrap_x: None,
            scroll_lock: DirectionalScrollLock::default(),
            mouse_selecting: false,
            mouse_select_mode: MouseSelectMode::Char,
            mouse_drag_pos: Vec2::ZERO,
            dragging_vscroll: false,
            vscroll_grab_offset: 0.0,
            dragging_hscroll: false,
            hscroll_grab_offset: 0.0,
            dragging_minimap: false,
            minimap_grab_offset: 0.0,
            minimap_frame_hovered: false,
            minimap_image: None,
            last_minimap_key: MinimapRenderKey::default(),
            last_click_secs: -10.0,
            last_click_pos: Vec2::ZERO,
            click_streak: 0,
            cached_doc_highlights_key: None,
            cached_doc_highlights: Vec::new(),
            cached_bracket_pair_key: None,
            cached_bracket_pair: None,
            caret_blink_timer: 0.0,
            caret_visible: true,
            pending_paste: None,
            pending_lsp_refresh: None,
            pending_project_refresh: None,
            completion: CodeCompletionState::default(),
            hover: CodeHoverState::default(),
            references_popup: ReferencesPopupState::default(),
            references_popup_consumed_input: false,
            viewport_pool: CodeViewportPool::default(),
            overlay_has_children: false,
            was_on_script_tab: false,
            last_status_key: StatusBarKey::default(),
            last_theme_rev: 0,
            tree_dirty: true,
            tabs_dirty: true,
            banner_dirty: true,
            content_dirty: true,
            overlay_dirty: true,
            completion_dirty: true,
            context_menu_dirty: true,
            context_menu_revision: 0,
            last_visible_range: (usize::MAX, usize::MAX),
            last_scroll_snapshot: (-1.0, -1.0),
            last_viewport_size: Vec2::ZERO,
            last_active_line: usize::MAX,
            last_selected_line_range: (usize::MAX, usize::MAX),
            last_focus_active: false,
        }
    }
}

impl ScriptEditorState {
    /// Returns `true` when `self` has not yet been bound to a project root or matches `project.root`.
    pub fn is_bound_to_project(&self, project: &EditorProject) -> bool {
        self.bound_project_root.as_os_str().is_empty() || self.bound_project_root == project.root
    }

    /// Rebinds `ScriptEditorState` to `project.root`, clearing all tabs, retained `.hson` buffers,
    /// pending debounced edits, and LSP modules so dirty buffers from Project A can NEVER survive
    /// into Project B (P0-C).
    pub fn rebind_to_project(&mut self, project: &EditorProject) {
        self.bound_project_root = project.root.clone();
        self.indexed_project_root = Some(project.root.clone());
        self.indexed_project_revision = u64::MAX;
        self.hson_scan_revision = u64::MAX;
        self.open_tabs.clear();
        self.active_file = None;
        self.buffers.clear();
        self.hson_burst_active_paths.clear();
        self.expanded_folders.clear();
        self.selected_folder = None;
        self.completion.close();
        self.context_menu = None;
        self.references_popup.close();
        self.pending_paste = None;
        self.pending_lsp_refresh = None;
        self.pending_project_refresh = None;
        self.service.clear_project_modules();
        self.tree_dirty = true;
        self.tabs_dirty = true;
        self.banner_dirty = true;
        self.content_dirty = true;
        self.overlay_dirty = true;
        self.completion_dirty = true;
    }

    /// Ensures `self` is bound to `project.root`. Returns `false` if `self` previously belonged
    /// to a different project and was reset to `project.root`.
    fn ensure_bound_to_project(&mut self, project: &EditorProject) -> bool {
        if !self.bound_project_root.as_os_str().is_empty()
            && self.bound_project_root != project.root
        {
            self.rebind_to_project(project);
            return false;
        }
        if self.bound_project_root.as_os_str().is_empty() {
            self.bound_project_root = project.root.clone();
        }
        true
    }

    /// Clears dirty flags across all open/retained buffers when the user explicitly chooses
    /// "Discard & Leave" in the Hub leave-guard modal.
    pub fn discard_all_dirty_buffers(&mut self) {
        for entry in self.buffers.values_mut() {
            entry.dirty = false;
            entry.project_synced = true;
        }
        self.hson_burst_active_paths.clear();
        self.pending_project_refresh = None;
        self.tabs_dirty = true;
        self.tree_dirty = true;
    }

    /// Returns `true` when the currently active tab is a read-only buffer (e.g. `builtin://*.hks`).
    pub fn is_active_read_only(&self) -> bool {
        self.active_entry().is_some_and(|(_, b)| b.read_only)
    }

    pub(super) fn inlay_hint_config(&self) -> InlayHintConfig {
        InlayHintConfig {
            enabled: self.inlay_hints_enabled,
            type_hints: self.inlay_type_hints,
            parameter_hints: self.inlay_parameter_hints,
        }
    }

    /// Synchronizes inlay hint visibility toggles onto `ScriptEditorState` and all open buffers,
    /// invalidating soft-wrap estimates, horizontal scroll metrics, viewport spans, overlays, and
    /// status bar whenever any toggle changes.
    pub(super) fn apply_inlay_hint_preferences(
        &mut self,
        enabled: bool,
        type_hints: bool,
        parameter_hints: bool,
    ) -> bool {
        if self.inlay_hints_enabled == enabled
            && self.inlay_type_hints == type_hints
            && self.inlay_parameter_hints == parameter_hints
        {
            return false;
        }
        self.inlay_hints_enabled = enabled;
        self.inlay_type_hints = type_hints;
        self.inlay_parameter_hints = parameter_hints;
        let cfg = self.inlay_hint_config();
        for entry in self.buffers.values_mut() {
            entry.inlay_config = cfg;
        }
        self.preferred_wrap_x = None;
        self.hover.clear();
        self.last_status_key = StatusBarKey::default();
        self.content_dirty = true;
        self.overlay_dirty = true;
        self.completion_dirty = true;
        true
    }

    /// Materializes an inlay hint's `insert_text` at `hint.offset` as 1 atomic Undo edit in the
    /// active `CodeBuffer` (strictly blocked on read-only buffers or when `insert_text` is `None`).
    ///
    /// On `> LARGE_SCRIPT_FAST_PATH_BYTES` buffers, synchronizes `LanguageService` both BEFORE
    /// reading `insert_text` (when `!lsp_synced`, preventing stale pre-debounce `insert_text` from
    /// violating HKS positional-prefix + labeled-suffix call rules) and AFTER applying the edit
    /// (preventing a 160ms duplicate ghost hint and immediately unlocking newly-eligible preceding
    /// suffix parameter hints).
    pub(super) fn materialize_inlay_hint(
        &mut self,
        project: &mut EditorProject,
        hint_index: usize,
    ) -> bool {
        let Some(active_path) = self.active_file.clone() else {
            return false;
        };
        let Some((offset, kind, label, was_lsp_synced, synced_insert_text)) =
            self.buffers.get(&active_path).and_then(|entry| {
                if entry.read_only || !entry.inlay_config.enabled {
                    return None;
                }
                let hint = entry.inlay_hints.get(hint_index)?;
                if !entry.inlay_config.allows(hint.kind) {
                    return None;
                }
                Some((
                    hint.offset,
                    hint.kind,
                    hint.label.clone(),
                    entry.lsp_synced,
                    hint.insert_text.clone(),
                ))
            })
        else {
            return false;
        };

        let insert_text = if was_lsp_synced {
            let Some(text) = synced_insert_text.filter(|t| !t.is_empty()) else {
                return false;
            };
            text
        } else {
            self.ensure_active_lsp_synced();
            let Some(text) = self.buffers.get(&active_path).and_then(|entry| {
                if entry.read_only || !entry.inlay_config.enabled || !entry.inlay_config.allows(kind)
                {
                    return None;
                }
                let fresh = entry
                    .inlay_hints
                    .iter()
                    .find(|h| h.offset == offset && h.kind == kind && h.label == label)?;
                fresh.insert_text.clone().filter(|t| !t.is_empty())
            }) else {
                return false;
            };
            text
        };

        if let Some(entry) = self.buffers.get_mut(&active_path) {
            entry.buffer.apply_replacement(offset..offset, &insert_text);
        }
        self.hover.clear();
        self.completion.close();
        after_buffer_mutated(self, project, false, false);
        if self
            .buffers
            .get(&active_path)
            .is_some_and(|entry| !entry.lsp_synced)
        {
            self.ensure_active_lsp_synced();
        }
        true
    }

    /// Loads embedded stdlib sources (`dialogue.hks`, `ui.hks`, `profile.hks`) and the full
    /// engine/host completion catalog into the in-process `LanguageService`.
    pub fn load_host_catalog(&mut self) {
        self.service.set_builtin_sources(build_host_builtin_sources());
        self.service.set_host_symbols(build_host_completion_symbols());
        self.host_symbols_loaded = true;
    }

    /// Returns the live text and `project_synced` flag of an open editable `.hks` buffer, if any.
    pub fn live_hks_buffer_source(&self, rel_path: &str) -> Option<(&str, bool)> {
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        let entry = self.buffers.get(&rel)?;
        if entry.read_only || is_builtin_uri(&rel) || entry.kind != DocumentKind::Hks {
            return None;
        }
        Some((entry.buffer.text(), entry.project_synced))
    }

    /// Synchronizes an externally mutated `.hks` document from [`EditorProject`] into both
    /// `LanguageService` and any open `CodeBuffer` in-place without losing scroll or cursor state.
    pub fn sync_hks_buffer_from_project(&mut self, project: &EditorProject, rel_path: &str) {
        if !self.ensure_bound_to_project(project) {
            return;
        }
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        let Some(doc) = project.documents.get(&rel) else {
            return;
        };
        let mod_name = canonical_module_name(&rel);
        self.service
            .set_project_module_source(&rel, mod_name.as_deref(), &doc.source);
        let has_buf = self
            .buffers
            .get(&rel)
            .is_some_and(|b| !b.read_only && !is_builtin_uri(&rel) && b.kind == DocumentKind::Hks);
        if has_buf || self.service.snapshot(&rel).is_some() {
            let snap = self.service.update_for_editor(
                &rel,
                DocumentKind::Hks,
                mod_name.as_deref(),
                &doc.source,
            );
            if has_buf {
                let new_diags = snap.diagnostics.clone();
                let new_templates = snap.text_templates.clone();
                let new_inlay_hints = snap.inlay_hints.clone();
                let new_highlights = overlay_template_highlights(
                    &doc.source,
                    snap.highlights.clone(),
                    &new_templates,
                );
                if let Some(entry) = self.buffers.get_mut(&rel) {
                    entry.buffer.replace_all_text(&doc.source, false);
                    entry.diagnostics = new_diags;
                    entry.highlights = new_highlights;
                    entry.text_templates = new_templates;
                    entry.set_synced_inlay_hints(new_inlay_hints);
                    entry.lsp_synced = true;
                    entry.project_synced = true;
                    entry.diag_revision = entry.diag_revision.wrapping_add(1);
                    entry.dirty = doc.dirty;
                    entry.synced_project_revision = project.revision;
                }
                self.tabs_dirty = true;
                self.tree_dirty = true;
                self.content_dirty = true;
                self.overlay_dirty = true;
            }
        }
    }

    /// Returns `(current_text, is_dirty)` for an open/retained editable `.hson` buffer, if any.
    pub fn hson_buffer_source(&self, rel_path: &str) -> Option<(&str, bool)> {
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        let entry = self.buffers.get(&rel)?;
        if entry.read_only || is_builtin_uri(&rel) || entry.kind != DocumentKind::Hson {
            return None;
        }
        Some((entry.buffer.text(), entry.dirty))
    }

    /// Returns the last-known on-disk baseline source for an open/retained editable `.hson` buffer.
    pub fn hson_disk_source(&self, rel_path: &str) -> Option<&str> {
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        let entry = self.buffers.get(&rel)?;
        if entry.read_only || is_builtin_uri(&rel) || entry.kind != DocumentKind::Hson {
            return None;
        }
        Some(entry.disk_source.as_str())
    }

    /// Returns all normalized project-relative paths of open or dirty-retained `.hson` buffers.
    pub fn open_hson_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .buffers
            .iter()
            .filter(|(p, b)| !b.read_only && !is_builtin_uri(p) && b.kind == DocumentKind::Hson)
            .map(|(p, _)| p.clone())
            .collect();
        paths.sort();
        paths
    }

    /// Updates an open/retained `.hson` buffer in-place from an in-memory edit or Undo/Redo
    /// (preserving open tabs, cursor, scroll, and dirty tracking relative to `disk_source`).
    pub fn apply_external_hson_edit(
        &mut self,
        rel_path: &str,
        next_source: &str,
        record_buffer_undo: bool,
    ) {
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        let has_buf = self.buffers.get(&rel).is_some_and(|b| {
            !b.read_only && !is_builtin_uri(&rel) && b.kind == DocumentKind::Hson
        });
        if !has_buf && self.service.snapshot(&rel).is_none() {
            return;
        }
        let snap = self
            .service
            .update_for_editor(&rel, DocumentKind::Hson, None, next_source);
        if has_buf {
            let new_diags = snap.diagnostics.clone();
            let new_highlights = snap.highlights.clone();
            let new_templates = snap.text_templates.clone();
            let new_inlay_hints = snap.inlay_hints.clone();
            if let Some(entry) = self.buffers.get_mut(&rel) {
                entry.buffer.replace_all_text(next_source, record_buffer_undo);
                entry.diagnostics = new_diags;
                entry.highlights = new_highlights;
                entry.text_templates = new_templates;
                entry.set_synced_inlay_hints(new_inlay_hints);
                entry.lsp_synced = true;
                entry.project_synced = true;
                entry.diag_revision = entry.diag_revision.wrapping_add(1);
                entry.dirty = entry.buffer.text() != entry.disk_source;
            }
            self.hson_burst_active_paths.remove(&rel);
            self.tabs_dirty = true;
            self.tree_dirty = true;
            self.content_dirty = true;
            self.overlay_dirty = true;
        }
    }

    /// Synchronizes a single open/retained `.hson` buffer into [`EditorProject::hson_documents`],
    /// recording one Undo baseline at the start of a manual typing burst and updating the live
    /// working copy on subsequent keystrokes within that burst.
    pub fn sync_hson_edit_to_project(
        &mut self,
        project: &mut EditorProject,
        rel_path: &str,
    ) -> Result<(), String> {
        if !self.ensure_bound_to_project(project) {
            return Ok(());
        }
        let valid_rel = project.validate_project_rel_path(rel_path)?;
        let burst_recorded = self.hson_burst_active_paths.contains(&valid_rel);
        let Some((text, disk_source)) =
            self.buffers.get_mut(&valid_rel).and_then(|entry| {
                if entry.read_only
                    || is_builtin_uri(&valid_rel)
                    || entry.kind != DocumentKind::Hson
                {
                    return None;
                }
                let text = entry.buffer.text().to_string();
                entry.dirty = text != entry.disk_source;
                Some((text, entry.disk_source.clone()))
            })
        else {
            return Ok(());
        };

        if !burst_recorded {
            let base = project
                .hson_document(&valid_rel)
                .map(|h| h.source.clone())
                .unwrap_or_else(|| disk_source.clone());
            if text != base {
                project.apply_hson_edit(&valid_rel, Some(&base), text)?;
                self.hson_burst_active_paths.insert(valid_rel.clone());
                if let Some(entry) = self.buffers.get_mut(&valid_rel) {
                    entry.project_synced = true;
                    entry.synced_project_revision = project.revision;
                }
            } else {
                project.sync_hson_working_copy(&valid_rel, &text)?;
                if let Some(entry) = self.buffers.get_mut(&valid_rel) {
                    entry.project_synced = true;
                    entry.synced_project_revision = project.revision;
                }
            }
        } else {
            project.sync_hson_working_copy(&valid_rel, &text)?;
            project.mark_draft_dirty();
            project.bump();
            if let Some(entry) = self.buffers.get_mut(&valid_rel) {
                entry.project_synced = true;
                entry.synced_project_revision = project.revision;
            }
        }
        Ok(())
    }

    /// Synchronizes all dirty/unsynced `.hson` buffers into [`EditorProject::hson_documents`]
    /// and closes any open manual typing burst, surfacing path/validation errors rather than
    /// discarding them.
    pub fn flush_dirty_hson_to_project(
        &mut self,
        project: &mut EditorProject,
    ) -> Result<(), String> {
        if !self.ensure_bound_to_project(project) {
            return Ok(());
        }
        let targets: Vec<String> = self
            .buffers
            .iter()
            .filter(|(rel, buf)| {
                !buf.read_only
                    && !is_builtin_uri(rel)
                    && buf.kind == DocumentKind::Hson
                    && (buf.dirty
                        || !buf.project_synced
                        || self.hson_burst_active_paths.contains(rel.as_str()))
            })
            .map(|(rel, _)| rel.clone())
            .collect();

        let mut first_err: Option<String> = None;
        for rel in targets {
            match self.sync_hson_edit_to_project(project, &rel) {
                Ok(()) => {
                    self.hson_burst_active_paths.remove(&rel);
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Synchronizes ONLY the single `.hson` document `rel_path` from [`EditorProject`] into
    /// `ScriptEditorState` (used by targeted Undo/Redo so unrelated open `.hson` buffers with
    /// newer manual edits are never touched — P0-D).
    pub fn sync_single_hson_from_project(&mut self, project: &EditorProject, rel_path: &str) {
        if !self.ensure_bound_to_project(project) {
            return;
        }
        let Ok(valid_rel) = project.validate_project_rel_path(rel_path) else {
            return;
        };
        let Some((source, disk_source, is_dirty)) = project
            .hson_documents
            .get(&valid_rel)
            .map(|hdoc| (hdoc.source.clone(), hdoc.disk_source.clone(), hdoc.dirty))
        else {
            return;
        };
        let has_editable_hson = self.buffers.get(&valid_rel).is_some_and(|b| {
            !b.read_only && !is_builtin_uri(&valid_rel) && b.kind == DocumentKind::Hson
        });
        if !has_editable_hson {
            return;
        }
        let needs_text_sync = self
            .buffers
            .get(&valid_rel)
            .is_some_and(|entry| entry.buffer.text() != source);
        if let Some(entry) = self.buffers.get_mut(&valid_rel) {
            entry.disk_source = disk_source;
            entry.project_synced = true;
        }
        self.hson_burst_active_paths.remove(&valid_rel);
        if needs_text_sync {
            self.apply_external_hson_edit(&valid_rel, &source, false);
        } else if let Some(entry) = self.buffers.get_mut(&valid_rel)
            && entry.dirty != is_dirty
        {
            entry.dirty = is_dirty;
            self.tabs_dirty = true;
            self.tree_dirty = true;
        }
    }

    /// Synchronizes ONLY the exact document undone or redone by [`EditorProject::undo_active_with_target`]
    /// or [`EditorProject::redo_active_with_target`], leaving all other open buffers untouched (P0-D).
    pub fn sync_undo_target_from_project(
        &mut self,
        project: &EditorProject,
        target: &crate::model::project::UndoTargetDoc,
    ) {
        match target {
            crate::model::project::UndoTargetDoc::Hks(path) => {
                self.sync_hks_buffer_from_project(project, path);
            }
            crate::model::project::UndoTargetDoc::Hson(path) => {
                self.sync_single_hson_from_project(project, path);
            }
            crate::model::project::UndoTargetDoc::Batch(items) => {
                for item in items {
                    self.sync_undo_target_from_project(project, item);
                }
            }
        }
    }

    /// Updates `disk_source` and `dirty` flags on open `.hson` buffers after `EditorProject`
    /// saves dirty files, without ever overwriting unsynchronized newer buffer text.
    pub fn sync_all_hson_saved_state_from_project(&mut self, project: &EditorProject) {
        if !self.is_bound_to_project(project) {
            return;
        }
        let mut changed = false;
        for (rel, entry) in &mut self.buffers {
            if entry.read_only || is_builtin_uri(rel) || entry.kind != DocumentKind::Hson {
                continue;
            }
            if let Some(hdoc) = project.hson_documents.get(rel) {
                entry.disk_source = hdoc.disk_source.clone();
                let next_dirty = entry.buffer.text() != entry.disk_source;
                if entry.dirty != next_dirty {
                    entry.dirty = next_dirty;
                    changed = true;
                }
                if entry.buffer.text() == hdoc.source {
                    entry.project_synced = true;
                    self.hson_burst_active_paths.remove(rel);
                }
            }
        }
        if changed {
            self.tabs_dirty = true;
            self.tree_dirty = true;
        }
    }

    /// Conflict-safe synchronization of open/retained `.hson` buffers from
    /// [`EditorProject::hson_documents`]: never overwrites a buffer carrying unsynchronized
    /// manual edits (`!entry.project_synced`).
    pub fn sync_open_hson_from_project(&mut self, project: &EditorProject) {
        if !self.ensure_bound_to_project(project) {
            return;
        }
        let tracked: Vec<String> = project
            .hson_documents
            .keys()
            .filter(|rel| {
                self.buffers.get(*rel).is_some_and(|b| {
                    !b.read_only
                        && !is_builtin_uri(rel)
                        && b.kind == DocumentKind::Hson
                        && b.project_synced
                })
            })
            .cloned()
            .collect();

        for rel in tracked {
            self.sync_single_hson_from_project(project, &rel);
        }
    }

    /// Marks an open/retained `.hson` buffer as saved against `saved_source` on disk.
    pub fn mark_hson_buffer_saved(&mut self, rel_path: &str, saved_source: &str) {
        let rel = rel_path
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        if let Some(entry) = self.buffers.get_mut(&rel)
            && !entry.read_only
            && !is_builtin_uri(&rel)
            && entry.kind == DocumentKind::Hson
        {
            entry.disk_source = saved_source.to_string();
            entry.dirty = entry.buffer.text() != entry.disk_source;
            self.tabs_dirty = true;
            self.tree_dirty = true;
        }
    }

    /// Returns true if any open editable buffer (`.hson` or un-flushed `.hks`) has unsaved edits.
    pub fn has_dirty_hson_buffers(&self) -> bool {
        self.buffers.values().any(|b| {
            !b.read_only && b.dirty && (b.kind == DocumentKind::Hson || !b.project_synced)
        })
    }

    /// Immediately flushes any debounced `.hks` and `.hson` edits from the Script Code Editor back
    /// into `EditorProject` and refreshes the story graph so Save / Play / Undo / Story tab always
    /// observe 100% up-to-date document text.
    pub fn flush_pending_edits(&mut self, project: &mut EditorProject) -> bool {
        self.pending_project_refresh = None;
        if !self.ensure_bound_to_project(project) {
            return false;
        }
        let dirty_hks_paths: Vec<String> = self
            .buffers
            .iter()
            .filter(|(p, b)| {
                !b.read_only
                    && !is_builtin_uri(p)
                    && b.kind == DocumentKind::Hks
                    && !b.project_synced
            })
            .map(|(p, _)| p.clone())
            .collect();
        let pending_hson_paths: Vec<String> = self
            .buffers
            .iter()
            .filter(|(p, b)| {
                !b.read_only
                    && !is_builtin_uri(p)
                    && b.kind == DocumentKind::Hson
                    && (!b.project_synced || self.hson_burst_active_paths.contains(p.as_str()))
            })
            .map(|(p, _)| p.clone())
            .collect();

        let mut any_changed = false;
        for path in &dirty_hks_paths {
            let Some(text) = self.buffers.get(path).map(|e| e.buffer.text().to_string()) else {
                continue;
            };
            if sync_edit_to_project(project, path, &text) {
                project.refresh_script_cache(path);
                any_changed = true;
            }
        }
        if any_changed {
            if let Some(active) = project.active_tab.clone()
                && let Some(doc) = project.documents.get_mut(&active)
            {
                doc.ensure_parsed();
            }
            project.rebuild_graph();
        }
        for path in &dirty_hks_paths {
            if let Some(entry) = self.buffers.get_mut(path) {
                entry.project_synced = true;
                entry.synced_project_revision = project.revision;
            }
        }

        let mut hson_flushed = false;
        for rel in &pending_hson_paths {
            match self.sync_hson_edit_to_project(project, rel) {
                Ok(()) => {
                    self.hson_burst_active_paths.remove(rel);
                    hson_flushed = true;
                }
                Err(err) => {
                    project.log_error(err);
                    project.bump();
                }
            }
        }

        self.indexed_project_revision = project.revision;
        any_changed || hson_flushed
    }

    /// Ensures the active document has up-to-date full LSP AST/diagnostics in `self.service`.
    pub fn ensure_active_lsp_synced(&mut self) {
        let Some(path) = self.active_file.clone() else {
            return;
        };
        let needs_sync = self
            .buffers
            .get(&path)
            .is_some_and(|e| !e.lsp_synced);
        if !needs_sync {
            return;
        }
        let Some((kind, text)) = self
            .buffers
            .get(&path)
            .map(|e| (e.kind, e.buffer.text().to_string()))
        else {
            return;
        };
        let mod_name = (kind == DocumentKind::Hks)
            .then(|| canonical_module_name(&path))
            .flatten();
        let snap = self
            .service
            .update_for_editor(&path, kind, mod_name.as_deref(), &text);
        let new_diags = snap.diagnostics.clone();
        let new_templates = snap.text_templates.clone();
        let new_inlay_hints = snap.inlay_hints.clone();
        let new_highlights = if kind == DocumentKind::Hks {
            overlay_template_highlights(&text, snap.highlights.clone(), &new_templates)
        } else {
            snap.highlights.clone()
        };
        let mut diag_counts_changed = false;
        if let Some(entry) = self.buffers.get_mut(&path) {
            let old_counts = diag_error_warn_counts(&entry.diagnostics);
            let new_counts = diag_error_warn_counts(&new_diags);
            diag_counts_changed = old_counts != new_counts;
            entry.diagnostics = new_diags;
            entry.highlights = new_highlights;
            entry.text_templates = new_templates;
            entry.set_synced_inlay_hints(new_inlay_hints);
            entry.lsp_synced = true;
            entry.diag_revision = entry.diag_revision.wrapping_add(1);
        }
        self.pending_lsp_refresh = None;
        self.content_dirty = true;
        self.overlay_dirty = true;
        if diag_counts_changed {
            self.tree_dirty = true;
        }
    }

    /// Saves all dirty `.hson` buffers through [`EditorProject::validate_project_rel_path`] and
    /// [`EditorProject::save_all_dirty`] (eliminating unbounded path joins and predictable temp
    /// filenames in `ScriptEditorState`).
    pub fn save_dirty_hson_buffers(&mut self, project: &mut EditorProject) -> Result<usize, String> {
        if !self.ensure_bound_to_project(project) {
            return Ok(0);
        }
        let dirty_hson_paths: Vec<String> = self
            .buffers
            .iter()
            .filter(|(rel, buf)| {
                !buf.read_only
                    && !is_builtin_uri(rel)
                    && buf.kind == DocumentKind::Hson
                    && buf.dirty
            })
            .map(|(rel, _)| rel.clone())
            .collect();
        if dirty_hson_paths.is_empty() {
            return Ok(0);
        }

        let flush_res = self.flush_dirty_hson_to_project(project);
        let save_res = project.save_all_dirty();

        let mut saved = 0usize;
        let mut saved_character_file = false;
        for rel in &dirty_hson_paths {
            let saved_in_project = project
                .validate_project_rel_path(rel)
                .ok()
                .and_then(|valid| project.hson_documents.get(&valid))
                .filter(|hdoc| !hdoc.dirty)
                .map(|hdoc| hdoc.disk_source.clone());
            if let Some(saved_disk) = saved_in_project
                && let Some(buf) = self.buffers.get_mut(rel)
                && buf.buffer.text() == saved_disk
            {
                buf.disk_source = saved_disk;
                buf.dirty = false;
                buf.project_synced = true;
                self.hson_burst_active_paths.remove(rel);
                saved += 1;
                if rel.starts_with("characters/") {
                    saved_character_file = true;
                }
            }
        }

        if saved > 0 {
            self.tabs_dirty = true;
            self.tree_dirty = true;
            if saved_character_file {
                project.refresh_assets();
            }
            project.log_info(format!("Saved {saved} data file(s)"));
        }

        if let Err(err) = flush_res {
            return Err(err);
        }
        save_res.map(|_| saved)
    }

    /// Opens a file (`.hks`, `.hson`, or read-only `builtin://*.hks`) in the code editor and
    /// optionally jumps to a 1-based line.
    pub fn open_file(&mut self, project: &EditorProject, rel_path: &str, line_1based: Option<usize>) {
        self.ensure_bound_to_project(project);
        let rel = rel_path.trim().replace('\\', "/");
        if rel.is_empty() {
            return;
        }
        let is_builtin = is_builtin_uri(&rel);
        let kind = if is_builtin {
            DocumentKind::Hks
        } else {
            document_kind_for_path(&rel)
        };
        if !self.buffers.contains_key(&rel) {
            let (source, disk_source, hson_dirty) = if is_builtin {
                let Some(src) = self.service.builtin_source(&rel) else {
                    return;
                };
                let owned = src.to_string();
                (owned.clone(), owned, false)
            } else if kind == DocumentKind::Hson {
                if let Some(hdoc) = project.hson_document(&rel) {
                    (hdoc.source.clone(), hdoc.disk_source.clone(), hdoc.dirty)
                } else {
                    let on_disk = load_file_source(project, &rel, kind);
                    if let Some(overlay_bytes) = project.psd_overlay.files.get(&rel)
                        && let Ok(overlay_str) = std::str::from_utf8(overlay_bytes)
                    {
                        let overlay_owned = overlay_str.to_string();
                        let is_dirty =
                            cfg!(not(target_arch = "wasm32")) && overlay_owned != on_disk;
                        (overlay_owned, on_disk, is_dirty)
                    } else {
                        (on_disk.clone(), on_disk, false)
                    }
                }
            } else {
                let loaded = load_file_source(project, &rel, kind);
                (loaded.clone(), loaded, false)
            };
            let mod_name = if is_builtin {
                self.service
                    .builtin_canonical_module(&rel)
                    .map(str::to_string)
            } else {
                (kind == DocumentKind::Hks)
                    .then(|| canonical_module_name(&rel))
                    .flatten()
            };
            let snap = self
                .service
                .update_for_editor(&rel, kind, mod_name.as_deref(), &source);
            let diagnostics = snap.diagnostics.clone();
            let text_templates = snap.text_templates.clone();
            let inlay_hints = snap.inlay_hints.clone();
            let highlights = if kind == DocumentKind::Hks {
                overlay_template_highlights(&source, snap.highlights.clone(), &text_templates)
            } else {
                snap.highlights.clone()
            };
            let dirty = if is_builtin {
                false
            } else {
                match kind {
                    DocumentKind::Hks => project.documents.get(&rel).is_some_and(|d| d.dirty),
                    DocumentKind::Hson => hson_dirty,
                }
            };
            let inlay_hints_text =
                if !inlay_hints.is_empty() || source.len() > LARGE_SCRIPT_FAST_PATH_BYTES {
                    source.clone()
                } else {
                    String::new()
                };
            let buf = if is_builtin {
                CodeBuffer::new_read_only(source.clone())
            } else {
                CodeBuffer::new(source)
            };
            let inlay_config = self.inlay_hint_config();
            self.buffers.insert(
                rel.clone(),
                OpenCodeBuffer {
                    kind,
                    buffer: buf,
                    diagnostics,
                    highlights,
                    text_templates,
                    inlay_hints,
                    inlay_hints_text,
                    inlay_hints_rev: 1,
                    inlay_config,
                    lsp_synced: true,
                    project_synced: true,
                    diag_revision: 1,
                    dirty,
                    read_only: is_builtin,
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                    cached_width_rev: 0,
                    cached_width_inlay_key: (0, 0),
                    cached_max_vcols: 0.0,
                    wrap_line_rows: Vec::new(),
                    wrap_line_hashes: Vec::new(),
                    wrap_line_exact: Vec::new(),
                    wrap_row_prefix: Vec::new(),
                    wrap_cache_key: WrapCacheKey::default(),
                    synced_project_revision: project.revision,
                    disk_source,
                },
            );
        }
        if !self.open_tabs.contains(&rel) {
            self.open_tabs.push(rel.clone());
        }
        self.active_file = Some(rel.clone());
        if !is_builtin
            && let Some(parent) = parent_folder(&rel)
        {
            self.selected_folder = Some(parent);
        }
        if let Some(line) = line_1based
            && let Some(entry) = self.buffers.get_mut(&rel)
        {
            entry.buffer.jump_to_line_col(line, 0);
            let target_y = (entry.line_top_doc_y(line.saturating_sub(1)) - 120.0).max(0.0);
            entry.scroll_y = target_y;
        }
        self.completion.close();
        self.reset_caret_blink();
        self.tree_dirty = true;
        self.tabs_dirty = true;
        self.banner_dirty = true;
        self.content_dirty = true;
        self.overlay_dirty = true;
        self.completion_dirty = true;
    }

    pub fn close_tab(&mut self, rel_path: &str) {
        self.open_tabs.retain(|p| p != rel_path);
        // Keep dirty HSON buffers in memory so unsaved edits aren't lost; drop clean/read-only ones.
        let remove_buf = self
            .buffers
            .get(rel_path)
            .is_some_and(|b| b.read_only || !b.dirty);
        if remove_buf {
            self.buffers.remove(rel_path);
            self.service.close(rel_path);
        }
        if self.active_file.as_deref() == Some(rel_path) {
            self.active_file = self.open_tabs.last().cloned();
        }
        self.completion.close();
        self.tabs_dirty = true;
        self.banner_dirty = true;
        self.tree_dirty = true;
        self.content_dirty = true;
        self.overlay_dirty = true;
        self.completion_dirty = true;
    }

    pub(super) fn reset_caret_blink(&mut self) {
        self.caret_blink_timer = 0.0;
        self.caret_visible = true;
    }

    pub(super) fn active_entry(&self) -> Option<(&str, &OpenCodeBuffer)> {
        let path = self.active_file.as_deref()?;
        self.buffers.get(path).map(|b| (path, b))
    }

    pub(super) fn active_entry_mut(&mut self) -> Option<(String, &mut OpenCodeBuffer)> {
        let path = self.active_file.clone()?;
        self.buffers.get_mut(&path).map(|b| (path, b))
    }

    /// Returns memoized occurrence highlights for the symbol/module/function under the cursor.
    pub(super) fn active_document_highlights(&mut self) -> &[DocumentHighlight] {
        let Some(path) = self.active_file.clone() else {
            self.cached_doc_highlights.clear();
            self.cached_doc_highlights_key = None;
            return &[];
        };
        let Some(entry) = self.buffers.get(&path) else {
            self.cached_doc_highlights.clear();
            self.cached_doc_highlights_key = None;
            return &[];
        };
        if entry.kind != DocumentKind::Hks || !entry.lsp_synced {
            self.cached_doc_highlights.clear();
            self.cached_doc_highlights_key = None;
            return &[];
        }
        // Highlight occurrences for a collapsed caret OR a single-line selection (e.g. double-click).
        let query_offset = match entry.buffer.selection_range() {
            None => entry.buffer.cursor,
            Some(sel) => {
                if sel.len() <= 128 && !entry.buffer.text()[sel.clone()].contains('\n') {
                    sel.start
                } else {
                    self.cached_doc_highlights.clear();
                    self.cached_doc_highlights_key = None;
                    return &[];
                }
            }
        };
        let key = (
            path.clone(),
            entry.buffer.revision(),
            entry.diag_revision,
            query_offset,
        );
        if self.cached_doc_highlights_key.as_ref() != Some(&key) {
            self.cached_doc_highlights = self.service.document_highlights(&path, query_offset);
            self.cached_doc_highlights_key = Some(key);
        }
        &self.cached_doc_highlights
    }

    /// Returns the memoized matching bracket pair (or unmatched adjacent bracket) at the caret.
    pub(super) fn active_bracket_pair(&mut self) -> Option<BracketPairMatch> {
        let Some(path) = self.active_file.clone() else {
            self.cached_bracket_pair = None;
            self.cached_bracket_pair_key = None;
            return None;
        };
        let Some(entry) = self.buffers.get(&path) else {
            self.cached_bracket_pair = None;
            self.cached_bracket_pair_key = None;
            return None;
        };
        if !entry.buffer.is_collapsed() {
            return None;
        }
        let cursor = entry.buffer.cursor;
        let key = (path, entry.buffer.revision(), cursor);
        if self.cached_bracket_pair_key.as_ref() != Some(&key) {
            self.cached_bracket_pair = find_bracket_pair(entry.buffer.text(), cursor);
            self.cached_bracket_pair_key = Some(key);
        }
        self.cached_bracket_pair
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl ScriptEditorState {
    pub(in crate::ui) fn edit_file_for_test(
        &mut self,
        project: &mut EditorProject,
        path: &str,
        text: &str,
    ) {
        self.open_file(project, path, None);
        let (active, entry) = self.active_entry_mut().unwrap();
        assert_eq!(active, path);
        entry.buffer.replace_all_text(text, false);
        super::keyboard_ime::after_buffer_mutated(self, project, false, false);
    }
}
