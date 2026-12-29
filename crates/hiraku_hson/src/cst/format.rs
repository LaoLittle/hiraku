//! Comment-preserving, idempotent `.hson` formatter built over [`CstDocument`].

use super::{
    CstDocument, CstEnum, CstMap, CstSeq, CstToken, CstValue, TriviaKind, TriviaPiece,
};
use crate::hson::{HsonError, HsonSeqStyle};

/// Formatting configuration for `.hson` documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    /// Spaces per indentation level (default: `4`).
    pub indent_width: usize,
    /// Line ending sequence (default: `"\n"`).
    pub line_ending: &'static str,
    /// Maximum target line width before expanding lists/tuples/payloads across lines (default: `80`).
    pub max_line_width: usize,
    /// Emit trailing commas on multiline maps and sequences (default: `true`).
    pub trailing_commas: bool,
    /// Ensure formatted output ends with a single trailing line ending (default: `true`).
    pub trailing_newline: bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indent_width: 4,
            line_ending: "\n",
            max_line_width: 80,
            trailing_commas: true,
            trailing_newline: true,
        }
    }
}

/// Maximum indentation spaces per nesting level accepted by the CST formatter (R2-P1-07).
pub const MAX_FORMAT_INDENT_WIDTH: usize = 16;

/// Format an HSON source string using default [`FormatOptions`].
pub fn format_source(source: &str) -> Result<String, HsonError> {
    format_source_with_options(source, &FormatOptions::default())
}

/// Format an HSON source string using explicit [`FormatOptions`].
pub fn format_source_with_options(
    source: &str,
    options: &FormatOptions,
) -> Result<String, HsonError> {
    let doc = CstDocument::parse(source)?;
    try_format_document(&doc, options)
}

/// Format an already-parsed [`CstDocument`] with explicit output-budget and option validation.
pub fn try_format_document(
    doc: &CstDocument,
    options: &FormatOptions,
) -> Result<String, HsonError> {
    if options.indent_width > MAX_FORMAT_INDENT_WIDTH {
        return Err(HsonError::new("formatter indent width exceeds budget"));
    }
    if options.line_ending.len() > 2 {
        return Err(HsonError::new("formatter line ending exceeds budget"));
    }
    let mut formatter = Formatter {
        options,
        out: String::new(),
        max_bytes: crate::limits::MAX_SOURCE_BYTES,
    };
    formatter.format_document(doc)?;
    Ok(formatter.out)
}

/// Format an already-parsed [`CstDocument`] into canonical, comment-preserving `.hson`.
///
/// Indentation width is capped at [`MAX_FORMAT_INDENT_WIDTH`] and cumulative output is
/// bounded by [`crate::limits::MAX_SOURCE_BYTES`]; if formatting would exceed the byte
/// budget, returns the document's existing source text.
pub fn format_document(doc: &CstDocument, options: &FormatOptions) -> String {
    let bounded = FormatOptions {
        indent_width: options.indent_width.min(MAX_FORMAT_INDENT_WIDTH),
        line_ending: if options.line_ending.len() <= 2 {
            options.line_ending
        } else {
            "\n"
        },
        ..options.clone()
    };
    try_format_document(doc, &bounded).unwrap_or_else(|_| doc.to_source())
}

struct Formatter<'a> {
    options: &'a FormatOptions,
    out: String,
    max_bytes: usize,
}

