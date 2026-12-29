//! Lexical scopes and flow-sensitive smart-cast narrowing shared by completion,
//! hover, and navigation. A branch can occur inside any operand, including a
//! return value, binary condition, or call argument.
use std::collections::BTreeMap;

use hiraku_script::{
    BinaryOp, Block, CastMode, Expr, ExprKind, FunctionParameter, Stmt, TypeExpr, TypeExprKind,
    WhenPattern, cst::statement_span,
};

fn stmt_effective_start(stmt: &Stmt) -> usize {
    let span = statement_span(stmt);
    match stmt {
        Stmt::Function { attributes, .. }
        | Stmt::Struct { attributes, .. }
        | Stmt::Enum { attributes, .. } => attributes
            .first()
            .map_or(span.start, |attr| attr.span.start)
            .min(span.start),
        _ => span.start,
    }
}

pub(crate) fn nested_at(
    stmt: &Stmt,
    cursor: usize,
) -> Option<(&[Stmt], &[FunctionParameter], &[FunctionParameter])> {
    let span = statement_span(stmt);
    let start = stmt_effective_start(stmt);
    if cursor < start || cursor > span.end {
        return None;
    }
    if let Stmt::Extend { methods, .. } | Stmt::Protocol { methods, .. } = stmt {
        return Some((methods, &[], &[]));
    }
    if let Stmt::Function {
        context_parameters,
        parameters,
        body,
        ..
    } = stmt
    {
        if (body.span.start <= cursor && cursor <= body.span.end)
            || parameters
                .iter()
                .any(|p| p.span.start <= cursor && cursor <= p.span.end)
            || context_parameters
                .iter()
                .any(|p| p.span.start <= cursor && cursor <= p.span.end)
        {
            return Some((
                body.statements.as_slice(),
                parameters.as_slice(),
                context_parameters.as_slice(),
            ));
        }
    }
    let mut nested = None;
    stmt.visit_blocks(|block, parameters| {
        if block.span.start <= cursor && cursor <= block.span.end
            || parameters
                .iter()
                .any(|p| p.span.start <= cursor && cursor <= p.span.end)
        {
            nested = Some((block.statements.as_slice(), parameters, &[][..]));
        }
    });
    nested
}

fn visit_tuple_pattern_bindings<'a>(
    pattern: &'a hiraku_script::ast::TuplePattern,
    ty: Option<&'a TypeExpr>,
    value: Option<&'a Expr>,
    path: &mut Vec<usize>,
    visit: &mut impl FnMut(&str, bool, Option<&'a TypeExpr>, Option<&'a Expr>, &[usize]),
) {
    use hiraku_script::ast::TuplePattern;
    match pattern {
        TuplePattern::Ident { name, mutable, .. } => {
            visit(name, *mutable, ty, value, path);
        }
        TuplePattern::Wildcard(_) | TuplePattern::Unit(_) => {}
        TuplePattern::Tuple { elements, .. } => {
            let ty_elems = match ty.map(|t| &t.kind) {
                Some(TypeExprKind::Tuple(ts)) => Some(ts.as_slice()),
                _ => None,
            };
            let val_elems = if path.is_empty() {
                match value.map(|v| &v.kind) {
                    Some(ExprKind::Tuple(vs)) => Some(vs.as_slice()),
                    _ => None,
                }
            } else {
                None
            };
            for (idx, sub_pat) in elements.iter().enumerate() {
                let sub_ty = ty_elems.and_then(|ts| ts.get(idx));
                if let Some(vs) = val_elems {
                    visit_tuple_pattern_bindings(sub_pat, sub_ty, vs.get(idx), path, visit);
                } else {
                    path.push(idx);
                    visit_tuple_pattern_bindings(sub_pat, sub_ty, value, path, visit);
                    path.pop();
                }
            }
        }
    }
}

pub(crate) fn visible_bindings_with_projection(
    stmts: &[Stmt],
    cursor: usize,
    visit: &mut impl FnMut(&str, Option<&TypeExpr>, Option<&Expr>, &[usize]),
) {
    for stmt in stmts {
        match stmt {
            Stmt::Let {
                name,
                type_annotation,
                value,
                span,
                ..
            } if span.end <= cursor => {
                visit(name, type_annotation.as_ref(), Some(value), &[]);
            }
            Stmt::LetTuple {
                pattern,
                type_annotation,
                value,
                span,
                ..
            } if span.end <= cursor => {
                let mut path = Vec::new();
                visit_tuple_pattern_bindings(
                    pattern,
                    type_annotation.as_ref(),
                    Some(value),
                    &mut path,
                    &mut |name, _, ty, val, proj| {
                        visit(name, ty, val, proj);
                    },
                );
            }
            Stmt::Global {
                name,
                type_annotation,
                value,
                ..
            } => {
                visit(name, type_annotation.as_ref(), value.as_ref(), &[]);
            }
            _ => {}
        }
    }
    if let Some((inner, parameters, context_parameters)) =
        stmts.iter().find_map(|stmt| nested_at(stmt, cursor))
    {
        for p in context_parameters.iter().chain(parameters.iter()) {
            visit(&p.name, p.ty.as_ref(), None, &[]);
        }
        visible_bindings_with_projection(inner, cursor, visit);
    }
}

pub(crate) fn visible_bindings(
    stmts: &[Stmt],
    cursor: usize,
    visit: &mut impl FnMut(&str, Option<&TypeExpr>, Option<&Expr>),
) {
    visible_bindings_with_projection(stmts, cursor, &mut |name, ty, value, path| {
        let direct_value = if path.is_empty() { value } else { None };
        visit(name, ty, direct_value);
    });
}

