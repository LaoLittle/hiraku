//! Compact, bounded positional binary serde wire format (`HKBC\0`) for
//! precompiled bytecode bundles.
//!
//! Unlike BHSON (which materializes an `HsonValue` tree and writes ASCII struct
//! field names and enum variant names on every node), this codec encodes
//! structs positionally, enums by `u32` variant index, and integers as canonical
//! LEB128 varints directly to/from a byte buffer while enforcing symmetric byte,
//! depth, and item DoS budgets.

use serde::{
    Serialize,
    de::{
        self, DeserializeOwned, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess,
        Visitor,
    },
    ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    },
};
use std::fmt;

pub(super) const MAGIC: &[u8; 5] = b"HKBC\0";
pub(super) const VERSION: u16 = 1;

/// Symmetric resource budgets enforced during both encoding and decoding.
#[derive(Clone, Copy, Debug)]
pub(super) struct WireLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_items: usize,
}

impl WireLimits {
    fn effective_max_depth(self) -> usize {
        self.max_depth.min(hiraku_script::bhson::MAX_SAFE_DEPTH)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WireError {
    pub offset: usize,
    pub message: String,
}

impl WireError {
    fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HKBC at byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for WireError {}

impl ser::Error for WireError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::new(0, msg.to_string())
    }
}

impl de::Error for WireError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::new(0, msg.to_string())
    }
}

pub(super) fn to_vec_with_limits<T: Serialize + ?Sized>(
    value: &T,
    limits: WireLimits,
) -> Result<Vec<u8>, WireError> {
    let limits = WireLimits {
        max_depth: limits.effective_max_depth(),
        ..limits
    };
    let mut encoder = Encoder {
        bytes: Vec::with_capacity(4096),
        limits,
        items: 0,
        depth: 0,
    };
    encoder.put_bytes(MAGIC)?;
    encoder.put_bytes(&VERSION.to_le_bytes())?;
    value.serialize(&mut encoder)?;
    Ok(encoder.bytes)
}

pub(super) fn from_slice_with_limits<T: DeserializeOwned>(
    bytes: &[u8],
    limits: WireLimits,
) -> Result<T, WireError> {
    let limits = WireLimits {
        max_depth: limits.effective_max_depth(),
        ..limits
    };
    if bytes.len() > limits.max_bytes {
        return Err(WireError::new(0, "document exceeds byte budget"));
    }
    let mut decoder = Decoder {
        bytes,
        offset: 0,
        limits,
        items: 0,
        depth: 0,
    };
    if decoder.take(MAGIC.len())? != MAGIC {
        return Err(WireError::new(0, "incorrect bytecode bundle magic"));
    }
    let version_bytes = decoder.take(2)?;
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    if version != VERSION {
        return Err(WireError::new(
            MAGIC.len(),
            format!("unsupported bytecode wire version v{version}"),
        ));
    }
    let value = T::deserialize(&mut decoder)?;
    if decoder.offset != bytes.len() {
        return Err(WireError::new(decoder.offset, "trailing data"));
    }
    Ok(value)
}

struct Encoder {
    bytes: Vec<u8>,
    limits: WireLimits,
    items: usize,
    depth: usize,
}

impl Encoder {
    fn charge_item(&mut self) -> Result<(), WireError> {
        if self.items >= self.limits.max_items {
            return Err(WireError::new(
                self.bytes.len(),
                "document exceeds item budget",
            ));
        }
        self.items += 1;
        Ok(())
    }

