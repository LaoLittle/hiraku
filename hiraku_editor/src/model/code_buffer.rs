//! Pure UTF-8 code buffer with line indexing, range selection, smart word/line selection,
//! auto-indent, comment toggling, undo/redo, IME preedit, and O(log N) per-line syntax slicing.

use std::ops::Range;

use hiraku_lsp::{HighlightKind, HighlightToken};

const MAX_UNDO_ENTRIES: usize = 160;
const INDENT_STR: &str = "    ";
const INDENT_WIDTH: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoalesceKind {
    None,
    InsertChar,
    Backspace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UndoOp {
    start: usize,
    removed: String,
    inserted: String,
    before_anchor: usize,
    before_cursor: usize,
    after_anchor: usize,
    after_cursor: usize,
    coalesce: CoalesceKind,
}

/// One colored byte slice relative to a single line's start offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineHighlightSegment {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

#[derive(Clone, Debug)]
pub struct CodeBuffer {
    text: String,
    line_starts: Vec<usize>,
    pub anchor: usize,
    pub cursor: usize,
    preferred_visual_col: Option<f32>,
    pub preedit: Option<String>,
    undo_stack: Vec<UndoOp>,
    redo_stack: Vec<UndoOp>,
    revision: u64,
    read_only: bool,
}

impl Default for CodeBuffer {
    fn default() -> Self {
        Self::new("")
    }
}

impl CodeBuffer {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = normalize_newlines(&initial.into());
        let line_starts = compute_line_starts(&text);
        Self {
            text,
            line_starts,
            anchor: 0,
            cursor: 0,
            preferred_visual_col: None,
            preedit: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            revision: 1,
            read_only: false,
        }
    }

    /// Creates a read-only code buffer (e.g. for built-in virtual library previews) where
    /// every text mutation and undo/redo operation is strictly blocked while cursor movement
    /// and selection remain fully interactive.
    pub fn new_read_only(initial: impl Into<String>) -> Self {
        let mut buf = Self::new(initial);
        buf.read_only = true;
        buf
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
        if read_only {
            self.preedit = None;
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        !self.read_only && !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.read_only && !self.redo_stack.is_empty()
    }

    /// Replaces buffer text from an external source (e.g. file reload or format), optionally
    /// recording an undo entry so formatting can be undone with `Cmd+Z`.
    pub fn replace_all_text(&mut self, next: &str, record_undo: bool) {
        if self.read_only {
            return;
        }
        let normalized = normalize_newlines(next);
        if normalized == self.text {
            return;
        }
        if record_undo {
            let next_cursor = clamp_to_char_boundary(&normalized, self.cursor);
            self.apply_splice(
                0..self.text.len(),
                &normalized,
                next_cursor,
                next_cursor,
                CoalesceKind::None,
            );
        } else {
            self.undo_stack.clear();
            self.redo_stack.clear();
            self.text = normalized;
            self.line_starts = compute_line_starts(&self.text);
            self.cursor = clamp_to_char_boundary(&self.text, self.cursor);
            self.anchor = self.cursor;
            self.preferred_visual_col = None;
            self.preedit = None;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Byte range of `line` inside `self.text`, excluding any trailing `\n`.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let idx = line.min(self.line_starts.len().saturating_sub(1));
        let start = self.line_starts[idx];
        let mut end = self
            .line_starts
            .get(idx + 1)
            .copied()
            .unwrap_or(self.text.len());
        if end > start && self.text.as_bytes()[end - 1] == b'\n' {
            end -= 1;
        }
        start..end
    }

    pub fn line_str(&self, line: usize) -> &str {
        let r = self.line_range(line);
        &self.text[r]
    }

    /// Maximum visual column width across all lines in the buffer (fast O(1)-per-line ASCII path).
    pub fn max_line_visual_width(&self) -> f32 {
        let bytes = self.text.as_bytes();
        let mut max_w = 0.0f32;
        for line in 0..self.line_count() {
            let r = self.line_range(line);
            if r.start >= r.end {
                continue;
            }
            let slice = &self.text[r.clone()];
            let w = if slice.is_ascii() && !bytes[r].contains(&b'\t') {
                slice.len() as f32
            } else {
                visual_width_of(slice)
            };
            if w > max_w {
                max_w = w;
            }
        }
        max_w
    }

    /// Converts a UTF-8 byte offset to `(0-based line, 0-based char column)`.
    pub fn offset_to_line_col(&self, offset: usize) -> (usize, usize) {
        let clamped = clamp_to_char_boundary(&self.text, offset);
        let line = self
            .line_starts
            .partition_point(|&start| start <= clamped)
            .saturating_sub(1);
        let start = self.line_starts[line];
        let col = self.text[start..clamped].chars().count();
        (line, col)
    }

    /// Converts a UTF-8 byte offset to `(0-based line, visual monospace cell column)`.
    pub fn offset_to_line_visual_col(&self, offset: usize) -> (usize, f32) {
        let clamped = clamp_to_char_boundary(&self.text, offset);
        let line = self
            .line_starts
            .partition_point(|&start| start <= clamped)
            .saturating_sub(1);
        let start = self.line_starts[line];
        let vcol = visual_width_of(&self.text[start..clamped]);
        (line, vcol)
    }

    /// Converts `(0-based line, 0-based char column)` into a valid UTF-8 byte offset.
    pub fn line_col_to_offset(&self, line: usize, col: usize) -> usize {
        let range = self.line_range(line);
        let slice = &self.text[range.clone()];
        match slice.char_indices().nth(col) {
            Some((rel, _)) => range.start + rel,
            None => range.end,
        }
    }

    /// Converts `(0-based line, visual monospace cell column)` into the nearest UTF-8 byte offset.
    pub fn line_visual_col_to_offset(&self, line: usize, target_vcol: f32) -> usize {
        let range = self.line_range(line);
        let slice = &self.text[range.clone()];
        if target_vcol <= 0.0 {
            return range.start;
        }
        let mut acc = 0.0f32;
        for (rel, ch) in slice.char_indices() {
            let w = char_visual_width(ch, acc);
            if target_vcol < acc + w * 0.5 {
                return range.start + rel;
            }
            acc += w;
        }
        range.end
    }

    pub fn selection_range(&self) -> Option<Range<usize>> {
        if self.anchor == self.cursor {
            None
        } else {
            Some(self.anchor.min(self.cursor)..self.anchor.max(self.cursor))
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection_range().map(|r| &self.text[r])
    }

    pub fn is_collapsed(&self) -> bool {
        self.anchor == self.cursor
    }

    pub fn set_cursor(&mut self, byte_offset: usize, extend: bool) {
        let clamped = clamp_to_char_boundary(&self.text, byte_offset);
        self.cursor = clamped;
        if !extend {
            self.anchor = clamped;
        }
        self.preferred_visual_col = None;
    }

    pub fn jump_to_line_col(&mut self, line_1based: usize, col_0based: usize) {
        let line = line_1based
            .saturating_sub(1)
            .min(self.line_count().saturating_sub(1));
        let off = self.line_col_to_offset(line, col_0based);
        self.set_cursor(off, false);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
        self.preferred_visual_col = None;
    }

    /// Sets an explicit `(anchor, cursor)` selection range (clamped to char boundaries).
    pub fn set_selection_range(&mut self, anchor: usize, cursor: usize) {
        self.anchor = clamp_to_char_boundary(&self.text, anchor);
        self.cursor = clamp_to_char_boundary(&self.text, cursor);
        self.preferred_visual_col = None;
    }

    /// Selects the word (identifier, CJK run, whitespace run, or punctuation run) at `byte_offset`.
    pub fn select_word_at(&mut self, byte_offset: usize) {
        let range = self.word_range_at(byte_offset);
        self.set_selection_range(range.start, range.end);
    }

    /// Returns the byte range of the line containing `byte_offset`, including its trailing `\n`
    /// if present.
    pub fn line_range_with_newline_at(&self, byte_offset: usize) -> Range<usize> {
        let (line, _) = self.offset_to_line_col(byte_offset);
        let range = self.line_range(line);
        let end_with_nl = if range.end < self.text.len() && self.text.as_bytes()[range.end] == b'\n'
        {
            range.end + 1
        } else {
            range.end
        };
        range.start..end_with_nl
    }

    /// Selects the entire line containing `byte_offset` (including its newline if present).
    pub fn select_line_at(&mut self, byte_offset: usize) {
        let range = self.line_range_with_newline_at(byte_offset);
        self.set_selection_range(range.start, range.end);
    }

    pub fn word_range_at(&self, byte_offset: usize) -> Range<usize> {
        let clamped = clamp_to_char_boundary(&self.text, byte_offset);
        if self.text.is_empty() {
            return 0..0;
        }
        let right = self.text[clamped..].chars().next().filter(|&ch| ch != '\n');
        let left = self.text[..clamped]
            .char_indices()
            .next_back()
            .filter(|&(_, ch)| ch != '\n');

        let is_word = |ch: char| matches!(char_word_class(ch), WordClass::Ident | WordClass::Cjk);
        // Prefer an identifier/CJK word on the right, or immediately on the left if the click
        // landed on the right edge of a word (e.g., between `foo` and `(`).
        let (pivot_start, pivot_ch) = match (right, left) {
            (Some(ch), _) if is_word(ch) => (clamped, ch),
            (_, Some((i, ch))) if is_word(ch) => (i, ch),
            (Some(ch), _) => (clamped, ch),
            (_, Some((i, ch))) => (i, ch),
            (None, None) => return clamped..clamped,
        };
        let cls = char_word_class(pivot_ch);
        let mut start = pivot_start;
        for (i, ch) in self.text[..pivot_start].char_indices().rev() {
            if ch == '\n' || char_word_class(ch) != cls {
                break;
            }
            start = i;
        }
        let mut end = pivot_start + pivot_ch.len_utf8();
        for ch in self.text[end..].chars() {
            if ch == '\n' || char_word_class(ch) != cls {
                break;
            }
            end += ch.len_utf8();
        }
        start..end
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some(sel) = self.selection_range() {
            self.anchor = sel.start;
            self.cursor = sel.start;
            self.preferred_visual_col = None;
            return;
        }
        if let Some((prev, _)) = self.text[..self.cursor].char_indices().next_back() {
            self.set_cursor(prev, extend);
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some(sel) = self.selection_range() {
            self.anchor = sel.end;
            self.cursor = sel.end;
            self.preferred_visual_col = None;
            return;
        }
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            self.set_cursor(self.cursor + ch.len_utf8(), extend);
        }
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let target = self.prev_word_boundary(self.cursor);
        self.set_cursor(target, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let target = self.next_word_boundary(self.cursor);
        self.set_cursor(target, extend);
    }

    pub fn move_up(&mut self, extend: bool) {
        let (line, vcol) = self.offset_to_line_visual_col(self.cursor);
        let pref = self.preferred_visual_col.unwrap_or(vcol);
        if line == 0 {
            self.set_cursor(0, extend);
        } else {
            let next = self.line_visual_col_to_offset(line - 1, pref);
            self.cursor = next;
            if !extend {
                self.anchor = next;
            }
            self.preferred_visual_col = Some(pref);
        }
    }

    pub fn move_down(&mut self, extend: bool) {
        let (line, vcol) = self.offset_to_line_visual_col(self.cursor);
        let pref = self.preferred_visual_col.unwrap_or(vcol);
        if line + 1 >= self.line_count() {
            self.set_cursor(self.text.len(), extend);
        } else {
            let next = self.line_visual_col_to_offset(line + 1, pref);
            self.cursor = next;
            if !extend {
                self.anchor = next;
            }
            self.preferred_visual_col = Some(pref);
        }
    }

    pub fn page_move(&mut self, delta_lines: isize, extend: bool) {
        let (line, vcol) = self.offset_to_line_visual_col(self.cursor);
        let pref = self.preferred_visual_col.unwrap_or(vcol);
        let max_line = self.line_count().saturating_sub(1);
        let next_line = (line as isize + delta_lines).clamp(0, max_line as isize) as usize;
        let next = self.line_visual_col_to_offset(next_line, pref);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
        self.preferred_visual_col = Some(pref);
    }

    /// Smart Home: toggles between first non-whitespace char on the line and column 0.
    pub fn move_line_start(&mut self, extend: bool) {
        let (line, _) = self.offset_to_line_col(self.cursor);
        let range = self.line_range(line);
        let line_text = &self.text[range.clone()];
        let first_non_ws = line_text
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(i, _)| range.start + i)
            .unwrap_or(range.start);
        let target = if self.cursor == first_non_ws {
            range.start
        } else {
            first_non_ws
        };
        self.set_cursor(target, extend);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        let (line, _) = self.offset_to_line_col(self.cursor);
        let end = self.line_range(line).end;
        self.set_cursor(end, extend);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.set_cursor(0, extend);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.set_cursor(self.text.len(), extend);
    }

    pub fn insert_text(&mut self, raw: &str) {
        if self.read_only {
            return;
        }
        let s = normalize_newlines(raw);
        if s.is_empty() {
            return;
        }
        let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
        let next_cursor = range.start + s.len();
        let coalesce = if range.is_empty()
            && s.chars().count() == 1
            && !s.chars().next().unwrap().is_whitespace()
        {
            CoalesceKind::InsertChar
        } else {
            CoalesceKind::None
        };
        self.apply_splice(range, &s, next_cursor, next_cursor, coalesce);
    }

    /// Inserts a single typed character with IDE-style auto-closing pairs for `()`, `[]`, `{}`,
    /// and `""`:
    /// - When text is selected and `ch` is an opening delimiter, wraps the selection cleanly.
    /// - When collapsed and typing a closing delimiter (`)`, `]`, `}`, `"`) that already sits
    ///   immediately after the cursor, skips over it instead of duplicating it.
    /// - When collapsed and typing an opening delimiter (`(`, `[`, `{`, `"`) before a
    ///   non-identifier character (when `allow_auto_close` is true), inserts the matching pair
    ///   and keeps the cursor inside it.
    pub fn insert_char_with_auto_pairs(&mut self, ch: char, allow_auto_close: bool) {
        if self.read_only {
            return;
        }
        let closing = match ch {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            '"' => Some('"'),
            _ => None,
        };

        // 1. Wrap non-empty selection when typing an opening delimiter.
        if allow_auto_close
            && let Some(close) = closing
            && let Some(sel) = self.selection_range()
        {
            let selected = self.text[sel.clone()].to_string();
            let mut wrapped = String::with_capacity(selected.len() + ch.len_utf8() + close.len_utf8());
            wrapped.push(ch);
            wrapped.push_str(&selected);
            wrapped.push(close);
            let inner_start = sel.start + ch.len_utf8();
            let inner_end = inner_start + selected.len();
            self.apply_splice(sel, &wrapped, inner_start, inner_end, CoalesceKind::None);
            return;
        }

        // 2. Skip over an existing closing delimiter immediately after the cursor.
        if self.is_collapsed() && matches!(ch, ')' | ']' | '}' | '"') {
            let next_ch = self.text[self.cursor..].chars().next();
            let prev_is_escape = ch == '"'
                && self.text[..self.cursor]
                    .chars()
                    .rev()
                    .take_while(|&c| c == '\\')
                    .count()
                    % 2
                    == 1;
            if next_ch == Some(ch) && !prev_is_escape {
                self.set_cursor(self.cursor + ch.len_utf8(), false);
                return;
            }
        }

        // 3. Auto-close opening delimiter when collapsed and followed by a safe boundary.
        if self.is_collapsed()
            && allow_auto_close
            && let Some(close) = closing
        {
            let prev_ch = self.text[..self.cursor].chars().next_back();
            let next_ch = self.text[self.cursor..].chars().next();
            let next_is_word = next_ch.is_some_and(|c| c.is_alphanumeric() || c == '_');
            let should_pair = if ch == '"' {
                let prev_blocks = prev_ch
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '\\' || c == '"');
                let next_blocks = next_is_word || next_ch == Some('"');
                !prev_blocks && !next_blocks
            } else {
                !next_is_word
            };
            if should_pair {
                let mut pair = String::with_capacity(ch.len_utf8() + close.len_utf8());
                pair.push(ch);
                pair.push(close);
                let cur = self.cursor;
                let inside = cur + ch.len_utf8();
                self.apply_splice(cur..cur, &pair, inside, inside, CoalesceKind::None);
                return;
            }
        }

        let mut buf = [0u8; 4];
        self.insert_text(ch.encode_utf8(&mut buf));
    }

    /// JetBrains-style Smart Backspace:
    /// 1. Deletes selected text if a selection is active.
    /// 2. Deletes an empty auto-closed delimiter pair (`()`, `[]`, `{}`, `""`) atomically.
    /// 3. At column 0 directly below a whitespace-only line, removes that entire blank line + newline.
    /// 4. Inside leading indentation:
    ///    - If indented past the line's proper indent position, snaps back to the proper indent.
    ///    - On a whitespace-only line (when already at or before proper indent and not on line 0),
    ///      deletes the indentation and preceding newline in one step, jumping to the end of the previous line.
    ///    - On a non-blank code line (when at or before proper indent), unindents by one indent stop.
    /// 5. Otherwise deletes a single character with normal undo coalescing.
    pub fn smart_backspace(&mut self) {
        if self.read_only {
            return;
        }
        if !self.is_collapsed() {
            self.backspace();
            return;
        }
        if self.cursor == 0 {
            return;
        }

        // 1. Empty auto-closed delimiter pair deletion (`()`, `[]`, `{}`, `""`).
        let prev = self.text[..self.cursor].char_indices().next_back();
        let next = self.text[self.cursor..].chars().next();
        if let (Some((prev_idx, p)), Some(n)) = (prev, next)
            && matches!((p, n), ('(', ')') | ('[', ']') | ('{', '}') | ('"', '"'))
        {
            let end = self.cursor + n.len_utf8();
            self.apply_splice(prev_idx..end, "", prev_idx, prev_idx, CoalesceKind::None);
            return;
        }

        let (line, _) = self.offset_to_line_col(self.cursor);
        let line_r = self.line_range(line);

        // 2. Column 0 directly below a whitespace-only line: remove that whole blank line + `\n`.
        if self.cursor == line_r.start && line > 0 {
            let prev_r = self.line_range(line - 1);
            if !prev_r.is_empty()
                && self.text[prev_r.clone()]
                    .bytes()
                    .all(|b| b == b' ' || b == b'\t')
            {
                let start = prev_r.start;
                self.apply_splice(start..self.cursor, "", start, start, CoalesceKind::None);
                return;
            }
            self.backspace();
            return;
        }

        // 3. Inside leading indentation (only spaces/tabs from line start to cursor).
        let prefix = &self.text[line_r.start..self.cursor];
        if !prefix.is_empty() && prefix.bytes().all(|b| b == b' ' || b == b'\t') {
            let suffix = &self.text[self.cursor..line_r.end];
            let cur_col = leading_indent_columns(prefix);
            let proper_col = self.proper_indent_for_line(line, suffix);
            let line_is_blank = suffix.trim().is_empty();

            if cur_col > proper_col {
                let (keep_len, pad) = indent_prefix_for_target_col(prefix, proper_col);
                let splice_start = line_r.start + keep_len;
                let next_cur = splice_start + pad.len();
                self.apply_splice(
                    splice_start..self.cursor,
                    &pad,
                    next_cur,
                    next_cur,
                    CoalesceKind::None,
                );
                return;
            }

            if line_is_blank && line > 0 {
                // Jump straight to the end of the previous line (removing `\n` + blank line whitespace).
                let start = line_r.start - 1;
                self.apply_splice(start..line_r.end, "", start, start, CoalesceKind::None);
                return;
            }

            let target_col = ((cur_col - 1) / INDENT_WIDTH) * INDENT_WIDTH;
            let (keep_len, pad) = indent_prefix_for_target_col(prefix, target_col);
            let splice_start = line_r.start + keep_len;
            let next_cur = splice_start + pad.len();
            self.apply_splice(
                splice_start..self.cursor,
                &pad,
                next_cur,
                next_cur,
                CoalesceKind::None,
            );
            return;
        }

        self.backspace();
    }

    /// Backspace that also deletes an empty auto-closed delimiter pair (`()`, `[]`, `{}`, `""`)
    /// in one atomic undo step when the cursor is directly between them.
    pub fn backspace_with_auto_pairs(&mut self) {
        self.smart_backspace();
    }

    fn proper_indent_for_line(&self, line: usize, suffix_after_cursor: &str) -> usize {
        for prev in (0..line).rev() {
            let prev_str = self.line_str(prev);
            if prev_str.trim().is_empty() {
                continue;
            }
            let prev_indent = leading_indent_columns(prev_str);
            let prev_code = strip_line_comment_outside_strings(prev_str).trim_end();
            let opens_block = prev_code.ends_with('{')
                || prev_code.ends_with('(')
                || prev_code.ends_with('[');
            let starts_closer = suffix_after_cursor
                .trim_start()
                .starts_with(['}', ')', ']']);
            return match (opens_block, starts_closer) {
                (true, false) => prev_indent + INDENT_WIDTH,
                (true, true) => prev_indent,
                (false, true) => prev_indent.saturating_sub(INDENT_WIDTH),
                (false, false) => prev_indent,
            };
        }
        0
    }

    /// Inserts a newline preserving the current line's indentation, with smart extra indent
    /// after `{` and balanced closing line when pressing Enter between `{` and `}`.
    pub fn insert_newline_auto_indent(&mut self) {
        if self.read_only {
            return;
        }
        let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
        let pos = range.start;
        let (line, _) = self.offset_to_line_col(pos);
        let line_r = self.line_range(line);
        let base_indent: String = self.text[line_r.start..pos]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let prev_non_ws = self.text[line_r.start..pos]
            .chars()
            .rev()
            .find(|c| !c.is_whitespace());
        let (end_line, _) = self.offset_to_line_col(range.end);
        let end_line_r = self.line_range(end_line);
        let next_non_ws = self.text[range.end..end_line_r.end]
            .chars()
            .find(|c| !c.is_whitespace());

        let (insertion, cursor_delta) = if prev_non_ws == Some('{') && next_non_ws == Some('}') {
            let inner = format!("\n{base_indent}{INDENT_STR}");
            let full = format!("{inner}\n{base_indent}");
            (full, inner.len())
        } else if prev_non_ws == Some('{') {
            let inner = format!("\n{base_indent}{INDENT_STR}");
            let len = inner.len();
            (inner, len)
        } else {
            let inner = format!("\n{base_indent}");
            let len = inner.len();
            (inner, len)
        };

        let next = pos + cursor_delta;
        self.apply_splice(range, &insertion, next, next, CoalesceKind::None);
    }

    pub fn backspace(&mut self) {
        if self.read_only {
            return;
        }
        if let Some(sel) = self.selection_range() {
            let next = sel.start;
            self.apply_splice(sel, "", next, next, CoalesceKind::None);
            return;
        }
        if let Some((prev, ch)) = self.text[..self.cursor].char_indices().next_back() {
            let coalesce = if ch != '\n' {
                CoalesceKind::Backspace
            } else {
                CoalesceKind::None
            };
            self.apply_splice(prev..self.cursor, "", prev, prev, coalesce);
        }
    }

    pub fn delete(&mut self) {
        if self.read_only {
            return;
        }
        if let Some(sel) = self.selection_range() {
            let next = sel.start;
            self.apply_splice(sel, "", next, next, CoalesceKind::None);
            return;
        }
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            let cur = self.cursor;
            self.apply_splice(cur..cur + ch.len_utf8(), "", cur, cur, CoalesceKind::None);
        }
    }

    pub fn backspace_word(&mut self) {
        if self.read_only {
            return;
        }
        if self.selection_range().is_some() {
            self.backspace();
            return;
        }
        let target = self.prev_word_boundary(self.cursor);
        if target < self.cursor {
            self.apply_splice(target..self.cursor, "", target, target, CoalesceKind::None);
        }
    }

    pub fn delete_word(&mut self) {
        if self.read_only {
            return;
        }
        if self.selection_range().is_some() {
            self.delete();
            return;
        }
        let target = self.next_word_boundary(self.cursor);
        if target > self.cursor {
            let cur = self.cursor;
            self.apply_splice(cur..target, "", cur, cur, CoalesceKind::None);
        }
    }

    /// Inserts 4 spaces when collapsed (or single-line partial selection), or indents every
    /// line covered by a multi-line selection.
    pub fn indent_or_tab(&mut self) {
        if self.read_only {
            return;
        }
        let Some(sel) = self.selection_range() else {
            self.insert_text(INDENT_STR);
            return;
        };
        let (start_line, _) = self.offset_to_line_col(sel.start);
        let (end_line, _) = self.offset_to_line_col(sel.end.saturating_sub(1).max(sel.start));
        if start_line == end_line {
            self.insert_text(INDENT_STR);
            return;
        }
        let block_start = self.line_starts[start_line];
        let block_end = self.line_range(end_line).end;
        let mut replacement =
            String::with_capacity((block_end - block_start) + (end_line - start_line + 1) * INDENT_WIDTH);
        let mut new_anchor = self.anchor;
        let mut new_cursor = self.cursor;
        for line in start_line..=end_line {
            let lr = self.line_range(line);
            if line > start_line {
                replacement.push('\n');
            }
            replacement.push_str(INDENT_STR);
            replacement.push_str(&self.text[lr]);
        }
        for line in (start_line..=end_line).rev() {
            let line_start = self.line_starts[line];
            if new_anchor >= line_start {
                new_anchor += INDENT_WIDTH;
            }
            if new_cursor >= line_start {
                new_cursor += INDENT_WIDTH;
            }
        }
        self.apply_splice(
            block_start..block_end,
            &replacement,
            new_anchor,
            new_cursor,
            CoalesceKind::None,
        );
    }

    /// Outdents the current line or all lines in the active selection by up to 4 leading spaces.
    pub fn unindent(&mut self) {
        if self.read_only {
            return;
        }
        let (start_line, end_line) = self.selected_line_bounds();
        let mut any = false;
        for line in start_line..=end_line {
            if leading_indent_bytes(self.line_str(line)) > 0 {
                any = true;
                break;
            }
        }
        if !any {
            return;
        }
        let block_start = self.line_starts[start_line];
        let block_end = self.line_range(end_line).end;
        let mut replacement = String::with_capacity(block_end - block_start);
        let mut new_anchor = self.anchor;
        let mut new_cursor = self.cursor;
        for line in start_line..=end_line {
            let lr = self.line_range(line);
            let remove = leading_indent_bytes(&self.text[lr.clone()]);
            if line > start_line {
                replacement.push('\n');
            }
            replacement.push_str(&self.text[lr.start + remove..lr.end]);
        }
        for line in (start_line..=end_line).rev() {
            let line_start = self.line_starts[line];
            let remove = leading_indent_bytes(self.line_str(line));
            if remove > 0 {
                if new_anchor > line_start {
                    new_anchor = new_anchor.saturating_sub(remove).max(line_start);
                }
                if new_cursor > line_start {
                    new_cursor = new_cursor.saturating_sub(remove).max(line_start);
                }
            }
        }
        self.apply_splice(
            block_start..block_end,
            &replacement,
            new_anchor,
            new_cursor,
            CoalesceKind::None,
        );
    }

    /// Toggles `// ` line comments across the current line or all selected lines.
    pub fn toggle_line_comment(&mut self) {
        if self.read_only {
            return;
        }
        let (start_line, end_line) = self.selected_line_bounds();
        let all_commented = (start_line..=end_line).all(|line| {
            let trimmed = self.line_str(line).trim_start();
            trimmed.is_empty() || trimmed.starts_with("//")
        });

        let block_start = self.line_starts[start_line];
        let block_end = self.line_range(end_line).end;
        let mut replacement =
            String::with_capacity((block_end - block_start) + (end_line - start_line + 1) * 3);
        let mut new_anchor = self.anchor;
        let mut new_cursor = self.cursor;

        for line in start_line..=end_line {
            let range = self.line_range(line);
            let s = &self.text[range.clone()];
            if line > start_line {
                replacement.push('\n');
            }
            let ws = s.len() - s.trim_start().len();
            if all_commented {
                let rest = &s[ws..];
                let remove = if rest.starts_with("// ") {
                    3
                } else if rest.starts_with("//") {
                    2
                } else {
                    0
                };
                replacement.push_str(&s[..ws]);
                replacement.push_str(&s[ws + remove..]);
            } else if !s.trim().is_empty() {
                replacement.push_str(&s[..ws]);
                replacement.push_str("// ");
                replacement.push_str(&s[ws..]);
            } else {
                replacement.push_str(s);
            }
        }

        for line in (start_line..=end_line).rev() {
            let range = self.line_range(line);
            let s = &self.text[range.clone()];
            let ws = s.len() - s.trim_start().len();
            let pos = range.start + ws;
            if all_commented {
                let rest = &self.text[pos..range.end];
                let remove = if rest.starts_with("// ") {
                    3
                } else if rest.starts_with("//") {
                    2
                } else {
                    0
                };
                if remove > 0 {
                    if new_anchor > pos {
                        new_anchor = new_anchor.saturating_sub(remove).max(pos);
                    }
                    if new_cursor > pos {
                        new_cursor = new_cursor.saturating_sub(remove).max(pos);
                    }
                }
            } else if !s.trim().is_empty() {
                if new_anchor >= pos {
                    new_anchor += 3;
                }
                if new_cursor >= pos {
                    new_cursor += 3;
                }
            }
        }

        self.apply_splice(
            block_start..block_end,
            &replacement,
            new_anchor,
            new_cursor,
            CoalesceKind::None,
        );
    }

    /// Applies an LSP completion replacement span cleanly on UTF-8 boundaries.
    pub fn apply_replacement(&mut self, span: Range<usize>, insert_text: &str) {
        if self.read_only {
            return;
        }
        let start = clamp_to_char_boundary(&self.text, span.start);
        let end = clamp_to_char_boundary(&self.text, span.end).max(start);
        let normalized = normalize_newlines(insert_text);
        let next = start + normalized.len();
        self.apply_splice(start..end, &normalized, next, next, CoalesceKind::None);
    }

    /// Applies an LSP completion together with any auxiliary edits (such as Auto-Import)
    /// as a SINGLE atomic undo step, leaving the cursor right after the primary `insert_text`.
    pub fn apply_completion_edits(
        &mut self,
        primary: Range<usize>,
        insert_text: &str,
        additional: &[(Range<usize>, &str)],
    ) {
        if self.read_only {
            return;
        }
        if additional.is_empty() {
            self.apply_replacement(primary, insert_text);
            return;
        }

        let mut edits: Vec<(usize, usize, String, bool)> = Vec::with_capacity(additional.len() + 1);
        let p_start = clamp_to_char_boundary(&self.text, primary.start);
        let p_end = clamp_to_char_boundary(&self.text, primary.end).max(p_start);
        edits.push((p_start, p_end, normalize_newlines(insert_text), true));
        for (span, txt) in additional {
            let s = clamp_to_char_boundary(&self.text, span.start);
            let e = clamp_to_char_boundary(&self.text, span.end).max(s);
            edits.push((s, e, normalize_newlines(txt), false));
        }
        edits.sort_by_key(|(s, e, _, is_p)| (*s, *e, *is_p));

        let min_start = edits.first().unwrap().0;
        let max_end = edits.iter().map(|(_, e, _, _)| *e).max().unwrap_or(min_start);

        let mut combined = String::with_capacity(
            max_end.saturating_sub(min_start)
                + edits.iter().map(|(_, _, t, _)| t.len()).sum::<usize>(),
        );
        let mut cursor_pos = min_start;
        let mut next_cursor = min_start;

        for (s, e, replacement, is_primary) in edits {
            // Guard against overlapping edits cleanly.
            let s = s.max(cursor_pos);
            let e = e.max(s);
            combined.push_str(&self.text[cursor_pos..s]);
            combined.push_str(&replacement);
            if is_primary {
                next_cursor = min_start + combined.len();
            }
            cursor_pos = e;
        }
        combined.push_str(&self.text[cursor_pos..max_end]);

        self.apply_splice(
            min_start..max_end,
            &combined,
            next_cursor,
            next_cursor,
            CoalesceKind::None,
        );
    }

    pub fn undo(&mut self) -> bool {
        if self.read_only {
            return false;
        }
        let Some(op) = self.undo_stack.pop() else {
            return false;
        };
        let end = op.start + op.inserted.len();
        self.patch_line_starts(op.start..end, &op.removed);
        self.text.replace_range(op.start..end, &op.removed);
        self.anchor = clamp_to_char_boundary(&self.text, op.before_anchor);
        self.cursor = clamp_to_char_boundary(&self.text, op.before_cursor);
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
        self.redo_stack.push(op);
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.read_only {
            return false;
        }
        let Some(op) = self.redo_stack.pop() else {
            return false;
        };
        let end = op.start + op.removed.len();
        self.patch_line_starts(op.start..end, &op.inserted);
        self.text.replace_range(op.start..end, &op.inserted);
        self.anchor = clamp_to_char_boundary(&self.text, op.after_anchor);
        self.cursor = clamp_to_char_boundary(&self.text, op.after_cursor);
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
        self.undo_stack.push(op);
        true
    }

    fn selected_line_bounds(&self) -> (usize, usize) {
        if let Some(sel) = self.selection_range() {
            let (start_line, _) = self.offset_to_line_col(sel.start);
            let end_probe = if sel.end > sel.start && self.text.as_bytes()[sel.end - 1] == b'\n' {
                sel.end - 1
            } else {
                sel.end
            };
            let (end_line, _) = self.offset_to_line_col(end_probe.max(sel.start));
            (start_line, end_line)
        } else {
            let (line, _) = self.offset_to_line_col(self.cursor);
            (line, line)
        }
    }

    fn apply_splice(
        &mut self,
        range: Range<usize>,
        inserted: &str,
        next_anchor: usize,
        next_cursor: usize,
        coalesce: CoalesceKind,
    ) {
        if self.read_only {
            return;
        }
        let before_anchor = self.anchor;
        let before_cursor = self.cursor;
        let removed = self.text[range.clone()].to_string();

        self.patch_line_starts(range.clone(), inserted);
        self.text.replace_range(range.clone(), inserted);

        let after_anchor = clamp_to_char_boundary(&self.text, next_anchor);
        let after_cursor = clamp_to_char_boundary(&self.text, next_cursor);
        self.anchor = after_anchor;
        self.cursor = after_cursor;
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
        self.redo_stack.clear();

        // Coalesce consecutive single-char typing or backspaces into a single compact delta op.
        if coalesce == CoalesceKind::InsertChar
            && removed.is_empty()
            && let Some(last) = self.undo_stack.last_mut()
            && last.coalesce == CoalesceKind::InsertChar
            && last.removed.is_empty()
            && last.start + last.inserted.len() == range.start
            && last.inserted.len() < 128
        {
            last.inserted.push_str(inserted);
            last.after_anchor = after_anchor;
            last.after_cursor = after_cursor;
            return;
        }
        if coalesce == CoalesceKind::Backspace
            && inserted.is_empty()
            && let Some(last) = self.undo_stack.last_mut()
            && last.coalesce == CoalesceKind::Backspace
            && last.inserted.is_empty()
            && last.start == range.end
            && last.removed.len() < 128
        {
            last.removed.insert_str(0, &removed);
            last.start = range.start;
            last.after_anchor = after_anchor;
            last.after_cursor = after_cursor;
            return;
        }

        self.undo_stack.push(UndoOp {
            start: range.start,
            removed,
            inserted: inserted.to_string(),
            before_anchor,
            before_cursor,
            after_anchor,
            after_cursor,
            coalesce,
        });
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            self.undo_stack.remove(0);
        }
    }

    /// Incrementally updates `self.line_starts` for replacing `range` with `inserted`,
    /// called immediately BEFORE `self.text.replace_range(range, inserted)`.
    fn patch_line_starts(&mut self, range: Range<usize>, inserted: &str) {
        let delta = inserted.len() as isize - (range.end - range.start) as isize;
        let start_line = self
            .line_starts
            .partition_point(|&s| s <= range.start)
            .saturating_sub(1);

        let removed_has_nl = self.text.as_bytes()[range.clone()].contains(&b'\n');
        let inserted_has_nl = inserted.as_bytes().contains(&b'\n');

        // Ultra-fast single-line edit path: zero allocations, simple offset shift on tail.
        if !removed_has_nl && !inserted_has_nl {
            if delta != 0 {
                for s in &mut self.line_starts[start_line + 1..] {
                    *s = (*s as isize + delta) as usize;
                }
            }
            return;
        }

        let end_line = self
            .line_starts
            .partition_point(|&s| s <= range.end)
            .saturating_sub(1);

        if delta != 0 {
            for s in &mut self.line_starts[end_line + 1..] {
                *s = (*s as isize + delta) as usize;
            }
        }

        let mut new_starts = Vec::new();
        for (rel, &b) in inserted.as_bytes().iter().enumerate() {
            if b == b'\n' {
                new_starts.push(range.start + rel + 1);
            }
        }
        self.line_starts
            .splice(start_line + 1..=end_line, new_starts);
    }

    fn prev_word_boundary(&self, offset: usize) -> usize {
        let mut pos = clamp_to_char_boundary(&self.text, offset);
        if pos == 0 {
            return 0;
        }
        // Skip one newline if directly at start of line.
        if self.text.as_bytes()[pos - 1] == b'\n' {
            return pos - 1;
        }
        // Skip horizontal whitespace.
        while let Some((i, ch)) = self.text[..pos].char_indices().next_back() {
            if ch == ' ' || ch == '\t' {
                pos = i;
            } else {
                break;
            }
        }
        let Some((last_i, last_ch)) = self.text[..pos].char_indices().next_back() else {
            return 0;
        };
        if last_ch == '\n' {
            return pos;
        }
        let cls = char_word_class(last_ch);
        pos = last_i;
        while let Some((i, ch)) = self.text[..pos].char_indices().next_back() {
            if ch == '\n' || char_word_class(ch) != cls {
                break;
            }
            pos = i;
        }
        pos
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        let mut pos = clamp_to_char_boundary(&self.text, offset);
        if pos >= self.text.len() {
            return self.text.len();
        }
        if self.text.as_bytes()[pos] == b'\n' {
            return pos + 1;
        }
        let first_ch = self.text[pos..].chars().next().unwrap();
        let cls = char_word_class(first_ch);
        pos += first_ch.len_utf8();
        for ch in self.text[pos..].chars() {
            if ch == '\n' || char_word_class(ch) != cls {
                break;
            }
            pos += ch.len_utf8();
        }
        // Consume trailing spaces after word if we didn't start on whitespace.
        if cls != WordClass::Whitespace {
            for ch in self.text[pos..].chars() {
                if ch == ' ' || ch == '\t' {
                    pos += ch.len_utf8();
                } else {
                    break;
                }
            }
        }
        pos
    }
}

