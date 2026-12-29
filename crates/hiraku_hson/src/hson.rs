//! Hiraku Script Object Notation (HSON).
//!
//! HSON reuses HKS literal syntax (`.{}` maps, `[]` lists, `()` tuples, and
//! `.variant` / `Type.variant` enum literals), while deliberately excluding
//! calls, variables, operators, and control flow.

use std::{fmt, str};

use hiraku_errors::{
    Diagnostic, DiagnosticLabel, RenderOptions, SourceId, SourceMap, render_diagnostics,
};
use serde::{
    Deserialize, Deserializer as _, Serialize,
    de::{
        self, DeserializeOwned, DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess,
        SeqAccess, VariantAccess, Visitor,
    },
    ser,
};

use crate::span::Span;

mod deserialization_budget;
mod parser;
mod serialization;
pub mod spanned;
mod spanned_de;

pub use spanned::{
    HsonCommentKind, HsonCommentSpan, HsonKeyStyle, HsonPathSegment, HsonSeqStyle, HsonSpanIndex,
    HsonStringStyle, SpannedHsonDocument, SpannedHsonElement, SpannedHsonEntry, SpannedHsonKind,
    SpannedHsonMap, SpannedHsonSeq, SpannedHsonSymbol, SpannedHsonValue,
};

pub(crate) const HSON_VALUE_TOKEN: &str = "$hiraku::hson::Value";
pub(crate) const HSON_ENUM_TOKEN: &str = "$hiraku::hson::Enum";
pub(crate) const HSON_ENUM_TYPE_FIELD: &str = "$t";
pub(crate) const HSON_ENUM_VARIANT_FIELD: &str = "$v";
pub(crate) const HSON_ENUM_PAYLOAD_FIELD: &str = "$p";

pub(crate) fn exact_f64_to_i64(value: f64) -> Option<i64> {
    // i64 covers [-2^63, 2^63 - 1]. -2^63 is exact in f64; 2^63 is exact and strictly out of range.
    const MIN_I64_F64: f64 = -9_223_372_036_854_775_808.0; // -2^63
    const UPPER_I64_F64: f64 = 9_223_372_036_854_775_808.0; // 2^63 (exclusive)
    if !value.is_finite()
        || value.fract() != 0.0
        || value < MIN_I64_F64
        || value >= UPPER_I64_F64
    {
        return None;
    }
    let integer = value as i64;
    (integer as f64 == value).then_some(integer)
}

pub(crate) fn exact_f64_to_u64(value: f64) -> Option<u64> {
    // u64 covers [0, 2^64 - 1]. 2^64 is exact in f64 and strictly out of range.
    const UPPER_U64_F64: f64 = 18_446_744_073_709_551_616.0; // 2^64 (exclusive)
    if !value.is_finite() || value.fract() != 0.0 || value < 0.0 || value >= UPPER_U64_F64 {
        return None;
    }
    let integer = value as u64;
    (integer as f64 == value).then_some(integer)
}

pub(crate) fn format_hson_float(value: f64) -> String {
    debug_assert!(value.is_finite());
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_owned()
        } else {
            "0.0".to_owned()
        };
    }
    let abs = value.abs();
    if !(1e-6..1e16).contains(&abs) {
        return format!("{value:e}");
    }
    let mut text = value.to_string();
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        text.push_str(".0");
    }
    text
}

pub(crate) fn escaped_double_quoted_len(value: &str) -> usize {
    let mut len = 2usize; // surrounding quotes
    for ch in value.chars() {
        len = len.saturating_add(match ch {
            '"' | '\\' | '\n' | '\r' | '\t' => 2,
            other => other.len_utf8(),
        });
    }
    len
}

pub(crate) fn escaped_single_quoted_len(value: &str) -> usize {
    let mut len = 2usize; // surrounding quotes
    for ch in value.chars() {
        len = len.saturating_add(match ch {
            '\'' | '\\' | '\n' | '\r' | '\t' => 2,
            other => other.len_utf8(),
        });
    }
    len
}

pub(crate) fn drop_hson_value_iteratively(root: HsonValue) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            HsonValue::Array(items) | HsonValue::Enum { payload: items, .. } => {
                stack.extend(items);
            }
            HsonValue::Map(map) => {
                stack.extend(map.into_values());
            }
            _ => {}
        }
    }
}

pub(crate) struct IterativeHsonDrop(pub(crate) HsonValue);

impl Drop for IterativeHsonDrop {
    fn drop(&mut self) {
        let root = std::mem::replace(&mut self.0, HsonValue::Null);
        drop_hson_value_iteratively(root);
    }
}

pub(crate) fn is_valid_enum_qualifier(ident: &str) -> bool {
    is_identifier(ident) && !parser::is_hks_keyword(ident)
}

pub type HsonMap = indexmap::IndexMap<String, HsonValue>;

#[derive(Clone, Debug, PartialEq)]
pub enum HsonValue {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    String(String),
    Enum {
        type_name: Option<String>,
        variant: String,
        payload: Vec<HsonValue>,
    },
    Array(Vec<HsonValue>),
    Map(HsonMap),
}

impl HsonValue {
    /// Destroy this value iteratively so arbitrarily deep caller-constructed trees
    /// cannot overflow the call stack during drop (R2-P1-05).
    pub fn drop_iteratively(self) {
        drop_hson_value_iteratively(self);
    }

    /// Construct an unqualified unit enum literal (e.g. `.srgb`).
    pub fn unit_enum(variant: impl Into<String>) -> Self {
        Self::Enum {
            type_name: None,
            variant: variant.into(),
            payload: Vec::new(),
        }
    }

    /// Construct a type-qualified enum literal with optional payload (e.g. `BlendSpace.srgb`, `Pos.rel(50, 50)`).
    pub fn qualified_enum(
        type_name: impl Into<String>,
        variant: impl Into<String>,
        payload: Vec<HsonValue>,
    ) -> Self {
        Self::Enum {
            type_name: Some(type_name.into()),
            variant: variant.into(),
            payload,
        }
    }

    pub fn as_enum(&self) -> Option<(Option<&str>, &str, &[HsonValue])> {
        match self {
            Self::Enum {
                type_name,
                variant,
                payload,
            } => Some((type_name.as_deref(), variant.as_str(), payload.as_slice())),
            _ => None,
        }
    }

