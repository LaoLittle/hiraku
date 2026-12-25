//! VM-only value representation. Never serialize these bits or accept them from
//! the embedding: NaN payloads are private tags, not portable object addresses.
use crate::{ObjectId, Value};

const QNAN: u64 = 0x7ff8_0000_0000_0000;
const PREFIX: u64 = 0xfff8_0000_0000_0000;
const TAG_MASK: u64 = 0xffff_ffff_0000_0000;
const UNIT: u64 = PREFIX;
const NULL: u64 = PREFIX | (1 << 32);
const UNINITIALIZED: u64 = PREFIX | (2 << 32);
const ELLIPSIS: u64 = PREFIX | (3 << 32);
const BOOL: u64 = PREFIX | (4 << 32);
const OBJECT: u64 = PREFIX | (5 << 32);
const NONE: u64 = PREFIX | (6 << 32);
const BOXED: u64 = PREFIX | (7 << 32);
const INT: u64 = PREFIX | (8 << 32);
const UINT: u64 = PREFIX | (9 << 32);
const DURATION: u64 = PREFIX | (17 << 32);
const NANOS_PER_MS: i64 = 1_000_000;

/// Every scalar register occupies one machine word on native and wasm targets.
/// Negative quiet NaNs are reserved; floating NaNs use the positive quiet NaN.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Slot(u64);

impl Slot {
    pub(crate) const EMPTY: Self = Self(UNINITIALIZED);

    pub(crate) fn tagged(tag: u16, payload: u32) -> Self {
        Self(PREFIX | (u64::from(tag) << 32) | u64::from(payload))
    }
    pub(crate) fn tag(self) -> Option<u16> {
        (self.0 >> 48 == PREFIX >> 48).then_some((self.0 >> 32) as u16)
    }
    pub(crate) fn payload(self) -> u32 {
        self.0 as u32
    }

    #[inline]
    pub(crate) fn immediate(value: &Value) -> Option<Self> {
        Some(Self(match value {
            Value::Number(value) => {
                if value.is_nan() {
                    QNAN
                } else {
                    value.to_bits()
                }
            }
            Value::Int(value) => INT | u64::from(i32::try_from(*value).ok()? as u32),
            Value::UInt(value) => UINT | u64::from(u32::try_from(*value).ok()?),
            Value::Duration(value) => {
                let nanos = value.as_nanos();
                if nanos % NANOS_PER_MS != 0 {
                    return None;
                }
                DURATION | u64::from(i32::try_from(nanos / NANOS_PER_MS).ok()? as u32)
            }
            Value::Unit => UNIT,
            Value::Null => NULL,
            Value::Uninitialized => UNINITIALIZED,
            Value::Ellipsis => ELLIPSIS,
            Value::Bool(value) => BOOL | u64::from(*value),
            Value::Object(ObjectId(id)) => OBJECT | u64::from(*id),
            Value::Optional(None) => NONE,
            _ => return None,
        }))
    }

    /// Operate without materializing the 72-byte embedding enum. Wide integer
    /// results and nonnumeric operands fall back to the cold path.
    #[inline(always)]
    pub(crate) fn binary(self, op: crate::BinaryOp, other: Self) -> Result<Option<Self>, crate::VmError> {
        use crate::{BinaryOp as B, VmError};
        macro_rules! calculate {
            ($a:expr, $b:expr, $tag:expr, $small:ty) => {{
                let (a, b) = ($a, $b);
                let predicate = match op {
                    B::Equal => Some(a == b),
                    B::NotEqual => Some(a != b),
                    B::Less => Some(a < b),
                    B::LessEqual => Some(a <= b),
                    B::Greater => Some(a > b),
                    B::GreaterEqual => Some(a >= b),
                    _ => None,
                };
                if let Some(value) = predicate {
                    return Ok(Some(Self(BOOL | u64::from(value))));
                }
                let value = match op {
                    B::Add => a.checked_add(b),
                    B::Subtract => a.checked_sub(b),
                    B::Multiply => a.checked_mul(b),
                    B::Divide => {
                        if b == 0 {
                            return Err(VmError::DivisionByZero);
                        }
                        a.checked_div(b)
                    }
                    _ => return Ok(None),
                }
                .ok_or(VmError::IntegerOverflow)?;
                return Ok(<$small>::try_from(value)
                    .ok()
                    .map(|value| Self($tag | u64::from(value as u32))));
            }};
        }
        let a = self.0 & TAG_MASK;
        let b = other.0 & TAG_MASK;
        if a == INT && b == INT {
            calculate!(
                self.0 as u32 as i32 as i64,
                other.0 as u32 as i32 as i64,
                INT,
                i32
            );
        }
        if a == UINT && b == UINT {
            calculate!(self.0 as u32 as u64, other.0 as u32 as u64, UINT, u32);
        }
        if a == DURATION && b == DURATION {
            let (a, b) = (self.0 as u32 as i32 as i64, other.0 as u32 as i32 as i64);
            let predicate = match op {
                B::Equal => Some(a == b),
                B::NotEqual => Some(a != b),
                B::Less => Some(a < b),
                B::LessEqual => Some(a <= b),
                B::Greater => Some(a > b),
                B::GreaterEqual => Some(a >= b),
                _ => None,
            };
            if let Some(value) = predicate {
                return Ok(Some(Self(BOOL | u64::from(value))));
            }
            let value = match op {
                B::Add => a + b,
                B::Subtract => a - b,
                B::Divide => {
                    if b == 0 {
                        return Err(VmError::DivisionByZero);
                    }
                    return Ok(Some(Self((a as f64 / b as f64).to_bits())));
                }
                _ => return Ok(None),
            };
            return Ok(i32::try_from(value).ok().map(|value| Self(DURATION | u64::from(value as u32))));
        }
        if self.0 >> 48 != PREFIX >> 48 && other.0 >> 48 != PREFIX >> 48 {
            let (a, b) = (f64::from_bits(self.0), f64::from_bits(other.0));
            let predicate = match op {
                B::Equal => Some(a == b),
                B::NotEqual => Some(a != b),
                B::Less => Some(a < b),
                B::LessEqual => Some(a <= b),
                B::Greater => Some(a > b),
                B::GreaterEqual => Some(a >= b),
                _ => None,
            };
            if let Some(value) = predicate {
                return Ok(Some(Self(BOOL | u64::from(value))));
            }
            let value = match op {
                B::Add => a + b,
                B::Subtract => a - b,
                B::Multiply => a * b,
                B::Divide => {
                    if b == 0.0 {
                        return Err(VmError::DivisionByZero);
                    }
                    a / b
                }
                _ => return Ok(None),
            };
            return Ok(Some(Self(if value.is_nan() {
                QNAN
            } else {
                value.to_bits()
            })));
        }
        Ok(None)
    }

