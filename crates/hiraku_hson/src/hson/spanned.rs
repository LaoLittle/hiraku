//! Authoritative spanned AST and lookup index for HSON documents.
//!
//! [`SpannedHsonDocument`] (aliased as [`HsonSpanIndex`]) is produced directly by
//! the HSON parser via [`super::parse_spanned`], preserving exact byte [`Span`]s for
//! map keys, colons, values, trailing commas, container inner insertion ranges,
//! tuple vs list syntax, `.variant` vs `Type.variant` symbols, string delimiters,
//! and standalone/inline comments.

use indexmap::IndexMap;

use super::{HsonMap, HsonValue};
use crate::span::Span;

/// Alias for [`SpannedHsonDocument`] when used as a read-only span lookup index.
pub type HsonSpanIndex = SpannedHsonDocument;

/// Kind of comment trivia recorded in an [`SpannedHsonDocument`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HsonCommentKind {
    /// `// ...` single-line comment (excluding trailing `\r` / `\n`).
    Line,
    /// `/* ... */` (possibly nested) block comment.
    Block,
}

/// Byte span and kind of a comment encountered in HSON source order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HsonCommentSpan {
    pub kind: HsonCommentKind,
    pub span: Span,
}

/// Source delimiter style of an HSON string literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HsonStringStyle {
    /// `'...'` single-quoted string literal.
    SingleQuoted,
    /// `"..."` double-quoted string literal.
    DoubleQuoted,
    /// `"""..."""` raw multiline dedented string literal.
    RawMultiline,
}

/// Source spelling style of a map entry key in `.{ ... }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HsonKeyStyle {
    /// Bare identifier key (`canvasSize: ...`).
    Ident,
    /// Single-quoted string key (`'quoted-key': ...`).
    SingleQuoted,
    /// Double-quoted string key (`"quoted-key": ...`).
    DoubleQuoted,
    /// Raw multiline string key (`"""key""": ...`).
    RawMultiline,
}

impl From<HsonStringStyle> for HsonKeyStyle {
    fn from(style: HsonStringStyle) -> Self {
        match style {
            HsonStringStyle::SingleQuoted => Self::SingleQuoted,
            HsonStringStyle::DoubleQuoted => Self::DoubleQuoted,
            HsonStringStyle::RawMultiline => Self::RawMultiline,
        }
    }
}

/// Sequence container delimiter style in HSON source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HsonSeqStyle {
    /// Square-bracket list `[a, b, c]`.
    List,
    /// Parenthesized tuple `()`, `(a,)`, `(a, b)`.
    Tuple,
}

/// Enum symbol literal (e.g. `.linear`, `BlendSpace.linear`, `.abs(100)`, or `Position.rel(50, 50)`).
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonSymbol {
    /// Optional leading type qualifier (`Some("BlendSpace")` for `BlendSpace.linear`, `None` for `.linear`).
    pub qualifier: Option<String>,
    pub qualifier_span: Option<Span>,
    pub dot_span: Span,
    /// Variant identifier after `.` (`"linear"`).
    pub variant: String,
    pub variant_span: Span,
    /// Optional parenthesized constructor payload (e.g. `(100)` in `.abs(100)` or
    /// `(50, 50)` in `Position.rel(50, 50)`). `None` for unit variants.
    pub payload: Option<SpannedHsonSeq>,
}

/// One element inside a list `[...]` or tuple `(...)`, with element and comma spans.
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonElement {
    pub value: SpannedHsonValue,
    pub value_span: Span,
    pub trailing_comma_span: Option<Span>,
    /// Span from `value_span.start` through `trailing_comma_span.end` (if present) or `value_span.end`.
    pub element_span: Span,
}

/// Spanned sequence container (`[...]` list or `(...)` tuple).
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonSeq {
    pub style: HsonSeqStyle,
    /// Full container span including opening and closing delimiters.
    pub span: Span,
    /// Opening delimiter span (`[` or `(`).
    pub open_span: Span,
    /// Closing delimiter span (`]` or `)`).
    pub close_span: Span,
    /// Exact inner byte range between opening and closing delimiters (`open_span.end .. close_span.start`),
    /// suitable for lossless element insertion.
    pub inner_span: Span,
    pub elements: Vec<SpannedHsonElement>,
}

