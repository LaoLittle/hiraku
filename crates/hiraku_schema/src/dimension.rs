//! Single-axis UI layout dimension domain, units, constraints, and HKS spelling helpers (0.5.0).
//!
//! Represents Hiraku 0.5.0's `Dim = Int | Float | Length` (`fit`, `fill`, `px(Float)`,
//! `pct(Float)`, `vw(Float)`, `vh(Float)`) as a first-class pure-data schema concept so
//! `hiraku_engine`'s `authoring_schema` and `hiraku_editor`'s Universal Inspector can render a
//! dedicated single-row Dimension Drawer instead of a nested 3-branch Union.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    literal::{NumericLiteral, PropertyLiteral},
    numeric::{PropertyUnit, SchemaValidationError},
};

/// Single-axis UI dimension unit corresponding to Hiraku 0.5.0 `Length` variants.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum DimensionUnit {
    /// Intrinsic content sizing (`Length.fit` -> `Val::Auto`).
    Fit,
    /// 100% of parent containing block on this axis (`Length.fill` -> `Val::Percent(100.0)`).
    Fill,
    /// Logical pixels (bare `Int`/`Float` or `.px(Float)` -> `Val::Px(v)`).
    #[default]
    Px,
    /// Percentage of parent containing block on this axis (`.pct(Float)` -> `Val::Percent(v)`).
    Pct,
    /// Percentage of final UI render-target width (`.vw(Float)` -> `Val::Vw(v)`).
    Vw,
    /// Percentage of final UI render-target height (`.vh(Float)` -> `Val::Vh(v)`).
    Vh,
}

impl DimensionUnit {
    /// All six dimension units in canonical UI selector order.
    pub const ALL: [Self; 6] = [
        Self::Fit,
        Self::Fill,
        Self::Px,
        Self::Pct,
        Self::Vw,
        Self::Vh,
    ];

    /// The four numeric dimension units (excluding keyword-only `Fit` and `Fill`).
    pub const NUMERIC_ONLY: [Self; 4] = [Self::Px, Self::Pct, Self::Vw, Self::Vh];

    /// True for keyword units (`Fit`, `Fill`) that carry no numeric payload.
    pub const fn is_keyword(self) -> bool {
        matches!(self, Self::Fit | Self::Fill)
    }

    /// True for numeric units (`Px`, `Pct`, `Vw`, `Vh`) that carry an `f64` payload.
    pub const fn takes_number(self) -> bool {
        !self.is_keyword()
    }

    /// Canonical HKS `Length` enum variant name (`"fit"`, `"fill"`, `"px"`, `"pct"`, `"vw"`, `"vh"`).
    pub const fn variant_name(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
            Self::Px => "px",
            Self::Pct => "pct",
            Self::Vw => "vw",
            Self::Vh => "vh",
        }
    }

    /// Compact pill label displayed in single-row inspector controls.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
            Self::Px => "px",
            Self::Pct => "%",
            Self::Vw => "vw",
            Self::Vh => "vh",
        }
    }

    /// Descriptive label displayed in unit dropdown menus.
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Fit => "Fit",
            Self::Fill => "Fill",
            Self::Px => "px",
            Self::Pct => "% Parent",
            Self::Vw => "vw",
            Self::Vh => "vh",
        }
    }

    /// Parses a `Length` variant identifier (optionally prefixed with `.` or `Length.`).
    pub fn from_variant_name(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix("Length.")
            .or_else(|| trimmed.strip_prefix('.'))
            .unwrap_or(trimmed);
        match stripped {
            "fit" => Some(Self::Fit),
            "fill" => Some(Self::Fill),
            "px" => Some(Self::Px),
            "pct" => Some(Self::Pct),
            "vw" => Some(Self::Vw),
            "vh" => Some(Self::Vh),
            _ => None,
        }
    }

    /// Parses either a short UI label (`"%"`, `"px"`, `"fit"`, …) or canonical variant name.
    pub fn from_short_label(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fit" => Some(Self::Fit),
            "fill" => Some(Self::Fill),
            "px" => Some(Self::Px),
            "%" | "pct" | "% parent" => Some(Self::Pct),
            "vw" => Some(Self::Vw),
            "vh" => Some(Self::Vh),
            _ => None,
        }
    }

    /// Maps numeric units that have a corresponding [`PropertyUnit`] (`Px`, `Pct`).
    pub const fn to_property_unit(self) -> Option<PropertyUnit> {
        match self {
            Self::Px => Some(PropertyUnit::Pixels),
            Self::Pct => Some(PropertyUnit::Percent),
            Self::Fit | Self::Fill | Self::Vw | Self::Vh => None,
        }
    }
}