impl Formatter<'_> {
    fn nl(&self) -> &'static str {
        self.options.line_ending
    }

    fn ensure_bytes(&self, additional: usize) -> Result<(), HsonError> {
        if additional > self.max_bytes.saturating_sub(self.out.len()) {
            return Err(HsonError::new("document exceeds byte budget"));
        }
        Ok(())
    }

    fn push_str(&mut self, s: &str) -> Result<(), HsonError> {
        self.ensure_bytes(s.len())?;
        self.out.push_str(s);
        Ok(())
    }

    fn push_char(&mut self, ch: char) -> Result<(), HsonError> {
        self.ensure_bytes(ch.len_utf8())?;
        self.out.push(ch);
        Ok(())
    }

    fn push_indent(&mut self, level: usize) -> Result<(), HsonError> {
        let count = level
            .checked_mul(self.options.indent_width)
            .ok_or_else(|| HsonError::new("document exceeds byte budget"))?;
        self.ensure_bytes(count)?;
        self.out.extend(std::iter::repeat_n(' ', count));
        Ok(())
    }

    fn format_document(&mut self, doc: &CstDocument) -> Result<(), HsonError> {
        let leading = &doc.root.first_token().leading_trivia;
        self.emit_leading_comments(leading, 0, false)?;

        self.format_value(&doc.root, 0)?;

        // Emit same-line trailing comment(s) after the root value.
        self.emit_trailing_comments(&[&doc.root.last_token().trailing_trivia], 0)?;

        // Emit trailing comments at EOF.
        let eof_leading = &doc.eof.leading_trivia;
        if eof_leading.iter().any(TriviaPiece::is_comment) {
            self.push_str(self.nl())?;
            let had_blank = count_leading_newlines(eof_leading) >= 1;
            if had_blank {
                self.push_str(self.nl())?;
            }
            self.emit_leading_comments(eof_leading, 0, false)?;
            // Strip trailing newline added by emit_leading_comments if trailing_newline is false.
            if !self.options.trailing_newline && self.out.ends_with(self.nl()) {
                let new_len = self.out.len() - self.nl().len();
                self.out.truncate(new_len);
            }
        } else if self.options.trailing_newline {
            self.push_str(self.nl())?;
        }
        Ok(())
    }

    fn format_value(&mut self, value: &CstValue, level: usize) -> Result<(), HsonError> {
        match value {
            CstValue::Null(tok)
            | CstValue::Bool { token: tok, .. }
            | CstValue::String { token: tok, .. } => {
                self.push_str(&tok.text)?;
            }
            CstValue::Number {
                minus,
                number,
                percent,
                ..
            } => {
                if let Some(m) = minus {
                    self.push_str(&m.text)?;
                    self.emit_gap_comments(
                        &m.trailing_trivia,
                        &number.leading_trivia,
                        level,
                        true,
                    )?;
                }
                self.push_str(&number.text)?;
                if let Some(p) = percent {
                    self.emit_gap_comments(
                        &number.trailing_trivia,
                        &p.leading_trivia,
                        level,
                        false,
                    )?;
                    self.push_str(&p.text)?;
                }
            }
            CstValue::Enum(enum_node) => self.format_enum(enum_node, level)?,
            CstValue::List(seq) | CstValue::Tuple(seq) => self.format_seq(seq, level)?,
            CstValue::Map(map) => self.format_map(map, level)?,
        }
        Ok(())
    }

    fn format_enum(&mut self, enum_node: &CstEnum, level: usize) -> Result<(), HsonError> {
        if let Some(q) = &enum_node.qualifier {
            self.push_str(&q.text)?;
            self.emit_gap_comments(
                &q.trailing_trivia,
                &enum_node.dot.leading_trivia,
                level,
                true,
            )?;
        }
        self.push_char('.')?;
        self.emit_gap_comments(
            &enum_node.dot.trailing_trivia,
            &enum_node.variant.leading_trivia,
            level,
            true,
        )?;
        self.push_str(&enum_node.variant.text)?;
        if let Some(payload) = &enum_node.payload {
            self.emit_gap_comments(
                &enum_node.variant.trailing_trivia,
                &payload.open.leading_trivia,
                level,
                true,
            )?;
            self.format_seq_inner(payload, level, false)?;
        }
        Ok(())
    }

    fn format_seq(&mut self, seq: &CstSeq, level: usize) -> Result<(), HsonError> {
        self.format_seq_inner(seq, level, seq.style == HsonSeqStyle::Tuple)
    }

    fn format_seq_inner(
        &mut self,
        seq: &CstSeq,
        level: usize,
        is_tuple_literal: bool,
    ) -> Result<(), HsonError> {
        let (open_ch, close_ch) = match seq.style {
            HsonSeqStyle::List => ('[', ']'),
            HsonSeqStyle::Tuple => ('(', ')'),
        };

        let has_inner_comments = seq.open.has_trailing_comment()
            || seq.close.has_leading_comment()
            || seq.elements.iter().any(|el| {
                el.value.first_token().has_leading_comment()
                    || el.value.last_token().has_trailing_comment()
                    || el
                        .comma
                        .as_ref()
                        .is_some_and(|c| c.has_leading_comment() || c.has_trailing_comment())
                    || value_has_internal_comments(&el.value)
            });

        if seq.elements.is_empty() && !has_inner_comments {
            self.push_char(open_ch)?;
            self.push_char(close_ch)?;
            return Ok(());
        }

        let indent_cols = level.saturating_mul(self.options.indent_width);
        let can_inline = !has_inner_comments
            && !seq.elements.iter().any(|el| value_forces_multiline(&el.value))
            && self
                .try_measure_seq_inline(seq, is_tuple_literal)
                .is_some_and(|w| indent_cols.saturating_add(w) <= self.options.max_line_width);

        if can_inline {
            self.push_char(open_ch)?;
            for (idx, el) in seq.elements.iter().enumerate() {
                if idx > 0 {
                    self.push_str(", ")?;
                }
                self.format_value(&el.value, level)?;
            }
            if is_tuple_literal && seq.elements.len() == 1 {
                self.push_char(',')?;
            }
            self.push_char(close_ch)?;
            return Ok(());
        }

        // Multiline sequence
        self.push_char(open_ch)?;
        self.emit_trailing_comments(&[&seq.open.trailing_trivia], level + 1)?;
        self.push_str(self.nl())?;

        let child_level = level + 1;
        for (idx, el) in seq.elements.iter().enumerate() {
            self.emit_leading_comments(
                &el.value.first_token().leading_trivia,
                child_level,
                idx > 0,
            )?;
            self.push_indent(child_level)?;
            self.format_value(&el.value, child_level)?;

            let is_last = idx + 1 == seq.elements.len();
            let need_comma =
                !is_last || self.options.trailing_commas || (is_tuple_literal && seq.elements.len() == 1);
            if need_comma {
                self.push_char(',')?;
            }
            if let Some(comma) = &el.comma {
                self.emit_trailing_comments(
                    &[
                        &el.value.last_token().trailing_trivia,
                        &comma.leading_trivia,
                        &comma.trailing_trivia,
                    ],
                    child_level,
                )?;
            } else {
                self.emit_trailing_comments(&[&el.value.last_token().trailing_trivia], child_level)?;
            }
            self.push_str(self.nl())?;
        }

        if seq.close.has_leading_comment() {
            self.emit_leading_comments(&seq.close.leading_trivia, child_level, !seq.elements.is_empty())?;
        }
        self.push_indent(level)?;
        self.push_char(close_ch)?;
        Ok(())
    }

    fn format_map(&mut self, map: &CstMap, level: usize) -> Result<(), HsonError> {
        let has_inner_comments = map.dot.has_trailing_comment()
            || map.open_brace.has_leading_comment()
            || map.open_brace.has_trailing_comment()
            || map.close_brace.has_leading_comment();

        if map.entries.is_empty() && !has_inner_comments {
            self.push_str(".{}")?;
            return Ok(());
        }

        self.push_char('.')?;
        self.emit_gap_comments(
            &map.dot.trailing_trivia,
            &map.open_brace.leading_trivia,
            level,
            true,
        )?;
        self.push_char('{')?;
        if map.entries.is_empty() && map.open_brace.has_trailing_comment() {
            self.push_str(self.nl())?;
            self.emit_leading_comments(&map.open_brace.trailing_trivia, level + 1, false)?;
        } else {
            self.emit_trailing_comments(&[&map.open_brace.trailing_trivia], level + 1)?;
            self.push_str(self.nl())?;
        }

        let child_level = level + 1;
        for (idx, entry) in map.entries.iter().enumerate() {
            self.emit_leading_comments(&entry.key.leading_trivia, child_level, idx > 0)?;
            self.push_indent(child_level)?;
            self.push_str(&entry.key.text)?;
            self.emit_gap_comments(
                &entry.key.trailing_trivia,
                &entry.colon.leading_trivia,
                child_level,
                false,
            )?;
            self.push_char(':')?;
            let had_colon_gap = self.emit_gap_comments(
                &entry.colon.trailing_trivia,
                &entry.value.first_token().leading_trivia,
                child_level,
                true,
            )?;
            if !had_colon_gap {
                self.push_char(' ')?;
            }
            self.format_value(&entry.value, child_level)?;

            let is_last = idx + 1 == map.entries.len();
            if !is_last || self.options.trailing_commas {
                self.push_char(',')?;
            }

            if let Some(comma) = &entry.comma {
                self.emit_trailing_comments(
                    &[
                        &entry.value.last_token().trailing_trivia,
                        &comma.leading_trivia,
                        &comma.trailing_trivia,
                    ],
                    child_level,
                )?;
            } else {
                self.emit_trailing_comments(
                    &[&entry.value.last_token().trailing_trivia],
                    child_level,
                )?;
            }
            self.push_str(self.nl())?;
        }

        if map.close_brace.has_leading_comment() {
            self.emit_leading_comments(
                &map.close_brace.leading_trivia,
                child_level,
                !map.entries.is_empty(),
            )?;
        }
        self.push_indent(level)?;
        self.push_char('}')?;
        Ok(())
    }

    fn emit_leading_comments(
        &mut self,
        trivia: &[TriviaPiece],
        level: usize,
        allow_leading_blank: bool,
    ) -> Result<(), HsonError> {
        let mut saw_any_comment = false;
        let mut newlines_since_last = 0usize;

        for piece in trivia {
            match piece.kind {
                TriviaKind::Newline => {
                    newlines_since_last = newlines_since_last.saturating_add(piece.newline_count());
                }
                TriviaKind::LineComment | TriviaKind::BlockComment => {
                    if saw_any_comment {
                        // Collapse multiple blank lines between consecutive comments to at most 1.
                        if newlines_since_last >= 2 {
                            self.push_str(self.nl())?;
                        }
                    } else if allow_leading_blank && newlines_since_last >= 1 {
                        // A blank line preceded this comment block after the previous entry.
                        self.push_str(self.nl())?;
                    }
                    self.push_indent(level)?;
                    self.push_str(&piece.text)?;
                    self.push_str(self.nl())?;
                    saw_any_comment = true;
                    newlines_since_last = 0;
                }
                TriviaKind::Whitespace => {}
            }
        }

        if !saw_any_comment && allow_leading_blank && newlines_since_last >= 1 {
            // Preserve a single intentional blank line between entries even without a comment.
            self.push_str(self.nl())?;
        } else if saw_any_comment && newlines_since_last >= 2 {
            // Preserve a single blank line between a comment block and the entry below it.
            self.push_str(self.nl())?;
        }
        Ok(())
    }

    /// Emits comments in the trivia gap between two adjacent structural tokens (P1-09).
    /// Returns `true` if any comment was emitted (including trailing space/newline separation).
    fn emit_gap_comments(
        &mut self,
        trailing: &[TriviaPiece],
        leading: &[TriviaPiece],
        indent_level: usize,
        space_after: bool,
    ) -> Result<bool, HsonError> {
        let mut emitted = false;
        let mut last_was_line = false;
        for piece in trailing.iter().chain(leading.iter()) {
            if !piece.is_comment() {
                continue;
            }
            if last_was_line {
                self.push_str(self.nl())?;
                self.push_indent(indent_level)?;
            } else {
                self.push_char(' ')?;
            }
            self.push_str(&piece.text)?;
            emitted = true;
            last_was_line = piece.kind == TriviaKind::LineComment;
        }
        if emitted {
            if last_was_line {
                self.push_str(self.nl())?;
                self.push_indent(indent_level)?;
            } else if space_after {
                self.push_char(' ')?;
            }
        }
        Ok(emitted)
    }

    /// Emits trailing comments across value/comma trivia slices, always terminating a line
    /// comment with a newline before emitting another comment so comments never merge (P1-10).
    fn emit_trailing_comments(
        &mut self,
        slices: &[&[TriviaPiece]],
        indent_level: usize,
    ) -> Result<(), HsonError> {
        let mut last_was_line = false;
        for slice in slices {
            for piece in *slice {
                if !piece.is_comment() {
                    continue;
                }
                if last_was_line {
                    self.push_str(self.nl())?;
                    self.push_indent(indent_level)?;
                } else {
                    self.push_char(' ')?;
                }
                self.push_str(&piece.text)?;
                last_was_line = piece.kind == TriviaKind::LineComment;
            }
        }
        Ok(())
    }

    fn try_measure_seq_inline(&self, seq: &CstSeq, is_tuple_literal: bool) -> Option<usize> {
        let mut width = 2usize; // `[]` or `()`
        for (idx, el) in seq.elements.iter().enumerate() {
            if idx > 0 {
                width += 2; // `, `
            }
            width += self.try_measure_value_inline(&el.value)?;
        }
        if is_tuple_literal && seq.elements.len() == 1 {
            width += 1; // `,`
        }
        Some(width)
    }

    fn try_measure_value_inline(&self, value: &CstValue) -> Option<usize> {
        match value {
            CstValue::Null(tok) | CstValue::Bool { token: tok, .. } => Some(tok.text.len()),
            CstValue::Number {
                minus,
                number,
                percent,
                ..
            } => Some(
                minus.as_ref().map_or(0, |t| t.text.len())
                    + number.text.len()
                    + percent.as_ref().map_or(0, |t| t.text.len()),
            ),
            CstValue::String { token, .. } => {
                if token.text.contains('\n') {
                    None
                } else {
                    Some(token.text.len())
                }
            }
            CstValue::Enum(e) => {
                let base = e.qualifier.as_ref().map_or(0, |t| t.text.len())
                    + 1
                    + e.variant.text.len();
                match &e.payload {
                    None => Some(base),
                    Some(payload) => Some(base + self.try_measure_seq_inline(payload, false)?),
                }
            }
            CstValue::List(seq) => self.try_measure_seq_inline(seq, false),
            CstValue::Tuple(seq) => self.try_measure_seq_inline(seq, true),
            CstValue::Map(map) if map.entries.is_empty() && !map.open_brace.has_trailing_comment() && !map.close_brace.has_leading_comment() => {
                Some(3)
            }
            CstValue::Map(_) => None,
        }
    }
}

