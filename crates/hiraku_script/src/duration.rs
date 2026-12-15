//! Exact signed nanosecond durations, independent of host clock APIs.
use std::{error::Error, fmt};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScriptDuration(i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurationError {
    InvalidLiteral,
    Precision,
    Overflow,
    NonFinite,
    DivisionByZero,
}

impl fmt::Display for DurationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidLiteral => "invalid duration literal (expected decimal s or ms)",
            Self::Precision => "duration precision is finer than one nanosecond",
            Self::Overflow => "duration exceeds signed 64-bit nanoseconds",
            Self::NonFinite => "duration must be finite",
            Self::DivisionByZero => "duration division by zero",
        })
    }
}

impl Error for DurationError {}

impl ScriptDuration {
    pub const ZERO: Self = Self(0);

    pub const fn from_nanos(nanos: i64) -> Self {
        Self(nanos)
    }

    pub const fn as_nanos(self) -> i64 {
        self.0
    }

    pub fn from_seconds(seconds: f64) -> Result<Self, DurationError> {
        if !seconds.is_finite() {
            return Err(DurationError::NonFinite);
        }
        let (negative, mantissa, exponent) = Self::float_parts(seconds);
        Self::rounded_binary(u128::from(mantissa) * 1_000_000_000, exponent, negative)
    }

    pub fn as_seconds(self) -> f64 {
        self.0 as f64 / 1_000_000_000.0
    }

    fn float_parts(value: f64) -> (bool, u64, i32) {
        let bits = value.to_bits();
        let exponent = ((bits >> 52) & 0x7ff) as i32;
        let fraction = bits & ((1u64 << 52) - 1);
        if exponent == 0 {
            (bits >> 63 != 0, fraction, -1074)
        } else {
            (bits >> 63 != 0, fraction | (1u64 << 52), exponent - 1023 - 52)
        }
    }

    fn from_magnitude(magnitude: u128, negative: bool) -> Result<Self, DurationError> {
        let limit = if negative { 1u128 << 63 } else { i64::MAX as u128 };
        if magnitude > limit {
            return Err(DurationError::Overflow);
        }
        Ok(Self(if negative {
            if magnitude == 1u128 << 63 { i64::MIN } else { -(magnitude as i64) }
        } else {
            magnitude as i64
        }))
    }

    fn rounded_binary(magnitude: u128, exponent: i32, negative: bool) -> Result<Self, DurationError> {
        if magnitude == 0 {
            return Ok(Self::ZERO);
        }
        let rounded = if exponent >= 0 {
            let shift = exponent as u32;
            if shift >= 128 || magnitude > u128::MAX >> shift {
                return Err(DurationError::Overflow);
            }
            magnitude << shift
        } else {
            let shift = exponent.unsigned_abs();
            if shift >= 128 {
                0
            } else {
                let whole = magnitude >> shift;
                let fraction = magnitude & ((1u128 << shift) - 1);
                whole + u128::from(fraction >= 1u128 << (shift - 1))
            }
        };
        Self::from_magnitude(rounded, negative)
    }

