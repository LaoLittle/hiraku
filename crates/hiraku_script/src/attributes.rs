//! Closed built-in `@:attr(...)` registry separating language-semantic attributes
//! from pure authoring/inspector metadata attributes.
//!
//! Pure authoring strings and symbols are validated strictly as compile-time
//! literal AST trees and are NEVER interned into the runtime [`crate::SymbolManifest`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    Argument, Attribute, Expr, ExprKind, Program, ScriptDuration, ScriptType, Stmt, TypeExpr,
    TypeExprKind,
    call_binding::eval_const_default_expr,
    hir::LoweringError,
    span::Span,
};

/// Behavioral category of a built-in `@:` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttributeClass {
    /// Affects compilation, warnings, inlining, or statement-commit semantics.
    LanguageSemantic,
    /// Pure declaration metadata consumed by Inspector / LSP / Project Checker;
    /// zero effect on VM bytecode execution.
    Authoring,
}

/// Grammatical declaration target to which an `@:` attribute is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttributeTarget {
    Function,
    Method,
    Struct,
    Enum,
    EnumVariant,
    Parameter,
    Field,
}

impl AttributeTarget {
    pub const fn plural_noun(self) -> &'static str {
        match self {
            Self::Function => "functions",
            Self::Method => "methods",
            Self::Struct => "structs",
            Self::Enum => "enums",
            Self::EnumVariant => "enum variants",
            Self::Parameter => "parameters",
            Self::Field => "struct fields",
        }
    }
}

/// Bitset of allowed [`AttributeTarget`]s for an [`AttributeSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AttributeTargets(u8);

impl AttributeTargets {
    pub const FUNCTION: Self = Self(1 << 0);
    pub const METHOD: Self = Self(1 << 1);
    pub const STRUCT: Self = Self(1 << 2);
    pub const ENUM: Self = Self(1 << 3);
    pub const ENUM_VARIANT: Self = Self(1 << 4);
    pub const PARAMETER: Self = Self(1 << 5);
    pub const FIELD: Self = Self(1 << 6);

    pub const CALLABLE: Self = Self(Self::FUNCTION.0 | Self::METHOD.0);
    pub const VALUE_SLOT: Self = Self(Self::PARAMETER.0 | Self::FIELD.0);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, target: AttributeTarget) -> bool {
        let bit = match target {
            AttributeTarget::Function => Self::FUNCTION.0,
            AttributeTarget::Method => Self::METHOD.0,
            AttributeTarget::Struct => Self::STRUCT.0,
            AttributeTarget::Enum => Self::ENUM.0,
            AttributeTarget::EnumVariant => Self::ENUM_VARIANT.0,
            AttributeTarget::Parameter => Self::PARAMETER.0,
            AttributeTarget::Field => Self::FIELD.0,
        };
        (self.0 & bit) != 0
    }

    pub fn describe(self) -> String {
        let all = [
            AttributeTarget::Function,
            AttributeTarget::Method,
            AttributeTarget::Struct,
            AttributeTarget::Enum,
            AttributeTarget::EnumVariant,
            AttributeTarget::Parameter,
            AttributeTarget::Field,
        ];
        let names: Vec<&'static str> = all
            .into_iter()
            .filter(|t| self.contains(*t))
            .map(AttributeTarget::plural_noun)
            .collect();
        match names.as_slice() {
            [] => "no targets".into(),
            [only] => (*only).to_string(),
            [a, b] => format!("{a} and {b}"),
            many => {
                let last = many[many.len() - 1];
                let head = &many[..many.len() - 1];
                format!("{}, and {last}", head.join(", "))
            }
        }
    }
}

/// Static specification of one built-in `@:` attribute in [`BuiltinAttributeRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttributeSpec {
    pub name: &'static str,
    pub class: AttributeClass,
    pub targets: AttributeTargets,
    pub repeatable: bool,
    pub signature: &'static str,
    pub summary: &'static str,
}

