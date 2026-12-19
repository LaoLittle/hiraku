//! Operator precedence shared by every semantic renderer.
//!
//! The levels mirror `hiraku_script::parse::Parser::current_infix` exactly, so parenthesization
//! decisions are made structurally from the AST and never from substring heuristics.

use hiraku_script::ast::{BinaryOp, Expr, ExprKind, Stmt};

/// `a : b` (right-associative).
pub const COLON: u8 = 1;
/// `a ?: b` (right-associative).
pub const ELVIS: u8 = 2;
pub const OR: u8 = 3;
pub const AND: u8 = 4;
/// `==`, `!=`.
pub const EQUALITY: u8 = 5;
/// `<`, `<=`, `>`, `>=`.
pub const COMPARISON: u8 = 6;
pub const ADDITIVE: u8 = 7;
pub const MULTIPLICATIVE: u8 = 8;
/// Prefix `!` and unary `-`.
pub const UNARY: u8 = 9;
/// Calls, members, literals, identifiers and any parenthesized expression.
pub const ATOM: u8 = 10;

pub fn binary_precedence(op: BinaryOp) -> u8 {
    match op {
        BinaryOp::Colon => COLON,
        BinaryOp::Or => OR,
        BinaryOp::And => AND,
        BinaryOp::Equal | BinaryOp::NotEqual => EQUALITY,
        BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual => {
            COMPARISON
        }
        BinaryOp::Add | BinaryOp::Subtract => ADDITIVE,
        BinaryOp::Multiply | BinaryOp::Divide | BinaryOp::Remainder => MULTIPLICATIVE,
    }
}

/// Binding strength of the top-level operator of `expr`.
pub fn expr_precedence(expr: &Expr) -> u8 {
    match &expr.kind {
        ExprKind::Elvis { .. } => ELVIS,
        ExprKind::Binary { op, .. } => binary_precedence(*op),
        ExprKind::Not(_) | ExprKind::UnaryMinus(_) => UNARY,
        // A lambda body extends as far right as possible.
        ExprKind::Lambda { .. } => 0,
        _ => ATOM,
    }
}

/// Precedence of an HKS expression given as source text. A fully parenthesized expression is an
/// atom. Returns `None` when the text does not parse as a single expression.
pub fn source_precedence(text: &str) -> Option<u8> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    const PREFIX: &str = "let __p = ";
    let wrapper = format!("{PREFIX}{text}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let [Stmt::Let { value, .. }] = program.statements.as_slice() else {
        return None;
    };
    // The parser drops grouping parentheses; a value span narrower than the text means the
    // whole expression was wrapped in parentheses.
    if value.span.start > PREFIX.len() || value.span.end < PREFIX.len() + text.len() {
        return Some(ATOM);
    }
    Some(expr_precedence(value))
}

/// Parenthesizes `text` when its top-level operator binds looser than `min`.
pub fn wrap_operand(text: &str, min: u8) -> String {
    let text = text.trim();
    match source_precedence(text) {
        Some(p) if p < min => format!("({text})"),
        _ => text.to_string(),
    }
}
