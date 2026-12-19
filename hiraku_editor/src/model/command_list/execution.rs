//! Async expression statements and task handles.
//!
//! Typed cancellation can fall through to the fluent parser. Handle declarations
//! also use the block extractor when collecting let statements.

use super::parse_statements::{ExprContext, collect_stmt};
use super::types::{AsyncExecMode, CommandFields, CommandItem, CommandKind, story_fluent_schema};
use hiraku_script::ast::{Block, Expr, ExprKind};

pub(super) fn collect_execution(
    ctx: ExprContext<'_>,
    raw: String,
    out: &mut Vec<CommandItem>,
) -> Option<String> {
    let ExprContext {
        source,
        line_idx,
        expr,
        indent,
        handle_env,
    } = ctx;
    let span = expr.span.start..expr.span.end;
    // 1. Standalone `par { ... }` / `par { ... }.await()` / `seq { ... }` / `seq { ... }.await()`
    if let Some((is_par, block, awaited)) = try_extract_async_block(expr) {
        let kind = if is_par {
            CommandKind::Parallel
        } else {
            CommandKind::Sequence
        };
        let label = if is_par { "Parallel" } else { "Sequence" };
        let count = block.statements.len();
        let exec_mode = if awaited {
            AsyncExecMode::WaitHere
        } else {
            AsyncExecMode::Background
        };
        let summary = if awaited {
            format!("{label} ({count}) · Wait")
        } else {
            format!("{label} ({count}) · Background")
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::AsyncBlock {
                is_par,
                exec_mode,
                handle_name: String::new(),
            },
        });
        let mut child_env = handle_env.clone();
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
        }
        return None;
    }

    // 2. Standalone deferred `handle.await()` / `handle.cancel()`
    //    Keep `handle.await()` as `AwaitTask` so async task pairing & adjacent folding work for all handles.
    //    For `handle.cancel()`, route typed schema handles (like `MovieOperation`) to `FluentCall` (B1),
    //    while `par`/`seq` and untyped task handles stay `AwaitTask`.
    if let Some((handle, is_cancel)) = try_parse_await_task(expr) {
        let route_cancel_to_fluent = is_cancel
            && handle_env.get(&handle).is_some_and(|ty| {
                story_fluent_schema()
                    .builder(ty)
                    .is_some_and(|b| b.methods.iter().any(|m| m.name == "cancel"))
            });
        if !route_cancel_to_fluent {
            let verb = if is_cancel { "Cancel" } else { "Await" };
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::AwaitTask,
                span,
                line: line_idx.line_at(expr.span.start),
                summary: format!("{verb} {handle}"),
                raw_source: raw,
                fields: CommandFields::AwaitTask { handle, is_cancel },
            });
            return None;
        }
    }
    Some(raw)
}

/// Extracts `par { ... }`, `par { ... }.await()`, `seq { ... }`, or `seq { ... }.await()`.
pub(super) fn try_extract_async_block(expr: &Expr) -> Option<(bool, &Block, bool)> {
    // Case A: `par { ... }.await()` or `seq { ... }.await()`
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
        && arguments.is_empty()
        && let ExprKind::Member { object, name } = &callee.kind
        && name == "await"
        && let Some((is_par, block, false)) = try_extract_async_block(object)
    {
        return Some((is_par, block, true));
    }

    // Case B: `par { ... }` or `seq { ... }`
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && arguments.is_empty()
        && let ExprKind::Ident(name) = &callee.kind
        && (name == "par" || name == "seq")
    {
        return Some((name == "par", block, false));
    }

    None
}

/// Extracts standalone `<ident>.await()` or `<ident>.cancel()`.
fn try_parse_await_task(expr: &Expr) -> Option<(String, bool)> {
    let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
    else {
        return None;
    };
    if !arguments.is_empty() {
        return None;
    }
    let ExprKind::Member { object, name } = &callee.kind else {
        return None;
    };
    if name != "await" && name != "cancel" {
        return None;
    }
    let ExprKind::Ident(handle) = &object.kind else {
        return None;
    };
    Some((handle.clone(), name == "cancel"))
}
