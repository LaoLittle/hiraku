//! Shared recursive [`ValueExpr`] used by variables, assignments, conditions and call arguments.

use std::ops::Range;

use hiraku_script::ast::{Expr, ExprKind};

use super::classify::{SemanticContext, call_path, classify_call};
use super::operations::Operation;
use super::precedence::{self, ELVIS};
use crate::model::authoring::ProfileValueKind;
use crate::model::command_list::escape_hks_string;
use crate::model::command_list::{InputPatchModel, format_input_patch_expr, parse_input_patch_expr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiteralValue {
    Bool(bool),
    /// Source spelling is kept so large integers and separators survive untouched.
    Int(String),
    Float(String),
    String(String),
    Duration(String),
    Null,
    /// `.center`, `.dialogue`.
    EnumSymbol(String),
}

impl LiteralValue {
    pub fn to_hks(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(s) | Self::Float(s) | Self::Duration(s) => s.clone(),
            Self::String(s) => format!("\"{}\"", escape_hks_string(s)),
            Self::Null => "null".into(),
            Self::EnumSymbol(s) => format!(".{s}"),
        }
    }

    pub fn kind(&self) -> Option<ProfileValueKind> {
        Some(match self {
            Self::Bool(_) => ProfileValueKind::Bool,
            Self::Int(_) => ProfileValueKind::Int,
            Self::Float(_) => ProfileValueKind::Float,
            Self::String(_) => ProfileValueKind::String,
            _ => return None,
        })
    }
}

/// Whether a profile access spells its value type explicitly (`profile.read<Bool>(...)`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TypeSelection {
    /// No type argument in source; the compiler infers it from context.
    #[default]
    Inferred,
    Explicit(ProfileValueKind),
}

pub fn profile_kind_hks(kind: &ProfileValueKind) -> String {
    match kind {
        ProfileValueKind::Bool => "Bool".into(),
        ProfileValueKind::Int => "Int".into(),
        ProfileValueKind::Float => "Float".into(),
        ProfileValueKind::String => "String".into(),
        ProfileValueKind::Custom(name) => name.clone(),
    }
}

pub fn profile_kind_from_hks(text: &str) -> ProfileValueKind {
    match text.trim() {
        "Bool" => ProfileValueKind::Bool,
        "Int" => ProfileValueKind::Int,
        "Float" => ProfileValueKind::Float,
        "String" => ProfileValueKind::String,
        other => ProfileValueKind::Custom(other.to_string()),
    }
}

impl TypeSelection {
    pub fn type_argument(&self) -> Option<String> {
        match self {
            Self::Inferred => None,
            Self::Explicit(kind) => Some(profile_kind_hks(kind)),
        }
    }
}

/// What a profile read yields when the key is missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProfileFallback {
    /// No `?:`; the read stays `T?`.
    #[default]
    NoneOptional,
    Literal(LiteralValue),
    Expr(Box<ValueExpr>),
}

impl ProfileFallback {
    fn from_value(value: ValueExpr) -> Self {
        match value {
            ValueExpr::Literal(lit) => Self::Literal(lit),
            other => Self::Expr(Box::new(other)),
        }
    }

    pub fn to_hks(&self) -> Option<String> {
        match self {
            Self::NoneOptional => None,
            Self::Literal(lit) => Some(lit.to_hks()),
            Self::Expr(expr) => Some(expr.to_hks_min(ELVIS)),
        }
    }
}

/// Byte ranges of a parsed `profile.read` for trivia-preserving minimal edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileReadSpans {
    /// Whole value, including any `?: fallback`.
    pub whole: Range<usize>,
    /// The `profile.read<T>(key)` call alone.
    pub call: Range<usize>,
    /// Insertion point for a new `<T>` (end of the `profile.read` callee).
    pub callee_end: usize,
    /// `<T>` including the angle brackets.
    pub type_args: Option<Range<usize>>,
    pub key: Range<usize>,
    pub fallback: Option<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileRead {
    pub key: Box<ValueExpr>,
    pub ty: TypeSelection,
    pub fallback: ProfileFallback,
    /// Present only for values parsed from source.
    pub spans: Option<ProfileReadSpans>,
}