/// Slices a sorted, non-overlapping list of document-wide `HighlightToken`s into contiguous
/// per-line segments (filling gaps with `HighlightKind::Plain`) in `O(log N + K_line)`.
pub fn slice_highlights_for_line(
    line_start: usize,
    line_end: usize,
    tokens: &[HighlightToken],
) -> Vec<LineHighlightSegment> {
    if line_start >= line_end {
        return Vec::new();
    }
    let line_len = line_end - line_start;
    // First token whose `span.end > line_start`.
    let first = tokens.partition_point(|t| t.span.end <= line_start);
    let mut out = Vec::new();
    let mut cursor = 0usize;

    for tok in &tokens[first..] {
        if tok.span.start >= line_end {
            break;
        }
        let seg_start = tok.span.start.saturating_sub(line_start).min(line_len);
        let seg_end = tok.span.end.saturating_sub(line_start).min(line_len);
        if seg_start >= seg_end {
            continue;
        }
        if seg_start > cursor {
            out.push(LineHighlightSegment {
                start: cursor,
                end: seg_start,
                kind: HighlightKind::Plain,
            });
        }
        let clamped_start = seg_start.max(cursor);
        if clamped_start < seg_end {
            out.push(LineHighlightSegment {
                start: clamped_start,
                end: seg_end,
                kind: tok.kind,
            });
            cursor = seg_end;
        }
    }

    if cursor < line_len {
        out.push(LineHighlightSegment {
            start: cursor,
            end: line_len,
            kind: HighlightKind::Plain,
        });
    }
    out
}

