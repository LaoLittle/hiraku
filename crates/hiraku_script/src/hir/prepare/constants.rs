//! Constant expressions for extension `let` members. No host calls are evaluated.
use super::LoweringError;
use crate::{BinaryOp, Expr, ExprKind, NumberUnit};
use std::collections::BTreeMap;

type Constants = BTreeMap<String, Expr>;

pub(super) fn evaluate(expr: &Expr, constants: &Constants, work: &std::cell::Cell<usize>) -> Result<Expr, LoweringError> {
    // Constant references contain already evaluated trees. Prove the expanded
    // shape before the recursive evaluator clones any referenced value.
    let mut pending = vec![(expr, 1usize)];
    while let Some((value, depth)) = pending.pop() {
        if depth > crate::limits::MAX_SYNTAX_DEPTH || work.get() >= crate::limits::MAX_TYPE_WORK {
            return Err(LoweringError { message: "constant expansion budget exceeded".into(), span: expr.span });
        }
        work.set(work.get() + 1);
        let next = depth + 1;
        match &value.kind {
            ExprKind::Ident(name) => if let Some(value) = constants.get(name) { pending.push((value, depth)); },
            ExprKind::Tuple(values) | ExprKind::List(values) => pending.extend(values.iter().map(|value| (value, next))),
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => pending.extend(fields.iter().map(|field| (&field.value, next))),
            ExprKind::Not(value) | ExprKind::UnaryMinus(value) => pending.push((value, next)),
            ExprKind::Binary { left, right, .. } => { pending.push((left, next)); pending.push((right, next)); }
            ExprKind::String { value, .. } => {
                work.set(work.get().saturating_add(value.len()));
                if work.get() >= crate::limits::MAX_TYPE_WORK {
                    return Err(LoweringError { message: "constant expansion budget exceeded".into(), span: expr.span });
                }
            }
            _ => {}
        }
    }
    evaluate_scalar(expr, constants, true)
}

