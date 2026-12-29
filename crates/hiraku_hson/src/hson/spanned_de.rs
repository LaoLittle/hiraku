//! Pinpoint-spanned, non-destructive serde [`Deserializer`] directly over [`SpannedHsonValue`].
//!
//! Used by [`super::from_str`], [`super::from_slice`], and [`super::from_spanned`] so every
//! `[HSON-SERDE]` diagnostic carries the exact byte [`Span`] of the offending field key, value,
//! element, or container without mutating or draining the caller's AST.

use serde::{
    Deserializer as _,
    de::{
        self, DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess, SeqAccess, VariantAccess,
        Visitor,
    },
};

use super::{
    HSON_ENUM_TOKEN, HSON_VALUE_TOKEN, HsonError, deserialization_budget,
    spanned::{
        SpannedHsonElement, SpannedHsonEntry, SpannedHsonKind, SpannedHsonSeq, SpannedHsonSymbol,
        SpannedHsonValue,
    },
};
use crate::span::Span;

impl<'de> de::Deserializer<'de> for &SpannedHsonValue {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.span;
        let result = match &self.kind {
            SpannedHsonKind::Null => visitor.visit_unit(),
            SpannedHsonKind::Bool(v) => visitor.visit_bool(*v),
            SpannedHsonKind::Integer { value, .. } => visitor.visit_i64(*value),
            SpannedHsonKind::Unsigned { value, .. } => visitor.visit_u64(*value),
            SpannedHsonKind::Float { value, .. } => visitor.visit_f64(*value),
            SpannedHsonKind::String { value, .. } => visitor.visit_str(value.as_str()),
            SpannedHsonKind::Symbol(sym) => match &sym.payload {
                None => visitor.visit_str(sym.variant.as_str()),
                Some(seq) if seq.elements.is_empty() => visitor.visit_str(sym.variant.as_str()),
                Some(seq) if seq.elements.len() == 1 => {
                    visitor.visit_map(SingleEntryValueMapAccess {
                        key: Some((sym.variant.as_str(), sym.variant_span)),
                        value: Some(&seq.elements[0].value),
                    })
                }
                Some(seq) => visitor.visit_map(SingleEntrySeqMapAccess {
                    key: Some((sym.variant.as_str(), sym.variant_span)),
                    seq: Some(seq),
                }),
            },
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => {
                visitor.visit_seq(&mut SpannedSeqAccess(seq.elements.iter()))
            }
            SpannedHsonKind::Map(map) => visitor.visit_map(&mut SpannedMapAccess {
                entries: map.entries.values(),
                value: None,
            }),
        };
        result.map_err(|err| err.with_span(span))
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.span;
        let result = if matches!(self.kind, SpannedHsonKind::Null) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        };
        result.map_err(|err| err.with_span(span))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.span;
        let result = match &self.kind {
            SpannedHsonKind::String { value, .. } => visitor.visit_enum(SpannedEnumAccess {
                variant: value.as_str(),
                variant_span: span,
                enum_span: span,
                payload: SpannedEnumPayload::Unit,
            }),
            SpannedHsonKind::Symbol(sym) => {
                let payload = match &sym.payload {
                    None => SpannedEnumPayload::Unit,
                    Some(seq) if seq.elements.is_empty() => SpannedEnumPayload::Unit,
                    Some(seq) if seq.elements.len() == 1 => {
                        SpannedEnumPayload::SingleConstructor(&seq.elements[0].value)
                    }
                    Some(seq) => SpannedEnumPayload::TupleConstructor(seq),
                };
                visitor.visit_enum(SpannedEnumAccess {
                    variant: sym.variant.as_str(),
                    variant_span: span,
                    enum_span: span,
                    payload,
                })
            }
            SpannedHsonKind::Map(map) if map.len() == 1 => {
                let (_, entry) = map
                    .entries
                    .get_index(0)
                    .ok_or_else(|| HsonError::serde_at("expected an enum value", span))?;
                visitor.visit_enum(SpannedEnumAccess {
                    variant: entry.key.as_str(),
                    variant_span: entry.key_span,
                    enum_span: span,
                    payload: SpannedEnumPayload::MapValue(&entry.value),
                })
            }
            _ => Err(HsonError::serde_at(
                "expected an enum literal, string, or single-entry map",
                span,
            )),
        };
        result.map_err(|err| err.with_span(span))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let span = self.span;
        let res = if name == HSON_VALUE_TOKEN {
            visitor.visit_newtype_struct(NativeSpannedValueDeserializer(self))
        } else {
            let _depth = deserialization_budget::enter()?;
            visitor.visit_newtype_struct(self)
        };
        res.map_err(|err| err.with_span(span))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.span;
        match self.kind {
            SpannedHsonKind::Bool(v) => visitor
                .visit_bool(v)
                .map_err(|err: HsonError| err.with_span(span)),
            _ => Err(HsonError::serde_at("expected boolean", span)),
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
        let span = self.span;
        self.as_i64()
            .ok_or_else(|| HsonError::serde_at("expected integer", span))
            .and_then(|v| {
                visitor
                    .visit_i64(v)
                    .map_err(|err: HsonError| err.with_span(span))
            })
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
        let span = self.span;
        self.as_u64()
            .ok_or_else(|| HsonError::serde_at("expected unsigned integer", span))
            .and_then(|v| {
                visitor
                    .visit_u64(v)
                    .map_err(|err: HsonError| err.with_span(span))
            })
    }

    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_f64(v)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.span;
        self.as_f64()
            .ok_or_else(|| HsonError::serde_at("expected number", span))
            .and_then(|v| {
                visitor
                    .visit_f64(v)
                    .map_err(|err: HsonError| err.with_span(span))
            })
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.span;
        if let SpannedHsonKind::String { value, .. } = &self.kind {
            let mut chars = value.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                return visitor
                    .visit_char(ch)
                    .map_err(|err: HsonError| err.with_span(span));
            }
        }
        Err(HsonError::serde_at("expected one-character string", span))
    }

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_string(v)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.span;
        match &self.kind {
            SpannedHsonKind::String { value, .. } => visitor
                .visit_str(value.as_str())
                .map_err(|err: HsonError| err.with_span(span)),
            SpannedHsonKind::Symbol(sym) => Err(HsonError::serde_at(
                format!("expected string, found enum `.{}`", sym.variant),
                span,
            )),
            _ => Err(HsonError::serde_at("expected string", span)),
        }
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.deserialize_byte_buf(v)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.span;
        match &self.kind {
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => seq
                .elements
                .iter()
                .map(|el| {
                    el.value
                        .as_u64()
                        .and_then(|v| u8::try_from(v).ok())
                        .ok_or_else(|| HsonError::serde_at("expected byte array", el.value_span))
                })
                .collect::<Result<Vec<_>, _>>()
                .and_then(|v| {
                    visitor
                        .visit_byte_buf(v)
                        .map_err(|err: HsonError| err.with_span(span))
                }),
            _ => Err(HsonError::serde_at("expected byte array", span)),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.span;
        match self.kind {
            SpannedHsonKind::Null => visitor
                .visit_unit()
                .map_err(|err: HsonError| err.with_span(span)),
            _ => Err(HsonError::serde_at("expected null", span)),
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
        let span = self.span;
        match &self.kind {
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => visitor
                .visit_seq(&mut SpannedSeqAccess(seq.elements.iter()))
                .map_err(|err| err.with_span(span)),
            _ => Err(HsonError::serde_at("expected tuple", span)),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.span;
        match &self.kind {
            SpannedHsonKind::List(seq) | SpannedHsonKind::Tuple(seq) => {
                if seq.elements.len() != len {
                    return Err(HsonError::serde_at(
                        format!(
                            "expected tuple of length {len}, found {}",
                            seq.elements.len()
                        ),
                        span,
                    ));
                }
                let mut access = SpannedSeqAccess(seq.elements.iter());
                let out = visitor
                    .visit_seq(&mut access)
                    .map_err(|err| err.with_span(span))?;
                if access.0.len() != 0 {
                    return Err(HsonError::serde_at(
                        format!("expected tuple of length {len}, found surplus elements"),
                        span,
                    ));
                }
                Ok(out)
            }
            _ => Err(HsonError::serde_at("expected tuple", span)),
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
        let span = self.span;
        match &self.kind {
            SpannedHsonKind::Map(map) => visitor
                .visit_map(&mut SpannedMapAccess {
                    entries: map.entries.values(),
                    value: None,
                })
                .map_err(|err| err.with_span(span)),
            _ => Err(HsonError::serde_at("expected map", span)),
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
        let span = self.span;
        match &self.kind {
            SpannedHsonKind::String { value, .. } => visitor
                .visit_str(value.as_str())
                .map_err(|err: HsonError| err.with_span(span)),
            SpannedHsonKind::Symbol(sym) if sym.payload.is_none() => visitor
                .visit_str(sym.variant.as_str())
                .map_err(|err: HsonError| err.with_span(span)),
            SpannedHsonKind::Symbol(_) => Err(HsonError::serde_at(
                "expected identifier, found enum with payload",
                span,
            )),
            _ => Err(HsonError::serde_at("expected string or enum identifier", span)),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }
}

/// Backward-compatible non-destructive delegation for callers passing `&mut SpannedHsonValue`.
impl<'de> de::Deserializer<'de> for &mut SpannedHsonValue {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_any(visitor)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_bool(visitor)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_i8(visitor)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_i16(visitor)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_i32(visitor)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_i64(visitor)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_u8(visitor)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_u16(visitor)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_u32(visitor)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_u64(visitor)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_f32(visitor)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_f64(visitor)
    }
    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_char(visitor)
    }
    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_str(visitor)
    }
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_string(visitor)
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_bytes(visitor)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_byte_buf(visitor)
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_option(visitor)
    }
    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_unit(visitor)
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_unit_struct(name, visitor)
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_newtype_struct(name, visitor)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_seq(visitor)
    }
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_tuple(len, visitor)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_tuple_struct(name, len, visitor)
    }
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_map(visitor)
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_struct(name, fields, visitor)
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_enum(name, variants, visitor)
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_identifier(visitor)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        (&*self).deserialize_ignored_any(visitor)
    }
}

