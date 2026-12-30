use super::{
    HirBlock, HirExpr, HirExprKind, HirLiteral, HirStmt, HirStmtKind, Lowerer, ScriptType,
    StatementPosition, is_untyped_none,
};
use crate::{Block, Expr, IfLetClause, Span};
use std::collections::BTreeMap;

impl<'hir> Lowerer<'hir, '_> {
    pub(super) fn lower_condition(&mut self, condition: &Expr) -> &'hir HirExpr<'hir> {
        let value = self.lower_expression_expected(condition, Some(&ScriptType::Bool));
        let ty = self.expression_type(value);
        if !ScriptType::Bool.accepts(ty) {
            self.error(format!("condition expects Bool, got {ty:?}"), condition.span);
        }
        value
    }

    pub(super) fn lower_if(
        &mut self,
        condition: &Expr,
        then_block: &Block,
        else_block: Option<&Block>,
        expected: Option<&ScriptType>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let (truthy, falsy) = self.condition_refinements(condition);
        let condition = self.lower_condition(condition);
        let Some(else_block) = else_block else {
            self.error("`if` used as an expression requires an `else` branch", span);
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                span,
            );
        };

        // Only the final expressions are consumed. Earlier statements still
        // commit their values, and each branch has its own lexical scope.
        let tail = StatementPosition::Value(expected);
        let then_block = self.lower_refined_block(then_block, truthy, tail);
        let else_block = self.lower_refined_block(else_block, falsy, tail);
        let left = self.branch_type(then_block);
        let right = self.branch_type(else_block);
        let ty = self.unify_branch_type(left, right, expected, else_block.span, None);
        let then_block = self.inject_optional_tail(then_block, &ty);
        let else_block = self.inject_optional_tail(else_block, &ty);
        self.alloc_expression(
            HirExprKind::If { condition, then_block, else_block },
            ty,
            span,
        )
    }

    pub(super) fn lower_if_let(
        &mut self,
        clauses: &[IfLetClause],
        then_block: &Block,
        else_block: Option<&Block>,
        expected: Option<&ScriptType>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let Some(else_block) = else_block else {
            self.error("`if let` used as an expression requires an `else` branch", span);
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                span,
            );
        };

        let tail = StatementPosition::Value(expected);
        self.scopes.push(BTreeMap::new());
        let (condition, pushed_refinements) = self.lower_if_let_clauses(clauses, span);
        let then_block =
            self.lower_statements(then_block.statements.iter(), then_block.span, false, tail);
        for _ in 0..pushed_refinements {
            self.refinements.pop();
        }
        self.scopes.pop();

        let else_block =
            self.lower_statements(else_block.statements.iter(), else_block.span, true, tail);
        let left = self.branch_type(then_block);
        let right = self.branch_type(else_block);
        let ty = self.unify_branch_type(left, right, expected, else_block.span, None);
        let then_block = self.inject_optional_tail(then_block, &ty);
        let else_block = self.inject_optional_tail(else_block, &ty);
        self.alloc_expression(
            HirExprKind::If {
                condition,
                then_block,
                else_block,
            },
            ty,
            span,
        )
    }

    pub(super) fn unify_branch_type(
        &mut self,
        left: ScriptType,
        right: ScriptType,
        expected: Option<&ScriptType>,
        span: Span,
        custom_error: Option<&str>,
    ) -> ScriptType {
        if left == ScriptType::Never || left == right {
            right
        } else if right == ScriptType::Never {
            left
        } else if is_untyped_none(&left) {
            nullable(right)
        } else if is_untyped_none(&right) {
            nullable(left)
        } else if left.accepts(&right) {
            left
        } else if right.accepts(&left) {
            right
        } else if let Some(expected) =
            expected.filter(|ty| ty.accepts(&left) && ty.accepts(&right))
        {
            // An explicit union or Any context may accept different branch types.
            expected.clone()
        } else {
            match custom_error {
                Some(message) => self.error(message, span),
                None => self.error(
                    format!("incompatible `if` branch types: {left:?} and {right:?}"),
                    span,
                ),
            }
            ScriptType::Never
        }
    }

    pub(super) fn branch_type(&self, block: &HirBlock<'hir>) -> ScriptType {
        if !block.flow(&self.types).falls_through {
            return ScriptType::Never;
        }
        block.tail_expression()
            .map_or(ScriptType::Unit, |value| self.expression_type(value).clone())
    }

    // Without an expected type, a sibling branch can be the first evidence
    // that a result is optional. Wrap the already lowered tail exactly once.
    pub(super) fn inject_optional_tail(
        &mut self,
        block: &'hir HirBlock<'hir>,
        ty: &ScriptType,
    ) -> &'hir HirBlock<'hir> {
        if let ScriptType::Optional(inner) = ty
            && let Some((last, preceding)) = block.statements.split_last()
            && let HirStmtKind::Expr(value) = last.kind
            && !matches!(self.expression_type(value), ScriptType::Optional(_) | ScriptType::Never)
            && inner.accepts(self.expression_type(value))
        {
            let value = self.alloc_expression(HirExprKind::OptionalSome(value), ty.clone(), value.span);
            let mut statements = preceding.to_vec();
            statements.push(self.arena.alloc(HirStmt {
                kind: HirStmtKind::Expr(value),
                span: last.span,
            }));
            return self.arena.alloc(HirBlock {
                statements: self.arena.alloc_slice_copy(&statements),
                span: block.span,
            });
        }
        block
    }
}

fn nullable(ty: ScriptType) -> ScriptType {
    match ty {
        ScriptType::Optional(_) => ty,
        _ => ScriptType::Optional(Box::new(ty)),
    }
}
