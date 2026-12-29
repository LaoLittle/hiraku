//! Binary Hiraku Script Object Notation, sharing HSON's data model and serde.
//!
//! Framing: `BHSON\0`, followed by a little-endian `u16` format version (`1` or
//! `2`), then one tagged value. Integers, lengths, and element counts use
//! canonical unsigned LEB128. Map keys are untagged length-prefixed unique
//! UTF-8 strings, preserving insertion order. Arrays represent both serde lists
//! and tuples, just as in HSON. No executable code or platform addresses occur
//! in the wire format. Trailing bytes, unknown versions/tags, non-finite floats,
//! duplicate map keys, and non-canonical encodings are errors.
//!
//! - **Version 1 (`VERSION = 1`)**: tags `0=null`, `1=false`, `2=true`,
//!   `3=zigzag i64`, `4=u64`, `5=f64 LE`, `6=UTF-8 string`, `7=array`, `8=map`.
//!   Tag `9` is disallowed under Version 1 and rejected by the decoder.
//! - **Version 2 (`VERSION_V2 = 2`)**: extends Version 1 with tag `9=enum`
//!   (`has_type_name: 0|1`, optional `type_name` string, `variant` string,
//!   payload count, payload values).
//! - **Automatic version selection & compatibility**: encoders emit Version 1
//!   for all documents that use only tags `0..=8` (preserving wire compatibility
//!   with legacy Version 1 readers), and automatically select Version 2 whenever
//!   a document contains any `HsonValue::Enum` (tag `9`). Current decoders accept
//!   both Version 1 and Version 2; legacy Version 1 readers reject Version 2
//!   documents at the version check.
use crate::hson::{self, HsonMap, HsonValue};
use serde::{Serialize, de::DeserializeOwned};
use std::fmt;

pub const MAGIC: &[u8; 6] = b"BHSON\0";
pub const VERSION: u16 = 1;
pub const VERSION_V2: u16 = 2;
const HEADER_LEN: usize = 8;

/// Budgets are checked before allocating from untrusted length/count fields.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_values: usize,
}

/// Hard ceiling on configurable BHSON nesting depth so decoded [`HsonValue`] trees
/// remain stack-safe to destroy even when callers pass larger custom limits.
pub const MAX_SAFE_DEPTH: usize = crate::limits::MAX_WIRE_DEPTH;

impl Limits {
    pub const DEFAULT: Self = Self {
        max_bytes: 256 * 1024 * 1024,
        max_depth: crate::limits::MAX_WIRE_DEPTH,
        max_values: crate::limits::MAX_GRAPH_VALUES,
    };

    fn effective_max_depth(self) -> usize {
        self.max_depth.min(MAX_SAFE_DEPTH)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BhsonError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for BhsonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "BHSON at byte {}: {}", self.offset, self.message)
    }
}
impl std::error::Error for BhsonError {}

