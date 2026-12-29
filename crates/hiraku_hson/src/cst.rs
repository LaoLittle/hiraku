//! Lossless Concrete Syntax Tree (CST), comment-preserving [`HsonPatcher`], and `.hson` formatter.
//!
//! [`CstDocument`] captures every lexical token and every byte of surrounding trivia
//! (whitespace, newlines including CRLF, `//` line comments, and nested `/* ... */`
//! block comments), guaranteeing exact byte-for-byte round-trip reconstruction:
//! `CstDocument::parse(source)?.to_source() == source`.

pub mod format;
pub mod patcher;

pub use format::{FormatOptions, format_document, format_source, format_source_with_options};
pub use patcher::{HsonPatcher, PatchError};

use crate::{
    hson::{
        HsonError, HsonKeyStyle, HsonMap, HsonPathSegment, HsonSeqStyle, HsonStringStyle,
        HsonValue, SpannedHsonDocument, SpannedHsonKind, SpannedHsonMap, SpannedHsonSeq,
        SpannedHsonSymbol, SpannedHsonValue, parse_spanned,
    },
    lex::{self, TokenKind as RawToken},
    span::Span,
};

/// Kind of non-semantic trivia attached to a [`CstToken`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriviaKind {
    /// Horizontal whitespace (spaces, tabs, etc., excluding `\n` and `\r\n`).
    Whitespace,
    /// Single line break (`\n` or `\r\n`).
    Newline,
    /// `// ...` single-line comment (excluding terminating `\r\n` or `\n`).
    LineComment,
    /// `/* ... */` (possibly nested) block comment.
    BlockComment,
}

/// One piece of trivia preserving exact source text and original byte span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriviaPiece {
    pub kind: TriviaKind,
    pub text: String,
    pub span: Span,
}

impl TriviaPiece {
    pub fn new(kind: TriviaKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            span: Span { start: 0, end: 0 },
        }
    }

    pub fn whitespace(text: impl Into<String>) -> Self {
        Self::new(TriviaKind::Whitespace, text)
    }

    pub fn newline(text: impl Into<String>) -> Self {
        Self::new(TriviaKind::Newline, text)
    }

    pub fn is_comment(&self) -> bool {
        matches!(
            self.kind,
            TriviaKind::LineComment | TriviaKind::BlockComment
        )
    }
}

/// Lexical token classification inside [`CstDocument`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CstTokenKind {
    Ident,
    Number,
    String,
    Dot,
    Comma,
    Colon,
    Minus,
    Percent,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Eof,
}

/// A single source token together with its attached leading and trailing trivia.
///
/// Trivia follows Roslyn-style attachment:
/// - `trailing_trivia` owns same-line horizontal whitespace, same-line comments,
///   and the single terminating line break (`\n` or `\r\n`) if present.
/// - `leading_trivia` owns blank lines, standalone comments, and indentation
///   preceding the token on its own line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CstToken {
    pub kind: CstTokenKind,
    pub text: String,
    pub span: Span,
    pub leading_trivia: Vec<TriviaPiece>,
    pub trailing_trivia: Vec<TriviaPiece>,
}

impl CstToken {
    pub fn synthetic(kind: CstTokenKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            span: Span { start: 0, end: 0 },
            leading_trivia: Vec::new(),
            trailing_trivia: Vec::new(),
        }
    }

    pub fn write_source(&self, out: &mut String) {
        for piece in &self.leading_trivia {
            out.push_str(&piece.text);
        }
        out.push_str(&self.text);
        for piece in &self.trailing_trivia {
            out.push_str(&piece.text);
        }
    }

    pub fn has_leading_comment(&self) -> bool {
        self.leading_trivia.iter().any(TriviaPiece::is_comment)
    }

    pub fn has_trailing_comment(&self) -> bool {
        self.trailing_trivia.iter().any(TriviaPiece::is_comment)
    }

    pub fn ends_with_newline(&self) -> bool {
        self.trailing_trivia
            .last()
            .is_some_and(|piece| piece.kind == TriviaKind::Newline)
    }
}

/// Decoded numeric value stored alongside lossless number tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CstNumberValue {
    Integer(i64),
    Unsigned(u64),
    Float(f64),
}

