//! Declarative UI metadata, three-valued sibling conditions, preview capabilities, and container
//! omission/pruning policies (§3.4, §5.5, §8, §9.1).

use serde::{Deserialize, Serialize};

use crate::{
    dimension::{DimensionUnit, DimensionValue},
    domain::{ExpressionMode, RelativePropPath},
    literal::{NumericLiteral, PropertyLiteral},
    numeric::SchemaValidationError,
};

/// Row layout hint for `PropertyRowShell`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayoutHint {
    #[default]
    StandardRow,
    Inline,
    FullWidthNoLabel,
}

/// Runtime preview capability advertised by a property or callable (§8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PreviewCapability {
    #[default]
    None,
    LocalOnly,
    LiveOverride,
    DebouncedReload,
    RestartRequired,
}

/// Construction and missing-field semantics for a [`crate::StructSchema`] or record patch (§5.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecordSemantics {
    /// Complete record/struct requiring all non-defaulted required fields.
    #[default]
    Complete,
    /// Sparse patch whose omitted fields inherit outer/previous state (e.g. `InputPatch`).
    SparseMerge,
    /// Sub-record that reconstructs from `Default` when present and overrides listed keys, so
    /// `{}` is NOT equivalent to omitting the field (e.g. `InputPatch.permissions`).
    ReplaceWithDefaults,
}

/// Cascade pruning rule when reverting the last explicit child inside a nested record/container (§5.5 P0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EmptyContainerPolicy {
    /// Keep the empty container `{}` / `[]` in source (safe default when `{}` differs from absence).
    #[default]
    Preserve,
    /// Cascade-delete the empty container only when an empty container is semantically identical
    /// to omitting the parent key.
    PruneIfEquivalentToAbsent,
}

/// Three-valued Kleene (`K3`) truth outcome for [`ConditionExpr`] evaluation (§9.1).
///
/// When a sibling property is driven by a runtime expression (e.g. `.time(dynamicDuration)`),
/// conditions that depend on its concrete value evaluate to [`TruthValue::Unknown`] so the
/// Inspector keeps dependent rows visible instead of hiding authored data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TruthValue {
    True,
    False,
    Unknown,
}

impl TruthValue {
    pub const fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }

    pub const fn and(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            _ => Self::Unknown,
        }
    }

    pub const fn or(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::True, _) | (_, Self::True) => Self::True,
            (Self::False, Self::False) => Self::False,
            _ => Self::Unknown,
        }
    }

    /// Returns `true` for [`TruthValue::True`] and [`TruthValue::Unknown`] (conservative visibility
    /// policy per §9.1 so dynamically conditioned properties are never hidden).
    pub const fn is_visible_by_default(self) -> bool {
        matches!(self, Self::True | Self::Unknown)
    }
}

impl From<bool> for TruthValue {
    fn from(value: bool) -> Self {
        if value { Self::True } else { Self::False }
    }
}

/// Pure-data declarative sibling predicate used by `visible_when`, `enabled_when`, and
/// `active_when` (§2.1.2, §9.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ConditionExpr {
    IsSet(RelativePropPath),
    Eq(RelativePropPath, PropertyLiteral),
    Ne(RelativePropPath, PropertyLiteral),
    Gt(RelativePropPath, NumericLiteral),
    Ge(RelativePropPath, NumericLiteral),
    Lt(RelativePropPath, NumericLiteral),
    Le(RelativePropPath, NumericLiteral),
    VariantIs(RelativePropPath, String),
    And(Vec<ConditionExpr>),
    Or(Vec<ConditionExpr>),
    Not(Box<ConditionExpr>),
}

impl ConditionExpr {
    pub fn gt_f64(path: impl Into<RelativePropPath>, threshold: f64) -> Self {
        Self::Gt(path.into(), NumericLiteral::Float(threshold))
    }

    pub fn lt_f64(path: impl Into<RelativePropPath>, threshold: f64) -> Self {
        Self::Lt(path.into(), NumericLiteral::Float(threshold))
    }

    pub fn gt_i64(path: impl Into<RelativePropPath>, threshold: i64) -> Self {
        Self::Gt(path.into(), NumericLiteral::Int(threshold))
    }