/// Keep a receiver hint only when all participating tails agree. A null
/// literal or an early exit does not supply a competing receiver type.
pub(crate) fn branch_hint<T: PartialEq>(
    then_block: &Block,
    else_block: &Block,
    infer: impl Fn(&Expr) -> Option<T>,
) -> Option<T> {
    blocks_hint([then_block, else_block], infer)
}

pub(crate) fn blocks_hint<'a, T: PartialEq>(
    blocks: impl IntoIterator<Item = &'a Block>,
    infer: impl Fn(&Expr) -> Option<T>,
) -> Option<T> {
    let mut result = None;
    for block in blocks {
        if block_always_exits(block) {
            continue;
        }
        if let Some(expr) = block.tail_expression()
            && !matches!(expr.kind, ExprKind::Null)
        {
            let hint = infer(expr)?;
            if result.as_ref().is_some_and(|other| *other != hint) {
                return None;
            }
            result = Some(hint);
        }
    }
    result
}

/// Find the conditional (`if` or `when`) to the left of a postfix operator. Match
/// the outer expression before its arms because an else-if or trailing arm tail
/// shares its end offset.
pub(crate) fn conditional_ending_at(statements: &[Stmt], end: usize) -> Option<&Expr> {
    fn find(expr: &Expr, end: usize) -> Option<&Expr> {
        if !(expr.span.start < end && end <= expr.span.end) {
            return None;
        }
        if expr.span.end == end && matches!(expr.kind, ExprKind::If { .. } | ExprKind::When { .. })
        {
            return Some(expr);
        }
        let mut found = None;
        expr.visit_operands(|operand| {
            found = found.or_else(|| find(operand, end));
        });
        found
    }

    let stmt = statements.iter().find(|stmt| {
        let span = statement_span(stmt);
        span.start < end && end <= span.end
    })?;
    let mut result = None;
    stmt.visit_expressions(|expr| {
        result = result.or_else(|| find(expr, end));
    });
    result.or_else(|| conditional_ending_at(nested_at(stmt, end)?.0, end))
}