// Skipped logical operands still have to be well-typed constant expressions,
// but must not execute arithmetic (for example, division by zero).
fn evaluate_scalar(
    expr: &Expr,
    constants: &Constants,
    execute: bool,
) -> Result<Expr, LoweringError> {
    let fail = || {
        LoweringError { message: "extension let initializer must be a constant expression; use var with get() for runtime computation".into(), span: expr.span }
    };
    let kind = match &expr.kind {
        ExprKind::Unit
        | ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::Duration(_)
        | ExprKind::Integer(_) => expr.kind.clone(),
        ExprKind::Tuple(values) | ExprKind::List(values) => {
            let values = values
                .iter()
                .map(|value| evaluate_scalar(value, constants, execute))
                .collect::<Result<Vec<_>, _>>()?;
            if matches!(expr.kind, ExprKind::Tuple(_)) {
                ExprKind::Tuple(values)
            } else {
                ExprKind::List(values)
            }
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            let mut fields = fields.clone();
            for field in &mut fields {
                field.value = evaluate_scalar(&field.value, constants, execute)?;
            }
            match &expr.kind {
                ExprKind::TypedStructLiteral { type_name, .. } => ExprKind::TypedStructLiteral {
                    type_name: type_name.clone(),
                    fields,
                },
                _ => ExprKind::StructLiteral(fields),
            }
        }
        ExprKind::String { interpolations, .. } if interpolations.is_empty() => expr.kind.clone(),
        ExprKind::Ident(name) => constants.get(name).ok_or_else(fail)?.kind.clone(),
        ExprKind::Not(value) => match evaluate_scalar(value, constants, execute)?.kind {
            ExprKind::Bool(value) => ExprKind::Bool(!value),
            _ => return Err(fail()),
        },
        ExprKind::UnaryMinus(value) => match evaluate_scalar(value, constants, execute)?.kind {
            ExprKind::Duration(value) => {
                let nanos = value.checked_neg().and_then(|value| i64::try_from(value).ok()).ok_or_else(fail)?;
                ExprKind::Duration(i128::from(nanos))
            }
            ExprKind::Integer(value) if value <= 1u64 << 63 => {
                ExprKind::UnaryMinus(Box::new(Expr {
                    kind: ExprKind::Integer(value),
                    span: expr.span,
                }))
            }
            ExprKind::Number { value, unit } => ExprKind::Number {
                value: -value,
                unit,
            },
            _ => return Err(fail()),
        },
        ExprKind::Binary { left, op, right } => {
            let left = evaluate_scalar(left, constants, execute)?.kind;
            let skipped = matches!(
                (&left, op),
                (ExprKind::Bool(false), BinaryOp::And) | (ExprKind::Bool(true), BinaryOp::Or)
            );
            let right = evaluate_scalar(right, constants, execute && !skipped)?.kind;
            let integer = |kind: &ExprKind| match kind {
                ExprKind::Integer(n) => Some(i128::from(*n)),
                ExprKind::UnaryMinus(value) => match value.kind {
                    ExprKind::Integer(n) => Some(-i128::from(n)),
                    _ => None,
                },
                _ => None,
            };
            if matches!(left, ExprKind::Duration(_)) || matches!(right, ExprKind::Duration(_)) {
                let duration = |kind: &ExprKind| match kind {
                    ExprKind::Duration(nanos) => i64::try_from(*nanos).ok().map(crate::ScriptDuration::from_nanos),
                    _ => None,
                };
                let scale = |value: crate::ScriptDuration, scalar: &ExprKind, divide: bool| {
                    if let Some(scalar) = integer(scalar) {
                        if scalar < 0 {
                            let scalar = i64::try_from(scalar).map_err(|_| fail())?;
                            if !execute { return Ok(crate::ScriptDuration::ZERO); }
                            if divide { value.checked_div_i64(scalar) } else { value.checked_mul_i64(scalar) }.map_err(|_| fail())
                        } else {
                            let scalar = u64::try_from(scalar).map_err(|_| fail())?;
                            if !execute { return Ok(crate::ScriptDuration::ZERO); }
                            if divide { value.checked_div_u64(scalar) } else { value.checked_mul_u64(scalar) }.map_err(|_| fail())
                        }
                    } else if let ExprKind::Number { value: scalar, unit: NumberUnit::Scalar } = scalar {
                        if !execute { return Ok(crate::ScriptDuration::ZERO); }
                        if divide { value.checked_div_f64(*scalar) } else { value.checked_mul_f64(*scalar) }.map_err(|_| fail())
                    } else {
                        Err(fail())
                    }
                };
                let result = match (duration(&left), duration(&right)) {
                    (Some(a), Some(b)) => match op {
                        BinaryOp::Add | BinaryOp::Subtract => {
                            let value = if !execute { crate::ScriptDuration::ZERO }
                                else if *op == BinaryOp::Add { a.checked_add(b).map_err(|_| fail())? }
                                else { a.checked_sub(b).map_err(|_| fail())? };
                            ExprKind::Duration(i128::from(value.as_nanos()))
                        }
                        BinaryOp::Divide => {
                            if execute && b.as_nanos() == 0 { return Err(fail()); }
                            ExprKind::Number { value: if execute { a.as_nanos() as f64 / b.as_nanos() as f64 } else { 0.0 }, unit: NumberUnit::Scalar }
                        }
                        BinaryOp::Equal => ExprKind::Bool(a == b),
                        BinaryOp::NotEqual => ExprKind::Bool(a != b),
                        BinaryOp::Less => ExprKind::Bool(a < b),
                        BinaryOp::LessEqual => ExprKind::Bool(a <= b),
                        BinaryOp::Greater => ExprKind::Bool(a > b),
                        BinaryOp::GreaterEqual => ExprKind::Bool(a >= b),
                        _ => return Err(fail()),
                    },
                    (Some(value), None) if matches!(op, BinaryOp::Multiply | BinaryOp::Divide) => {
                        if matches!(right, ExprKind::Duration(_)) { return Err(fail()); }
                        ExprKind::Duration(i128::from(scale(value, &right, *op == BinaryOp::Divide)?.as_nanos()))
                    }
                    (None, Some(value)) if *op == BinaryOp::Multiply => {
                        if matches!(left, ExprKind::Duration(_)) { return Err(fail()); }
                        ExprKind::Duration(i128::from(scale(value, &left, false)?.as_nanos()))
                    }
                    _ => return Err(fail()),
                };
                return Ok(Expr { kind: result, span: expr.span });
            }
            if let (Some(a), Some(b)) = (integer(&left), integer(&right)) {
                let boolean = match op {
                    BinaryOp::Equal => Some(a == b),
                    BinaryOp::NotEqual => Some(a != b),
                    BinaryOp::Less => Some(a < b),
                    BinaryOp::LessEqual => Some(a <= b),
                    BinaryOp::Greater => Some(a > b),
                    BinaryOp::GreaterEqual => Some(a >= b),
                    _ => None,
                };
                let kind = if let Some(value) = boolean {
                    ExprKind::Bool(value)
                } else {
                    let n = if !execute {
                        0
                    } else {
                        match op {
                            BinaryOp::Add => a.checked_add(b),
                            BinaryOp::Subtract => a.checked_sub(b),
                            BinaryOp::Multiply => a.checked_mul(b),
                            BinaryOp::Divide => a.checked_div(b),
                            BinaryOp::Remainder => a.checked_rem(b),
                            _ => None,
                        }
                        .ok_or_else(fail)?
                    };
                    if n < i64::MIN as i128 || n > u64::MAX as i128 {
                        return Err(fail());
                    }
                    if n < 0 {
                        ExprKind::UnaryMinus(Box::new(Expr {
                            kind: ExprKind::Integer((-n) as u64),
                            span: expr.span,
                        }))
                    } else {
                        ExprKind::Integer(n as u64)
                    }
                };
                return Ok(Expr {
                    kind,
                    span: expr.span,
                });
            }
            match (left, right) {
                (ExprKind::Bool(a), ExprKind::Bool(b)) => ExprKind::Bool(match op {
                    BinaryOp::And => a && b,
                    BinaryOp::Or => a || b,
                    BinaryOp::Equal => a == b,
                    BinaryOp::NotEqual => a != b,
                    _ => return Err(fail()),
                }),
                (
                    ExprKind::Number {
                        value: a,
                        unit: NumberUnit::Scalar,
                    },
                    ExprKind::Number {
                        value: b,
                        unit: NumberUnit::Scalar,
                    },
                ) => {
                    let value = match op {
                        BinaryOp::Add
                        | BinaryOp::Subtract
                        | BinaryOp::Multiply
                        | BinaryOp::Divide
                        | BinaryOp::Remainder
                            if !execute =>
                        {
                            0.0
                        }
                        BinaryOp::Add => a + b,
                        BinaryOp::Subtract => a - b,
                        BinaryOp::Multiply => a * b,
                        BinaryOp::Divide if b != 0.0 => a / b,
                        BinaryOp::Remainder if b != 0.0 => a % b,
                        BinaryOp::Equal
                        | BinaryOp::NotEqual
                        | BinaryOp::Less
                        | BinaryOp::LessEqual
                        | BinaryOp::Greater
                        | BinaryOp::GreaterEqual => {
                            return Ok(Expr {
                                kind: ExprKind::Bool(match op {
                                    BinaryOp::Equal => a == b,
                                    BinaryOp::NotEqual => a != b,
                                    BinaryOp::Less => a < b,
                                    BinaryOp::LessEqual => a <= b,
                                    BinaryOp::Greater => a > b,
                                    BinaryOp::GreaterEqual => a >= b,
                                    _ => unreachable!("comparison operator"),
                                }),
                                span: expr.span,
                            });
                        }
                        _ => return Err(fail()),
                    };
                    if !value.is_finite() {
                        return Err(fail());
                    }
                    ExprKind::Number {
                        value,
                        unit: NumberUnit::Scalar,
                    }
                }
                (ExprKind::String { value: a, .. }, ExprKind::String { value: b, .. })
                    if *op == BinaryOp::Add =>
                {
                    let value = a + &b;
                    ExprKind::String {
                        env: crate::template::env_references(&value, expr.span),
                        interpolations: Vec::new(),
                        value,
                    }
                }
                (ExprKind::String { value: a, .. }, ExprKind::String { value: b, .. })
                    if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) =>
                {
                    ExprKind::Bool((a == b) == (*op == BinaryOp::Equal))
                }
                _ => return Err(fail()),
            }
        }
        _ => return Err(fail()),
    };
    Ok(Expr {
        kind,
        span: expr.span,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_constants_preserve_exact_scaling_and_checked_bounds() {
        for (source, expected) in [
            ("0.000000003s * 3 / 3", 3),
            ("2 * 1ms", 2_000_000),
            ("1ms / 2.0", 500_000),
            ("-9223372036.854775808s", i64::MIN),
        ] {
            let syntax = crate::parse_program(source).expect("constant syntax");
            let crate::Stmt::Expr(expression) = &syntax.statements[0] else { panic!("expression") };
            let value = evaluate(expression, &Constants::new(), &std::cell::Cell::new(0)).expect("duration constant");
            assert!(matches!(value.kind, ExprKind::Duration(nanos) if nanos == i128::from(expected)), "{source}");
        }
        for source in ["9223372036.854775807s + 0.000000001s", "-(-9223372036.854775808s)", "1s / 0", "1s + 1"] {
            let syntax = crate::parse_program(source).expect("constant syntax");
            let crate::Stmt::Expr(expression) = &syntax.statements[0] else { panic!("expression") };
            assert!(evaluate(expression, &Constants::new(), &std::cell::Cell::new(0)).is_err(), "{source}");
        }
    }
}