const BUILTIN_ATTRIBUTES: &[AttributeSpec] = &[
    // --- LanguageSemantic (5) ---
    AttributeSpec {
        name: "inline",
        class: AttributeClass::LanguageSemantic,
        targets: AttributeTargets::CALLABLE,
        repeatable: false,
        signature: "@:inline",
        summary: "Requests MIR-level call inlining for this function or extension method.",
    },
    AttributeSpec {
        name: "mustUse",
        class: AttributeClass::LanguageSemantic,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::STRUCT),
        repeatable: false,
        signature: "@:mustUse",
        summary: "Emits a compile warning when the returned value or struct instance is discarded.",
    },
    AttributeSpec {
        name: "trackCaller",
        class: AttributeClass::LanguageSemantic,
        targets: AttributeTargets::CALLABLE,
        repeatable: false,
        signature: "@:trackCaller",
        summary: "Preserves caller source location across stack frames for diagnostics and panics.",
    },
    AttributeSpec {
        name: "statementCommit",
        class: AttributeClass::LanguageSemantic,
        targets: AttributeTargets::CALLABLE,
        repeatable: false,
        signature: "@:statementCommit",
        summary: "Registers this single-parameter function as the implicit statement-commit hook for its input builder type.",
    },
    AttributeSpec {
        name: "entry",
        class: AttributeClass::LanguageSemantic,
        targets: AttributeTargets::FUNCTION,
        repeatable: false,
        signature: "@:entry",
        summary: "Marks an exported function as an embedding entry point.",
    },
    AttributeSpec {
        name: "context",
        class: AttributeClass::LanguageSemantic,
        targets: AttributeTargets::CALLABLE,
        repeatable: false,
        signature: "@:context(name: Type, ...)",
        summary: "Declares compile-time context parameters resolved implicitly by type from the enclosing lexical scope.",
    },
    // --- Authoring (18) ---
    AttributeSpec {
        name: "fluent",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE,
        repeatable: false,
        signature: "@:fluent(group: String, label: String, order: Int, pinned: Bool, cardinality: .singleton | .orderedList | .sequential | .exclusiveGroup)",
        summary: "Declares Inspector fluent-modifier grouping, ordering, pinning, and cardinality.",
    },
    AttributeSpec {
        name: "range",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::VALUE_SLOT,
        repeatable: false,
        signature: "@:range(min, max, soft: (softMin, softMax), step: Float, precision: Int, unit: String)",
        summary: "Declares authoring numeric or duration bounds, soft scrub range, and step.",
    },
    AttributeSpec {
        name: "asset",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::VALUE_SLOT,
        repeatable: false,
        signature: "@:asset(.sfx | .music | .voice | .texture | .character | .script | .stage | .movie | .effect | ...)",
        summary: "Associates a String or String? parameter/field with a typed project asset picker and checker.",
    },
    AttributeSpec {
        name: "subtype",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::VALUE_SLOT,
        repeatable: false,
        signature: "@:subtype(.factor | .percentage | .angleDeg | .durationSec | .pixel | .multiplier | .easing | ...)",
        summary: "Refines a primitive value domain with an Inspector semantic subtype.",
    },
    AttributeSpec {
        name: "project",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::STRUCT),
        repeatable: true,
        signature: "@:project(id: String, params: (Int, ...), label: String, color: Symbol)",
        summary: "Projects one or more formal parameters into a composite or expanded Inspector property.",
    },
    AttributeSpec {
        name: "colorSlice",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::STRUCT),
        repeatable: true,
        signature: "@:colorSlice(start: Int, channels: Int, space: .srgb | .linear, encoding: .byte255 | .float01 | .hexString, alpha: Bool)",
        summary: "Projects consecutive RGB/RGBA channel parameters into a single color property with per-channel expression locking.",
    },
    AttributeSpec {
        name: "scopedCatalog",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::VALUE_SLOT,
        repeatable: false,
        signature: "@:scopedCatalog(.characterPose | .characterMotion | .stageElement, source: String)",
        summary: "Binds a parameter or field to a sibling-dependent dynamic project catalog.",
    },
    AttributeSpec {
        name: "group",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE
            .union(AttributeTargets::STRUCT)
            .union(AttributeTargets::ENUM)
            .union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:group(name: String, order: Int)",
        summary: "Assigns an Inspector section group and optional display order.",
    },
    AttributeSpec {
        name: "label",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE
            .union(AttributeTargets::STRUCT)
            .union(AttributeTargets::ENUM)
            .union(AttributeTargets::ENUM_VARIANT)
            .union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:label(text: String, tooltip: String, placeholder: String, icon: String)",
        summary: "Overrides the human-facing display label, tooltip, placeholder, or icon.",
    },
    AttributeSpec {
        name: "seed",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::VALUE_SLOT,
        repeatable: false,
        signature: "@:seed(constValue)",
        summary: "Supplies an Inspector suggested initial value when adding a property (distinct from a semantic default).",
    },
    AttributeSpec {
        name: "quickPicks",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::VALUE_SLOT,
        repeatable: false,
        signature: "@:quickPicks(value1, value2, ...)",
        summary: "Provides quick-pick preset chips in the Inspector row.",
    },
    AttributeSpec {
        name: "visibleWhen",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:visibleWhen(condition...)",
        summary: "Controls Inspector row visibility from a declarative 3-valued sibling predicate.",
    },
    AttributeSpec {
        name: "enabledWhen",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:enabledWhen(condition...)",
        summary: "Controls Inspector row editability from a declarative 3-valued sibling predicate.",
    },
    AttributeSpec {
        name: "activeWhen",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:activeWhen(condition...)",
        summary: "Marks an Inspector row visually inactive (dimmed but editable) when a sibling predicate is false.",
    },
    AttributeSpec {
        name: "emptyPolicy",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::STRUCT.union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:emptyPolicy(.preserve | .pruneIfEquivalentToAbsent)",
        summary: "Specifies whether reverting the last child key preserves `.{}` or prunes the empty container.",
    },
    AttributeSpec {
        name: "drawer",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE
            .union(AttributeTargets::STRUCT)
            .union(AttributeTargets::ENUM)
            .union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:drawer(id: String)",
        summary: "Requests a named custom PropertyDrawer with graceful fallback if unregistered.",
    },
    AttributeSpec {
        name: "role",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE.union(AttributeTargets::PARAMETER),
        repeatable: false,
        signature: "@:role(.ordinary | .trailingBody | .eventHandler | .reactiveGetter | .contentBuilder)",
        summary: "Declares the semantic callable role for statement framing and closure slots.",
    },
    AttributeSpec {
        name: "preview",
        class: AttributeClass::Authoring,
        targets: AttributeTargets::CALLABLE
            .union(AttributeTargets::STRUCT)
            .union(AttributeTargets::VALUE_SLOT),
        repeatable: false,
        signature: "@:preview(.none | .localOnly | .liveOverride | .debouncedReload | .restartRequired)",
        summary: "Declares real-time scrub preview capability for this declaration or property.",
    },
];

/// Closed registry of all compiler-known `@:` attributes.
pub struct BuiltinAttributeRegistry;

impl BuiltinAttributeRegistry {
    pub const fn all() -> &'static [AttributeSpec] {
        BUILTIN_ATTRIBUTES
    }

    pub fn lookup(name: &str) -> Option<&'static AttributeSpec> {
        BUILTIN_ATTRIBUTES.iter().find(|spec| spec.name == name)
    }
}

const VALID_ASSET_KINDS: &[&str] = &[
    "sfx",
    "music",
    "bgm",
    "voice",
    "audio",
    "texture",
    "image",
    "character",
    "characterPose",
    "characterMotion",
    "script",
    "stage",
    "movie",
    "video",
    "effect",
    "shader",
    "font",
    "hson",
    "any",
];

const VALID_SUBTYPES: &[&str] = &[
    "none",
    "factor",
    "percentage",
    "angleDeg",
    "durationSec",
    "pixel",
    "multiplier",
    "colorSrgb",
    "colorLinear",
    "vec2Position",
    "vec2Size",
    "vec2Scale",
    "rectEdges4",
    "vec3Position",
    "vec3EulerDeg",
    "assetPath",
    "catalogSymbol",
    "scopedCatalog",
    "markupText",
    "easing",
];

const VALID_FLUENT_CARDINALITIES: &[&str] = &[
    "singleton",
    "orderedList",
    "sequential",
    "exclusiveGroup",
];

const VALID_SCOPED_CATALOGS: &[&str] = &[
    "characterPose",
    "characterMotion",
    "stageElement",
];

const VALID_EMPTY_POLICIES: &[&str] = &[
    "preserve",
    "pruneIfEquivalentToAbsent",
];

const VALID_RECORD_SEMANTICS: &[&str] = &[
    "complete",
    "sparseMerge",
    "replaceWithDefaults",
];

const VALID_CALLABLE_ROLES: &[&str] = &[
    "ordinary",
    "trailingBody",
    "eventHandler",
    "reactiveGetter",
    "contentBuilder",
];

const VALID_PREVIEW_MODES: &[&str] = &[
    "none",
    "localOnly",
    "liveOverride",
    "debouncedReload",
    "restartRequired",
];

const VALID_CONDITION_OPS: &[&str] = &[
    "isSet",
    "eq",
    "ne",
    "gt",
    "lt",
    "variantIs",
    "and",
    "or",
    "not",
];