    /// Parse decimal unit literals directly, without an intermediate float.
    pub fn parse_literal(literal: &str) -> Result<Self, DurationError> {
        let (decimal, unit_power) = if let Some(value) = literal.strip_suffix("ms") {
            (value, 6i128)
        } else if let Some(value) = literal.strip_suffix('s') {
            (value, 9i128)
        } else {
            return Err(DurationError::InvalidLiteral);
        };
        let (negative, decimal) = if let Some(value) = decimal.strip_prefix('-') {
            (true, value)
        } else if let Some(value) = decimal.strip_prefix('+') {
            (false, value)
        } else {
            (false, decimal)
        };
        let exponent_start = decimal.bytes().position(|b| b == b'e' || b == b'E');
        let (mantissa, exponent_text) = exponent_start.map_or((decimal, None), |index| {
            (&decimal[..index], Some(&decimal[index + 1..]))
        });
        let mut exponent = Some(0i128);
        let mut exponent_negative = false;
        if let Some(text) = exponent_text {
            let digits = if let Some(text) = text.strip_prefix('-') {
                exponent_negative = true;
                text
            } else {
                text.strip_prefix('+').unwrap_or(text)
            };
            let mut count = 0;
            for byte in digits.bytes() {
                if byte == b'_' {
                    continue;
                }
                if !byte.is_ascii_digit() {
                    return Err(DurationError::InvalidLiteral);
                }
                count += 1;
                exponent = exponent.and_then(|value| {
                    value.checked_mul(10)?.checked_add(i128::from(byte - b'0'))
                });
            }
            if count == 0 {
                return Err(DurationError::InvalidLiteral);
            }
        }
        let mut fractional = 0i128;
        let mut after_dot = false;
        let mut digits = 0usize;
        let mut significant = 0usize;
        let mut trailing_zeros = 0i128;
        for byte in mantissa.bytes() {
            match byte {
                b'_' => continue,
                b'.' if !after_dot => {
                    after_dot = true;
                    continue;
                }
                b'0'..=b'9' => {}
                _ => return Err(DurationError::InvalidLiteral),
            }
            digits += 1;
            fractional += i128::from(after_dot);
            if significant != 0 || byte != b'0' {
                significant += 1;
                trailing_zeros = if byte == b'0' { trailing_zeros + 1 } else { 0 };
            }
        }
        if digits == 0 {
            return Err(DurationError::InvalidLiteral);
        }
        if significant == 0 {
            return Ok(Self::ZERO);
        }
        let exponent = exponent.ok_or(if exponent_negative {
            DurationError::Precision
        } else {
            DurationError::Overflow
        })?;
        let exponent = if exponent_negative { -exponent } else { exponent };
        let power = exponent.checked_add(unit_power - fractional + trailing_zeros)
            .ok_or(if exponent_negative { DurationError::Precision } else { DurationError::Overflow })?;
        if power < 0 {
            return Err(DurationError::Precision);
        }
        let significant = significant as i128 - trailing_zeros;
        if power > 19 || significant > 19 - power {
            return Err(DurationError::Overflow);
        }
        let mut magnitude = 0u64;
        let mut remaining = significant;
        let mut started = false;
        for byte in mantissa.bytes().filter(u8::is_ascii_digit) {
            if !started && byte == b'0' {
                continue;
            }
            started = true;
            if remaining == 0 {
                break;
            }
            magnitude = magnitude.checked_mul(10)
                .and_then(|value| value.checked_add(u64::from(byte - b'0')))
                .ok_or(DurationError::Overflow)?;
            remaining -= 1;
        }
        magnitude = magnitude.checked_mul(10u64.pow(power as u32))
            .ok_or(DurationError::Overflow)?;
        let nanos = if negative {
            if magnitude == 1u64 << 63 {
                i64::MIN
            } else {
                -i64::try_from(magnitude).map_err(|_| DurationError::Overflow)?
            }
        } else {
            i64::try_from(magnitude).map_err(|_| DurationError::Overflow)?
        };
        Ok(Self(nanos))
    }

    pub fn checked_add(self, rhs: Self) -> Result<Self, DurationError> {
        self.0.checked_add(rhs.0).map(Self).ok_or(DurationError::Overflow)
    }

    pub fn checked_sub(self, rhs: Self) -> Result<Self, DurationError> {
        self.0.checked_sub(rhs.0).map(Self).ok_or(DurationError::Overflow)
    }

    pub fn checked_neg(self) -> Result<Self, DurationError> {
        self.0.checked_neg().map(Self).ok_or(DurationError::Overflow)
    }

    pub fn checked_mul_i64(self, scalar: i64) -> Result<Self, DurationError> {
        self.0.checked_mul(scalar).map(Self).ok_or(DurationError::Overflow)
    }

    pub fn checked_mul_u64(self, scalar: u64) -> Result<Self, DurationError> {
        i64::try_from(i128::from(self.0) * i128::from(scalar))
            .map(Self).map_err(|_| DurationError::Overflow)
    }

    pub fn checked_div_i64(self, scalar: i64) -> Result<Self, DurationError> {
        if scalar == 0 {
            return Err(DurationError::DivisionByZero);
        }
        self.0.checked_div(scalar).map(Self).ok_or(DurationError::Overflow)
    }

    pub fn checked_div_u64(self, scalar: u64) -> Result<Self, DurationError> {
        if scalar == 0 {
            return Err(DurationError::DivisionByZero);
        }
        Ok(Self((i128::from(self.0) / i128::from(scalar)) as i64))
    }

    pub fn checked_mul_f64(self, scalar: f64) -> Result<Self, DurationError> {
        if !scalar.is_finite() {
            return Err(DurationError::NonFinite);
        }
        let (negative, mantissa, exponent) = Self::float_parts(scalar);
        Self::rounded_binary(
            u128::from(self.0.unsigned_abs()) * u128::from(mantissa),
            exponent,
            (self.0 < 0) != negative,
        )
    }

    pub fn checked_div_f64(self, scalar: f64) -> Result<Self, DurationError> {
        if !scalar.is_finite() {
            return Err(DurationError::NonFinite);
        }
        if scalar == 0.0 {
            return Err(DurationError::DivisionByZero);
        }
        let (negative, mantissa, exponent) = Self::float_parts(scalar);
        let mut numerator = u128::from(self.0.unsigned_abs());
        let mut denominator = u128::from(mantissa);
        if numerator == 0 {
            return Ok(Self::ZERO);
        }
        if exponent >= 0 {
            let shift = exponent as u32;
            if shift >= 128 || denominator > u128::MAX >> shift {
                return Ok(Self::ZERO);
            }
            denominator <<= shift;
        } else {
            let shift = exponent.unsigned_abs();
            if shift >= 128 || numerator > u128::MAX >> shift {
                return Err(DurationError::Overflow);
            }
            numerator <<= shift;
        }
        let whole = numerator / denominator;
        let remainder = numerator % denominator;
        Self::from_magnitude(
            whole + u128::from(remainder >= denominator - remainder),
            (self.0 < 0) != negative,
        )
    }
}