    #[inline]
    pub(crate) fn decode_immediate(self) -> Value {
        match self.0 & TAG_MASK {
            UNIT => Value::Unit,
            NULL => Value::Null,
            UNINITIALIZED => Value::Uninitialized,
            ELLIPSIS => Value::Ellipsis,
            BOOL => Value::Bool(self.0 as u32 != 0),
            OBJECT => Value::Object(ObjectId(self.0 as u32)),
            NONE => Value::Optional(None),
            BOXED => unreachable!("heap values must be decoded by their owner"),
            INT => Value::Int(self.0 as u32 as i32 as i64),
            UINT => Value::UInt(self.0 as u32 as u64),
            DURATION => Value::Duration(crate::ScriptDuration::from_nanos(
                i64::from(self.0 as u32 as i32) * NANOS_PER_MS,
            )),
            _ => Value::Number(f64::from_bits(self.0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_one_word_and_nan_payloads_cannot_forge_tags() {
        assert_eq!(size_of::<Slot>(), 8);
        for bits in [QNAN, PREFIX, u64::MAX, 0x7ff0_0000_0000_0001] {
            let slot = Slot::immediate(&Value::Number(f64::from_bits(bits))).expect("float");
            assert_eq!(slot.0, QNAN);
            assert!(matches!(slot.decode_immediate(), Value::Number(n) if n.is_nan()));
        }
        for n in [
            0.0,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
            1.5,
        ] {
            let Value::Number(decoded) = Slot::immediate(&Value::Number(n))
                .expect("float")
                .decode_immediate()
            else {
                panic!("float")
            };
            assert_eq!(n.to_bits(), decoded.to_bits());
        }
    }

    #[test]
    fn duration_fast_arithmetic_keeps_type_and_widens_without_truncation() {
        use crate::{BinaryOp as B, ScriptDuration};
        let duration_ms = |ms: i64| {
            Slot::immediate(&Value::Duration(ScriptDuration::from_nanos(
                ms * NANOS_PER_MS,
            )))
            .expect("short duration")
        };
        let max = duration_ms(i32::MAX as i64);
        let one = duration_ms(1);
        assert_eq!(max.binary(B::Add, one), Ok(None));
        assert_eq!(
            one.binary(B::Subtract, max)
                .expect("subtract")
                .expect("short")
                .decode_immediate(),
            Value::Duration(ScriptDuration::from_nanos((1 - i32::MAX as i64) * NANOS_PER_MS))
        );
        assert_eq!(
            one.binary(B::Divide, one)
                .expect("ratio")
                .expect("float")
                .decode_immediate(),
            Value::Number(1.0)
        );
        assert_eq!(
            one.binary(B::Divide, duration_ms(0)),
            Err(crate::VmError::DivisionByZero)
        );
        assert_eq!(one.binary(B::Multiply, one), Ok(None));
        // Sub-millisecond durations and out-of-range durations widen to DURATION64.
        assert!(Slot::immediate(&Value::Duration(ScriptDuration::from_nanos(1))).is_none());
        assert!(Slot::immediate(&Value::Duration(ScriptDuration::from_nanos(-1))).is_none());
        assert!(Slot::immediate(&Value::Duration(ScriptDuration::from_nanos(i64::MAX))).is_none());
    }

    #[test]
    fn compact_duration_differential_matches_wide_semantics_across_boundaries() {
        use crate::{BinaryOp as B, ScriptDuration};

        // Boundary and sub-millisecond immediate encoding classification.
        for ms in [
            i64::from(i32::MIN),
            i64::from(i32::MIN) + 1,
            -86_400_000,
            -1_000,
            -1,
            0,
            1,
            1_000,
            86_400_000,
            i64::from(i32::MAX) - 1,
            i64::from(i32::MAX),
        ] {
            let value = Value::Duration(ScriptDuration::from_nanos(ms * NANOS_PER_MS));
            let slot = Slot::immediate(&value).expect("exact i32 millisecond duration is compact");
            assert_eq!(slot.0 & TAG_MASK, DURATION);
            assert_eq!(slot.decode_immediate(), value);
        }
        for wide_nanos in [
            i64::MIN,
            (i64::from(i32::MIN) - 1) * NANOS_PER_MS,
            i64::from(i32::MIN) * NANOS_PER_MS - 1,
            i64::from(i32::MIN) * NANOS_PER_MS + 1,
            -NANOS_PER_MS - 1,
            -NANOS_PER_MS + 1,
            -999_999,
            -1,
            1,
            999_999,
            NANOS_PER_MS - 1,
            NANOS_PER_MS + 1,
            i64::from(i32::MAX) * NANOS_PER_MS - 1,
            i64::from(i32::MAX) * NANOS_PER_MS + 1,
            (i64::from(i32::MAX) + 1) * NANOS_PER_MS,
            i64::MAX,
        ] {
            assert!(
                Slot::immediate(&Value::Duration(ScriptDuration::from_nanos(wide_nanos))).is_none(),
                "nanos={wide_nanos} must widen to DURATION64 instead of truncating"
            );
        }

        // Differential equivalence between compact Slot::binary fast-path and reference vm::binary.
        let sample_ms = [
            i32::MIN,
            i32::MIN + 1,
            -1_000_000,
            -3,
            -1,
            0,
            1,
            3,
            1_000_000,
            i32::MAX - 1,
            i32::MAX,
        ];
        let ops = [
            B::Equal,
            B::NotEqual,
            B::Less,
            B::LessEqual,
            B::Greater,
            B::GreaterEqual,
            B::Add,
            B::Subtract,
            B::Divide,
            B::Multiply,
            B::Remainder,
        ];
        let assert_same_value = |actual: &Value, expected: &Value| match (actual, expected) {
            (Value::Number(x), Value::Number(y)) => {
                assert_eq!(x.to_bits(), y.to_bits(), "float bit mismatch: {x} vs {y}");
            }
            _ => assert_eq!(actual, expected),
        };

        for lhs_ms in sample_ms {
            let lhs_val = Value::Duration(ScriptDuration::from_nanos(
                i64::from(lhs_ms) * NANOS_PER_MS,
            ));
            let lhs_slot = Slot::immediate(&lhs_val).expect("compact lhs");
            for rhs_ms in sample_ms {
                let rhs_val = Value::Duration(ScriptDuration::from_nanos(
                    i64::from(rhs_ms) * NANOS_PER_MS,
                ));
                let rhs_slot = Slot::immediate(&rhs_val).expect("compact rhs");
                for op in ops {
                    let expected = crate::vm::binary(op, &lhs_val, &rhs_val);
                    match lhs_slot.binary(op, rhs_slot) {
                        Ok(Some(fast_slot)) => {
                            let expected_val = expected.unwrap_or_else(|err| {
                                panic!(
                                    "fast path succeeded for {lhs_ms}ms {op:?} {rhs_ms}ms, \
                                     but reference failed: {err:?}"
                                )
                            });
                            assert_same_value(&fast_slot.decode_immediate(), &expected_val);
                        }
                        Ok(None) => {
                            // Widening overflow (beyond i32 ms) or unsupported fast op
                            // falls back cleanly to vm::binary without silent wrapping.
                            if matches!(op, B::Add | B::Subtract) {
                                let expected_val = expected.expect("i32 ms +/- i32 ms fits in i64 ns");
                                assert!(
                                    Slot::immediate(&expected_val).is_none(),
                                    "Add/Subtract should only fall back when result exceeds compact i32 ms: \
                                     {lhs_ms}ms {op:?} {rhs_ms}ms -> {expected_val:?}"
                                );
                            }
                        }
                        Err(fast_err) => {
                            let expected_err = expected.expect_err("fast error must match reference error");
                            assert_eq!(fast_err, expected_err);
                        }
                    }
                }
            }
        }
    }
}