/// Complete lossless HSON Concrete Syntax Tree.
#[derive(Clone, Debug, PartialEq)]
pub struct CstDocument {
    pub root: CstValue,
    pub eof: CstToken,
}

/// One CST value node.
#[derive(Clone, Debug, PartialEq)]
pub enum CstValue {
    Null(CstToken),
    Bool {
        token: CstToken,
        value: bool,
    },
    Number {
        minus: Option<CstToken>,
        number: CstToken,
        percent: Option<CstToken>,
        value: CstNumberValue,
    },
    String {
        token: CstToken,
        style: HsonStringStyle,
        decoded: String,
    },
    Enum(Box<CstEnum>),
    List(Box<CstSeq>),
    Tuple(Box<CstSeq>),
    Map(Box<CstMap>),
}

/// Enum literal node (`.srgb`, `BlendSpace.srgb`, `.abs(100)`, `Pos.rel(50, 50)`).
#[derive(Clone, Debug, PartialEq)]
pub struct CstEnum {
    pub qualifier: Option<CstToken>,
    pub dot: CstToken,
    pub variant: CstToken,
    pub payload: Option<CstSeq>,
}

/// List `[...]` or tuple `(...)` container node.
#[derive(Clone, Debug, PartialEq)]
pub struct CstSeq {
    pub style: HsonSeqStyle,
    pub open: CstToken,
    pub elements: Vec<CstElement>,
    pub close: CstToken,
}

/// One element inside a [`CstSeq`].
#[derive(Clone, Debug, PartialEq)]
pub struct CstElement {
    pub value: CstValue,
    pub comma: Option<CstToken>,
}

/// Map `.{ ... }` container node preserving insertion order and all tokens/trivia.
#[derive(Clone, Debug, PartialEq)]
pub struct CstMap {
    pub dot: CstToken,
    pub open_brace: CstToken,
    pub entries: Vec<CstMapEntry>,
    pub close_brace: CstToken,
}

/// One `key: value` entry inside a [`CstMap`].
#[derive(Clone, Debug, PartialEq)]
pub struct CstMapEntry {
    pub key: CstToken,
    pub key_style: HsonKeyStyle,
    pub decoded_key: String,
    pub colon: CstToken,
    pub value: CstValue,
    pub comma: Option<CstToken>,
}

/// Parse an HSON document into a lossless [`CstDocument`].
pub fn parse(source: &str) -> Result<CstDocument, HsonError> {
    CstDocument::parse(source)
}

impl CstDocument {
    /// Parse an HSON document into a lossless [`CstDocument`].
    pub fn parse(source: &str) -> Result<Self, HsonError> {
        let spanned = parse_spanned(source)?;
        Ok(build_cst_from_spanned(source, &spanned))
    }

    /// Reconstruct the exact HSON source text from the CST.
    pub fn to_source(&self) -> String {
        let mut out = String::new();
        self.write_source(&mut out);
        out
    }

    /// Append the reconstructed HSON source text into `out`.
    pub fn write_source(&self, out: &mut String) {
        self.root.write_source(out);
        self.eof.write_source(out);
    }

    /// Convert this CST into an unspanned semantic [`HsonValue`].
    pub fn to_value(&self) -> HsonValue {
        self.root.to_value()
    }

    /// Collect all comments in the document in source order.
    pub fn comments(&self) -> Vec<&TriviaPiece> {
        let mut out = Vec::new();
        self.for_each_token(&mut |token| {
            for piece in &token.leading_trivia {
                if piece.is_comment() {
                    out.push(piece);
                }
            }
            for piece in &token.trailing_trivia {
                if piece.is_comment() {
                    out.push(piece);
                }
            }
        });
        out
    }

    /// Navigate down a path from the document root.
    pub fn lookup(&self, path: &[HsonPathSegment<'_>]) -> Option<&CstValue> {
        self.root.lookup(path)
    }

    /// Detect the dominant line ending (`"\r\n"` if any CRLF newline occurs, otherwise `"\n"`).
    pub fn detect_line_ending(&self) -> &'static str {
        let mut found_crlf = false;
        self.for_each_token(&mut |token| {
            if !found_crlf {
                for piece in token
                    .leading_trivia
                    .iter()
                    .chain(token.trailing_trivia.iter())
                {
                    if piece.kind == TriviaKind::Newline && piece.text == "\r\n" {
                        found_crlf = true;
                        break;
                    }
                }
            }
        });
        if found_crlf { "\r\n" } else { "\n" }
    }

