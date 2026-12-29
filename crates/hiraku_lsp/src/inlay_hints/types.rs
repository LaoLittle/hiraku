//! Algebraic type representation, generic unification, surface formatting, and
//! anti-noise suppression for Hiraku Script inlay hints.

use std::collections::{BTreeMap, BTreeSet};

use hiraku_script::{TypeExpr, TypeExprKind, cst::SyntaxTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum PrimitiveTy {
    Bool,
    Int,
    UInt,
    Float,
    Duration,
    String,
    TextTemplate,
    Symbol,
}

impl PrimitiveTy {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "Bool",
            Self::Int => "Int",
            Self::UInt => "UInt",
            Self::Float => "Float",
            Self::Duration => "Duration",
            Self::String => "String",
            Self::TextTemplate => "TextTemplate",
            Self::Symbol => "Symbol",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Bool" => Self::Bool,
            "Int" => Self::Int,
            "UInt" => Self::UInt,
            "Float" => Self::Float,
            "Duration" => Self::Duration,
            "String" => Self::String,
            "TextTemplate" => Self::TextTemplate,
            "Symbol" => Self::Symbol,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InferredType {
    Unit,
    Never,
    Null,
    Any,
    Unknown,
    Primitive(PrimitiveTy),
    Named {
        name: String,
        args: Vec<InferredType>,
    },
    List(Box<InferredType>),
    Map(Box<InferredType>, Box<InferredType>),
    Optional(Box<InferredType>),
    Tuple(Vec<InferredType>),
    Union(Vec<InferredType>),
    Function {
        contexts: Vec<InferredType>,
        receiver: Option<Box<InferredType>>,
        params: Vec<InferredType>,
        ret: Box<InferredType>,
    },
    AnonymousRecord(Vec<(String, InferredType)>),
    Module(String),
}

impl InferredType {
    pub(super) fn named(name: impl Into<String>, mut args: Vec<InferredType>) -> Self {
        let name = name.into();
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed == "?" || trimmed.contains("<error>") {
            return Self::Unknown;
        }
        if args.is_empty() {
            match trimmed {
                "()" | "Unit" => return Self::Unit,
                "Never" => return Self::Never,
                "null" | "Null" => return Self::Null,
                "Any" => return Self::Any,
                "Unknown" => return Self::Unknown,
                "List" => return Self::List(Box::new(Self::Any)),
                "Optional" => return Self::Optional(Box::new(Self::Any)),
                _ => {
                    if let Some(prim) = PrimitiveTy::from_name(trimmed) {
                        return Self::Primitive(prim);
                    }
                }
            }
        }
        if trimmed == "Optional" && args.len() == 1 {
            return Self::wrap_optional(args.remove(0));
        }
        if trimmed == "List" && args.len() == 1 {
            return Self::List(Box::new(args.remove(0)));
        }
        if trimmed == "Map" && args.len() == 2 {
            let val = args.pop().unwrap_or(Self::Unknown);
            let key = args.pop().unwrap_or(Self::Unknown);
            return Self::Map(Box::new(key), Box::new(val));
        }
        Self::Named {
            name: trimmed.to_string(),
            args,
        }
    }

    pub(super) fn optional(inner: InferredType) -> Self {
        match inner {
            Self::Null => Self::Null,
            Self::Unknown => Self::Unknown,
            Self::Any => Self::Any,
            Self::Optional(already) => Self::Optional(already),
            other => Self::Optional(Box::new(other)),
        }
    }

    /// Wraps `inner` in an explicit `Optional` layer without collapsing an
    /// existing `Optional` (matching HIR/VM semantics for safe tuple projection
    /// `t?.0` and explicit `Optional<T?>`).
    pub(super) fn wrap_optional(inner: InferredType) -> Self {
        match inner {
            Self::Unknown | Self::Never => inner,
            other => Self::Optional(Box::new(other)),
        }
    }

    pub(super) fn union(parts: impl IntoIterator<Item = InferredType>) -> Self {
        let mut flat: Vec<InferredType> = Vec::new();
        let mut saw_null = false;
        for part in parts {
            match part {
                Self::Never => continue,
                Self::Any => return Self::Any,
                Self::Unknown => return Self::Unknown,
                Self::Null => saw_null = true,
                Self::Optional(inner) => {
                    saw_null = true;
                    push_unique(&mut flat, *inner);
                }
                Self::Union(sub) => {
                    for s in sub {
                        if matches!(s, Self::Null) {
                            saw_null = true;
                        } else if let Self::Optional(inner) = s {
                            saw_null = true;
                            push_unique(&mut flat, *inner);
                        } else if !matches!(s, Self::Never) {
                            push_unique(&mut flat, s);
                        }
                    }
                }
                other => push_unique(&mut flat, other),
            }
        }
        let base = match flat.len() {
            0 => return if saw_null { Self::Null } else { Self::Never },
            1 => flat.into_iter().next().unwrap_or(Self::Unknown),
            _ => Self::Union(flat),
        };
        if saw_null {
            Self::optional(base)
        } else {
            base
        }
    }

    /// Unwraps one layer of nullability (for Elvis `?:`, non-null `!`, and `!= null` narrowing).
    pub(super) fn unwrap_non_null(&self) -> InferredType {
        match self {
            Self::Optional(inner) => (**inner).clone(),
            Self::Null => Self::Unknown,
            Self::Union(arms) => {
                let kept: Vec<InferredType> = arms
                    .iter()
                    .filter(|a| !matches!(a, Self::Null))
                    .map(|a| match a {
                        Self::Optional(inner) => (**inner).clone(),
                        other => other.clone(),
                    })
                    .collect();
                Self::union(kept)
            }
            other => other.clone(),
        }
    }

    /// Nominal head type name (e.g. `"Actor"`, `"List"`, `"Int"`, `"StageLoadBuilder"`),
    /// unwrapping `Optional` only when `unwrap_opt` is true.
    pub(super) fn head_name(&self, unwrap_opt: bool) -> Option<&str> {
        match self {
            Self::Primitive(p) => Some(p.as_str()),
            Self::Named { name, .. } => Some(short_type_name(name)),
            Self::List(_) => Some("List"),
            Self::Map(_, _) => Some("Map"),
            Self::Optional(inner) if unwrap_opt => inner.head_name(true),
            Self::Optional(_) => Some("Optional"),
            _ => None,
        }
    }

    /// Formats this type in valid Hiraku Script surface type syntax.
    pub(super) fn display(&self) -> String {
        match self {
            Self::Unit => "Unit".into(),
            Self::Never => "Never".into(),
            Self::Null => "null".into(),
            Self::Any => "Any".into(),
            Self::Unknown => "Unknown".into(),
            Self::Primitive(p) => p.as_str().into(),
            Self::Named { name, args } => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let rendered: Vec<String> = args.iter().map(Self::display).collect();
                    format!("{name}<{}>", rendered.join(", "))
                }
            }
            Self::List(inner) => format!("List<{}>", inner.display()),
            Self::Map(k, v) => format!("Map<{}, {}>", k.display(), v.display()),
            Self::Optional(inner) => match inner.as_ref() {
                Self::Function { .. } | Self::Union(_) => format!("({})?", inner.display()),
                Self::Optional(_) => format!("Optional<{}>", inner.display()),
                _ => format!("{}?", inner.display()),
            },
            Self::Tuple(items) => {
                if items.is_empty() {
                    "()".into()
                } else if items.len() == 1 {
                    format!("({},)", items[0].display())
                } else {
                    let parts: Vec<String> = items.iter().map(Self::display).collect();
                    format!("({})", parts.join(", "))
                }
            }
            Self::Union(arms) => arms
                .iter()
                .map(|arm| {
                    let rendered = arm.display();
                    if matches!(arm, Self::Function { .. }) {
                        format!("({rendered})")
                    } else {
                        rendered
                    }
                })
                .collect::<Vec<_>>()
                .join(" | "),
            Self::Function {
                contexts,
                receiver,
                params,
                ret,
            } => {
                let ctx_prefix = if contexts.is_empty() {
                    String::new()
                } else {
                    let cs: Vec<String> = contexts.iter().map(Self::display).collect();
                    format!("@:context({}) ", cs.join(", "))
                };
                let ps: Vec<String> = params.iter().map(Self::display).collect();
                let ret_str = match ret.as_ref() {
                    Self::Unit => "Unit".to_string(),
                    other => other.display(),
                };
                if let Some(recv) = receiver {
                    let recv_str = match recv.as_ref() {
                        Self::Union(_) | Self::Function { .. } => format!("({})", recv.display()),
                        other => other.display(),
                    };
                    format!("{ctx_prefix}{recv_str}.({}) -> {ret_str}", ps.join(", "))
                } else {
                    format!("{ctx_prefix}({}) -> {ret_str}", ps.join(", "))
                }
            }
            Self::AnonymousRecord(fields) => {
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", t.display()))
                    .collect();
                format!(".{{ {} }}", fs.join(", "))
            }
            Self::Module(m) => format!("@{m}"),
        }
    }

    /// Returns `true` when emitting `: <ty>` on an unannotated binding would be noisy or invalid.
    pub(super) fn should_suppress(&self) -> bool {
        match self {
            Self::Unit
            | Self::Never
            | Self::Null
            | Self::Any
            | Self::Unknown
            | Self::AnonymousRecord(_)
            | Self::Module(_) => true,
            Self::Primitive(_) => false,
            Self::Named { name, args } => {
                name.is_empty()
                    || name == "?"
                    || name.contains('<')
                    || name.contains("error")
                    || name == "Record"
                    || name == "Handle"
                    || args.iter().any(Self::contains_unspellable_or_unknown)
            }
            Self::List(inner) | Self::Optional(inner) => {
                matches!(inner.as_ref(), Self::Any) || inner.contains_unspellable_or_unknown()
            }
            Self::Map(k, v) => {
                k.contains_unspellable_or_unknown() || v.contains_unspellable_or_unknown()
            }
            Self::Tuple(items) => {
                items.is_empty() || items.iter().any(Self::contains_unspellable_or_unknown)
            }
            Self::Union(arms) => {
                arms.is_empty() || arms.iter().any(Self::contains_unspellable_or_unknown)
            }
            Self::Function {
                contexts,
                receiver,
                params,
                ret,
            } => {
                contexts.iter().any(Self::contains_unspellable_or_unknown)
                    || receiver
                        .as_ref()
                        .is_some_and(|r| r.contains_unspellable_or_unknown())
                    || params.iter().any(Self::contains_unspellable_or_unknown)
                    || (!matches!(ret.as_ref(), Self::Unit | Self::Never)
                        && ret.contains_unspellable_or_unknown())
            }
        }
    }

    pub(super) fn contains_unspellable_or_unknown(&self) -> bool {
        match self {
            Self::Unknown
            | Self::Null
            | Self::AnonymousRecord(_)
            | Self::Module(_) => true,
            Self::Unit | Self::Never | Self::Any | Self::Primitive(_) => false,
            Self::Named { name, args } => {
                name.is_empty()
                    || name == "?"
                    || name == "Record"
                    || name == "Handle"
                    || name.contains("error")
                    || args.iter().any(Self::contains_unspellable_or_unknown)
            }
            Self::List(inner) | Self::Optional(inner) => inner.contains_unspellable_or_unknown(),
            Self::Map(k, v) => {
                k.contains_unspellable_or_unknown() || v.contains_unspellable_or_unknown()
            }
            Self::Tuple(items) | Self::Union(items) => {
                items.iter().any(Self::contains_unspellable_or_unknown)
            }
            Self::Function {
                contexts,
                receiver,
                params,
                ret,
            } => {
                contexts.iter().any(Self::contains_unspellable_or_unknown)
                    || receiver
                        .as_ref()
                        .is_some_and(|r| r.contains_unspellable_or_unknown())
                    || params.iter().any(Self::contains_unspellable_or_unknown)
                    || (!matches!(ret.as_ref(), Self::Unit | Self::Never)
                        && ret.contains_unspellable_or_unknown())
            }
        }
    }

    /// Substitutes generic type parameters (and `Self`) using `subst`.
    pub(super) fn substitute(&self, subst: &BTreeMap<String, InferredType>) -> InferredType {
        if subst.is_empty() {
            return self.clone();
        }
        match self {
            Self::Named { name, args } if args.is_empty() => {
                if let Some(replacement) = subst.get(name) {
                    return replacement.clone();
                }
                self.clone()
            }
            Self::Named { name, args } => {
                let new_args: Vec<InferredType> =
                    args.iter().map(|a| a.substitute(subst)).collect();
                let target_name = subst
                    .get(name)
                    .and_then(|r| match r {
                        Self::Named { name: n, args: a } if a.is_empty() => Some(n.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| name.clone());
                Self::named(target_name, new_args)
            }
            Self::List(inner) => Self::List(Box::new(inner.substitute(subst))),
            Self::Map(k, v) => {
                Self::Map(Box::new(k.substitute(subst)), Box::new(v.substitute(subst)))
            }
            Self::Optional(inner) => Self::optional(inner.substitute(subst)),
            Self::Tuple(items) => {
                Self::Tuple(items.iter().map(|i| i.substitute(subst)).collect())
            }
            Self::Union(arms) => Self::union(arms.iter().map(|a| a.substitute(subst))),
            Self::Function {
                contexts,
                receiver,
                params,
                ret,
            } => Self::Function {
                contexts: contexts.iter().map(|c| c.substitute(subst)).collect(),
                receiver: receiver.as_ref().map(|r| Box::new(r.substitute(subst))),
                params: params.iter().map(|p| p.substitute(subst)).collect(),
                ret: Box::new(ret.substitute(subst)),
            },
            Self::AnonymousRecord(fields) => Self::AnonymousRecord(
                fields
                    .iter()
                    .map(|(n, t)| (n.clone(), t.substitute(subst)))
                    .collect(),
            ),
            _ => self.clone(),
        }
    }
}

fn push_unique(vec: &mut Vec<InferredType>, item: InferredType) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

pub(super) fn short_type_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Converts an AST [`TypeExpr`] into an [`InferredType`].
pub(super) fn from_type_expr(
    ty: &TypeExpr,
    self_type: Option<&InferredType>,
    aliases: &BTreeMap<String, (Vec<String>, InferredType)>,
    depth: u8,
) -> InferredType {
    if depth > 8 {
        return InferredType::Unknown;
    }
    match &ty.kind {
        TypeExprKind::Unit => InferredType::Unit,
        TypeExprKind::Named(name) => {
            if name == "Self"
                && let Some(s) = self_type
            {
                return s.clone();
            }
            if let Some((params, target)) = aliases.get(name)
                && params.is_empty()
            {
                return target.clone();
            }
            InferredType::named(name.clone(), Vec::new())
        }
        TypeExprKind::Applied { name, arguments } => {
            let args: Vec<InferredType> = arguments
                .iter()
                .map(|a| from_type_expr(a, self_type, aliases, depth + 1))
                .collect();
            if let Some((tparams, target)) = aliases.get(name)
                && tparams.len() == args.len()
            {
                let subst: BTreeMap<String, InferredType> =
                    tparams.iter().cloned().zip(args).collect();
                return target.substitute(&subst);
            }
            InferredType::named(name.clone(), args)
        }
        TypeExprKind::Nullable(inner) => {
            InferredType::optional(from_type_expr(inner, self_type, aliases, depth + 1))
        }
        TypeExprKind::List(inner) => InferredType::List(Box::new(from_type_expr(
            inner,
            self_type,
            aliases,
            depth + 1,
        ))),
        TypeExprKind::Tuple(items) => InferredType::Tuple(
            items
                .iter()
                .map(|i| from_type_expr(i, self_type, aliases, depth + 1))
                .collect(),
        ),
        TypeExprKind::Union(parts) => InferredType::union(
            parts
                .iter()
                .map(|p| from_type_expr(p, self_type, aliases, depth + 1)),
        ),
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => InferredType::Function {
            contexts: contexts
                .iter()
                .map(|c| from_type_expr(c, self_type, aliases, depth + 1))
                .collect(),
            receiver: receiver
                .as_ref()
                .map(|r| Box::new(from_type_expr(r, self_type, aliases, depth + 1))),
            params: parameters
                .iter()
                .map(|p| from_type_expr(p, self_type, aliases, depth + 1))
                .collect(),
            ret: Box::new(from_type_expr(result, self_type, aliases, depth + 1)),
        },
        TypeExprKind::Record(fields) => InferredType::AnonymousRecord(
            fields
                .iter()
                .map(|f| {
                    (
                        f.name.clone(),
                        from_type_expr(&f.ty, self_type, aliases, depth + 1),
                    )
                })
                .collect(),
        ),
        TypeExprKind::Member { object, name } => {
            if matches!(&object.kind, TypeExprKind::Named(n) if n == "Self") {
                return InferredType::Unknown;
            }
            let prefix = render_type_member_prefix(object);
            if prefix.is_empty() {
                InferredType::named(name.clone(), Vec::new())
            } else {
                InferredType::named(format!("{prefix}.{name}"), Vec::new())
            }
        }
        TypeExprKind::Qualified { .. } => InferredType::Unknown,
    }
}

fn render_type_member_prefix(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Named(n) => n.clone(),
        TypeExprKind::Member { object, name } => {
            let p = render_type_member_prefix(object);
            if p.is_empty() {
                name.clone()
            } else {
                format!("{p}.{name}")
            }
        }
        _ => String::new(),
    }
}

/// Parses a type string from a `CompletionSymbol.detail` signature (handling both HKS surface
/// syntax like `List<String>` / `Actor?` / `(Int, Float)` and host catalog shorthand like `[String]`).
pub(super) fn parse_type_str(
    raw: &str,
    aliases: &BTreeMap<String, (Vec<String>, InferredType)>,
) -> InferredType {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "..." {
        return InferredType::Any;
    }
    if trimmed == "()" || trimmed == "Unit" {
        return InferredType::Unit;
    }
    if trimmed == "Never" {
        return InferredType::Never;
    }
    if trimmed == "Any" {
        return InferredType::Any;
    }
    if trimmed == "Record" || trimmed == "record" || trimmed == "partial record" {
        return InferredType::Unknown;
    }
    if let Some(prim) = PrimitiveTy::from_name(trimmed) {
        return InferredType::Primitive(prim);
    }

    // Handle host shorthand `[Inner]` and `[Inner]?`.
    if let Some(opt_inner) = trimmed.strip_suffix('?')
        && opt_inner.starts_with('[')
        && opt_inner.ends_with(']')
    {
        let elem = parse_type_str(&opt_inner[1..opt_inner.len() - 1], aliases);
        return InferredType::optional(InferredType::List(Box::new(elem)));
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let elem = parse_type_str(&trimmed[1..trimmed.len() - 1], aliases);
        return InferredType::List(Box::new(elem));
    }

    // Normalize any nested `[T]` inside generics/tuples into `List<T>` before feeding HKS parser.
    let normalized = normalize_bracket_lists(trimmed);
    let probe = format!("type __T = {normalized}");
    let parsed = SyntaxTree::parse(probe.as_str());
    if parsed.errors.is_empty()
        && let Some(ast) = &parsed.ast
        && let Some(hiraku_script::Stmt::TypeAlias { ty, .. }) = ast.statements.first()
    {
        return from_type_expr(ty, None, aliases, 0);
    }
    InferredType::Unknown
}

fn normalize_bracket_lists(s: &str) -> String {
    if !s.contains('[') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            let mut depth = 1usize;
            let mut j = i + 1;
            while j < chars.len() && depth > 0 {
                if chars[j] == '[' {
                    depth += 1;
                } else if chars[j] == ']' {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 {
                let inner: String = chars[i + 1..j - 1].iter().collect();
                out.push_str("List<");
                out.push_str(&normalize_bracket_lists(&inner));
                out.push('>');
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Unifies `pattern` (containing `type_params`) against `actual` to infer generic substitutions.
pub(super) fn unify_generic(
    pattern: &InferredType,
    actual: &InferredType,
    type_params: &BTreeSet<String>,
    subst: &mut BTreeMap<String, InferredType>,
) {
    if matches!(actual, InferredType::Unknown | InferredType::Never) {
        return;
    }
    match pattern {
        InferredType::Named { name, args } if args.is_empty() && type_params.contains(name) => {
            if !matches!(actual, InferredType::Null) {
                subst
                    .entry(name.clone())
                    .and_modify(|prev| {
                        *prev = merge_two_types(prev, actual);
                    })
                    .or_insert_with(|| actual.clone());
            }
        }
        InferredType::Optional(p_inner) => match actual {
            InferredType::Optional(a_inner) => {
                unify_generic(p_inner, a_inner, type_params, subst);
            }
            InferredType::Null => {}
            other => unify_generic(p_inner, other, type_params, subst),
        },
        InferredType::List(p_elem) => {
            if let InferredType::List(a_elem) = actual {
                unify_generic(p_elem, a_elem, type_params, subst);
            }
        }
        InferredType::Map(pk, pv) => {
            if let InferredType::Map(ak, av) = actual {
                unify_generic(pk, ak, type_params, subst);
                unify_generic(pv, av, type_params, subst);
            }
        }
        InferredType::Tuple(p_items) => {
            if let InferredType::Tuple(a_items) = actual
                && p_items.len() == a_items.len()
            {
                for (p, a) in p_items.iter().zip(a_items) {
                    unify_generic(p, a, type_params, subst);
                }
            }
        }
        InferredType::Named {
            name: pn,
            args: pargs,
        } => {
            if let InferredType::Named {
                name: an,
                args: aargs,
            } = actual
                && short_type_name(pn) == short_type_name(an)
                && pargs.len() == aargs.len()
            {
                for (p, a) in pargs.iter().zip(aargs) {
                    unify_generic(p, a, type_params, subst);
                }
            }
        }
        InferredType::Function {
            contexts: p_contexts,
            receiver: p_recv,
            params: p_params,
            ret: p_ret,
        } => {
            if let InferredType::Function {
                contexts: a_contexts,
                receiver: a_recv,
                params: a_params,
                ret: a_ret,
            } = actual
            {
                if p_contexts.len() == a_contexts.len() {
                    if p_contexts.len() == 1 {
                        unify_generic(&p_contexts[0], &a_contexts[0], type_params, subst);
                    } else {
                        let n = p_contexts.len();
                        let mut used = vec![false; n];
                        let mut matched_param = vec![false; n];
                        // Pass 1: exact matches first so concrete contexts claim their exact
                        // counterparts before generic type variables bind.
                        for (pi, pc) in p_contexts.iter().enumerate() {
                            if let Some((ai, _)) = a_contexts
                                .iter()
                                .enumerate()
                                .find(|(ai, ac)| !used[*ai] && *ac == pc)
                            {
                                used[ai] = true;
                                matched_param[pi] = true;
                            }
                        }
                        // Pass 2: concrete compatible head matches before generic slots.
                        for (pi, pc) in p_contexts.iter().enumerate() {
                            if matched_param[pi]
                                || matches!(pc, InferredType::Named { name, args } if args.is_empty() && type_params.contains(name))
                            {
                                continue;
                            }
                            if let Some((ai, ac)) = a_contexts
                                .iter()
                                .enumerate()
                                .find(|(ai, ac)| {
                                    !used[*ai]
                                        && (type_accepts(ac, pc, type_params)
                                            || (pc.head_name(false).is_some()
                                                && pc.head_name(false) == ac.head_name(false)))
                                })
                            {
                                used[ai] = true;
                                matched_param[pi] = true;
                                unify_generic(pc, ac, type_params, subst);
                            }
                        }
                        // Pass 3: remaining generic slots bind to remaining actual contexts.
                        for (pi, pc) in p_contexts.iter().enumerate() {
                            if matched_param[pi] {
                                continue;
                            }
                            if let Some((ai, ac)) = a_contexts
                                .iter()
                                .enumerate()
                                .find(|(ai, _)| !used[*ai])
                            {
                                used[ai] = true;
                                matched_param[pi] = true;
                                unify_generic(pc, ac, type_params, subst);
                            }
                        }
                    }
                }
                if let (Some(pr), Some(ar)) = (p_recv, a_recv) {
                    unify_generic(pr, ar, type_params, subst);
                }
                if p_params.len() == a_params.len() {
                    for (p, a) in p_params.iter().zip(a_params) {
                        unify_generic(p, a, type_params, subst);
                    }
                }
                unify_generic(p_ret, a_ret, type_params, subst);
            }
        }
        _ => {}
    }
}

/// Computes the common result type across two branches or list elements.
pub(super) fn merge_two_types(a: &InferredType, b: &InferredType) -> InferredType {
    if a == b {
        return a.clone();
    }
    match (a, b) {
        (InferredType::Never, other) | (other, InferredType::Never) => other.clone(),
        (InferredType::Unknown, _) | (_, InferredType::Unknown) => InferredType::Unknown,
        (InferredType::Null, other) | (other, InferredType::Null) => {
            InferredType::optional(other.clone())
        }
        (
            InferredType::Primitive(PrimitiveTy::Int),
            InferredType::Primitive(PrimitiveTy::Float),
        )
        | (
            InferredType::Primitive(PrimitiveTy::Float),
            InferredType::Primitive(PrimitiveTy::Int),
        ) => InferredType::Primitive(PrimitiveTy::Float),
        (
            InferredType::Primitive(PrimitiveTy::String),
            InferredType::Primitive(PrimitiveTy::TextTemplate),
        )
        | (
            InferredType::Primitive(PrimitiveTy::TextTemplate),
            InferredType::Primitive(PrimitiveTy::String),
        ) => InferredType::Primitive(PrimitiveTy::String),
        _ => InferredType::union([a.clone(), b.clone()]),
    }
}

/// Returns `true` when `formal` can accept an argument of inferred type `actual`
/// (used to score overloaded callable candidates).
pub(super) fn type_accepts(
    formal: &InferredType,
    actual: &InferredType,
    type_params: &BTreeSet<String>,
) -> bool {
    if matches!(
        formal,
        InferredType::Any | InferredType::Unknown
    ) || matches!(actual, InferredType::Unknown | InferredType::Never)
    {
        return true;
    }
    if let InferredType::Named { name, args } = formal
        && args.is_empty()
        && (type_params.contains(name) || matches!(name.as_str(), "Fn" | "Function"))
    {
        if matches!(name.as_str(), "Fn" | "Function") {
            return matches!(actual, InferredType::Function { contexts, .. } if contexts.is_empty());
        }
        return true;
    }
    if formal == actual {
        return true;
    }
    match (formal, actual) {
        (InferredType::Optional(inner), InferredType::Null) => {
            let _ = inner;
            true
        }
        (InferredType::Optional(inner), InferredType::Optional(act_inner)) => {
            type_accepts(inner, act_inner, type_params)
        }
        (InferredType::Optional(inner), other) => type_accepts(inner, other, type_params),
        (InferredType::Union(arms), InferredType::Union(act_arms)) => act_arms
            .iter()
            .all(|a| arms.iter().any(|f| type_accepts(f, a, type_params))),
        (InferredType::Union(arms), other) => {
            arms.iter().any(|arm| type_accepts(arm, other, type_params))
        }
        (
            InferredType::Primitive(PrimitiveTy::Float),
            InferredType::Primitive(PrimitiveTy::Int),
        ) => true,
        (
            InferredType::Primitive(PrimitiveTy::TextTemplate),
            InferredType::Primitive(PrimitiveTy::String),
        )
        | (
            InferredType::Primitive(PrimitiveTy::String),
            InferredType::Primitive(PrimitiveTy::TextTemplate),
        ) => true,
        (InferredType::List(fe), InferredType::List(ae)) => type_accepts(fe, ae, type_params),
        (InferredType::Map(fk, fv), InferredType::Map(ak, av)) => {
            type_accepts(fk, ak, type_params) && type_accepts(fv, av, type_params)
        }
        (InferredType::Tuple(ft), InferredType::Tuple(at)) => {
            ft.len() == at.len()
                && ft
                    .iter()
                    .zip(at)
                    .all(|(f, a)| type_accepts(f, a, type_params))
        }
        (
            InferredType::Named {
                name: fn_name,
                args: f_args,
            },
            InferredType::Named {
                name: an_name,
                args: a_args,
            },
        ) => {
            short_type_name(fn_name) == short_type_name(an_name)
                && (f_args.is_empty()
                    || a_args.is_empty()
                    || (f_args.len() == a_args.len()
                        && f_args
                            .iter()
                            .zip(a_args)
                            .all(|(f, a)| type_accepts(f, a, type_params))))
        }
        (
            InferredType::Function {
                contexts: fc,
                receiver: fr,
                params: fp,
                ..
            },
            InferredType::Function {
                contexts: ac,
                receiver: ar,
                params: ap,
                ..
            },
        ) => fc.len() == ac.len() && fr.is_some() == ar.is_some() && fp.len() == ap.len(),
        _ => false,
    }
}

/// Checks whether `ty` is valid surface HKS type syntax and all referenced nominal types are in
/// scope (or built-in/global), caching parser checks per distinct type string.
pub(super) fn is_spellable_surface_type(
    ty: &InferredType,
    in_scope_types: &BTreeSet<String>,
    cache: &mut BTreeMap<String, bool>,
) -> bool {
    if ty.should_suppress() || ty.contains_unspellable_or_unknown() {
        return false;
    }
    if !all_nominals_accessible(ty, in_scope_types) {
        return false;
    }
    let rendered = ty.display();
    if let Some(&ok) = cache.get(&rendered) {
        return ok;
    }
    let probe = format!("type __Check = {rendered}");
    let ok = SyntaxTree::parse(probe.as_str()).errors.is_empty();
    cache.insert(rendered, ok);
    ok
}

fn all_nominals_accessible(ty: &InferredType, in_scope_types: &BTreeSet<String>) -> bool {
    match ty {
        InferredType::Unit
        | InferredType::Never
        | InferredType::Any
        | InferredType::Primitive(_) => true,
        InferredType::Null
        | InferredType::Unknown
        | InferredType::AnonymousRecord(_)
        | InferredType::Module(_) => false,
        InferredType::Named { name, args } => {
            let accessible = name.starts_with('@')
                || in_scope_types.is_empty()
                || in_scope_types.contains(name)
                || is_prelude_or_well_known_engine_type(name);
            accessible && args.iter().all(|a| all_nominals_accessible(a, in_scope_types))
        }
        InferredType::List(inner) | InferredType::Optional(inner) => {
            all_nominals_accessible(inner, in_scope_types)
        }
        InferredType::Map(k, v) => {
            all_nominals_accessible(k, in_scope_types)
                && all_nominals_accessible(v, in_scope_types)
        }
        InferredType::Tuple(items) | InferredType::Union(items) => {
            items.iter().all(|i| all_nominals_accessible(i, in_scope_types))
        }
        InferredType::Function {
            contexts,
            receiver,
            params,
            ret,
        } => {
            contexts
                .iter()
                .all(|c| all_nominals_accessible(c, in_scope_types))
                && receiver
                    .as_ref()
                    .is_none_or(|r| all_nominals_accessible(r, in_scope_types))
                && params
                    .iter()
                    .all(|p| all_nominals_accessible(p, in_scope_types))
                && all_nominals_accessible(ret, in_scope_types)
        }
    }
}

fn is_prelude_or_well_known_engine_type(name: &str) -> bool {
    matches!(
        name,
        "Actor"
            | "ActorBuilder"
            | "ActorOperation"
            | "ActorIdentity"
            | "ActorSlot"
            | "AudioOperation"
            | "BackgroundBuilder"
            | "BackgroundOperation"
            | "BgmBuilder"
            | "BgmOperation"
            | "CameraBuilder"
            | "CameraOperation"
            | "CameraProjection"
            | "CameraScope"
            | "ChoiceBuilder"
            | "Countdown"
            | "CountdownBuilder"
            | "CountdownResetBuilder"
            | "CurtainBuilder"
            | "CurtainOperation"
            | "DelayBuilder"
            | "DelayOperation"
            | "Easing"
            | "FadeTransition"
            | "FadeTransitionHandle"
            | "Fn"
            | "GuideBuilder"
            | "List"
            | "Map"
            | "MountedUi"
            | "MovieBuilder"
            | "MovieOperation"
            | "MovieStopBuilder"
            | "Optional"
            | "OptionBuilder"
            | "PictureBuilder"
            | "PictureExitBuilder"
            | "PictureHideBuilder"
            | "PictureOperation"
            | "PictureShowBuilder"
            | "PictureTintBuilder"
            | "PictureTransformBuilder"
            | "Point"
            | "PostProcess"
            | "PostProcessBuilder"
            | "PrinterBuilder"
            | "PrinterHideBuilder"
            | "PrinterRevealOperation"
            | "Rect"
            | "Result"
            | "SceneEffectBuilder"
            | "SceneFadeBuilder"
            | "SfxBuilder"
            | "SfxOperation"
            | "ShaderEffect"
            | "Stage"
            | "StageAnimationBuilder"
            | "StageCameraBuilder"
            | "StageLoadBuilder"
            | "StageLoadOperation"
            | "StageShakeBuilder"
            | "StageViewBuilder"
            | "StorageOperation"
            | "Task"
            | "UiEffect"
            | "UiLength"
            | "UiMountBuilder"
            | "UiNode"
            | "UiOverlayBuilder"
            | "UiUnmountBuilder"
            | "Unit"
            | "VoiceBuilder"
            | "VoiceOperation"
    )
}