fn count_leading_newlines(trivia: &[TriviaPiece]) -> usize {
    let mut count = 0usize;
    for piece in trivia {
        match piece.kind {
            TriviaKind::Newline => count = count.saturating_add(piece.newline_count()),
            TriviaKind::Whitespace => {}
            TriviaKind::LineComment | TriviaKind::BlockComment => break,
        }
    }
    count
}

fn value_forces_multiline(value: &CstValue) -> bool {
    match value {
        CstValue::Map(map) => !map.entries.is_empty(),
        CstValue::String { token, .. } => token.text.contains('\n'),
        CstValue::List(seq) | CstValue::Tuple(seq) => {
            seq.elements.iter().any(|el| value_forces_multiline(&el.value))
        }
        CstValue::Enum(e) => e
            .payload
            .as_ref()
            .is_some_and(|p| p.elements.iter().any(|el| value_forces_multiline(&el.value))),
        _ => false,
    }
}

fn value_has_internal_comments(value: &CstValue) -> bool {
    let mut found = false;
    let first_ptr = value.first_token() as *const CstToken;
    let last_ptr = value.last_token() as *const CstToken;
    value.for_each_token(&mut |tok| {
        if found {
            return;
        }
        let is_first = std::ptr::eq(tok, first_ptr);
        let is_last = std::ptr::eq(tok, last_ptr);
        if !is_first && tok.has_leading_comment() {
            found = true;
        }
        if !is_last && tok.has_trailing_comment() {
            found = true;
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hson;

    #[test]
    fn formatter_normalizes_layout_preserves_comments_and_is_idempotent() {
        let messy = r#"// Header comment
.{
name:"Hiraku", // inline name


  // Canvas note
  canvasSize:(1920,1080),
  blendSpace:BlendSpace.srgb,
  pos:  .rel( 50 ,  50 ),
  tags:[ "vn",  "engine",  "rust" ],
  oneTuple:(42,),
  nested:.{a:1,b:[.{x:1,y:2},.{x:3,y:4}]},
  emptyMap:.{},
  // Comment inside empty map
  todoMap:.{ /* fill later */ },
  // Footer note
}
// EOF comment"#;

        let formatted = format_source(messy).expect("format messy");
        let expected = "\
// Header comment
.{
    name: \"Hiraku\", // inline name

    // Canvas note
    canvasSize: (1920, 1080),
    blendSpace: BlendSpace.srgb,
    pos: .rel(50, 50),
    tags: [\"vn\", \"engine\", \"rust\"],
    oneTuple: (42,),
    nested: .{
        a: 1,
        b: [
            .{
                x: 1,
                y: 2,
            },
            .{
                x: 3,
                y: 4,
            },
        ],
    },
    emptyMap: .{},
    // Comment inside empty map
    todoMap: .{
        /* fill later */
    },
    // Footer note
}
// EOF comment
";
        assert_eq!(formatted, expected);

        // Idempotence check
        let formatted_twice = format_source(&formatted).expect("format twice");
        assert_eq!(formatted_twice, formatted, "formatter must be idempotent");

        // Semantic parity check
        assert_eq!(
            hson::parse(&formatted).expect("formatted must parse"),
            hson::parse(messy).expect("messy must parse")
        );
    }

    #[test]
    fn formatter_respects_max_line_width_and_custom_options() {
        let src = ".{ items: [\"alpha\", \"beta\", \"gamma\", \"delta\"] }";
        let narrow = format_source_with_options(
            src,
            &FormatOptions {
                indent_width: 2,
                line_ending: "\r\n",
                max_line_width: 24,
                trailing_commas: false,
                trailing_newline: true,
            },
        )
        .expect("format narrow");
        assert_eq!(
            narrow,
            ".{\r\n  items: [\r\n    \"alpha\",\r\n    \"beta\",\r\n    \"gamma\",\r\n    \"delta\"\r\n  ]\r\n}\r\n"
        );
        // Still idempotent with custom options
        assert_eq!(
            format_source_with_options(
                &narrow,
                &FormatOptions {
                    indent_width: 2,
                    line_ending: "\r\n",
                    max_line_width: 24,
                    trailing_commas: false,
                    trailing_newline: true,
                }
            )
            .expect("format narrow twice"),
            narrow
        );
    }

    #[test]
    fn regression_p1_09_formatter_preserves_intervening_map_and_enum_comments() {
        let src = ".{\n    width /* important */: /* pixels */ 320,\n    mode: BlendSpace /* color space */ .srgb,\n    size: .px /* units */ (100),\n}\n";
        let formatted = format_source(src).expect("format intervening comments");
        for comment in [
            "/* important */",
            "/* pixels */",
            "/* color space */",
            "/* units */",
        ] {
            assert!(
                formatted.contains(comment),
                "lost comment {comment} in:\n{formatted}"
            );
        }
        assert_eq!(
            hson::parse(&formatted).expect("reparse formatted"),
            hson::parse(src).expect("parse original")
        );
        // Idempotent
        assert_eq!(format_source(&formatted).unwrap(), formatted);
    }

    #[test]
    fn regression_p1_10_formatter_preserves_pre_comma_comments_and_separates_line_comments() {
        let pre_comma = "[\n    1\n    /* retain this */\n    , 2\n]\n";
        let formatted = format_source(pre_comma).expect("format pre-comma comment");
        assert!(
            formatted.contains("/* retain this */"),
            "lost pre-comma comment in:\n{formatted}"
        );
        assert_eq!(
            hson::parse(&formatted).unwrap(),
            hson::parse(pre_comma).unwrap()
        );
        assert_eq!(format_source(&formatted).unwrap(), formatted);

        let two_lines = "[\n    1 // first\n    , // second\n    2\n]\n";
        let formatted_lines = format_source(two_lines).expect("format consecutive line comments");
        let first_line = formatted_lines
            .lines()
            .find(|l| l.contains("// first"))
            .expect("missing // first");
        assert!(
            !first_line.contains("// second"),
            "line comments were merged onto one line: {first_line}"
        );
        assert!(formatted_lines.contains("// second"));
        assert_eq!(
            hson::parse(&formatted_lines).unwrap(),
            hson::parse(two_lines).unwrap()
        );
        assert_eq!(format_source(&formatted_lines).unwrap(), formatted_lines);
    }

    #[test]
    fn regression_r2_p1_07_formatter_bounds_indent_width_and_output_bytes() {
        let src = ".{ a: .{ b: 1 } }";
        let huge_indent = FormatOptions {
            indent_width: 1_000_000,
            ..FormatOptions::default()
        };
        assert!(
            format_source_with_options(src, &huge_indent).is_err(),
            "excessive indent_width must be rejected"
        );

        let doc = CstDocument::parse(src).unwrap();
        let bounded = format_document(&doc, &huge_indent);
        assert!(bounded.len() < 1024, "format_document must clamp indent width");
        assert_eq!(hson::parse(&bounded).unwrap(), hson::parse(src).unwrap());

        // Compact deeply nested input near MAX_SOURCE_BYTES that would expand past 16 MiB on formatting.
        let mut compact = String::new();
        let entry_count = 30_000usize;
        compact.push_str(&".{a:".repeat(40));
        compact.push_str(".{");
        for i in 0..entry_count {
            compact.push_str(&format!("k{i}:1,"));
        }
        compact.push('}');
        compact.push_str(&"}".repeat(40));
        // Each of the 30,000 entries at depth 41 with indent_width=16 would need 41*16 = 656 spaces (~19.7 MB > 16 MB).
        let wide_opts = FormatOptions {
            indent_width: MAX_FORMAT_INDENT_WIDTH,
            ..FormatOptions::default()
        };
        let err = format_source_with_options(&compact, &wide_opts)
            .expect_err("formatted expansion over MAX_SOURCE_BYTES must fail");
        assert!(err.to_string().contains("byte budget"), "{err}");
    }
}