/// Pure compile-time literal representation for attribute arguments.
#[derive(Clone, Debug, PartialEq)]
pub enum AttrConstValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Duration(ScriptDuration),
    String(String),
    Symbol(String),
    Tuple(Vec<AttrConstValue>),
    List(Vec<AttrConstValue>),
    Record(Vec<(String, AttrConstValue)>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BoundScalar {
    Number(f64),
    DurationNanos(i64),
}

impl BoundScalar {
    fn as_comparable_f64(self) -> f64 {
        match self {
            Self::Number(v) => v,
            Self::DurationNanos(n) => n as f64,
        }
    }

    fn is_duration(self) -> bool {
        matches!(self, Self::DurationNanos(_))
    }
}

impl AttrConstValue {
    fn as_string(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_symbol_or_string(&self) -> Option<&str> {
        match self {
            Self::Symbol(s) | Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::UInt(n) => i64::try_from(*n).ok(),
            _ => None,
        }
    }

    fn as_bound_scalar(&self) -> Option<BoundScalar> {
        match self {
            Self::Int(n) => Some(BoundScalar::Number(*n as f64)),
            Self::UInt(n) => Some(BoundScalar::Number(*n as f64)),
            Self::Float(v) if v.is_finite() => Some(BoundScalar::Number(*v)),
            Self::Duration(d) => Some(BoundScalar::DurationNanos(d.as_nanos())),
            _ => None,
        }
    }
}

pub fn eval_attribute_const_expr(attr_name: &str, expr: &Expr) -> Result<AttrConstValue, LoweringError> {
    eval_attr_expr_inner(attr_name, expr, 0)
}

fn eval_attr_expr_inner(
    attr_name: &str,
    expr: &Expr,
    depth: usize,
) -> Result<AttrConstValue, LoweringError> {
    if depth > crate::limits::MAX_SYNTAX_DEPTH {
        return Err(LoweringError {
            message: format!("@:{attr_name} constant argument nesting depth exceeded"),
            span: expr.span,
        });
    }
    let non_const = || LoweringError {
        message: format!("@:{attr_name} requires compile-time constant literal arguments"),
        span: expr.span,
    };
    match &expr.kind {
        ExprKind::Null => Ok(AttrConstValue::Null),
        ExprKind::Bool(v) => Ok(AttrConstValue::Bool(*v)),
        ExprKind::Integer(v) => match i64::try_from(*v) {
            Ok(signed) => Ok(AttrConstValue::Int(signed)),
            Err(_) => Ok(AttrConstValue::UInt(*v)),
        },
        ExprKind::Duration(nanos) => {
            let nanos = i64::try_from(*nanos).map_err(|_| LoweringError {
                message: format!("@:{attr_name} duration literal is out of range"),
                span: expr.span,
            })?;
            Ok(AttrConstValue::Duration(ScriptDuration::from_nanos(nanos)))
        }
        ExprKind::Number { value, .. } => {
            if !value.is_finite() {
                return Err(LoweringError {
                    message: format!("@:{attr_name} numeric literal must be finite"),
                    span: expr.span,
                });
            }
            Ok(AttrConstValue::Float(*value))
        }
        ExprKind::String {
            value,
            interpolations,
            ..
        } => {
            if !interpolations.is_empty() || crate::template::has_exact_template_env_reads(value) {
                return Err(LoweringError {
                    message: format!(
                        "@:{attr_name} string arguments cannot contain format string interpolation or `#env` references"
                    ),
                    span: expr.span,
                });
            }
            Ok(AttrConstValue::String(value.clone()))
        }
        ExprKind::Symbol(name) => Ok(AttrConstValue::Symbol(name.clone())),
        ExprKind::UnaryMinus(inner) => match &inner.kind {
            ExprKind::Integer(9_223_372_036_854_775_808) => Ok(AttrConstValue::Int(i64::MIN)),
            ExprKind::Integer(v) => {
                let signed = i64::try_from(*v)
                    .ok()
                    .and_then(i64::checked_neg)
                    .ok_or_else(non_const)?;
                Ok(AttrConstValue::Int(signed))
            }
            ExprKind::Duration(nanos) => {
                let neg = nanos
                    .checked_neg()
                    .and_then(|v| i64::try_from(v).ok())
                    .ok_or_else(|| LoweringError {
                        message: format!("@:{attr_name} duration literal is out of range"),
                        span: expr.span,
                    })?;
                Ok(AttrConstValue::Duration(ScriptDuration::from_nanos(neg)))
            }
            ExprKind::Number { value, .. } => {
                let neg = -*value;
                if !neg.is_finite() {
                    return Err(LoweringError {
                        message: format!("@:{attr_name} numeric literal must be finite"),
                        span: expr.span,
                    });
                }
                Ok(AttrConstValue::Float(neg))
            }
            _ => Err(non_const()),
        },
        ExprKind::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(eval_attr_expr_inner(attr_name, item, depth + 1)?);
            }
            Ok(AttrConstValue::Tuple(out))
        }
        ExprKind::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(eval_attr_expr_inner(attr_name, item, depth + 1)?);
            }
            Ok(AttrConstValue::List(out))
        }
        ExprKind::StructLiteral(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for field in fields {
                out.push((
                    field.name.clone(),
                    eval_attr_expr_inner(attr_name, &field.value, depth + 1)?,
                ));
            }
            Ok(AttrConstValue::Record(out))
        }
        _ => Err(non_const()),
    }
}

struct ParsedAttrArgs<'a> {
    positional: Vec<(AttrConstValue, &'a Argument)>,
    named: BTreeMap<&'a str, (AttrConstValue, &'a Argument)>,
}

impl<'a> ParsedAttrArgs<'a> {
    fn parse(attr: &'a Attribute, errors: &mut Vec<LoweringError>) -> Option<Self> {
        let mut positional = Vec::new();
        let mut named: BTreeMap<&'a str, (AttrConstValue, &'a Argument)> = BTreeMap::new();
        let mut saw_named = false;
        let mut ok = true;

        for arg in &attr.arguments {
            if arg.trailing {
                errors.push(LoweringError {
                    message: format!("@:{} does not accept trailing closures", attr.name),
                    span: arg.span,
                });
                ok = false;
                continue;
            }
            let val = match eval_attribute_const_expr(&attr.name, &arg.value) {
                Ok(v) => v,
                Err(err) => {
                    errors.push(err);
                    ok = false;
                    continue;
                }
            };
            if let Some(label) = arg.label.as_deref() {
                saw_named = true;
                if named.contains_key(label) {
                    errors.push(LoweringError {
                        message: format!(
                            "duplicate argument label `{label}` in @:{}",
                            attr.name
                        ),
                        span: arg.span,
                    });
                    ok = false;
                } else {
                    named.insert(label, (val, arg));
                }
            } else if saw_named {
                errors.push(LoweringError {
                    message: format!(
                        "positional argument cannot follow a labeled argument in @:{}",
                        attr.name
                    ),
                    span: arg.span,
                });
                ok = false;
            } else {
                positional.push((val, arg));
            }
        }
        ok.then_some(Self { positional, named })
    }

    fn reject_unknown_labels(
        &self,
        attr_name: &str,
        allowed: &[&str],
        errors: &mut Vec<LoweringError>,
    ) -> bool {
        let mut ok = true;
        for (&label, (_, arg)) in &self.named {
            if !allowed.contains(&label) {
                errors.push(LoweringError {
                    message: format!("unknown argument `{label}` for @:{attr_name}"),
                    span: arg.span,
                });
                ok = false;
            }
        }
        ok
    }
}

/// Classification of a value slot's resolved type for `@:range` and `@:asset` validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotTypeCategory {
    Numeric,
    Duration,
    StringLike,
    Other,
    Unknown,
}

pub fn classify_script_type_for_attribute(ty: &ScriptType) -> SlotTypeCategory {
    match ty {
        ScriptType::Int | ScriptType::UInt | ScriptType::Float => {
            SlotTypeCategory::Numeric
        }
        ScriptType::Duration => SlotTypeCategory::Duration,
        ScriptType::String => SlotTypeCategory::StringLike,
        ScriptType::Optional(inner) => classify_script_type_for_attribute(inner),
        _ => SlotTypeCategory::Other,
    }
}