    pub fn as_enum_variant(&self) -> Option<&str> {
        match self {
            Self::Enum { variant, .. } => Some(variant.as_str()),
            _ => None,
        }
    }
    pub fn as_map(&self) -> Option<&HsonMap> {
        match self {
            Self::Map(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[HsonValue]> {
        match self {
            Self::Array(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            Self::Unsigned(value) => i64::try_from(*value).ok(),
            Self::Float(value) => exact_f64_to_i64(*value),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Integer(value) => u64::try_from(*value).ok(),
            Self::Unsigned(value) => Some(*value),
            Self::Float(value) => exact_f64_to_u64(*value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Integer(value) => Some(*value as f64),
            Self::Unsigned(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            _ => None,
        }
    }
}

impl Serialize for HsonValue {
    fn serialize<S: ser::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Integer(value) => serializer.serialize_i64(*value),
            Self::Unsigned(value) => serializer.serialize_u64(*value),
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::String(value) => serializer.serialize_str(value),
            Self::Enum {
                type_name,
                variant,
                payload,
            } => {
                use ser::SerializeStruct as _;
                let mut state = serializer.serialize_struct(HSON_ENUM_TOKEN, 3)?;
                state.serialize_field(HSON_ENUM_TYPE_FIELD, type_name)?;
                state.serialize_field(HSON_ENUM_VARIANT_FIELD, variant)?;
                state.serialize_field(HSON_ENUM_PAYLOAD_FIELD, payload)?;
                state.end()
            }
            Self::Array(values) => values.serialize(serializer),
            Self::Map(values) => values.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for HsonValue {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HsonValueVisitor;

        impl<'de> Visitor<'de> for HsonValueVisitor {
            type Value = HsonValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an HSON-compatible value")
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(HsonValue::Null)
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(HsonValue::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(HsonValue::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(HsonValue::Integer(value))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(HsonValue::Unsigned(value))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
                Ok(HsonValue::Float(value))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(HsonValue::String(value.to_string()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(HsonValue::String(value))
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::with_capacity(sequence.size_hint().unwrap_or(0));
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(HsonValue::Array(values))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = HsonMap::new();
                while let Some((key, value)) = map.next_entry()? {
                    values.insert(key, value);
                }
                Ok(HsonValue::Map(values))
            }

            fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Self::Value, A::Error> {
                let (token, variant_access): (String, _) = data.variant()?;
                if token != HSON_ENUM_TOKEN {
                    return Err(de::Error::custom("unexpected enum token for HsonValue"));
                }
                let (type_name, variant, payload): (Option<String>, String, Vec<HsonValue>) =
                    variant_access.newtype_variant()?;
                Ok(HsonValue::Enum {
                    type_name,
                    variant,
                    payload,
                })
            }
        }

        struct HsonValueNewtypeVisitor;

        impl<'de> Visitor<'de> for HsonValueNewtypeVisitor {
            type Value = HsonValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an HSON-compatible value")
            }

            fn visit_newtype_struct<D: de::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_any(HsonValueVisitor)
            }
        }

        deserializer.deserialize_newtype_struct(HSON_VALUE_TOKEN, HsonValueNewtypeVisitor)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HsonError {
    pub(crate) issues: Vec<HsonIssue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HsonIssue {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) span: Option<Span>,
    pub(crate) help: Option<String>,
}

impl HsonIssue {
    pub(crate) fn parse(message: impl Into<String>, span: Span) -> Self {
        Self {
            code: "HSON-PARSE",
            message: message.into(),
            span: Some(span),
            help: None,
        }
    }

    pub(crate) fn value(
        message: impl Into<String>,
        span: Span,
        help: Option<String>,
    ) -> Self {
        Self {
            code: "HSON-VALUE",
            message: message.into(),
            span: Some(span),
            help,
        }
    }
}

impl HsonError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            issues: vec![HsonIssue {
                code: "HSON-SERDE",
                message: message.into(),
                span: None,
                help: None,
            }],
        }
    }

    pub(crate) fn serde_at(message: impl Into<String>, span: Span) -> Self {
        Self {
            issues: vec![HsonIssue {
                code: "HSON-SERDE",
                message: message.into(),
                span: Some(span),
                help: None,
            }],
        }
    }

    pub(crate) fn with_span(mut self, span: Span) -> Self {
        for issue in &mut self.issues {
            issue.span.get_or_insert(span);
        }
        self
    }

    pub fn first_span(&self) -> Option<Span> {
        self.issues.iter().find_map(|issue| issue.span)
    }

    pub(crate) fn at(message: impl Into<String>, span: Span) -> Self {
        Self {
            issues: vec![HsonIssue {
                code: "HSON-VALUE",
                message: message.into(),
                span: Some(span),
                help: None,
            }],
        }
    }

    pub(crate) fn with_help(mut self, help: impl Into<String>) -> Self {
        if let Some(issue) = self.issues.last_mut() {
            issue.help = Some(help.into());
        }
        self
    }

    fn with_document_span(mut self, source: &str) -> Self {
        for issue in &mut self.issues {
            issue.span.get_or_insert(Span {
                start: 0,
                end: source.len(),
            });
        }
        self
    }

    pub fn diagnostics(&self, source: SourceId) -> Vec<Diagnostic> {
        self.issues
            .iter()
            .map(|issue| {
                let mut diagnostic = Diagnostic::error(&issue.message).with_code(issue.code);
                if let Some(span) = issue.span {
                    diagnostic = diagnostic
                        .with_label(DiagnosticLabel::primary(source.clone(), span.range()));
                }
                if let Some(help) = &issue.help {
                    diagnostic = diagnostic.with_help(help);
                }
                diagnostic
            })
            .collect()
    }

    pub fn render(&self, path: &str, source: &str) -> String {
        self.render_with_options(path, source, RenderOptions::plain())
    }

    pub fn render_with_options(&self, path: &str, source: &str, options: RenderOptions) -> String {
        let mut sources = SourceMap::new();
        let source_id = sources.insert(path, source);
        render_diagnostics(&self.diagnostics(source_id), &sources, options)
    }
}

impl fmt::Display for HsonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, issue) in self.issues.iter().enumerate() {
            if index > 0 {
                formatter.write_str("; ")?;
            }
            formatter.write_str(&issue.message)?;
            if let Some(span) = issue.span {
                write!(formatter, " at byte {}", span.start)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for HsonError {}

impl de::Error for HsonError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }
}

impl ser::Error for HsonError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }
}

pub fn parse(source: &str) -> Result<HsonValue, HsonError> {
    parser::parse_str(source)
}

/// Parse an HSON document into an authoritative [`SpannedHsonDocument`] (aliased as
/// [`HsonSpanIndex`]), preserving exact byte [`Span`]s for map entries, colons, trailing commas,
/// container inner insertion ranges, tuple vs list delimiters, enum symbols, and comments.
pub fn parse_spanned(source: &str) -> Result<SpannedHsonDocument, HsonError> {
    parser::parse_spanned_str(source)
}

pub fn from_str<T: DeserializeOwned>(source: &str) -> Result<T, HsonError> {
    let document = parser::parse_spanned_for_de(source)?;
    T::deserialize(&document.root).map_err(|error| error.with_document_span(source))
}

pub fn from_spanned<T: DeserializeOwned>(value: &SpannedHsonValue) -> Result<T, HsonError> {
    T::deserialize(value)
}

pub fn from_slice<T: DeserializeOwned>(source: &[u8]) -> Result<T, HsonError> {
    let source = str::from_utf8(source).map_err(|error| HsonError::new(error.to_string()))?;
    from_str(source)
}

pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<HsonValue, HsonError> {
    to_value_bounded(
        value,
        256 * 1024 * 1024,
        crate::limits::MAX_WIRE_DEPTH,
        crate::limits::MAX_GRAPH_VALUES,
    )
}

pub(crate) fn to_value_bounded<T: Serialize + ?Sized>(
    value: &T,
    max_bytes: usize,
    max_depth: usize,
    max_values: usize,
) -> Result<HsonValue, HsonError> {
    serialization::serialize(value, max_bytes, max_depth, max_values)
}

pub fn from_value<T: DeserializeOwned>(value: HsonValue) -> Result<T, HsonError> {
    let mut guard = IterativeHsonDrop(value);
    T::deserialize(&mut guard.0)
}

pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String, HsonError> {
    format_value(&to_value(value)?)
}

/// Format an [`HsonValue`] directly into canonical HSON text (preserving [`HsonValue::Enum`] literals).
pub fn format_value(value: &HsonValue) -> Result<String, HsonError> {
    let mut writer = CheckedHsonWriter {
        output: String::new(),
        max_depth: crate::limits::MAX_SYNTAX_DEPTH,
        tokens_left: crate::limits::MAX_SYNTAX_NODES,
        max_bytes: crate::limits::MAX_SOURCE_BYTES,
    };
    write_value(value, &mut writer, 0, 0)?;
    writer.push_char('\n')?;
    Ok(writer.output)
}

struct CheckedHsonWriter {
    output: String,
    max_depth: usize,
    tokens_left: usize,
    max_bytes: usize,
}

impl CheckedHsonWriter {
    fn check_depth(&self, nest_depth: usize) -> Result<(), HsonError> {
        if nest_depth >= self.max_depth {
            return Err(HsonError::new("nesting exceeds depth budget"));
        }
        Ok(())
    }

    fn charge_tokens(&mut self, count: usize) -> Result<(), HsonError> {
        self.tokens_left = self
            .tokens_left
            .checked_sub(count)
            .ok_or_else(|| HsonError::new("syntax work budget exceeded"))?;
        Ok(())
    }

    fn ensure_bytes(&self, additional: usize) -> Result<(), HsonError> {
        if additional > self.max_bytes.saturating_sub(self.output.len()) {
            return Err(HsonError::new("document exceeds byte budget"));
        }
        Ok(())
    }

    fn push_str(&mut self, s: &str) -> Result<(), HsonError> {
        self.ensure_bytes(s.len())?;
        self.output.push_str(s);
        Ok(())
    }

    fn push_char(&mut self, ch: char) -> Result<(), HsonError> {
        self.ensure_bytes(ch.len_utf8())?;
        self.output.push(ch);
        Ok(())
    }

    fn push_indent(&mut self, indent_depth: usize) -> Result<(), HsonError> {
        let bytes = indent_depth
            .checked_mul(4)
            .ok_or_else(|| HsonError::new("document exceeds byte budget"))?;
        self.ensure_bytes(bytes)?;
        self.output.extend(std::iter::repeat_n("    ", indent_depth));
        Ok(())
    }

    fn write_string(&mut self, value: &str) -> Result<(), HsonError> {
        let encoded_len = escaped_double_quoted_len(value);
        self.ensure_bytes(encoded_len)?;
        self.output.push('"');
        for character in value.chars() {
            match character {
                '"' => self.output.push_str("\\\""),
                '\\' => self.output.push_str("\\\\"),
                '\n' => self.output.push_str("\\n"),
                '\r' => self.output.push_str("\\r"),
                '\t' => self.output.push_str("\\t"),
                other => self.output.push(other),
            }
        }
        self.output.push('"');
        Ok(())
    }
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, HsonError> {
    Ok(to_string(value)?.into_bytes())
}

fn write_value(
    value: &HsonValue,
    writer: &mut CheckedHsonWriter,
    indent_depth: usize,
    nest_depth: usize,
) -> Result<(), HsonError> {
    writer.check_depth(nest_depth)?;
    match value {
        HsonValue::Null => {
            writer.charge_tokens(1)?;
            writer.push_str("null")?;
        }
        HsonValue::Bool(value) => {
            writer.charge_tokens(1)?;
            writer.push_str(if *value { "true" } else { "false" })?;
        }
        HsonValue::Integer(value) => {
            writer.charge_tokens(if *value < 0 { 2 } else { 1 })?;
            let text = value.to_string();
            writer.push_str(&text)?;
        }
        HsonValue::Unsigned(value) => {
            writer.charge_tokens(1)?;
            let text = value.to_string();
            writer.push_str(&text)?;
        }
        HsonValue::Float(value) if value.is_finite() => {
            let text = format_hson_float(*value);
            writer.charge_tokens(if text.starts_with('-') { 2 } else { 1 })?;
            writer.push_str(&text)?;
        }
        HsonValue::Float(_) => return Err(HsonError::new("HSON numbers must be finite")),
        HsonValue::String(value) => {
            writer.charge_tokens(1)?;
            writer.write_string(value)?;
        }
        HsonValue::Enum {
            type_name,
            variant,
            payload,
        } => {
            let mut base_tokens = 2usize; // `.` + variant
            if let Some(ty) = type_name {
                if !is_valid_enum_qualifier(ty) {
                    return Err(HsonError::new(
                        "HSON enum type name must be a valid non-reserved identifier",
                    ));
                }
                base_tokens += 1;
            }
            if !is_identifier(variant) {
                return Err(HsonError::new("HSON enum variant must be a valid identifier"));
            }
            if !payload.is_empty() {
                // `(` + `)` + (payload.len() - 1) commas
                base_tokens = base_tokens
                    .checked_add(2)
                    .and_then(|n| n.checked_add(payload.len().saturating_sub(1)))
                    .ok_or_else(|| HsonError::new("syntax work budget exceeded"))?;
            }
            writer.charge_tokens(base_tokens)?;
            if let Some(ty) = type_name {
                writer.push_str(ty)?;
            }
            writer.push_char('.')?;
            writer.push_str(variant)?;
            if !payload.is_empty() {
                writer.push_char('(')?;
                for (index, item) in payload.iter().enumerate() {
                    if index > 0 {
                        writer.push_str(", ")?;
                    }
                    write_value(item, writer, indent_depth, nest_depth + 1)?;
                }
                writer.push_char(')')?;
            }
        }
        HsonValue::Array(values) => {
            // `[` + `]` + (values.len() - 1) commas
            let container_tokens = 2usize
                .checked_add(values.len().saturating_sub(1))
                .ok_or_else(|| HsonError::new("syntax work budget exceeded"))?;
            writer.charge_tokens(container_tokens)?;
            writer.push_char('[')?;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    writer.push_str(", ")?;
                }
                write_value(value, writer, indent_depth, nest_depth + 1)?;
            }
            writer.push_char(']')?;
        }
        HsonValue::Map(values) => {
            // `.` + `{` + `}` + 3 tokens per entry (key, `:`, `,`)
            let per_entry = values
                .len()
                .checked_mul(3)
                .ok_or_else(|| HsonError::new("syntax work budget exceeded"))?;
            let container_tokens = 3usize
                .checked_add(per_entry)
                .ok_or_else(|| HsonError::new("syntax work budget exceeded"))?;
            writer.charge_tokens(container_tokens)?;
            writer.push_str(".{")?;
            if !values.is_empty() {
                writer.push_char('\n')?;
                for (key, value) in values {
                    writer.push_indent(indent_depth + 1)?;
                    if is_identifier(key) {
                        writer.push_str(key)?;
                    } else {
                        writer.write_string(key)?;
                    }
                    writer.push_str(": ")?;
                    write_value(value, writer, indent_depth + 1, nest_depth + 1)?;
                    writer.push_str(",\n")?;
                }
                writer.push_indent(indent_depth)?;
            }
            writer.push_char('}')?;
        }
    }
    Ok(())
}

fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|character| {
        character == '_' || unicode_xid::UnicodeXID::is_xid_start(character)
    }) && chars.all(|character| unicode_xid::UnicodeXID::is_xid_continue(character))
}