    fn enter_depth(&mut self) -> Result<(), WireError> {
        if self.depth >= self.limits.max_depth {
            return Err(WireError::new(
                self.bytes.len(),
                "nesting exceeds depth budget",
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn put_byte(&mut self, byte: u8) -> Result<(), WireError> {
        if self.bytes.len() >= self.limits.max_bytes {
            return Err(WireError::new(
                self.bytes.len(),
                "document exceeds byte budget",
            ));
        }
        self.bytes.push(byte);
        Ok(())
    }

    fn put_bytes(&mut self, slice: &[u8]) -> Result<(), WireError> {
        if slice.len() > self.limits.max_bytes.saturating_sub(self.bytes.len()) {
            return Err(WireError::new(
                self.bytes.len(),
                "document exceeds byte budget",
            ));
        }
        self.bytes.extend_from_slice(slice);
        Ok(())
    }

    fn put_u64(&mut self, mut value: u64) -> Result<(), WireError> {
        while value >= 128 {
            self.put_byte((value as u8 & 127) | 128)?;
            value >>= 7;
        }
        self.put_byte(value as u8)
    }

    fn put_u128(&mut self, mut value: u128) -> Result<(), WireError> {
        while value >= 128 {
            self.put_byte((value as u8 & 127) | 128)?;
            value >>= 7;
        }
        self.put_byte(value as u8)
    }

    fn put_i64(&mut self, value: i64) -> Result<(), WireError> {
        let zigzag = ((value as u64) << 1) ^ ((value >> 63) as u64);
        self.put_u64(zigzag)
    }

    fn put_i128(&mut self, value: i128) -> Result<(), WireError> {
        let zigzag = ((value as u128) << 1) ^ ((value >> 127) as u128);
        self.put_u128(zigzag)
    }
}

struct CompoundEncoder<'a> {
    enc: &'a mut Encoder,
}

impl SerializeSeq for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl SerializeTuple for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl SerializeTupleStruct for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl SerializeTupleVariant for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl SerializeMap for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), WireError> {
        key.serialize(&mut *self.enc)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl SerializeStruct for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl SerializeStructVariant for CompoundEncoder<'_> {
    type Ok = ();
    type Error = WireError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), WireError> {
        value.serialize(&mut *self.enc)
    }

    fn end(self) -> Result<(), WireError> {
        self.enc.leave_depth();
        Ok(())
    }
}

impl<'a> ser::Serializer for &'a mut Encoder {
    type Ok = ();
    type Error = WireError;
    type SerializeSeq = CompoundEncoder<'a>;
    type SerializeTuple = CompoundEncoder<'a>;
    type SerializeTupleStruct = CompoundEncoder<'a>;
    type SerializeTupleVariant = CompoundEncoder<'a>;
    type SerializeMap = CompoundEncoder<'a>;
    type SerializeStruct = CompoundEncoder<'a>;
    type SerializeStructVariant = CompoundEncoder<'a>;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_bool(self, v: bool) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_byte(u8::from(v))
    }