fn classify_ast_type_for_attribute(
    ty: &TypeExpr,
    local_aliases: &BTreeMap<String, &TypeExpr>,
    local_non_primitives: &BTreeSet<String>,
    depth: usize,
) -> SlotTypeCategory {
    if depth > 16 {
        return SlotTypeCategory::Unknown;
    }
    match &ty.kind {
        TypeExprKind::Nullable(inner) => {
            classify_ast_type_for_attribute(inner, local_aliases, local_non_primitives, depth + 1)
        }
        TypeExprKind::Applied { name, arguments } if name == "Optional" && arguments.len() == 1 => {
            classify_ast_type_for_attribute(
                &arguments[0],
                local_aliases,
                local_non_primitives,
                depth + 1,
            )
        }
        TypeExprKind::Named(name) => match name.as_str() {
            "Int" | "UInt" | "Float" => SlotTypeCategory::Numeric,
            "Duration" => SlotTypeCategory::Duration,
            "String" => SlotTypeCategory::StringLike,
            "Bool" | "Unit" | "Never" | "Any" | "Function" | "Task" | "Module" | "Symbol"
            | "Selector" | "TextTemplate" => SlotTypeCategory::Other,
            other => {
                if let Some(aliased) = local_aliases.get(other) {
                    classify_ast_type_for_attribute(
                        aliased,
                        local_aliases,
                        local_non_primitives,
                        depth + 1,
                    )
                } else if local_non_primitives.contains(other) {
                    SlotTypeCategory::Other
                } else {
                    SlotTypeCategory::Unknown
                }
            }
        },
        TypeExprKind::Unit
        | TypeExprKind::Tuple(_)
        | TypeExprKind::Union(_)
        | TypeExprKind::Function { .. }
        | TypeExprKind::List(_)
        | TypeExprKind::Record(_)
        | TypeExprKind::Applied { .. } => SlotTypeCategory::Other,
        TypeExprKind::Member { .. } | TypeExprKind::Qualified { .. } => SlotTypeCategory::Unknown,
    }
}

/// Validates a list of `@:` attributes attached to `target` (with optional resolved
/// `slot_category` and human-readable type name for `@:range` / `@:asset`).
pub fn validate_attribute_list(
    attributes: &[Attribute],
    target: AttributeTarget,
    slot_category: Option<(SlotTypeCategory, &str)>,
    errors: &mut Vec<LoweringError>,
) {
    let mut seen_non_repeatable: BTreeSet<&str> = BTreeSet::new();

    for attr in attributes {
        if attr.name == "<error>" {
            continue;
        }
        let Some(spec) = BuiltinAttributeRegistry::lookup(&attr.name) else {
            errors.push(LoweringError {
                message: format!(
                    "unknown attribute `@:{}`; custom attributes are not supported",
                    attr.name
                ),
                span: attr.span,
            });
            continue;
        };

        if !spec.targets.contains(target) {
            errors.push(LoweringError {
                message: format!(
                    "@:{} applies only to {}, not {}",
                    spec.name,
                    spec.targets.describe(),
                    target.plural_noun()
                ),
                span: attr.span,
            });
            continue;
        }

        if !spec.repeatable && !seen_non_repeatable.insert(spec.name) {
            errors.push(LoweringError {
                message: format!("duplicate `@:{}` attribute", spec.name),
                span: attr.span,
            });
            continue;
        }

        let Some(args) = ParsedAttrArgs::parse(attr, errors) else {
            continue;
        };

        validate_specific_attribute(spec, attr, &args, slot_category, errors);
    }
}

