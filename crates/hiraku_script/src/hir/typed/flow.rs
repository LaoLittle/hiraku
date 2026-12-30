use super::{
    HirBlock, HirExpr, HirExprKind, HirLiteral, HirStmtKind, ScriptType, TypeTable,
};
use crate::BinaryOp;

/// The exits from a lexical block. Branches in eager operands belong to this
/// callable, whereas a closure has its own return and loop targets.
pub(super) struct BlockFlow<'a> {
    types: &'a TypeTable,
    pub(super) falls_through: bool,
    pub(super) breaks: bool,
    pub(super) continues: bool,
    pub(super) returns: Vec<&'a ScriptType>,
}

impl HirBlock<'_> {
    pub(super) fn flow<'a>(&self, types: &'a TypeTable) -> BlockFlow<'a> {
        let mut flow = BlockFlow {
            types,
            falls_through: true,
            breaks: false,
            continues: false,
            returns: Vec::new(),
        };
        flow.falls_through = flow.block(self);
        flow
    }
}

impl<'a> BlockFlow<'a> {
    fn ty(&self, expr: &HirExpr<'_>) -> &'a ScriptType {
        self.types.get(expr.ty).expect("HIR expression type is interned")
    }

    pub(super) fn diverges(&self) -> bool {
        !self.falls_through && self.returns.is_empty() && !self.breaks && !self.continues
    }

    // Each visitor returns whether the next instruction can execute. Both
    // alternatives of a branch must be visited, even if the first falls through.
    fn block(&mut self, block: &HirBlock<'_>) -> bool {
        block.statements.iter().all(|stmt| match stmt.kind {
            HirStmtKind::Return(value) => {
                if let Some(value) = value {
                    if self.expression(value) {
                        self.returns.push(self.ty(value));
                    }
                } else {
                    self.returns.push(&ScriptType::Unit);
                }
                false
            }
            HirStmtKind::Break => {
                self.breaks = true;
                false
            }
            HirStmtKind::Continue => {
                self.continues = true;
                false
            }
            HirStmtKind::If { condition, then_block, else_block } => {
                self.branches(condition, then_block, else_block)
            }
            HirStmtKind::While { condition, body } => {
                if !self.expression(condition) {
                    return false;
                }
                let nested = body.flow(self.types);
                self.returns.extend(nested.returns);
                nested.breaks || !matches!(condition.kind, HirExprKind::Literal(HirLiteral::Bool(true)))
            }
            HirStmtKind::Let { value, commit, .. } => {
                self.expression(value) && commit.is_none_or(|expr| self.expression(expr))
            }
            HirStmtKind::Global { value, commit, .. } => {
                value.is_none_or(|expr| self.expression(expr))
                    && commit.is_none_or(|expr| self.expression(expr))
            }
            HirStmtKind::Expr(value) | HirStmtKind::Assign { value, .. } => self.expression(value),
        })
    }

    fn branches(
        &mut self,
        condition: &HirExpr<'_>,
        then_block: &HirBlock<'_>,
        else_block: Option<&HirBlock<'_>>,
    ) -> bool {
        if !self.expression(condition) {
            return false;
        }
        let then_falls = self.block(then_block);
        let else_falls = else_block.is_none_or(|block| self.block(block));
        then_falls || else_falls
    }

    fn expression(&mut self, expr: &HirExpr<'_>) -> bool {
        let falls_through = match expr.kind {
            HirExprKind::If { condition, then_block, else_block } => {
                self.branches(condition, then_block, Some(else_block))
            }
            HirExprKind::When { value, arms, .. } => {
                if !self.expression(value) {
                    return false;
                }
                let mut falls_through = false;
                for arm in arms {
                    falls_through |= self.block(arm.body);
                }
                falls_through
            }
            HirExprKind::Intrinsic { argument: value, .. }
            | HirExprKind::GuardNever(value)
            | HirExprKind::UnaryMinus(value)
            | HirExprKind::Member { object: value, .. }
            | HirExprKind::TupleIndex { object: value, .. }
            | HirExprKind::NonNull(value)
            | HirExprKind::OptionalSome(value)
            | HirExprKind::Cast { value, .. } => self.expression(value),
            HirExprKind::AutoOp { value, .. } => value.is_none_or(|v| self.expression(v)),
            HirExprKind::Call { callee, arguments, .. } => {
                self.expression(callee) && arguments.iter().all(|arg| self.expression(arg.value))
            }
            HirExprKind::BinaryIntrinsic { left, right, .. } => {
                self.expression(left) && self.expression(right)
            }
            HirExprKind::Binary { left, op, right } => {
                self.expression(left)
                    && (self.expression(right) || matches!(op, BinaryOp::And | BinaryOp::Or))
            }
            HirExprKind::List(values)
            | HirExprKind::Tuple(values)
            | HirExprKind::JoinStrings(values)
            | HirExprKind::Variant { values, .. } => values.iter().all(|v| self.expression(v)),
            HirExprKind::Map { fields, .. } => fields.iter().all(|(_, v)| self.expression(v)),
            HirExprKind::TextTemplate { captures, .. } => {
                captures.iter().all(|(_, v)| self.expression(v))
            }
            HirExprKind::Lambda { .. }
            | HirExprKind::Block(_)
            | HirExprKind::Literal(_)
            | HirExprKind::Local(_)
            | HirExprKind::Global(_)
            | HirExprKind::Function(_)
            | HirExprKind::Builtin(_)
            | HirExprKind::Selector(_)
            | HirExprKind::Symbol(_)
            | HirExprKind::Unresolved(_) => true,
        };
        falls_through && self.ty(expr) != &ScriptType::Never
    }
}