    fn serialize_i8(self, v: i8) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_byte(v as u8)
    }

    fn serialize_i16(self, v: i16) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_i64(i64::from(v))
    }

    fn serialize_i32(self, v: i32) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_i64(i64::from(v))
    }

    fn serialize_i64(self, v: i64) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_i64(v)
    }

    fn serialize_i128(self, v: i128) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_i128(v)
    }

    fn serialize_u8(self, v: u8) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_byte(v)
    }

    fn serialize_u16(self, v: u16) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(v))
    }

    fn serialize_u32(self, v: u32) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(v))
    }

    fn serialize_u64(self, v: u64) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(v)
    }

    fn serialize_u128(self, v: u128) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u128(v)
    }

    fn serialize_f32(self, v: f32) -> Result<(), WireError> {
        if !v.is_finite() {
            return Err(WireError::new(self.bytes.len(), "non-finite float"));
        }
        self.charge_item()?;
        self.put_bytes(&v.to_le_bytes())
    }

    fn serialize_f64(self, v: f64) -> Result<(), WireError> {
        if !v.is_finite() {
            return Err(WireError::new(self.bytes.len(), "non-finite float"));
        }
        self.charge_item()?;
        self.put_bytes(&v.to_le_bytes())
    }

    fn serialize_char(self, v: char) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(u32::from(v)))
    }

    fn serialize_str(self, v: &str) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(v.len() as u64)?;
        self.put_bytes(v.as_bytes())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(v.len() as u64)?;
        self.put_bytes(v)
    }

    fn serialize_none(self) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_byte(0)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_byte(1)?;
        self.enter_depth()?;
        let res = value.serialize(&mut *self);
        self.leave_depth();
        res
    }

    fn serialize_unit(self) -> Result<(), WireError> {
        self.charge_item()
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), WireError> {
        self.charge_item()
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
    ) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(variant_index))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), WireError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<(), WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(variant_index))?;
        self.enter_depth()?;
        let res = value.serialize(&mut *self);
        self.leave_depth();
        res
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, WireError> {
        let len = len.ok_or_else(|| {
            WireError::new(self.bytes.len(), "sequence length must be known upfront")
        })?;
        self.charge_item()?;
        self.put_u64(len as u64)?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }

    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, WireError> {
        self.charge_item()?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, WireError> {
        self.charge_item()?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(variant_index))?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, WireError> {
        let len = len.ok_or_else(|| {
            WireError::new(self.bytes.len(), "map length must be known upfront")
        })?;
        self.charge_item()?;
        self.put_u64(len as u64)?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, WireError> {
        self.charge_item()?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, WireError> {
        self.charge_item()?;
        self.put_u64(u64::from(variant_index))?;
        self.enter_depth()?;
        Ok(CompoundEncoder { enc: self })
    }
}

struct Decoder<'de> {
    bytes: &'de [u8],
    offset: usize,
    limits: WireLimits,
    items: usize,
    depth: usize,
}

impl<'de> Decoder<'de> {
    fn charge_item(&mut self) -> Result<(), WireError> {
        if self.items >= self.limits.max_items {
            return Err(WireError::new(self.offset, "document exceeds item budget"));
        }
        self.items += 1;
        Ok(())
    }

    fn enter_depth(&mut self) -> Result<(), WireError> {
        if self.depth >= self.limits.max_depth {
            return Err(WireError::new(self.offset, "nesting exceeds depth budget"));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn take(&mut self, count: usize) -> Result<&'de [u8], WireError> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| WireError::new(self.offset, "length overflow"))?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| WireError::new(self.offset, "truncated input"))?;
        self.offset = end;
        Ok(slice)
    }

    fn take_byte(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    fn read_u64(&mut self) -> Result<u64, WireError> {
        let start = self.offset;
        let mut value = 0u64;
        for index in 0..10 {
            let byte = self.take_byte()?;
            if index == 9 && byte > 1 {
                return Err(WireError::new(start, "integer overflow"));
            }
            value |= u64::from(byte & 127) << (index * 7);
            if byte & 128 == 0 {
                if index > 0 && byte == 0 {
                    return Err(WireError::new(start, "non-canonical integer"));
                }
                return Ok(value);
            }
        }
        Err(WireError::new(start, "integer overflow"))
    }

    fn read_u128(&mut self) -> Result<u128, WireError> {
        let start = self.offset;
        let mut value = 0u128;
        for index in 0..19 {
            let byte = self.take_byte()?;
            if index == 18 && byte > 3 {
                return Err(WireError::new(start, "integer overflow"));
            }
            value |= u128::from(byte & 127) << (index * 7);
            if byte & 128 == 0 {
                if index > 0 && byte == 0 {
                    return Err(WireError::new(start, "non-canonical integer"));
                }
                return Ok(value);
            }
        }
        Err(WireError::new(start, "integer overflow"))
    }

    fn read_i64(&mut self) -> Result<i64, WireError> {
        let bits = self.read_u64()?;
        Ok(((bits >> 1) as i64) ^ -((bits & 1) as i64))
    }

    fn read_i128(&mut self) -> Result<i128, WireError> {
        let bits = self.read_u128()?;
        Ok(((bits >> 1) as i128) ^ -((bits & 1) as i128))
    }

    fn read_usize(&mut self) -> Result<usize, WireError> {
        let value = self.read_u64()?;
        usize::try_from(value)
            .map_err(|_| WireError::new(self.offset, "length exceeds platform capacity"))
    }

    fn read_collection_len(&mut self) -> Result<usize, WireError> {
        let len = self.read_usize()?;
        if len > self.limits.max_items.saturating_sub(self.items) {
            return Err(WireError::new(self.offset, "document exceeds item budget"));
        }
        Ok(len)
    }

    fn read_str(&mut self) -> Result<&'de str, WireError> {
        let len = self.read_usize()?;
        let start = self.offset;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).map_err(|_| WireError::new(start, "invalid UTF-8"))
    }
}

struct SeqDecoder<'a, 'de> {
    de: &'a mut Decoder<'de>,
    remaining: usize,
}

impl<'de> SeqAccess<'de> for SeqDecoder<'_, 'de> {
    type Error = WireError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, WireError> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        // Bound pre-allocation hints so untrusted length prefixes cannot force giant upfront Vecs.
        Some(self.remaining.min(4096))
    }
}

