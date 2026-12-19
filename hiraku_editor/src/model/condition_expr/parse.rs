use hiraku_script::ast::{BinaryOp, Expr, ExprKind, Stmt};

use super::tree::{
    ConditionAtom, ConditionCombinator, ConditionNode, ConditionOp, ConditionTree, DurationUnit,
    PointKind, ValueSourceMode,
};

/// Strips redundant matching outer parentheses `( ... )` while respecting string literals
/// and nested parentheses (so `(a) && (b)` is preserved untouched, while `(true)` becomes `true`).
pub(super) fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
            return trimmed;
        }
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escaped = false;
        let mut wraps_entire = true;
        for (i, &b) in bytes.iter().enumerate() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < bytes.len() {
                        wraps_entire = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_entire && depth == 0 {
            s = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

fn slice_expr(wrapper: &str, expr: &Expr) -> String {
    let raw = wrapper
        .get(expr.span.start..expr.span.end)
        .unwrap_or("")
        .trim();
    strip_outer_parens(raw).to_string()
}

fn unwrap_parens(expr: &Expr) -> &Expr {
    expr
}

fn try_parse_atom(wrapper: &str, expr: &Expr) -> Option<ConditionAtom> {
    let expr = unwrap_parens(expr);
    if let ExprKind::Not(operand) = &expr.kind {
        let inner = unwrap_parens(operand);
        if matches!(
            &inner.kind,
            ExprKind::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                ..
            }
        ) {
            return None;
        }
        if let ExprKind::Not(double_inner) = &inner.kind {
            if let Some(atom) = try_parse_atom(wrapper, double_inner) {
                return Some(atom);
            }
        }
        if let ExprKind::Binary { op, left, right } = &inner.kind
            && let Some(cop) = ConditionOp::from_binary(*op)
        {
            let rhs_str = slice_expr(wrapper, right);
            if cop == ConditionOp::Eq && rhs_str == "true" {
                return Some(ConditionAtom {
                    negated: true,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Eq && rhs_str == "false" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if rhs_str == "null" && matches!(cop, ConditionOp::Eq | ConditionOp::Ne) {
                return Some(ConditionAtom {
                    negated: true,
                    lhs: slice_expr(wrapper, left),
                    op: if cop == ConditionOp::Eq {
                        ConditionOp::IsNull
                    } else {
                        ConditionOp::IsNotNull
                    },
                    rhs: String::new(),
                });
            }
            return Some(ConditionAtom {
                negated: true,
                lhs: slice_expr(wrapper, left),
                op: cop,
                rhs: rhs_str,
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
            if cop == ConditionOp::Eq && rhs_str == "null" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::IsNull,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Ne && rhs_str == "null" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::IsNotNull,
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

fn parse_condition_node(wrapper: &str, expr: &Expr) -> ConditionNode {
    let expr = unwrap_parens(expr);
    // Negated logical group: `!(a && b)` or `!(a || b)`
    if let ExprKind::Not(operand) = &expr.kind {
        let inner = unwrap_parens(operand);
        if let ExprKind::Binary { op, .. } = &inner.kind
            && matches!(op, BinaryOp::And | BinaryOp::Or)
        {
            let combinator = if *op == BinaryOp::And {
                ConditionCombinator::All
            } else {
                ConditionCombinator::Any
            };
            let mut parts = Vec::new();
            flatten_logical(inner, *op, &mut parts);
            let children = parts
                .into_iter()
                .map(|p| parse_condition_node(wrapper, p))
                .collect();
            return ConditionNode::Group {
                combinator,
                negated: true,
                children,
            };
        }
    }

    if let ExprKind::Binary { op, .. } = &expr.kind
        && matches!(op, BinaryOp::And | BinaryOp::Or)
    {
        let combinator = if *op == BinaryOp::And {
            ConditionCombinator::All
        } else {
            ConditionCombinator::Any
        };
        let mut parts = Vec::new();
        flatten_logical(expr, *op, &mut parts);
        let children = parts
            .into_iter()
            .map(|p| parse_condition_node(wrapper, p))
            .collect();
        return ConditionNode::Group {
            combinator,
            negated: false,
            children,
        };
    }

    try_parse_atom(wrapper, expr)
        .map(ConditionNode::Atom)
        .unwrap_or_else(|| ConditionNode::Raw(slice_expr(wrapper, expr)))
}

/// Parses an `.hks` boolean expression into a recursive [`ConditionTree`].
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
    Some(ConditionTree {
        root: parse_condition_node(&wrapper, condition),
    })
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
