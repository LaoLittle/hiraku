//! Lexical scopes shared by completion, hover and navigation. A branch can
//! occur inside any operand, including a return value or a call argument.
use hiraku_script::{Block, Expr, ExprKind, FunctionParameter, Stmt, TypeExpr, cst::statement_span};

pub(crate) fn nested_at(stmt: &Stmt, cursor: usize) -> Option<(&[Stmt], &[FunctionParameter])> {
    let span = statement_span(stmt);
    if cursor < span.start || cursor > span.end {
        return None;
    }
    if let Stmt::Extend { methods, .. } | Stmt::Protocol { methods, .. } = stmt {
        return Some((methods, &[]));
    }
    let mut nested = None;
    stmt.visit_blocks(|block, parameters| {
        if block.span.start <= cursor && cursor <= block.span.end
            || parameters.iter().any(|p| p.span.start <= cursor && cursor <= p.span.end)
        {
            nested = Some((block.statements.as_slice(), parameters));
        }
    });
    nested
}

pub(crate) fn visible_bindings(
    stmts: &[Stmt],
    cursor: usize,
    visit: &mut impl FnMut(&str, Option<&TypeExpr>, Option<&Expr>),
) {
    for stmt in stmts {
        match stmt {
            Stmt::Let { name, type_annotation, value, span, .. } if span.end <= cursor => {
                visit(name, type_annotation.as_ref(), Some(value));
            }
            Stmt::Global { name, type_annotation, value, .. } => {
                visit(name, type_annotation.as_ref(), value.as_ref());
            }
            _ => {}
        }
    }
    if let Some((inner, parameters)) = stmts.iter().find_map(|stmt| nested_at(stmt, cursor)) {
        for p in parameters {
            visit(&p.name, p.ty.as_ref(), None);
        }
        visible_bindings(inner, cursor, visit);
    }
}

/// Keep a receiver hint only when all participating tails agree. A null
/// literal or an early exit does not supply a competing receiver type.
pub(crate) fn branch_hint<T: PartialEq>(
    then_block: &Block,
    else_block: &Block,
    infer: impl Fn(&Expr) -> Option<T>,
) -> Option<T> {
    let mut result = None;
    for block in [then_block, else_block] {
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

/// Find the conditional to the left of a postfix operator. Match the outer
/// expression before its arms because an else-if tail shares its end offset.
pub(crate) fn conditional_ending_at(statements: &[Stmt], end: usize) -> Option<&Expr> {
    fn find(expr: &Expr, end: usize) -> Option<&Expr> {
        if !(expr.span.start < end && end <= expr.span.end) {
            return None;
        }
        if expr.span.end == end && matches!(expr.kind, ExprKind::If { .. }) {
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
