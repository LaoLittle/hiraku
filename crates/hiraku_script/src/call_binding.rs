//! Compiler-owned call shape binding, constant default values, and declaration
//! construction specifications shared across HIR type checking, call binding,
//! LSP signature/template analysis, and authoring tools.

use serde::{Deserialize, Serialize};

use crate::{
    Argument, Block, Expr, ExprKind, ScriptDuration,
    span::Span,
};

/// Finite floating-point wrapper with canonical bit equality (`-0.0 == 0.0`) so
/// declaration metadata, [`ConstValue`], and [`crate::BuiltinManifest`] sidecar
/// tables satisfy `Eq` and round-trip cleanly through HSON, BHSON, and JSON.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AuthoringFloat(pub f64);

impl AuthoringFloat {
    pub fn new(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(if value == 0.0 { 0.0 } else { value }))
    }

    pub const fn get(self) -> f64 {
        self.0
    }

    fn canonical_bits(self) -> u64 {
        if self.0 == 0.0 {
            0.0_f64.to_bits()
        } else {
            self.0.to_bits()
        }
    }
}

impl PartialEq for AuthoringFloat {
    fn eq(&self, other: &Self) -> bool {
        self.canonical_bits() == other.canonical_bits()
    }
}

impl Eq for AuthoringFloat {}

impl PartialOrd for AuthoringFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AuthoringFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0
            .total_cmp(&other.0)
            .then_with(|| self.canonical_bits().cmp(&other.canonical_bits()))
    }
}

impl std::hash::Hash for AuthoringFloat {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.canonical_bits().hash(state);
    }
}

/// Compile-time constant value permitted as a v1 function parameter default or
/// nominal `struct` field default.
///
/// Materialized directly at call / struct construction sites before MIR and VM
/// bytecode generation so zero runtime opcodes or hidden closures are needed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConstValue {
    Unit,
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(AuthoringFloat),
    Duration(ScriptDuration),
    String(String),
    /// Unit enum variant or pure static symbol constant (e.g. `.linear`),
    /// stored without interning into any runtime [`crate::SymbolManifest`].
    EnumUnit(String),
    Tuple(Vec<ConstValue>),
}

// Preserve historical wire discriminants after retiring `Percent` (ordinal 6)
// so legacy ordinal payloads never silently reinterpret `String` (8) as `EnumUnit` (9).
impl Serialize for ConstValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unit => serializer.serialize_unit_variant("ConstValue", 0, "Unit"),
            Self::Null => serializer.serialize_unit_variant("ConstValue", 1, "Null"),
            Self::Bool(v) => serializer.serialize_newtype_variant("ConstValue", 2, "Bool", v),
            Self::Int(v) => serializer.serialize_newtype_variant("ConstValue", 3, "Int", v),
            Self::UInt(v) => serializer.serialize_newtype_variant("ConstValue", 4, "UInt", v),
            Self::Float(v) => serializer.serialize_newtype_variant("ConstValue", 5, "Float", v),
            // Ordinal 6 is permanently reserved for retired `Percent`.
            Self::Duration(v) => {
                serializer.serialize_newtype_variant("ConstValue", 7, "Duration", v)
            }
            Self::String(v) => serializer.serialize_newtype_variant("ConstValue", 8, "String", v),
            Self::EnumUnit(v) => {
                serializer.serialize_newtype_variant("ConstValue", 9, "EnumUnit", v)
            }
            Self::Tuple(v) => serializer.serialize_newtype_variant("ConstValue", 10, "Tuple", v),
        }
    }
}