impl SpannedHsonSeq {
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&SpannedHsonElement> {
        self.elements.get(index)
    }
}

/// One field entry inside an HSON `.{ ... }` map/record.
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonEntry {
    /// Logical decoded field key.
    pub key: String,
    pub key_style: HsonKeyStyle,
    pub key_span: Span,
    pub colon_span: Span,
    pub value: SpannedHsonValue,
    pub value_span: Span,
    pub trailing_comma_span: Option<Span>,
    /// Span from `key_span.start` through `trailing_comma_span.end` (if present) or `value_span.end`.
    /// Standalone preceding line comments remain outside `entry_span`.
    pub entry_span: Span,
}

/// Spanned `.{ ... }` map/record container preserving insertion order and delimiter spans.
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonMap {
    /// Full map span from leading `.` through closing `}`.
    pub span: Span,
    /// Leading `.` token span of `.{`.
    pub dot_span: Span,
    /// Opening `{` token span of `.{`.
    pub open_brace_span: Span,
    /// Combined `.{` prefix span (`dot_span.start .. open_brace_span.end`).
    pub open_span: Span,
    /// Closing `}` token span.
    pub close_brace_span: Span,
    /// Exact inner byte range between `{` and `}` (`open_brace_span.end .. close_brace_span.start`),
    /// suitable for lossless field insertion.
    pub inner_span: Span,
    pub entries: IndexMap<String, SpannedHsonEntry>,
}

impl SpannedHsonMap {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&SpannedHsonEntry> {
        self.entries.get(key)
    }

    pub fn get_value(&self, key: &str) -> Option<&SpannedHsonValue> {
        self.entries.get(key).map(|entry| &entry.value)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }
}

/// Kind of an [`SpannedHsonValue`].
///
/// Composite variants are boxed to keep stack frames small under bounded recursion.
#[derive(Clone, Debug, PartialEq)]
pub enum SpannedHsonKind {
    Null,
    Bool(bool),
    Integer {
        value: i64,
        has_percent: bool,
    },
    Unsigned {
        value: u64,
        has_percent: bool,
    },
    Float {
        value: f64,
        has_percent: bool,
    },
    String {
        value: String,
        style: HsonStringStyle,
    },
    Symbol(Box<SpannedHsonSymbol>),
    List(Box<SpannedHsonSeq>),
    Tuple(Box<SpannedHsonSeq>),
    Map(Box<SpannedHsonMap>),
}

/// One HSON value paired with its exact byte [`Span`] in the source document.
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonValue {
    pub kind: SpannedHsonKind,
    pub span: Span,
}

impl SpannedHsonValue {
    pub(crate) fn new(kind: SpannedHsonKind, span: Span) -> Self {
        Self { kind, span }
    }

    pub(crate) fn null(span: Span) -> Self {
        Self {
            kind: SpannedHsonKind::Null,
            span,
        }
    }

