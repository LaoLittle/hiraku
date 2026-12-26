//! Authoring soft/hard numeric bounds and host runtime contracts (§2.2, §6.2).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::literal::NumericLiteral;

/// Validation error reported when constructing or verifying a schema or bundle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaValidationError {
    pub message: String,
}

impl SchemaValidationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for SchemaValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SchemaValidationError {}

/// Physical or display unit associated with a [`NumericRange`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PropertyUnit {
    #[default]
    None,
    Pixels,
    Percent,
    Degrees,
    Seconds,
    Milliseconds,
    Multiplier,
    Stops,
    Meters,
}

/// Blender-style dual-tier soft (scrubbing/slider) and hard (direct entry/lint) numeric bounds (§6.2).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericRange {
    /// Comfortable scrubbing and slider fill interval.
    pub soft_min: Option<f64>,
    pub soft_max: Option<f64>,
    /// Hard authoring limits for keyboard entry and project linting (`None` means unbounded).
    pub hard_min: Option<f64>,
    pub hard_max: Option<f64>,
    /// Real physical-unit step (`> 0.0`, finite).
    pub step: f64,
    /// Display formatting precision when actively scrubbing (`None` leaves default formatting).
    pub precision: Option<u8>,
    pub unit: PropertyUnit,
}