impl fmt::Display for DimensionUnit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.short_label())
    }
}

/// Property-role constraints restricting which [`DimensionUnit`]s and sign ranges are legal.
///
/// Reflects the 0.5.0 UI Layout RFC validation rules:
/// - Size properties (`.size`, `.width`, `.height`): all units (`fit`/`fill`/`px`/`pct`/`vw`/`vh`), `>= 0`.
/// - Min/Max bounds (`.minSize`, `.maxSize`): numeric units only (`px`/`pct`/`vw`/`vh`), `>= 0`.
/// - Absolute position (`.position(x:, y:)`): numeric units only (`px`/`pct`/`vw`/`vh`), negative allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DimensionConstraints {
    pub allow_fit: bool,
    pub allow_fill: bool,
    pub allow_negative: bool,
}

impl Default for DimensionConstraints {
    fn default() -> Self {
        Self::size()
    }
}

impl DimensionConstraints {
    /// Constraints for `.size`, `.width`, and `.height` (all units, non-negative).
    pub const fn size() -> Self {
        Self {
            allow_fit: true,
            allow_fill: true,
            allow_negative: false,
        }
    }

    /// Constraints for `.minSize` and `.maxSize` (no `fit`/`fill`, non-negative).
    pub const fn bounds() -> Self {
        Self {
            allow_fit: false,
            allow_fill: false,
            allow_negative: false,
        }
    }

    /// Constraints for `.position(x:, y:)` (no `fit`/`fill`, negative values allowed).
    pub const fn position() -> Self {
        Self {
            allow_fit: false,
            allow_fill: false,
            allow_negative: true,
        }
    }

    /// Returns `true` when `unit` is permitted under these constraints.
    pub const fn allows_unit(self, unit: DimensionUnit) -> bool {
        match unit {
            DimensionUnit::Fit => self.allow_fit,
            DimensionUnit::Fill => self.allow_fill,
            DimensionUnit::Px | DimensionUnit::Pct | DimensionUnit::Vw | DimensionUnit::Vh => true,
        }
    }

    /// Ordered list of permitted [`DimensionUnit`]s for populating unit selectors.
    pub fn allowed_units(self) -> Vec<DimensionUnit> {
        DimensionUnit::ALL
            .into_iter()
            .filter(|unit| self.allows_unit(*unit))
            .collect()
    }

    /// Validates `value` against finiteness, allowed unit, and non-negativity rules.
    pub fn validate_value(self, value: DimensionValue) -> Result<(), SchemaValidationError> {
        value.validate()?;
        let unit = value.unit();
        if !self.allows_unit(unit) {
            return Err(SchemaValidationError::new(format!(
                "Dimension unit `.{}` is not allowed for this property",
                unit.variant_name()
            )));
        }
        if !self.allow_negative
            && let Some(number) = value.numeric_value()
            && number < 0.0
        {
            return Err(SchemaValidationError::new(format!(
                "Dimension value `{}` must be >= 0 for this property",
                value.to_hks_canonical()
            )));
        }
        Ok(())
    }
}

/// Preferred source syntax for pixel dimensions (`320` vs `.px(320)` vs `Length.px(320)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DimensionPxSpelling {
    /// Bare numeric literal (`320`, `12.5`) — canonical Hiraku 0.5.0 `Dim` spelling.
    #[default]
    BareNumber,
    /// Dot-shorthand constructor (`.px(320)`).
    DotPx,
    /// Type-qualified constructor (`Length.px(320)`).
    QualifiedPx,
}

/// Preferred enum qualifier syntax for `Length` variants (`.pct(80)` vs `Length.pct(80)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DimensionEnumQualifier {
    /// Leading-dot shorthand (`.fit`, `.fill`, `.pct(80)`, `.vw(85)`, `.vh(24)`).
    #[default]
    DotShorthand,
    /// Explicit `Length.` qualification (`Length.fit`, `Length.pct(80)`, …).
    TypeQualified,
}

/// Source-code spelling preferences preserved during round-trip Inspector edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DimensionSpelling {
    pub px: DimensionPxSpelling,
    pub qualifier: DimensionEnumQualifier,
}