    pub fn as_map(&self) -> Option<&SpannedHsonMap> {
        match &self.kind {
            SpannedHsonKind::Map(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&SpannedHsonSeq> {
        match &self.kind {
            SpannedHsonKind::List(seq) => Some(seq),
            _ => None,
        }
    }

    pub fn as_tuple(&self) -> Option<&SpannedHsonSeq> {
        match &self.kind {
            SpannedHsonKind::Tuple(seq) => Some(seq),
            _ => None,
        }
    }

    /// Returns the sequence regardless of whether it was written as `[...]` or `(...)`.
    pub fn as_seq(&self) -> Option<&SpannedHsonSeq> {
        match &self.kind {
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => Some(seq),
            _ => None,
        }
    }

    pub fn as_symbol(&self) -> Option<&SpannedHsonSymbol> {
        match &self.kind {
            SpannedHsonKind::Symbol(sym) => Some(sym),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            SpannedHsonKind::String { value, .. } => Some(value.as_str()),
            _ => None,
        }
    }

    /// Returns the string text for a string literal or the variant name for a unit enum symbol.
    pub fn as_str_or_unit_symbol(&self) -> Option<&str> {
        match &self.kind {
            SpannedHsonKind::String { value, .. } => Some(value.as_str()),
            SpannedHsonKind::Symbol(sym) if sym.payload.is_none() => Some(sym.variant.as_str()),
            _ => None,
        }
    }

    pub fn as_enum_variant(&self) -> Option<&str> {
        match &self.kind {
            SpannedHsonKind::Symbol(sym) => Some(sym.variant.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match &self.kind {
            SpannedHsonKind::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match &self.kind {
            SpannedHsonKind::Integer { value, .. } => Some(*value),
            SpannedHsonKind::Unsigned { value, .. } => i64::try_from(*value).ok(),
            SpannedHsonKind::Float { value, .. } => super::exact_f64_to_i64(*value),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match &self.kind {
            SpannedHsonKind::Unsigned { value, .. } => Some(*value),
            SpannedHsonKind::Integer { value, .. } => u64::try_from(*value).ok(),
            SpannedHsonKind::Float { value, .. } => super::exact_f64_to_u64(*value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match &self.kind {
            SpannedHsonKind::Float { value, .. } => Some(*value),
            SpannedHsonKind::Integer { value, .. } => Some(*value as f64),
            SpannedHsonKind::Unsigned { value, .. } => Some(*value as f64),
            _ => None,
        }
    }

    /// Navigate down a sequence of [`HsonPathSegment`] steps from this value.
    pub fn lookup(&self, path: &[HsonPathSegment<'_>]) -> Option<&SpannedHsonValue> {
        let mut current = self;
        for step in path {
            current = match step {
                HsonPathSegment::Field(key) => current.as_map()?.get_value(key)?,
                HsonPathSegment::Index(idx) => &current.as_seq()?.get(*idx)?.value,
            };
        }
        Some(current)
    }

    /// Convert into an unspanned [`HsonValue`] with identical semantics to [`super::parse`].
    pub fn to_value(&self) -> HsonValue {
        match &self.kind {
            SpannedHsonKind::Null => HsonValue::Null,
            SpannedHsonKind::Bool(flag) => HsonValue::Bool(*flag),
            SpannedHsonKind::Integer { value, .. } => HsonValue::Integer(*value),
            SpannedHsonKind::Unsigned { value, .. } => HsonValue::Unsigned(*value),
            SpannedHsonKind::Float { value, .. } => HsonValue::Float(*value),
            SpannedHsonKind::String { value, .. } => HsonValue::String(value.clone()),
            SpannedHsonKind::Symbol(sym) => HsonValue::Enum {
                type_name: sym.qualifier.clone(),
                variant: sym.variant.clone(),
                payload: sym
                    .payload
                    .as_ref()
                    .map(|seq| seq.elements.iter().map(|el| el.value.to_value()).collect())
                    .unwrap_or_default(),
            },
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => HsonValue::Array(
                seq.elements
                    .iter()
                    .map(|el| el.value.to_value())
                    .collect(),
            ),
            SpannedHsonKind::Map(map) => HsonValue::Map(
                map.entries
                    .iter()
                    .map(|(k, entry)| (k.clone(), entry.value.to_value()))
                    .collect::<HsonMap>(),
            ),
        }
    }

    /// Consume and convert into an unspanned [`HsonValue`] without cloning strings.
    pub fn into_value(self) -> HsonValue {
        match self.kind {
            SpannedHsonKind::Null => HsonValue::Null,
            SpannedHsonKind::Bool(flag) => HsonValue::Bool(flag),
            SpannedHsonKind::Integer { value, .. } => HsonValue::Integer(value),
            SpannedHsonKind::Unsigned { value, .. } => HsonValue::Unsigned(value),
            SpannedHsonKind::Float { value, .. } => HsonValue::Float(value),
            SpannedHsonKind::String { value, .. } => HsonValue::String(value),
            SpannedHsonKind::Symbol(sym) => HsonValue::Enum {
                type_name: sym.qualifier,
                variant: sym.variant,
                payload: sym
                    .payload
                    .map(|seq| {
                        seq.elements
                            .into_iter()
                            .map(|el| el.value.into_value())
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => HsonValue::Array(
                seq.elements
                    .into_iter()
                    .map(|el| el.value.into_value())
                    .collect(),
            ),
            SpannedHsonKind::Map(map) => HsonValue::Map(
                map.entries
                    .into_iter()
                    .map(|(k, entry)| (k, entry.value.into_value()))
                    .collect::<HsonMap>(),
            ),
        }
    }
}

/// Path step for querying nested entries or sequence elements inside an [`SpannedHsonDocument`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HsonPathSegment<'a> {
    Field(&'a str),
    Index(usize),
}

impl<'a> From<&'a str> for HsonPathSegment<'a> {
    fn from(field: &'a str) -> Self {
        Self::Field(field)
    }
}

impl From<usize> for HsonPathSegment<'_> {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// Authoritative spanned HSON document AST and span index returned by [`super::parse_spanned`].
#[derive(Clone, Debug, PartialEq)]
pub struct SpannedHsonDocument {
    pub root: SpannedHsonValue,
    pub source_span: Span,
    pub comments: Vec<HsonCommentSpan>,
}

impl SpannedHsonDocument {
    pub fn as_map(&self) -> Option<&SpannedHsonMap> {
        self.root.as_map()
    }

    pub fn lookup(&self, path: &[HsonPathSegment<'_>]) -> Option<&SpannedHsonValue> {
        self.root.lookup(path)
    }

    /// Resolve a parent map at `parent_path` together with its [`SpannedHsonEntry`] for `field`.
    pub fn lookup_entry(
        &self,
        parent_path: &[HsonPathSegment<'_>],
        field: &str,
    ) -> Option<(&SpannedHsonMap, &SpannedHsonEntry)> {
        let map = self.root.lookup(parent_path)?.as_map()?;
        let entry = map.get(field)?;
        Some((map, entry))
    }

    /// Resolve a sequence at `parent_path` together with its [`SpannedHsonElement`] at `index`.
    pub fn lookup_element(
        &self,
        parent_path: &[HsonPathSegment<'_>],
        index: usize,
    ) -> Option<(&SpannedHsonSeq, &SpannedHsonElement)> {
        let seq = self.root.lookup(parent_path)?.as_seq()?;
        let element = seq.get(index)?;
        Some((seq, element))
    }

    pub fn to_value(&self) -> HsonValue {
        self.root.to_value()
    }

    pub fn into_value(self) -> HsonValue {
        self.root.into_value()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hson::{parse, parse_spanned};

    #[test]
    fn settings_hson_spanned_preserves_comments_crlf_tuples_and_symbols() {
        let source = concat!(
            "// Top-level header comment\r\n",
            "/* Block /* nested */ header */\r\n",
            ".{\r\n",
            "    name: \"Project Hiraku Demo\",\r\n",
            "    // 设计基准分辨率（保持元组圆括号写法）\r\n",
            "    canvasSize: (1920, 1080),\r\n",
            "    blendSpace: .srgb,\r\n",
            "    \"qualifiedSpace\": BlendSpace.linear,\r\n",
            "    rendering: .{\r\n",
            "        hdr: false,\r\n",
            "        tonemapping: \"tonyMcMapface\",\r\n",
            "    },\r\n",
            "}\r\n",
        );

        let doc = parse_spanned(source).expect("settings.hson with CRLF and comments must parse");
        assert_eq!(doc.to_value(), parse(source).expect("unspanned parse"));
        assert_eq!(doc.source_span, Span::new_with_end(0, source.len()));

        // Comments are captured in byte order with CRLF `\r` cleanly excluded from line comments.
        assert_eq!(doc.comments.len(), 3);
        assert_eq!(doc.comments[0].kind, HsonCommentKind::Line);
        assert_eq!(
            doc.comments[0].span.str_slice(source),
            "// Top-level header comment"
        );
        assert_eq!(doc.comments[1].kind, HsonCommentKind::Block);
        assert_eq!(
            doc.comments[1].span.str_slice(source),
            "/* Block /* nested */ header */"
        );
        assert_eq!(doc.comments[2].kind, HsonCommentKind::Line);
        assert_eq!(
            doc.comments[2].span.str_slice(source),
            "// 设计基准分辨率（保持元组圆括号写法）"
        );

        let root_map = doc.as_map().expect("root map");
        assert_eq!(root_map.dot_span.str_slice(source), ".");
        assert_eq!(root_map.open_brace_span.str_slice(source), "{");
        assert_eq!(root_map.open_span.str_slice(source), ".{");
        assert_eq!(root_map.close_brace_span.str_slice(source), "}");

        // Verify `canvasSize: (1920, 1080),` entry and tuple element spans.
        let canvas_entry = root_map.get("canvasSize").expect("canvasSize entry");
        assert_eq!(canvas_entry.key_style, HsonKeyStyle::Ident);
        assert_eq!(canvas_entry.key_span.str_slice(source), "canvasSize");
        assert_eq!(canvas_entry.colon_span.str_slice(source), ":");
        assert_eq!(
            canvas_entry.value_span.str_slice(source),
            "(1920, 1080)"
        );
        assert_eq!(
            canvas_entry
                .trailing_comma_span
                .expect("comma")
                .str_slice(source),
            ","
        );
        assert_eq!(
            canvas_entry.entry_span.str_slice(source),
            "canvasSize: (1920, 1080),"
        );

        let tuple = canvas_entry.value.as_tuple().expect("tuple");
        assert_eq!(tuple.style, HsonSeqStyle::Tuple);
        assert_eq!(tuple.open_span.str_slice(source), "(");
        assert_eq!(tuple.close_span.str_slice(source), ")");
        assert_eq!(tuple.inner_span.str_slice(source), "1920, 1080");
        assert_eq!(tuple.len(), 2);
        assert_eq!(tuple.elements[0].value_span.str_slice(source), "1920");
        assert_eq!(
            tuple.elements[0]
                .trailing_comma_span
                .expect("tuple comma")
                .str_slice(source),
            ","
        );
        assert_eq!(tuple.elements[0].element_span.str_slice(source), "1920,");
        assert_eq!(tuple.elements[1].value_span.str_slice(source), "1080");
        assert_eq!(tuple.elements[1].trailing_comma_span, None);

        // Lossless surgical byte patch of tuple element 0 (`1920` -> `2560`).
        let w_span = tuple.elements[0].value_span;
        let patched = format!(
            "{}2560{}",
            &source[..w_span.start],
            &source[w_span.end..]
        );
        assert!(patched.contains("// 设计基准分辨率（保持元组圆括号写法）\r\n"));
        assert!(patched.contains("canvasSize: (2560, 1080),\r\n"));
        let reparsed = parse_spanned(&patched).expect("patched CRLF source must parse");
        let (_, w_el) = reparsed
            .lookup_element(&[HsonPathSegment::Field("canvasSize")], 0)
            .expect("canvasSize[0]");
        assert_eq!(w_el.value.as_i64(), Some(2560));

        // Verify leading-dot vs qualified enum symbols.
        let blend = root_map.get("blendSpace").expect("blendSpace");
        let blend_sym = blend.value.as_symbol().expect(".srgb symbol");
        assert_eq!(blend_sym.qualifier, None);
        assert_eq!(blend_sym.dot_span.str_slice(source), ".");
        assert_eq!(blend_sym.variant, "srgb");
        assert_eq!(blend_sym.variant_span.str_slice(source), "srgb");

        let qual = root_map.get("qualifiedSpace").expect("qualifiedSpace");
        assert_eq!(qual.key_style, HsonKeyStyle::DoubleQuoted);
        assert_eq!(qual.key_span.str_slice(source), "\"qualifiedSpace\"");
        let qual_sym = qual.value.as_symbol().expect("BlendSpace.linear symbol");
        assert_eq!(qual_sym.qualifier.as_deref(), Some("BlendSpace"));
        assert_eq!(
            qual_sym
                .qualifier_span
                .expect("qualifier span")
                .str_slice(source),
            "BlendSpace"
        );
        assert_eq!(qual_sym.dot_span.str_slice(source), ".");
        assert_eq!(qual_sym.variant, "linear");
        assert_eq!(qual_sym.variant_span.str_slice(source), "linear");

        // Nested lookup via HsonSpanIndex (`SpannedHsonDocument`).
        let (rendering_map, hdr_entry) = doc
            .lookup_entry(&[HsonPathSegment::Field("rendering")], "hdr")
            .expect("rendering.hdr");
        assert_eq!(rendering_map.len(), 2);
        assert_eq!(hdr_entry.value.as_bool(), Some(false));
        assert_eq!(hdr_entry.entry_span.str_slice(source), "hdr: false,");
    }

    #[test]
    fn entry_span_excludes_preceding_standalone_comments_and_inner_span_supports_insertion() {
        let empty = ".{}";
        let empty_doc = parse_spanned(empty).expect("empty map");
        let empty_map = empty_doc.as_map().expect("map");
        assert_eq!(empty_map.inner_span, Span::new_with_end(2, 2));
        let inserted = format!(
            "{} blendSpace: .linear {}",
            &empty[..empty_map.inner_span.start],
            &empty[empty_map.inner_span.end..]
        );
        assert_eq!(inserted, ".{ blendSpace: .linear }");
        let inserted_doc = parse_spanned(&inserted).expect("inserted");
        let blend_val = inserted_doc
            .lookup(&[HsonPathSegment::Field("blendSpace")])
            .expect("blendSpace");
        assert_eq!(blend_val.as_str(), None);
        assert_eq!(blend_val.as_enum_variant(), Some("linear"));
        assert_eq!(blend_val.as_str_or_unit_symbol(), Some("linear"));

        let commented = concat!(
            ".{\r\n",
            "    // Compatibility mode for legacy art\r\n",
            "    blendSpace: .srgb,\r\n",
            "\r\n",
            "    canvasSize: (1920, 1080)\r\n",
            "}\r\n",
        );
        let doc = parse_spanned(commented).expect("commented");
        let map = doc.as_map().expect("map");
        let blend = map.get("blendSpace").expect("blendSpace");
        // Standalone comment precedes `key_span.start`, so removing `entry_span` preserves it!
        assert!(blend.entry_span.start > doc.comments[0].span.end);
        let reverted = format!(
            "{}{}",
            &commented[..blend.entry_span.start],
            &commented[blend.entry_span.end..]
        );
        assert!(reverted.contains("// Compatibility mode for legacy art\r\n"));
        let reparsed = parse_spanned(&reverted).expect("reverted HSON must remain valid");
        assert!(reparsed.as_map().unwrap().get("blendSpace").is_none());
        assert!(reparsed.as_map().unwrap().get("canvasSize").is_some());

        // Last entry has no trailing comma; caller can detect `trailing_comma_span.is_none()`
        // and append `, hdr: true` before `close_brace_span.start`.
        let canvas = map.get("canvasSize").expect("canvasSize");
        assert_eq!(canvas.trailing_comma_span, None);
        let appended = format!(
            "{},\r\n    hdr: true{}",
            &commented[..canvas.value_span.end],
            &commented[canvas.value_span.end..]
        );
        let appended_doc = parse_spanned(&appended).expect("appended field must parse");
        assert_eq!(
            appended_doc
                .lookup(&[HsonPathSegment::Field("hdr")])
                .and_then(SpannedHsonValue::as_bool),
            Some(true)
        );
    }

    #[test]
    fn lists_tuples_percentages_newline_fields_and_string_styles_keep_parity() {
        let source = r#".{
            'singleKey': 'alpha'
            rawKey: """
                line one
                line two
                """
            listVal: [10, 20, 30,]
            emptyTuple: ()
            singleTuple: (42,)
            ratio: 75%
            negRatio: -12.5%
            bigInt: 9_007_199_254_740_993
            bigUint: 18_446_744_073_709_551_615
        }"#;

        let doc = parse_spanned(source).expect("spanned parse");
        let expected = parse(source).expect("plain parse");
        assert_eq!(doc.to_value(), expected);

        let map = doc.as_map().expect("map");
        // Newline-separated entries have `trailing_comma_span == None`.
        let single_entry = map.get("singleKey").expect("singleKey");
        assert_eq!(single_entry.key_style, HsonKeyStyle::SingleQuoted);
        assert_eq!(single_entry.trailing_comma_span, None);
        assert!(matches!(
            single_entry.value.kind,
            SpannedHsonKind::String {
                style: HsonStringStyle::SingleQuoted,
                ..
            }
        ));

        let raw_entry = map.get("rawKey").expect("rawKey");
        assert!(matches!(
            raw_entry.value.kind,
            SpannedHsonKind::String {
                style: HsonStringStyle::RawMultiline,
                ..
            }
        ));

        let list_seq = map.get_value("listVal").unwrap().as_list().expect("list");
        assert_eq!(list_seq.style, HsonSeqStyle::List);
        assert_eq!(list_seq.len(), 3);
        assert!(list_seq.elements[2].trailing_comma_span.is_some());

        let empty_tuple = map
            .get_value("emptyTuple")
            .unwrap()
            .as_tuple()
            .expect("empty tuple");
        assert!(empty_tuple.is_empty());
        assert_eq!(empty_tuple.open_span.str_slice(source), "(");
        assert_eq!(empty_tuple.close_span.str_slice(source), ")");

        let single_tuple = map
            .get_value("singleTuple")
            .unwrap()
            .as_tuple()
            .expect("singleton tuple");
        assert_eq!(single_tuple.len(), 1);
        assert!(single_tuple.elements[0].trailing_comma_span.is_some());

        assert_eq!(
            map.get_value("ratio").unwrap().kind,
            SpannedHsonKind::Integer {
                value: 75,
                has_percent: true
            }
        );
        assert_eq!(
            map.get_value("negRatio").unwrap().kind,
            SpannedHsonKind::Float {
                value: -12.5,
                has_percent: true
            }
        );
        assert_eq!(
            map.get_value("bigInt").unwrap().as_i64(),
            Some(9_007_199_254_740_993)
        );
        assert_eq!(
            map.get_value("bigUint").unwrap().as_u64(),
            Some(u64::MAX)
        );

        assert_eq!(doc.into_value(), expected);
        assert!(parse_spanned("(42)").is_err());
    }

    #[test]
    fn spanned_enum_payload_preserves_qualifier_variant_and_argument_spans() {
        let src = ".{ dim: .abs(100), pos: Position.rel(50, 75,) }";
        let doc = parse_spanned(src).expect("spanned enum payloads");
        assert_eq!(doc.to_value(), parse(src).expect("plain parse"));

        let dim = doc
            .lookup(&[HsonPathSegment::Field("dim")])
            .unwrap()
            .as_symbol()
            .expect("dim symbol");
        assert_eq!(dim.qualifier, None);
        assert_eq!(dim.variant, "abs");
        assert_eq!(dim.variant_span.str_slice(src), "abs");
        let dim_payload = dim.payload.as_ref().expect("abs payload");
        assert_eq!(dim_payload.len(), 1);
        assert_eq!(dim_payload.open_span.str_slice(src), "(");
        assert_eq!(dim_payload.close_span.str_slice(src), ")");
        assert_eq!(dim_payload.elements[0].value_span.str_slice(src), "100");

        let pos = doc
            .lookup(&[HsonPathSegment::Field("pos")])
            .unwrap()
            .as_symbol()
            .expect("pos symbol");
        assert_eq!(pos.qualifier.as_deref(), Some("Position"));
        assert_eq!(pos.qualifier_span.unwrap().str_slice(src), "Position");
        assert_eq!(pos.variant, "rel");
        let pos_payload = pos.payload.as_ref().expect("rel payload");
        assert_eq!(pos_payload.len(), 2);
        assert_eq!(pos_payload.elements[0].value_span.str_slice(src), "50");
        assert_eq!(pos_payload.elements[1].value_span.str_slice(src), "75");
        assert!(pos_payload.elements[1].trailing_comma_span.is_some());
    }

    #[test]
    fn parse_spanned_respects_small_stack_and_depth_budgets() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let deep_map = format!("{}1{}", ".{ a: ".repeat(512), " }".repeat(512));
                assert!(
                    parse_spanned(&deep_map)
                        .unwrap_err()
                        .to_string()
                        .contains("syntax depth budget exceeded")
                );

                let ok_map = format!("{}1{}", ".{ a: ".repeat(64), " }".repeat(64));
                assert!(parse_spanned(&ok_map).is_ok());
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