/// Flow-sensitive smart-cast information for a variable narrowed at a cursor offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SmartCastInfo {
    /// Concrete nominal/head type name when narrowed to a single non-null type (e.g. `"MyStruct"`).
    pub head: Option<String>,
    /// Human-readable narrowed HKS type (e.g. `"MyStruct"` or `"Shield | Bow"`).
    pub display: String,
    /// Original declared/inferred HKS type prior to narrowing, if known.
    pub original_display: Option<String>,
    /// True for `var` bindings, false for `let` and parameters.
    pub mutable: bool,
    /// True when the binding was introduced as a function or lambda parameter.
    pub is_parameter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NarrowedArm {
    head: Option<String>,
    display: String,
    canonical: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NarrowedType {
    Any,
    Union(Vec<NarrowedArm>),
}

impl NarrowedType {
    fn single(head: Option<String>, display: String, canonical: String) -> Self {
        Self::Union(vec![NarrowedArm {
            head,
            display,
            canonical,
        }])
    }

    fn named(name: &str) -> Self {
        if name == "Any" {
            Self::Any
        } else {
            Self::single(Some(name.to_string()), name.to_string(), name.to_string())
        }
    }

    fn null() -> Self {
        Self::single(None, "null".to_string(), "null".to_string())
    }

    fn head(&self) -> Option<String> {
        match self {
            Self::Union(arms) if arms.len() == 1 => arms[0].head.clone(),
            _ => None,
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Any => "Any".to_string(),
            Self::Union(arms) => {
                if arms.len() == 2 && arms[1].canonical == "null" {
                    let inner = &arms[0].display;
                    if inner.contains("->") || inner.contains(" | ") {
                        return format!("({inner})?");
                    }
                    return format!("{inner}?");
                }
                arms.iter()
                    .map(|a| a.display.as_str())
                    .collect::<Vec<_>>()
                    .join(" | ")
            }
        }
    }
}

fn arms_match(a: &NarrowedArm, b: &NarrowedArm) -> bool {
    a.canonical == b.canonical
        || (a.head.is_some()
            && a.head == b.head
            && (!a.canonical.contains('<') || !b.canonical.contains('<')))
}

fn push_unique_arm(arms: &mut Vec<NarrowedArm>, candidate: NarrowedArm) {
    if !arms.iter().any(|existing| existing.canonical == candidate.canonical) {
        arms.push(candidate);
    }
}

fn format_span_compact(source: &str, start: usize, end: usize) -> String {
    let end = end.min(source.len()).max(start.min(source.len()));
    let start = start.min(end);
    source[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

type AliasMap<'a> = BTreeMap<String, &'a TypeExpr>;
type FnReturnMap<'a> = BTreeMap<String, &'a TypeExpr>;

fn narrow_type_from_ast(
    ty: &TypeExpr,
    source: &str,
    aliases: &AliasMap<'_>,
    depth: u8,
) -> NarrowedType {
    if depth > 8 {
        return NarrowedType::Any;
    }
    match &ty.kind {
        TypeExprKind::Named(name) => {
            if name == "Any" {
                return NarrowedType::Any;
            }
            if let Some(aliased) = aliases.get(name) {
                return narrow_type_from_ast(aliased, source, aliases, depth + 1);
            }
            NarrowedType::named(name)
        }
        TypeExprKind::Applied { name, arguments } => {
            if name == "Optional" && arguments.len() == 1 {
                let mut arms = Vec::new();
                match narrow_type_from_ast(&arguments[0], source, aliases, depth + 1) {
                    NarrowedType::Any => return NarrowedType::Any,
                    NarrowedType::Union(inner_arms) => {
                        for arm in inner_arms {
                            push_unique_arm(&mut arms, arm);
                        }
                    }
                }
                push_unique_arm(
                    &mut arms,
                    NarrowedArm {
                        head: None,
                        display: "null".to_string(),
                        canonical: "null".to_string(),
                    },
                );
                return NarrowedType::Union(arms);
            }
            let arg_canon: Vec<String> = arguments
                .iter()
                .map(|a| narrow_type_from_ast(a, source, aliases, depth + 1).display())
                .collect();
            let canonical = format!("{name}<{}>", arg_canon.join(", "));
            let display = {
                let raw = format_span_compact(source, ty.span.start, ty.span.end);
                if raw.is_empty() {
                    canonical.clone()
                } else {
                    raw
                }
            };
            NarrowedType::single(Some(name.clone()), display, canonical)
        }
        TypeExprKind::List(inner) => {
            let inner_disp = narrow_type_from_ast(inner, source, aliases, depth + 1).display();
            let canonical = format!("List<{inner_disp}>");
            let raw = format_span_compact(source, ty.span.start, ty.span.end);
            let display = if raw.is_empty() {
                format!("[{inner_disp}]")
            } else {
                raw
            };
            NarrowedType::single(Some("List".to_string()), display, canonical)
        }
        TypeExprKind::Nullable(inner) => {
            let mut arms = Vec::new();
            match narrow_type_from_ast(inner, source, aliases, depth + 1) {
                NarrowedType::Any => return NarrowedType::Any,
                NarrowedType::Union(inner_arms) => {
                    for arm in inner_arms {
                        push_unique_arm(&mut arms, arm);
                    }
                }
            }
            push_unique_arm(
                &mut arms,
                NarrowedArm {
                    head: None,
                    display: "null".to_string(),
                    canonical: "null".to_string(),
                },
            );
            NarrowedType::Union(arms)
        }
        TypeExprKind::Union(parts) => {
            let mut arms = Vec::new();
            for part in parts {
                match narrow_type_from_ast(part, source, aliases, depth + 1) {
                    NarrowedType::Any => return NarrowedType::Any,
                    NarrowedType::Union(sub) => {
                        for arm in sub {
                            if arm.canonical != "Never" {
                                push_unique_arm(&mut arms, arm);
                            }
                        }
                    }
                }
            }
            if arms.is_empty() {
                NarrowedType::named("Never")
            } else {
                NarrowedType::Union(arms)
            }
        }
        TypeExprKind::Member { name, .. } => {
            let raw = format_span_compact(source, ty.span.start, ty.span.end);
            let disp = if raw.is_empty() { name.clone() } else { raw };
            NarrowedType::single(Some(name.clone()), disp.clone(), disp)
        }
        TypeExprKind::Unit => NarrowedType::single(
            Some("Unit".to_string()),
            "Unit".to_string(),
            "Unit".to_string(),
        ),
        TypeExprKind::Function { .. } => {
            let raw = format_span_compact(source, ty.span.start, ty.span.end);
            let disp = if raw.is_empty() {
                "Fn".to_string()
            } else {
                raw
            };
            NarrowedType::single(Some("Fn".to_string()), disp.clone(), disp)
        }
        TypeExprKind::Tuple(_) | TypeExprKind::Record(_) | TypeExprKind::Qualified { .. } => {
            let raw = format_span_compact(source, ty.span.start, ty.span.end);
            if raw.is_empty() {
                NarrowedType::Any
            } else {
                NarrowedType::single(None, raw.clone(), raw)
            }
        }
    }
}

fn parse_simple_type_str(raw: &str, aliases: &AliasMap<'_>, source: &str) -> Option<NarrowedType> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "()" || trimmed == "Unit" {
        return None;
    }
    if trimmed == "Any" {
        return Some(NarrowedType::Any);
    }
    if trimmed.contains('|') {
        let mut arms = Vec::new();
        for part in trimmed.split('|') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if let Some(NarrowedType::Union(sub)) = parse_simple_type_str(p, aliases, source) {
                for a in sub {
                    push_unique_arm(&mut arms, a);
                }
            }
        }
        if !arms.is_empty() {
            return Some(NarrowedType::Union(arms));
        }
    }
    if let Some(inner) = trimmed.strip_suffix('?') {
        let base = parse_simple_type_str(inner, aliases, source)?;
        if let NarrowedType::Union(mut arms) = base {
            push_unique_arm(
                &mut arms,
                NarrowedArm {
                    head: None,
                    display: "null".to_string(),
                    canonical: "null".to_string(),
                },
            );
            return Some(NarrowedType::Union(arms));
        }
    }
    let head = trimmed
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    if head.is_empty() {
        return None;
    }
    if head == trimmed
        && let Some(aliased) = aliases.get(head)
    {
        return Some(narrow_type_from_ast(aliased, source, aliases, 1));
    }
    Some(NarrowedType::single(
        Some(head.to_string()),
        trimmed.to_string(),
        trimmed.to_string(),
    ))
}

#[derive(Clone, Debug)]
enum VarConstraint {
    Is(NarrowedType),
    Not(NarrowedType),
}

type Refinements = Vec<(String, VarConstraint)>;

#[derive(Clone, Debug)]
struct VarEntry {
    base: Option<NarrowedType>,
    base_display: Option<String>,
    narrowed: Option<NarrowedType>,
    mutable: bool,
    is_global_var: bool,
    is_parameter: bool,
}

impl VarEntry {
    fn effective(&self) -> Option<&NarrowedType> {
        self.narrowed.as_ref().or(self.base.as_ref())
    }
}

type VarEnv = BTreeMap<String, VarEntry>;

fn apply_constraint(entry: &mut VarEntry, constraint: &VarConstraint) {
    if entry.is_global_var {
        return;
    }
    match constraint {
        VarConstraint::Is(target) => {
            let next = match (entry.effective(), target) {
                (Some(NarrowedType::Union(cur_arms)), NarrowedType::Union(tgt_arms)) => {
                    let inter: Vec<NarrowedArm> = tgt_arms
                        .iter()
                        .filter(|t| cur_arms.iter().any(|c| arms_match(c, t)))
                        .cloned()
                        .collect();
                    if inter.is_empty() {
                        target.clone()
                    } else {
                        NarrowedType::Union(inter)
                    }
                }
                _ => target.clone(),
            };
            entry.narrowed = Some(next);
        }
        VarConstraint::Not(excluded) => {
            let Some(NarrowedType::Union(cur_arms)) = entry.effective() else {
                return;
            };
            let NarrowedType::Union(ex_arms) = excluded else {
                return;
            };
            let remaining: Vec<NarrowedArm> = cur_arms
                .iter()
                .filter(|arm| !ex_arms.iter().any(|ex| arms_match(arm, ex)))
                .cloned()
                .collect();
            if !remaining.is_empty() && remaining.len() < cur_arms.len() {
                entry.narrowed = Some(NarrowedType::Union(remaining));
            }
        }
    }
}

fn apply_refinements(env: &mut VarEnv, refs: &[(String, VarConstraint)]) {
    for (name, constraint) in refs {
        if let Some(entry) = env.get_mut(name) {
            apply_constraint(entry, constraint);
        }
    }
}

fn unwrap_ident(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.as_str()),
        _ => None,
    }
}