impl DimensionSpelling {
    /// Canonical Hiraku 0.5.0 spelling (`320`, `.fit`, `.fill`, `.pct(80)`, `.vw(85)`, `.vh(24)`).
    pub const fn canonical() -> Self {
        Self {
            px: DimensionPxSpelling::BareNumber,
            qualifier: DimensionEnumQualifier::DotShorthand,
        }
    }

    /// Detects spelling preferences from an existing raw HKS argument snippet.
    pub fn detect_from_raw(raw: &str) -> Self {
        DimensionValue::parse_hks_with_spelling(raw)
            .map(|(_, spelling)| spelling)
            .unwrap_or_else(Self::canonical)
    }
}

/// First-class single-axis UI layout dimension literal (`Dim = Int | Float | Length`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum DimensionValue {
    Fit,
    Fill,
    Px(f64),
    Pct(f64),
    Vw(f64),
    Vh(f64),
}

impl DimensionValue {
    pub const fn fit() -> Self {
        Self::Fit
    }

    pub const fn fill() -> Self {
        Self::Fill
    }

    pub const fn px(value: f64) -> Self {
        Self::Px(value)
    }

    pub const fn pct(value: f64) -> Self {
        Self::Pct(value)
    }

    pub const fn vw(value: f64) -> Self {
        Self::Vw(value)
    }

    pub const fn vh(value: f64) -> Self {
        Self::Vh(value)
    }

    /// Constructs a [`DimensionValue`] from a [`DimensionUnit`] and numeric magnitude.
    ///
    /// For keyword units (`Fit`, `Fill`), `number` is ignored.
    pub const fn from_unit(unit: DimensionUnit, number: f64) -> Self {
        match unit {
            DimensionUnit::Fit => Self::Fit,
            DimensionUnit::Fill => Self::Fill,
            DimensionUnit::Px => Self::Px(number),
            DimensionUnit::Pct => Self::Pct(number),
            DimensionUnit::Vw => Self::Vw(number),
            DimensionUnit::Vh => Self::Vh(number),
        }
    }

    /// Returns the unit discriminant of this dimension.
    pub const fn unit(self) -> DimensionUnit {
        match self {
            Self::Fit => DimensionUnit::Fit,
            Self::Fill => DimensionUnit::Fill,
            Self::Px(_) => DimensionUnit::Px,
            Self::Pct(_) => DimensionUnit::Pct,
            Self::Vw(_) => DimensionUnit::Vw,
            Self::Vh(_) => DimensionUnit::Vh,
        }
    }

    /// Returns `Some(number)` for numeric variants (`Px`/`Pct`/`Vw`/`Vh`) and `None` for `Fit`/`Fill`.
    pub const fn numeric_value(self) -> Option<f64> {
        match self {
            Self::Fit | Self::Fill => None,
            Self::Px(v) | Self::Pct(v) | Self::Vw(v) | Self::Vh(v) => Some(v),
        }
    }

    /// True when this dimension is `Fit` or `Fill`.
    pub const fn is_keyword(self) -> bool {
        self.unit().is_keyword()
    }

    /// True when any numeric payload is finite (always true for `Fit`/`Fill`).
    pub fn is_finite(self) -> bool {
        self.numeric_value().is_none_or(f64::is_finite)
    }

    /// Validates that numeric payloads are finite.
    pub fn validate(self) -> Result<(), SchemaValidationError> {
        if !self.is_finite() {
            return Err(SchemaValidationError::new(
                "DimensionValue numeric payload must be finite",
            ));
        }
        Ok(())
    }

    /// Validates this value against `constraints`.
    pub fn validate_with_constraints(
        self,
        constraints: DimensionConstraints,
    ) -> Result<(), SchemaValidationError> {
        constraints.validate_value(self)
    }

    /// Formats using Hiraku 0.5.0 canonical `Dim` spelling:
    /// `320`, `12.5`, `.fit`, `.fill`, `.pct(80)`, `.vw(85)`, `.vh(24)`.
    pub fn to_hks_canonical(self) -> String {
        self.to_hks_with_spelling(DimensionSpelling::canonical())
    }