impl<'de> de::Deserializer<'de> for &mut HsonValue {
    type Error = HsonError;
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        match self {
            HsonValue::Null => visitor.visit_unit(),
            HsonValue::Bool(v) => visitor.visit_bool(*v),
            HsonValue::Integer(v) => visitor.visit_i64(*v),
            HsonValue::Unsigned(v) => visitor.visit_u64(*v),
            HsonValue::Float(v) => visitor.visit_f64(*v),
            HsonValue::String(v) => visitor.visit_string(std::mem::take(v)),
            HsonValue::Enum {
                type_name: _,
                variant,
                payload,
            } => match payload.as_mut_slice() {
                [] => visitor.visit_string(std::mem::take(variant)),
                [single] => visitor.visit_map(SingleEntryHsonMapAccess {
                    key: Some(variant.as_str()),
                    value: Some(single),
                }),
                _ => visitor.visit_map(SingleEntryHsonSeqMapAccess {
                    key: Some(variant.as_str()),
                    values: Some(payload),
                }),
            },
            HsonValue::Array(v) => visitor.visit_seq(&mut HsonSeqAccess(v.iter_mut())),
            HsonValue::Map(v) => visitor.visit_map(&mut HsonMapAccess {
                values: v.iter_mut(),
                value: None,
            }),
        }
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        if matches!(self, HsonValue::Null) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        match self {
            HsonValue::String(variant) => visitor.visit_enum(HsonEnumAccess {
                variant: variant.as_str(),
                payload: HsonEnumPayload::Unit,
            }),
            HsonValue::Enum {
                type_name: _,
                variant,
                payload,
            } => {
                let enum_payload = match payload.as_mut_slice() {
                    [] => HsonEnumPayload::Unit,
                    [single] => HsonEnumPayload::SingleConstructor(single),
                    _ => HsonEnumPayload::TupleConstructor(payload),
                };
                visitor.visit_enum(HsonEnumAccess {
                    variant: variant.as_str(),
                    payload: enum_payload,
                })
            }
            HsonValue::Map(map) if map.len() == 1 => {
                let (variant, value) = map
                    .get_index_mut(0)
                    .ok_or_else(|| HsonError::new("expected an enum value"))?;
                visitor.visit_enum(HsonEnumAccess {
                    variant: variant.as_str(),
                    payload: HsonEnumPayload::MapValue(value),
                })
            }
            _ => Err(HsonError::new(
                "expected an enum literal, string, or single-entry map",
            )),
        }
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        if name == HSON_VALUE_TOKEN {
            visitor.visit_newtype_struct(NativeHsonValueDeserializer(self))
        } else {
            let _depth = deserialization_budget::enter()?;
            visitor.visit_newtype_struct(self)
        }
    }
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::Bool(v) => visitor.visit_bool(*v),
            _ => Err(HsonError::new("expected boolean")),
        }
    }
    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.as_i64().map_or_else(
            || Err(HsonError::new("expected integer")),
            |v| visitor.visit_i64(v),
        )
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_u64(v)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_u64(v)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_u64(v)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.as_u64().map_or_else(
            || Err(HsonError::new("expected unsigned integer")),
            |v| visitor.visit_u64(v),
        )
    }
    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_f64(v)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.as_f64().map_or_else(
            || Err(HsonError::new("expected number")),
            |v| visitor.visit_f64(v),
        )
    }
    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if let HsonValue::String(v) = self {
            let mut chars = v.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                return visitor.visit_char(ch);
            }
        }
        Err(HsonError::new("expected one-character string"))
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_string(v)
    }
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::String(v) => visitor.visit_string(std::mem::take(v)),
            HsonValue::Enum { variant, .. } => Err(HsonError::new(format!(
                "expected string, found enum `.{variant}`"
            ))),
            _ => Err(HsonError::new("expected string")),
        }
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_byte_buf(v)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::Array(values) => values
                .iter()
                .map(|v| {
                    v.as_u64()
                        .and_then(|v| u8::try_from(v).ok())
                        .ok_or_else(|| HsonError::new("expected byte array"))
                })
                .collect::<Result<Vec<_>, _>>()
                .and_then(|v| visitor.visit_byte_buf(v)),
            _ => Err(HsonError::new("expected byte array")),
        }
    }
    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::Null => visitor.visit_unit(),
            _ => Err(HsonError::new("expected null")),
        }
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_unit(v)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        match self {
            HsonValue::Array(v) => visitor.visit_seq(&mut HsonSeqAccess(v.iter_mut())),
            _ => Err(HsonError::new("expected tuple")),
        }
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        match self {
            HsonValue::Array(values) => {
                if values.len() != len {
                    return Err(HsonError::new(format!(
                        "expected tuple of length {len}, found {}",
                        values.len()
                    )));
                }
                let mut access = HsonSeqAccess(values.iter_mut());
                let out = v.visit_seq(&mut access)?;
                if access.0.len() != 0 {
                    return Err(HsonError::new(format!(
                        "expected tuple of length {len}, found surplus elements"
                    )));
                }
                Ok(out)
            }
            _ => Err(HsonError::new("expected tuple")),
        }
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_tuple(len, v)
    }
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        match self {
            HsonValue::Map(v) => visitor.visit_map(&mut HsonMapAccess {
                values: v.iter_mut(),
                value: None,
            }),
            _ => Err(HsonError::new("expected map")),
        }
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_map(v)
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::String(v) => visitor.visit_string(std::mem::take(v)),
            HsonValue::Enum {
                variant, payload, ..
            } if payload.is_empty() => visitor.visit_string(std::mem::take(variant)),
            HsonValue::Enum { .. } => {
                Err(HsonError::new("expected identifier, found enum with payload"))
            }
            _ => Err(HsonError::new("expected string or enum identifier")),
        }
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }
}

