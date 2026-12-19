//! Visual Boolean Condition Tree & typed value expression helpers for Inspector forms.
//!
//! Parses real `hiraku_script::ast::Expr` into an arbitrarily nested visual `AND` / `OR`
//! container tree with per-container & per-atom `NOT` toggles, semantic operators (`is true`,
//! `==`, `!=`, `>`, `>=`, `<`, `<=`, `is null`, `is not null`), drag-and-drop reparenting,
//! and lossless serialization back to `.hks`, plus typed parsers for coordinates and durations.

mod parse;
mod render;
mod tree;

#[cfg(test)]
mod tests;

use super::command_list;

pub use parse::{
    classify_value_expr, parse_condition_tree, parse_condition_tree_with_context,
    parse_duration_expr, parse_inline_call_expr, parse_point_expr,
};
pub use render::{
    format_duration_expr, format_point_expr, humanize_condition, serialize_condition_tree,
};
pub use tree::{
    AtomOriginal, BUILTIN_CONDITION_QUERIES, BuiltinConditionQuery, ConditionAtom,
    ConditionCombinator, ConditionNode, ConditionOp, ConditionOperandKind, ConditionTree,
    DurationUnit, PointKind, ValueSourceMode,
};
