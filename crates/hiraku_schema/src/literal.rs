//! Precision-preserving typed numeric and property literals (§6.2).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::{dimension::DimensionValue, numeric::SchemaValidationError};

/// Source syntax convention for duration literals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DurationSyntax {
    /// HKS unit-suffixed durations such as `300ms` or `0.5s`.
    #[default]
    HksSuffixed,
    /// Plain numeric seconds (e.g. HSON data fields).
    PlainSeconds,
    /// Plain numeric milliseconds (e.g. HSON data fields).
    PlainMilliseconds,
}

/// Exact typed numeric literal preventing large `i64`/`u64` values (e.g. `9007199254740993`)
/// from losing precision through `f64` conversion (§6.2).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum NumericLiteral {
    Int(i64),
    UInt(u64),
    Float(f64),
    DurationMs(f64),
}

impl NumericLiteral {
    pub fn is_finite(self) -> bool {
        match self {
            Self::Int(_) | Self::UInt(_) => true,
            Self::Float(v) | Self::DurationMs(v) => v.is_finite(),
        }
    }

    pub fn validate(self) -> Result<(), SchemaValidationError> {
        if !self.is_finite() {
            return Err(SchemaValidationError::new(
                "NumericLiteral float and duration values must be finite",
            ));
        }
        Ok(())
    }

    /// Exact `i64` extraction without routing through `f64`.
    pub fn as_i64_exact(self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(v),
            Self::UInt(v) => i64::try_from(v).ok(),
            Self::Float(_) | Self::DurationMs(_) => None,
        }
    }

    /// Exact `u64` extraction without routing through `f64`.
    pub fn as_u64_exact(self) -> Option<u64> {
        match self {
            Self::UInt(v) => Some(v),
            Self::Int(v) => u64::try_from(v).ok(),
            Self::Float(_) | Self::DurationMs(_) => None,
        }
    }

    /// Returns `Some(f64)` only if the value can be represented in IEEE-754 `f64` with zero
    /// integer rounding loss (`|v| <= 2^53` for integers, or finite `Float`/`DurationMs`).
    pub fn as_f64_exact(self) -> Option<f64> {
        match self {
            Self::Int(v) => {
                let cast = v as f64;
                (cast.is_finite() && (cast as i128) == i128::from(v)).then_some(cast)
            }
            Self::UInt(v) => {
                let cast = v as f64;
                (cast.is_finite() && (cast as u128) == u128::from(v)).then_some(cast)
            }
            Self::Float(v) | Self::DurationMs(v) => v.is_finite().then_some(v),
        }
    }

    /// Lossy `f64` projection intended solely for UI slider/scrub visual positioning.
    pub fn to_lossy_f64(self) -> f64 {
        match self {
            Self::Int(v) => v as f64,
            Self::UInt(v) => v as f64,
            Self::Float(v) | Self::DurationMs(v) => v,
        }
    }

    /// Exact total-order comparison across `Int`, `UInt`, `Float`, and `DurationMs`.
    /// Returns `None` if either operand is `NaN`.
    pub fn partial_cmp_numeric(self, other: Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            (Self::UInt(a), Self::UInt(b)) => Some(a.cmp(&b)),
            (Self::Int(a), Self::UInt(b)) => Some(i128::from(a).cmp(&i128::from(b))),
            (Self::UInt(a), Self::Int(b)) => Some(i128::from(a).cmp(&i128::from(b))),
            (Self::Int(a), Self::Float(b) | Self::DurationMs(b)) => cmp_i128_f64(i128::from(a), b),
            (Self::UInt(a), Self::Float(b) | Self::DurationMs(b)) => cmp_i128_f64(i128::from(a), b),
            (Self::Float(a) | Self::DurationMs(a), Self::Int(b)) => {
                cmp_i128_f64(i128::from(b), a).map(std::cmp::Ordering::reverse)
            }
            (Self::Float(a) | Self::DurationMs(a), Self::UInt(b)) => {
                cmp_i128_f64(i128::from(b), a).map(std::cmp::Ordering::reverse)
            }
            (Self::Float(a) | Self::DurationMs(a), Self::Float(b) | Self::DurationMs(b)) => {
                a.partial_cmp(&b)
            }
        }
    }
}

/// Exact comparison between a signed 128-bit integer and an IEEE-754 `f64` without rounding `int`
/// to `f64`.
fn cmp_i128_f64(int_val: i128, float_val: f64) -> Option<std::cmp::Ordering> {
    if float_val.is_nan() {
        return None;
    }
    if float_val == f64::INFINITY {
        return Some(std::cmp::Ordering::Less);
    }
    if float_val == f64::NEG_INFINITY {
        return Some(std::cmp::Ordering::Greater);
    }
    // `i128::MAX` is ~1.7e38; any finite `f64` >= 2^127 is strictly greater than all `i128`,
    // and any finite `f64` < -2^127 is strictly less than all `i128`.
    let upper = 170_141_183_460_469_231_731_687_303_715_884_105_728.0_f64; // 2^127
    if float_val >= upper {
        return Some(std::cmp::Ordering::Less);
    }
    if float_val < -upper {
        return Some(std::cmp::Ordering::Greater);
    }
    let trunc = float_val.trunc();
    // For |trunc| >= 2^53, `trunc` is already an exact integer in IEEE-754 binary64; convert via
    // bit decomposition when above i64 precision so no bits are lost.
    let float_int = exact_f64_int_to_i128(trunc);
    match int_val.cmp(&float_int) {
        std::cmp::Ordering::Equal => {
            let fract = float_val - trunc;
            if fract > 0.0 {
                Some(std::cmp::Ordering::Less)
            } else if fract < 0.0 {
                Some(std::cmp::Ordering::Greater)
            } else {
                Some(std::cmp::Ordering::Equal)
            }
        }
        non_eq => Some(non_eq),
    }
}