struct HsonSeqAccess<'a>(std::slice::IterMut<'a, HsonValue>);
impl<'de> SeqAccess<'de> for HsonSeqAccess<'_> {
    type Error = HsonError;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.0.next() {
            Some(value) => seed.deserialize(value).map(Some),
            None => Ok(None),
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct HsonMapAccess<'a> {
    values: indexmap::map::IterMut<'a, String, HsonValue>,
    value: Option<&'a mut HsonValue>,
}
impl<'de> MapAccess<'de> for HsonMapAccess<'_> {
    type Error = HsonError;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.values.next() {
            Some((key, value)) => {
                self.value = Some(value);
                seed.deserialize(MapKeyDeserializer(key.as_str())).map(Some)
            }
            None => Ok(None),
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let value = self
            .value
            .take()
            .ok_or_else(|| HsonError::new("map value requested before key"))?;
        seed.deserialize(value)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.values.len())
    }
}

struct MapKeyDeserializer<'a>(&'a str);
impl<'de> de::Deserializer<'de> for MapKeyDeserializer<'_> {
    type Error = HsonError;
    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.0)
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.0)
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.0)
    }
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.0)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            "true" => v.visit_bool(true),
            "false" => v.visit_bool(false),
            _ => Err(HsonError::new(format!(
                "invalid boolean map key `{}`",
                self.0
            ))),
        }
    }
    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_i8(n))
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_i16(n))
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_i32(n))
    }
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_i64(n))
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_u8(n))
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_u16(n))
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_u32(n))
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_u64(n))
    }
    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        let mut chars = self.0.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            v.visit_char(ch)
        } else {
            Err(HsonError::new("expected one-character string map key"))
        }
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Self::Error> {
        v.visit_enum(self.0.into_deserializer())
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        v: V,
    ) -> Result<V::Value, Self::Error> {
        v.visit_newtype_struct(self)
    }
    serde::forward_to_deserialize_any! {f32 f64 bytes byte_buf option unit unit_struct seq tuple tuple_struct map struct ignored_any}
}

struct SingleEntryHsonMapAccess<'a> {
    key: Option<&'a str>,
    value: Option<&'a mut HsonValue>,
}
impl<'de> MapAccess<'de> for SingleEntryHsonMapAccess<'_> {
    type Error = HsonError;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.key.take() {
            Some(key) => seed.deserialize(MapKeyDeserializer(key)).map(Some),
            None => Ok(None),
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let value = self
            .value
            .take()
            .ok_or_else(|| HsonError::new("map value requested before key"))?;
        seed.deserialize(value)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.key.is_some()))
    }
}

struct SingleEntryHsonSeqMapAccess<'a> {
    key: Option<&'a str>,
    values: Option<&'a mut Vec<HsonValue>>,
}
impl<'de> MapAccess<'de> for SingleEntryHsonSeqMapAccess<'_> {
    type Error = HsonError;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.key.take() {
            Some(key) => seed.deserialize(MapKeyDeserializer(key)).map(Some),
            None => Ok(None),
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let values = self
            .values
            .take()
            .ok_or_else(|| HsonError::new("map value requested before key"))?;
        seed.deserialize(HsonVecDeserializer(values))
    }
    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.key.is_some()))
    }
}

struct HsonVecDeserializer<'a>(&'a mut Vec<HsonValue>);
impl<'de> de::Deserializer<'de> for HsonVecDeserializer<'_> {
    type Error = HsonError;
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        visitor.visit_seq(&mut HsonSeqAccess(self.0.iter_mut()))
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        visitor.visit_newtype_struct(self)
    }
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        if self.0.len() != len {
            return Err(HsonError::new(format!(
                "expected tuple of length {len}, found {}",
                self.0.len()
            )));
        }
        let mut access = HsonSeqAccess(self.0.iter_mut());
        let out = visitor.visit_seq(&mut access)?;
        if access.0.len() != 0 {
            return Err(HsonError::new(format!(
                "expected tuple of length {len}, found surplus elements"
            )));
        }
        Ok(out)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_tuple(len, visitor)
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct seq map struct
        enum identifier ignored_any
    }
}

enum HsonEnumPayload<'a> {
    Unit,
    MapValue(&'a mut HsonValue),
    SingleConstructor(&'a mut HsonValue),
    TupleConstructor(&'a mut Vec<HsonValue>),
}

struct HsonEnumAccess<'a> {
    variant: &'a str,
    payload: HsonEnumPayload<'a>,
}
impl<'de, 'a> EnumAccess<'de> for HsonEnumAccess<'a> {
    type Error = HsonError;
    type Variant = HsonVariantAccess<'a>;
    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        Ok((
            seed.deserialize(self.variant.into_deserializer())?,
            HsonVariantAccess(self.payload),
        ))
    }
}
struct HsonVariantAccess<'a>(HsonEnumPayload<'a>);
impl<'de> VariantAccess<'de> for HsonVariantAccess<'_> {
    type Error = HsonError;
    fn unit_variant(self) -> Result<(), Self::Error> {
        match self.0 {
            HsonEnumPayload::Unit => Ok(()),
            HsonEnumPayload::MapValue(HsonValue::Null) => Ok(()),
            _ => Err(HsonError::new("expected unit variant")),
        }
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        match self.0 {
            HsonEnumPayload::MapValue(v) | HsonEnumPayload::SingleConstructor(v) => {
                seed.deserialize(v)
            }
            HsonEnumPayload::TupleConstructor(values) => {
                seed.deserialize(HsonVecDeserializer(values))
            }
            HsonEnumPayload::Unit => Err(HsonError::new("expected enum value")),
        }
    }
    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.0 {
            HsonEnumPayload::MapValue(v) => v.deserialize_tuple(len, visitor),
            HsonEnumPayload::SingleConstructor(v) => {
                if len == 1 {
                    let mut access = SingleHsonSeqAccess(Some(v));
                    let out = visitor.visit_seq(&mut access)?;
                    if access.0.is_some() {
                        return Err(HsonError::new("expected 1 tuple variant argument"));
                    }
                    Ok(out)
                } else {
                    v.deserialize_tuple(len, visitor)
                }
            }
            HsonEnumPayload::TupleConstructor(values) => {
                if values.len() != len {
                    return Err(HsonError::new(format!(
                        "expected {len} tuple variant arguments, found {}",
                        values.len()
                    )));
                }
                let mut access = HsonSeqAccess(values.iter_mut());
                let out = visitor.visit_seq(&mut access)?;
                if access.0.len() != 0 {
                    return Err(HsonError::new(format!(
                        "expected {len} tuple variant arguments, found surplus elements"
                    )));
                }
                Ok(out)
            }
            HsonEnumPayload::Unit => Err(HsonError::new("expected enum tuple")),
        }
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.0 {
            HsonEnumPayload::MapValue(v) | HsonEnumPayload::SingleConstructor(v) => {
                v.deserialize_map(visitor)
            }
            _ => Err(HsonError::new("expected enum map")),
        }
    }
}

struct SingleHsonSeqAccess<'a>(Option<&'a mut HsonValue>);
impl<'de> SeqAccess<'de> for SingleHsonSeqAccess<'_> {
    type Error = HsonError;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.0.take() {
            Some(value) => seed.deserialize(value).map(Some),
            None => Ok(None),
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.0.is_some()))
    }
}

struct NativeHsonValueDeserializer<'a>(&'a mut HsonValue);