impl NumericRange {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if !self.step.is_finite() || self.step <= 0.0 {
            return Err(SchemaValidationError::new(format!(
                "NumericRange.step must be finite and > 0, got {}",
                self.step
            )));
        }
        for (name, bound) in [
            ("soft_min", self.soft_min),
            ("soft_max", self.soft_max),
            ("hard_min", self.hard_min),
            ("hard_max", self.hard_max),
        ] {
            if let Some(value) = bound
                && !value.is_finite()
            {
                return Err(SchemaValidationError::new(format!(
                    "NumericRange.{name} must be finite, got {value}"
                )));
            }
        }
        if let (Some(soft_min), Some(soft_max)) = (self.soft_min, self.soft_max)
            && soft_min > soft_max
        {
            return Err(SchemaValidationError::new(format!(
                "NumericRange soft_min ({soft_min}) must be <= soft_max ({soft_max})"
            )));
        }
        if let (Some(hard_min), Some(hard_max)) = (self.hard_min, self.hard_max)
            && hard_min > hard_max
        {
            return Err(SchemaValidationError::new(format!(
                "NumericRange hard_min ({hard_min}) must be <= hard_max ({hard_max})"
            )));
        }
        if let Some(hard_min) = self.hard_min {
            if let Some(soft_min) = self.soft_min
                && soft_min < hard_min
            {
                return Err(SchemaValidationError::new(format!(
                    "NumericRange soft_min ({soft_min}) must not be below hard_min ({hard_min})"
                )));
            }
            if let Some(soft_max) = self.soft_max
                && soft_max < hard_min
            {
                return Err(SchemaValidationError::new(format!(
                    "NumericRange soft_max ({soft_max}) must not be below hard_min ({hard_min})"
                )));
            }
        }
        if let Some(hard_max) = self.hard_max {
            if let Some(soft_max) = self.soft_max
                && soft_max > hard_max
            {
                return Err(SchemaValidationError::new(format!(
                    "NumericRange soft_max ({soft_max}) must not exceed hard_max ({hard_max})"
                )));
            }
            if let Some(soft_min) = self.soft_min
                && soft_min > hard_max
            {
                return Err(SchemaValidationError::new(format!(
                    "NumericRange soft_min ({soft_min}) must not exceed hard_max ({hard_max})"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_for_integer_domain(&self) -> Result<(), SchemaValidationError> {
        self.validate()?;
        if let Some(precision) = self.precision
            && precision > 0
        {
            return Err(SchemaValidationError::new(format!(
                "integer NumericRange cannot specify non-zero fractional precision ({precision})"
            )));
        }
        if self.step.fract() != 0.0 {
            return Err(SchemaValidationError::new(format!(
                "integer NumericRange.step must be a whole integer, got {}",
                self.step
            )));
        }
        Ok(())
    }
}

/// Real engine/runtime acceptance contract (e.g. `sound.rs` `0.0..=1.0` gain check) (§2.2).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericContract {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub allow_nan: bool,
}

impl NumericContract {
    pub const fn bounded(min: f64, max: f64) -> Self {
        Self {
            min: Some(min),
            max: Some(max),
            allow_nan: false,
        }
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if let Some(min) = self.min
            && !min.is_finite()
        {
            return Err(SchemaValidationError::new(format!(
                "NumericContract.min must be finite, got {min}"
            )));
        }
        if let Some(max) = self.max
            && !max.is_finite()
        {
            return Err(SchemaValidationError::new(format!(
                "NumericContract.max must be finite, got {max}"
            )));
        }
        if let (Some(min), Some(max)) = (self.min, self.max)
            && min > max
        {
            return Err(SchemaValidationError::new(format!(
                "NumericContract min ({min}) must be <= max ({max})"
            )));
        }
        Ok(())
    }

    pub fn accepts_f64(&self, value: f64) -> bool {
        if value.is_nan() {
            return self.allow_nan;
        }
        if !value.is_finite() {
            return false;
        }
        if let Some(min) = self.min
            && value < min
        {
            return false;
        }
        if let Some(max) = self.max
            && value > max
        {
            return false;
        }
        true
    }

    pub fn accepts_literal(&self, literal: NumericLiteral) -> bool {
        match literal {
            NumericLiteral::Float(v) | NumericLiteral::DurationMs(v) => self.accepts_f64(v),
            NumericLiteral::Int(_) | NumericLiteral::UInt(_) => {
                if let Some(min) = self.min
                    && literal.partial_cmp_numeric(NumericLiteral::Float(min))
                        == Some(std::cmp::Ordering::Less)
                {
                    return false;
                }
                if let Some(max) = self.max
                    && literal.partial_cmp_numeric(NumericLiteral::Float(max))
                        == Some(std::cmp::Ordering::Greater)
                {
                    return false;
                }
                true
            }
        }
    }
}

/// Combined authoring numeric range and optional runtime acceptance contract (§2.2).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericPolicy {
    pub authoring: NumericRange,
    pub runtime_contract: Option<NumericContract>,
}

impl NumericPolicy {
    pub const fn authoring_only(authoring: NumericRange) -> Self {
        Self {
            authoring,
            runtime_contract: None,
        }
    }

    pub const fn with_contract(authoring: NumericRange, contract: NumericContract) -> Self {
        Self {
            authoring,
            runtime_contract: Some(contract),
        }
    }

    /// Validates that `step > 0`, all bounds are finite, `soft` lies inside `hard`, and `hard`
    /// never exceeds `runtime_contract` when a runtime contract is declared (§2.2, §6.2).
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        self.authoring.validate()?;
        if let Some(contract) = &self.runtime_contract {
            contract.validate()?;
            if let Some(contract_min) = contract.min {
                match self.authoring.hard_min {
                    Some(hard_min) if hard_min >= contract_min => {}
                    Some(hard_min) => {
                        return Err(SchemaValidationError::new(format!(
                            "NumericPolicy authoring hard_min ({hard_min}) violates runtime_contract min ({contract_min})"
                        )));
                    }
                    None => {
                        return Err(SchemaValidationError::new(format!(
                            "NumericPolicy authoring hard_min is unbounded, violating runtime_contract min ({contract_min})"
                        )));
                    }
                }
            }
            if let Some(contract_max) = contract.max {
                match self.authoring.hard_max {
                    Some(hard_max) if hard_max <= contract_max => {}
                    Some(hard_max) => {
                        return Err(SchemaValidationError::new(format!(
                            "NumericPolicy authoring hard_max ({hard_max}) violates runtime_contract max ({contract_max})"
                        )));
                    }
                    None => {
                        return Err(SchemaValidationError::new(format!(
                            "NumericPolicy authoring hard_max is unbounded, violating runtime_contract max ({contract_max})"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}