/// Converts a finite integral `f64` in `[-2^127, 2^127)` into its exact `i128` value.
fn exact_f64_int_to_i128(integral: f64) -> i128 {
    if integral == 0.0 {
        return 0;
    }
    let bits = integral.to_bits();
    let negative = (bits >> 63) != 0;
    let biased_exp = ((bits >> 52) & 0x7ff) as i32;
    let mantissa = ((bits & ((1_u64 << 52) - 1)) | (1_u64 << 52)) as u128;
    let exp = biased_exp - 1023 - 52;
    let magnitude: u128 = if exp >= 0 {
        mantissa << exp
    } else {
        mantissa >> (-exp)
    };
    if negative {
        if magnitude == (1_u128 << 127) {
            i128::MIN
        } else {
            -(magnitude as i128)
        }
    } else {
        magnitude as i128
    }
}

/// Pure-data constant property literal used across semantic defaults, UI suggestions, quick-picks,
/// and three-valued [`crate::ConditionExpr`] predicates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PropertyLiteral {
    Null,
    Bool(bool),
    Number(NumericLiteral),
    String(String),
    /// Single-axis UI layout dimension literal (`fit`, `fill`, `px`, `pct`, `vw`, `vh`).
    Dimension(DimensionValue),
    /// Enum / symbol literal (e.g. `.linear`, `BlendSpace.srgb`, or payload `.abs(120, 340)`).
    Enum {
        type_name: Option<String>,
        variant: String,
        payload: Vec<PropertyLiteral>,
    },
    /// Fixed-dimension numeric vector or color channels preserving exact [`NumericLiteral`] values.
    Vector(Vec<NumericLiteral>),
    /// Homogeneous or tuple sequence literal.
    List(Vec<PropertyLiteral>),
    /// Ordered record / map literal.
    Record(IndexMap<String, PropertyLiteral>),
}

impl PropertyLiteral {
    pub const fn bool(value: bool) -> Self {
        Self::Bool(value)
    }

    pub const fn int(value: i64) -> Self {
        Self::Number(NumericLiteral::Int(value))
    }

    pub const fn uint(value: u64) -> Self {
        Self::Number(NumericLiteral::UInt(value))
    }

    pub const fn float(value: f64) -> Self {
        Self::Number(NumericLiteral::Float(value))
    }

    pub const fn duration_ms(value: f64) -> Self {
        Self::Number(NumericLiteral::DurationMs(value))
    }

    pub fn string(value: impl Into<String>) -> Self {
        Self::String(value.into())
    }

    pub const fn dimension(value: DimensionValue) -> Self {
        Self::Dimension(value)
    }

    pub const fn dim_fit() -> Self {
        Self::Dimension(DimensionValue::Fit)
    }

    pub const fn dim_fill() -> Self {
        Self::Dimension(DimensionValue::Fill)
    }

    pub const fn dim_px(value: f64) -> Self {
        Self::Dimension(DimensionValue::Px(value))
    }

    pub const fn dim_pct(value: f64) -> Self {
        Self::Dimension(DimensionValue::Pct(value))
    }

    pub const fn dim_vw(value: f64) -> Self {
        Self::Dimension(DimensionValue::Vw(value))
    }

    pub const fn dim_vh(value: f64) -> Self {
        Self::Dimension(DimensionValue::Vh(value))
    }

    pub fn as_dimension(&self) -> Option<DimensionValue> {
        DimensionValue::from_property_literal(self)
    }

    pub fn unit_enum(variant: impl Into<String>) -> Self {
        Self::Enum {
            type_name: None,
            variant: variant.into(),
            payload: Vec::new(),
        }
    }

    pub fn qualified_enum(type_name: impl Into<String>, variant: impl Into<String>) -> Self {
        Self::Enum {
            type_name: Some(type_name.into()),
            variant: variant.into(),
            payload: Vec::new(),
        }
    }

    pub const fn as_number(&self) -> Option<NumericLiteral> {
        match self {
            Self::Number(num) => Some(*num),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        match self {
            Self::Null | Self::Bool(_) | Self::String(_) => Ok(()),
            Self::Number(num) => num.validate(),
            Self::Dimension(dim) => dim.validate(),
            Self::Enum {
                variant, payload, ..
            } => {
                if variant.trim().is_empty() {
                    return Err(SchemaValidationError::new(
                        "PropertyLiteral::Enum variant must not be empty",
                    ));
                }
                for item in payload {
                    item.validate()?;
                }
                Ok(())
            }
            Self::Vector(channels) => {
                for channel in channels {
                    channel.validate()?;
                }
                Ok(())
            }
            Self::List(items) => {
                for item in items {
                    item.validate()?;
                }
                Ok(())
            }
            Self::Record(entries) => {
                for value in entries.values() {
                    value.validate()?;
                }
                Ok(())
            }
        }
    }
}