fn validate_specific_attribute(
    spec: &AttributeSpec,
    attr: &Attribute,
    args: &ParsedAttrArgs<'_>,
    slot_category: Option<(SlotTypeCategory, &str)>,
    errors: &mut Vec<LoweringError>,
) {
    match spec.name {
        "inline" | "mustUse" | "trackCaller" | "statementCommit" | "entry" => {
            if !args.positional.is_empty() || !args.named.is_empty() {
                errors.push(LoweringError {
                    message: format!("@:{} does not take arguments", spec.name),
                    span: attr.span,
                });
            }
        }
        "context" => {
            if attr.parameters.is_empty() {
                errors.push(LoweringError {
                    message: "@:context requires at least one typed parameter, e.g. `@:context(theme: Theme)`".into(),
                    span: attr.span,
                });
            }
        }
        "range" => validate_range_attribute(attr, args, slot_category, errors),
        "asset" => validate_asset_attribute(attr, args, slot_category, errors),
        "subtype" => {
            args.reject_unknown_labels(
                "subtype",
                &["kind", "alpha", "hdr", "encoding", "yUp", "multiline"],
                errors,
            );
            if args.positional.len() > 1 {
                errors.push(LoweringError {
                    message: "@:subtype accepts at most 1 positional kind argument".into(),
                    span: attr.span,
                });
                return;
            }
            let kind_arg = args.positional.first().or_else(|| args.named.get("kind"));
            let Some((val, raw_arg)) = kind_arg else {
                errors.push(LoweringError {
                    message: "@:subtype requires a subtype symbol such as `.multiplier` or `.factor`".into(),
                    span: attr.span,
                });
                return;
            };
            let Some(kind) = val.as_symbol_or_string() else {
                errors.push(LoweringError {
                    message: "@:subtype kind must be a symbol (e.g. `.multiplier`) or string".into(),
                    span: raw_arg.span,
                });
                return;
            };
            if !VALID_SUBTYPES.contains(&kind) {
                errors.push(LoweringError {
                    message: format!("unknown @:subtype `{kind}`"),
                    span: raw_arg.span,
                });
            }
        }
        "fluent" => {
            args.reject_unknown_labels(
                "fluent",
                &[
                    "label",
                    "group",
                    "order",
                    "pinned",
                    "singleton",
                    "cardinality",
                    "exclusiveGroup",
                ],
                errors,
            );
            if !args.positional.is_empty() {
                errors.push(LoweringError {
                    message: "@:fluent arguments must be labeled (e.g. `group: \"Audio\", order: 10`)".into(),
                    span: args.positional[0].1.span,
                });
            }
            for str_key in ["label", "group", "exclusiveGroup"] {
                if let Some((val, a)) = args.named.get(str_key)
                    && val.as_string().is_none()
                {
                    errors.push(LoweringError {
                        message: format!("@:fluent `{str_key}` expects a String literal"),
                        span: a.span,
                    });
                }
            }
            if let Some((val, a)) = args.named.get("order")
                && val.as_i64().is_none()
            {
                errors.push(LoweringError {
                    message: "@:fluent `order` expects an Int literal".into(),
                    span: a.span,
                });
            }
            for bool_key in ["pinned", "singleton"] {
                if let Some((val, a)) = args.named.get(bool_key)
                    && val.as_bool().is_none()
                {
                    errors.push(LoweringError {
                        message: format!("@:fluent `{bool_key}` expects a Bool literal"),
                        span: a.span,
                    });
                }
            }
            if let Some((val, a)) = args.named.get("cardinality") {
                match val.as_symbol_or_string() {
                    Some(c) if VALID_FLUENT_CARDINALITIES.contains(&c) => {}
                    _ => errors.push(LoweringError {
                        message: "@:fluent `cardinality` must be `.singleton`, `.orderedList`, `.sequential`, or `.exclusiveGroup`".into(),
                        span: a.span,
                    }),
                }
            }
        }
        "project" => {
            args.reject_unknown_labels(
                "project",
                &[
                    "id",
                    "params",
                    "param",
                    "label",
                    "color",
                    "subtype",
                    "default",
                    "seed",
                    "schema",
                    "trailingOptionalFrom",
                ],
                errors,
            );
            let id_arg = args.positional.first().or_else(|| args.named.get("id"));
            if !id_arg.is_some_and(|(v, _)| v.as_string().is_some_and(|s| !s.is_empty())) {
                errors.push(LoweringError {
                    message: "@:project requires a non-empty `id: String`".into(),
                    span: attr.span,
                });
            }
            if let Some((val, a)) = args.named.get("params") {
                let valid = match val {
                    AttrConstValue::Tuple(items) | AttrConstValue::List(items) => {
                        !items.is_empty() && items.iter().all(|i| i.as_i64().is_some_and(|n| n >= 0))
                    }
                    _ => false,
                };
                if !valid {
                    errors.push(LoweringError {
                        message: "@:project `params` must be a non-empty tuple or list of non-negative parameter indices".into(),
                        span: a.span,
                    });
                }
            } else if let Some((val, a)) = args.named.get("param") {
                if !val.as_i64().is_some_and(|n| n >= 0) {
                    errors.push(LoweringError {
                        message: "@:project `param` must be a non-negative parameter index".into(),
                        span: a.span,
                    });
                }
            } else if args.positional.len() < 2 {
                errors.push(LoweringError {
                    message: "@:project requires `params: (...)` or `param: Int`".into(),
                    span: attr.span,
                });
            }
        }
        "colorSlice" => {
            args.reject_unknown_labels(
                "colorSlice",
                &[
                    "id",
                    "label",
                    "start",
                    "channels",
                    "params",
                    "space",
                    "encoding",
                    "alpha",
                    "hdr",
                    "trailingOptionalFrom",
                ],
                errors,
            );
            if let Some((val, a)) = args.named.get("channels")
                && !matches!(val.as_i64(), Some(3 | 4))
            {
                errors.push(LoweringError {
                    message: "@:colorSlice `channels` must be 3 or 4".into(),
                    span: a.span,
                });
            }
            if let Some((val, a)) = args.named.get("start").or_else(|| args.positional.first())
                && !val.as_i64().is_some_and(|n| n >= 0)
            {
                errors.push(LoweringError {
                    message: "@:colorSlice `start` must be a non-negative parameter index".into(),
                    span: a.span,
                });
            }
        }
        "scopedCatalog" => {
            args.reject_unknown_labels("scopedCatalog", &["kind", "source", "elementKind"], errors);
            let kind_arg = args.positional.first().or_else(|| args.named.get("kind"));
            let Some((kind_val, kind_raw)) = kind_arg else {
                errors.push(LoweringError {
                    message: "@:scopedCatalog requires a catalog kind (`.characterPose`, `.characterMotion`, or `.stageElement`)".into(),
                    span: attr.span,
                });
                return;
            };
            match kind_val.as_symbol_or_string() {
                Some(k) if VALID_SCOPED_CATALOGS.contains(&k) => {}
                _ => errors.push(LoweringError {
                    message: "@:scopedCatalog kind must be `.characterPose`, `.characterMotion`, or `.stageElement`".into(),
                    span: kind_raw.span,
                }),
            }
            let source_arg = args.positional.get(1).or_else(|| args.named.get("source"));
            if !source_arg.is_some_and(|(v, _)| v.as_string().is_some_and(|s| !s.is_empty())) {
                errors.push(LoweringError {
                    message: "@:scopedCatalog requires a non-empty relative path `source: String`".into(),
                    span: attr.span,
                });
            }
        }
        "group" => {
            args.reject_unknown_labels("group", &["name", "order"], errors);
            if args.positional.len() > 1 {
                errors.push(LoweringError {
                    message: "@:group accepts at most 1 positional group name".into(),
                    span: attr.span,
                });
            }
            let name_arg = args.positional.first().or_else(|| args.named.get("name"));
            if !name_arg.is_some_and(|(v, _)| v.as_string().is_some_and(|s| !s.is_empty())) {
                errors.push(LoweringError {
                    message: "@:group requires a non-empty group name String".into(),
                    span: attr.span,
                });
            }
            if let Some((val, a)) = args.named.get("order")
                && val.as_i64().is_none()
            {
                errors.push(LoweringError {
                    message: "@:group `order` expects an Int literal".into(),
                    span: a.span,
                });
            }
        }
        "label" => {
            args.reject_unknown_labels(
                "label",
                &["text", "tooltip", "placeholder", "icon"],
                errors,
            );
            if args.positional.len() > 1 {
                errors.push(LoweringError {
                    message: "@:label accepts at most 1 positional text argument".into(),
                    span: attr.span,
                });
            }
            let text_arg = args.positional.first().or_else(|| args.named.get("text"));
            if text_arg.is_none() && args.named.is_empty() {
                errors.push(LoweringError {
                    message: "@:label requires a label String or named display option".into(),
                    span: attr.span,
                });
            }
            if let Some((val, a)) = text_arg
                && val.as_string().is_none()
            {
                errors.push(LoweringError {
                    message: "@:label text must be a String literal".into(),
                    span: a.span,
                });
            }
            for key in ["tooltip", "placeholder", "icon"] {
                if let Some((val, a)) = args.named.get(key)
                    && val.as_string().is_none()
                {
                    errors.push(LoweringError {
                        message: format!("@:label `{key}` must be a String literal"),
                        span: a.span,
                    });
                }
            }
        }
        "seed" => {
            args.reject_unknown_labels("seed", &["value"], errors);
            let total = args.positional.len() + args.named.len();
            if total != 1 {
                errors.push(LoweringError {
                    message: "@:seed requires exactly 1 constant literal argument".into(),
                    span: attr.span,
                });
            }
        }
        "quickPicks" => {
            args.reject_unknown_labels("quickPicks", &["values"], errors);
            if args.positional.is_empty() && !args.named.contains_key("values") {
                errors.push(LoweringError {
                    message: "@:quickPicks requires at least 1 constant preset value".into(),
                    span: attr.span,
                });
            }
        }
        "visibleWhen" | "enabledWhen" | "activeWhen" => {
            args.reject_unknown_labels(
                spec.name,
                &["op", "path", "value", "eq", "ne", "gt", "lt", "variant", "isSet"],
                errors,
            );
            if args.positional.is_empty() && args.named.is_empty() {
                errors.push(LoweringError {
                    message: format!("@:{} requires a condition predicate", spec.name),
                    span: attr.span,
                });
                return;
            }
            if let Some((first_val, first_arg)) = args.positional.first()
                && let AttrConstValue::Symbol(op) = first_val
                && !VALID_CONDITION_OPS.contains(&op.as_str())
            {
                errors.push(LoweringError {
                    message: format!("unknown condition operator `.{op}` in @:{}", spec.name),
                    span: first_arg.span,
                });
            }
        }
        "emptyPolicy" => {
            args.reject_unknown_labels("emptyPolicy", &["policy", "semantics"], errors);
            if args.positional.len() > 1 {
                errors.push(LoweringError {
                    message: "@:emptyPolicy accepts at most 1 positional policy symbol".into(),
                    span: attr.span,
                });
            }
            let pol_arg = args.positional.first().or_else(|| args.named.get("policy"));
            let Some((val, a)) = pol_arg else {
                errors.push(LoweringError {
                    message: "@:emptyPolicy requires `.preserve` or `.pruneIfEquivalentToAbsent`".into(),
                    span: attr.span,
                });
                return;
            };
            match val.as_symbol_or_string() {
                Some(p) if VALID_EMPTY_POLICIES.contains(&p) => {}
                _ => errors.push(LoweringError {
                    message: "@:emptyPolicy expects `.preserve` or `.pruneIfEquivalentToAbsent`".into(),
                    span: a.span,
                }),
            }
            if let Some((sem_val, sem_arg)) = args.named.get("semantics") {
                match sem_val.as_symbol_or_string() {
                    Some(s) if VALID_RECORD_SEMANTICS.contains(&s) => {}
                    _ => errors.push(LoweringError {
                        message: "@:emptyPolicy `semantics` expects `.complete`, `.sparseMerge`, or `.replaceWithDefaults`".into(),
                        span: sem_arg.span,
                    }),
                }
            }
        }
        "drawer" => {
            args.reject_unknown_labels("drawer", &["id"], errors);
            let total = args.positional.len() + args.named.len();
            let id_arg = args.positional.first().or_else(|| args.named.get("id"));
            if total != 1 || !id_arg.is_some_and(|(v, _)| v.as_string().is_some_and(|s| !s.is_empty())) {
                errors.push(LoweringError {
                    message: "@:drawer requires a single non-empty drawer ID String".into(),
                    span: attr.span,
                });
            }
        }
        "role" => {
            args.reject_unknown_labels("role", &["kind"], errors);
            let total = args.positional.len() + args.named.len();
            let role_arg = args.positional.first().or_else(|| args.named.get("kind"));
            let Some((val, a)) = role_arg.filter(|_| total == 1) else {
                errors.push(LoweringError {
                    message: "@:role requires exactly 1 role symbol (`.ordinary`, `.trailingBody`, `.eventHandler`, `.reactiveGetter`, or `.contentBuilder`)".into(),
                    span: attr.span,
                });
                return;
            };
            match val.as_symbol_or_string() {
                Some(r) if VALID_CALLABLE_ROLES.contains(&r) => {}
                _ => errors.push(LoweringError {
                    message: format!("unknown callable role in @:role; expected one of {}", VALID_CALLABLE_ROLES.join(", ")),
                    span: a.span,
                }),
            }
        }
        "preview" => {
            args.reject_unknown_labels("preview", &["mode"], errors);
            let total = args.positional.len() + args.named.len();
            let mode_arg = args.positional.first().or_else(|| args.named.get("mode"));
            let Some((val, a)) = mode_arg.filter(|_| total == 1) else {
                errors.push(LoweringError {
                    message: "@:preview requires exactly 1 mode symbol (`.none`, `.localOnly`, `.liveOverride`, `.debouncedReload`, or `.restartRequired`)".into(),
                    span: attr.span,
                });
                return;
            };
            match val.as_symbol_or_string() {
                Some(m) if VALID_PREVIEW_MODES.contains(&m) => {}
                _ => errors.push(LoweringError {
                    message: format!("unknown preview mode in @:preview; expected one of {}", VALID_PREVIEW_MODES.join(", ")),
                    span: a.span,
                }),
            }
        }
        _ => {}
    }
}