fn condition_refinements(
    expr: &Expr,
    source: &str,
    aliases: &AliasMap<'_>,
) -> (Refinements, Refinements) {
    match &expr.kind {
        ExprKind::Cast { value, ty, mode } if mode.is_type_test() => {
            let Some(var) = unwrap_ident(value) else {
                return (Vec::new(), Vec::new());
            };
            let target = narrow_type_from_ast(ty, source, aliases, 0);
            let pos_c = VarConstraint::Is(target.clone());
            let neg_c = VarConstraint::Not(target);
            match mode {
                CastMode::Is => (
                    vec![(var.to_string(), pos_c)],
                    vec![(var.to_string(), neg_c)],
                ),
                CastMode::IsNot => (
                    vec![(var.to_string(), neg_c)],
                    vec![(var.to_string(), pos_c)],
                ),
                _ => (Vec::new(), Vec::new()),
            }
        }
        ExprKind::Not(inner) => {
            let (pos, neg) = condition_refinements(inner, source, aliases);
            (neg, pos)
        }
        ExprKind::Binary {
            left,
            op: BinaryOp::And,
            right,
        } => {
            let (mut lp, _) = condition_refinements(left, source, aliases);
            let (rp, _) = condition_refinements(right, source, aliases);
            lp.extend(rp);
            (lp, Vec::new())
        }
        ExprKind::Binary {
            left,
            op: BinaryOp::Or,
            right,
        } => {
            let (lp, mut ln) = condition_refinements(left, source, aliases);
            let (rp, rn) = condition_refinements(right, source, aliases);
            ln.extend(rn);
            // Positive of `A || B`: merge `Is(T1)` and `Is(T2)` when both sides constrain the same variable.
            let mut merged_pos = Vec::new();
            for (var, lc) in &lp {
                if let VarConstraint::Is(NarrowedType::Union(l_arms)) = lc {
                    for (rvar, rc) in &rp {
                        if rvar == var
                            && let VarConstraint::Is(NarrowedType::Union(r_arms)) = rc
                        {
                            let mut combined = l_arms.clone();
                            for arm in r_arms {
                                push_unique_arm(&mut combined, arm.clone());
                            }
                            merged_pos
                                .push((var.clone(), VarConstraint::Is(NarrowedType::Union(combined))));
                        }
                    }
                }
            }
            (merged_pos, ln)
        }
        ExprKind::Binary {
            left,
            op: op @ (BinaryOp::Equal | BinaryOp::NotEqual),
            right,
        } => {
            let var = if matches!(right.kind, ExprKind::Null) {
                unwrap_ident(left)
            } else if matches!(left.kind, ExprKind::Null) {
                unwrap_ident(right)
            } else {
                None
            };
            let Some(var) = var else {
                return (Vec::new(), Vec::new());
            };
            let null_ty = NarrowedType::null();
            if *op == BinaryOp::NotEqual {
                (
                    vec![(var.to_string(), VarConstraint::Not(null_ty.clone()))],
                    vec![(var.to_string(), VarConstraint::Is(null_ty))],
                )
            } else {
                (
                    vec![(var.to_string(), VarConstraint::Is(null_ty.clone()))],
                    vec![(var.to_string(), VarConstraint::Not(null_ty))],
                )
            }
        }
        _ => (Vec::new(), Vec::new()),
    }
}

pub(crate) fn block_always_exits(block: &Block) -> bool {
    block.statements.iter().any(stmt_always_exits)
}

fn stmt_always_exits(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => true,
        Stmt::Expr(expr) => expr_always_exits(expr),
        _ => false,
    }
}

fn expr_always_exits(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call { callee, .. } => matches!(
            &callee.kind,
            ExprKind::Ident(name) if matches!(name.as_str(), "panic" | "unreachable" | "todo" | "exit")
        ),
        ExprKind::If {
            then_block,
            else_block: Some(else_block),
            ..
        } => block_always_exits(then_block) && block_always_exits(else_block),
        ExprKind::When { arms, .. } => {
            !arms.is_empty() && arms.iter().all(|arm| block_always_exits(&arm.body))
        }
        ExprKind::Block(block) => block_always_exits(block),
        _ => false,
    }
}

fn invalidate_assigned_vars_in_block(block: &Block, env: &mut VarEnv) {
    for stmt in &block.statements {
        invalidate_assigned_vars_in_stmt(stmt, env);
    }
}