impl<'de> Deserialize<'de> for ConstValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        enum Tag {
            Unit,
            Null,
            Bool,
            Int,
            UInt,
            Float,
            RetiredPercent,
            Duration,
            String,
            EnumUnit,
            Tuple,
        }

        struct TagVisitor;
        impl<'de> serde::de::Visitor<'de> for TagVisitor {
            type Value = Tag;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a ConstValue variant identifier")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                match v {
                    0 => Ok(Tag::Unit),
                    1 => Ok(Tag::Null),
                    2 => Ok(Tag::Bool),
                    3 => Ok(Tag::Int),
                    4 => Ok(Tag::UInt),
                    5 => Ok(Tag::Float),
                    6 => Ok(Tag::RetiredPercent),
                    7 => Ok(Tag::Duration),
                    8 => Ok(Tag::String),
                    9 => Ok(Tag::EnumUnit),
                    10 => Ok(Tag::Tuple),
                    _ => Err(E::invalid_value(serde::de::Unexpected::Unsigned(v), &self)),
                }
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                match v {
                    "Unit" => Ok(Tag::Unit),
                    "Null" => Ok(Tag::Null),
                    "Bool" => Ok(Tag::Bool),
                    "Int" => Ok(Tag::Int),
                    "UInt" => Ok(Tag::UInt),
                    "Float" => Ok(Tag::Float),
                    "Percent" => Ok(Tag::RetiredPercent),
                    "Duration" => Ok(Tag::Duration),
                    "String" => Ok(Tag::String),
                    "EnumUnit" => Ok(Tag::EnumUnit),
                    "Tuple" => Ok(Tag::Tuple),
                    _ => Err(E::unknown_variant(
                        v,
                        &[
                            "Unit", "Null", "Bool", "Int", "UInt", "Float", "Duration", "String",
                            "EnumUnit", "Tuple",
                        ],
                    )),
                }
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                std::str::from_utf8(v)
                    .map_err(|_| E::invalid_value(serde::de::Unexpected::Bytes(v), &self))
                    .and_then(|s| self.visit_str(s))
            }
        }

        impl<'de> Deserialize<'de> for Tag {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                deserializer.deserialize_identifier(TagVisitor)
            }
        }

        struct ConstValueVisitor;
        impl<'de> serde::de::Visitor<'de> for ConstValueVisitor {
            type Value = ConstValue;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("enum ConstValue")
            }
            fn visit_enum<A: serde::de::EnumAccess<'de>>(
                self,
                data: A,
            ) -> Result<Self::Value, A::Error> {
                use serde::de::{Error, VariantAccess};
                let (tag, variant) = data.variant::<Tag>()?;
                match tag {
                    Tag::Unit => {
                        variant.unit_variant()?;
                        Ok(ConstValue::Unit)
                    }
                    Tag::Null => {
                        variant.unit_variant()?;
                        Ok(ConstValue::Null)
                    }
                    Tag::Bool => Ok(ConstValue::Bool(variant.newtype_variant()?)),
                    Tag::Int => Ok(ConstValue::Int(variant.newtype_variant()?)),
                    Tag::UInt => Ok(ConstValue::UInt(variant.newtype_variant()?)),
                    Tag::Float => Ok(ConstValue::Float(variant.newtype_variant()?)),
                    Tag::RetiredPercent => Err(Error::custom(
                        "legacy ConstValue::Percent (ordinal 6) is retired and unsupported",
                    )),
                    Tag::Duration => Ok(ConstValue::Duration(variant.newtype_variant()?)),
                    Tag::String => Ok(ConstValue::String(variant.newtype_variant()?)),
                    Tag::EnumUnit => Ok(ConstValue::EnumUnit(variant.newtype_variant()?)),
                    Tag::Tuple => Ok(ConstValue::Tuple(variant.newtype_variant()?)),
                }
            }
        }

        const VARIANTS: &[&str] = &[
            "Unit", "Null", "Bool", "Int", "UInt", "Float", "Percent", "Duration", "String",
            "EnumUnit", "Tuple",
        ];
        deserializer.deserialize_enum("ConstValue", VARIANTS, ConstValueVisitor)
    }
}

impl ConstValue {
    pub fn float(value: f64) -> Option<Self> {
        AuthoringFloat::new(value).map(Self::Float)
    }
}

/// Evaluates an AST expression as a v1 compile-time constant default value.
///
/// Allowed forms:
/// - `Int` / `UInt` literals (including unary `-`)
/// - `Float` literals (finite, including unary `-`)
/// - `Duration` literals (checked 64-bit nanoseconds, including unary `-`)
/// - `Bool` literals (`true`, `false`)
/// - Plain `String` literals without format string interpolation or `#env` reads
/// - `null` (and `.none`)
/// - Unit literal `()`
/// - Unit enum / symbol `.variant` (or `EnumName.variant` when `allow_qualified_unit_variant` is true)
/// - Constant tuples `(a, b, ...)` of allowed constant defaults
pub fn eval_const_default_expr(expr: &Expr) -> Result<ConstValue, String> {
    eval_const_default_inner(expr, 0)
}