pub fn visual_width_of(s: &str) -> f32 {
    let mut acc = 0.0f32;
    for ch in s.chars() {
        acc += char_visual_width(ch, acc);
    }
    acc
}

pub fn char_visual_width(ch: char, current_col: f32) -> f32 {
    if ch == '\t' {
        let next_tab = ((current_col as usize / INDENT_WIDTH) + 1) * INDENT_WIDTH;
        (next_tab as f32 - current_col).max(1.0)
    } else if is_wide_char(ch) {
        2.0
    } else {
        1.0
    }
}

fn is_wide_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x2FFFD
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Ident,
    Cjk,
    Whitespace,
    Punctuation,
}

fn is_cjk_punctuation(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3000..=0x303F
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF0F
            | 0xFF1A..=0xFF20
            | 0xFF3B..=0xFF40
            | 0xFF5B..=0xFF65
    )
}

fn char_word_class(ch: char) -> WordClass {
    if ch.is_whitespace() {
        WordClass::Whitespace
    } else if is_cjk_punctuation(ch) {
        WordClass::Punctuation
    } else if is_wide_char(ch) {
        WordClass::Cjk
    } else if ch.is_alphanumeric() || ch == '_' {
        WordClass::Ident
    } else {
        WordClass::Punctuation
    }
}