struct SpannedSeqAccess<'a>(std::slice::Iter<'a, SpannedHsonElement>);

impl<'de> SeqAccess<'de> for SpannedSeqAccess<'_> {
    type Error = HsonError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.0.next() {
            Some(element) => {
                let child_span = element.value.span;
                seed.deserialize(&element.value)
                    .map(Some)
                    .map_err(|err| err.with_span(child_span))
            }
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct SpannedMapAccess<'a> {
    entries: indexmap::map::Values<'a, String, SpannedHsonEntry>,
    value: Option<&'a SpannedHsonValue>,
}

impl<'de> MapAccess<'de> for SpannedMapAccess<'_> {
    type Error = HsonError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.entries.next() {
            Some(entry) => {
                let key = entry.key.as_str();
                let key_span = entry.key_span;
                self.value = Some(&entry.value);
                seed.deserialize(SpannedMapKeyDeserializer {
                    key,
                    span: key_span,
                })
                .map(Some)
                .map_err(|err| err.with_span(key_span))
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
        let child_span = value.span;
        seed.deserialize(value)
            .map_err(|err| err.with_span(child_span))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

struct SpannedMapKeyDeserializer<'a> {
    key: &'a str,
    span: Span,
}

impl<'de> de::Deserializer<'de> for SpannedMapKeyDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.key)
            .map_err(|e: HsonError| e.with_span(self.span))
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.key)
            .map_err(|e: HsonError| e.with_span(self.span))
    }

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.key)
            .map_err(|e: HsonError| e.with_span(self.span))
    }

    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        v.visit_str(self.key)
            .map_err(|e: HsonError| e.with_span(self.span))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        match self.key {
            "true" => v
                .visit_bool(true)
                .map_err(|e: HsonError| e.with_span(self.span)),
            "false" => v
                .visit_bool(false)
                .map_err(|e: HsonError| e.with_span(self.span)),
            _ => Err(HsonError::serde_at(
                format!("invalid boolean map key `{}`", self.key),
                self.span,
            )),
        }
    }

    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_i8(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_i16(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_i32(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_i64(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_u8(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_u16(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_u32(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        self.key
            .parse()
            .map_err(|error: std::num::ParseIntError| {
                HsonError::serde_at(error.to_string(), self.span)
            })
            .and_then(|n| {
                v.visit_u64(n)
                    .map_err(|e: HsonError| e.with_span(self.span))
            })
    }

    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Self::Error> {
        let mut chars = self.key.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            v.visit_char(ch)
                .map_err(|e: HsonError| e.with_span(self.span))
        } else {
            Err(HsonError::serde_at(
                "expected one-character string map key",
                self.span,
            ))
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Self::Error> {
        let span = self.span;
        v.visit_enum(self.key.into_deserializer())
            .map_err(|e: HsonError| e.with_span(span))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        v: V,
    ) -> Result<V::Value, Self::Error> {
        let span = self.span;
        v.visit_newtype_struct(self).map_err(|e| e.with_span(span))
    }

    serde::forward_to_deserialize_any! {
        f32 f64 bytes byte_buf option unit unit_struct
        seq tuple tuple_struct map struct ignored_any
    }
}

struct SingleEntryValueMapAccess<'a> {
    key: Option<(&'a str, Span)>,
    value: Option<&'a SpannedHsonValue>,
}

impl<'de> MapAccess<'de> for SingleEntryValueMapAccess<'_> {
    type Error = HsonError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.key.take() {
            Some((key, span)) => seed
                .deserialize(SpannedMapKeyDeserializer { key, span })
                .map(Some)
                .map_err(|err| err.with_span(span)),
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
        let child_span = value.span;
        seed.deserialize(value)
            .map_err(|err| err.with_span(child_span))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.key.is_some()))
    }
}

struct SingleEntrySeqMapAccess<'a> {
    key: Option<(&'a str, Span)>,
    seq: Option<&'a SpannedHsonSeq>,
}

impl<'de> MapAccess<'de> for SingleEntrySeqMapAccess<'_> {
    type Error = HsonError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.key.take() {
            Some((key, span)) => seed
                .deserialize(SpannedMapKeyDeserializer { key, span })
                .map(Some)
                .map_err(|err| err.with_span(span)),
            None => Ok(None),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let seq = self
            .seq
            .take()
            .ok_or_else(|| HsonError::new("map value requested before key"))?;
        let child_span = seq.span;
        seed.deserialize(SpannedSeqDeserializer(seq))
            .map_err(|err| err.with_span(child_span))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.key.is_some()))
    }
}