struct MapDecoder<'a, 'de> {
    de: &'a mut Decoder<'de>,
    remaining: usize,
}

impl<'de> MapAccess<'de> for MapDecoder<'_, 'de> {
    type Error = WireError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, WireError> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, WireError> {
        seed.deserialize(&mut *self.de)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining.min(4096))
    }
}

struct VariantIndexDeserializer(u32);

impl<'de> de::Deserializer<'de> for VariantIndexDeserializer {
    type Error = WireError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        visitor.visit_u32(self.0)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        visitor.visit_u32(self.0)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        visitor.visit_u32(self.0)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        visitor.visit_u64(u64::from(self.0))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum
        ignored_any
    }
}

struct EnumDecoder<'a, 'de> {
    de: &'a mut Decoder<'de>,
}

impl<'de> EnumAccess<'de> for EnumDecoder<'_, 'de> {
    type Error = WireError;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), WireError> {
        let start = self.de.offset;
        let raw = self.de.read_u64()?;
        let index = u32::try_from(raw)
            .map_err(|_| WireError::new(start, "enum variant index exceeds u32"))?;
        let val = seed.deserialize(VariantIndexDeserializer(index))?;
        Ok((val, self))
    }
}

impl<'de> VariantAccess<'de> for EnumDecoder<'_, 'de> {
    type Error = WireError;