impl ProfileRead {
    pub fn new(key: &str, ty: TypeSelection, fallback: ProfileFallback) -> Self {
        Self {
            key: Box::new(ValueExpr::string(key)),
            ty,
            fallback,
            spans: None,
        }
    }

    fn call_hks(&self) -> String {
        let ty = self
            .ty
            .type_argument()
            .map(|t| format!("<{t}>"))
            .unwrap_or_default();
        format!("profile.read{ty}({})", self.key.to_hks())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveSlotQueryKind {
    Exists,
    Thumbnail,
    Problem,
}

impl SaveSlotQueryKind {
    pub fn callee(self) -> &'static str {
        match self {
            Self::Exists => "storage.exists",
            Self::Thumbnail => "storage.thumbnail",
            Self::Problem => "storage.problem",
        }
    }

    fn from_callee(callee: &str) -> Option<Self> {
        Some(match callee {
            "storage.exists" => Self::Exists,
            "storage.thumbnail" => Self::Thumbnail,
            "storage.problem" => Self::Problem,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueExpr {
    Literal(LiteralValue),
    /// `flag`, `route.trust`.
    Variable(String),
    /// `@ui.dialogue.view`, `@root.route_a`.
    ModuleRef(String),
    /// `profile.read<T>(key)` with an optional `?: fallback`.
    ProfileRead(ProfileRead),
    /// `storage.exists(slot)`, `storage.thumbnail(slot)`, `storage.problem(slot)`.
    SaveSlotQuery {
        kind: SaveSlotQueryKind,
        slot: Box<ValueExpr>,
    },
    /// `.{ enabled: false, permissions: .{ ... } }`.
    InputPatch(InputPatchModel),
    /// `["Chapter 1", "Opening"]`.
    StringList(Vec<String>),
    /// Value-producing call such as `display.screenEffects()` or a project helper `getBool("x")`.
    InlineCall(Box<Operation>),
    /// General `value ?: fallback`.
    Coalesce {
        value: Box<ValueExpr>,
        fallback: Box<ValueExpr>,
    },
    /// Arithmetic or any other expression without a structured form (`score * 2 + bonus`).
    RawExpr(String),
}

impl ValueExpr {
    pub fn string(s: &str) -> Self {
        Self::Literal(LiteralValue::String(s.to_string()))
    }

    pub fn unit() -> Self {
        Self::RawExpr("()".into())
    }

    pub fn is_unit(&self) -> bool {
        matches!(self, Self::RawExpr(raw) if raw.trim() == "()")
    }

    pub fn as_str_literal(&self) -> Option<&str> {
        match self {
            Self::Literal(LiteralValue::String(s)) => Some(s),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Literal(LiteralValue::Null))
    }

    /// Binding strength when rendered, matching the HKS parser.
    pub fn precedence(&self) -> u8 {
        match self {
            Self::Coalesce { .. } => ELVIS,
            Self::ProfileRead(read) if read.fallback != ProfileFallback::NoneOptional => ELVIS,
            Self::RawExpr(raw) => precedence::source_precedence(raw).unwrap_or(precedence::ATOM),
            Self::Literal(LiteralValue::Int(s) | LiteralValue::Float(s)) if s.starts_with('-') => {
                precedence::UNARY
            }
            _ => precedence::ATOM,
        }
    }

    /// Renders as a complete expression in a lowest-precedence slot.
    pub fn to_hks(&self) -> String {
        match self {
            Self::Literal(lit) => lit.to_hks(),
            Self::Variable(name) | Self::ModuleRef(name) => name.clone(),
            Self::ProfileRead(read) => match read.fallback.to_hks() {
                // The left side of `?:` must bind tighter than Elvis (right-associative).
                Some(fb) => format!("{} ?: {fb}", read.call_hks()),
                None => read.call_hks(),
            },
            Self::SaveSlotQuery { kind, slot } => format!("{}({})", kind.callee(), slot.to_hks()),
            Self::InputPatch(patch) => format_input_patch_expr(patch),
            Self::StringList(items) => format!(
                "[{}]",
                items
                    .iter()
                    .map(|s| format!("\"{}\"", escape_hks_string(s)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::InlineCall(op) => op.to_hks(),
            Self::Coalesce { value, fallback } => format!(
                "{} ?: {}",
                value.to_hks_min(ELVIS + 1),
                fallback.to_hks_min(ELVIS)
            ),
            Self::RawExpr(raw) => raw.trim().to_string(),
        }
    }

    /// Renders as an operand that must bind at least as tightly as `min`.
    pub fn to_hks_min(&self, min: u8) -> String {
        let text = self.to_hks();
        if self.precedence() < min {
            format!("({text})")
        } else {
            text
        }
    }

    /// Byte range of the outermost node when it was parsed with fine-grained spans.
    pub fn spanned_range(&self) -> Option<Range<usize>> {
        match self {
            Self::ProfileRead(ProfileRead {
                spans: Some(spans), ..
            }) => Some(spans.whole.clone()),
            _ => None,
        }
    }
}

pub(super) fn slice(source: &str, range: Range<usize>) -> &str {
    source.get(range).unwrap_or("")
}

fn literal_from(source: &str, expr: &Expr) -> Option<LiteralValue> {
    let text = || slice(source, expr.span.start..expr.span.end).trim().to_string();
    Some(match &expr.kind {
        ExprKind::Bool(b) => LiteralValue::Bool(*b),
        ExprKind::Integer(_) => LiteralValue::Int(text()),
        ExprKind::Number { .. } => LiteralValue::Float(text()),
        ExprKind::Duration(_) => LiteralValue::Duration(text()),
        ExprKind::Null => LiteralValue::Null,
        ExprKind::Symbol(s) => LiteralValue::EnumSymbol(s.clone()),
        ExprKind::String {
            value,
            interpolations,
            ..
        } => {
            if interpolations.is_empty() {
                LiteralValue::String(value.clone())
            } else if interpolations.iter().all(|piece| {
                matches!(
                    &piece.kind,
                    ExprKind::String {
                        value: piece_val,
                        env,
                        interpolations: inner_interps,
                    } if piece_val == "$" && env.is_empty() && inner_interps.is_empty()
                )
            }) {
                LiteralValue::String(value.replace("${\"$\"}", "$"))
            } else {
                return None;
            }
        }
        ExprKind::UnaryMinus(inner) => match &inner.kind {
            ExprKind::Integer(_) => LiteralValue::Int(text()),
            ExprKind::Number { .. } => LiteralValue::Float(text()),
            ExprKind::Duration(_) => LiteralValue::Duration(text()),
            _ => return None,
        },
        _ => return None,
    })
}

fn dotted_path(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { object, name } => Some(format!("{}.{name}", dotted_path(object)?)),
        _ => None,
    }
}

fn is_module_path(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::ModuleRef { .. } | ExprKind::ModuleValue(_) => true,
        ExprKind::Member { object, .. } => is_module_path(object),
        _ => false,
    }
}

/// Byte range of `<...>` directly following `callee_end`, if present.
pub(super) fn type_args_range(source: &str, callee_end: usize, args_start: usize) -> Option<Range<usize>> {
    let between = slice(source, callee_end..args_start);
    let open = between.find('<')?;
    let close = between.rfind('>')?;
    (close > open).then(|| callee_end + open..callee_end + close + 1)
}

fn parse_profile_read(
    source: &str,
    call: &Expr,
    whole: &Expr,
    fallback: Option<&Expr>,
    ctx: Option<&SemanticContext<'_>>,
) -> Option<ValueExpr> {
    let ExprKind::Call {
        callee,
        type_arguments,
        arguments,
        trailing_block: None,
    } = &call.kind
    else {
        return None;
    };
    if call_path(callee).as_deref() != Some("profile.read")
        || arguments.len() != 1
        || arguments[0].label.is_some()
        || type_arguments.len() > 1
    {
        return None;
    }
    let key_expr = &arguments[0].value;
    let ty = type_arguments
        .first()
        .map(|t| TypeSelection::Explicit(profile_kind_from_hks(t.span.str_slice(source))))
        .unwrap_or_default();
    let fallback_value = fallback.map(|fb| parse_value(source, fb, ctx));
    Some(ValueExpr::ProfileRead(ProfileRead {
        key: Box::new(parse_value(source, key_expr, ctx)),
        ty,
        fallback: fallback_value
            .map(ProfileFallback::from_value)
            .unwrap_or_default(),
        spans: Some(ProfileReadSpans {
            whole: whole.span.start..whole.span.end,
            call: call.span.start..call.span.end,
            callee_end: callee.span.end,
            type_args: type_args_range(source, callee.span.end, key_expr.span.start),
            key: key_expr.span.start..key_expr.span.end,
            fallback: fallback.map(|fb| fb.span.start..fb.span.end),
        }),
    }))
}

/// Builds the semantic value of `expr`. Calls are classified only when `ctx` is supplied;
/// without it they are kept as [`ValueExpr::RawExpr`].
pub fn parse_value(source: &str, expr: &Expr, ctx: Option<&SemanticContext<'_>>) -> ValueExpr {
    let raw = || ValueExpr::RawExpr(slice(source, expr.span.start..expr.span.end).trim().to_string());
    if let Some(lit) = literal_from(source, expr) {
        return ValueExpr::Literal(lit);
    }
    match &expr.kind {
        ExprKind::Ident(_) | ExprKind::Member { .. } if dotted_path(expr).is_some() => {
            ValueExpr::Variable(dotted_path(expr).unwrap_or_default())
        }
        _ if is_module_path(expr) => {
            ValueExpr::ModuleRef(slice(source, expr.span.start..expr.span.end).trim().to_string())
        }
        ExprKind::Elvis { value, fallback } => {
            parse_profile_read(source, value, expr, Some(fallback), ctx).unwrap_or_else(|| {
                ValueExpr::Coalesce {
                    value: Box::new(parse_value(source, value, ctx)),
                    fallback: Box::new(parse_value(source, fallback, ctx)),
                }
            })
        }
        ExprKind::Call {
            callee, arguments, ..
        } => {
            if let Some(read) = parse_profile_read(source, expr, expr, None, ctx) {
                return read;
            }
            if let Some(kind) = call_path(callee).as_deref().and_then(SaveSlotQueryKind::from_callee)
                && let [arg] = arguments.as_slice()
                && arg.label.is_none()
            {
                return ValueExpr::SaveSlotQuery {
                    kind,
                    slot: Box::new(parse_value(source, &arg.value, ctx)),
                };
            }
            match ctx.and_then(|ctx| classify_call(ctx, source, expr)) {
                Some(op) => ValueExpr::InlineCall(Box::new(op.operation)),
                None => raw(),
            }
        }
        ExprKind::List(items) => {
            let strings: Option<Vec<String>> = items
                .iter()
                .map(|item| match literal_from(source, item) {
                    Some(LiteralValue::String(s)) => Some(s),
                    _ => None,
                })
                .collect();
            strings.map(ValueExpr::StringList).unwrap_or_else(raw)
        }
        ExprKind::StructLiteral(_) => {
            parse_input_patch_expr(slice(source, expr.span.start..expr.span.end))
                .map(ValueExpr::InputPatch)
                .unwrap_or_else(raw)
        }
        _ => raw(),
    }
}