    /// Formats using explicit [`DimensionSpelling`] preferences.
    pub fn to_hks_with_spelling(self, spelling: DimensionSpelling) -> String {
        let prefix = match spelling.qualifier {
            DimensionEnumQualifier::DotShorthand => ".",
            DimensionEnumQualifier::TypeQualified => "Length.",
        };
        match self {
            Self::Fit => format!("{prefix}fit"),
            Self::Fill => format!("{prefix}fill"),
            Self::Px(v) => {
                let num = format_dimension_number(v);
                match spelling.px {
                    DimensionPxSpelling::BareNumber => num,
                    DimensionPxSpelling::DotPx => format!(".px({num})"),
                    DimensionPxSpelling::QualifiedPx => format!("Length.px({num})"),
                }
            }
            Self::Pct(v) => format!("{prefix}pct({})", format_dimension_number(v)),
            Self::Vw(v) => format!("{prefix}vw({})", format_dimension_number(v)),
            Self::Vh(v) => format!("{prefix}vh({})", format_dimension_number(v)),
        }
    }

    /// Formats while preserving an existing raw HKS spelling (`320` vs `.px(320)` vs `Length.*`)
    /// when `existing_raw` is provided.
    pub fn to_hks_preserving_raw(self, existing_raw: Option<&str>) -> String {
        let spelling = existing_raw
            .map(DimensionSpelling::detect_from_raw)
            .unwrap_or_else(DimensionSpelling::canonical);
        self.to_hks_with_spelling(spelling)
    }

    /// Parses an HKS `Dim` / `Length` literal (`320`, `12.5`, `-16`, `.fit`, `Length.fit`,
    /// `.fill`, `Length.fill`, `.px(320)`, `Length.px(320)`, `.pct(80)`, `.vw(85)`, `.vh(24)`).
    pub fn parse_hks(raw: &str) -> Option<Self> {
        Self::parse_hks_with_spelling(raw).map(|(value, _)| value)
    }

    /// Parses an HKS `Dim` / `Length` literal and returns both the value and detected [`DimensionSpelling`].
    pub fn parse_hks_with_spelling(raw: &str) -> Option<(Self, DimensionSpelling)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        // 1. Bare numeric literal (Int or Float) -> `Px(v)` with `BareNumber` spelling.
        if let Some(num) = parse_finite_hks_number(trimmed) {
            return Some((
                Self::Px(normalize_zero(num)),
                DimensionSpelling {
                    px: DimensionPxSpelling::BareNumber,
                    qualifier: DimensionEnumQualifier::DotShorthand,
                },
            ));
        }

        // 2. Enum shorthand (`.variant` / `.variant(n)`) or qualified (`Length.variant` / `Length.variant(n)`).
        let (qualifier, rest) = if let Some(after) = trimmed.strip_prefix("Length.") {
            (DimensionEnumQualifier::TypeQualified, after.trim())
        } else if let Some(after) = trimmed.strip_prefix('.') {
            (DimensionEnumQualifier::DotShorthand, after.trim())
        } else {
            return None;
        };