impl<'de> de::Deserializer<'de> for NativeHsonValueDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if let HsonValue::Enum {
            type_name,
            variant,
            payload,
        } = self.0
        {
            let _depth = deserialization_budget::enter()?;
            return visitor.visit_enum(NativeHsonEnumAccess {
                type_name,
                variant,
                payload,
            });
        }
        self.0.deserialize_any(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct NativeHsonEnumAccess<'a> {
    type_name: &'a mut Option<String>,
    variant: &'a mut String,
    payload: &'a mut Vec<HsonValue>,
}

impl<'de, 'a> EnumAccess<'de> for NativeHsonEnumAccess<'a> {
    type Error = HsonError;
    type Variant = NativeHsonEnumVariant<'a>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        Ok((
            seed.deserialize(HSON_ENUM_TOKEN.into_deserializer())?,
            NativeHsonEnumVariant {
                type_name: self.type_name,
                variant: self.variant,
                payload: self.payload,
            },
        ))
    }
}

struct NativeHsonEnumVariant<'a> {
    type_name: &'a mut Option<String>,
    variant: &'a mut String,
    payload: &'a mut Vec<HsonValue>,
}

impl<'de> VariantAccess<'de> for NativeHsonEnumVariant<'_> {
    type Error = HsonError;

    fn unit_variant(self) -> Result<(), Self::Error> {
        Err(HsonError::new("expected native HSON enum payload"))
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        seed.deserialize(NativeHsonEnumTupleDeserializer {
            type_name: self.type_name,
            variant: self.variant,
            payload: self.payload,
        })
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, Self::Error> {
        Err(HsonError::new("expected native HSON enum payload"))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        Err(HsonError::new("expected native HSON enum payload"))
    }
}

struct NativeHsonEnumTupleDeserializer<'a> {
    type_name: &'a mut Option<String>,
    variant: &'a mut String,
    payload: &'a mut Vec<HsonValue>,
}

impl<'de> de::Deserializer<'de> for NativeHsonEnumTupleDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_seq(NativeHsonEnumTupleAccess {
            step: 0,
            type_name: self.type_name,
            variant: self.variant,
            payload: self.payload,
        })
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct NativeHsonEnumTupleAccess<'a> {
    step: u8,
    type_name: &'a mut Option<String>,
    variant: &'a mut String,
    payload: &'a mut Vec<HsonValue>,
}

impl<'de> SeqAccess<'de> for NativeHsonEnumTupleAccess<'_> {
    type Error = HsonError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        let step = self.step;
        self.step += 1;
        match step {
            0 => seed
                .deserialize(NativeOptStringDeserializer(self.type_name.take()))
                .map(Some),
            1 => seed
                .deserialize(std::mem::take(self.variant).into_deserializer())
                .map(Some),
            2 => seed
                .deserialize(NativeHsonPayloadSeqDeserializer(self.payload))
                .map(Some),
            _ => Ok(None),
        }
    }
}

struct NativeOptStringDeserializer(Option<String>);

impl<'de> de::Deserializer<'de> for NativeOptStringDeserializer {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Some(s) => visitor.visit_string(s),
            None => visitor.visit_none(),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Some(s) => visitor.visit_some(s.into_deserializer()),
            None => visitor.visit_none(),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        unit unit_struct newtype_struct seq tuple tuple_struct map struct enum
        identifier ignored_any
    }
}

/// Visits `HsonValue::Enum::payload` without a duplicate depth charge (the enclosing
/// `NativeHsonValueDeserializer` already entered one scope for the enum).
struct NativeHsonPayloadSeqDeserializer<'a>(&'a mut Vec<HsonValue>);

impl<'de> de::Deserializer<'de> for NativeHsonPayloadSeqDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_seq(&mut HsonSeqAccess(self.0.iter_mut()))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_data_strings_dedent_and_leave_interpolation_literal() {
        let value = parse(
            ".{ text: \"\"\"\n    #ruby(\"reader\")[Alice]\n      ${name} \\path\n    \"\"\" }",
        )
        .expect("raw HSON text");
        assert_eq!(
            value.as_map().expect("map")["text"].as_str(),
            Some("#ruby(\"reader\")[Alice]\n  ${name} \\path")
        );
        let literal = parse(r####""""${not valid as script}""""####).expect("raw HSON is data");
        assert_eq!(literal.as_str(), Some("${not valid as script}"));
    }

    #[derive(Debug, PartialEq, Serialize, serde::Deserialize)]
    struct Document {
        name: String,
        values: Vec<f64>,
        enabled: bool,
    }

    #[test]
    fn serde_roundtrip_uses_hson_syntax() {
        let value = Document {
            name: "Hiraku".into(),
            values: vec![1.0, 2.5],
            enabled: true,
        };
        let source = to_string(&value).expect("document should serialize");
        assert!(source.starts_with(".{"));
        assert!(source.contains("values: [1.0, 2.5]"));
        assert_eq!(
            from_str::<Document>(&source).expect("document should deserialize"),
            value
        );
    }

    #[test]
    fn square_brackets_are_hson_lists() {
        assert_eq!(
            parse("[1, 2, 3]").expect("list must parse"),
            HsonValue::Array(vec![
                HsonValue::Integer(1),
                HsonValue::Integer(2),
                HsonValue::Integer(3),
            ])
        );
    }

    #[test]
    fn parse_errors_render_all_source_labels() {
        let source = ".{ first: ^, second: # }";
        let error = parse(source).expect_err("invalid tokens must be rejected");
        let rendered = error.render("config/test.hson", source);
        assert_eq!(rendered.matches("[HSON-PARSE]").count(), 2);
        assert!(rendered.contains("config/test.hson:1:11"));
        assert!(rendered.contains("config/test.hson:1:22"));
    }

    #[test]
    fn serde_schema_errors_report_pinpoint_spans() {
        let source = ".{ name: 7, values: [], enabled: true }";
        let error = from_str::<Document>(source).expect_err("name must be a string");
        let rendered = error.render("config/test.hson", source);
        assert!(rendered.contains("[HSON-SERDE]"), "{rendered}");
        assert!(rendered.contains("config/test.hson:1:10"), "{rendered}");
        assert!(rendered.contains("expected string"), "{rendered}");
        assert_eq!(error.first_span(), Some(Span::new_with_end(9, 10)));

        // Multiline nested struct + list element + unknown field + missing field pinpoint spans
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Nested {
            count: u32,
        }
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Root {
            name: String,
            items: Vec<i32>,
            nested: Nested,
            blend: BlendSpace,
        }

        // 1. Bad list element on line 3 col 16
        let bad_elem = ".{\n    name: \"ok\",\n    items: [1, \"bad\", 3],\n    nested: .{ count: 1 },\n    blend: .srgb,\n}";
        let err = from_str::<Root>(bad_elem).unwrap_err();
        let rendered = err.render("root.hson", bad_elem);
        assert!(rendered.contains("[HSON-SERDE]"), "{rendered}");
        assert!(rendered.contains("root.hson:3:16"), "{rendered}");

        // 2. Bad nested unsigned field on line 4 col 23
        let bad_nested = ".{\n    name: \"ok\",\n    items: [1],\n    nested: .{ count: -5 },\n    blend: .srgb,\n}";
        let err = from_str::<Root>(bad_nested).unwrap_err();
        let rendered = err.render("root.hson", bad_nested);
        assert!(rendered.contains("root.hson:4:23"), "{rendered}");

        // 3. Unknown field key on line 6 col 5
        let bad_unknown = ".{\n    name: \"ok\",\n    items: [1],\n    nested: .{ count: 1 },\n    blend: .srgb,\n    extraField: true,\n}";
        let err = from_str::<Root>(bad_unknown).unwrap_err();
        let rendered = err.render("root.hson", bad_unknown);
        assert!(rendered.contains("root.hson:6:5"), "{rendered}");
        assert!(rendered.contains("extraField"), "{rendered}");

        // 4. Unknown enum variant on line 5 col 12
        let bad_variant = ".{\n    name: \"ok\",\n    items: [1],\n    nested: .{ count: 1 },\n    blend: .gamma22,\n}";
        let err = from_str::<Root>(bad_variant).unwrap_err();
        let rendered = err.render("root.hson", bad_variant);
        assert!(rendered.contains("root.hson:5:12"), "{rendered}");
        assert!(rendered.contains("gamma22"), "{rendered}");

        // 5. Missing field in nested map points to nested `.{}` (line 4 col 13), not 1:1
        let missing_nested = ".{\n    name: \"ok\",\n    items: [1],\n    nested: .{},\n    blend: .srgb,\n}";
        let err = from_str::<Root>(missing_nested).unwrap_err();
        let rendered = err.render("root.hson", missing_nested);
        assert!(rendered.contains("root.hson:4:13"), "{rendered}");
        assert!(rendered.contains("missing field `count`"), "{rendered}");

        // 6. from_slice also reports pinpoint spans
        let slice_err = from_slice::<Root>(bad_elem.as_bytes()).unwrap_err();
        assert_eq!(slice_err.first_span(), from_str::<Root>(bad_elem).unwrap_err().first_span());
    }

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    enum BlendSpace {
        Linear,
        Srgb,
    }