fn extract_bound_pair(
    val: &AttrConstValue,
    span: Span,
    label: &str,
    errors: &mut Vec<LoweringError>,
) -> Option<(BoundScalar, BoundScalar)> {
    let items = match val {
        AttrConstValue::Tuple(items) | AttrConstValue::List(items) if items.len() == 2 => items,
        _ => {
            errors.push(LoweringError {
                message: format!("@:range `{label}` expects a 2-element `(min, max)` tuple"),
                span,
            });
            return None;
        }
    };
    let (Some(lo), Some(hi)) = (items[0].as_bound_scalar(), items[1].as_bound_scalar()) else {
        errors.push(LoweringError {
            message: format!("@:range `{label}` bounds must be finite numbers or durations"),
            span,
        });
        return None;
    };
    Some((lo, hi))
}

fn validate_range_attribute(
    attr: &Attribute,
    args: &ParsedAttrArgs<'_>,
    slot_category: Option<(SlotTypeCategory, &str)>,
    errors: &mut Vec<LoweringError>,
) {
    if let Some((cat, ty_desc)) = slot_category
        && !matches!(
            cat,
            SlotTypeCategory::Numeric | SlotTypeCategory::Duration | SlotTypeCategory::Unknown
        )
    {
        errors.push(LoweringError {
            message: format!(
                "@:range requires a numeric or Duration type, got `{ty_desc}`"
            ),
            span: attr.span,
        });
    }

    args.reject_unknown_labels(
        "range",
        &[
            "min",
            "max",
            "hard",
            "soft",
            "softMin",
            "softMax",
            "step",
            "precision",
            "unit",
        ],
        errors,
    );

    if !matches!(args.positional.len(), 0 | 2) {
        errors.push(LoweringError {
            message: "@:range expects either 2 positional `(min, max)` bounds or labeled bound options".into(),
            span: attr.span,
        });
        return;
    }

    let mut hard_min: Option<(BoundScalar, Span)> = None;
    let mut hard_max: Option<(BoundScalar, Span)> = None;
    let mut soft_min: Option<(BoundScalar, Span)> = None;
    let mut soft_max: Option<(BoundScalar, Span)> = None;

    if args.positional.len() == 2 {
        for (idx, slot) in [(0, &mut hard_min), (1, &mut hard_max)] {
            let (val, raw) = &args.positional[idx];
            match val.as_bound_scalar() {
                Some(b) => *slot = Some((b, raw.span)),
                None => errors.push(LoweringError {
                    message: "@:range bounds must be finite numbers or durations".into(),
                    span: raw.span,
                }),
            }
        }
    }

    if let Some((val, raw)) = args.named.get("hard") {
        if hard_min.is_some() || hard_max.is_some() {
            errors.push(LoweringError {
                message: "@:range cannot combine positional `(min, max)` with `hard:`".into(),
                span: raw.span,
            });
        } else if let Some((lo, hi)) = extract_bound_pair(val, raw.span, "hard", errors) {
            hard_min = Some((lo, raw.span));
            hard_max = Some((hi, raw.span));
        }
    }

    for (key, target) in [("min", &mut hard_min), ("max", &mut hard_max)] {
        if let Some((val, raw)) = args.named.get(key) {
            if target.is_some() {
                errors.push(LoweringError {
                    message: format!("duplicate `{key}` bound in @:range"),
                    span: raw.span,
                });
            } else if let Some(b) = val.as_bound_scalar() {
                *target = Some((b, raw.span));
            } else {
                errors.push(LoweringError {
                    message: format!("@:range `{key}` must be a finite number or duration"),
                    span: raw.span,
                });
            }
        }
    }

    if let Some((val, raw)) = args.named.get("soft")
        && let Some((lo, hi)) = extract_bound_pair(val, raw.span, "soft", errors)
    {
        soft_min = Some((lo, raw.span));
        soft_max = Some((hi, raw.span));
    }

    for (key, target) in [("softMin", &mut soft_min), ("softMax", &mut soft_max)] {
        if let Some((val, raw)) = args.named.get(key) {
            if target.is_some() {
                errors.push(LoweringError {
                    message: format!("duplicate `{key}` bound in @:range"),
                    span: raw.span,
                });
            } else if let Some(b) = val.as_bound_scalar() {
                *target = Some((b, raw.span));
            } else {
                errors.push(LoweringError {
                    message: format!("@:range `{key}` must be a finite number or duration"),
                    span: raw.span,
                });
            }
        }
    }

    let mut step_val: Option<(BoundScalar, Span)> = None;
    if let Some((val, raw)) = args.named.get("step") {
        match val.as_bound_scalar() {
            Some(b) => {
                if b.as_comparable_f64() <= 0.0 {
                    errors.push(LoweringError {
                        message: "@:range `step` must be strictly greater than 0".into(),
                        span: raw.span,
                    });
                }
                step_val = Some((b, raw.span));
            }
            None => errors.push(LoweringError {
                message: "@:range `step` must be a positive number or duration".into(),
                span: raw.span,
            }),
        }
    }

    if let Some((val, raw)) = args.named.get("precision")
        && !val.as_i64().is_some_and(|p| (0..=16).contains(&p))
    {
        errors.push(LoweringError {
            message: "@:range `precision` must be an integer between 0 and 16".into(),
            span: raw.span,
        });
    }

    if let Some((val, raw)) = args.named.get("unit")
        && val.as_string().is_none()
    {
        errors.push(LoweringError {
            message: "@:range `unit` must be a String literal".into(),
            span: raw.span,
        });
    }

    if hard_min.is_none()
        && hard_max.is_none()
        && soft_min.is_none()
        && soft_max.is_none()
        && step_val.is_none()
    {
        errors.push(LoweringError {
            message: "@:range requires at least one bound or step option".into(),
            span: attr.span,
        });
        return;
    }

    // Check unit consistency between Duration vs Numeric slot type and among bounds themselves.
    let all_scalars: Vec<(BoundScalar, Span)> = [hard_min, hard_max, soft_min, soft_max, step_val]
        .into_iter()
        .flatten()
        .collect();
    if let Some((first, _)) = all_scalars.first() {
        for (other, sp) in &all_scalars[1..] {
            if first.is_duration() != other.is_duration() {
                errors.push(LoweringError {
                    message: "@:range cannot mix Duration and scalar numeric bounds".into(),
                    span: *sp,
                });
                return;
            }
        }
        if let Some((cat, ty_desc)) = slot_category {
            if cat == SlotTypeCategory::Numeric && first.is_duration() {
                errors.push(LoweringError {
                    message: format!(
                        "@:range on numeric type `{ty_desc}` cannot use Duration bounds"
                    ),
                    span: attr.span,
                });
                return;
            }
            if cat == SlotTypeCategory::Duration && !first.is_duration() {
                errors.push(LoweringError {
                    message: format!(
                        "@:range on `Duration` type `{ty_desc}` requires Duration bounds (e.g. `0ms, 5s`)"
                    ),
                    span: attr.span,
                });
                return;
            }
        }
    }

    if let (Some((lo, _)), Some((hi, sp))) = (hard_min, hard_max)
        && lo.as_comparable_f64() > hi.as_comparable_f64()
    {
        errors.push(LoweringError {
            message: "@:range minimum bound must be <= maximum bound".into(),
            span: sp,
        });
    }

    if let (Some((slo, _)), Some((shi, sp))) = (soft_min, soft_max)
        && slo.as_comparable_f64() > shi.as_comparable_f64()
    {
        errors.push(LoweringError {
            message: "@:range soft minimum bound must be <= soft maximum bound".into(),
            span: sp,
        });
    }

    if let (Some((hlo, _)), Some((slo, sp))) = (hard_min, soft_min)
        && slo.as_comparable_f64() < hlo.as_comparable_f64()
    {
        errors.push(LoweringError {
            message: "@:range soft minimum must lie within hard range (`soft_min >= min`)".into(),
            span: sp,
        });
    }

    if let (Some((hhi, _)), Some((shi, sp))) = (hard_max, soft_max)
        && shi.as_comparable_f64() > hhi.as_comparable_f64()
    {
        errors.push(LoweringError {
            message: "@:range soft maximum must lie within hard range (`soft_max <= max`)".into(),
            span: sp,
        });
    }

    if let (Some((hhi, _)), Some((slo, sp))) = (hard_max, soft_min)
        && slo.as_comparable_f64() > hhi.as_comparable_f64()
    {
        errors.push(LoweringError {
            message: "@:range soft minimum exceeds hard maximum".into(),
            span: sp,
        });
    }

    if let (Some((hlo, _)), Some((shi, sp))) = (hard_min, soft_max)
        && shi.as_comparable_f64() < hlo.as_comparable_f64()
    {
        errors.push(LoweringError {
            message: "@:range soft maximum is below hard minimum".into(),
            span: sp,
        });
    }
}