fn leading_indent_bytes(line: &str) -> usize {
    if line.starts_with('\t') {
        return 1;
    }
    line.bytes().take(INDENT_WIDTH).take_while(|&b| b == b' ').count()
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn normalize_newlines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn leading_indent_columns(line: &str) -> usize {
    let mut col = 0usize;
    for b in line.bytes() {
        match b {
            b' ' => col += 1,
            b'\t' => col += INDENT_WIDTH - (col % INDENT_WIDTH),
            _ => break,
        }
    }
    col
}

fn indent_prefix_for_target_col(prefix: &str, target_col: usize) -> (usize, String) {
    let mut col = 0usize;
    let mut keep_bytes = 0usize;
    for (idx, b) in prefix.bytes().enumerate() {
        let step = match b {
            b' ' => 1,
            b'\t' => INDENT_WIDTH - (col % INDENT_WIDTH),
            _ => break,
        };
        if col + step <= target_col {
            col += step;
            keep_bytes = idx + 1;
        } else {
            let pad = " ".repeat(target_col.saturating_sub(col));
            return (keep_bytes, pad);
        }
    }
    (keep_bytes, String::new())
}

fn strip_line_comment_outside_strings(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

pub fn clamp_to_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Matching bracket pair (or unmatched bracket) for cursor-based IDE pair highlighting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BracketPairMatch {
    /// Two matching single-byte ASCII brackets (`()`, `[]`, `{}`).
    Matched { open: usize, close: usize },
    /// An adjacent bracket that has no matching partner.
    Unmatched { pos: usize },
}

fn matching_open_bracket(close: u8) -> Option<u8> {
    match close {
        b')' => Some(b'('),
        b']' => Some(b'['),
        b'}' => Some(b'{'),
        _ => None,
    }
}

/// Finds the matching bracket pair (`()`, `[]`, `{}`) adjacent to `cursor`, or the innermost
/// enclosing matched pair when the cursor is inside a pair.
///
/// Lexically skips line comments (`// ...`), nested block comments (`/* ... */`), and string
/// literals (`"..."` with `\"` escapes) while still matching `${...}` interpolations inside strings.
pub fn find_bracket_pair(text: &str, cursor: usize) -> Option<BracketPairMatch> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return None;
    }
    let cursor = cursor.min(len);

    let mut open_stack: Vec<(u8, usize)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut unmatched: Vec<usize> = Vec::new();
    // Tracks brace depth inside active `${ ... }` string interpolations.
    let mut interp_brace_depths: Vec<usize> = Vec::new();
    let mut in_string = false;
    let mut block_comment_depth = 0usize;
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if block_comment_depth > 0 {
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                block_comment_depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                block_comment_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_string {
            if b == b'\\' {
                i = (i + 2).min(len);
                continue;
            }
            if b == b'"' {
                in_string = false;
                i += 1;
                continue;
            }
            if b == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                open_stack.push((b'{', i + 1));
                interp_brace_depths.push(0);
                in_string = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        // Normal code mode
        if b == b'/' && i + 1 < len {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                block_comment_depth = 1;
                i += 2;
                continue;
            }
        }
        if b == b'"' {
            in_string = true;
            i += 1;
            continue;
        }

        match b {
            b'(' | b'[' | b'{' => {
                if b == b'{'
                    && let Some(depth) = interp_brace_depths.last_mut()
                {
                    *depth += 1;
                }
                open_stack.push((b, i));
            }
            b')' | b']' | b'}' => {
                let expected = matching_open_bracket(b).unwrap();
                if b == b'}' && !interp_brace_depths.is_empty() {
                    if *interp_brace_depths.last().unwrap() == 0 {
                        interp_brace_depths.pop();
                        in_string = true;
                    } else if let Some(depth) = interp_brace_depths.last_mut() {
                        *depth -= 1;
                    }
                }
                if let Some(match_idx) = open_stack.iter().rposition(|(ob, _)| *ob == expected) {
                    while open_stack.len() > match_idx + 1 {
                        let (_, stray_pos) = open_stack.pop().unwrap();
                        unmatched.push(stray_pos);
                    }
                    let (_, open_pos) = open_stack.pop().unwrap();
                    pairs.push((open_pos, i));
                } else {
                    unmatched.push(i);
                }
            }
            _ => {}
        }
        i += 1;
    }

    for (_, stray_pos) in open_stack {
        unmatched.push(stray_pos);
    }

    let lookup_exact = |pos: usize| -> Option<BracketPairMatch> {
        if let Some(&(open, close)) = pairs.iter().find(|&&(o, c)| o == pos || c == pos) {
            return Some(BracketPairMatch::Matched { open, close });
        }
        if unmatched.contains(&pos) {
            return Some(BracketPairMatch::Unmatched { pos });
        }
        None
    };

    // Priority 1: Directly adjacent to cursor (check immediately before cursor first, then at cursor).
    if let Some(prev) = cursor.checked_sub(1)
        && let Some(hit) = lookup_exact(prev)
    {
        return Some(hit);
    }
    if cursor < len
        && let Some(hit) = lookup_exact(cursor)
    {
        return Some(hit);
    }

    // Priority 2: Innermost enclosing matched pair around cursor.
    let mut best_enclosing: Option<(usize, usize)> = None;
    for &(open, close) in &pairs {
        if open < cursor && cursor <= close {
            let span = close - open;
            if best_enclosing.is_none_or(|(bo, bc)| span < bc - bo) {
                best_enclosing = Some((open, close));
            }
        }
    }
    best_enclosing.map(|(open, close)| BracketPairMatch::Matched { open, close })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_selection_does_not_overselect_identifiers_or_paths() {
        let mut buf = CodeBuffer::new("story.goto(@ch01.adv01)\n\"你好，世界！\"");
        let off = buf.text().find("adv01").unwrap() + 2;
        buf.select_word_at(off);
        assert_eq!(buf.selected_text(), Some("adv01"));

        let cjk_off = buf.text().find("你好").unwrap();
        buf.select_word_at(cjk_off);
        // Stops cleanly at fullwidth comma/quote boundaries, never selects the whole line!
        assert_eq!(buf.selected_text(), Some("你好"));

        // Clicking on the right edge of a word (right before `)` or `，`) still selects the word.
        let right_edge_ident = buf.text().find("adv01").unwrap() + "adv01".len();
        buf.select_word_at(right_edge_ident);
        assert_eq!(buf.selected_text(), Some("adv01"));

        let right_edge_cjk = cjk_off + "你好".len();
        buf.select_word_at(right_edge_cjk);
        assert_eq!(buf.selected_text(), Some("你好"));

        // Triple-click line selection includes trailing newline on non-last lines.
        let line0 = buf.line_range_with_newline_at(off);
        buf.set_selection_range(line0.start, line0.end);
        assert_eq!(buf.selected_text(), Some("story.goto(@ch01.adv01)\n"));
    }

    #[test]
    fn drag_range_selection_and_multiline_indent_unindent_comment_undo() {
        let mut buf = CodeBuffer::new("fn main() {\n    let a = 1\n    let b = 2\n}");
        let start = buf.text().find("let a").unwrap();
        let end = buf.text().find("let b").unwrap() + 5;
        buf.set_cursor(start, false);
        buf.set_cursor(end, true);
        assert!(buf.selected_text().unwrap().contains("let a = 1\n    let b"));

        buf.indent_or_tab();
        assert!(buf.text().contains("        let a = 1\n        let b = 2"));

        buf.unindent();
        assert!(buf.text().contains("    let a = 1\n    let b = 2"));

        buf.toggle_line_comment();
        assert!(buf.text().contains("    // let a = 1\n    // let b = 2"));

        buf.toggle_line_comment();
        assert!(buf.text().contains("    let a = 1\n    let b = 2"));

        assert!(buf.undo());
        assert!(buf.text().contains("    // let a = 1"));
        assert!(buf.redo());
        assert!(!buf.text().contains("// let a"));
    }

    #[test]
    fn auto_indent_splits_braces_cleanly() {
        let mut buf = CodeBuffer::new("fn test() {}");
        let off = buf.text().find("{}").unwrap() + 1;
        buf.set_cursor(off, false);
        buf.insert_newline_auto_indent();
        assert_eq!(buf.text(), "fn test() {\n    \n}");
        assert_eq!(buf.offset_to_line_col(buf.cursor), (1, 4));
    }

    #[test]
    fn slice_highlights_splits_multiline_comment_and_fills_gaps() {
        let src = "/* a\nb */\nlet x = 1";
        let tokens = hiraku_lsp::highlight::highlight(src);
        let buf = CodeBuffer::new(src);
        let line0 = slice_highlights_for_line(buf.line_range(0).start, buf.line_range(0).end, &tokens);
        assert_eq!(line0.len(), 1);
        assert_eq!(line0[0].kind, HighlightKind::Comment);

        let line1 = slice_highlights_for_line(buf.line_range(1).start, buf.line_range(1).end, &tokens);
        assert_eq!(line1.len(), 1);
        assert_eq!(line1[0].kind, HighlightKind::Comment);

        let line2 = slice_highlights_for_line(buf.line_range(2).start, buf.line_range(2).end, &tokens);
        assert!(line2.iter().any(|s| s.kind == HighlightKind::Keyword));
        assert!(line2.iter().any(|s| s.kind == HighlightKind::Number));
        // Full line coverage check
        assert_eq!(line2.first().unwrap().start, 0);
        assert_eq!(line2.last().unwrap().end, buf.line_str(2).len());
    }

    #[test]
    fn incremental_line_index_and_delta_undo_coalescing_on_large_script() {
        let mut src = String::with_capacity(500_000);
        for i in 0..10_000 {
            src.push_str(&format!("    \"Hero\": \"Line number {i} dialogue text.\"\n"));
        }
        let mut buf = CodeBuffer::new(src);
        assert_eq!(buf.line_count(), 10_001);

        // Jump to middle of 10,000-line file and type a burst of single characters.
        buf.jump_to_line_col(5_000, 12);
        let original = buf.text().to_string();
        for ch in "hello_world".chars() {
            let mut s = [0u8; 4];
            buf.insert_text(ch.encode_utf8(&mut s));
        }
        // Incremental line_starts must match a full scan byte-for-byte.
        assert_eq!(buf.line_starts, compute_line_starts(buf.text()));
        // All 11 chars coalesced into a SINGLE compact delta undo op!
        assert_eq!(buf.undo_stack.len(), 1);
        assert!(buf.undo());
        assert_eq!(buf.text(), original);
        assert_eq!(buf.line_starts, compute_line_starts(buf.text()));
        assert!(buf.redo());
        assert!(buf.line_str(4_999).contains("hello_world"));

        // Multi-line edit (auto-indent + paste + multi-line delete + undo/redo).
        buf.insert_newline_auto_indent();
        assert_eq!(buf.line_starts, compute_line_starts(buf.text()));
        buf.insert_text("a\nb\nc");
        assert_eq!(buf.line_starts, compute_line_starts(buf.text()));
        let cur = buf.cursor;
        buf.set_cursor(cur.saturating_sub(15), true);
        buf.backspace();
        assert_eq!(buf.line_starts, compute_line_starts(buf.text()));
        while buf.undo() {
            assert_eq!(buf.line_starts, compute_line_starts(buf.text()));
        }
        assert_eq!(buf.text(), original);
    }

    #[test]
    fn auto_pairs_closes_brackets_skips_closers_wraps_selection_and_deletes_empty_pairs() {
        let mut buf = CodeBuffer::new("foo");
        buf.set_cursor(3, false);

        // `(` auto-closes to `foo(|)` with cursor inside.
        buf.insert_char_with_auto_pairs('(', true);
        assert_eq!(buf.text(), "foo()");
        assert_eq!(buf.cursor, 4);

        // Nested `[` and `{` keep cursor inside each newly opened pair.
        buf.insert_char_with_auto_pairs('[', true);
        assert_eq!(buf.text(), "foo([])");
        assert_eq!(buf.cursor, 5);

        buf.insert_char_with_auto_pairs('{', true);
        assert_eq!(buf.text(), "foo([{}])");
        assert_eq!(buf.cursor, 6);

        // Backspace inside empty `{|}` deletes both `{` and `}`.
        buf.backspace_with_auto_pairs();
        assert_eq!(buf.text(), "foo([])");
        assert_eq!(buf.cursor, 5);

        // Typing `]` skips over the auto-inserted `]` instead of inserting a duplicate.
        buf.insert_char_with_auto_pairs(']', true);
        assert_eq!(buf.text(), "foo([])");
        assert_eq!(buf.cursor, 6);

        // Typing `)` skips over the auto-inserted `)`.
        buf.insert_char_with_auto_pairs(')', true);
        assert_eq!(buf.text(), "foo([])");
        assert_eq!(buf.cursor, 7);

        // Wrapping a selection with `(` keeps the inner text selected.
        buf.set_selection_range(0, 3); // "foo"
        buf.insert_char_with_auto_pairs('(', true);
        assert_eq!(buf.text(), "(foo)([])");
        assert_eq!(buf.selected_text(), Some("foo"));

        // Single undo restores unwrapped selection.
        assert!(buf.undo());
        assert_eq!(buf.text(), "foo([])");

        // Quotes auto-close and skip over, while `\"` does not skip over closing quote.
        let mut qbuf = CodeBuffer::new("let s = ");
        qbuf.set_cursor(qbuf.text().len(), false);
        qbuf.insert_char_with_auto_pairs('"', true);
        assert_eq!(qbuf.text(), "let s = \"\"");
        assert_eq!(qbuf.cursor, 9);
        qbuf.insert_text("hi");
        qbuf.insert_char_with_auto_pairs('"', false); // closing quote skips over
        assert_eq!(qbuf.text(), "let s = \"hi\"");
        assert_eq!(qbuf.cursor, 12);
    }

    #[test]
    fn find_bracket_pair_matches_adjacent_enclosing_interpolations_and_unmatched() {
        let src = "fn demo(a: Int) {\n    // ignore (comment)\n    let s = \"paren (in) ${foo([1, 2])}\"\n}";
        let fn_open = src.find('(').unwrap();
        let fn_close = src.find(')').unwrap();
        let brace_open = src.find('{').unwrap();
        let brace_close = src.rfind('}').unwrap();

        // Adjacent to `(` (both before and after)
        assert_eq!(
            find_bracket_pair(src, fn_open),
            Some(BracketPairMatch::Matched {
                open: fn_open,
                close: fn_close,
            })
        );
        assert_eq!(
            find_bracket_pair(src, fn_open + 1),
            Some(BracketPairMatch::Matched {
                open: fn_open,
                close: fn_close,
            })
        );
        // Adjacent to `)` (after closing paren)
        assert_eq!(
            find_bracket_pair(src, fn_close + 1),
            Some(BracketPairMatch::Matched {
                open: fn_open,
                close: fn_close,
            })
        );

        // Inside `foo([1, 2])` inside `${...}` string interpolation
        let arr_open = src.find('[').unwrap();
        let arr_close = src.find(']').unwrap();
        assert_eq!(
            find_bracket_pair(src, arr_open + 2), // inside `[1, 2]` -> innermost enclosing `[]`
            Some(BracketPairMatch::Matched {
                open: arr_open,
                close: arr_close,
            })
        );

        // Interpolation `${...}` braces themselves match!
        let interp_open = src.find("${").unwrap() + 1;
        let interp_close = src[interp_open..].find('}').unwrap() + interp_open;
        assert_eq!(
            find_bracket_pair(src, interp_open + 1),
            Some(BracketPairMatch::Matched {
                open: interp_open,
                close: interp_close,
            })
        );

        // Parens inside string literal `"paren (in)"` are ignored -> resolves to enclosing `{ ... }`
        let str_paren = src.find("(in)").unwrap();
        assert_eq!(
            find_bracket_pair(src, str_paren + 1),
            Some(BracketPairMatch::Matched {
                open: brace_open,
                close: brace_close,
            })
        );

        // Unmatched bracket highlights as Unmatched while outer pair still matches
        let broken = "foo([bar)";
        assert_eq!(
            find_bracket_pair(broken, 5), // right after stray `[`
            Some(BracketPairMatch::Unmatched { pos: 4 })
        );
        assert_eq!(
            find_bracket_pair(broken, broken.len()), // right after `)`
            Some(BracketPairMatch::Matched { open: 3, close: 8 })
        );
    }

    #[test]
    fn smart_backspace_unindents_to_proper_indent_joins_blank_lines_and_cleans_whitespace_lines() {
        // 1. Blank auto-indented line inside block -> 1 Backspace jumps to end of previous line!
        let mut buf = CodeBuffer::new("if flag {\n    \"Hello\"\n    \n}");
        let blank_end = buf.line_range(2).end;
        buf.set_cursor(blank_end, false);
        buf.smart_backspace();
        assert_eq!(buf.text(), "if flag {\n    \"Hello\"\n}");
        assert_eq!(buf.cursor, buf.line_range(1).end);

        // Undo restores the indented blank line atomically.
        assert!(buf.undo());
        assert_eq!(buf.text(), "if flag {\n    \"Hello\"\n    \n}");

        // 2. Over-indented blank line (col 8, proper indent 4) -> 1st snaps to col 4, 2nd joins prev line.
        let mut buf2 = CodeBuffer::new("if flag {\n    \"Hello\"\n        \n}");
        buf2.set_cursor(buf2.line_range(2).end, false);
        buf2.smart_backspace();
        assert_eq!(buf2.text(), "if flag {\n    \"Hello\"\n    \n}");
        assert_eq!(buf2.cursor, buf2.line_range(2).end);
        buf2.smart_backspace();
        assert_eq!(buf2.text(), "if flag {\n    \"Hello\"\n}");

        // 3. Over-indented code line (col 10, proper indent 4) -> 1st snaps to col 4, 2nd unindents to col 0.
        let mut buf3 = CodeBuffer::new("if flag {\n    \"Hello\"\n          \"World\"\n}");
        let world_pos = buf3.text().find("\"World\"").unwrap();
        buf3.set_cursor(world_pos, false);
        buf3.smart_backspace();
        assert_eq!(buf3.text(), "if flag {\n    \"Hello\"\n    \"World\"\n}");
        buf3.smart_backspace();
        assert_eq!(buf3.text(), "if flag {\n    \"Hello\"\n\"World\"\n}");

        // 4. Closing brace line over-indented (col 4, proper indent 0) -> snaps to col 0 in 1 press.
        let mut buf4 = CodeBuffer::new("if flag {\n    \"Hello\"\n    }");
        let close_pos = buf4.text().rfind('}').unwrap();
        buf4.set_cursor(close_pos, false);
        buf4.smart_backspace();
        assert_eq!(buf4.text(), "if flag {\n    \"Hello\"\n}");

        // 5. Column 0 below a whitespace-only line removes the whole whitespace-only line cleanly.
        let mut buf5 = CodeBuffer::new("\"Hello\"\n    \n\"World\"");
        let w_pos = buf5.text().find("\"World\"").unwrap();
        buf5.set_cursor(w_pos, false);
        buf5.smart_backspace();
        assert_eq!(buf5.text(), "\"Hello\"\n\"World\"");
        assert_eq!(buf5.cursor, buf5.line_range(1).start);
    }

    #[test]
    fn read_only_buffer_blocks_all_mutations_while_preserving_navigation_and_selection() {
        let original = "global fn say(speaker: TextTemplate) {\n    // body\n}\n";
        let mut buf = CodeBuffer::new(original);
        // Push an edit & undo entry before locking read-only to verify undo/redo are also blocked.
        buf.insert_text("// tmp\n");
        assert!(buf.undo());
        assert_eq!(buf.text(), original);
        assert!(buf.can_redo());

        buf.set_read_only(true);
        assert!(buf.is_read_only());
        assert!(!buf.can_undo());
        assert!(!buf.can_redo());
        let rev = buf.revision();

        // Navigation & selection MUST still work cleanly.
        buf.jump_to_line_col(1, 10);
        buf.select_word_at(buf.cursor);
        assert_eq!(buf.selected_text(), Some("say"));
        buf.move_down(true);
        assert!(buf.selected_text().is_some());
        buf.select_all();
        assert_eq!(buf.selected_text(), Some(original));
        buf.set_cursor(10, false);

        // Every single mutation entry point MUST be a strict no-op.
        buf.insert_text("MUTATE");
        buf.insert_char_with_auto_pairs('(', true);
        buf.insert_char_with_auto_pairs(')', true);
        buf.insert_newline_auto_indent();
        buf.backspace();
        buf.smart_backspace();
        buf.backspace_with_auto_pairs();
        buf.delete();
        buf.backspace_word();
        buf.delete_word();
        buf.indent_or_tab();
        buf.unindent();
        buf.toggle_line_comment();
        buf.apply_replacement(0..6, "local");
        buf.apply_completion_edits(0..6, "local", &[(0..0, "let x = 1\n")]);
        buf.replace_all_text("overwritten", true);
        buf.replace_all_text("overwritten", false);
        assert!(!buf.undo());
        assert!(!buf.redo());

        assert_eq!(buf.text(), original);
        assert_eq!(buf.revision(), rev);

        // `CodeBuffer::new_read_only` starts locked immediately.
        let mut ro = CodeBuffer::new_read_only("fn read() {}\n");
        assert!(ro.is_read_only());
        ro.insert_text("nope");
        assert_eq!(ro.text(), "fn read() {}\n");
    }
}