    #[test]
    fn enum_literals_are_first_class_values_with_optional_payloads_and_serde_compat() {
        assert_eq!(
            parse(".linear").unwrap(),
            HsonValue::unit_enum("linear")
        );
        assert_eq!(
            parse(".srgb").unwrap(),
            HsonValue::unit_enum("srgb")
        );
        assert_eq!(
            parse("BlendSpace.linear").unwrap(),
            HsonValue::qualified_enum("BlendSpace", "linear", vec![])
        );
        assert_eq!(
            parse("BlendSpace.srgb").unwrap(),
            HsonValue::qualified_enum("BlendSpace", "srgb", vec![])
        );
        assert_ne!(parse(".srgb").unwrap(), parse("\"srgb\"").unwrap());
        assert_eq!(parse(".srgb").unwrap().as_str(), None);
        assert_eq!(parse(".srgb").unwrap().as_enum_variant(), Some("srgb"));

        // Declarative enum constructors
        assert_eq!(
            parse(".abs(100)").unwrap(),
            HsonValue::Enum {
                type_name: None,
                variant: "abs".into(),
                payload: vec![HsonValue::Integer(100)],
            }
        );
        assert_eq!(
            parse("Position.rel(50, 50)").unwrap(),
            HsonValue::qualified_enum(
                "Position",
                "rel",
                vec![HsonValue::Integer(50), HsonValue::Integer(50)],
            )
        );
        assert_eq!(
            parse(".rel(50, 50,)").unwrap(),
            HsonValue::Enum {
                type_name: None,
                variant: "rel".into(),
                payload: vec![HsonValue::Integer(50), HsonValue::Integer(50)],
            }
        );

        // format_value round-trips HsonValue::Enum losslessly
        for src in [".srgb", "BlendSpace.linear", ".abs(100)", "Position.rel(50, 50)"] {
            let val = parse(src).unwrap();
            let printed = format_value(&val).unwrap();
            assert_eq!(printed.trim(), src);
            assert_eq!(parse(&printed).unwrap(), val);
        }

        // Serde deserialize_enum accepts .srgb, BlendSpace.srgb, AND legacy "srgb"
        assert_eq!(from_str::<BlendSpace>(".linear").unwrap(), BlendSpace::Linear);
        assert_eq!(from_str::<BlendSpace>(".srgb").unwrap(), BlendSpace::Srgb);
        assert_eq!(
            from_str::<BlendSpace>("BlendSpace.linear").unwrap(),
            BlendSpace::Linear
        );
        assert_eq!(
            from_str::<BlendSpace>("BlendSpace.srgb").unwrap(),
            BlendSpace::Srgb
        );
        assert_eq!(from_str::<BlendSpace>("\"srgb\"").unwrap(), BlendSpace::Srgb);

        // Plain String field rejects enum literals (distinct from strings!)
        let str_err = from_str::<String>(".srgb").unwrap_err();
        assert!(str_err.to_string().contains("expected string, found enum"));

        // Payload enum deserialization (newtype, tuple, struct, and legacy single-entry map)
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum Dim {
            Auto,
            Abs(f64),
            Rel(i32, i32),
            Box { w: i32, h: i32 },
        }
        assert_eq!(from_str::<Dim>(".auto").unwrap(), Dim::Auto);
        assert_eq!(from_str::<Dim>("Dim.auto").unwrap(), Dim::Auto);
        assert_eq!(from_str::<Dim>("\"auto\"").unwrap(), Dim::Auto);
        assert_eq!(from_str::<Dim>(".abs(100)").unwrap(), Dim::Abs(100.0));
        assert_eq!(from_str::<Dim>("Dim.abs(100.5)").unwrap(), Dim::Abs(100.5));
        assert_eq!(from_str::<Dim>(".{ abs: 100 }").unwrap(), Dim::Abs(100.0));
        assert_eq!(from_str::<Dim>(".rel(50, 75)").unwrap(), Dim::Rel(50, 75));
        assert_eq!(from_str::<Dim>("Dim.rel(50, 75)").unwrap(), Dim::Rel(50, 75));
        assert_eq!(from_str::<Dim>(".{ rel: [50, 75] }").unwrap(), Dim::Rel(50, 75));
        assert_eq!(
            from_str::<Dim>(".box(.{ w: 10, h: 20 })").unwrap(),
            Dim::Box { w: 10, h: 20 }
        );
        assert_eq!(
            from_str::<Dim>(".{ box: .{ w: 10, h: 20 } }").unwrap(),
            Dim::Box { w: 10, h: 20 }
        );

        // Internally tagged enum `#[serde(tag = "kind")]` works with BOTH `.move` and `"move"`
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "camelCase")]
        enum Action {
            Move { pos: Dim },
            Fade { alpha: f64 },
        }
        assert_eq!(
            from_str::<Action>(".{ kind: .move, pos: .rel(10, 20) }").unwrap(),
            Action::Move {
                pos: Dim::Rel(10, 20)
            }
        );
        assert_eq!(
            from_str::<Action>(".{ kind: \"move\", pos: .abs(42) }").unwrap(),
            Action::Move {
                pos: Dim::Abs(42.0)
            }
        );
        assert_eq!(
            from_str::<Action>(".{ kind: Action.fade, alpha: 0.5 }").unwrap(),
            Action::Fade { alpha: 0.5 }
        );
        // Also via from_value
        assert_eq!(
            from_value::<Action>(parse(".{ kind: .move, pos: .rel(10, 20) }").unwrap()).unwrap(),
            Action::Move {
                pos: Dim::Rel(10, 20)
            }
        );

        for rejected in [
            "linear",
            "a.b.c",
            ".a.b",
            "self.linear",
            "super.linear",
            "let.linear",
            "null.linear",
            "true.linear",
            "BlendSpace.linear()",
            ".linear()",
            ".abs(100).foo",
            "Dim.abs(100)(2)",
            "char(\"alice\")",
            "let x = 1",
            "1 + 2",
        ] {
            let err = parse(rejected).expect_err(rejected);
            let rendered = err.render("test.hson", rejected);
            assert!(
                rendered.contains("[HSON-PARSE]") || rendered.contains("[HSON-VALUE]"),
                "{rejected}: {rendered}"
            );
        }
    }

    #[test]
    fn tuples_handle_empty_singleton_and_reject_parenthesized_grouping() {
        assert_eq!(parse("()").unwrap(), HsonValue::Array(vec![]));
        assert_eq!(
            parse("(42,)").unwrap(),
            HsonValue::Array(vec![HsonValue::Integer(42)])
        );
        assert_eq!(
            parse("(1, 2)").unwrap(),
            HsonValue::Array(vec![HsonValue::Integer(1), HsonValue::Integer(2)])
        );
        assert_eq!(
            parse("(1, 2,)").unwrap(),
            HsonValue::Array(vec![HsonValue::Integer(1), HsonValue::Integer(2)])
        );
        for parenthesized in ["(42)", "(\"hello\")", "(true)", "(.linear)"] {
            assert!(
                parse(parenthesized).is_err(),
                "parenthesized non-tuple `{parenthesized}` must be rejected"
            );
        }
    }

    #[test]
    fn numbers_comments_escapes_and_duplicate_keys_keep_exact_parity() {
        let doc = parse(
            r#"
            // Line comment
            /* Outer /* nested */ block comment */
            .{
                nullKey: null,
                boolTrue: true,
                boolFalse: false,
                minInt: -9_223_372_036_854_775_808,
                maxInt: 9_223_372_036_854_775_807,
                maxUint: 18_446_744_073_709_551_615,
                negZero: -0.0,
                sci: -1_250.5e-2,
                pctInt: 50%,
                pctFloat: -12.5%,
                escaped: "line1\nline2\t\"\$${inert}\u{1F980}\x41",
                type: .srgb,
                "quoted-key": BlendSpace.linear,
            }
            "#,
        )
        .expect("rich HSON document must parse");
        let map = doc.as_map().unwrap();
        assert_eq!(map["nullKey"], HsonValue::Null);
        assert_eq!(map["boolTrue"], HsonValue::Bool(true));
        assert_eq!(map["boolFalse"], HsonValue::Bool(false));
        assert_eq!(map["minInt"], HsonValue::Integer(i64::MIN));
        assert_eq!(map["maxInt"], HsonValue::Integer(i64::MAX));
        assert_eq!(map["maxUint"], HsonValue::Unsigned(u64::MAX));
        if let HsonValue::Float(v) = map["negZero"] {
            assert!(v == 0.0 && v.is_sign_negative());
        } else {
            panic!("expected -0.0 float");
        }
        assert_eq!(map["sci"], HsonValue::Float(-12.505));
        assert_eq!(map["pctInt"], HsonValue::Integer(50));
        assert_eq!(map["pctFloat"], HsonValue::Float(-12.5));
        assert_eq!(
            map["escaped"],
            HsonValue::String("line1\nline2\t\"$${inert}🦀A".into())
        );
        assert_eq!(map["type"], HsonValue::unit_enum("srgb"));
        assert_eq!(
            map["quoted-key"],
            HsonValue::qualified_enum("BlendSpace", "linear", vec![])
        );

        for bad_num in ["--1", "-true", "-\"hi\"", "-.foo", "0x10", "10s", "12u8", "1e400"] {
            assert!(parse(bad_num).is_err(), "{bad_num} must fail");
        }

        let dup_src = ".{ a: 1, a: 2 }";
        let dup_err = parse(dup_src).unwrap_err();
        let rendered = dup_err.render("dup.hson", dup_src);
        assert!(rendered.contains("duplicate map key `a`"), "{rendered}");
        assert!(rendered.contains("dup.hson:1:10"), "{rendered}");
        assert!(rendered.contains("later values do not override earlier values"), "{rendered}");
    }

    #[test]
    fn format_strings_are_rejected_as_static_data_violations() {
        for source in [
            r#"f"hello""#,
            r#"f"{name}""#,
            "f'{name}'",
            "f\"\"\"\n  {name}\n  \"\"\"",
            r#".{ greeting: f"hi {name}", other: 1 }"#,
        ] {
            let error = parse(source).expect_err(source);
            let rendered = error.render("data.hson", source);
            assert!(rendered.contains("[HSON-VALUE]"), "{source}: {rendered}");
            assert!(
                rendered.contains("format strings are not allowed in HSON"),
                "{source}: {rendered}"
            );
        }
        // An identifier key named `f` and plain strings stay valid.
        assert_eq!(
            parse(r#".{ f: "x" }"#).unwrap().as_map().unwrap()["f"],
            HsonValue::String("x".into())
        );
    }

    #[test]
    fn budgets_enforce_depth_work_and_bytes_while_allowing_wide_siblings() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let deep_list = format!("{}1{}", "[".repeat(512), "]".repeat(512));
                assert!(parse(&deep_list).unwrap_err().to_string().contains("syntax depth budget exceeded"));

                let deep_tuple = format!("{}1{}", "(".repeat(512), ",)".repeat(512));
                assert!(parse(&deep_tuple).unwrap_err().to_string().contains("syntax depth budget exceeded"));

                let deep_map = format!("{}1{}", ".{ a: ".repeat(512), " }".repeat(512));
                assert!(parse(&deep_map).unwrap_err().to_string().contains("syntax depth budget exceeded"));

                let wide_list = format!("[{}]", vec!["1"; 4096].join(","));
                assert_eq!(parse(&wide_list).unwrap().as_array().unwrap().len(), 4096);

                let over_bytes = " ".repeat(crate::limits::MAX_SOURCE_BYTES + 1);
                assert!(parse(&over_bytes).unwrap_err().to_string().contains("source byte budget exceeded"));

                let over_work = format!("[{}]", "1,".repeat(crate::limits::MAX_SYNTAX_NODES));
                assert!(parse(&over_work).unwrap_err().to_string().contains("syntax work budget exceeded"));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn regression_p0_04_format_value_enforces_depth_limit() {
        let mut value = HsonValue::Null;
        for _ in 0..512 {
            value = HsonValue::Array(vec![value]);
        }
        let err = format_value(&value).expect_err("deep array must fail depth check");
        assert!(err.to_string().contains("depth budget"), "{err}");

        let mut enum_val = HsonValue::Null;
        for _ in 0..512 {
            enum_val = HsonValue::Enum {
                type_name: None,
                variant: "wrap".into(),
                payload: vec![enum_val],
            };
        }
        assert!(format_value(&enum_val).is_err());
    }

    #[test]
    fn regression_p0_06_out_of_range_float_to_int_is_rejected() {
        assert!(from_str::<i64>("9223372036854775808.0").is_err());
        assert!(from_str::<u64>("18446744073709551616.0").is_err());
        assert_eq!(HsonValue::Float(9_223_372_036_854_775_808.0).as_i64(), None);
        assert_eq!(HsonValue::Float(18_446_744_073_709_551_616.0).as_u64(), None);
        assert_eq!(
            from_str::<i64>("-9223372036854775808.0").unwrap(),
            i64::MIN
        );
        assert_eq!(
            HsonValue::Float(-9_223_372_036_854_775_808.0).as_i64(),
            Some(i64::MIN)
        );
    }

    #[test]
    fn regression_p1_06_generic_serde_paths_preserve_first_class_enums() {
        for src in [
            ".srgb",
            "BlendSpace.linear",
            "Position.rel(50, 75)",
            ".v([1, 2])",
            ".v(1, 2)",
            ".{ a: Position.rel(50, 75), b: [.v([1, 2]), .v(1, 2)] }",
        ] {
            let v = parse(src).unwrap();
            let a = from_str::<HsonValue>(src).unwrap();
            let b = parse(&to_string(&v).unwrap()).unwrap();
            let c = crate::bhson::parse(&crate::bhson::to_vec(&v).unwrap()).unwrap();
            let d = crate::bhson::from_slice::<HsonValue>(&crate::bhson::encode(&v).unwrap())
                .unwrap();
            assert_eq!(a, v, "from_str mismatch for {src}");
            assert_eq!(b, v, "to_string mismatch for {src}");
            assert_eq!(c, v, "bhson::to_vec mismatch for {src}");
            assert_eq!(d, v, "bhson::from_slice mismatch for {src}");
        }
        assert_ne!(
            from_str::<HsonValue>(".v([1, 2])").unwrap(),
            from_str::<HsonValue>(".v(1, 2)").unwrap()
        );
    }

    #[test]
    fn regression_p1_07_tuple_enum_rejects_surplus_arguments() {
        #[derive(serde::Deserialize, Debug, PartialEq)]
        enum D {
            Rel(i32, i32),
        }
        assert_eq!(from_str::<D>(".Rel(10, 20)").unwrap(), D::Rel(10, 20));
        assert!(from_str::<D>(".Rel(10, 20, 30)").is_err());
        assert!(from_str::<D>(".{ Rel: [10, 20, 30] }").is_err());
        assert!(from_str::<(i32, i32)>("[10, 20, 30]").is_err());

        let bhson_bytes = crate::bhson::encode(&parse(".Rel(10, 20, 30)").unwrap()).unwrap();
        assert!(crate::bhson::from_slice::<D>(&bhson_bytes).is_err());
    }

    #[test]
    fn regression_p1_08_format_value_preserves_float_type_and_scientific_notation() {
        let abs = parse(".abs(1.0)").unwrap();
        let printed = format_value(&abs).unwrap();
        assert_eq!(printed.trim(), ".abs(1.0)");
        assert_eq!(parse(&printed).unwrap(), abs);

        let huge = HsonValue::Float(1e20);
        let huge_s = format_value(&huge).unwrap();
        assert_eq!(parse(&huge_s).unwrap(), huge);

        let neg_zero = HsonValue::Float(-0.0);
        let nz_s = format_value(&neg_zero).unwrap();
        assert_eq!(nz_s.trim(), "-0.0");
        match parse(&nz_s).unwrap() {
            HsonValue::Float(v) => assert!(v == 0.0 && v.is_sign_negative()),
            other => panic!("expected Float(-0.0), got {other:?}"),
        }
    }

    #[test]
    fn regression_p1_13_format_value_rejects_reserved_enum_qualifiers() {
        for kw in ["let", "self", "super", "true", "false", "null", "fn", "struct"] {
            let v = HsonValue::qualified_enum(kw, "linear", vec![]);
            assert!(
                format_value(&v).is_err(),
                "format_value must reject reserved qualifier `{kw}`"
            );
        }
    }

    #[test]
    fn regression_p1_14_and_p2_03_spanned_de_is_non_destructive_and_as_str_aligned() {
        let mut doc = parse_spanned("\"hello\"").unwrap();
        let first = from_spanned::<String>(&mut doc.root).unwrap();
        let second = from_spanned::<String>(&doc.root).unwrap();
        assert_eq!(first, "hello");
        assert_eq!(second, "hello");

        assert_eq!(parse_spanned(".srgb").unwrap().root.as_str(), None);
        assert_eq!(parse(".srgb").unwrap().as_str(), None);
    }

    #[test]
    fn regression_p2_04_serde_try_from_preserves_child_span() {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        #[serde(try_from = "i32")]
        struct Positive(i32);

        impl TryFrom<i32> for Positive {
            type Error = &'static str;
            fn try_from(v: i32) -> Result<Self, Self::Error> {
                if v > 0 {
                    Ok(Self(v))
                } else {
                    Err("must be positive")
                }
            }
        }

        #[derive(Debug, serde::Deserialize)]
        struct Config {
            #[allow(dead_code)]
            count: Positive,
        }

        let src = ".{ count: -1 }";
        let err = from_str::<Config>(src).expect_err("negative count must fail");
        let neg_start = src.find("-1").unwrap();
        assert_eq!(err.first_span(), Some(Span::new_with_end(neg_start, neg_start + 2)));

        let list_src = "[1, -5]";
        let list_err = from_str::<Vec<Positive>>(list_src).expect_err("negative list item must fail");
        let item_start = list_src.find("-5").unwrap();
        assert_eq!(
            list_err.first_span(),
            Some(Span::new_with_end(item_start, item_start + 2))
        );
    }

    #[test]
    fn regression_r2_p0_02_negative_integer_below_i64_min_is_rejected() {
        for bad in [
            "-9223372036854775809",
            "-9223372036854775810",
            "-18446744073709551615",
            "-9_223_372_036_854_775_809",
        ] {
            assert!(parse(bad).is_err(), "parse must reject {bad}");
            assert!(parse_spanned(bad).is_err(), "parse_spanned must reject {bad}");
            assert!(from_str::<i64>(bad).is_err(), "from_str::<i64> must reject {bad}");
            assert!(from_str::<f64>(bad).is_err(), "from_str::<f64> must reject {bad}");
        }
        assert_eq!(from_str::<i64>("-9223372036854775808").unwrap(), i64::MIN);
        assert_eq!(
            from_str::<i64>("-9_223_372_036_854_775_808").unwrap(),
            i64::MIN
        );
        // Explicit floating-point literal still parses as float.
        assert!(matches!(parse("-9223372036854775809.0").unwrap(), HsonValue::Float(_)));
    }

    #[test]
    fn regression_r2_p1_06_format_value_depth_and_token_parity_with_parser() {
        let mut ok_depth = HsonValue::Null;
        for _ in 0..127 {
            ok_depth = HsonValue::Array(vec![ok_depth]);
        }
        let text = format_value(&ok_depth).expect("127 nested arrays must format");
        assert_eq!(parse(&text).expect("127 nested arrays must reparse"), ok_depth);

        let over_depth = HsonValue::Array(vec![ok_depth]);
        assert!(
            format_value(&over_depth).is_err(),
            "128 nested arrays must be rejected to match parser"
        );

        let over_tokens = HsonValue::Array(vec![HsonValue::Null; 140_000]);
        assert!(
            format_value(&over_tokens).is_err(),
            "140k elements exceed MAX_SYNTAX_NODES once commas are included"
        );

        let over_escaped = HsonValue::String("\\".repeat(9 * 1024 * 1024));
        assert!(
            format_value(&over_escaped).is_err(),
            "escaped string exceeding MAX_SOURCE_BYTES must fail before writing"
        );
    }

    #[test]
    fn regression_r2_p1_08_native_enum_serde_budget_and_depth_parity() {
        let unit = HsonValue::unit_enum("v");
        let limits = crate::bhson::Limits {
            max_bytes: 128,
            max_depth: 0,
            max_values: 1,
        };
        assert!(crate::bhson::encode_with_limits(&unit, limits).is_ok());
        assert!(crate::bhson::to_vec_with_limits(&unit, limits).is_ok());

        let qual = HsonValue::qualified_enum(
            "Pos",
            "rel",
            vec![HsonValue::Integer(1), HsonValue::Integer(2)],
        );
        let exact_limits = crate::bhson::Limits {
            max_bytes: 256,
            max_depth: 1,
            max_values: 3,
        };
        assert!(crate::bhson::encode_with_limits(&qual, exact_limits).is_ok());
        assert!(crate::bhson::to_vec_with_limits(&qual, exact_limits).is_ok());
        assert!(
            crate::bhson::to_vec_with_limits(
                &qual,
                crate::bhson::Limits {
                    max_depth: 0,
                    ..exact_limits
                }
            )
            .is_err()
        );
        assert!(
            crate::bhson::to_vec_with_limits(
                &qual,
                crate::bhson::Limits {
                    max_values: 2,
                    ..exact_limits
                }
            )
            .is_err()
        );

        let deep_array = format!("{}0{}", "[".repeat(100), "]".repeat(100));
        let parsed_arr = parse(&deep_array).expect("parse 100-deep array");
        assert_eq!(
            from_str::<HsonValue>(&deep_array).expect("from_str 100-deep array"),
            parsed_arr
        );
        let arr_bytes = crate::bhson::encode(&parsed_arr).unwrap();
        assert_eq!(
            crate::bhson::from_slice::<HsonValue>(&arr_bytes).expect("bhson from_slice 100-deep array"),
            parsed_arr
        );

        let deep_enum = format!("{}0{}", ".a(".repeat(100), ")".repeat(100));
        let parsed_enum = parse(&deep_enum).expect("parse 100-deep enum");
        assert_eq!(
            from_str::<HsonValue>(&deep_enum).expect("from_str 100-deep enum"),
            parsed_enum
        );
        let enum_bytes = crate::bhson::encode(&parsed_enum).unwrap();
        assert_eq!(
            crate::bhson::from_slice::<HsonValue>(&enum_bytes).expect("bhson from_slice 100-deep enum"),
            parsed_enum
        );
    }

    #[test]
    fn regression_r2_p1_09_newtype_tuple_enum_rejects_surplus_arguments() {
        #[derive(serde::Deserialize, Debug, PartialEq)]
        struct Pair(i32, i32);

        #[derive(serde::Deserialize, Debug, PartialEq)]
        struct Wrapper((i32, i32));

        #[derive(serde::Deserialize, Debug, PartialEq)]
        enum D {
            Rel((i32, i32)),
            Pair(Pair),
            Wrap(Wrapper),
        }

        assert_eq!(from_str::<D>(".Rel(10, 20)").unwrap(), D::Rel((10, 20)));
        assert!(from_str::<D>(".Rel(10, 20, 30)").is_err());
        assert!(from_str::<D>(".Pair(10, 20, 30)").is_err());
        assert!(from_str::<D>(".Wrap(10, 20, 30)").is_err());

        let parsed = parse(".Rel(10, 20, 30)").unwrap();
        assert!(from_value::<D>(parsed.clone()).is_err());
        let bhson_bytes = crate::bhson::encode(&parsed).unwrap();
        assert!(crate::bhson::from_slice::<D>(&bhson_bytes).is_err());

        let parsed_wrap = parse(".Wrap(10, 20, 30)").unwrap();
        assert!(from_value::<D>(parsed_wrap).is_err());
    }

    #[test]
    fn regression_r2_p2_03_scalar_map_keys_roundtrip_symmetrically() {
        use std::collections::BTreeMap;

        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize)]
        enum KeyEnum {
            Alpha,
            Beta,
        }

        fn assert_roundtrip<K>(map: BTreeMap<K, i32>)
        where
            K: Ord + Serialize + serde::de::DeserializeOwned + std::fmt::Debug,
        {
            let text = to_string(&map).expect("to_string");
            assert_eq!(from_str::<BTreeMap<K, i32>>(&text).expect("from_str"), map);
            let val = to_value(&map).expect("to_value");
            assert_eq!(from_value::<BTreeMap<K, i32>>(val).expect("from_value"), map);
            let bytes = crate::bhson::to_vec(&map).expect("bhson::to_vec");
            assert_eq!(
                crate::bhson::from_slice::<BTreeMap<K, i32>>(&bytes).expect("bhson::from_slice"),
                map
            );
        }

        assert_roundtrip(BTreeMap::from([(true, 1), (false, 2)]));
        assert_roundtrip(BTreeMap::from([(-8_i8, 1), (8_i8, 2)]));
        assert_roundtrip(BTreeMap::from([(-16_i16, 1), (16_i16, 2)]));
        assert_roundtrip(BTreeMap::from([(-32_i32, 1), (32_i32, 2)]));
        assert_roundtrip(BTreeMap::from([(-64_i64, 1), (64_i64, 2)]));
        assert_roundtrip(BTreeMap::from([(1_u8, 1), (255_u8, 2)]));
        assert_roundtrip(BTreeMap::from([(1_u16, 1), (65535_u16, 2)]));
        assert_roundtrip(BTreeMap::from([(1_u32, 1), (2_u32, 2)]));
        assert_roundtrip(BTreeMap::from([(1_u64, 1), (2_u64, 2)]));
        assert_roundtrip(BTreeMap::from([('a', 1), ('漢', 2)]));
        assert_roundtrip(BTreeMap::from([(KeyEnum::Alpha, 1), (KeyEnum::Beta, 2)]));
    }
}