fn eval_const_default_inner(expr: &Expr, depth: usize) -> Result<ConstValue, String> {
    if depth > crate::limits::MAX_SYNTAX_DEPTH {
        return Err("default constant nesting depth exceeded".into());
    }
    match &expr.kind {
        ExprKind::Unit => Ok(ConstValue::Unit),
        ExprKind::Null => Ok(ConstValue::Null),
        ExprKind::Bool(value) => Ok(ConstValue::Bool(*value)),
        ExprKind::Integer(value) => match i64::try_from(*value) {
            Ok(signed) => Ok(ConstValue::Int(signed)),
            Err(_) => Ok(ConstValue::UInt(*value)),
        },
        ExprKind::Duration(nanos) => {
            let nanos = i64::try_from(*nanos)
                .map_err(|_| "duration default is outside the signed 64-bit nanosecond range".to_string())?;
            Ok(ConstValue::Duration(ScriptDuration::from_nanos(nanos)))
        }
        ExprKind::Number { value, .. } => {
            let wrapped = AuthoringFloat::new(*value)
                .ok_or_else(|| "floating-point default value must be finite".to_string())?;
            Ok(ConstValue::Float(wrapped))
        }
        ExprKind::String {
            value,
            interpolations,
            ..
        } => {
            if !interpolations.is_empty() || crate::template::has_exact_template_env_reads(value) {
                return Err(
                    "string default value must be a constant literal without format string interpolation or `#env` reads"
                        .into(),
                );
            }
            Ok(ConstValue::String(value.clone()))
        }
        ExprKind::Symbol(name) => Ok(ConstValue::EnumUnit(name.clone())),
        ExprKind::UnaryMinus(inner) => match &inner.kind {
            ExprKind::Integer(9_223_372_036_854_775_808) => Ok(ConstValue::Int(i64::MIN)),
            ExprKind::Integer(value) => {
                let signed = i64::try_from(*value)
                    .ok()
                    .and_then(i64::checked_neg)
                    .ok_or_else(|| "negative integer default is out of 64-bit signed Int range".to_string())?;
                Ok(ConstValue::Int(signed))
            }
            ExprKind::Duration(nanos) => {
                let neg = nanos
                    .checked_neg()
                    .and_then(|v| i64::try_from(v).ok())
                    .ok_or_else(|| "duration default is outside the signed 64-bit nanosecond range".to_string())?;
                Ok(ConstValue::Duration(ScriptDuration::from_nanos(neg)))
            }
            ExprKind::Number { value, .. } => {
                let wrapped = AuthoringFloat::new(-*value)
                    .ok_or_else(|| "floating-point default value must be finite".to_string())?;
                Ok(ConstValue::Float(wrapped))
            }
            _ => Err(
                "default value must be a compile-time constant literal (Int, Float, Bool, String, Duration, null, unit enum `.variant`, or constant tuple)"
                    .into(),
            ),
        },
        ExprKind::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(eval_const_default_inner(item, depth + 1)?);
            }
            Ok(ConstValue::Tuple(out))
        }
        _ => Err(
            "default value must be a compile-time constant literal (Int, Float, Bool, String, Duration, null, unit enum `.variant`, or constant tuple)"
                .into(),
        ),
    }
}

/// Exported per-parameter call metadata for a script function (excluding `self`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionParamSpec {
    pub name: String,
    #[serde(default)]
    pub default: Option<ConstValue>,
}

/// Sidecar call contract for a script function, carrying parameter labels and
/// compile-time constant defaults without polluting [`crate::FunctionSignature`]'s
/// runtime ABI layout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionCallSpec {
    /// Non-receiver formal parameters in declaration order (excluding `self`),
    /// starting with any `@:context(...)` parameters.
    pub parameters: Vec<FunctionParamSpec>,
    /// Number of leading compile-time `@:context(...)` parameters in `parameters`.
    #[serde(default)]
    pub context_count: u8,
}

/// Construction metadata for one field of a nominal `struct` declaration.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FieldConstructionSpec {
    pub name: String,
    #[serde(default)]
    pub default: Option<ConstValue>,
}

/// Sidecar construction specification for a nominal `struct` declaration.
///
/// Kept outside [`crate::ScriptType::Struct`] so structural record equivalence,
/// generic unification, and protocol conformance are unaffected by field defaults.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StructConstructionSpec {
    pub module: Option<String>,
    pub name: String,
    pub fields: Vec<FieldConstructionSpec>,
}

impl StructConstructionSpec {
    pub fn field_default(&self, field_name: &str) -> Option<&ConstValue> {
        self.fields
            .iter()
            .find(|f| f.name == field_name)
            .and_then(|f| f.default.as_ref())
    }
}

/// 0-based formal parameter coordinate in a callable's non-receiver parameter list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ParamIndex(pub usize);

/// Omission / default policy for a formal parameter when not explicitly supplied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParameterOmission {
    /// Caller must explicitly provide an argument for this parameter.
    Required,
    /// Compiler materializes `ConstValue` at the call site when omitted.
    DefaultConst(ConstValue),
    /// Trailing `Optional<T>` parameter on a script callable without `= default`,
    /// materialized as `null` at the call site.
    ImplicitNone,
    /// Trailing `Option<T>` parameter on a native callable, omitted at the tail
    /// of `BuiltinCall.arguments` (or materialized as `null` if skipped before a
    /// subsequent labeled argument).
    NativeOmission,
}

impl ParameterOmission {
    pub const fn is_omittable(&self) -> bool {
        !matches!(self, Self::Required)
    }
}

/// Formal parameter shape consumed by [`bind_call_shape`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallParamSpec {
    /// External label accepted in `label: expr` calls (`None` when unlabeled).
    pub label: Option<String>,
    pub omission: ParameterOmission,
    /// Whether this parameter's type can bind a trailing `{ ... }` block or `{ x -> ... }` lambda.
    pub accepts_trailing_callable: bool,
}

/// Callable shape consumed by [`bind_call_shape`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallShapeSignature {
    /// Non-receiver formal parameters in declaration order.
    pub params: Vec<CallParamSpec>,
    pub is_variadic: bool,
    pub variadic_accepts_callable: bool,
    /// False for dynamic callable values (`let f = fnRef; f(b: 3)`), where static
    /// callable types carry parameter types without stable parameter labels.
    pub allow_labels: bool,
}

