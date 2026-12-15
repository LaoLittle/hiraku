//! Hiraku Script Object Notation (HSON).
//!
//! HSON reuses HKS literal syntax (`.{}` maps, `()` tuples and `.symbol`
//! symbols), but deliberately excludes calls, variables and control flow.

use std::{collections::BTreeMap, fmt, str};

use serde::{
    Deserialize, Deserializer as _, Serialize,
    de::{
        self, DeserializeOwned, DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess,
        SeqAccess, VariantAccess, Visitor,
    },
    ser,
};

use crate::{Expr, ExprKind, NumberUnit, Stmt, parse::parse_literal_program};
use hiraku_errors::{
    Diagnostic, DiagnosticLabel, RenderOptions, SourceId, SourceMap, render_diagnostics,
};

pub type HsonMap = BTreeMap<String, HsonValue>;

#[derive(Clone, Debug, PartialEq)]
pub enum HsonValue {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    String(String),
    Array(Vec<HsonValue>),
    Map(HsonMap),
}

impl HsonValue {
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
            Self::Float(value) if value.is_finite() && value.fract() == 0.0 => {
                let integer = *value as i64;
                (integer as f64 == *value).then_some(integer)
            }
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Integer(value) => u64::try_from(*value).ok(),
            Self::Unsigned(value) => Some(*value),
            Self::Float(value) if value.is_finite() && value.fract() == 0.0 => {
                let integer = *value as u64;
                (integer as f64 == *value).then_some(integer)
            }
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
        }

        deserializer.deserialize_any(HsonValueVisitor)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HsonError {
    issues: Vec<HsonIssue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HsonIssue {
    code: &'static str,
    message: String,
    span: Option<crate::Span>,
    help: Option<String>,
}

impl HsonError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            issues: vec![HsonIssue {
                code: "HSON-SERDE",
                message: message.into(),
                span: None,
                help: None,
            }],
        }
    }

    fn at(message: impl Into<String>, span: crate::Span) -> Self {
        Self {
            issues: vec![HsonIssue {
                code: "HSON-VALUE",
                message: message.into(),
                span: Some(span),
                help: None,
            }],
        }
    }

    fn from_parse_errors(errors: Vec<crate::ParseError>) -> Self {
        Self {
            issues: errors
                .into_iter()
                .map(|error| HsonIssue {
                    code: "HSON-PARSE",
                    message: error.message,
                    span: Some(error.span),
                    help: None,
                })
                .collect(),
        }
    }

    fn with_help(mut self, help: impl Into<String>) -> Self {
        if let Some(issue) = self.issues.last_mut() {
            issue.help = Some(help.into());
        }
        self
    }

    fn with_document_span(mut self, source: &str) -> Self {
        for issue in &mut self.issues {
            issue.span.get_or_insert(crate::Span {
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
    let program = parse_literal_program(source).map_err(HsonError::from_parse_errors)?;
    let [Stmt::Expr(expression)] = program.statements.as_slice() else {
        return Err(HsonError::at(
            "an HSON document must contain exactly one value",
            crate::Span {
                start: 0,
                end: source.len(),
            },
        )
        .with_help("remove statements and keep one literal, list, tuple, or map value"));
    };
    literal_value(expression, source)
}

pub fn from_str<T: DeserializeOwned>(source: &str) -> Result<T, HsonError> {
    from_value(parse(source)?).map_err(|error| error.with_document_span(source))
}

pub fn from_slice<T: DeserializeOwned>(source: &[u8]) -> Result<T, HsonError> {
    let source = str::from_utf8(source).map_err(|error| HsonError::new(error.to_string()))?;
    from_str(source)
}

mod deserialization_budget;
mod serialization;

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

pub fn from_value<T: DeserializeOwned>(mut value: HsonValue) -> Result<T, HsonError> {
    T::deserialize(&mut value)
}

pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String, HsonError> {
    let mut output = String::new();
    write_value(&to_value(value)?, &mut output, 0)?;
    output.push('\n');
    Ok(output)
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, HsonError> {
    Ok(to_string(value)?.into_bytes())
}

fn literal_value(expression: &Expr, source: &str) -> Result<HsonValue, HsonError> {
    let invalid = |message: &str| HsonError::at(message, expression.span);
    match &expression.kind {
        ExprKind::String { value, .. } | ExprKind::Symbol(value) => Ok(HsonValue::String(value.clone())),
        ExprKind::Bool(value) => Ok(HsonValue::Bool(*value)),
        ExprKind::Null => Ok(HsonValue::Null),
        ExprKind::Integer(_) => parse_number(expression, source),
        ExprKind::Number { value, unit } => match unit {
            NumberUnit::Scalar | NumberUnit::Percent if value.is_finite() => {
                parse_number(expression, source)
            }
            _ => Err(invalid("HSON numbers must be finite")),
        },
        ExprKind::UnaryMinus(value) => {
            if matches!(value.kind, ExprKind::Integer(_)) {
                return parse_number(expression, source);
            }
            let ExprKind::Number { value, .. } = value.kind else {
                return Err(invalid("unary minus is only valid for numbers"));
            };
            if value.is_finite() {
                parse_number(expression, source)
            } else {
                Err(invalid("HSON numbers must be finite"))
            }
        }
        ExprKind::Tuple(values) => values
            .iter()
            .map(|value| literal_value(value, source))
            .collect::<Result<Vec<_>, _>>()
            .map(HsonValue::Array),
        ExprKind::List(values) => values
            .iter()
            .map(|value| literal_value(value, source))
            .collect::<Result<Vec<_>, _>>()
            .map(HsonValue::Array),
        ExprKind::StructLiteral(fields) => {
            let mut map = HsonMap::new();
            for field in fields {
                if map
                    .insert(field.name.clone(), literal_value(&field.value, source)?)
                    .is_some()
                {
                    return Err(HsonError::at(
                        format!("duplicate map key `{}`", field.name),
                        field.span,
                    )
                    .with_help(
                        "remove one key or rename it; later values do not override earlier values",
                    ));
                }
            }
            Ok(HsonValue::Map(map))
        }
        _ => Err(invalid(
            "HSON may contain only null, literals, symbols, tuples, and maps",
        )),
    }
}

fn parse_number(expression: &Expr, source: &str) -> Result<HsonValue, HsonError> {
    let raw = source
        .get(expression.span.start..expression.span.end)
        .ok_or_else(|| HsonError::at("invalid numeric source span", expression.span))?
        .trim()
        .trim_end_matches('%');
    if !raw.contains(['.', 'e', 'E']) {
        if let Ok(value) = raw.parse::<i64>() {
            return Ok(HsonValue::Integer(value));
        }
        if !raw.starts_with('-')
            && let Ok(value) = raw.parse::<u64>()
        {
            return Ok(HsonValue::Unsigned(value));
        }
    }
    raw.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(HsonValue::Float)
        .ok_or_else(|| HsonError::at("invalid HSON number", expression.span))
}

fn write_string(value: &str, output: &mut String) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            other => output.push(other),
        }
    }
    output.push('"');
}

fn write_value(value: &HsonValue, output: &mut String, depth: usize) -> Result<(), HsonError> {
    match value {
        HsonValue::Null => output.push_str("null"),
        HsonValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        HsonValue::Integer(value) => output.push_str(&value.to_string()),
        HsonValue::Unsigned(value) => output.push_str(&value.to_string()),
        HsonValue::Float(value) if value.is_finite() => output.push_str(&value.to_string()),
        HsonValue::Float(_) => return Err(HsonError::new("HSON numbers must be finite")),
        HsonValue::String(value) => write_string(value, output),
        HsonValue::Array(values) => {
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                write_value(value, output, depth)?;
            }
            output.push(']');
        }
        HsonValue::Map(values) => {
            output.push_str(".{");
            if !values.is_empty() {
                output.push('\n');
                for (key, value) in values {
                    output.extend(std::iter::repeat_n("    ", depth + 1));
                    if is_identifier(key) {
                        output.push_str(key);
                    } else {
                        write_string(key, output);
                    }
                    output.push_str(": ");
                    write_value(value, output, depth + 1)?;
                    output.push_str(",\n");
                }
                output.extend(std::iter::repeat_n("    ", depth));
            }
            output.push('}');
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
            HsonValue::Array(v) => {
                visitor.visit_seq(&mut HsonSeqAccess(std::mem::take(v).into_iter()))
            }
            HsonValue::Map(v) => visitor.visit_map(&mut HsonMapAccess {
                values: std::mem::take(v).into_iter(),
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
        let (variant, mut value) = enum_parts(std::mem::replace(self, HsonValue::Null))?;
        visitor.visit_enum(HsonEnumAccess {
            variant,
            value: value.as_mut(),
        })
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        visitor.visit_newtype_struct(self)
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
        match self {
            HsonValue::String(v) if v.chars().count() == 1 => visitor.visit_char(
                v.chars()
                    .next()
                    .expect("one-character string must have a character"),
            ),
            _ => Err(HsonError::new("expected one-character string")),
        }
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_string(v)
    }
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::String(v) => visitor.visit_string(std::mem::take(v)),
            _ => Err(HsonError::new("expected string")),
        }
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_byte_buf(v)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self {
            HsonValue::Array(values) => values
                .into_iter()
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
            HsonValue::Array(v) => {
                visitor.visit_seq(&mut HsonSeqAccess(std::mem::take(v).into_iter()))
            }
            _ => Err(HsonError::new("expected tuple")),
        }
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(v)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        v: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(v)
    }
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        match self {
            HsonValue::Map(v) => visitor.visit_map(&mut HsonMapAccess {
                values: std::mem::take(v).into_iter(),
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
    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_string(v)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }
}

struct HsonSeqAccess(std::vec::IntoIter<HsonValue>);
impl<'de> SeqAccess<'de> for HsonSeqAccess {
    type Error = HsonError;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.0.next() {
            Some(mut value) => seed.deserialize(&mut value).map(Some),
            None => Ok(None),
        }
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct HsonMapAccess {
    values: std::collections::btree_map::IntoIter<String, HsonValue>,
    value: Option<HsonValue>,
}
impl<'de> MapAccess<'de> for HsonMapAccess {
    type Error = HsonError;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.values.next() {
            Some((key, value)) => {
                self.value = Some(value);
                seed.deserialize(MapKeyDeserializer(key)).map(Some)
            }
            None => Ok(None),
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let mut value = self
            .value
            .take()
            .ok_or_else(|| HsonError::new("map value requested before key"))?;
        seed.deserialize(&mut value)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.values.len())
    }
}

struct MapKeyDeserializer(String);
impl<'de> de::Deserializer<'de> for MapKeyDeserializer {
    type Error = HsonError;
    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_string(self.0)
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_string(self.0)
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_string(self.0)
    }
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_string(self.0)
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
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.0
            .parse()
            .map_err(|error: std::num::ParseIntError| HsonError::new(error.to_string()))
            .and_then(|n| v.visit_i64(n))
    }
    serde::forward_to_deserialize_any! {bool i8 i16 i32 u8 u16 f32 f64 char bytes byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum ignored_any}
}

struct HsonEnumAccess<'a> {
    variant: String,
    value: Option<&'a mut HsonValue>,
}
// Extract enum payload ownership before recursing through borrowed visitors.
#[inline(never)]
fn enum_parts(value: HsonValue) -> Result<(String, Option<HsonValue>), HsonError> {
    match value {
        HsonValue::String(variant) => Ok((variant, None)),
        HsonValue::Map(mut map) if map.len() == 1 => {
            let (variant, value) = map
                .pop_first()
                .ok_or_else(|| HsonError::new("expected an enum value"))?;
            Ok((variant, Some(value)))
        }
        _ => Err(HsonError::new(
            "expected an enum string or single-entry map",
        )),
    }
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
            HsonVariantAccess(self.value),
        ))
    }
}
struct HsonVariantAccess<'a>(Option<&'a mut HsonValue>);
impl<'de> VariantAccess<'de> for HsonVariantAccess<'_> {
    type Error = HsonError;
    fn unit_variant(self) -> Result<(), Self::Error> {
        if matches!(self.0, None | Some(HsonValue::Null)) {
            Ok(())
        } else {
            Err(HsonError::new("expected unit variant"))
        }
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        seed.deserialize(
            self.0
                .ok_or_else(|| HsonError::new("expected enum value"))?,
        )
    }
    fn tuple_variant<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value, Self::Error> {
        self.0
            .ok_or_else(|| HsonError::new("expected enum tuple"))?
            .deserialize_seq(visitor)
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0
            .ok_or_else(|| HsonError::new("expected enum map"))?
            .deserialize_map(visitor)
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
        assert!(source.contains("values: [1, 2.5]"));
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
    fn serde_schema_errors_retain_document_context() {
        let source = ".{ name: 7, values: [], enabled: true }";
        let error = from_str::<Document>(source).expect_err("name must be a string");
        let rendered = error.render("config/test.hson", source);
        assert!(rendered.contains("[HSON-SERDE]"));
        assert!(rendered.contains("config/test.hson:1:1"));
        assert!(rendered.contains("expected string"));
    }
}