fn invalidate_assigned_vars_in_stmt(stmt: &Stmt, env: &mut VarEnv) {
    if let Stmt::Assign { target, .. } = stmt
        && let Some(var) = unwrap_ident(target)
        && let Some(entry) = env.get_mut(var)
    {
        entry.narrowed = None;
    }
    stmt.visit_blocks(|block, _| invalidate_assigned_vars_in_block(block, env));
}

fn infer_expr_base_type(
    expr: &Expr,
    source: &str,
    aliases: &AliasMap<'_>,
    fn_returns: &FnReturnMap<'_>,
    env: &VarEnv,
    infer_call_return: &impl Fn(&str) -> Option<String>,
) -> Option<NarrowedType> {
    match &expr.kind {
        ExprKind::Ident(name) => env.get(name)?.effective().cloned(),
        ExprKind::Integer(_) => Some(NarrowedType::named("Int")),
        ExprKind::Number { .. } => Some(NarrowedType::named("Float")),
        ExprKind::Bool(_) => Some(NarrowedType::named("Bool")),
        ExprKind::String { .. } => Some(NarrowedType::named("String")),
        ExprKind::Duration(_) => Some(NarrowedType::named("Duration")),
        ExprKind::TypedStructLiteral { type_name, .. } => Some(NarrowedType::named(type_name)),
        ExprKind::Cast { ty, mode, .. } => match mode {
            CastMode::Is | CastMode::IsNot => Some(NarrowedType::named("Bool")),
            CastMode::Static | CastMode::Forced => {
                Some(narrow_type_from_ast(ty, source, aliases, 0))
            }
            CastMode::Optional => {
                let mut arms = Vec::new();
                if let NarrowedType::Union(inner) = narrow_type_from_ast(ty, source, aliases, 0) {
                    for arm in inner {
                        push_unique_arm(&mut arms, arm);
                    }
                    push_unique_arm(
                        &mut arms,
                        NarrowedArm {
                            head: None,
                            display: "null".to_string(),
                            canonical: "null".to_string(),
                        },
                    );
                    Some(NarrowedType::Union(arms))
                } else {
                    None
                }
            }
        },
        ExprKind::Call { callee, .. } => {
            if let ExprKind::Ident(fn_name) = &callee.kind {
                if let Some(ret_ty) = fn_returns.get(fn_name) {
                    return Some(narrow_type_from_ast(ret_ty, source, aliases, 0));
                }
                if let Some(ret_str) = infer_call_return(fn_name) {
                    return parse_simple_type_str(&ret_str, aliases, source);
                }
            }
            None
        }
        ExprKind::If {
            condition,
            then_block,
            else_block: Some(else_block),
        } => {
            let (pos_ref, neg_ref) = condition_refinements(condition, source, aliases);
            let mut arms = Vec::new();
            for (block, refs) in [(then_block, &pos_ref), (else_block, &neg_ref)] {
                if block_always_exits(block) {
                    continue;
                }
                let mut branch_env = env.clone();
                apply_refinements(&mut branch_env, refs);
                if let Some(tail) = block.tail_expression() {
                    if matches!(tail.kind, ExprKind::Null) {
                        push_unique_arm(
                            &mut arms,
                            NarrowedArm {
                                head: None,
                                display: "null".to_string(),
                                canonical: "null".to_string(),
                            },
                        );
                    } else if let Some(NarrowedType::Union(sub)) = infer_expr_base_type(
                        tail,
                        source,
                        aliases,
                        fn_returns,
                        &branch_env,
                        infer_call_return,
                    ) {
                        for arm in sub {
                            push_unique_arm(&mut arms, arm);
                        }
                    } else {
                        return None;
                    }
                }
            }
            (!arms.is_empty()).then_some(NarrowedType::Union(arms))
        }
        _ => None,
    }
}

struct ScopeTables<'a> {
    source: &'a str,
    aliases: AliasMap<'a>,
    fn_returns: FnReturnMap<'a>,
    infer_call_return: &'a dyn Fn(&str) -> Option<String>,
}

fn collect_scope_decls<'a>(stmts: &'a [Stmt], tables: &mut ScopeTables<'a>, env: &mut VarEnv) {
    for stmt in stmts {
        match stmt {
            Stmt::TypeAlias { name, ty, .. } => {
                tables.aliases.insert(name.clone(), ty);
            }
            Stmt::Function {
                name,
                return_type: Some(ret),
                ..
            } => {
                tables.fn_returns.insert(name.clone(), ret);
            }
            Stmt::Global {
                mutable,
                name,
                type_annotation,
                value,
                ..
            } => {
                let base = type_annotation
                    .as_ref()
                    .map(|ty| narrow_type_from_ast(ty, tables.source, &tables.aliases, 0))
                    .or_else(|| {
                        value.as_ref().and_then(|v| {
                            infer_expr_base_type(
                                v,
                                tables.source,
                                &tables.aliases,
                                &tables.fn_returns,
                                env,
                                &tables.infer_call_return,
                            )
                        })
                    });
                let base_display = type_annotation
                    .as_ref()
                    .map(|ty| format_span_compact(tables.source, ty.span.start, ty.span.end))
                    .or_else(|| base.as_ref().map(NarrowedType::display));
                env.insert(
                    name.clone(),
                    VarEntry {
                        base,
                        base_display,
                        narrowed: None,
                        mutable: *mutable,
                        is_global_var: *mutable,
                        is_parameter: false,
                    },
                );
            }
            _ => {}
        }
    }
}