/// Trailing callable syntax attached after `(...)` (or directly after callee in `foo { ... }`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrailingSyntax {
    /// `foo(...) { stmts }` (`ExprKind::Call.trailing_block`)
    Block { span: Span },
    /// `foo(...) { x -> stmts }` (`Argument { trailing: true }` at `source_arg_index`)
    Lambda { source_arg_index: usize, span: Span },
}

impl TrailingSyntax {
    pub const fn span(self) -> Span {
        match self {
            Self::Block { span } | Self::Lambda { span, .. } => span,
        }
    }

    pub const fn source_arg_index(self) -> Option<usize> {
        match self {
            Self::Block { .. } => None,
            Self::Lambda {
                source_arg_index, ..
            } => Some(source_arg_index),
        }
    }
}

/// Splits an `ExprKind::Call`'s `(arguments, trailing_block)` into parenthesized
/// arguments and an optional [`TrailingSyntax`].
pub fn split_call_arguments<'a>(
    arguments: &'a [Argument],
    trailing_block: Option<&'a Block>,
) -> (&'a [Argument], Option<TrailingSyntax>) {
    if let Some(block) = trailing_block {
        (arguments, Some(TrailingSyntax::Block { span: block.span }))
    } else if let Some((last_idx, last)) = arguments
        .iter()
        .enumerate()
        .next_back()
        .filter(|(_, arg)| arg.trailing)
    {
        (
            &arguments[..last_idx],
            Some(TrailingSyntax::Lambda {
                source_arg_index: last_idx,
                span: last.span,
            }),
        )
    } else {
        (arguments, None)
    }
}

/// Explicit argument bound to a variadic tail beyond `CallShapeSignature.params`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariadicArgBinding {
    pub source_arg_index: Option<usize>,
    pub argument_span: Span,
    pub value_span: Span,
    pub is_trailing_callable: bool,
}

/// Resolution of one formal parameter slot in [`BoundCall`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoundSlot {
    Explicit {
        source_arg_index: usize,
        argument_span: Span,
        value_span: Span,
        label_span: Option<Span>,
    },
    Defaulted {
        value: ConstValue,
    },
    OmittedNative,
    ImplicitNone,
    TrailingCallable {
        /// `Some(idx)` when parsed as `Argument { trailing: true }`, `None` when `trailing_block`.
        source_arg_index: Option<usize>,
        span: Span,
    },
}

/// Destination of a trailing callable in [`BoundCall`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrailingBinding {
    Param(ParamIndex),
    Variadic(usize),
}

/// Authoritative mapping between syntax call arguments and formal parameter coordinates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundCall {
    /// One resolved slot per entry in `CallShapeSignature.params`, in declaration order.
    pub slots: Vec<BoundSlot>,
    /// Formal parameter bound by each parenthesized syntax argument (`0..parenthesized_args.len()`).
    /// Variadic parenthesized arguments map to `ParamIndex(params.len() + variadic_offset)`.
    pub source_to_param: Vec<ParamIndex>,
    /// Extra arguments bound to the variadic parameter (if `is_variadic`).
    pub variadic_args: Vec<VariadicArgBinding>,
    /// Formal destination of any trailing `{ ... }` block or trailing lambda.
    pub trailing: Option<TrailingBinding>,
}

impl BoundCall {
    pub fn param_for_source_arg(&self, source_arg_index: usize) -> Option<ParamIndex> {
        self.source_to_param.get(source_arg_index).copied()
    }
}

/// Structured diagnostic reason when [`bind_call_shape`] rejects a call site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallBindError {
    /// `f(b: 3)` on a dynamic callable value whose static type carries no labels.
    LabelsNotSupportedOnDynamicCall {
        label: String,
        span: Span,
    },
    /// `foo(b: 8, 1)` — positional argument after a labeled argument.
    PositionalAfterLabeled {
        span: Span,
    },
    /// `foo(1, unknown: 9)` — label does not match any formal parameter.
    UnknownLabel {
        label: String,
        span: Span,
    },
    /// `foo(1, b: 8, b: 9)` or `foo(1, a: 8)` — parameter already bound.
    DuplicateParameterBinding {
        label: String,
        already_positional: bool,
        span: Span,
    },
    /// `foo(1, c: 9, b: 8)` — labeled arguments violate declaration order.
    OutOfOrderLabel {
        label: String,
        previous_label: String,
        span: Span,
    },
    /// Too many arguments supplied for a non-variadic signature.
    TooManyArguments {
        min_expected: usize,
        max_expected: usize,
        actual: usize,
        span: Span,
    },
    /// Required parameter was neither bound explicitly nor satisfied by trailing callable.
    MissingRequiredParameter {
        param_index: ParamIndex,
        param_name: Option<String>,
        min_expected: usize,
        max_expected: Option<usize>,
        actual: usize,
    },
    /// Trailing `{ ... }` block / lambda cannot bind to any callable parameter slot.
    UnexpectedTrailingCallable {
        min_expected: usize,
        max_expected: Option<usize>,
        actual: usize,
        span: Span,
    },
}

