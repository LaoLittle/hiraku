//! Pure UTF-8 code buffer with line indexing, range selection, smart word/line selection,
//! auto-indent, comment toggling, undo/redo, IME preedit, and O(log N) per-line syntax slicing.

use std::ops::Range;

use hiraku_lsp::{HighlightKind, HighlightToken};

const MAX_UNDO_ENTRIES: usize = 160;
const INDENT_STR: &str = "    ";
const INDENT_WIDTH: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
struct UndoEntry {
    text: String,
    anchor: usize,
    cursor: usize,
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
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    revision: u64,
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
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Replaces buffer text from an external source (e.g. file reload or format), optionally
    /// recording an undo entry so formatting can be undone with `Cmd+Z`.
    pub fn replace_all_text(&mut self, next: &str, record_undo: bool) {
        let normalized = normalize_newlines(next);
        if normalized == self.text {
            return;
        }
        if record_undo {
            self.push_undo();
        } else {
            self.undo_stack.clear();
            self.redo_stack.clear();
        }
        self.text = normalized;
        self.line_starts = compute_line_starts(&self.text);
        self.cursor = clamp_to_char_boundary(&self.text, self.cursor);
        self.anchor = self.cursor;
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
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

    /// Selects the word (identifier, CJK run, whitespace run, or punctuation run) at `byte_offset`.
    pub fn select_word_at(&mut self, byte_offset: usize) {
        let range = self.word_range_at(byte_offset);
        self.anchor = range.start;
        self.cursor = range.end;
        self.preferred_visual_col = None;
    }

    /// Selects the entire line containing `byte_offset` (including its newline if present).
    pub fn select_line_at(&mut self, byte_offset: usize) {
        let (line, _) = self.offset_to_line_col(byte_offset);
        let range = self.line_range(line);
        let end_with_nl = if range.end < self.text.len() && self.text.as_bytes()[range.end] == b'\n'
        {
            range.end + 1
        } else {
            range.end
        };
        self.anchor = range.start;
        self.cursor = end_with_nl;
        self.preferred_visual_col = None;
    }

    pub fn word_range_at(&self, byte_offset: usize) -> Range<usize> {
        let clamped = clamp_to_char_boundary(&self.text, byte_offset);
        if self.text.is_empty() {
            return 0..0;
        }
        // Prefer character at `clamped` unless at line end / EOF, then step left one char.
        let (pivot_start, pivot_ch) = match self.text[clamped..].chars().next() {
            Some(ch) if ch != '\n' => (clamped, ch),
            _ => match self.text[..clamped].char_indices().next_back() {
                Some((i, ch)) if ch != '\n' => (i, ch),
                _ => return clamped..clamped,
            },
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
        for (rel, ch) in self.text[end..].char_indices() {
            if ch == '\n' || char_word_class(ch) != cls {
                break;
            }
            end = end + rel + ch.len_utf8();
            // Note: because we advance `end`, recompute cleanly with a slice iterator below.
            let _ = end;
            break;
        }
        // Clean forward scan from `pivot_start`.
        end = pivot_start + pivot_ch.len_utf8();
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
        let s = normalize_newlines(raw);
        if s.is_empty() {
            return;
        }
        self.push_undo();
        let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
        self.text.replace_range(range.clone(), &s);
        let next_cursor = range.start + s.len();
        self.finish_edit(next_cursor, next_cursor);
    }

    /// Inserts a newline preserving the current line's indentation, with smart extra indent
    /// after `{` and balanced closing line when pressing Enter between `{` and `}`.
    pub fn insert_newline_auto_indent(&mut self) {
        self.push_undo();
        let range = self.selection_range().unwrap_or(self.cursor..self.cursor);
        self.text.replace_range(range.clone(), "");
        let pos = range.start;
        self.line_starts = compute_line_starts(&self.text);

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
        let next_non_ws = self.text[pos..line_r.end]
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

        self.text.insert_str(pos, &insertion);
        let next = pos + cursor_delta;
        self.finish_edit(next, next);
    }

    pub fn backspace(&mut self) {
        if let Some(sel) = self.selection_range() {
            self.push_undo();
            self.text.replace_range(sel.clone(), "");
            self.finish_edit(sel.start, sel.start);
            return;
        }
        if let Some((prev, _)) = self.text[..self.cursor].char_indices().next_back() {
            self.push_undo();
            self.text.replace_range(prev..self.cursor, "");
            self.finish_edit(prev, prev);
        }
    }

    pub fn delete(&mut self) {
        if let Some(sel) = self.selection_range() {
            self.push_undo();
            self.text.replace_range(sel.clone(), "");
            self.finish_edit(sel.start, sel.start);
            return;
        }
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            self.push_undo();
            self.text
                .replace_range(self.cursor..self.cursor + ch.len_utf8(), "");
            self.finish_edit(self.cursor, self.cursor);
        }
    }

    pub fn backspace_word(&mut self) {
        if self.selection_range().is_some() {
            self.backspace();
            return;
        }
        let target = self.prev_word_boundary(self.cursor);
        if target < self.cursor {
            self.push_undo();
            self.text.replace_range(target..self.cursor, "");
            self.finish_edit(target, target);
        }
    }

    pub fn delete_word(&mut self) {
        if self.selection_range().is_some() {
            self.delete();
            return;
        }
        let target = self.next_word_boundary(self.cursor);
        if target > self.cursor {
            self.push_undo();
            self.text.replace_range(self.cursor..target, "");
            self.finish_edit(self.cursor, self.cursor);
        }
    }

    /// Inserts 4 spaces when collapsed (or single-line partial selection), or indents every
    /// line covered by a multi-line selection.
    pub fn indent_or_tab(&mut self) {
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
        self.push_undo();
        let mut new_anchor = self.anchor;
        let mut new_cursor = self.cursor;
        for line in (start_line..=end_line).rev() {
            let line_start = self.line_starts[line];
            self.text.insert_str(line_start, INDENT_STR);
            if new_anchor >= line_start {
                new_anchor += INDENT_WIDTH;
            }
            if new_cursor >= line_start {
                new_cursor += INDENT_WIDTH;
            }
        }
        self.finish_edit(new_anchor, new_cursor);
    }

    /// Outdents the current line or all lines in the active selection by up to 4 leading spaces.
    pub fn unindent(&mut self) {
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
        self.push_undo();
        let mut new_anchor = self.anchor;
        let mut new_cursor = self.cursor;
        for line in (start_line..=end_line).rev() {
            let line_start = self.line_starts[line];
            let remove = leading_indent_bytes(self.line_str(line));
            if remove > 0 {
                self.text.replace_range(line_start..line_start + remove, "");
                if new_anchor > line_start {
                    new_anchor = new_anchor.saturating_sub(remove).max(line_start);
                }
                if new_cursor > line_start {
                    new_cursor = new_cursor.saturating_sub(remove).max(line_start);
                }
            }
        }
        self.finish_edit(new_anchor, new_cursor);
    }

    /// Toggles `// ` line comments across the current line or all selected lines.
    pub fn toggle_line_comment(&mut self) {
        let (start_line, end_line) = self.selected_line_bounds();
        let all_commented = (start_line..=end_line).all(|line| {
            let trimmed = self.line_str(line).trim_start();
            trimmed.is_empty() || trimmed.starts_with("//")
        });

        self.push_undo();
        let mut new_anchor = self.anchor;
        let mut new_cursor = self.cursor;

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
                    self.text.replace_range(pos..pos + remove, "");
                    if new_anchor > pos {
                        new_anchor = new_anchor.saturating_sub(remove).max(pos);
                    }
                    if new_cursor > pos {
                        new_cursor = new_cursor.saturating_sub(remove).max(pos);
                    }
                }
            } else if !s.trim().is_empty() {
                self.text.insert_str(pos, "// ");
                if new_anchor >= pos {
                    new_anchor += 3;
                }
                if new_cursor >= pos {
                    new_cursor += 3;
                }
            }
        }
        self.finish_edit(new_anchor, new_cursor);
    }

    /// Applies an LSP completion replacement span cleanly on UTF-8 boundaries.
    pub fn apply_replacement(&mut self, span: Range<usize>, insert_text: &str) {
        let start = clamp_to_char_boundary(&self.text, span.start);
        let end = clamp_to_char_boundary(&self.text, span.end).max(start);
        self.push_undo();
        let normalized = normalize_newlines(insert_text);
        self.text.replace_range(start..end, &normalized);
        let next = start + normalized.len();
        self.finish_edit(next, next);
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(UndoEntry {
            text: self.text.clone(),
            anchor: self.anchor,
            cursor: self.cursor,
        });
        self.text = prev.text;
        self.line_starts = compute_line_starts(&self.text);
        self.anchor = clamp_to_char_boundary(&self.text, prev.anchor);
        self.cursor = clamp_to_char_boundary(&self.text, prev.cursor);
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(UndoEntry {
            text: self.text.clone(),
            anchor: self.anchor,
            cursor: self.cursor,
        });
        self.text = next.text;
        self.line_starts = compute_line_starts(&self.text);
        self.anchor = clamp_to_char_boundary(&self.text, next.anchor);
        self.cursor = clamp_to_char_boundary(&self.text, next.cursor);
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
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

    fn push_undo(&mut self) {
        self.undo_stack.push(UndoEntry {
            text: self.text.clone(),
            anchor: self.anchor,
            cursor: self.cursor,
        });
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn finish_edit(&mut self, anchor: usize, cursor: usize) {
        self.line_starts = compute_line_starts(&self.text);
        self.anchor = clamp_to_char_boundary(&self.text, anchor);
        self.cursor = clamp_to_char_boundary(&self.text, cursor);
        self.preferred_visual_col = None;
        self.preedit = None;
        self.revision = self.revision.wrapping_add(1);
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

pub fn clamp_to_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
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
}
