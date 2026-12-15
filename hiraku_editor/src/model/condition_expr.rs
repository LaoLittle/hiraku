//! Visual Boolean Condition Tree & typed value expression helpers for Inspector forms.
//!
//! Parses real `hiraku_script::ast::Expr` into an editable 2-level visual condition tree
//! (`All`/`Any` combinator + atomic comparisons + optional 1-level nested groups) with lossless
//! serialization back to `.hks`, plus typed parsers for coordinates (`.pos`/`.rel`) and durations.

use hiraku_script::ast::{BinaryOp, Expr, ExprKind, Stmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionCombinator {
    All, // &&
    Any, // ||
}

impl ConditionCombinator {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All (AND)",
            Self::Any => "Any (OR)",
        }
    }

    pub fn op_str(self) -> &'static str {
        match self {
            Self::All => "&&",
            Self::Any => "||",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionOp {
    /// Standalone boolean expression (`flag` or `!flag`) — hides RHS in Inspector.
    Truthy,
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

impl ConditionOp {
    pub const ALL: [Self; 7] = [
        Self::Truthy,
        Self::Eq,
        Self::Ne,
        Self::Gt,
        Self::Ge,
        Self::Lt,
        Self::Le,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Truthy => "is true",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Truthy => "",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
        }
    }

    pub fn from_binary(op: BinaryOp) -> Option<Self> {
        match op {
            BinaryOp::Equal => Some(Self::Eq),
            BinaryOp::NotEqual => Some(Self::Ne),
            BinaryOp::Greater => Some(Self::Gt),
            BinaryOp::GreaterEqual => Some(Self::Ge),
            BinaryOp::Less => Some(Self::Lt),
            BinaryOp::LessEqual => Some(Self::Le),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionAtom {
    pub negated: bool,
    pub lhs: String,
    pub op: ConditionOp,
    pub rhs: String,
}

impl Default for ConditionAtom {
    fn default() -> Self {
        Self {
            negated: false,
            lhs: "flag".to_string(),
            op: ConditionOp::Truthy,
            rhs: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConditionNode {
    Atom(ConditionAtom),
    /// One level of parenthesized grouping (e.g. `(A && B)` inside `(...) || C`).
    Group {
        combinator: ConditionCombinator,
        atoms: Vec<ConditionAtom>,
    },
    /// Complex sub-expression preserved losslessly as an `fx` chip.
    Raw(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionTree {
    pub combinator: ConditionCombinator,
    pub items: Vec<ConditionNode>,
}

impl Default for ConditionTree {
    fn default() -> Self {
        Self {
            combinator: ConditionCombinator::All,
            items: vec![ConditionNode::Atom(ConditionAtom::default())],
        }
    }
}

fn slice_expr(wrapper: &str, expr: &Expr) -> String {
    wrapper
        .get(expr.span.start..expr.span.end)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn unwrap_parens(expr: &Expr) -> &Expr {
    expr
}

fn try_parse_atom(wrapper: &str, expr: &Expr) -> Option<ConditionAtom> {
    let expr = unwrap_parens(expr);
    if let ExprKind::Not(operand) = &expr.kind {
        let inner = unwrap_parens(operand);
        // Only simplify `!x` when inner is not itself a compound `&&`/`||`
        if matches!(
            &inner.kind,
            ExprKind::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                ..
            }
        ) {
            return None;
        }
        if let ExprKind::Binary { op, left, right } = &inner.kind
            && let Some(cop) = ConditionOp::from_binary(*op)
        {
            return Some(ConditionAtom {
                negated: true,
                lhs: slice_expr(wrapper, left),
                op: cop,
                rhs: slice_expr(wrapper, right),
            });
        }
        return Some(ConditionAtom {
            negated: true,
            lhs: slice_expr(wrapper, inner),
            op: ConditionOp::Truthy,
            rhs: String::new(),
        });
    }

    if let ExprKind::Binary { op, left, right } = &expr.kind {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            return None;
        }
        if let Some(cop) = ConditionOp::from_binary(*op) {
            // Normalize `flag == true` / `flag == false` into crisp Truthy form
            let rhs_str = slice_expr(wrapper, right);
            if cop == ConditionOp::Eq && rhs_str == "true" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Eq && rhs_str == "false" {
                return Some(ConditionAtom {
                    negated: true,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            return Some(ConditionAtom {
                negated: false,
                lhs: slice_expr(wrapper, left),
                op: cop,
                rhs: rhs_str,
            });
        }
    }

    // Simple identifier, member access, literal, function call, or null-coalescing (`profile.read<Bool>("k") ?: false`)
    if matches!(
        &expr.kind,
        ExprKind::Ident(_)
            | ExprKind::Member { .. }
            | ExprKind::Call { .. }
            | ExprKind::Bool(_)
            | ExprKind::ModuleRef { .. }
            | ExprKind::Elvis { .. }
    ) {
        return Some(ConditionAtom {
            negated: false,
            lhs: slice_expr(wrapper, expr),
            op: ConditionOp::Truthy,
            rhs: String::new(),
        });
    }

    None
}

fn flatten_logical<'a>(expr: &'a Expr, op: BinaryOp, out: &mut Vec<&'a Expr>) {
    let expr = unwrap_parens(expr);
    if let ExprKind::Binary {
        op: inner_op,
        left,
        right,
    } = &expr.kind
        && *inner_op == op
    {
        flatten_logical(left, op, out);
        flatten_logical(right, op, out);
        return;
    }
    out.push(expr);
}

/// Parses an `.hks` boolean expression into a 2-level visual [`ConditionTree`].
/// Returns `None` if the expression fails to parse cleanly as an `.hks` expression.
pub fn parse_condition_tree(expr_src: &str) -> Option<ConditionTree> {
    let trimmed = expr_src.trim();
    if trimmed.is_empty() {
        return Some(ConditionTree::default());
    }
    let wrapper = format!("if {trimmed} {{}}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let Stmt::If { condition, .. } = program.statements.first()? else {
        return None;
    };
    let root = unwrap_parens(condition);
    let (combinator, bin_op) = match &root.kind {
        ExprKind::Binary {
            op: BinaryOp::Or, ..
        } => (ConditionCombinator::Any, BinaryOp::Or),
        ExprKind::Binary {
            op: BinaryOp::And, ..
        } => (ConditionCombinator::All, BinaryOp::And),
        _ => {
            let item = try_parse_atom(&wrapper, root)
                .map(ConditionNode::Atom)
                .unwrap_or_else(|| ConditionNode::Raw(trimmed.to_string()));
            return Some(ConditionTree {
                combinator: ConditionCombinator::All,
                items: vec![item],
            });
        }
    };

    let mut top_parts = Vec::new();
    flatten_logical(root, bin_op, &mut top_parts);

    let mut items = Vec::with_capacity(top_parts.len());
    for part in top_parts {
        let part = unwrap_parens(part);
        if let Some(atom) = try_parse_atom(&wrapper, part) {
            items.push(ConditionNode::Atom(atom));
            continue;
        }
        // Check 1-level nested opposite logical group (e.g. `(A && B)` inside `||`)
        if let ExprKind::Binary { op: sub_op, .. } = &part.kind
            && matches!(sub_op, BinaryOp::And | BinaryOp::Or)
        {
            let sub_comb = if *sub_op == BinaryOp::And {
                ConditionCombinator::All
            } else {
                ConditionCombinator::Any
            };
            let mut sub_parts = Vec::new();
            flatten_logical(part, *sub_op, &mut sub_parts);
            let parsed_atoms: Option<Vec<ConditionAtom>> = sub_parts
                .into_iter()
                .map(|sp| try_parse_atom(&wrapper, sp))
                .collect();
            if let Some(atoms) = parsed_atoms {
                items.push(ConditionNode::Group {
                    combinator: sub_comb,
                    atoms,
                });
                continue;
            }
        }
        items.push(ConditionNode::Raw(slice_expr(&wrapper, part)));
    }

    Some(ConditionTree { combinator, items })
}

fn serialize_atom(atom: &ConditionAtom, in_compound: bool) -> String {
    let lhs = if atom.lhs.trim().is_empty() {
        "flag"
    } else {
        atom.lhs.trim()
    };
    let lhs_has_elvis = lhs.contains("?:") && !(lhs.starts_with('(') && lhs.ends_with(')'));
    match atom.op {
        ConditionOp::Truthy => {
            if atom.negated {
                if lhs.contains(' ') {
                    format!("!({lhs})")
                } else {
                    format!("!{lhs}")
                }
            } else if in_compound && lhs_has_elvis {
                format!("({lhs})")
            } else {
                lhs.to_string()
            }
        }
        op => {
            let rhs = if atom.rhs.trim().is_empty() {
                "0"
            } else {
                atom.rhs.trim()
            };
            let lhs_fmt = if lhs_has_elvis {
                format!("({lhs})")
            } else {
                lhs.to_string()
            };
            let core = format!("{lhs_fmt} {} {rhs}", op.code());
            if atom.negated {
                format!("!({core})")
            } else {
                core
            }
        }
    }
}

/// Serializes a visual [`ConditionTree`] back into clean `.hks` boolean syntax.
pub fn serialize_condition_tree(tree: &ConditionTree) -> String {
    if tree.items.is_empty() {
        return "true".to_string();
    }
    let joiner = format!(" {} ", tree.combinator.op_str());
    let in_compound = tree.items.len() > 1;
    let parts: Vec<String> = tree
        .items
        .iter()
        .map(|node| match node {
            ConditionNode::Atom(atom) => serialize_atom(atom, in_compound),
            ConditionNode::Group { combinator, atoms } => {
                if atoms.is_empty() {
                    "true".to_string()
                } else {
                    let sub_join = format!(" {} ", combinator.op_str());
                    let sub_compound = atoms.len() > 1;
                    let inner = atoms
                        .iter()
                        .map(|a| serialize_atom(a, sub_compound))
                        .collect::<Vec<_>>()
                        .join(&sub_join);
                    if tree.items.len() > 1 && atoms.len() > 1 {
                        format!("({inner})")
                    } else {
                        inner
                    }
                }
            }
            ConditionNode::Raw(raw) => {
                let r = raw.trim();
                if r.is_empty() {
                    "true".to_string()
                } else if tree.items.len() > 1 && (r.contains("||") || r.contains("&&")) {
                    format!("({r})")
                } else {
                    r.to_string()
                }
            }
        })
        .collect();
    parts.join(&joiner)
}

/// Human-readable summary for Command List rows (`When flag is true`, `When score >= 3 and seen`).
pub fn humanize_condition(expr_src: &str) -> String {
    let Some(tree) = parse_condition_tree(expr_src) else {
        return expr_src.trim().to_string();
    };
    let joiner = match tree.combinator {
        ConditionCombinator::All => " and ",
        ConditionCombinator::Any => " or ",
    };
    let fmt_atom = |a: &ConditionAtom| match a.op {
        ConditionOp::Truthy => {
            if a.negated {
                format!("not {}", a.lhs)
            } else {
                a.lhs.clone()
            }
        }
        op => {
            let core = format!("{} {} {}", a.lhs, op.code(), a.rhs);
            if a.negated {
                format!("not ({core})")
            } else {
                core
            }
        }
    };
    tree.items
        .iter()
        .map(|item| match item {
            ConditionNode::Atom(a) => fmt_atom(a),
            ConditionNode::Group { combinator, atoms } => {
                let j = if *combinator == ConditionCombinator::All {
                    " and "
                } else {
                    " or "
                };
                let inner = atoms.iter().map(fmt_atom).collect::<Vec<_>>().join(j);
                format!("({inner})")
            }
            ConditionNode::Raw(r) => r.clone(),
        })
        .collect::<Vec<_>>()
        .join(joiner)
}

/// Source mode for any typed value input slot in the Inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueSourceMode {
    Literal,
    Variable,
    FunctionCall,
    Expression,
}

impl ValueSourceMode {
    pub const ALL: [Self; 4] = [
        Self::Literal,
        Self::Variable,
        Self::FunctionCall,
        Self::Expression,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Literal => "Val",
            Self::Variable => "Var",
            Self::FunctionCall => "Fn",
            Self::Expression => "fx",
        }
    }
}

/// Classifies an argument expression into Literal / Variable / FunctionCall / Expression.
pub fn classify_value_expr(expr_src: &str) -> ValueSourceMode {
    let t = expr_src.trim();
    if t.is_empty() {
        return ValueSourceMode::Literal;
    }
    let wrapper = format!("let _v = {t}\n");
    let Ok(program) = hiraku_script::parse_program(&wrapper) else {
        return ValueSourceMode::Expression;
    };
    let Some(Stmt::Let { value, .. }) = program.statements.first() else {
        return ValueSourceMode::Expression;
    };
    match &unwrap_parens(value).kind {
        ExprKind::String { .. }
        | ExprKind::Integer(_)
        | ExprKind::Number { .. }
        | ExprKind::Bool(_)
        | ExprKind::Duration(_)
        | ExprKind::Null
        | ExprKind::Symbol(_)
        | ExprKind::ModuleRef { .. }
        | ExprKind::ModuleValue(_) => ValueSourceMode::Literal,
        ExprKind::UnaryMinus(operand)
            if matches!(
                unwrap_parens(operand).kind,
                ExprKind::Integer(_) | ExprKind::Number { .. } | ExprKind::Duration(_)
            ) =>
        {
            ValueSourceMode::Literal
        }
        ExprKind::Ident(_) => ValueSourceMode::Variable,
        ExprKind::Member { object, .. } => {
            if matches!(unwrap_parens(object).kind, ExprKind::ModuleRef { .. }) {
                ValueSourceMode::Literal
            } else {
                ValueSourceMode::Variable
            }
        }
        ExprKind::Call { callee, .. } => {
            if matches!(unwrap_parens(callee).kind, ExprKind::Symbol(_)) {
                ValueSourceMode::Literal
            } else {
                ValueSourceMode::FunctionCall
            }
        }
        _ => ValueSourceMode::Expression,
    }
}

/// Parses a direct function call expression (`foo(a, b)` or `@mod.foo(a, b)`) into `(callee, args)`.
pub fn parse_inline_call_expr(expr_src: &str) -> Option<(String, Vec<String>)> {
    let t = expr_src.trim();
    let wrapper = format!("let _v = {t}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let Stmt::Let { value, .. } = program.statements.first()? else {
        return None;
    };
    let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &unwrap_parens(value).kind
    else {
        return None;
    };
    let name = slice_expr(&wrapper, callee);
    if name.is_empty() || name.starts_with('.') {
        return None;
    }
    let args = arguments
        .iter()
        .map(|a| slice_expr(&wrapper, &a.value))
        .collect();
    Some((name, args))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointKind {
    Pos,
    Rel,
}

impl PointKind {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Pos => ".pos",
            Self::Rel => ".rel",
        }
    }
}

/// Parses `.pos(x, y)` or `.rel(x, y)` into `(PointKind, x_str, y_str)`.
pub fn parse_point_expr(expr_src: &str) -> Option<(PointKind, String, String)> {
    let t = expr_src.trim();
    let (kind, rest) = if let Some(r) = t.strip_prefix(".pos(") {
        (PointKind::Pos, r)
    } else if let Some(r) = t.strip_prefix(".rel(") {
        (PointKind::Rel, r)
    } else {
        return None;
    };
    let inner = rest.strip_suffix(')')?;
    let mut parts = inner.split(',');
    let x = parts.next()?.trim().to_string();
    let y = parts.next()?.trim().to_string();
    if parts.next().is_some() {
        return None;
    }
    Some((kind, x, y))
}

pub fn format_point_expr(kind: PointKind, x: &str, y: &str) -> String {
    let xs = if x.trim().is_empty() { "0" } else { x.trim() };
    let ys = if y.trim().is_empty() { "0" } else { y.trim() };
    format!("{}({xs}, {ys})", kind.prefix())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurationUnit {
    Ms,
    Sec,
}

impl DurationUnit {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Ms => "ms",
            Self::Sec => "s",
        }
    }
}

/// Parses `500ms` or `1.5s` into `(numeric_str, DurationUnit)`.
pub fn parse_duration_expr(expr_src: &str) -> Option<(String, DurationUnit)> {
    let t = expr_src.trim();
    if let Some(num) = t.strip_suffix("ms") {
        let n = num.trim();
        if !n.is_empty() && n.parse::<f64>().is_ok() {
            return Some((n.to_string(), DurationUnit::Ms));
        }
    } else if let Some(num) = t.strip_suffix('s') {
        let n = num.trim();
        if !n.is_empty() && n.parse::<f64>().is_ok() {
            return Some((n.to_string(), DurationUnit::Sec));
        }
    }
    None
}

pub fn format_duration_expr(num: &str, unit: DurationUnit) -> String {
    let n = if num.trim().is_empty() { "0" } else { num.trim() };
    format!("{n}{}", unit.suffix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condition_tree_roundtrips_atoms_groups_and_negations() {
        let tree = parse_condition_tree("(seen && score >= 3) || !locked").expect("parse");
        assert_eq!(tree.combinator, ConditionCombinator::Any);
        assert_eq!(tree.items.len(), 2);
        assert!(matches!(
            &tree.items[0],
            ConditionNode::Group {
                combinator: ConditionCombinator::All,
                atoms
            } if atoms.len() == 2 && atoms[0].lhs == "seen" && atoms[1].op == ConditionOp::Ge
        ));
        assert!(matches!(
            &tree.items[1],
            ConditionNode::Atom(a) if a.negated && a.lhs == "locked" && a.op == ConditionOp::Truthy
        ));
        assert_eq!(
            serialize_condition_tree(&tree),
            "(seen && score >= 3) || !locked"
        );
    }

    #[test]
    fn normalizes_bool_equality_and_classifies_value_sources() {
        let tree = parse_condition_tree("flag == false && hasKey(\"a\")").expect("parse");
        assert_eq!(serialize_condition_tree(&tree), "!flag && hasKey(\"a\")");
        assert_eq!(classify_value_expr("\"hello\""), ValueSourceMode::Literal);
        assert_eq!(classify_value_expr("500ms"), ValueSourceMode::Literal);
        assert_eq!(classify_value_expr(".center"), ValueSourceMode::Literal);
        assert_eq!(classify_value_expr("score"), ValueSourceMode::Variable);
        assert_eq!(
            classify_value_expr("hasFlag(\"a\")"),
            ValueSourceMode::FunctionCall
        );
        assert_eq!(
            classify_value_expr("a + b * 2"),
            ValueSourceMode::Expression
        );
        assert_eq!(
            parse_inline_call_expr("clamp(score, 0, 10)"),
            Some(("clamp".into(), vec!["score".into(), "0".into(), "10".into()]))
        );
        assert_eq!(
            parse_point_expr(".pos(502, -585)"),
            Some((PointKind::Pos, "502".into(), "-585".into()))
        );
        assert_eq!(
            parse_duration_expr("250ms"),
            Some(("250".into(), DurationUnit::Ms))
        );
    }

    #[test]
    fn condition_tree_roundtrips_profile_read_elvis_and_module_globals() {
        let tree = parse_condition_tree(
            "route.trust >= 2 && (profile.read<Bool>(\"end_true\") ?: false)",
        )
        .expect("parse profile elvis condition");
        assert_eq!(tree.combinator, ConditionCombinator::All);
        assert_eq!(tree.items.len(), 2);
        assert!(matches!(
            &tree.items[0],
            ConditionNode::Atom(a) if a.lhs == "route.trust" && a.op == ConditionOp::Ge && a.rhs == "2"
        ));
        assert!(matches!(
            &tree.items[1],
            ConditionNode::Atom(a) if !a.negated && a.lhs == "profile.read<Bool>(\"end_true\") ?: false" && a.op == ConditionOp::Truthy
        ));
        assert_eq!(
            serialize_condition_tree(&tree),
            "route.trust >= 2 && (profile.read<Bool>(\"end_true\") ?: false)"
        );

        let neg = parse_condition_tree("!(profile.read<Bool>(\"cleared\") ?: false)")
            .expect("parse negated elvis");
        assert!(matches!(
            &neg.items[0],
            ConditionNode::Atom(a) if a.negated && a.lhs == "profile.read<Bool>(\"cleared\") ?: false"
        ));
        assert_eq!(
            serialize_condition_tree(&neg),
            "!(profile.read<Bool>(\"cleared\") ?: false)"
        );
    }
}