impl fmt::Display for ScriptDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 % 1_000_000_000 == 0 {
            return write!(f, "{}s", self.0 / 1_000_000_000);
        }
        if self.0 % 1_000_000 == 0 {
            return write!(f, "{}ms", self.0 / 1_000_000);
        }
        let magnitude = self.0.unsigned_abs();
        if self.0 < 0 {
            f.write_str("-")?;
        }
        let mut fraction = magnitude % 1_000_000_000;
        let mut width = 9;
        while fraction % 10 == 0 {
            fraction /= 10;
            width -= 1;
        }
        write!(f, "{}.{fraction:0width$}s", magnitude / 1_000_000_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_exact_literals_and_display() {
        for (literal, nanos) in [
            ("300ms", 300_000_000), ("0.3s", 300_000_000),
            ("1_2.345_678_901s", 12_345_678_901), ("1e-9s", 1),
            ("10e-7ms", 1), ("9223372036.854775807s", i64::MAX),
            ("-9223372036.854775808s", i64::MIN),
        ] {
            let value = ScriptDuration::parse_literal(literal).expect(literal);
            assert_eq!(value.as_nanos(), nanos, "{literal}");
            assert_eq!(ScriptDuration::parse_literal(&value.to_string()), Ok(value));
        }
        assert_eq!(ScriptDuration::parse_literal("1e-10s"), Err(DurationError::Precision));
        assert_eq!(ScriptDuration::parse_literal("9223372036.854775808s"), Err(DurationError::Overflow));
        assert_eq!(ScriptDuration::parse_literal("-9223372036.854775809s"), Err(DurationError::Overflow));
        assert_eq!(ScriptDuration::parse_literal("100000000000000000000000000e-26s"), Ok(ScriptDuration::from_nanos(1_000_000_000)));
        assert_eq!(ScriptDuration::parse_literal("1e170141183460469231731687303715884105718s"), Err(DurationError::Overflow));
        assert_eq!(ScriptDuration::parse_literal("1e-170141183460469231731687303715884105728s"), Err(DurationError::Precision));
        assert_eq!(ScriptDuration::parse_literal("0e9999999999999999999999999999999999999999s"), Ok(ScriptDuration::ZERO));
    }

    #[test]
    fn duration_checked_scaling_and_seconds() {
        let max = ScriptDuration::from_nanos(i64::MAX);
        let min = ScriptDuration::from_nanos(i64::MIN);
        assert_eq!(max.checked_add(ScriptDuration::from_nanos(1)), Err(DurationError::Overflow));
        assert_eq!(min.checked_neg(), Err(DurationError::Overflow));
        assert_eq!(min.checked_div_i64(-1), Err(DurationError::Overflow));
        assert_eq!(min.checked_mul_u64(1), Ok(min));
        assert_eq!(max.checked_div_u64(u64::MAX), Ok(ScriptDuration::ZERO));
        assert_eq!(max.checked_mul_f64(1.0), Ok(max));
        assert_eq!(max.checked_div_f64(1.0), Ok(max));
        assert_eq!(min.checked_mul_f64(-1.0), Err(DurationError::Overflow));
        assert_eq!(ScriptDuration::from_nanos(3).checked_mul_f64(0.5), Ok(ScriptDuration::from_nanos(2)));
        assert_eq!(ScriptDuration::from_nanos(-3).checked_div_f64(2.0), Ok(ScriptDuration::from_nanos(-2)));
        assert_eq!(max.checked_div_f64(f64::MAX), Ok(ScriptDuration::ZERO));
        assert_eq!(max.checked_mul_f64(f64::MIN_POSITIVE), Ok(ScriptDuration::ZERO));
        assert_eq!(max.checked_div_f64(f64::MIN_POSITIVE), Err(DurationError::Overflow));
        assert_eq!(ScriptDuration::from_seconds(0.0000000005), Ok(ScriptDuration::from_nanos(1)));
        assert_eq!(ScriptDuration::from_seconds(-0.0000000005), Ok(ScriptDuration::from_nanos(-1)));
        assert_eq!(ScriptDuration::from_seconds(f64::NAN), Err(DurationError::NonFinite));
        assert_eq!(ScriptDuration::from_seconds(f64::INFINITY), Err(DurationError::NonFinite));
        assert_eq!(ScriptDuration::from_seconds(9_223_372_037.0), Err(DurationError::Overflow));
    }
}