    pub fn lt_i64(path: impl Into<RelativePropPath>, threshold: i64) -> Self {
        Self::Lt(path.into(), NumericLiteral::Int(threshold))
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        match self {
            Self::IsSet(path) => path.validate(),
            Self::Eq(path, lit) | Self::Ne(path, lit) => {
                path.validate()?;
                lit.validate()
            }
            Self::Gt(path, num)
            | Self::Ge(path, num)
            | Self::Lt(path, num)
            | Self::Le(path, num) => {
                path.validate()?;
                num.validate()
            }
            Self::VariantIs(path, variant) => {
                path.validate()?;
                if variant.trim().is_empty() {
                    return Err(SchemaValidationError::new(
                        "ConditionExpr::VariantIs variant must not be empty",
                    ));
                }
                Ok(())
            }
            Self::And(items) | Self::Or(items) => {
                for item in items {
                    item.validate()?;
                }
                Ok(())
            }
            Self::Not(inner) => inner.validate(),
        }
    }
}

/// Snapshot of a sibling property's static state supplied to [`eval_condition`].
#[derive(Clone, Debug, PartialEq)]
pub enum ConditionValue {
    /// Property is omitted/unset in source, with an optional known effective default.
    Unset {
        effective_default: Option<PropertyLiteral>,
    },
    /// Property has a statically known literal value in source.
    Known(PropertyLiteral),
    /// Property's concrete value cannot be resolved statically (e.g. runtime `fx` expression,
    /// multi-selection `Mixed`, or parse error).
    DynamicOrUnknown {
        /// `Some(true)` if the property/modifier is explicitly present in source (e.g. `.time(expr)`),
        /// `Some(false)` if known absent, or `None` if presence itself is mixed/unknown.
        is_set: Option<bool>,
    },
}

impl ConditionValue {
    pub const fn unset() -> Self {
        Self::Unset {
            effective_default: None,
        }
    }

    pub const fn unset_with_default(default: PropertyLiteral) -> Self {
        Self::Unset {
            effective_default: Some(default),
        }
    }

    pub const fn driven() -> Self {
        Self::DynamicOrUnknown { is_set: Some(true) }
    }

    pub const fn mixed() -> Self {
        Self::DynamicOrUnknown { is_set: None }
    }

    fn effective_literal(&self) -> Result<Option<&PropertyLiteral>, ()> {
        match self {
            Self::Known(lit) => Ok(Some(lit)),
            Self::Unset { effective_default } => Ok(effective_default.as_ref()),
            Self::DynamicOrUnknown { .. } => Err(()),
        }
    }
}

/// Evaluates a [`ConditionExpr`] under Kleene three-valued logic (`K3`) (§9.1).
pub fn eval_condition<F>(expr: &ConditionExpr, resolve: &F) -> TruthValue
where
    F: Fn(&RelativePropPath) -> ConditionValue,
{
    match expr {
        ConditionExpr::IsSet(path) => match resolve(path) {
            ConditionValue::Known(PropertyLiteral::Null) => TruthValue::False,
            ConditionValue::Known(_) => TruthValue::True,
            ConditionValue::Unset { .. } => TruthValue::False,
            ConditionValue::DynamicOrUnknown { is_set: Some(flag) } => TruthValue::from(flag),
            ConditionValue::DynamicOrUnknown { is_set: None } => TruthValue::Unknown,
        },
        ConditionExpr::Eq(path, expected) => eval_equality(&resolve(path), expected),
        ConditionExpr::Ne(path, expected) => eval_equality(&resolve(path), expected).not(),
        ConditionExpr::Gt(path, threshold) => {
            eval_ordering(&resolve(path), *threshold, |ord| ord.is_gt())
        }
        ConditionExpr::Ge(path, threshold) => {
            eval_ordering(&resolve(path), *threshold, |ord| ord.is_ge())
        }
        ConditionExpr::Lt(path, threshold) => {
            eval_ordering(&resolve(path), *threshold, |ord| ord.is_lt())
        }
        ConditionExpr::Le(path, threshold) => {
            eval_ordering(&resolve(path), *threshold, |ord| ord.is_le())
        }
        ConditionExpr::VariantIs(path, expected_variant) => {
            let observed = resolve(path);
            let Ok(maybe_lit) = observed.effective_literal() else {
                return TruthValue::Unknown;
            };
            let Some(lit) = maybe_lit else {
                return TruthValue::False;
            };
            let target = expected_variant.trim_start_matches('.');
            match lit {
                PropertyLiteral::Enum { variant, .. } => {
                    TruthValue::from(variant.trim_start_matches('.') == target)
                }
                PropertyLiteral::Dimension(dim) => {
                    TruthValue::from(dim.unit().variant_name() == target)
                }
                PropertyLiteral::String(raw) => {
                    TruthValue::from(raw.trim_start_matches('.') == target)
                }
                _ => TruthValue::False,
            }
        }
        ConditionExpr::And(children) => {
            let mut acc = TruthValue::True;
            for child in children {
                acc = acc.and(eval_condition(child, resolve));
                if acc == TruthValue::False {
                    return TruthValue::False;
                }
            }
            acc
        }
        ConditionExpr::Or(children) => {
            let mut acc = TruthValue::False;
            for child in children {
                acc = acc.or(eval_condition(child, resolve));
                if acc == TruthValue::True {
                    return TruthValue::True;
                }
            }
            acc
        }
        ConditionExpr::Not(inner) => eval_condition(inner, resolve).not(),
    }
}