fn validate_asset_attribute(
    attr: &Attribute,
    args: &ParsedAttrArgs<'_>,
    slot_category: Option<(SlotTypeCategory, &str)>,
    errors: &mut Vec<LoweringError>,
) {
    if let Some((cat, ty_desc)) = slot_category
        && !matches!(cat, SlotTypeCategory::StringLike | SlotTypeCategory::Unknown)
    {
        errors.push(LoweringError {
            message: format!(
                "@:asset applies only to `String` or `String?` types, got `{ty_desc}`"
            ),
            span: attr.span,
        });
    }

    args.reject_unknown_labels("asset", &["kind", "extensions"], errors);
    if args.positional.len() > 1 {
        errors.push(LoweringError {
            message: "@:asset accepts at most 1 positional asset kind".into(),
            span: attr.span,
        });
        return;
    }
    let kind_arg = args.positional.first().or_else(|| args.named.get("kind"));
    let Some((val, raw)) = kind_arg else {
        errors.push(LoweringError {
            message: "@:asset requires an asset kind symbol such as `.sfx` or `.texture`".into(),
            span: attr.span,
        });
        return;
    };
    let Some(kind) = val.as_symbol_or_string() else {
        errors.push(LoweringError {
            message: "@:asset kind must be a symbol (e.g. `.sfx`) or string".into(),
            span: raw.span,
        });
        return;
    };
    if !VALID_ASSET_KINDS.contains(&kind) {
        errors.push(LoweringError {
            message: format!("unknown @:asset kind `.{kind}`"),
            span: raw.span,
        });
    }
}