        if let Some(open_idx) = rest.find('(') {
            if !rest.ends_with(')') {
                return None;
            }
            let variant = rest[..open_idx].trim();
            let inner = rest[open_idx + 1..rest.len() - 1].trim();
            let num = normalize_zero(parse_finite_hks_number(inner)?);
            let value = match variant {
                "px" => Self::Px(num),
                "pct" => Self::Pct(num),
                "vw" => Self::Vw(num),
                "vh" => Self::Vh(num),
                _ => return None,
            };
            let px_style = match (variant, qualifier) {
                ("px", DimensionEnumQualifier::DotShorthand) => DimensionPxSpelling::DotPx,
                ("px", DimensionEnumQualifier::TypeQualified) => DimensionPxSpelling::QualifiedPx,
                _ => DimensionPxSpelling::BareNumber,
            };
            Some((
                value,
                DimensionSpelling {
                    px: px_style,
                    qualifier,
                },
            ))
        } else {
            let value = match rest {
                "fit" => Self::Fit,
                "fill" => Self::Fill,
                _ => return None,
            };
            Some((
                value,
                DimensionSpelling {
                    px: DimensionPxSpelling::BareNumber,
                    qualifier,
                },
            ))
        }
    }

    /// Converts a [`PropertyLiteral`] into a [`DimensionValue`] when it represents either:
    /// - [`PropertyLiteral::Dimension`],
    /// - a finite numeric literal (`Int` / `UInt` / `Float` -> `Px(v)`), or
    /// - a `Length` enum literal (`.fit`, `.fill`, `.px(v)`, `.pct(v)`, `.vw(v)`, `.vh(v)`).
    pub fn from_property_literal(lit: &PropertyLiteral) -> Option<Self> {
        match lit {
            PropertyLiteral::Dimension(dim) => dim.is_finite().then_some(*dim),
            PropertyLiteral::Number(
                num @ (NumericLiteral::Int(_)
                | NumericLiteral::UInt(_)
                | NumericLiteral::Float(_)),
            ) => {
                let v = num.as_f64_exact()?;
                Some(Self::Px(normalize_zero(v)))
            }
            PropertyLiteral::Enum {
                type_name,
                variant,
                payload,
            } => {
                if let Some(ty) = type_name
                    && !ty.is_empty()
                    && ty != "Length"
                {
                    return None;
                }
                let unit = DimensionUnit::from_variant_name(variant)?;
                if unit.is_keyword() {
                    payload.is_empty().then_some(Self::from_unit(unit, 0.0))
                } else {
                    if payload.len() != 1 {
                        return None;
                    }
                    let num = payload[0].as_number()?;
                    if matches!(num, NumericLiteral::DurationMs(_)) {
                        return None;
                    }
                    let v = num.as_f64_exact()?;
                    Some(Self::from_unit(unit, normalize_zero(v)))
                }
            }
            _ => None,
        }
    }

    /// Projects this dimension to its `Length` [`PropertyLiteral::Enum`] form (useful when
    /// bridging to code paths expecting nominal `Length` enum payloads).
    pub fn to_enum_literal(self) -> PropertyLiteral {
        let variant = self.unit().variant_name().to_owned();
        let payload = self
            .numeric_value()
            .map(|v| vec![PropertyLiteral::float(normalize_zero(v))])
            .unwrap_or_default();
        PropertyLiteral::Enum {
            type_name: Some("Length".to_owned()),
            variant,
            payload,
        }
    }
}

impl fmt::Display for DimensionValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_hks_canonical())
    }
}

/// Formats a finite dimension number using exact round-trip-safe shortest notation
/// without trailing `.0` for exact integers (e.g. `320.0` -> `"320"`, `12.5` -> `"12.5"`,
/// `-0.0` -> `"0"`, `1e308` -> `"1e308"`).
pub fn format_dimension_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let normalized = normalize_zero(value);
    if normalized == 0.0 {
        return "0".to_owned();
    }
    let abs = normalized.abs();
    if normalized.fract() == 0.0 && abs < 9_007_199_254_740_992.0 {
        return format!("{}", normalized as i64);
    }
    if !(1e-9..1e15).contains(&abs) {
        return format!("{normalized:e}");
    }
    format!("{normalized}")
}

/// Formats a finite dimension number with optional decimal-place noise reduction,
/// falling back to exact [`format_dimension_number`] whenever scaling could overflow or
/// lose the value's magnitude.
pub fn format_dimension_number_with_tolerance(value: f64, max_decimals: u32) -> String {
    if !value.is_finite() {
        return "0".to_owned();
    }
    let normalized = normalize_zero(value);
    if normalized == 0.0 {
        return "0".to_owned();
    }
    let abs = normalized.abs();
    let factor = 10_f64.powi(max_decimals.min(12) as i32);
    let scaled = normalized * factor;
    if !scaled.is_finite() || abs >= 1e15 || abs < 1.0 / factor {
        return format_dimension_number(normalized);
    }
    let rounded = normalize_zero(scaled.round() / factor);
    format_dimension_number(rounded)
}

fn normalize_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

fn parse_finite_hks_number(raw: &str) -> Option<f64> {
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut i = 0;
    if matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    // Reject non-numeric keywords (`nan`, `inf`) and leading underscores (`_123`, `._5`).
    if !(bytes[i].is_ascii_digit()
        || (bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()))
    {
        return None;
    }
    let mut saw_digit = false;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
        if bytes[i].is_ascii_digit() {
            saw_digit = true;
        }
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            if bytes[i].is_ascii_digit() {
                saw_digit = true;
            }
            i += 1;
        }
    }
    if !saw_digit {
        return None;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let mut saw_exp_digit = false;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
            if bytes[i].is_ascii_digit() {
                saw_exp_digit = true;
            }
            i += 1;
        }
        if !saw_exp_digit {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let cleaned: std::borrow::Cow<'_, str> = if raw.contains('_') {
        std::borrow::Cow::Owned(raw.chars().filter(|&c| c != '_').collect())
    } else {
        std::borrow::Cow::Borrowed(raw)
    };
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}