struct SpannedSeqDeserializer<'a>(&'a SpannedHsonSeq);

impl<'de> de::Deserializer<'de> for SpannedSeqDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.0.span;
        visitor
            .visit_seq(&mut SpannedSeqAccess(self.0.elements.iter()))
            .map_err(|err| err.with_span(span))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.0.span;
        visitor
            .visit_newtype_struct(self)
            .map_err(|err| err.with_span(span))
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let _depth = deserialization_budget::enter()?;
        let span = self.0.span;
        if self.0.elements.len() != len {
            return Err(HsonError::serde_at(
                format!(
                    "expected tuple of length {len}, found {}",
                    self.0.elements.len()
                ),
                span,
            ));
        }
        let mut access = SpannedSeqAccess(self.0.elements.iter());
        let out = visitor
            .visit_seq(&mut access)
            .map_err(|err| err.with_span(span))?;
        if access.0.len() != 0 {
            return Err(HsonError::serde_at(
                format!("expected tuple of length {len}, found surplus elements"),
                span,
            ));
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

enum SpannedEnumPayload<'a> {
    Unit,
    MapValue(&'a SpannedHsonValue),
    SingleConstructor(&'a SpannedHsonValue),
    TupleConstructor(&'a SpannedHsonSeq),
}

struct SpannedEnumAccess<'a> {
    variant: &'a str,
    variant_span: Span,
    enum_span: Span,
    payload: SpannedEnumPayload<'a>,
}

impl<'de, 'a> EnumAccess<'de> for SpannedEnumAccess<'a> {
    type Error = HsonError;
    type Variant = SpannedVariantAccess<'a>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let variant = seed.deserialize(SpannedMapKeyDeserializer {
            key: self.variant,
            span: self.variant_span,
        })?;
        Ok((
            variant,
            SpannedVariantAccess {
                enum_span: self.enum_span,
                payload: self.payload,
            },
        ))
    }
}