fn eval_equality(observed: &ConditionValue, expected: &PropertyLiteral) -> TruthValue {
    let Ok(maybe_lit) = observed.effective_literal() else {
        return TruthValue::Unknown;
    };
    let Some(actual) = maybe_lit else {
        return TruthValue::from(matches!(expected, PropertyLiteral::Null));
    };
    literals_equal(actual, expected)
}

fn literals_equal(actual: &PropertyLiteral, expected: &PropertyLiteral) -> TruthValue {
    match (actual, expected) {
        (PropertyLiteral::Number(a), PropertyLiteral::Number(b)) => {
            match a.partial_cmp_numeric(*b) {
                Some(ord) => TruthValue::from(ord == std::cmp::Ordering::Equal),
                None => TruthValue::Unknown,
            }
        }
        (PropertyLiteral::Dimension(a), PropertyLiteral::Dimension(b)) => match (a, b) {
            (DimensionValue::Fit, DimensionValue::Fit)
            | (DimensionValue::Fill, DimensionValue::Fill) => TruthValue::True,
            (DimensionValue::Px(x), DimensionValue::Px(y))
            | (DimensionValue::Pct(x), DimensionValue::Pct(y))
            | (DimensionValue::Vw(x), DimensionValue::Vw(y))
            | (DimensionValue::Vh(x), DimensionValue::Vh(y)) => {
                match NumericLiteral::Float(*x).partial_cmp_numeric(NumericLiteral::Float(*y)) {
                    Some(ord) => TruthValue::from(ord == std::cmp::Ordering::Equal),
                    None => TruthValue::Unknown,
                }
            }
            _ => TruthValue::False,
        },
        (PropertyLiteral::Dimension(dim), PropertyLiteral::Number(num))
        | (PropertyLiteral::Number(num), PropertyLiteral::Dimension(dim)) => {
            if matches!(num, NumericLiteral::DurationMs(_)) {
                return TruthValue::False;
            }
            match dim {
                DimensionValue::Px(v) => match NumericLiteral::Float(*v).partial_cmp_numeric(*num) {
                    Some(ord) => TruthValue::from(ord == std::cmp::Ordering::Equal),
                    None => TruthValue::Unknown,
                },
                _ => TruthValue::False,
            }
        }
        (
            PropertyLiteral::Dimension(dim),
            PropertyLiteral::Enum {
                type_name,
                variant,
                payload,
            },
        )
        | (
            PropertyLiteral::Enum {
                type_name,
                variant,
                payload,
            },
            PropertyLiteral::Dimension(dim),
        ) => {
            if let Some(ty) = type_name
                && !ty.is_empty()
                && ty != "Length"
            {
                return TruthValue::False;
            }
            let Some(unit) = DimensionUnit::from_variant_name(variant) else {
                return TruthValue::False;
            };
            if dim.unit() != unit {
                return TruthValue::False;
            }
            if unit.is_keyword() {
                TruthValue::from(payload.is_empty())
            } else if payload.len() == 1 {
                let Some(num) = payload[0].as_number() else {
                    return TruthValue::False;
                };
                if matches!(num, NumericLiteral::DurationMs(_)) {
                    return TruthValue::False;
                }
                let Some(v) = dim.numeric_value() else {
                    return TruthValue::False;
                };
                match NumericLiteral::Float(v).partial_cmp_numeric(num) {
                    Some(ord) => TruthValue::from(ord == std::cmp::Ordering::Equal),
                    None => TruthValue::Unknown,
                }
            } else {
                TruthValue::False
            }
        }
        (PropertyLiteral::Dimension(_), _) | (_, PropertyLiteral::Dimension(_)) => {
            TruthValue::False
        }
        (
            PropertyLiteral::Enum {
                type_name: a_ty,
                variant: a_var,
                payload: a_pay,
            },
            PropertyLiteral::Enum {
                type_name: b_ty,
                variant: b_var,
                payload: b_pay,
            },
        ) => {
            let type_matches = match (a_ty, b_ty) {
                (Some(at), Some(bt)) => at == bt,
                _ => true,
            };
            if !type_matches
                || a_var.trim_start_matches('.') != b_var.trim_start_matches('.')
                || a_pay.len() != b_pay.len()
            {
                return TruthValue::False;
            }
            let mut acc = TruthValue::True;
            for (ap, bp) in a_pay.iter().zip(b_pay.iter()) {
                acc = acc.and(literals_equal(ap, bp));
                if acc == TruthValue::False {
                    return TruthValue::False;
                }
            }
            acc
        }
        (
            PropertyLiteral::Enum {
                variant, payload, ..
            },
            PropertyLiteral::String(raw),
        )
        | (
            PropertyLiteral::String(raw),
            PropertyLiteral::Enum {
                variant, payload, ..
            },
        ) if payload.is_empty() => {
            TruthValue::from(variant.trim_start_matches('.') == raw.trim_start_matches('.'))
        }
        _ => TruthValue::from(actual == expected),
    }
}