fn ast_type_might_accept_callable(ty: &TypeExpr, local_aliases: &BTreeMap<String, &TypeExpr>, depth: usize) -> bool {
    if depth > 16 {
        return true;
    }
    match &ty.kind {
        TypeExprKind::Function { .. } => true,
        TypeExprKind::Nullable(inner) => ast_type_might_accept_callable(inner, local_aliases, depth + 1),
        TypeExprKind::Union(arms) => arms
            .iter()
            .any(|arm| ast_type_might_accept_callable(arm, local_aliases, depth + 1)),
        TypeExprKind::Named(name) => match name.as_str() {
            "Function" | "Any" => true,
            "Int" | "UInt" | "Float" | "Bool" | "String" | "TextTemplate"
            | "Duration" | "Unit" | "Never" | "Module" | "Symbol" | "Selector" | "Task" => false,
            other => match local_aliases.get(other) {
                Some(aliased) => ast_type_might_accept_callable(aliased, local_aliases, depth + 1),
                None => true, // Unresolved external/type-parameter name: avoid false positive in standalone mode.
            },
        },
        TypeExprKind::Applied { name, arguments } if name == "Optional" && arguments.len() == 1 => {
            ast_type_might_accept_callable(&arguments[0], local_aliases, depth + 1)
        }
        _ => false,
    }
}

fn describe_ast_type(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Unit => "Unit".into(),
        TypeExprKind::Named(name) => name.clone(),
        TypeExprKind::Nullable(inner) => format!("{}?", describe_ast_type(inner)),
        TypeExprKind::List(inner) => format!("[{}]", describe_ast_type(inner)),
        TypeExprKind::Applied { name, .. } => name.clone(),
        TypeExprKind::Tuple(_) => "tuple".into(),
        TypeExprKind::Union(_) => "union".into(),
        TypeExprKind::Function { .. } => "function".into(),
        TypeExprKind::Record(_) => "record".into(),
        TypeExprKind::Member { name, .. } => name.clone(),
        TypeExprKind::Qualified { .. } => "qualified".into(),
    }
}

/// Host-manifest-independent declaration validator for `@:` attributes, function
/// parameter default rules, and nominal `struct` field default constants.
///
/// Safe to invoke from `hiraku_lsp` on standalone files without an engine
/// `BuiltinManifest` because unresolved host types are treated conservatively
/// without emitting false-positive unknown-identifier errors.
pub fn validate_program_declarations(program: &Program) -> Vec<LoweringError> {
    let mut local_aliases: BTreeMap<String, &TypeExpr> = BTreeMap::new();
    let mut local_non_primitives: BTreeSet<String> = BTreeSet::new();
    for stmt in &program.statements {
        match stmt {
            Stmt::TypeAlias { name, ty, .. } => {
                local_aliases.insert(name.clone(), ty);
            }
            Stmt::Struct { name, .. } | Stmt::Enum { name, .. } => {
                local_non_primitives.insert(name.clone());
            }
            _ => {}
        }
    }

    let mut errors = Vec::new();
    for stmt in &program.statements {
        validate_stmt_declarations(
            stmt,
            false,
            false,
            &local_aliases,
            &local_non_primitives,
            &mut errors,
        );
    }
    errors
}

fn validate_stmt_declarations(
    stmt: &Stmt,
    in_extend: bool,
    in_protocol: bool,
    local_aliases: &BTreeMap<String, &TypeExpr>,
    local_non_primitives: &BTreeSet<String>,
    errors: &mut Vec<LoweringError>,
) {
    match stmt {
        Stmt::Function {
            attributes,
            parameters,
            ..
        } => {
            let target = if in_extend {
                AttributeTarget::Method
            } else {
                AttributeTarget::Function
            };
            validate_attribute_list(attributes, target, None, errors);

            let mut saw_default = false;
            for (idx, param) in parameters.iter().enumerate() {
                let slot_cat = param.ty.as_ref().map(|ty| {
                    (
                        classify_ast_type_for_attribute(
                            ty,
                            local_aliases,
                            local_non_primitives,
                            0,
                        ),
                        describe_ast_type(ty),
                    )
                });
                validate_attribute_list(
                    &param.attributes,
                    AttributeTarget::Parameter,
                    slot_cat.as_ref().map(|(c, s)| (*c, s.as_str())),
                    errors,
                );

                if param.name == "self" {
                    if let Some(def) = &param.default {
                        errors.push(LoweringError {
                            message: "`self` parameter cannot declare a default value".into(),
                            span: def.span,
                        });
                    }
                    continue;
                }

                if let Some(def) = &param.default {
                    if in_protocol {
                        errors.push(LoweringError {
                            message: "protocol method declarations cannot specify default parameter values".into(),
                            span: def.span,
                        });
                    }
                    saw_default = true;
                    if let Err(msg) = eval_const_default_expr(def) {
                        errors.push(LoweringError {
                            message: msg,
                            span: def.span,
                        });
                    }
                } else if saw_default {
                    let is_last = idx + 1 == parameters.len();
                    let can_be_trailing_callable = is_last
                        && param
                            .ty
                            .as_ref()
                            .is_none_or(|ty| ast_type_might_accept_callable(ty, local_aliases, 0));
                    if !can_be_trailing_callable {
                        errors.push(LoweringError {
                            message: format!(
                                "non-default parameter `{}` cannot follow a parameter with a default value (except for a single trailing callable parameter)",
                                param.name
                            ),
                            span: param.span,
                        });
                    }
                }
            }
        }
        Stmt::Struct { attributes, ty, .. } => {
            validate_attribute_list(attributes, AttributeTarget::Struct, None, errors);
            if let TypeExprKind::Record(fields) = &ty.kind {
                for field in fields {
                    let cat = classify_ast_type_for_attribute(
                        &field.ty,
                        local_aliases,
                        local_non_primitives,
                        0,
                    );
                    let desc = describe_ast_type(&field.ty);
                    validate_attribute_list(
                        &field.attributes,
                        AttributeTarget::Field,
                        Some((cat, desc.as_str())),
                        errors,
                    );
                    if let Some(def) = &field.default
                        && let Err(msg) = eval_const_default_expr(def)
                    {
                        errors.push(LoweringError {
                            message: msg,
                            span: def.span,
                        });
                    }
                }
            }
        }
        Stmt::Enum {
            attributes,
            variants,
            ..
        } => {
            validate_attribute_list(attributes, AttributeTarget::Enum, None, errors);
            for variant in variants {
                validate_attribute_list(
                    &variant.attributes,
                    AttributeTarget::EnumVariant,
                    None,
                    errors,
                );
            }
        }
        Stmt::Extend { methods, .. } => {
            for method in methods {
                validate_stmt_declarations(
                    method,
                    true,
                    false,
                    local_aliases,
                    local_non_primitives,
                    errors,
                );
            }
        }
        Stmt::Protocol { methods, .. } => {
            for method in methods {
                validate_stmt_declarations(
                    method,
                    true,
                    true,
                    local_aliases,
                    local_non_primitives,
                    errors,
                );
            }
        }
        _ => {}
    }
}