impl CallBindError {
    pub fn span(&self, fallback_call_span: Span) -> Span {
        match self {
            Self::LabelsNotSupportedOnDynamicCall { span, .. }
            | Self::PositionalAfterLabeled { span }
            | Self::UnknownLabel { span, .. }
            | Self::DuplicateParameterBinding { span, .. }
            | Self::OutOfOrderLabel { span, .. }
            | Self::TooManyArguments { span, .. }
            | Self::UnexpectedTrailingCallable { span, .. } => *span,
            Self::MissingRequiredParameter { .. } => fallback_call_span,
        }
    }

    pub const fn is_label_error(&self) -> bool {
        matches!(
            self,
            Self::LabelsNotSupportedOnDynamicCall { .. }
                | Self::PositionalAfterLabeled { .. }
                | Self::UnknownLabel { .. }
                | Self::DuplicateParameterBinding { .. }
                | Self::OutOfOrderLabel { .. }
        )
    }

    pub fn message(&self) -> String {
        match self {
            Self::LabelsNotSupportedOnDynamicCall { label, .. } => format!(
                "labeled argument `{label}:` is not supported when calling a dynamic function value"
            ),
            Self::PositionalAfterLabeled { .. } => {
                "positional argument cannot follow a labeled argument".into()
            }
            Self::UnknownLabel { label, .. } => {
                format!("unknown argument label `{label}`")
            }
            Self::DuplicateParameterBinding {
                label,
                already_positional: true,
                ..
            } => format!(
                "parameter `{label}` is already bound by a preceding positional argument"
            ),
            Self::DuplicateParameterBinding {
                label,
                already_positional: false,
                ..
            } => format!("duplicate argument for parameter `{label}`"),
            Self::OutOfOrderLabel {
                label,
                previous_label,
                ..
            } => format!(
                "labeled argument `{label}` is out of declaration order; it must appear before `{previous_label}`"
            ),
            Self::TooManyArguments {
                min_expected,
                max_expected,
                actual,
                ..
            } => {
                if min_expected == max_expected {
                    format!("function expects {max_expected} arguments, got {actual}")
                } else {
                    format!(
                        "function expects {min_expected} to {max_expected} arguments, got {actual}"
                    )
                }
            }
            Self::MissingRequiredParameter {
                param_name: Some(name),
                min_expected,
                max_expected: Some(max_expected),
                actual,
                ..
            } => {
                if min_expected == max_expected {
                    format!(
                        "missing required argument `{name}` (function expects {max_expected} arguments, got {actual})"
                    )
                } else {
                    format!(
                        "missing required argument `{name}` (function expects {min_expected} to {max_expected} arguments, got {actual})"
                    )
                }
            }
            Self::MissingRequiredParameter {
                param_name: Some(name),
                min_expected,
                max_expected: None,
                actual,
                ..
            } => format!(
                "missing required argument `{name}` (function expects at least {min_expected} arguments, got {actual})"
            ),
            Self::MissingRequiredParameter {
                param_name: None,
                min_expected,
                max_expected: Some(max_expected),
                actual,
                ..
            } => {
                if min_expected == max_expected {
                    format!("function expects {max_expected} arguments, got {actual}")
                } else {
                    format!(
                        "function expects {min_expected} to {max_expected} arguments, got {actual}"
                    )
                }
            }
            Self::MissingRequiredParameter {
                param_name: None,
                min_expected,
                max_expected: None,
                actual,
                ..
            } => format!(
                "function expects {min_expected} to unbounded arguments, got {actual}"
            ),
            Self::UnexpectedTrailingCallable {
                min_expected,
                max_expected: Some(max_expected),
                actual,
                ..
            } => {
                if min_expected == max_expected {
                    format!("function expects {max_expected} arguments, got {actual}")
                } else {
                    format!(
                        "function expects {min_expected} to {max_expected} arguments, got {actual}"
                    )
                }
            }
            Self::UnexpectedTrailingCallable {
                min_expected,
                max_expected: None,
                actual,
                ..
            } => format!(
                "function expects {min_expected} to unbounded arguments, got {actual}"
            ),
        }
    }
}

fn compute_label_span(arg: &Argument) -> Option<Span> {
    let label = arg.label.as_ref()?;
    let end = (arg.span.start + label.len()).min(arg.span.end);
    Some(Span {
        start: arg.span.start,
        end,
    })
}

fn signature_arity_bounds(signature: &CallShapeSignature) -> (usize, Option<usize>) {
    let min_expected = signature
        .params
        .iter()
        .filter(|p| !p.omission.is_omittable())
        .count();
    let max_expected = (!signature.is_variadic).then_some(signature.params.len());
    (min_expected, max_expected)
}