/// Computes all variables whose types are actively smart-cast narrowed at `cursor`.
pub(crate) fn smart_casts_at(
    stmts: &[Stmt],
    source: &str,
    cursor: usize,
    infer_call_return: &impl Fn(&str) -> Option<String>,
) -> BTreeMap<String, SmartCastInfo> {
    let mut tables = ScopeTables {
        source,
        aliases: BTreeMap::new(),
        fn_returns: BTreeMap::new(),
        infer_call_return,
    };
    let mut env = VarEnv::new();
    walk_stmts(stmts, cursor, &mut tables, &mut env);

    let mut out = BTreeMap::new();
    for (name, entry) in env {
        let Some(narrowed) = &entry.narrowed else {
            continue;
        };
        if entry.base.as_ref() == Some(narrowed) {
            continue;
        }
        out.insert(
            name,
            SmartCastInfo {
                head: narrowed.head(),
                display: narrowed.display(),
                original_display: entry.base_display,
                mutable: entry.mutable,
                is_parameter: entry.is_parameter,
            },
        );
    }
    out
}

fn enter_callable_scope<'a>(
    parameters: &'a [FunctionParameter],
    tables: &ScopeTables<'a>,
    outer: &VarEnv,
) -> VarEnv {
    let mut inner = outer.clone();
    for entry in inner.values_mut() {
        if entry.mutable {
            entry.narrowed = None;
        }
    }
    for param in parameters {
        let base = param
            .ty
            .as_ref()
            .map(|ty| narrow_type_from_ast(ty, tables.source, &tables.aliases, 0));
        let base_display = param
            .ty
            .as_ref()
            .map(|ty| format_span_compact(tables.source, ty.span.start, ty.span.end));
        inner.insert(
            param.name.clone(),
            VarEntry {
                base,
                base_display,
                narrowed: None,
                mutable: false,
                is_global_var: false,
                is_parameter: true,
            },
        );
    }
    inner
}

fn walk_stmts<'a>(
    stmts: &'a [Stmt],
    cursor: usize,
    tables: &mut ScopeTables<'a>,
    env: &mut VarEnv,
) {
    collect_scope_decls(stmts, tables, env);

    for stmt in stmts {
        let span = statement_span(stmt);
        let start = stmt_effective_start(stmt);
        if cursor < start {
            break;
        }
        if start <= cursor && cursor <= span.end {
            match stmt {
                Stmt::Function {
                    context_parameters,
                    parameters,
                    body,
                    ..
                } => {
                    let mut fn_env = enter_callable_scope(context_parameters, tables, env);
                    for param in parameters {
                        let base = param
                            .ty
                            .as_ref()
                            .map(|ty| narrow_type_from_ast(ty, tables.source, &tables.aliases, 0));
                        let base_display = param
                            .ty
                            .as_ref()
                            .map(|ty| format_span_compact(tables.source, ty.span.start, ty.span.end));
                        fn_env.insert(
                            param.name.clone(),
                            VarEntry {
                                base,
                                base_display,
                                narrowed: None,
                                mutable: false,
                                is_global_var: false,
                                is_parameter: true,
                            },
                        );
                    }
                    let mut fn_tables = ScopeTables {
                        source: tables.source,
                        aliases: tables.aliases.clone(),
                        fn_returns: tables.fn_returns.clone(),
                        infer_call_return: tables.infer_call_return,
                    };
                    if body.span.start <= cursor && cursor <= body.span.end {
                        walk_stmts(&body.statements, cursor, &mut fn_tables, &mut fn_env);
                    }
                    *env = fn_env;
                }
                Stmt::Property { getter, setter, .. } => {
                    if getter.span.start <= cursor && cursor <= getter.span.end {
                        let mut prop_env = enter_callable_scope(&[], tables, env);
                        walk_stmts(&getter.statements, cursor, tables, &mut prop_env);
                        *env = prop_env;
                    } else if let Some((param_name, setter_body)) = setter
                        && setter_body.span.start <= cursor
                        && cursor <= setter_body.span.end
                    {
                        let mut prop_env = enter_callable_scope(&[], tables, env);
                        prop_env.insert(
                            param_name.clone(),
                            VarEntry {
                                base: None,
                                base_display: None,
                                narrowed: None,
                                mutable: false,
                                is_global_var: false,
                                is_parameter: true,
                            },
                        );
                        walk_stmts(&setter_body.statements, cursor, tables, &mut prop_env);
                        *env = prop_env;
                    }
                }
                Stmt::Extend { methods, .. } | Stmt::Protocol { methods, .. } => {
                    walk_stmts(methods, cursor, tables, env);
                }
                Stmt::While {
                    condition, body, ..
                } => {
                    if condition.span.start <= cursor && cursor <= condition.span.end {
                        walk_expr(condition, cursor, tables, env);
                    } else if body.span.start <= cursor && cursor <= body.span.end {
                        let (pos_ref, _) =
                            condition_refinements(condition, tables.source, &tables.aliases);
                        apply_refinements(env, &pos_ref);
                        walk_stmts(&body.statements, cursor, tables, env);
                    }
                }
                Stmt::Let {
                    mutable,
                    name,
                    type_annotation,
                    value,
                    ..
                } => {
                    if value.span.start <= cursor && cursor <= value.span.end {
                        walk_expr(value, cursor, tables, env);
                    } else if cursor == span.end {
                        record_let_binding(
                            *mutable,
                            name,
                            type_annotation.as_ref(),
                            value,
                            tables,
                            env,
                        );
                    }
                }
                Stmt::LetTuple {
                    pattern,
                    type_annotation,
                    value,
                    ..
                } => {
                    if value.span.start <= cursor && cursor <= value.span.end {
                        walk_expr(value, cursor, tables, env);
                    } else if cursor == span.end {
                        record_let_tuple_bindings(
                            pattern,
                            type_annotation.as_ref(),
                            value,
                            tables,
                            env,
                        );
                    }
                }
                Stmt::LetDestructure { value, .. }
                | Stmt::Return {
                    value: Some(value), ..
                }
                | Stmt::Global {
                    value: Some(value), ..
                } => {
                    if value.span.start <= cursor && cursor <= value.span.end {
                        walk_expr(value, cursor, tables, env);
                    }
                }
                Stmt::Assign { target, value, .. } => {
                    if value.span.start <= cursor && cursor <= value.span.end {
                        walk_expr(value, cursor, tables, env);
                    } else if target.span.start <= cursor && cursor <= target.span.end {
                        walk_expr(target, cursor, tables, env);
                    } else if cursor == span.end
                        && let Some(var) = unwrap_ident(target)
                        && let Some(entry) = env.get_mut(var)
                    {
                        entry.narrowed = None;
                    }
                }
                Stmt::Expr(expr) => {
                    walk_expr(expr, cursor, tables, env);
                }
                _ => {}
            }
            return;
        }

        // Statement completely precedes `cursor` (`span.end < cursor`).
        match stmt {
            Stmt::Let {
                mutable,
                name,
                type_annotation,
                value,
                ..
            } => {
                record_let_binding(
                    *mutable,
                    name,
                    type_annotation.as_ref(),
                    value,
                    tables,
                    env,
                );
            }
            Stmt::LetTuple {
                pattern,
                type_annotation,
                value,
                ..
            } => {
                record_let_tuple_bindings(
                    pattern,
                    type_annotation.as_ref(),
                    value,
                    tables,
                    env,
                );
            }
            Stmt::Assign { target, .. } => {
                if let Some(var) = unwrap_ident(target)
                    && let Some(entry) = env.get_mut(var)
                {
                    entry.narrowed = None;
                }
            }
            Stmt::Expr(expr) => {
                apply_post_expr_effects(expr, tables, env);
            }
            Stmt::While { body, .. } => {
                invalidate_assigned_vars_in_block(body, env);
            }
            _ => {}
        }
    }
}

