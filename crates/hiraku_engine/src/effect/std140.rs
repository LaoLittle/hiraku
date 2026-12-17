//! Pure WGSL `var<uniform>` (`std140`) encoder for HKS runtime values and HSON values.
//!
//! Layout rules follow WebGPU WGSL §13.4.1 and §13.4.3 (uniform address space layout
//! constraints). The encoded bytes are appended immediately after the engine-managed
//! 16-byte `timing: vec4<f32>` header at `@group(EFFECT_BINDING_GROUP) @binding(7)`.

use hiraku_script::{
    ObjectHeap, ObjectId, Value,
    hson::{HsonMap, HsonValue},
};
use thiserror::Error;

/// Maximum byte length of user-supplied custom uniform parameters (excluding the
/// 16-byte engine-managed `timing: vec4<f32>` header).
pub const MAX_CUSTOM_UNIFORM_BYTES: usize = 16_384;

const MAX_NESTING_DEPTH: usize = 32;

/// Errors produced when encoding an HKS or HSON value into WGSL `var<uniform>` (`std140`) bytes.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub(crate) enum Std140Error {
    #[error("shader uniform value exceeds maximum size ({bytes} > {max} bytes)")]
    TooLarge { bytes: usize, max: usize },
    #[error("shader uniform value exceeds maximum nesting depth ({MAX_NESTING_DEPTH})")]
    TooDeep,
    #[error("shader uniform value contains an unresolved heap object reference")]
    UnresolvedObject,
    #[error("shader uniform value contains an invalid heap object reference ({0:?})")]
    InvalidObject(ObjectId),
    #[error("shader uniform value contains a cyclic object reference")]
    CyclicObject,
    #[error("shader uniform float must be finite (NaN/Inf or f32 overflow is not allowed)")]
    NonFiniteFloat,
    #[error("shader uniform integer {0} is out of i32 range")]
    IntOutOfRange(i64),
    #[error("shader uniform unsigned integer {0} is out of u32 range")]
    UIntOutOfRange(u64),
    #[error("empty {0} is not allowed in shader uniform")]
    EmptyContainer(&'static str),
    #[error(
        "scalar {kind} of length {len} cannot be encoded in WGSL uniform (vectors require 2..=4 numeric elements)"
    )]
    InvalidScalarSequenceLen { kind: &'static str, len: usize },
    #[error("boolean vectors/arrays are not host-shareable in WGSL uniform")]
    BoolVectorOrArray,
    #[error("uniform array element {index} layout mismatch (expected {expected}, got {actual})")]
    MixedArrayLayout {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("scalar elements are not allowed in a WGSL uniform array")]
    ScalarInUniformArray,
    #[error("unsupported type in shader uniform: {0}")]
    UnsupportedType(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VecScalarKind {
    F32,
    I32,
    U32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayoutShape {
    Scalar(VecScalarKind),
    Vec { len: usize, kind: VecScalarKind },
    Struct {
        natural_align: usize,
        natural_size: usize,
    },
    Array { len: usize, elem_stride: usize },
}

impl std::fmt::Display for LayoutShape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Scalar(VecScalarKind::F32) => f.write_str("f32"),
            Self::Scalar(VecScalarKind::I32) => f.write_str("i32"),
            Self::Scalar(VecScalarKind::U32) => f.write_str("u32"),
            Self::Vec { len, kind } => {
                let ty = match kind {
                    VecScalarKind::F32 => "f32",
                    VecScalarKind::I32 => "i32",
                    VecScalarKind::U32 => "u32",
                };
                write!(f, "vec{len}<{ty}>")
            }
            Self::Struct {
                natural_align,
                natural_size,
            } => write!(f, "struct(align={natural_align}, size={natural_size})"),
            Self::Array { len, elem_stride } => write!(f, "array<{len}, stride={elem_stride}>"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    shape: LayoutShape,
    align: usize,
    size: usize,
}

/// Encodes an exported HKS runtime [`Value`] into WGSL `var<uniform>` (`std140`) bytes.
///
/// The returned byte buffer is always padded to a multiple of 16 bytes (at least 16 bytes)
/// and bounded by [`MAX_CUSTOM_UNIFORM_BYTES`].
pub(crate) fn encode_hks_value(value: &Value) -> Result<Vec<u8>, Std140Error> {
    encode_hks_value_with_heap(value, None)
}

/// Encodes an HKS runtime [`Value`] into WGSL `var<uniform>` (`std140`) bytes, resolving any
/// [`Value::Object`] references against `heap` when provided.
pub(crate) fn encode_hks_value_with_heap(
    value: &Value,
    heap: Option<&ObjectHeap>,
) -> Result<Vec<u8>, Std140Error> {
    let mut encoder = Encoder::new();
    let mut visiting = Vec::new();
    encoder.encode_hks(value, heap, &mut visiting, 0, true)?;
    encoder.finish()
}

/// Encodes an [`HsonValue`] (such as `.effect.hson` `defaults`) into WGSL `var<uniform>`
/// (`std140`) bytes, preserving exact `IndexMap` key declaration order.
pub(crate) fn encode_hson_value(value: &HsonValue) -> Result<Vec<u8>, Std140Error> {
    let mut encoder = Encoder::new();
    encoder.encode_hson(value, 0, true)?;
    encoder.finish()
}

fn align_up(offset: usize, align: usize) -> Result<usize, Std140Error> {
    debug_assert!(align.is_power_of_two());
    let mask = align - 1;
    let aligned = offset
        .checked_add(mask)
        .map(|v| v & !mask)
        .ok_or(Std140Error::TooLarge {
            bytes: usize::MAX,
            max: MAX_CUSTOM_UNIFORM_BYTES,
        })?;
    if aligned > MAX_CUSTOM_UNIFORM_BYTES {
        return Err(Std140Error::TooLarge {
            bytes: aligned,
            max: MAX_CUSTOM_UNIFORM_BYTES,
        });
    }
    Ok(aligned)
}

fn checked_f32(value: f64) -> Result<f32, Std140Error> {
    if !value.is_finite() {
        return Err(Std140Error::NonFiniteFloat);
    }
    let narrowed = value as f32;
    if !narrowed.is_finite() {
        return Err(Std140Error::NonFiniteFloat);
    }
    Ok(narrowed)
}

struct Encoder {
    bytes: Vec<u8>,
}

impl Encoder {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn pad_to(&mut self, target: usize) -> Result<(), Std140Error> {
        if target > MAX_CUSTOM_UNIFORM_BYTES {
            return Err(Std140Error::TooLarge {
                bytes: target,
                max: MAX_CUSTOM_UNIFORM_BYTES,
            });
        }
        if target > self.bytes.len() {
            self.bytes.resize(target, 0);
        }
        Ok(())
    }

    fn align_cursor(&mut self, align: usize) -> Result<usize, Std140Error> {
        let aligned = align_up(self.bytes.len(), align)?;
        self.pad_to(aligned)?;
        Ok(aligned)
    }

    fn push_bytes(&mut self, data: &[u8]) -> Result<(), Std140Error> {
        let end = self
            .bytes
            .len()
            .checked_add(data.len())
            .ok_or(Std140Error::TooLarge {
                bytes: usize::MAX,
                max: MAX_CUSTOM_UNIFORM_BYTES,
            })?;
        if end > MAX_CUSTOM_UNIFORM_BYTES {
            return Err(Std140Error::TooLarge {
                bytes: end,
                max: MAX_CUSTOM_UNIFORM_BYTES,
            });
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }

    fn write_f32(&mut self, value: f64) -> Result<Layout, Std140Error> {
        let v = checked_f32(value)?;
        self.align_cursor(4)?;
        self.push_bytes(&v.to_le_bytes())?;
        Ok(Layout {
            shape: LayoutShape::Scalar(VecScalarKind::F32),
            align: 4,
            size: 4,
        })
    }

    fn write_i32(&mut self, value: i64) -> Result<Layout, Std140Error> {
        let v = i32::try_from(value).map_err(|_| Std140Error::IntOutOfRange(value))?;
        self.align_cursor(4)?;
        self.push_bytes(&v.to_le_bytes())?;
        Ok(Layout {
            shape: LayoutShape::Scalar(VecScalarKind::I32),
            align: 4,
            size: 4,
        })
    }

    fn write_u32(&mut self, value: u64) -> Result<Layout, Std140Error> {
        let v = u32::try_from(value).map_err(|_| Std140Error::UIntOutOfRange(value))?;
        self.align_cursor(4)?;
        self.push_bytes(&v.to_le_bytes())?;
        Ok(Layout {
            shape: LayoutShape::Scalar(VecScalarKind::U32),
            align: 4,
            size: 4,
        })
    }

    fn write_bool(&mut self, value: bool) -> Result<Layout, Std140Error> {
        self.align_cursor(4)?;
        self.push_bytes(&u32::from(value).to_le_bytes())?;
        Ok(Layout {
            shape: LayoutShape::Scalar(VecScalarKind::U32),
            align: 4,
            size: 4,
        })
    }

    fn write_numeric_vector(&mut self, scalars: &[NumericScalar]) -> Result<Layout, Std140Error> {
        let len = scalars.len();
        debug_assert!((2..=4).contains(&len));
        let align = if len == 2 { 8 } else { 16 };
        let size = len * 4;
        self.align_cursor(align)?;

        let all_int = scalars.iter().all(|s| matches!(s, NumericScalar::Int(_)));
        let all_uint = scalars.iter().all(|s| matches!(s, NumericScalar::UInt(_)));

        let kind = if all_int {
            for s in scalars {
                let NumericScalar::Int(v) = *s else {
                    unreachable!();
                };
                let i = i32::try_from(v).map_err(|_| Std140Error::IntOutOfRange(v))?;
                self.push_bytes(&i.to_le_bytes())?;
            }
            VecScalarKind::I32
        } else if all_uint {
            for s in scalars {
                let NumericScalar::UInt(v) = *s else {
                    unreachable!();
                };
                let u = u32::try_from(v).map_err(|_| Std140Error::UIntOutOfRange(v))?;
                self.push_bytes(&u.to_le_bytes())?;
            }
            VecScalarKind::U32
        } else {
            for s in scalars {
                let f = match *s {
                    NumericScalar::Float(v) => checked_f32(v)?,
                    NumericScalar::Int(v) => checked_f32(v as f64)?,
                    NumericScalar::UInt(v) => checked_f32(v as f64)?,
                };
                self.push_bytes(&f.to_le_bytes())?;
            }
            VecScalarKind::F32
        };

        Ok(Layout {
            shape: LayoutShape::Vec { len, kind },
            align,
            size,
        })
    }

    fn finish(mut self) -> Result<Vec<u8>, Std140Error> {
        let padded = align_up(self.bytes.len().max(16), 16)?;
        self.pad_to(padded)?;
        Ok(self.bytes)
    }

    fn encode_hks(
        &mut self,
        value: &Value,
        heap: Option<&ObjectHeap>,
        visiting: &mut Vec<ObjectId>,
        depth: usize,
        is_top_level: bool,
    ) -> Result<Layout, Std140Error> {
        if depth > MAX_NESTING_DEPTH {
            return Err(Std140Error::TooDeep);
        }
        match value {
            Value::Object(id) => {
                let Some(heap) = heap else {
                    return Err(Std140Error::UnresolvedObject);
                };
                if visiting.contains(id) {
                    return Err(Std140Error::CyclicObject);
                }
                let resolved = heap.get(*id).map_err(|_| Std140Error::InvalidObject(*id))?;
                visiting.push(*id);
                let result = self.encode_hks(&resolved, Some(heap), visiting, depth + 1, is_top_level);
                visiting.pop();
                result
            }
            Value::Optional(Some(inner)) => {
                self.encode_hks(inner, heap, visiting, depth + 1, is_top_level)
            }
            Value::Number(v) | Value::Percent(v) => self.write_f32(*v),
            Value::Int(v) => self.write_i32(*v),
            Value::UInt(v) => self.write_u32(*v),
            Value::Bool(v) => self.write_bool(*v),
            Value::Duration(d) => self.write_f32(d.as_seconds()),
            Value::Typed { value: inner, .. } => {
                self.encode_hks_typed(inner, heap, visiting, depth + 1, is_top_level)
            }
            Value::Map(fields) => {
                if fields.is_empty() {
                    return Err(Std140Error::EmptyContainer("struct/record"));
                }
                self.encode_hks_struct_fields(
                    fields.values(),
                    heap,
                    visiting,
                    depth + 1,
                    is_top_level,
                )
            }
            Value::Tuple(elements) => {
                if elements.is_empty() {
                    return Err(Std140Error::EmptyContainer("tuple"));
                }
                if let Some(scalars) = try_extract_hks_numeric_scalars(elements, heap, visiting, depth)? {
                    if (2..=4).contains(&scalars.len()) {
                        return self.write_numeric_vector(&scalars);
                    }
                    return Err(Std140Error::InvalidScalarSequenceLen {
                        kind: "tuple",
                        len: scalars.len(),
                    });
                }
                // Non-vector tuple: lay out fields sequentially like an anonymous struct.
                self.encode_hks_struct_fields(
                    elements.iter(),
                    heap,
                    visiting,
                    depth + 1,
                    is_top_level,
                )
            }
            Value::List(elements) => {
                if elements.is_empty() {
                    return Err(Std140Error::EmptyContainer("array"));
                }
                if let Some(scalars) = try_extract_hks_numeric_scalars(elements, heap, visiting, depth)? {
                    if (2..=4).contains(&scalars.len()) {
                        return self.write_numeric_vector(&scalars);
                    }
                    return Err(Std140Error::InvalidScalarSequenceLen {
                        kind: "array",
                        len: scalars.len(),
                    });
                }
                if any_hks_bool(elements, heap, visiting, depth)? {
                    return Err(Std140Error::BoolVectorOrArray);
                }
                self.encode_hks_uniform_array(elements, heap, visiting, depth + 1)
            }
            other => Err(Std140Error::UnsupportedType(hks_value_kind_name(other))),
        }
    }

    fn encode_hks_typed(
        &mut self,
        inner: &Value,
        heap: Option<&ObjectHeap>,
        visiting: &mut Vec<ObjectId>,
        depth: usize,
        is_top_level: bool,
    ) -> Result<Layout, Std140Error> {
        if depth > MAX_NESTING_DEPTH {
            return Err(Std140Error::TooDeep);
        }
        match inner {
            Value::Object(id) => {
                let Some(heap) = heap else {
                    return Err(Std140Error::UnresolvedObject);
                };
                if visiting.contains(id) {
                    return Err(Std140Error::CyclicObject);
                }
                let resolved = heap.get(*id).map_err(|_| Std140Error::InvalidObject(*id))?;
                visiting.push(*id);
                let result = self.encode_hks_typed(&resolved, Some(heap), visiting, depth + 1, is_top_level);
                visiting.pop();
                result
            }
            Value::Map(fields) => {
                if fields.is_empty() {
                    return Err(Std140Error::EmptyContainer("struct"));
                }
                self.encode_hks_struct_fields(
                    fields.values(),
                    heap,
                    visiting,
                    depth + 1,
                    is_top_level,
                )
            }
            _ => Err(Std140Error::UnsupportedType("Typed")),
        }
    }

    fn encode_hks_struct_fields<'a>(
        &mut self,
        fields: impl IntoIterator<Item = &'a Value>,
        heap: Option<&ObjectHeap>,
        visiting: &mut Vec<ObjectId>,
        depth: usize,
        is_top_level: bool,
    ) -> Result<Layout, Std140Error> {
        let base = if is_top_level {
            self.bytes.len()
        } else {
            // WGSL §13.4.3: nested struct member in `uniform` address space must be
            // aligned to `roundUp(16, AlignOf(S))` (= 16).
            self.align_cursor(16)?
        };
        let mut max_align = 1usize;
        for field in fields {
            let layout = self.encode_hks(field, heap, visiting, depth, false)?;
            max_align = max_align.max(layout.align);
        }
        let inner_end = self.bytes.len() - base;
        if is_top_level {
            let natural_size = align_up(inner_end, max_align)?;
            Ok(Layout {
                shape: LayoutShape::Struct {
                    natural_align: max_align,
                    natural_size,
                },
                align: max_align,
                size: natural_size,
            })
        } else {
            // WGSL §13.4.3: the gap between a nested struct member `S` and any following
            // member must be at least `roundUp(16, SizeOf(S))`.
            let uniform_align = align_up(max_align, 16)?;
            let natural_size = align_up(inner_end, max_align)?;
            let uniform_size = align_up(natural_size, 16)?;
            self.pad_to(base + uniform_size)?;
            Ok(Layout {
                shape: LayoutShape::Struct {
                    natural_align: max_align,
                    natural_size,
                },
                align: uniform_align,
                size: uniform_size,
            })
        }
    }

    fn encode_hks_uniform_array(
        &mut self,
        elements: &[Value],
        heap: Option<&ObjectHeap>,
        visiting: &mut Vec<ObjectId>,
        depth: usize,
    ) -> Result<Layout, Std140Error> {
        let base = self.align_cursor(16)?;
        let mut expected_layout: Option<(Layout, usize)> = None;

        for (index, element) in elements.iter().enumerate() {
            let elem_start = self.bytes.len();
            let layout = self.encode_hks(element, heap, visiting, depth, false)?;
            if matches!(layout.shape, LayoutShape::Scalar(_)) {
                return Err(Std140Error::ScalarInUniformArray);
            }
            let stride = align_up(layout.size, 16)?;
            match expected_layout {
                None => {
                    expected_layout = Some((layout, stride));
                }
                Some((first, _)) => {
                    if layout != first {
                        return Err(Std140Error::MixedArrayLayout {
                            index,
                            expected: format!(
                                "{} (align {}, size {})",
                                first.shape, first.align, first.size
                            ),
                            actual: format!(
                                "{} (align {}, size {})",
                                layout.shape, layout.align, layout.size
                            ),
                        });
                    }
                }
            }
            self.pad_to(elem_start + stride)?;
        }

        let Some((first, elem_stride)) = expected_layout else {
            return Err(Std140Error::EmptyContainer("array"));
        };
        let array_align = align_up(first.align, 16)?;
        let total_size = self.bytes.len() - base;
        debug_assert_eq!(total_size, elements.len() * elem_stride);

        Ok(Layout {
            shape: LayoutShape::Array {
                len: elements.len(),
                elem_stride,
            },
            align: array_align,
            size: total_size,
        })
    }

    fn encode_hson(
        &mut self,
        value: &HsonValue,
        depth: usize,
        is_top_level: bool,
    ) -> Result<Layout, Std140Error> {
        if depth > MAX_NESTING_DEPTH {
            return Err(Std140Error::TooDeep);
        }
        match value {
            HsonValue::Float(v) => self.write_f32(*v),
            HsonValue::Integer(v) => self.write_i32(*v),
            HsonValue::Unsigned(v) => self.write_u32(*v),
            HsonValue::Bool(v) => self.write_bool(*v),
            HsonValue::Map(fields) => self.encode_hson_struct(fields, depth + 1, is_top_level),
            HsonValue::Array(elements) => {
                if elements.is_empty() {
                    return Err(Std140Error::EmptyContainer("array"));
                }
                if let Some(scalars) = try_extract_hson_numeric_scalars(elements) {
                    if (2..=4).contains(&scalars.len()) {
                        return self.write_numeric_vector(&scalars);
                    }
                    return Err(Std140Error::InvalidScalarSequenceLen {
                        kind: "array",
                        len: scalars.len(),
                    });
                }
                if elements.iter().any(|e| matches!(e, HsonValue::Bool(_))) {
                    return Err(Std140Error::BoolVectorOrArray);
                }
                self.encode_hson_uniform_array(elements, depth + 1)
            }
            HsonValue::Null => Err(Std140Error::UnsupportedType("Null")),
            HsonValue::String(_) => Err(Std140Error::UnsupportedType("String")),
        }
    }

    fn encode_hson_struct(
        &mut self,
        fields: &HsonMap,
        depth: usize,
        is_top_level: bool,
    ) -> Result<Layout, Std140Error> {
        if fields.is_empty() {
            return Err(Std140Error::EmptyContainer("struct/map"));
        }
        let base = if is_top_level {
            self.bytes.len()
        } else {
            self.align_cursor(16)?
        };
        let mut max_align = 1usize;
        for field in fields.values() {
            let layout = self.encode_hson(field, depth, false)?;
            max_align = max_align.max(layout.align);
        }
        let inner_end = self.bytes.len() - base;
        if is_top_level {
            let natural_size = align_up(inner_end, max_align)?;
            Ok(Layout {
                shape: LayoutShape::Struct {
                    natural_align: max_align,
                    natural_size,
                },
                align: max_align,
                size: natural_size,
            })
        } else {
            let uniform_align = align_up(max_align, 16)?;
            let natural_size = align_up(inner_end, max_align)?;
            let uniform_size = align_up(natural_size, 16)?;
            self.pad_to(base + uniform_size)?;
            Ok(Layout {
                shape: LayoutShape::Struct {
                    natural_align: max_align,
                    natural_size,
                },
                align: uniform_align,
                size: uniform_size,
            })
        }
    }

    fn encode_hson_uniform_array(
        &mut self,
        elements: &[HsonValue],
        depth: usize,
    ) -> Result<Layout, Std140Error> {
        let base = self.align_cursor(16)?;
        let mut expected_layout: Option<(Layout, usize)> = None;

        for (index, element) in elements.iter().enumerate() {
            let elem_start = self.bytes.len();
            let layout = self.encode_hson(element, depth, false)?;
            if matches!(layout.shape, LayoutShape::Scalar(_)) {
                return Err(Std140Error::ScalarInUniformArray);
            }
            let stride = align_up(layout.size, 16)?;
            match expected_layout {
                None => {
                    expected_layout = Some((layout, stride));
                }
                Some((first, _)) => {
                    if layout != first {
                        return Err(Std140Error::MixedArrayLayout {
                            index,
                            expected: format!(
                                "{} (align {}, size {})",
                                first.shape, first.align, first.size
                            ),
                            actual: format!(
                                "{} (align {}, size {})",
                                layout.shape, layout.align, layout.size
                            ),
                        });
                    }
                }
            }
            self.pad_to(elem_start + stride)?;
        }

        let Some((first, elem_stride)) = expected_layout else {
            return Err(Std140Error::EmptyContainer("array"));
        };
        let array_align = align_up(first.align, 16)?;
        let total_size = self.bytes.len() - base;
        debug_assert_eq!(total_size, elements.len() * elem_stride);

        Ok(Layout {
            shape: LayoutShape::Array {
                len: elements.len(),
                elem_stride,
            },
            align: array_align,
            size: total_size,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum NumericScalar {
    Float(f64),
    Int(i64),
    UInt(u64),
}

fn extract_hks_numeric_scalar(
    value: &Value,
    heap: Option<&ObjectHeap>,
    visiting: &mut Vec<ObjectId>,
    depth: usize,
) -> Result<Option<NumericScalar>, Std140Error> {
    if depth > MAX_NESTING_DEPTH {
        return Err(Std140Error::TooDeep);
    }
    match value {
        Value::Object(id) => {
            let Some(heap) = heap else {
                return Err(Std140Error::UnresolvedObject);
            };
            if visiting.contains(id) {
                return Err(Std140Error::CyclicObject);
            }
            let resolved = heap.get(*id).map_err(|_| Std140Error::InvalidObject(*id))?;
            visiting.push(*id);
            let res = extract_hks_numeric_scalar(&resolved, Some(heap), visiting, depth + 1);
            visiting.pop();
            res
        }
        Value::Optional(Some(inner)) => {
            extract_hks_numeric_scalar(inner, heap, visiting, depth + 1)
        }
        Value::Number(v) | Value::Percent(v) => Ok(Some(NumericScalar::Float(*v))),
        Value::Duration(d) => Ok(Some(NumericScalar::Float(d.as_seconds()))),
        Value::Int(v) => Ok(Some(NumericScalar::Int(*v))),
        Value::UInt(v) => Ok(Some(NumericScalar::UInt(*v))),
        _ => Ok(None),
    }
}

fn try_extract_hks_numeric_scalars(
    elements: &[Value],
    heap: Option<&ObjectHeap>,
    visiting: &mut Vec<ObjectId>,
    depth: usize,
) -> Result<Option<Vec<NumericScalar>>, Std140Error> {
    let mut out = Vec::with_capacity(elements.len());
    for element in elements {
        match extract_hks_numeric_scalar(element, heap, visiting, depth + 1)? {
            Some(scalar) => out.push(scalar),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

fn is_hks_bool(
    value: &Value,
    heap: Option<&ObjectHeap>,
    visiting: &mut Vec<ObjectId>,
    depth: usize,
) -> Result<bool, Std140Error> {
    if depth > MAX_NESTING_DEPTH {
        return Err(Std140Error::TooDeep);
    }
    match value {
        Value::Object(id) => {
            let Some(heap) = heap else {
                return Err(Std140Error::UnresolvedObject);
            };
            if visiting.contains(id) {
                return Err(Std140Error::CyclicObject);
            }
            let resolved = heap.get(*id).map_err(|_| Std140Error::InvalidObject(*id))?;
            visiting.push(*id);
            let res = is_hks_bool(&resolved, Some(heap), visiting, depth + 1);
            visiting.pop();
            res
        }
        Value::Optional(Some(inner)) => is_hks_bool(inner, heap, visiting, depth + 1),
        Value::Bool(_) => Ok(true),
        _ => Ok(false),
    }
}

fn any_hks_bool(
    elements: &[Value],
    heap: Option<&ObjectHeap>,
    visiting: &mut Vec<ObjectId>,
    depth: usize,
) -> Result<bool, Std140Error> {
    for element in elements {
        if is_hks_bool(element, heap, visiting, depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn try_extract_hson_numeric_scalars(elements: &[HsonValue]) -> Option<Vec<NumericScalar>> {
    let mut out = Vec::with_capacity(elements.len());
    for element in elements {
        match element {
            HsonValue::Float(v) => out.push(NumericScalar::Float(*v)),
            HsonValue::Integer(v) => out.push(NumericScalar::Int(*v)),
            HsonValue::Unsigned(v) => out.push(NumericScalar::UInt(*v)),
            _ => return None,
        }
    }
    Some(out)
}

fn hks_value_kind_name(value: &Value) -> &'static str {
    match value {
        Value::Object(_) => "Object",
        Value::Unit => "Unit",
        Value::Null => "Null",
        Value::Optional(None) => "Optional(None)",
        Value::Optional(Some(_)) => "Optional",
        Value::Uninitialized => "Uninitialized",
        Value::Ellipsis => "Ellipsis",
        Value::Bool(_) => "Bool",
        Value::Int(_) => "Int",
        Value::UInt(_) => "UInt",
        Value::Number(_) => "Float",
        Value::Percent(_) => "Percent",
        Value::Duration(_) => "Duration",
        Value::String(_) => "String",
        Value::TextTemplate(_) => "TextTemplate",
        Value::Symbol(_) => "Symbol",
        Value::Selector(_) => "Selector",
        Value::Module(_) => "Module",
        Value::Function { .. } => "Function",
        Value::Closure { .. } => "Closure",
        Value::Typed { .. } => "Typed",
        Value::Handle { .. } => "Handle",
        Value::Task(_) => "Task",
        Value::Tuple(_) => "Tuple",
        Value::List(_) => "List",
        Value::Map(_) => "Map",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::{IndexMap, ScriptDuration, SymbolId, hson};

    fn parse_and_validate_wgsl(source: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("WGSL parse failed:\n{}", err.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|err| panic!("WGSL validation failed:\n{}", err.emit_to_string(source)));
        module
    }

    fn wgsl_struct_layout(module: &naga::Module, name: &str) -> (Vec<(String, u32)>, u32) {
        for (_, ty) in module.types.iter() {
            if ty.name.as_deref() == Some(name)
                && let naga::TypeInner::Struct { members, span } = &ty.inner
            {
                let offsets = members
                    .iter()
                    .map(|m| (m.name.clone().unwrap_or_default(), m.offset))
                    .collect();
                return (offsets, *span);
            }
        }
        panic!("WGSL struct `{name}` not found");
    }

    fn read_f32(bytes: &[u8], offset: usize) -> f32 {
        f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn read_i32(bytes: &[u8], offset: usize) -> i32 {
        i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn read_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    /// Prepends the 16-byte `timing: vec4<f32>` header as `CustomEffectState::build_uniform` does.
    fn with_timing_header(user_params: &[u8]) -> Vec<u8> {
        let mut full = vec![0u8; 16];
        full.extend_from_slice(user_params);
        let padded = full.len().max(16).next_multiple_of(16);
        full.resize(padded, 0);
        full
    }

    #[test]
    fn naga_parity_mixed_scalars_and_vectors_alignment_gaps() {
        let wgsl = r#"
            struct MixedUniform {
                timing: vec4<f32>,
                a: f32,
                b: vec2<f32>,
                c: i32,
                d: vec3<f32>,
                e: u32,
                f: vec4<f32>,
                g: vec2<i32>,
                h: vec4<u32>,
                flag: u32,
            }
            @group(0) @binding(7) var<uniform> fx: MixedUniform;
            @fragment fn main() -> @location(0) vec4<f32> {
                return fx.timing + fx.f + vec4<f32>(fx.a, fx.b.x, f32(fx.c), f32(fx.e))
                    + vec4<f32>(fx.d, f32(fx.g.x + i32(fx.h.w) + i32(fx.flag)));
            }
        "#;
        let module = parse_and_validate_wgsl(wgsl);
        let (members, span) = wgsl_struct_layout(&module, "MixedUniform");
        let offset_of = |name: &str| {
            members
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("missing member {name}"))
                .1 as usize
        };

        let hks = Value::Map(IndexMap::from([
            ("a".into(), Value::Number(1.25)),
            ("b".into(), Value::Tuple(vec![Value::Number(2.0), Value::Number(3.0)])),
            ("c".into(), Value::Int(-42)),
            (
                "d".into(),
                Value::Tuple(vec![Value::Number(4.0), Value::Number(5.0), Value::Number(6.0)]),
            ),
            ("e".into(), Value::UInt(99)),
            (
                "f".into(),
                Value::List(vec![
                    Value::Number(7.0),
                    Value::Number(8.0),
                    Value::Number(9.0),
                    Value::Number(10.0),
                ]),
            ),
            ("g".into(), Value::Tuple(vec![Value::Int(-7), Value::Int(8)])),
            (
                "h".into(),
                Value::Tuple(vec![
                    Value::UInt(1),
                    Value::UInt(2),
                    Value::UInt(3),
                    Value::UInt(4),
                ]),
            ),
            ("flag".into(), Value::Bool(true)),
        ]));
        let encoded_hks = encode_hks_value(&hks).expect("encode hks mixed");

        let hson_val = hson::parse(
            r#".{
                a: 1.25,
                b: (2.0, 3.0),
                c: -42,
                d: (4.0, 5.0, 6.0),
                e: 99,
                f: [7.0, 8.0, 9.0, 10.0],
                g: (-7, 8),
                h: (1, 2, 3, 4),
                flag: true,
            }"#,
        )
        .expect("parse hson mixed");
        let encoded_hson = encode_hson_value(&hson_val).expect("encode hson mixed");

        // Note: in HSON `99` and `(1, 2, 3, 4)` parse as signed i64 (same LE bits for positive u32/i32!).
        assert_eq!(encoded_hks, encoded_hson);

        let full = with_timing_header(&encoded_hks);
        assert_eq!(full.len(), span as usize, "total struct span must match naga");

        assert_eq!(read_f32(&full, offset_of("a")), 1.25);
        assert_eq!(read_f32(&full, offset_of("b")), 2.0);
        assert_eq!(read_f32(&full, offset_of("b") + 4), 3.0);
        assert_eq!(read_i32(&full, offset_of("c")), -42);
        assert_eq!(read_f32(&full, offset_of("d")), 4.0);
        assert_eq!(read_f32(&full, offset_of("d") + 4), 5.0);
        assert_eq!(read_f32(&full, offset_of("d") + 8), 6.0);
        // `e` packs directly after `vec3<f32>` at offset_of("d") + 12!
        assert_eq!(offset_of("e"), offset_of("d") + 12);
        assert_eq!(read_u32(&full, offset_of("e")), 99);
        assert_eq!(read_f32(&full, offset_of("f")), 7.0);
        assert_eq!(read_f32(&full, offset_of("f") + 12), 10.0);
        assert_eq!(read_i32(&full, offset_of("g")), -7);
        assert_eq!(read_i32(&full, offset_of("g") + 4), 8);
        assert_eq!(read_u32(&full, offset_of("h")), 1);
        assert_eq!(read_u32(&full, offset_of("h") + 12), 4);
        assert_eq!(read_u32(&full, offset_of("flag")), 1);
    }

    #[test]
    fn naga_parity_nested_structs_in_uniform_address_space() {
        let wgsl = r#"
            struct Inner {
                a: f32,
                b: vec2<f32>,
            }
            struct Uniform {
                timing: vec4<f32>,
                lead: f32,
                @align(16) inner: Inner,
                tail: f32,
            }
            @group(0) @binding(7) var<uniform> fx: Uniform;
            @fragment fn main() -> @location(0) vec4<f32> {
                return vec4<f32>(fx.lead, fx.inner.a, fx.inner.b.x, fx.tail) + fx.timing;
            }
        "#;
        let module = parse_and_validate_wgsl(wgsl);
        let (outer_members, outer_span) = wgsl_struct_layout(&module, "Uniform");
        let (inner_members, inner_span) = wgsl_struct_layout(&module, "Inner");
        assert_eq!(inner_span, 16);

        let outer_offset = |name: &str| {
            outer_members
                .iter()
                .find(|(n, _)| n == name)
                .unwrap()
                .1 as usize
        };
        let inner_offset = |name: &str| {
            inner_members
                .iter()
                .find(|(n, _)| n == name)
                .unwrap()
                .1 as usize
        };

        let inner_val = Value::Typed {
            type_id: SymbolId(1),
            value: Box::new(Value::Map(IndexMap::from([
                ("a".into(), Value::Number(2.5)),
                ("b".into(), Value::Tuple(vec![Value::Number(3.5), Value::Number(4.5)])),
            ]))),
        };
        let outer_val = Value::Map(IndexMap::from([
            ("lead".into(), Value::Number(1.5)),
            ("inner".into(), inner_val),
            ("tail".into(), Value::Number(5.5)),
        ]));
        let encoded_hks = encode_hks_value(&outer_val).expect("encode nested hks");

        let hson_val = hson::parse(
            r#".{
                lead: 1.5,
                inner: .{ a: 2.5, b: (3.5, 4.5) },
                tail: 5.5,
            }"#,
        )
        .expect("parse nested hson");
        let encoded_hson = encode_hson_value(&hson_val).expect("encode nested hson");
        assert_eq!(encoded_hks, encoded_hson);

        let full = with_timing_header(&encoded_hks);
        assert_eq!(full.len(), outer_span as usize);
        assert_eq!(read_f32(&full, outer_offset("lead")), 1.5);
        assert_eq!(
            read_f32(&full, outer_offset("inner") + inner_offset("a")),
            2.5
        );
        assert_eq!(
            read_f32(&full, outer_offset("inner") + inner_offset("b")),
            3.5
        );
        assert_eq!(
            read_f32(&full, outer_offset("inner") + inner_offset("b") + 4),
            4.5
        );
        assert_eq!(read_f32(&full, outer_offset("tail")), 5.5);
    }

    #[test]
    fn naga_parity_uniform_arrays_of_vec4_and_structs() {
        let wgsl = r#"
            struct Inner {
                a: f32,
                b: vec2<f32>,
            }
            struct ArrayUniform {
                timing: vec4<f32>,
                lead: f32,
                vecs: array<vec4<f32>, 3>,
                inners: array<Inner, 2>,
                after: f32,
            }
            @group(0) @binding(7) var<uniform> fx: ArrayUniform;
            @fragment fn main() -> @location(0) vec4<f32> {
                return fx.timing + fx.vecs[2] + vec4<f32>(fx.lead, fx.inners[1].a, fx.inners[1].b.y, fx.after);
            }
        "#;
        let module = parse_and_validate_wgsl(wgsl);
        let (members, span) = wgsl_struct_layout(&module, "ArrayUniform");
        let (inner_members, inner_span) = wgsl_struct_layout(&module, "Inner");
        let offset_of = |name: &str| members.iter().find(|(n, _)| n == name).unwrap().1 as usize;
        let inner_offset =
            |name: &str| inner_members.iter().find(|(n, _)| n == name).unwrap().1 as usize;
        let inner_stride = inner_span as usize;

        let hks = Value::Map(IndexMap::from([
            ("lead".into(), Value::Number(0.5)),
            (
                "vecs".into(),
                Value::List(vec![
                    Value::Tuple(vec![
                        Value::Number(1.0),
                        Value::Number(2.0),
                        Value::Number(3.0),
                        Value::Number(4.0),
                    ]),
                    Value::Tuple(vec![
                        Value::Number(5.0),
                        Value::Number(6.0),
                        Value::Number(7.0),
                        Value::Number(8.0),
                    ]),
                    Value::Tuple(vec![
                        Value::Number(9.0),
                        Value::Number(10.0),
                        Value::Number(11.0),
                        Value::Number(12.0),
                    ]),
                ]),
            ),
            (
                "inners".into(),
                Value::List(vec![
                    Value::Map(IndexMap::from([
                        ("a".into(), Value::Number(100.0)),
                        ("b".into(), Value::Tuple(vec![Value::Number(101.0), Value::Number(102.0)])),
                    ])),
                    Value::Map(IndexMap::from([
                        ("a".into(), Value::Number(200.0)),
                        ("b".into(), Value::Tuple(vec![Value::Number(201.0), Value::Number(202.0)])),
                    ])),
                ]),
            ),
            ("after".into(), Value::Number(999.0)),
        ]));
        let encoded_hks = encode_hks_value(&hks).expect("encode array hks");

        let hson_val = hson::parse(
            r#".{
                lead: 0.5,
                vecs: [
                    (1.0, 2.0, 3.0, 4.0),
                    (5.0, 6.0, 7.0, 8.0),
                    (9.0, 10.0, 11.0, 12.0),
                ],
                inners: [
                    .{ a: 100.0, b: (101.0, 102.0) },
                    .{ a: 200.0, b: (201.0, 202.0) },
                ],
                after: 999.0,
            }"#,
        )
        .expect("parse array hson");
        let encoded_hson = encode_hson_value(&hson_val).expect("encode array hson");
        assert_eq!(encoded_hks, encoded_hson);

        let full = with_timing_header(&encoded_hks);
        assert_eq!(full.len(), span as usize);
        assert_eq!(read_f32(&full, offset_of("lead")), 0.5);
        for i in 0..3 {
            let base = offset_of("vecs") + i * 16;
            for c in 0..4 {
                assert_eq!(read_f32(&full, base + c * 4), (i * 4 + c + 1) as f32);
            }
        }
        assert_eq!(
            read_f32(&full, offset_of("inners") + inner_offset("a")),
            100.0
        );
        assert_eq!(
            read_f32(&full, offset_of("inners") + inner_offset("b") + 4),
            102.0
        );
        assert_eq!(
            read_f32(&full, offset_of("inners") + inner_stride + inner_offset("a")),
            200.0
        );
        assert_eq!(
            read_f32(
                &full,
                offset_of("inners") + inner_stride + inner_offset("b") + 4
            ),
            202.0
        );
        assert_eq!(read_f32(&full, offset_of("after")), 999.0);
    }

    #[test]
    fn encodes_heap_objects_duration_percent_and_rejects_invalid_inputs() {
        let mut heap = ObjectHeap::default();
        let inner_ref = heap
            .allocate(Value::Tuple(vec![Value::Percent(0.5), Value::Int(2)]))
            .expect("alloc tuple");
        let root_ref = heap
            .allocate(Value::Map(IndexMap::from([
                ("vec".into(), inner_ref),
                ("dur".into(), Value::Duration(ScriptDuration::from_nanos(1_500_000_000))),
            ])))
            .expect("alloc root");
        let bytes = encode_hks_value_with_heap(&root_ref, Some(&heap)).expect("encode heap value");
        assert_eq!(bytes.len(), 16);
        assert_eq!(read_f32(&bytes, 0), 0.5);
        assert_eq!(read_f32(&bytes, 4), 2.0);
        assert_eq!(read_f32(&bytes, 8), 1.5);

        // Unresolved object without heap fails cleanly.
        assert_eq!(encode_hks_value(&root_ref), Err(Std140Error::UnresolvedObject));

        // Reject NaN/Inf, out-of-range ints, empty containers, bad scalar array lengths, unsupported types.
        assert_eq!(
            encode_hks_value(&Value::Number(f64::NAN)),
            Err(Std140Error::NonFiniteFloat)
        );
        assert_eq!(
            encode_hks_value(&Value::Number(f64::INFINITY)),
            Err(Std140Error::NonFiniteFloat)
        );
        assert_eq!(
            encode_hks_value(&Value::Number(f64::MAX)),
            Err(Std140Error::NonFiniteFloat)
        );
        assert_eq!(
            encode_hks_value(&Value::Int(i64::from(i32::MAX) + 1)),
            Err(Std140Error::IntOutOfRange(i64::from(i32::MAX) + 1))
        );
        assert_eq!(
            encode_hks_value(&Value::UInt(u64::from(u32::MAX) + 1)),
            Err(Std140Error::UIntOutOfRange(u64::from(u32::MAX) + 1))
        );
        assert!(matches!(
            encode_hks_value(&Value::Map(IndexMap::new())),
            Err(Std140Error::EmptyContainer(_))
        ));
        assert!(matches!(
            encode_hks_value(&Value::List(vec![])),
            Err(Std140Error::EmptyContainer(_))
        ));
        assert!(matches!(
            encode_hks_value(&Value::List(vec![Value::Number(1.0)])),
            Err(Std140Error::InvalidScalarSequenceLen { len: 1, .. })
        ));
        assert!(matches!(
            encode_hks_value(&Value::List(vec![
                Value::Number(1.0),
                Value::Number(2.0),
                Value::Number(3.0),
                Value::Number(4.0),
                Value::Number(5.0),
            ])),
            Err(Std140Error::InvalidScalarSequenceLen { len: 5, .. })
        ));
        assert!(matches!(
            encode_hks_value(&Value::List(vec![Value::Bool(true), Value::Bool(false)])),
            Err(Std140Error::BoolVectorOrArray)
        ));
        assert!(matches!(
            encode_hks_value(&Value::List(vec![
                Value::Tuple(vec![Value::Number(1.0), Value::Number(2.0)]),
                Value::Tuple(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]),
            ])),
            Err(Std140Error::MixedArrayLayout { index: 1, .. })
        ));
        assert!(matches!(
            encode_hks_value(&Value::String("bad".into())),
            Err(Std140Error::UnsupportedType("String"))
        ));
        assert!(matches!(
            encode_hks_value(&Value::Optional(None)),
            Err(Std140Error::UnsupportedType("Optional(None)"))
        ));
        assert!(matches!(
            encode_hks_value(&Value::Null),
            Err(Std140Error::UnsupportedType("Null"))
        ));
        assert!(matches!(
            encode_hks_value(&Value::Unit),
            Err(Std140Error::UnsupportedType("Unit"))
        ));

        // Cap at MAX_CUSTOM_UNIFORM_BYTES.
        let huge = Value::List(vec![
            Value::Tuple(vec![
                Value::Number(0.0),
                Value::Number(0.0),
                Value::Number(0.0),
                Value::Number(0.0),
            ]);
            (MAX_CUSTOM_UNIFORM_BYTES / 16) + 1
        ]);
        assert!(matches!(
            encode_hks_value(&huge),
            Err(Std140Error::TooLarge { .. })
        ));
    }
}