struct SpannedVariantAccess<'a> {
    enum_span: Span,
    payload: SpannedEnumPayload<'a>,
}

impl<'de> VariantAccess<'de> for SpannedVariantAccess<'_> {
    type Error = HsonError;

    fn unit_variant(self) -> Result<(), Self::Error> {
        match self.payload {
            SpannedEnumPayload::Unit => Ok(()),
            SpannedEnumPayload::MapValue(value) if matches!(value.kind, SpannedHsonKind::Null) => {
                Ok(())
            }
            SpannedEnumPayload::MapValue(value) | SpannedEnumPayload::SingleConstructor(value) => {
                Err(HsonError::serde_at("expected unit variant", value.span))
            }
            SpannedEnumPayload::TupleConstructor(seq) => {
                Err(HsonError::serde_at("expected unit variant", seq.span))
            }
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        match self.payload {
            SpannedEnumPayload::MapValue(value) | SpannedEnumPayload::SingleConstructor(value) => {
                let child_span = value.span;
                seed.deserialize(value)
                    .map_err(|err| err.with_span(child_span))
            }
            SpannedEnumPayload::TupleConstructor(seq) => {
                let child_span = seq.span;
                seed.deserialize(SpannedSeqDeserializer(seq))
                    .map_err(|err| err.with_span(child_span))
            }
            SpannedEnumPayload::Unit => {
                Err(HsonError::serde_at("expected enum value", self.enum_span))
            }
        }
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.payload {
            SpannedEnumPayload::MapValue(value) => value.deserialize_tuple(len, visitor),
            SpannedEnumPayload::SingleConstructor(value) => {
                if len == 1 {
                    let span = value.span;
                    let mut access = SingleSpannedSeqAccess(Some(value));
                    let out = visitor
                        .visit_seq(&mut access)
                        .map_err(|err| err.with_span(span))?;
                    if access.0.is_some() {
                        return Err(HsonError::serde_at(
                            "expected 1 tuple variant argument",
                            span,
                        ));
                    }
                    Ok(out)
                } else {
                    value.deserialize_tuple(len, visitor)
                }
            }
            SpannedEnumPayload::TupleConstructor(seq) => {
                let span = seq.span;
                if seq.elements.len() != len {
                    return Err(HsonError::serde_at(
                        format!(
                            "expected {len} tuple variant arguments, found {}",
                            seq.elements.len()
                        ),
                        span,
                    ));
                }
                let mut access = SpannedSeqAccess(seq.elements.iter());
                let out = visitor
                    .visit_seq(&mut access)
                    .map_err(|err| err.with_span(span))?;
                if access.0.len() != 0 {
                    return Err(HsonError::serde_at(
                        format!("expected {len} tuple variant arguments, found surplus elements"),
                        span,
                    ));
                }
                Ok(out)
            }
            SpannedEnumPayload::Unit => {
                Err(HsonError::serde_at("expected enum tuple", self.enum_span))
            }
        }
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.payload {
            SpannedEnumPayload::MapValue(value) | SpannedEnumPayload::SingleConstructor(value) => {
                value.deserialize_map(visitor)
            }
            SpannedEnumPayload::TupleConstructor(seq) => {
                Err(HsonError::serde_at("expected enum map", seq.span))
            }
            SpannedEnumPayload::Unit => {
                Err(HsonError::serde_at("expected enum map", self.enum_span))
            }
        }
    }
}