    /// Returns `true` if any token or trivia in the document contains a newline.
    pub fn is_multiline(&self) -> bool {
        let mut multiline = false;
        self.for_each_token(&mut |token| {
            if !multiline
                && (token.text.contains('\n')
                    || token
                        .leading_trivia
                        .iter()
                        .chain(token.trailing_trivia.iter())
                        .any(|piece| {
                            piece.kind == TriviaKind::Newline || piece.text.contains('\n')
                        }))
            {
                multiline = true;
            }
        });
        multiline
    }

    pub(crate) fn for_each_token<'a>(&'a self, f: &mut impl FnMut(&'a CstToken)) {
        self.root.for_each_token(f);
        f(&self.eof);
    }
}

impl CstValue {
    pub fn write_source(&self, out: &mut String) {
        self.for_each_token(&mut |token| token.write_source(out));
    }

    pub fn to_source(&self) -> String {
        let mut out = String::new();
        self.write_source(&mut out);
        out
    }

    pub fn as_map(&self) -> Option<&CstMap> {
        match self {
            Self::Map(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_map_mut(&mut self) -> Option<&mut CstMap> {
        match self {
            Self::Map(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_seq(&self) -> Option<&CstSeq> {
        match self {
            Self::List(seq) | Self::Tuple(seq) => Some(seq),
            _ => None,
        }
    }

    pub fn as_seq_mut(&mut self) -> Option<&mut CstSeq> {
        match self {
            Self::List(seq) | Self::Tuple(seq) => Some(seq),
            _ => None,
        }
    }

    pub fn lookup(&self, path: &[HsonPathSegment<'_>]) -> Option<&CstValue> {
        let mut current = self;
        for step in path {
            current = match step {
                HsonPathSegment::Field(key) => &current.as_map()?.get(key)?.value,
                HsonPathSegment::Index(idx) => &current.as_seq()?.elements.get(*idx)?.value,
            };
        }
        Some(current)
    }

    pub fn to_value(&self) -> HsonValue {
        match self {
            Self::Null(_) => HsonValue::Null,
            Self::Bool { value, .. } => HsonValue::Bool(*value),
            Self::Number { value, .. } => match *value {
                CstNumberValue::Integer(v) => HsonValue::Integer(v),
                CstNumberValue::Unsigned(v) => HsonValue::Unsigned(v),
                CstNumberValue::Float(v) => HsonValue::Float(v),
            },
            Self::String { decoded, .. } => HsonValue::String(decoded.clone()),
            Self::Enum(enum_node) => HsonValue::Enum {
                type_name: enum_node.qualifier.as_ref().map(|t| t.text.clone()),
                variant: enum_node.variant.text.clone(),
                payload: enum_node
                    .payload
                    .as_ref()
                    .map(|seq| seq.elements.iter().map(|el| el.value.to_value()).collect())
                    .unwrap_or_default(),
            },
            Self::List(seq) | Self::Tuple(seq) => {
                HsonValue::Array(seq.elements.iter().map(|el| el.value.to_value()).collect())
            }
            Self::Map(map) => HsonValue::Map(
                map.entries
                    .iter()
                    .map(|entry| (entry.decoded_key.clone(), entry.value.to_value()))
                    .collect::<HsonMap>(),
            ),
        }
    }

    pub fn first_token(&self) -> &CstToken {
        match self {
            Self::Null(tok) | Self::Bool { token: tok, .. } | Self::String { token: tok, .. } => {
                tok
            }
            Self::Number { minus, number, .. } => minus.as_ref().unwrap_or(number),
            Self::Enum(e) => e.qualifier.as_ref().unwrap_or(&e.dot),
            Self::List(seq) | Self::Tuple(seq) => &seq.open,
            Self::Map(map) => &map.dot,
        }
    }

    pub fn first_token_mut(&mut self) -> &mut CstToken {
        match self {
            Self::Null(tok) | Self::Bool { token: tok, .. } | Self::String { token: tok, .. } => {
                tok
            }
            Self::Number { minus, number, .. } => minus.as_mut().unwrap_or(number),
            Self::Enum(e) => e.qualifier.as_mut().unwrap_or(&mut e.dot),
            Self::List(seq) | Self::Tuple(seq) => &mut seq.open,
            Self::Map(map) => &mut map.dot,
        }
    }

    pub fn last_token(&self) -> &CstToken {
        match self {
            Self::Null(tok) | Self::Bool { token: tok, .. } | Self::String { token: tok, .. } => {
                tok
            }
            Self::Number {
                number, percent, ..
            } => percent.as_ref().unwrap_or(number),
            Self::Enum(e) => e
                .payload
                .as_ref()
                .map_or(&e.variant, |payload| &payload.close),
            Self::List(seq) | Self::Tuple(seq) => &seq.close,
            Self::Map(map) => &map.close_brace,
        }
    }

    pub fn last_token_mut(&mut self) -> &mut CstToken {
        match self {
            Self::Null(tok) | Self::Bool { token: tok, .. } | Self::String { token: tok, .. } => {
                tok
            }
            Self::Number {
                number, percent, ..
            } => percent.as_mut().unwrap_or(number),
            Self::Enum(e) => e
                .payload
                .as_mut()
                .map_or(&mut e.variant, |payload| &mut payload.close),
            Self::List(seq) | Self::Tuple(seq) => &mut seq.close,
            Self::Map(map) => &mut map.close_brace,
        }
    }

    pub(crate) fn for_each_token<'a>(&'a self, f: &mut impl FnMut(&'a CstToken)) {
        match self {
            Self::Null(tok) | Self::Bool { token: tok, .. } | Self::String { token: tok, .. } => {
                f(tok)
            }
            Self::Number {
                minus,
                number,
                percent,
                ..
            } => {
                if let Some(m) = minus {
                    f(m);
                }
                f(number);
                if let Some(p) = percent {
                    f(p);
                }
            }
            Self::Enum(e) => {
                if let Some(q) = &e.qualifier {
                    f(q);
                }
                f(&e.dot);
                f(&e.variant);
                if let Some(payload) = &e.payload {
                    payload.for_each_token(f);
                }
            }
            Self::List(seq) | Self::Tuple(seq) => seq.for_each_token(f),
            Self::Map(map) => {
                f(&map.dot);
                f(&map.open_brace);
                for entry in &map.entries {
                    f(&entry.key);
                    f(&entry.colon);
                    entry.value.for_each_token(f);
                    if let Some(comma) = &entry.comma {
                        f(comma);
                    }
                }
                f(&map.close_brace);
            }
        }
    }
}

impl CstSeq {
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    pub(crate) fn for_each_token<'a>(&'a self, f: &mut impl FnMut(&'a CstToken)) {
        f(&self.open);
        for el in &self.elements {
            el.value.for_each_token(f);
            if let Some(comma) = &el.comma {
                f(comma);
            }
        }
        f(&self.close);
    }
}

impl CstMap {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&CstMapEntry> {
        self.entries.iter().find(|entry| entry.decoded_key == key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut CstMapEntry> {
        self.entries
            .iter_mut()
            .find(|entry| entry.decoded_key == key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn is_multiline(&self) -> bool {
        if self.open_brace.ends_with_newline()
            || self
                .close_brace
                .leading_trivia
                .iter()
                .any(|p| p.kind == TriviaKind::Newline)
        {
            return true;
        }
        self.entries.iter().any(|entry| {
            entry
                .key
                .leading_trivia
                .iter()
                .any(|p| p.kind == TriviaKind::Newline)
                || entry
                    .comma
                    .as_ref()
                    .map_or_else(|| entry.value.last_token().ends_with_newline(), |c| c.ends_with_newline())
        })
    }
}

// ---------------------------------------------------------------------------
// Lossless CST construction from SpannedHsonDocument + exact source gaps
// ---------------------------------------------------------------------------

fn build_cst_from_spanned(source: &str, doc: &SpannedHsonDocument) -> CstDocument {
    let mut specs = Vec::new();
    collect_value_tokens(source, &doc.root, &mut specs);

    let mut tokens: Vec<CstToken> = Vec::with_capacity(specs.len());
    let mut cursor = 0usize;

    for (kind, span) in specs {
        let gap = &source[cursor..span.start];
        let pieces = tokenize_trivia_gap(gap, cursor);
        let leading_trivia = if let Some(prev) = tokens.last_mut() {
            let (trailing, leading) = split_trailing_and_leading(pieces);
            prev.trailing_trivia = trailing;
            leading
        } else {
            pieces
        };
        tokens.push(CstToken {
            kind,
            text: source[span.range()].to_owned(),
            span,
            leading_trivia,
            trailing_trivia: Vec::new(),
        });
        cursor = span.end;
    }

    let tail_pieces = tokenize_trivia_gap(&source[cursor..], cursor);
    let eof_leading = if let Some(last) = tokens.last_mut() {
        let (trailing, leading) = split_trailing_and_leading(tail_pieces);
        last.trailing_trivia = trailing;
        leading
    } else {
        tail_pieces
    };

    let eof = CstToken {
        kind: CstTokenKind::Eof,
        text: String::new(),
        span: Span {
            start: source.len(),
            end: source.len(),
        },
        leading_trivia: eof_leading,
        trailing_trivia: Vec::new(),
    };

    let mut iter = tokens.into_iter();
    let root = rebuild_value(source, &doc.root, &mut iter);
    debug_assert!(iter.next().is_none(), "all collected CST tokens must be consumed");

    CstDocument { root, eof }
}

fn split_number_spans(source: &str, span: Span, has_percent: bool) -> (Option<Span>, Span, Option<Span>) {
    let slice = &source[span.range()];
    let mut num_start = span.start;
    let minus_span = if slice.starts_with('-') {
        let minus = Span {
            start: span.start,
            end: span.start + 1,
        };
        // Find where the actual numeric literal starts after optional trivia between `-` and digits.
        let after_minus = &source[minus.end..span.end];
        let mut offset = 0usize;
        for raw in lex::tokenize_with_template_expressions(after_minus, false) {
            if matches!(
                raw.kind,
                RawToken::Whitespace
                    | RawToken::NewLine
                    | RawToken::LineComment { .. }
                    | RawToken::BlockComment { .. }
            ) {
                offset += raw.len as usize;
            } else {
                break;
            }
        }
        num_start = minus.end + offset;
        Some(minus)
    } else {
        None
    };

    let (num_end, percent_span) = if has_percent && slice.ends_with('%') {
        (
            span.end - 1,
            Some(Span {
                start: span.end - 1,
                end: span.end,
            }),
        )
    } else {
        (span.end, None)
    };

    (
        minus_span,
        Span {
            start: num_start,
            end: num_end,
        },
        percent_span,
    )
}

fn collect_value_tokens(source: &str, val: &SpannedHsonValue, out: &mut Vec<(CstTokenKind, Span)>) {
    match &val.kind {
        SpannedHsonKind::Null | SpannedHsonKind::Bool(_) => {
            out.push((CstTokenKind::Ident, val.span));
        }
        SpannedHsonKind::Integer { has_percent, .. }
        | SpannedHsonKind::Unsigned { has_percent, .. }
        | SpannedHsonKind::Float { has_percent, .. } => {
            let (minus, number, percent) = split_number_spans(source, val.span, *has_percent);
            if let Some(m) = minus {
                out.push((CstTokenKind::Minus, m));
            }
            out.push((CstTokenKind::Number, number));
            if let Some(p) = percent {
                out.push((CstTokenKind::Percent, p));
            }
        }
        SpannedHsonKind::String { .. } => {
            out.push((CstTokenKind::String, val.span));
        }
        SpannedHsonKind::Symbol(sym) => collect_symbol_tokens(source, sym, out),
        SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => {
            collect_seq_tokens(source, seq, out);
        }
        SpannedHsonKind::Map(map) => collect_map_tokens(source, map, out),
    }
}

fn collect_symbol_tokens(
    source: &str,
    sym: &SpannedHsonSymbol,
    out: &mut Vec<(CstTokenKind, Span)>,
) {
    if let Some(q_span) = sym.qualifier_span {
        out.push((CstTokenKind::Ident, q_span));
    }
    out.push((CstTokenKind::Dot, sym.dot_span));
    out.push((CstTokenKind::Ident, sym.variant_span));
    if let Some(payload) = &sym.payload {
        collect_seq_tokens(source, payload, out);
    }
}

fn collect_seq_tokens(source: &str, seq: &SpannedHsonSeq, out: &mut Vec<(CstTokenKind, Span)>) {
    let (open_kind, close_kind) = match seq.style {
        HsonSeqStyle::List => (CstTokenKind::LBracket, CstTokenKind::RBracket),
        HsonSeqStyle::Tuple => (CstTokenKind::LParen, CstTokenKind::RParen),
    };
    out.push((open_kind, seq.open_span));
    for el in &seq.elements {
        collect_value_tokens(source, &el.value, out);
        if let Some(comma_span) = el.trailing_comma_span {
            out.push((CstTokenKind::Comma, comma_span));
        }
    }
    out.push((close_kind, seq.close_span));
}

fn collect_map_tokens(source: &str, map: &SpannedHsonMap, out: &mut Vec<(CstTokenKind, Span)>) {
    out.push((CstTokenKind::Dot, map.dot_span));
    out.push((CstTokenKind::LBrace, map.open_brace_span));
    for entry in map.entries.values() {
        let key_kind = match entry.key_style {
            HsonKeyStyle::Ident => CstTokenKind::Ident,
            HsonKeyStyle::SingleQuoted
            | HsonKeyStyle::DoubleQuoted
            | HsonKeyStyle::RawMultiline => CstTokenKind::String,
        };
        out.push((key_kind, entry.key_span));
        out.push((CstTokenKind::Colon, entry.colon_span));
        collect_value_tokens(source, &entry.value, out);
        if let Some(comma_span) = entry.trailing_comma_span {
            out.push((CstTokenKind::Comma, comma_span));
        }
    }
    out.push((CstTokenKind::RBrace, map.close_brace_span));
}

fn next_token(iter: &mut std::vec::IntoIter<CstToken>) -> CstToken {
    iter.next()
        .unwrap_or_else(|| CstToken::synthetic(CstTokenKind::Eof, ""))
}

fn rebuild_value(
    source: &str,
    val: &SpannedHsonValue,
    iter: &mut std::vec::IntoIter<CstToken>,
) -> CstValue {
    match &val.kind {
        SpannedHsonKind::Null => CstValue::Null(next_token(iter)),
        SpannedHsonKind::Bool(flag) => CstValue::Bool {
            token: next_token(iter),
            value: *flag,
        },
        SpannedHsonKind::Integer { value, has_percent } => {
            let (minus_s, _, percent_s) = split_number_spans(source, val.span, *has_percent);
            CstValue::Number {
                minus: minus_s.map(|_| next_token(iter)),
                number: next_token(iter),
                percent: percent_s.map(|_| next_token(iter)),
                value: CstNumberValue::Integer(*value),
            }
        }
        SpannedHsonKind::Unsigned { value, has_percent } => {
            let (minus_s, _, percent_s) = split_number_spans(source, val.span, *has_percent);
            CstValue::Number {
                minus: minus_s.map(|_| next_token(iter)),
                number: next_token(iter),
                percent: percent_s.map(|_| next_token(iter)),
                value: CstNumberValue::Unsigned(*value),
            }
        }
        SpannedHsonKind::Float { value, has_percent } => {
            let (minus_s, _, percent_s) = split_number_spans(source, val.span, *has_percent);
            CstValue::Number {
                minus: minus_s.map(|_| next_token(iter)),
                number: next_token(iter),
                percent: percent_s.map(|_| next_token(iter)),
                value: CstNumberValue::Float(*value),
            }
        }
        SpannedHsonKind::String { value, style } => CstValue::String {
            token: next_token(iter),
            style: *style,
            decoded: value.clone(),
        },
        SpannedHsonKind::Symbol(sym) => CstValue::Enum(Box::new(CstEnum {
            qualifier: sym.qualifier_span.map(|_| next_token(iter)),
            dot: next_token(iter),
            variant: next_token(iter),
            payload: sym
                .payload
                .as_ref()
                .map(|seq| rebuild_seq(source, seq, iter)),
        })),
        SpannedHsonKind::List(seq) => CstValue::List(Box::new(rebuild_seq(source, seq, iter))),
        SpannedHsonKind::Tuple(seq) => CstValue::Tuple(Box::new(rebuild_seq(source, seq, iter))),
        SpannedHsonKind::Map(map) => CstValue::Map(Box::new(rebuild_map(source, map, iter))),
    }
}

fn rebuild_seq(
    source: &str,
    seq: &SpannedHsonSeq,
    iter: &mut std::vec::IntoIter<CstToken>,
) -> CstSeq {
    let open = next_token(iter);
    let mut elements = Vec::with_capacity(seq.elements.len());
    for el in &seq.elements {
        let value = rebuild_value(source, &el.value, iter);
        let comma = el.trailing_comma_span.map(|_| next_token(iter));
        elements.push(CstElement { value, comma });
    }
    let close = next_token(iter);
    CstSeq {
        style: seq.style,
        open,
        elements,
        close,
    }
}

fn rebuild_map(
    source: &str,
    map: &SpannedHsonMap,
    iter: &mut std::vec::IntoIter<CstToken>,
) -> CstMap {
    let dot = next_token(iter);
    let open_brace = next_token(iter);
    let mut entries = Vec::with_capacity(map.entries.len());
    for entry in map.entries.values() {
        let key = next_token(iter);
        let colon = next_token(iter);
        let value = rebuild_value(source, &entry.value, iter);
        let comma = entry.trailing_comma_span.map(|_| next_token(iter));
        entries.push(CstMapEntry {
            key,
            key_style: entry.key_style,
            decoded_key: entry.key.clone(),
            colon,
            value,
            comma,
        });
    }
    let close_brace = next_token(iter);
    CstMap {
        dot,
        open_brace,
        entries,
        close_brace,
    }
}

fn tokenize_trivia_gap(gap: &str, base_offset: usize) -> Vec<TriviaPiece> {
    if gap.is_empty() {
        return Vec::new();
    }
    let raw_tokens: Vec<(RawToken, usize, usize)> = {
        let mut offset = 0usize;
        let mut list = Vec::new();
        for tok in lex::tokenize_with_template_expressions(gap, false) {
            let start = offset;
            offset += tok.len as usize;
            list.push((tok.kind, start, offset));
        }
        list
    };

    let mut pieces = Vec::with_capacity(raw_tokens.len());
    let mut idx = 0usize;
    while idx < raw_tokens.len() {
        let (kind, start, end) = raw_tokens[idx];
        let slice = &gap[start..end];
        let next_is_lf = raw_tokens
            .get(idx + 1)
            .is_some_and(|(next_kind, _, _)| matches!(next_kind, RawToken::NewLine));

        match kind {
            RawToken::Whitespace if slice.ends_with('\r') && next_is_lf => {
                let prefix_len = slice.len() - 1;
                if prefix_len > 0 {
                    pieces.push(TriviaPiece {
                        kind: TriviaKind::Whitespace,
                        text: slice[..prefix_len].to_owned(),
                        span: Span {
                            start: base_offset + start,
                            end: base_offset + start + prefix_len,
                        },
                    });
                }
                let (_, _, lf_end) = raw_tokens[idx + 1];
                pieces.push(TriviaPiece {
                    kind: TriviaKind::Newline,
                    text: gap[start + prefix_len..lf_end].to_owned(),
                    span: Span {
                        start: base_offset + start + prefix_len,
                        end: base_offset + lf_end,
                    },
                });
                idx += 2;
            }
            RawToken::LineComment { .. } if slice.ends_with('\r') && next_is_lf => {
                let comment_len = slice.len() - 1;
                pieces.push(TriviaPiece {
                    kind: TriviaKind::LineComment,
                    text: slice[..comment_len].to_owned(),
                    span: Span {
                        start: base_offset + start,
                        end: base_offset + start + comment_len,
                    },
                });
                let (_, _, lf_end) = raw_tokens[idx + 1];
                pieces.push(TriviaPiece {
                    kind: TriviaKind::Newline,
                    text: gap[start + comment_len..lf_end].to_owned(),
                    span: Span {
                        start: base_offset + start + comment_len,
                        end: base_offset + lf_end,
                    },
                });
                idx += 2;
            }
            RawToken::Whitespace => {
                pieces.push(TriviaPiece {
                    kind: TriviaKind::Whitespace,
                    text: slice.to_owned(),
                    span: Span {
                        start: base_offset + start,
                        end: base_offset + end,
                    },
                });
                idx += 1;
            }
            RawToken::NewLine => {
                pieces.push(TriviaPiece {
                    kind: TriviaKind::Newline,
                    text: slice.to_owned(),
                    span: Span {
                        start: base_offset + start,
                        end: base_offset + end,
                    },
                });
                idx += 1;
            }
            RawToken::LineComment { .. } => {
                pieces.push(TriviaPiece {
                    kind: TriviaKind::LineComment,
                    text: slice.to_owned(),
                    span: Span {
                        start: base_offset + start,
                        end: base_offset + end,
                    },
                });
                idx += 1;
            }
            RawToken::BlockComment { .. } => {
                pieces.push(TriviaPiece {
                    kind: TriviaKind::BlockComment,
                    text: slice.to_owned(),
                    span: Span {
                        start: base_offset + start,
                        end: base_offset + end,
                    },
                });
                idx += 1;
            }
            _ => {
                pieces.push(TriviaPiece {
                    kind: TriviaKind::Whitespace,
                    text: slice.to_owned(),
                    span: Span {
                        start: base_offset + start,
                        end: base_offset + end,
                    },
                });
                idx += 1;
            }
        }
    }
    pieces
}

fn split_trailing_and_leading(mut pieces: Vec<TriviaPiece>) -> (Vec<TriviaPiece>, Vec<TriviaPiece>) {
    if let Some(nl_idx) = pieces.iter().position(|p| p.kind == TriviaKind::Newline) {
        let leading = pieces.split_off(nl_idx + 1);
        (pieces, leading)
    } else {
        (pieces, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hson;

    #[test]
    fn cst_lossless_round_trip_preserves_every_byte_across_rich_documents() {
        let samples = [
            // Full CRLF document with line/block/nested comments, CJK, tuples, symbols, enum payloads, raw strings
            concat!(
                "// Top comment\r\n",
                "/* Outer /* nested */ block */\r\n",
                ".{\r\n",
                "    name: \"Project Hiraku\", // inline note\r\n",
                "    // 中文注释\r\n",
                "    canvasSize: (1920, 1080),\r\n",
                "    blendSpace: .srgb,\r\n",
                "    qualified: BlendSpace.linear,\r\n",
                "    dim: .abs(100),\r\n",
                "    pos: Position.rel(50%, -12.5%),\r\n",
                "    negSpaced: - /* comment */ 42,\r\n",
                "    'single-key': 'hello',\r\n",
                "    rawText: \"\"\"\r\n",
                "        line 1\r\n",
                "        line 2\r\n",
                "        \"\"\",\r\n",
                "    emptyMap: .{ /* todo */ },\r\n",
                "    emptyTuple: (),\r\n",
                "    oneTuple: (7,),\r\n",
                "    newlineSeparated: .{\r\n",
                "        a: 1\r\n",
                "        b: 2\r\n",
                "    }\r\n",
                "    // footer comment\r\n",
                "} // eof inline\r\n",
                "// trailing file comment",
            ),
            ".{}",
            "[]",
            "()",
            "(42,)",
            "  .srgb  ",
            "Position.rel(1, 2,)",
            ".{ a: 1, b: [true, false, null, 1_000, 1.5e-2] }",
        ];

        for sample in samples {
            let doc = CstDocument::parse(sample).expect("sample must parse into CST");
            assert_eq!(
                doc.to_source(),
                sample,
                "CST round-trip must be byte-for-byte identical"
            );
            assert_eq!(
                doc.to_value(),
                hson::parse(sample).expect("plain parse"),
                "CST semantic value must match plain parse"
            );
        }
    }

    #[test]
    fn cst_collects_all_comments_in_order() {
        let src = "// a\n.{ /* b */ x: 1, // c\n // d\n y: 2\n}\n// e\n";
        let doc = CstDocument::parse(src).expect("parse");
        let texts: Vec<&str> = doc.comments().into_iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["// a", "/* b */", "// c", "// d", "// e"]);
    }
}