/// Binds parenthesized call arguments and an optional trailing block/lambda
/// against `signature`, enforcing:
/// 1. Contiguous positional prefix (`0..k`)
/// 2. Strictly declaration-ordered labeled suffix
/// 3. At-most-once binding for every formal parameter
/// 4. Trailing callable binding across defaulted prefix parameters
/// 5. Omission filling (`Defaulted`, `ImplicitNone`, `OmittedNative`)
pub fn bind_call_shape(
    signature: &CallShapeSignature,
    parenthesized_args: &[Argument],
    trailing: Option<TrailingSyntax>,
) -> Result<BoundCall, CallBindError> {
    let param_count = signature.params.len();
    let (min_expected, max_expected) = signature_arity_bounds(signature);
    let total_supplied = parenthesized_args.len() + usize::from(trailing.is_some());

    let mut explicit_slots: Vec<Option<BoundSlot>> = vec![None; param_count];
    let mut source_to_param = Vec::with_capacity(parenthesized_args.len());
    let mut variadic_args = Vec::new();

    let mut saw_labeled = false;
    let mut last_labeled_param: Option<(usize, String)> = None;
    let mut highest_bound_param: Option<usize> = None;

    for (src_idx, arg) in parenthesized_args.iter().enumerate() {
        if let Some(label) = &arg.label {
            let label_span = compute_label_span(arg).unwrap_or(arg.span);
            if !signature.allow_labels {
                return Err(CallBindError::LabelsNotSupportedOnDynamicCall {
                    label: label.clone(),
                    span: label_span,
                });
            }
            saw_labeled = true;

            let matching_indices: Vec<usize> = signature
                .params
                .iter()
                .enumerate()
                .filter_map(|(idx, p)| (p.label.as_deref() == Some(label.as_str())).then_some(idx))
                .collect();

            let Some(&target_idx) = matching_indices.first() else {
                return Err(CallBindError::UnknownLabel {
                    label: label.clone(),
                    span: label_span,
                });
            };

            if let Some(existing) = &explicit_slots[target_idx] {
                let was_positional = matches!(
                    existing,
                    BoundSlot::Explicit {
                        label_span: None,
                        ..
                    }
                );
                return Err(CallBindError::DuplicateParameterBinding {
                    label: label.clone(),
                    already_positional: was_positional,
                    span: label_span,
                });
            }

            if let Some((prev_idx, ref prev_label)) = last_labeled_param
                && target_idx < prev_idx
            {
                return Err(CallBindError::OutOfOrderLabel {
                    label: label.clone(),
                    previous_label: prev_label.clone(),
                    span: label_span,
                });
            }

            explicit_slots[target_idx] = Some(BoundSlot::Explicit {
                source_arg_index: src_idx,
                argument_span: arg.span,
                value_span: arg.value.span,
                label_span: Some(label_span),
            });
            source_to_param.push(ParamIndex(target_idx));
            last_labeled_param = Some((target_idx, label.clone()));
            highest_bound_param = Some(highest_bound_param.map_or(target_idx, |h| h.max(target_idx)));
        } else {
            if saw_labeled {
                return Err(CallBindError::PositionalAfterLabeled { span: arg.span });
            }
            if src_idx < param_count {
                explicit_slots[src_idx] = Some(BoundSlot::Explicit {
                    source_arg_index: src_idx,
                    argument_span: arg.span,
                    value_span: arg.value.span,
                    label_span: None,
                });
                source_to_param.push(ParamIndex(src_idx));
                highest_bound_param = Some(src_idx);
            } else if signature.is_variadic {
                let var_offset = variadic_args.len();
                variadic_args.push(VariadicArgBinding {
                    source_arg_index: Some(src_idx),
                    argument_span: arg.span,
                    value_span: arg.value.span,
                    is_trailing_callable: false,
                });
                source_to_param.push(ParamIndex(param_count + var_offset));
            } else {
                return Err(CallBindError::TooManyArguments {
                    min_expected,
                    max_expected: param_count,
                    actual: total_supplied,
                    span: arg.span,
                });
            }
        }
    }

    // Bind optional trailing `{ ... }` block or `{ x -> ... }` lambda.
    let mut trailing_binding = None;
    if let Some(tr) = trailing {
        let start_search = highest_bound_param.map_or(0, |h| h + 1);
        if start_search > param_count || (start_search == param_count && !signature.is_variadic) {
            return Err(CallBindError::UnexpectedTrailingCallable {
                min_expected,
                max_expected,
                actual: total_supplied,
                span: tr.span(),
            });
        }

        if start_search == param_count && signature.is_variadic {
            if !signature.variadic_accepts_callable {
                return Err(CallBindError::UnexpectedTrailingCallable {
                    min_expected,
                    max_expected,
                    actual: total_supplied,
                    span: tr.span(),
                });
            }
            let var_idx = variadic_args.len();
            variadic_args.push(VariadicArgBinding {
                source_arg_index: tr.source_arg_index(),
                argument_span: tr.span(),
                value_span: tr.span(),
                is_trailing_callable: true,
            });
            trailing_binding = Some(TrailingBinding::Variadic(var_idx));
        } else {
            // Find required parameters in `start_search..param_count`.
            let required_in_tail: Vec<usize> = (start_search..param_count)
                .filter(|&idx| !signature.params[idx].omission.is_omittable())
                .collect();

            let chosen_slot = match required_in_tail.as_slice() {
                // Exactly one required parameter remains after bound arguments
                // (e.g. `button { ... }` with `(Any, Optional<Fn>)`, or
                // `scoped { ... }` with `(Duration = 300ms, body: () -> Unit)`).
                [req_idx] => {
                    if !signature.params[*req_idx].accepts_trailing_callable {
                        return Err(CallBindError::UnexpectedTrailingCallable {
                            min_expected,
                            max_expected,
                            actual: total_supplied,
                            span: tr.span(),
                        });
                    }
                    Some(*req_idx)
                }
                // Multiple required parameters remain -> call is missing earlier required args,
                // OR if none of them even accepts a callable, trailing callable is unexpected.
                [first_req, ..] => {
                    let any_callable = required_in_tail
                        .iter()
                        .any(|&idx| signature.params[idx].accepts_trailing_callable);
                    if !any_callable {
                        return Err(CallBindError::UnexpectedTrailingCallable {
                            min_expected,
                            max_expected,
                            actual: total_supplied,
                            span: tr.span(),
                        });
                    }
                    return Err(CallBindError::MissingRequiredParameter {
                        param_index: ParamIndex(*first_req),
                        param_name: signature.params[*first_req].label.clone(),
                        min_expected,
                        max_expected,
                        actual: total_supplied,
                    });
                }
                // Zero required parameters remain in `start_search..param_count`
                // (all remaining formal slots are DefaultConst / ImplicitNone / NativeOmission).
                [] => {
                    if signature.params[param_count - 1].accepts_trailing_callable {
                        Some(param_count - 1)
                    } else {
                        (start_search..param_count)
                            .rfind(|&idx| signature.params[idx].accepts_trailing_callable)
                    }
                }
            };

            if let Some(slot_idx) = chosen_slot {
                explicit_slots[slot_idx] = Some(BoundSlot::TrailingCallable {
                    source_arg_index: tr.source_arg_index(),
                    span: tr.span(),
                });
                trailing_binding = Some(TrailingBinding::Param(ParamIndex(slot_idx)));
            } else if signature.is_variadic && signature.variadic_accepts_callable {
                let var_idx = variadic_args.len();
                variadic_args.push(VariadicArgBinding {
                    source_arg_index: tr.source_arg_index(),
                    argument_span: tr.span(),
                    value_span: tr.span(),
                    is_trailing_callable: true,
                });
                trailing_binding = Some(TrailingBinding::Variadic(var_idx));
            } else {
                return Err(CallBindError::UnexpectedTrailingCallable {
                    min_expected,
                    max_expected,
                    actual: total_supplied,
                    span: tr.span(),
                });
            }
        }
    }

    // Materialize omitted parameter slots and verify no Required parameter was skipped.
    let mut slots = Vec::with_capacity(param_count);
    for (idx, maybe_bound) in explicit_slots.into_iter().enumerate() {
        if let Some(bound) = maybe_bound {
            slots.push(bound);
            continue;
        }
        match &signature.params[idx].omission {
            ParameterOmission::Required => {
                return Err(CallBindError::MissingRequiredParameter {
                    param_index: ParamIndex(idx),
                    param_name: signature.params[idx].label.clone(),
                    min_expected,
                    max_expected,
                    actual: total_supplied,
                });
            }
            ParameterOmission::DefaultConst(value) => {
                slots.push(BoundSlot::Defaulted {
                    value: value.clone(),
                });
            }
            ParameterOmission::ImplicitNone => {
                slots.push(BoundSlot::ImplicitNone);
            }
            ParameterOmission::NativeOmission => {
                slots.push(BoundSlot::OmittedNative);
            }
        }
    }

    Ok(BoundCall {
        slots,
        source_to_param,
        variadic_args,
        trailing: trailing_binding,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_program;

    fn parse_first_call(src: &str) -> (Vec<Argument>, Option<Block>) {
        let program = parse_program(src).expect("valid call syntax");
        let Some(crate::Stmt::Expr(Expr {
            kind:
                ExprKind::Call {
                    arguments,
                    trailing_block,
                    ..
                },
            ..
        })) = program.statements.into_iter().next()
        else {
            panic!("expected top-level call expression");
        };
        (arguments, trailing_block)
    }

    fn param(label: &str, omission: ParameterOmission, callable: bool) -> CallParamSpec {
        CallParamSpec {
            label: Some(label.to_string()),
            omission,
            accepts_trailing_callable: callable,
        }
    }

    #[test]
    fn enforces_positional_prefix_and_ordered_labeled_suffix() {
        let sig = CallShapeSignature {
            params: vec![
                param("a", ParameterOmission::Required, false),
                param("b", ParameterOmission::DefaultConst(ConstValue::Int(3)), false),
                param("c", ParameterOmission::DefaultConst(ConstValue::Int(4)), false),
            ],
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: true,
        };

        // Allowed forms from Astra §4.4
        for valid in [
            "foo(1)",
            "foo(1, 8)",
            "foo(1, 8, 9)",
            "foo(1, b: 8)",
            "foo(1, c: 9)",
            "foo(1, b: 8, c: 9)",
            "foo(a: 1, c: 9)",
        ] {
            let (args, block) = parse_first_call(valid);
            let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
            assert!(
                bind_call_shape(&sig, p_args, trailing).is_ok(),
                "expected `{valid}` to bind cleanly"
            );
        }

        // `foo(1, c: 9)` skips `b` -> `b` is Defaulted(3), `c` is Explicit(1)
        let (args, block) = parse_first_call("foo(1, c: 9)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        let bound = bind_call_shape(&sig, p_args, trailing).unwrap();
        assert_eq!(bound.source_to_param, vec![ParamIndex(0), ParamIndex(2)]);
        assert!(matches!(
            bound.slots[0],
            BoundSlot::Explicit {
                source_arg_index: 0,
                ..
            }
        ));
        assert_eq!(
            bound.slots[1],
            BoundSlot::Defaulted {
                value: ConstValue::Int(3)
            }
        );
        assert!(matches!(
            bound.slots[2],
            BoundSlot::Explicit {
                source_arg_index: 1,
                ..
            }
        ));

        // Rejected forms from Astra §4.4
        let (args, block) = parse_first_call("foo(b: 8, 1)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        assert!(matches!(
            bind_call_shape(&sig, p_args, trailing),
            Err(CallBindError::PositionalAfterLabeled { .. })
        ));

        let (args, block) = parse_first_call("foo(1, c: 9, b: 8)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        assert!(matches!(
            bind_call_shape(&sig, p_args, trailing),
            Err(CallBindError::OutOfOrderLabel { .. })
        ));

        let (args, block) = parse_first_call("foo(1, b: 8, b: 9)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        assert!(matches!(
            bind_call_shape(&sig, p_args, trailing),
            Err(CallBindError::DuplicateParameterBinding {
                already_positional: false,
                ..
            })
        ));

        let (args, block) = parse_first_call("foo(1, unknown: 9)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        assert!(matches!(
            bind_call_shape(&sig, p_args, trailing),
            Err(CallBindError::UnknownLabel { .. })
        ));

        let (args, block) = parse_first_call("foo(1, a: 8)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        assert!(matches!(
            bind_call_shape(&sig, p_args, trailing),
            Err(CallBindError::DuplicateParameterBinding {
                already_positional: true,
                ..
            })
        ));
    }

    #[test]
    fn binds_trailing_callable_skipping_default_parameters_and_preserves_button_shape() {
        let scoped_sig = CallShapeSignature {
            params: vec![
                param(
                    "duration",
                    ParameterOmission::DefaultConst(ConstValue::Duration(
                        ScriptDuration::from_nanos(300_000_000),
                    )),
                    false,
                ),
                param("body", ParameterOmission::Required, true),
            ],
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: true,
        };

        let (args, block) = parse_first_call("scoped { work() }");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        let bound = bind_call_shape(&scoped_sig, p_args, trailing).unwrap();
        assert!(matches!(bound.slots[0], BoundSlot::Defaulted { .. }));
        assert!(matches!(bound.slots[1], BoundSlot::TrailingCallable { .. }));
        assert_eq!(bound.trailing, Some(TrailingBinding::Param(ParamIndex(1))));

        // Native `button` shape: `(Any, Optional<() -> Unit>)`
        let button_sig = CallShapeSignature {
            params: vec![
                param("value", ParameterOmission::Required, true),
                param("content", ParameterOmission::NativeOmission, true),
            ],
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: true,
        };
        let (args1, block1) = parse_first_call("button { text(\"Start\") }");
        let (p1, t1) = split_call_arguments(&args1, block1.as_ref());
        let bound1 = bind_call_shape(&button_sig, p1, t1).unwrap();
        assert!(matches!(bound1.slots[0], BoundSlot::TrailingCallable { .. }));
        assert_eq!(bound1.slots[1], BoundSlot::OmittedNative);

        let (args2, block2) = parse_first_call("button(1) { text(\"Start\") }");
        let (p2, t2) = split_call_arguments(&args2, block2.as_ref());
        let bound2 = bind_call_shape(&button_sig, p2, t2).unwrap();
        assert!(matches!(bound2.slots[0], BoundSlot::Explicit { .. }));
        assert!(matches!(bound2.slots[1], BoundSlot::TrailingCallable { .. }));
    }

    #[test]
    fn rejects_labels_on_dynamic_callable() {
        let dyn_sig = CallShapeSignature {
            params: vec![CallParamSpec {
                label: None,
                omission: ParameterOmission::Required,
                accepts_trailing_callable: false,
            }],
            is_variadic: false,
            variadic_accepts_callable: false,
            allow_labels: false,
        };
        let (args, block) = parse_first_call("f(b: 3)");
        let (p_args, trailing) = split_call_arguments(&args, block.as_ref());
        assert!(matches!(
            bind_call_shape(&dyn_sig, p_args, trailing),
            Err(CallBindError::LabelsNotSupportedOnDynamicCall { .. })
        ));
    }
}