struct SingleSpannedSeqAccess<'a>(Option<&'a SpannedHsonValue>);

impl<'de> SeqAccess<'de> for SingleSpannedSeqAccess<'_> {
    type Error = HsonError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        match self.0.take() {
            Some(value) => {
                let child_span = value.span;
                seed.deserialize(value)
                    .map(Some)
                    .map_err(|err| err.with_span(child_span))
            }
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.0.is_some()))
    }
}

/// Lossless deserializer for `HsonValue::deserialize` that preserves `SpannedHsonKind::Symbol`
/// (including qualifier and payload arity) via the private `HSON_ENUM_TOKEN` protocol (P1-06).
struct NativeSpannedValueDeserializer<'a>(&'a SpannedHsonValue);

impl<'de> de::Deserializer<'de> for NativeSpannedValueDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if let SpannedHsonKind::Symbol(sym) = &self.0.kind {
            let _depth = deserialization_budget::enter()?;
            return visitor
                .visit_enum(NativeSpannedEnumAccess {
                    sym,
                    span: self.0.span,
                })
                .map_err(|err| err.with_span(self.0.span));
        }
        self.0.deserialize_any(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct NativeSpannedEnumAccess<'a> {
    sym: &'a SpannedHsonSymbol,
    span: Span,
}