fn record_let_tuple_bindings<'a>(
    pattern: &'a hiraku_script::ast::TuplePattern,
    type_annotation: Option<&'a TypeExpr>,
    value: &'a Expr,
    tables: &ScopeTables<'a>,
    env: &mut VarEnv,
) {
    let mut path = Vec::new();
    visit_tuple_pattern_bindings(
        pattern,
        type_annotation,
        Some(value),
        &mut path,
        &mut |name, mutable, ty, val, proj| {
            let direct_val = if proj.is_empty() { val } else { None };
            let base = ty
                .map(|t| narrow_type_from_ast(t, tables.source, &tables.aliases, 0))
                .or_else(|| {
                    direct_val.and_then(|v| {
                        infer_expr_base_type(
                            v,
                            tables.source,
                            &tables.aliases,
                            &tables.fn_returns,
                            env,
                            &tables.infer_call_return,
                        )
                    })
                });
            let base_display = ty
                .map(|t| format_span_compact(tables.source, t.span.start, t.span.end))
                .or_else(|| base.as_ref().map(NarrowedType::display));
            env.insert(
                name.to_string(),
                VarEntry {
                    base,
                    base_display,
                    narrowed: None,
                    mutable,
                    is_global_var: false,
                    is_parameter: false,
                },
            );
        },
    );
}

fn record_let_binding<'a>(
    mutable: bool,
    name: &str,
    type_annotation: Option<&'a TypeExpr>,
    value: &'a Expr,
    tables: &ScopeTables<'a>,
    env: &mut VarEnv,
) {
    let base = type_annotation
        .map(|ty| narrow_type_from_ast(ty, tables.source, &tables.aliases, 0))
        .or_else(|| {
            infer_expr_base_type(
                value,
                tables.source,
                &tables.aliases,
                &tables.fn_returns,
                env,
                &tables.infer_call_return,
            )
        });
    let base_display = type_annotation
        .map(|ty| format_span_compact(tables.source, ty.span.start, ty.span.end))
        .or_else(|| base.as_ref().map(NarrowedType::display));
    env.insert(
        name.to_string(),
        VarEntry {
            base,
            base_display,
            narrowed: None,
            mutable,
            is_global_var: false,
            is_parameter: false,
        },
    );
}

fn apply_post_expr_effects(expr: &Expr, tables: &ScopeTables<'_>, env: &mut VarEnv) {
    if let ExprKind::If {
        condition,
        then_block,
        else_block,
    } = &expr.kind
    {
        let (pos_ref, neg_ref) =
            condition_refinements(condition, tables.source, &tables.aliases);
        let then_exits = block_always_exits(then_block);
        let else_exits = else_block.as_ref().is_some_and(block_always_exits);
        if then_exits && !else_exits {
            if let Some(eb) = else_block {
                invalidate_assigned_vars_in_block(eb, env);
            }
            apply_refinements(env, &neg_ref);
        } else if else_exits && !then_exits {
            invalidate_assigned_vars_in_block(then_block, env);
            apply_refinements(env, &pos_ref);
        } else {
            invalidate_assigned_vars_in_block(then_block, env);
            if let Some(eb) = else_block {
                invalidate_assigned_vars_in_block(eb, env);
            }
        }
    }
}