fn error(offset: usize, message: impl Into<String>) -> BhsonError {
    BhsonError {
        offset,
        message: message.into(),
    }
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, BhsonError> {
    to_vec_with_limits(value, Limits::default())
}

pub fn to_vec_with_limits<T: Serialize + ?Sized>(
    value: &T,
    limits: Limits,
) -> Result<Vec<u8>, BhsonError> {
    let effective_limits = Limits {
        max_depth: limits.effective_max_depth(),
        ..limits
    };
    let value = hson::to_value_bounded(
        value,
        effective_limits.max_bytes,
        effective_limits.max_depth,
        effective_limits.max_values,
    )
    .map_err(|cause| error(0, cause.to_string()))?;
    encode_with_limits(&value, effective_limits)
}

pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, BhsonError> {
    from_slice_with_limits(bytes, Limits::default())
}

pub fn from_slice_with_limits<T: DeserializeOwned>(
    bytes: &[u8],
    limits: Limits,
) -> Result<T, BhsonError> {
    hson::from_value(parse_with_limits(bytes, limits)?)
        .map_err(|cause| error(HEADER_LEN, cause.to_string()))
}

pub fn encode(value: &HsonValue) -> Result<Vec<u8>, BhsonError> {
    encode_with_limits(value, Limits::default())
}

pub fn encode_with_limits(value: &HsonValue, limits: Limits) -> Result<Vec<u8>, BhsonError> {
    let limits = Limits {
        max_depth: limits.effective_max_depth(),
        ..limits
    };
    let mut encoder = Encoder {
        bytes: Vec::new(),
        limits,
        values: 0,
        uses_v2: false,
    };
    encoder.put(MAGIC)?;
    encoder.put(&VERSION.to_le_bytes())?;
    encoder.value(value, 0)?;
    if encoder.uses_v2 {
        encoder.bytes[MAGIC.len()..HEADER_LEN].copy_from_slice(&VERSION_V2.to_le_bytes());
    }
    Ok(encoder.bytes)
}

pub fn parse(bytes: &[u8]) -> Result<HsonValue, BhsonError> {
    parse_with_limits(bytes, Limits::default())
}

pub fn parse_with_limits(bytes: &[u8], limits: Limits) -> Result<HsonValue, BhsonError> {
    let limits = Limits {
        max_depth: limits.effective_max_depth(),
        ..limits
    };
    if bytes.len() > limits.max_bytes {
        return Err(error(0, "document exceeds byte budget"));
    }
    let mut decoder = Decoder {
        bytes,
        offset: 0,
        limits,
        values: 0,
        version: VERSION,
    };
    if decoder.take(MAGIC.len())? != MAGIC {
        return Err(error(0, "incorrect magic"));
    }
    let version_bytes = decoder.take(2)?;
    let version = u16::from_le_bytes([version_bytes[0], version_bytes[1]]);
    if version != VERSION && version != VERSION_V2 {
        return Err(error(MAGIC.len(), "unsupported format version"));
    }
    decoder.version = version;
    let value = decoder.value(0)?;
    if decoder.offset != bytes.len() {
        return Err(error(decoder.offset, "trailing data"));
    }
    Ok(value)
}

struct Encoder {
    bytes: Vec<u8>,
    limits: Limits,
    values: usize,
    uses_v2: bool,
}
impl Encoder {
    fn put(&mut self, bytes: &[u8]) -> Result<(), BhsonError> {
        if bytes.len() > self.limits.max_bytes.saturating_sub(self.bytes.len()) {
            return Err(error(self.bytes.len(), "document exceeds byte budget"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn uint(&mut self, mut value: u64) -> Result<(), BhsonError> {
        while value >= 128 {
            self.put(&[(value as u8 & 127) | 128])?;
            value >>= 7;
        }
        self.put(&[value as u8])
    }
    fn string(&mut self, value: &str) -> Result<(), BhsonError> {
        self.uint(value.len() as u64)?;
        self.put(value.as_bytes())
    }
    fn value(&mut self, value: &HsonValue, depth: usize) -> Result<(), BhsonError> {
        enum Frame<'a> {
            Array(std::slice::Iter<'a, HsonValue>, usize),
            Map(indexmap::map::Iter<'a, String, HsonValue>, usize),
        }
        let mut frames = Vec::new();
        let mut next: Option<(Option<&str>, &HsonValue, usize)> = Some((None, value, depth));
        loop {
            if let Some((key, value, depth)) = next.take() {
                if let Some(key) = key {
                    self.string(key)?;
                }
                if depth > self.limits.max_depth {
                    return Err(error(self.bytes.len(), "nesting exceeds depth budget"));
                }
                if self.values >= self.limits.max_values {
                    return Err(error(self.bytes.len(), "document exceeds value budget"));
                }
                self.values += 1;
                match value {
                    HsonValue::Null => self.put(&[0])?,
                    HsonValue::Bool(false) => self.put(&[1])?,
                    HsonValue::Bool(true) => self.put(&[2])?,
                    HsonValue::Integer(value) => {
                        self.put(&[3])?;
                        self.uint(((*value as u64) << 1) ^ ((*value >> 63) as u64))?;
                    }
                    HsonValue::Unsigned(value) => {
                        self.put(&[4])?;
                        self.uint(*value)?;
                    }
                    HsonValue::Float(value) => {
                        if !value.is_finite() {
                            return Err(error(self.bytes.len(), "non-finite float"));
                        }
                        self.put(&[5])?;
                        self.put(&value.to_le_bytes())?;
                    }
                    HsonValue::String(value) => {
                        self.put(&[6])?;
                        self.string(value)?;
                    }
                    HsonValue::Enum {
                        type_name,
                        variant,
                        payload,
                    } => {
                        self.uses_v2 = true;
                        self.put(&[9])?;
                        if let Some(ty) = type_name {
                            self.put(&[1])?;
                            self.string(ty)?;
                        } else {
                            self.put(&[0])?;
                        }
                        self.string(variant)?;
                        self.uint(payload.len() as u64)?;
                        if !payload.is_empty() {
                            frames.push(Frame::Array(payload.iter(), depth + 1));
                        }
                    }
                    HsonValue::Array(values) => {
                        self.put(&[7])?;
                        self.uint(values.len() as u64)?;
                        if !values.is_empty() {
                            frames.push(Frame::Array(values.iter(), depth + 1));
                        }
                    }
                    HsonValue::Map(values) => {
                        self.put(&[8])?;
                        self.uint(values.len() as u64)?;
                        if !values.is_empty() {
                            frames.push(Frame::Map(values.iter(), depth + 1));
                        }
                    }
                }
            }
            loop {
                let Some(frame) = frames.last_mut() else {
                    return Ok(());
                };
                next = match frame {
                    Frame::Array(values, depth) => values.next().map(|value| (None, value, *depth)),
                    Frame::Map(values, depth) => values
                        .next()
                        .map(|(key, value)| (Some(key.as_str()), value, *depth)),
                };
                if next.is_some() {
                    break;
                }
                frames.pop();
            }
        }
    }
}

struct Decoder<'a> {
    bytes: &'a [u8],
    offset: usize,
    limits: Limits,
    values: usize,
    version: u16,
}
impl<'a> Decoder<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], BhsonError> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| error(self.offset, "length overflow"))?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| error(self.offset, "truncated input"))?;
        self.offset = end;
        Ok(slice)
    }
    fn uint(&mut self) -> Result<u64, BhsonError> {
        let start = self.offset;
        let mut value = 0;
        for index in 0..10 {
            let byte = self.take(1)?[0];
            if index == 9 && byte > 1 {
                return Err(error(start, "integer overflow"));
            }
            value |= u64::from(byte & 127) << (index * 7);
            if byte & 128 == 0 {
                if index > 0 && byte == 0 {
                    return Err(error(start, "non-canonical integer"));
                }
                return Ok(value);
            }
        }
        Err(error(start, "integer overflow"))
    }
    fn length(&mut self) -> Result<usize, BhsonError> {
        let value = self.uint()?;
        usize::try_from(value).map_err(|_| error(self.offset, "length exceeds platform capacity"))
    }
    fn string(&mut self) -> Result<String, BhsonError> {
        let length = self.length()?;
        let start = self.offset;
        let bytes = self.take(length)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| error(start, "invalid UTF-8"))
    }
    fn count(&mut self, minimum_bytes: usize) -> Result<usize, BhsonError> {
        let count = self.length()?;
        if count > self.limits.max_values.saturating_sub(self.values) {
            return Err(error(self.offset, "document exceeds value budget"));
        }
        if count > (self.bytes.len() - self.offset) / minimum_bytes {
            return Err(error(self.offset, "truncated collection"));
        }
        Ok(count)
    }
    fn value(&mut self, depth: usize) -> Result<HsonValue, BhsonError> {
        enum Frame {
            Array {
                remaining: usize,
                values: Vec<HsonValue>,
            },
            Map {
                remaining: usize,
                values: HsonMap,
                key: String,
            },
            Enum {
                type_name: Option<String>,
                variant: String,
                remaining: usize,
                payload: Vec<HsonValue>,
            },
        }
        let mut frames = Vec::new();
        'read: loop {
            let current_depth = depth
                .checked_add(frames.len())
                .ok_or_else(|| error(self.offset, "nesting exceeds depth budget"))?;
            if current_depth > self.limits.max_depth {
                return Err(error(self.offset, "nesting exceeds depth budget"));
            }
            if self.values >= self.limits.max_values {
                return Err(error(self.offset, "document exceeds value budget"));
            }
            self.values += 1;
            let tag_offset = self.offset;
            let mut value = match self.take(1)?[0] {
                0 => HsonValue::Null,
                1 => HsonValue::Bool(false),
                2 => HsonValue::Bool(true),
                3 => {
                    let bits = self.uint()?;
                    HsonValue::Integer(((bits >> 1) as i64) ^ -((bits & 1) as i64))
                }
                4 => HsonValue::Unsigned(self.uint()?),
                5 => {
                    let mut bits = [0; 8];
                    bits.copy_from_slice(self.take(8)?);
                    let value = f64::from_le_bytes(bits);
                    if !value.is_finite() {
                        return Err(error(tag_offset, "non-finite float"));
                    }
                    HsonValue::Float(value)
                }
                6 => HsonValue::String(self.string()?),
                7 => {
                    let count = self.count(1)?;
                    if count != 0 {
                        frames.push(Frame::Array {
                            remaining: count,
                            values: Vec::new(),
                        });
                        continue;
                    }
                    HsonValue::Array(Vec::new())
                }
                8 => {
                    let count = self.count(2)?;
                    if count != 0 {
                        let key = self.string()?;
                        frames.push(Frame::Map {
                            remaining: count,
                            values: HsonMap::new(),
                            key,
                        });
                        continue;
                    }
                    HsonValue::Map(HsonMap::new())
                }
                9 if self.version >= VERSION_V2 => {
                    let flags_offset = self.offset;
                    let flags = self.take(1)?[0];
                    let type_name = match flags {
                        0 => None,
                        1 => Some(self.string()?),
                        _ => return Err(error(flags_offset, "invalid enum flags")),
                    };
                    let variant = self.string()?;
                    let count = self.count(1)?;
                    if count != 0 {
                        frames.push(Frame::Enum {
                            type_name,
                            variant,
                            remaining: count,
                            payload: Vec::new(),
                        });
                        continue;
                    }
                    HsonValue::Enum {
                        type_name,
                        variant,
                        payload: Vec::new(),
                    }
                }
                _ => return Err(error(tag_offset, "unknown value tag")),
            };
            loop {
                let Some(frame) = frames.last_mut() else {
                    return Ok(value);
                };
                let complete = match frame {
                    Frame::Array { remaining, values } => {
                        values.push(value);
                        *remaining -= 1;
                        *remaining == 0
                    }
                    Frame::Map {
                        remaining,
                        values,
                        key,
                    } => {
                        values.insert(std::mem::take(key), value);
                        *remaining -= 1;
                        *remaining == 0
                    }
                    Frame::Enum {
                        remaining, payload, ..
                    } => {
                        payload.push(value);
                        *remaining -= 1;
                        *remaining == 0
                    }
                };
                if !complete {
                    if let Some(Frame::Map { values, key, .. }) = frames.last_mut() {
                        let next = self.string()?;
                        if values.contains_key(&next) {
                            return Err(error(self.offset, "map keys must be unique"));
                        }
                        *key = next;
                    }
                    continue 'read;
                }
                value = match frames.pop() {
                    Some(Frame::Array { values, .. }) => HsonValue::Array(values),
                    Some(Frame::Map { values, .. }) => HsonValue::Map(values),
                    Some(Frame::Enum {
                        type_name,
                        variant,
                        payload,
                        ..
                    }) => HsonValue::Enum {
                        type_name,
                        variant,
                        payload,
                    },
                    None => unreachable!("completed decoder frame was just borrowed"),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    fn document(body: &[u8]) -> Vec<u8> {
        [MAGIC.as_slice(), &VERSION.to_le_bytes(), body].concat()
    }

    fn document_v2(body: &[u8]) -> Vec<u8> {
        [MAGIC.as_slice(), &VERSION_V2.to_le_bytes(), body].concat()
    }

    #[test]
    fn wire_format_is_stable_and_preserves_numeric_kinds() {
        assert_eq!(
            encode(&HsonValue::Integer(-1)).expect("encode"),
            document(&[3, 1])
        );
        assert_eq!(
            encode(&HsonValue::String("alice".into())).expect("encode"),
            document(b"\x06\x05alice")
        );
        for value in [
            HsonValue::Null,
            HsonValue::Bool(true),
            HsonValue::Bool(false),
            HsonValue::Integer(i64::MIN),
            HsonValue::Integer(i64::MAX),
            HsonValue::Unsigned(u64::MAX),
            HsonValue::Unsigned(0),
            HsonValue::Float(-0.0),
            HsonValue::Float(f64::MAX),
            HsonValue::String("alice\0λ🦀".into()),
        ] {
            let encoded = encode(&value).expect("encode value");
            let decoded = parse(&encoded).expect("decode value");
            assert_eq!(decoded, value);
            if let (HsonValue::Float(number), HsonValue::Float(original)) = (decoded, value) {
                assert_eq!(number.to_bits(), original.to_bits());
            }
        }
    }

    #[test]
    fn varint_boundaries_roundtrip_without_integer_precision_loss() {
        for shift in 0..64 {
            let boundary = 1_u64 << shift;
            for bits in [
                boundary.saturating_sub(1),
                boundary,
                boundary.saturating_add(1),
            ] {
                for value in [
                    HsonValue::Unsigned(bits),
                    HsonValue::Integer(bits as i64),
                    HsonValue::Integer(!(bits as i64)),
                ] {
                    assert_eq!(
                        parse(&encode(&value).expect("encode integer")).expect("decode integer"),
                        value
                    );
                }
            }
        }
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    enum Mood {
        Happy(u64),
        Sad,
    }
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Alice {
        name: String,
        scores: Vec<i64>,
        mood: Mood,
        optional: Option<String>,
        tuple: (bool, f64),
    }

    #[test]
    fn serde_roundtrip_and_map_order_are_deterministic() {
        let value = Alice {
            name: "alice".into(),
            scores: vec![i64::MIN, 0, i64::MAX],
            mood: Mood::Happy(u64::MAX),
            optional: None,
            tuple: (true, 1.25),
        };
        let bytes = to_vec(&value).expect("serde encode");
        assert_eq!(from_slice::<Alice>(&bytes).expect("serde decode"), value);
        let a: BTreeMap<_, _> = [("bob".to_owned(), 2), ("alice".to_owned(), 1)].into();
        let b: BTreeMap<_, _> = [("alice".to_owned(), 1), ("bob".to_owned(), 2)].into();
        assert_eq!(to_vec(&a).expect("map"), to_vec(&b).expect("map"));
        for end in 0..bytes.len() {
            assert!(
                from_slice::<Alice>(&bytes[..end]).is_err(),
                "truncated at {end}"
            );
        }
    }

    #[test]
    fn default_value_limit_rejects_overflow_and_recovers() {
        let value = HsonValue::Array(vec![HsonValue::Null; 1_048_576]);
        let bytes = encode_with_limits(
            &value,
            Limits {
                max_values: 1_048_577,
                ..Limits::default()
            },
        )
        .expect("explicit larger finite budget");
        assert!(encode(&value).is_err());
        assert!(parse(&bytes).is_err());
        let healthy = HsonValue::Array(vec![HsonValue::Null; 4096]);
        let bytes = encode(&healthy).expect("encode after budget rejection");
        assert_eq!(
            parse(&bytes).expect("decode after budget rejection"),
            healthy
        );
    }

    #[test]
    fn enum_tag_round_trips_and_preserves_bhson_v1_backward_compatibility() {
        // Legacy BHSON v1 blobs (tags 0..=8) decode identically.
        let legacy_blob = document(b"\x06\x04srgb");
        assert_eq!(parse(&legacy_blob).unwrap(), HsonValue::String("srgb".into()));

        // First-class HsonValue::Enum uses BHSON v2 header + tag 9 and round-trips losslessly.
        let unit = HsonValue::unit_enum("srgb");
        let unit_bytes = encode(&unit).expect("encode unit enum");
        assert_eq!(unit_bytes, document_v2(b"\x09\x00\x04srgb\x00"));
        assert_eq!(parse(&unit_bytes).expect("decode unit enum"), unit);

        // Forged v1 header with tag 9 must be rejected (P0-07).
        assert!(parse(&document(b"\x09\x00\x04srgb\x00")).is_err());

        let qualified = HsonValue::qualified_enum("BlendSpace", "linear", vec![]);
        let qual_bytes = encode(&qualified).expect("encode qualified enum");
        assert_eq!(
            qual_bytes,
            document_v2(b"\x09\x01\x0aBlendSpace\x06linear\x00")
        );
        assert_eq!(parse(&qual_bytes).expect("decode qualified enum"), qualified);

        let nested = HsonValue::qualified_enum(
            "Position",
            "rel",
            vec![
                HsonValue::Integer(50),
                HsonValue::Enum {
                    type_name: None,
                    variant: "abs".into(),
                    payload: vec![HsonValue::Float(12.5)],
                },
            ],
        );
        let nested_bytes = encode(&nested).expect("encode nested enum");
        assert_eq!(parse(&nested_bytes).expect("decode nested enum"), nested);

        // Serde deserialization directly from BHSON enum bytes works seamlessly!
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum Dim {
            Srgb,
            Abs(f64),
            Rel(i32, i32),
        }
        assert_eq!(from_slice::<Dim>(&unit_bytes).unwrap(), Dim::Srgb);
        let abs_bytes = encode(&HsonValue::Enum {
            type_name: None,
            variant: "abs".into(),
            payload: vec![HsonValue::Float(100.0)],
        })
        .unwrap();
        assert_eq!(from_slice::<Dim>(&abs_bytes).unwrap(), Dim::Abs(100.0));
        let rel_bytes = encode(&HsonValue::qualified_enum(
            "Dim",
            "rel",
            vec![HsonValue::Integer(10), HsonValue::Integer(20)],
        ))
        .unwrap();
        assert_eq!(from_slice::<Dim>(&rel_bytes).unwrap(), Dim::Rel(10, 20));

        // Invalid enum flags byte (> 1) is rejected cleanly.
        assert!(parse(&document_v2(b"\x09\x02\x01a\x00")).is_err());

        // Budgets apply symmetrically to enum payloads.
        let deep_enum = HsonValue::Enum {
            type_name: None,
            variant: "outer".into(),
            payload: vec![HsonValue::Enum {
                type_name: None,
                variant: "inner".into(),
                payload: vec![HsonValue::Null],
            }],
        };
        let deep_bytes = encode(&deep_enum).unwrap();
        assert!(
            encode_with_limits(
                &deep_enum,
                Limits {
                    max_depth: 1,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            parse_with_limits(
                &deep_bytes,
                Limits {
                    max_depth: 1,
                    ..Limits::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn resource_budgets_apply_symmetrically() {
        let value = HsonValue::Array(vec![HsonValue::Array(vec![HsonValue::Null])]);
        let bytes = encode(&value).expect("nested value");
        for limits in [
            Limits {
                max_depth: 1,
                ..Limits::default()
            },
            Limits {
                max_values: 2,
                ..Limits::default()
            },
            Limits {
                max_bytes: 8,
                ..Limits::default()
            },
        ] {
            assert!(encode_with_limits(&value, limits).is_err());
            assert!(parse_with_limits(&bytes, limits).is_err());
        }
    }

    #[test]
    fn regression_r2_p1_05_bhson_enforces_hard_safe_depth_ceiling() {
        let excessive_depth = MAX_SAFE_DEPTH + 10;
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        for _ in 0..excessive_depth {
            bytes.extend_from_slice(&[7, 1]);
        }
        bytes.push(0);
        let err = parse_with_limits(
            &bytes,
            Limits {
                max_depth: 100_000,
                ..Limits::default()
            },
        )
        .expect_err("configurable max_depth must be capped by MAX_SAFE_DEPTH");
        assert!(err.message.contains("depth budget"), "{err}");
    }
}

#[cfg(test)]
mod budget_tests;