impl<'de, 'a> EnumAccess<'de> for NativeSpannedEnumAccess<'a> {
    type Error = HsonError;
    type Variant = NativeSpannedEnumVariant<'a>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        Ok((
            seed.deserialize(HSON_ENUM_TOKEN.into_deserializer())?,
            NativeSpannedEnumVariant {
                sym: self.sym,
                span: self.span,
            },
        ))
    }
}

struct NativeSpannedEnumVariant<'a> {
    sym: &'a SpannedHsonSymbol,
    span: Span,
}

impl<'de> VariantAccess<'de> for NativeSpannedEnumVariant<'_> {
    type Error = HsonError;

    fn unit_variant(self) -> Result<(), Self::Error> {
        Err(HsonError::serde_at(
            "expected native HSON enum payload",
            self.span,
        ))
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        seed.deserialize(NativeSpannedEnumTupleDeserializer {
            sym: self.sym,
            span: self.span,
        })
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, Self::Error> {
        Err(HsonError::serde_at(
            "expected native HSON enum payload",
            self.span,
        ))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        Err(HsonError::serde_at(
            "expected native HSON enum payload",
            self.span,
        ))
    }
}

struct NativeSpannedEnumTupleDeserializer<'a> {
    sym: &'a SpannedHsonSymbol,
    span: Span,
}

impl<'de> de::Deserializer<'de> for NativeSpannedEnumTupleDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor
            .visit_seq(NativeSpannedEnumTupleAccess {
                step: 0,
                sym: self.sym,
            })
            .map_err(|err| err.with_span(self.span))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct NativeSpannedEnumTupleAccess<'a> {
    step: u8,
    sym: &'a SpannedHsonSymbol,
}

impl<'de> SeqAccess<'de> for NativeSpannedEnumTupleAccess<'_> {
    type Error = HsonError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        let step = self.step;
        self.step += 1;
        match step {
            0 => seed
                .deserialize(OptionalStrDeserializer(self.sym.qualifier.as_deref()))
                .map(Some),
            1 => seed
                .deserialize(SpannedMapKeyDeserializer {
                    key: self.sym.variant.as_str(),
                    span: self.sym.variant_span,
                })
                .map(Some),
            2 => match &self.sym.payload {
                Some(seq) => seed
                    .deserialize(NativeSpannedPayloadSeqDeserializer(seq))
                    .map(Some),
                None => seed.deserialize(EmptySeqDeserializer).map(Some),
            },
            _ => Ok(None),
        }
    }
}

struct OptionalStrDeserializer<'a>(Option<&'a str>);

impl<'de> de::Deserializer<'de> for OptionalStrDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.0 {
            Some(s) => visitor.visit_str(s),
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

/// Visits `SpannedHsonSymbol::payload` without a duplicate depth charge (the enclosing
/// `NativeSpannedValueDeserializer` already entered one scope for the enum).
struct NativeSpannedPayloadSeqDeserializer<'a>(&'a SpannedHsonSeq);

impl<'de> de::Deserializer<'de> for NativeSpannedPayloadSeqDeserializer<'_> {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let span = self.0.span;
        visitor
            .visit_seq(&mut SpannedSeqAccess(self.0.elements.iter()))
            .map_err(|err| err.with_span(span))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct EmptySeqDeserializer;

impl<'de> de::Deserializer<'de> for EmptySeqDeserializer {
    type Error = HsonError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_seq(EmptySeqAccess)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct
        enum identifier ignored_any
    }
}

struct EmptySeqAccess;

impl<'de> SeqAccess<'de> for EmptySeqAccess {
    type Error = HsonError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        _: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        Ok(None)
    }
}