fn walk_expr<'a>(
    expr: &'a Expr,
    cursor: usize,
    tables: &mut ScopeTables<'a>,
    env: &mut VarEnv,
) {
    if cursor < expr.span.start || cursor > expr.span.end {
        return;
    }
    match &expr.kind {
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            if condition.span.start <= cursor && cursor <= condition.span.end {
                walk_expr(condition, cursor, tables, env);
            } else if then_block.span.start <= cursor && cursor <= then_block.span.end {
                let (pos_ref, _) =
                    condition_refinements(condition, tables.source, &tables.aliases);
                let mut branch_env = env.clone();
                apply_refinements(&mut branch_env, &pos_ref);
                walk_stmts(&then_block.statements, cursor, tables, &mut branch_env);
                *env = branch_env;
            } else if let Some(else_block) = else_block
                && else_block.span.start <= cursor
                && cursor <= else_block.span.end
            {
                let (_, neg_ref) =
                    condition_refinements(condition, tables.source, &tables.aliases);
                let mut branch_env = env.clone();
                apply_refinements(&mut branch_env, &neg_ref);
                walk_stmts(&else_block.statements, cursor, tables, &mut branch_env);
                *env = branch_env;
            }
        }
        ExprKind::When { value, arms } => {
            if value.span.start <= cursor && cursor <= value.span.end {
                walk_expr(value, cursor, tables, env);
                return;
            }
            let subject_var = unwrap_ident(value).map(str::to_string);
            // If `subject_var` was unknown in `env` (e.g. untyped global/implicit), create a synthetic `Any` entry
            // so positive `is T ->` still narrows it!
            if let Some(ref var) = subject_var
                && !env.contains_key(var)
            {
                env.insert(
                    var.clone(),
                    VarEntry {
                        base: Some(NarrowedType::Any),
                        base_display: None,
                        narrowed: None,
                        mutable: false,
                        is_global_var: false,
                        is_parameter: false,
                    },
                );
            }
            let mut prior_exclusions: Refinements = Vec::new();
            for arm in arms {
                let in_body = arm.body.span.start <= cursor && cursor <= arm.body.span.end;
                match &arm.pattern {
                    WhenPattern::Is { ty } => {
                        let target = narrow_type_from_ast(ty, tables.source, &tables.aliases, 0);
                        if in_body {
                            let mut arm_env = env.clone();
                            apply_refinements(&mut arm_env, &prior_exclusions);
                            if let Some(ref var) = subject_var {
                                apply_refinements(
                                    &mut arm_env,
                                    &[(var.clone(), VarConstraint::Is(target))],
                                );
                            }
                            walk_stmts(&arm.body.statements, cursor, tables, &mut arm_env);
                            *env = arm_env;
                            return;
                        }
                        if let Some(ref var) = subject_var {
                            prior_exclusions.push((var.clone(), VarConstraint::Not(target)));
                        }
                    }
                    WhenPattern::Null => {
                        let null_ty = NarrowedType::null();
                        if in_body {
                            let mut arm_env = env.clone();
                            if let Some(ref var) = subject_var {
                                apply_refinements(
                                    &mut arm_env,
                                    &[(var.clone(), VarConstraint::Is(null_ty))],
                                );
                            }
                            walk_stmts(&arm.body.statements, cursor, tables, &mut arm_env);
                            *env = arm_env;
                            return;
                        }
                        if let Some(ref var) = subject_var {
                            prior_exclusions.push((var.clone(), VarConstraint::Not(null_ty)));
                        }
                    }
                    WhenPattern::Else => {
                        if in_body {
                            let mut arm_env = env.clone();
                            apply_refinements(&mut arm_env, &prior_exclusions);
                            walk_stmts(&arm.body.statements, cursor, tables, &mut arm_env);
                            *env = arm_env;
                            return;
                        }
                    }
                    WhenPattern::Variant { name, .. } => {
                        if in_body {
                            let mut arm_env = env.clone();
                            apply_refinements(&mut arm_env, &prior_exclusions);
                            walk_stmts(&arm.body.statements, cursor, tables, &mut arm_env);
                            *env = arm_env;
                            return;
                        }
                        if name == "none"
                            && let Some(ref var) = subject_var
                        {
                            prior_exclusions
                                .push((var.clone(), VarConstraint::Not(NarrowedType::null())));
                        }
                    }
                }
            }
        }
        ExprKind::Binary { left, op, right } => {
            if left.span.start <= cursor && cursor <= left.span.end {
                walk_expr(left, cursor, tables, env);
            } else if right.span.start <= cursor && cursor <= right.span.end {
                match op {
                    BinaryOp::And => {
                        let (pos_ref, _) =
                            condition_refinements(left, tables.source, &tables.aliases);
                        let mut rhs_env = env.clone();
                        apply_refinements(&mut rhs_env, &pos_ref);
                        walk_expr(right, cursor, tables, &mut rhs_env);
                        *env = rhs_env;
                    }
                    BinaryOp::Or => {
                        let (_, neg_ref) =
                            condition_refinements(left, tables.source, &tables.aliases);
                        let mut rhs_env = env.clone();
                        apply_refinements(&mut rhs_env, &neg_ref);
                        walk_expr(right, cursor, tables, &mut rhs_env);
                        *env = rhs_env;
                    }
                    _ => walk_expr(right, cursor, tables, env),
                }
            }
        }
        ExprKind::Lambda { parameters, body } => {
            if body.span.start <= cursor && cursor <= body.span.end {
                let mut lambda_env = enter_callable_scope(parameters, tables, env);
                walk_stmts(&body.statements, cursor, tables, &mut lambda_env);
                *env = lambda_env;
            }
        }
        ExprKind::Block(block) => {
            let mut block_env = env.clone();
            walk_stmts(&block.statements, cursor, tables, &mut block_env);
            *env = block_env;
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            if callee.span.start <= cursor && cursor <= callee.span.end {
                walk_expr(callee, cursor, tables, env);
            } else if let Some(arg) = arguments
                .iter()
                .find(|a| a.value.span.start <= cursor && cursor <= a.value.span.end)
            {
                walk_expr(&arg.value, cursor, tables, env);
            } else if let Some(block) = trailing_block
                && block.span.start <= cursor
                && cursor <= block.span.end
            {
                let mut block_env = enter_callable_scope(&[], tables, env);
                walk_stmts(&block.statements, cursor, tables, &mut block_env);
                *env = block_env;
            }
        }
        _ => {
            expr.visit_operands(|operand| {
                if operand.span.start <= cursor && cursor <= operand.span.end {
                    walk_expr(operand, cursor, tables, env);
                }
            });
        }
    }
}