    fn unit_variant(self) -> Result<(), WireError> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, WireError> {
        seed.deserialize(self.de)
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, WireError> {
        visitor.visit_seq(SeqDecoder {
            de: self.de,
            remaining: len,
        })
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, WireError> {
        visitor.visit_seq(SeqDecoder {
            de: self.de,
            remaining: fields.len(),
        })
    }
}

impl<'de> de::Deserializer<'de> for &mut Decoder<'de> {
    type Error = WireError;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, WireError> {
        Err(WireError::new(
            self.offset,
            "HKBC format is positional and does not support deserialize_any",
        ))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        match self.take_byte()? {
            0 => visitor.visit_bool(false),
            1 => visitor.visit_bool(true),
            _ => Err(WireError::new(start, "invalid bool tag")),
        }
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_i8(self.take_byte()? as i8)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let v = i16::try_from(self.read_i64()?)
            .map_err(|_| WireError::new(start, "i16 out of range"))?;
        visitor.visit_i16(v)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let v = i32::try_from(self.read_i64()?)
            .map_err(|_| WireError::new(start, "i32 out of range"))?;
        visitor.visit_i32(v)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_i64(self.read_i64()?)
    }

    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_i128(self.read_i128()?)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_u8(self.take_byte()?)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let v = u16::try_from(self.read_u64()?)
            .map_err(|_| WireError::new(start, "u16 out of range"))?;
        visitor.visit_u16(v)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let v = u32::try_from(self.read_u64()?)
            .map_err(|_| WireError::new(start, "u32 out of range"))?;
        visitor.visit_u32(v)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_u64(self.read_u64()?)
    }

    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_u128(self.read_u128()?)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let mut bits = [0u8; 4];
        bits.copy_from_slice(self.take(4)?);
        let value = f32::from_le_bytes(bits);
        if !value.is_finite() {
            return Err(WireError::new(start, "non-finite float"));
        }
        visitor.visit_f32(value)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let mut bits = [0u8; 8];
        bits.copy_from_slice(self.take(8)?);
        let value = f64::from_le_bytes(bits);
        if !value.is_finite() {
            return Err(WireError::new(start, "non-finite float"));
        }
        visitor.visit_f64(value)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        let raw = u32::try_from(self.read_u64()?)
            .map_err(|_| WireError::new(start, "invalid char scalar"))?;
        let ch = char::from_u32(raw).ok_or_else(|| WireError::new(start, "invalid char scalar"))?;
        visitor.visit_char(ch)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let text = self.read_str()?;
        visitor.visit_borrowed_str(text)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let len = self.read_usize()?;
        let bytes = self.take(len)?;
        visitor.visit_borrowed_bytes(bytes)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let start = self.offset;
        match self.take_byte()? {
            0 => visitor.visit_none(),
            1 => {
                self.enter_depth()?;
                let res = visitor.visit_some(&mut *self);
                self.leave_depth();
                res
            }
            _ => Err(WireError::new(start, "invalid option tag")),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, WireError> {
        self.charge_item()?;
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, WireError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let len = self.read_collection_len()?;
        self.enter_depth()?;
        let res = visitor.visit_seq(SeqDecoder {
            de: self,
            remaining: len,
        });
        self.leave_depth();
        res
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, WireError> {
        self.charge_item()?;
        self.enter_depth()?;
        let res = visitor.visit_seq(SeqDecoder {
            de: self,
            remaining: len,
        });
        self.leave_depth();
        res
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, WireError> {
        self.deserialize_tuple(len, visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, WireError> {
        self.charge_item()?;
        let len = self.read_collection_len()?;
        self.enter_depth()?;
        let res = visitor.visit_map(MapDecoder {
            de: self,
            remaining: len,
        });
        self.leave_depth();
        res
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, WireError> {
        self.deserialize_tuple(fields.len(), visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, WireError> {
        self.charge_item()?;
        self.enter_depth()?;
        let res = visitor.visit_enum(EnumDecoder { de: self });
        self.leave_depth();
        res
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, WireError> {
        Err(WireError::new(
            self.offset,
            "HKBC format does not encode field identifiers",
        ))
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, WireError> {
        Err(WireError::new(
            self.offset,
            "HKBC format does not support skipping unknown fields",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    const TEST_LIMITS: WireLimits = WireLimits {
        max_bytes: 1024 * 1024,
        max_depth: 64,
        max_items: 100_000,
    };

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    enum SampleEnum {
        Unit,
        Newtype(u64),
        Tuple(i64, String),
        Struct { flag: bool, ratio: f64 },
    }

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct SampleDoc {
        a: u8,
        b: i16,
        c: u32,
        d: i64,
        e: u64,
        f: f32,
        g: f64,
        h: Option<String>,
        i: Option<u32>,
        j: Vec<SampleEnum>,
        k: BTreeMap<String, (u32, bool)>,
    }

    #[test]
    fn roundtrip_preserves_all_serde_shapes_and_rejects_truncation() {
        let doc = SampleDoc {
            a: 255,
            b: i16::MIN,
            c: u32::MAX,
            d: i64::MIN,
            e: u64::MAX,
            f: -1.5,
            g: 3.141592653589793,
            h: Some("hello 🌸".into()),
            i: None,
            j: vec![
                SampleEnum::Unit,
                SampleEnum::Newtype(42),
                SampleEnum::Tuple(-999, "tuple".into()),
                SampleEnum::Struct {
                    flag: true,
                    ratio: -0.0,
                },
            ],
            k: BTreeMap::from([("alpha".into(), (1, true)), ("beta".into(), (2, false))]),
        };

        let bytes = to_vec_with_limits(&doc, TEST_LIMITS).expect("encode");
        assert!(bytes.starts_with(MAGIC));
        let decoded: SampleDoc = from_slice_with_limits(&bytes, TEST_LIMITS).expect("decode");
        assert_eq!(decoded, doc);

        // Any truncation must fail cleanly.
        for end in 0..bytes.len() {
            assert!(
                from_slice_with_limits::<SampleDoc>(&bytes[..end], TEST_LIMITS).is_err(),
                "truncated at {end}"
            );
        }

        // Trailing garbage must fail.
        let mut with_trailing = bytes.clone();
        with_trailing.push(0);
        let err = from_slice_with_limits::<SampleDoc>(&with_trailing, TEST_LIMITS).unwrap_err();
        assert!(err.message.contains("trailing data"), "{err}");
    }

    #[test]
    fn enforces_byte_depth_and_item_budgets_and_rejects_malformed_primitives() {
        let items: Vec<u32> = (0..64).collect();
        let bytes = to_vec_with_limits(&items, TEST_LIMITS).expect("encode");

        // Byte budget
        assert!(
            to_vec_with_limits(
                &items,
                WireLimits {
                    max_bytes: 16,
                    ..TEST_LIMITS
                }
            )
            .is_err()
        );
        assert!(
            from_slice_with_limits::<Vec<u32>>(
                &bytes,
                WireLimits {
                    max_bytes: 16,
                    ..TEST_LIMITS
                }
            )
            .is_err()
        );

        // Item budget
        assert!(
            to_vec_with_limits(
                &items,
                WireLimits {
                    max_items: 32,
                    ..TEST_LIMITS
                }
            )
            .is_err()
        );
        assert!(
            from_slice_with_limits::<Vec<u32>>(
                &bytes,
                WireLimits {
                    max_items: 32,
                    ..TEST_LIMITS
                }
            )
            .is_err()
        );

        // Depth budget
        #[derive(Serialize, Deserialize)]
        struct Node(Option<Box<Node>>);
        let mut node = Node(None);
        for _ in 0..10 {
            node = Node(Some(Box::new(node)));
        }
        let deep_bytes = to_vec_with_limits(&node, TEST_LIMITS).expect("encode deep");
        let shallow = WireLimits {
            max_depth: 5,
            ..TEST_LIMITS
        };
        assert!(to_vec_with_limits(&node, shallow).is_err());
        assert!(from_slice_with_limits::<Node>(&deep_bytes, shallow).is_err());

        // Non-finite float rejected on encode and decode
        assert!(to_vec_with_limits(&f64::NAN, TEST_LIMITS).is_err());
        let mut nan_blob = Vec::from(MAGIC.as_slice());
        nan_blob.extend_from_slice(&VERSION.to_le_bytes());
        nan_blob.extend_from_slice(&f64::INFINITY.to_le_bytes());
        assert!(from_slice_with_limits::<f64>(&nan_blob, TEST_LIMITS).is_err());

        // Non-canonical LEB128 rejected
        let mut non_canon = Vec::from(MAGIC.as_slice());
        non_canon.extend_from_slice(&VERSION.to_le_bytes());
        non_canon.extend_from_slice(&[0x80, 0x00]); // overlong zero
        assert!(from_slice_with_limits::<u64>(&non_canon, TEST_LIMITS).is_err());

        // Forged huge sequence length fails without OOM
        let mut forged = Vec::from(MAGIC.as_slice());
        forged.extend_from_slice(&VERSION.to_le_bytes());
        // LEB128 for 1_000_000
        forged.extend_from_slice(&[0xC0, 0x84, 0x3D]);
        assert!(from_slice_with_limits::<Vec<u8>>(&forged, TEST_LIMITS).is_err());
    }
}