fn eval_ordering<P>(
    observed: &ConditionValue,
    threshold: NumericLiteral,
    predicate: P,
) -> TruthValue
where
    P: FnOnce(std::cmp::Ordering) -> bool,
{
    let Ok(maybe_lit) = observed.effective_literal() else {
        return TruthValue::Unknown;
    };
    let actual = match maybe_lit {
        Some(PropertyLiteral::Number(actual)) => *actual,
        Some(PropertyLiteral::Dimension(dim)) => match dim.numeric_value() {
            Some(v) => NumericLiteral::Float(v),
            None => return TruthValue::False,
        },
        _ => return TruthValue::False,
    };
    match actual.partial_cmp_numeric(threshold) {
        Some(ord) => TruthValue::from(predicate(ord)),
        None => TruthValue::Unknown,
    }
}

/// Quick-pick preset chip attached to a property row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuickPickSpec {
    pub label: String,
    pub value: PropertyLiteral,
    pub badge: Option<String>,
}

impl QuickPickSpec {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.label.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "QuickPickSpec.label must not be empty",
            ));
        }
        self.value.validate()
    }
}

/// Pure UI presentation metadata for a [`crate::PropertySchema`] (§2.1.2, §3.4).
///
/// Note: `suggested_value` is a non-semantic authoring seed used only when inserting a new
/// optional modifier/entry in the UI. Semantic omission defaults live exclusively on
/// [`crate::ParameterOmission::DefaultConst`] and [`crate::StructFieldSchema::default_const`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiMeta {
    pub label: String,
    pub section: Option<String>,
    pub tooltip: Option<String>,
    pub placeholder: Option<String>,
    pub order: i32,
    pub layout: LayoutHint,
    /// Non-semantic authoring seed suggested when inserting an unset optional property in the UI.
    pub suggested_value: Option<PropertyLiteral>,
    pub pinned: bool,
    pub allow_driver: bool,
    pub expression_modes: Vec<ExpressionMode>,
    pub preview: PreviewCapability,
    pub quick_picks: Vec<QuickPickSpec>,
    pub visible_when: Option<ConditionExpr>,
    pub enabled_when: Option<ConditionExpr>,
    pub active_when: Option<ConditionExpr>,
    pub custom_drawer: Option<String>,
}

impl UiMeta {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if let Some(seed) = &self.suggested_value {
            seed.validate()?;
        }
        for pick in &self.quick_picks {
            pick.validate()?;
        }
        for condition in [&self.visible_when, &self.enabled_when, &self.active_when]
            .into_iter()
            .flatten()
        {
            condition.validate()?;
        }
        if let Some(drawer) = &self.custom_drawer
            && drawer.trim().is_empty()
        {
            return Err(SchemaValidationError::new(
                "UiMeta.custom_drawer must not be empty when present",
            ));
        }
        Ok(())
    }
}
