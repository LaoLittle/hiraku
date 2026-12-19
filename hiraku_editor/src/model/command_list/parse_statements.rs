use super::execution::{collect_execution, try_extract_async_block};
use super::handles::{HandleTypeEnv, record_handle_binding};
use super::parse::flatten_call_chain;
use super::parse_calls::{collect_container, collect_fallback, try_parse_invocation};
use super::parse_dialogue::{collect_dialogue, collect_dialogue_call};
use super::parse_fluent::{collect_fluent_chain, try_parse_fluent_call};
use super::source_patch::{LineIndex, collapse_single_line, slice, stmt_span};
use super::types::{AsyncExecMode, CommandFields, CommandItem, CommandKind};
use super::values::callee_name;
use hiraku_script::ast::{Block, Expr, ExprKind, Stmt};
use std::ops::Range;

pub(super) fn collect_stmt(
    source: &str,
    line_idx: &LineIndex,
    stmt: &Stmt,
    indent: usize,
    handle_env: &mut HandleTypeEnv,
    out: &mut Vec<CommandItem>,
) {
    match stmt {
        Stmt::Expr(expr) => collect_expr_stmt(source, line_idx, expr, indent, handle_env, out),
        Stmt::LetDestructure { names, value, span } => {
            let val_src = slice(source, value.span.start..value.span.end);
            let joined: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
            let raw = slice(source, span.start..span.end);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Declaration,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!(
                    "Import {} from {}",
                    joined.join(", "),
                    collapse_single_line(&val_src)
                ),
                raw_source: raw.clone(),
                fields: CommandFields::Raw { code: raw },
            });
        }
        Stmt::Let {
            mutable,
            name,
            type_annotation,
            value,
            span,
        } => {
            // Record inferred handle type (B1) for subsequent receiver calls (`room.*`, `t.*`, `hud.*`, `m.*`).
            record_handle_binding(name, type_annotation.as_ref(), Some(value), handle_env);

            // 1. `let h = par { ... }` or `let h = seq { ... }` -> first-class AsyncBlock container!
            if !*mutable && let Some((is_par, block, _awaited)) = try_extract_async_block(value) {
                let kind = if is_par {
                    CommandKind::Parallel
                } else {
                    CommandKind::Sequence
                };
                let label = if is_par { "Parallel" } else { "Sequence" };
                let count = block.statements.len();
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("{label} ({count}) → {name}"),
                    raw_source: slice(source, span.start..span.end),
                    fields: CommandFields::AsyncBlock {
                        is_par,
                        exec_mode: AsyncExecMode::Handle,
                        handle_name: name.clone(),
                    },
                });
                let mut child_env = handle_env.clone();
                for child in &block.statements {
                    collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
                }
                return;
            }

            // 2. `let alice = char("alice")` or `let mod = @root.common` -> Declaration (collapsible Imports & Cast)
            let is_cast_or_module_import = !*mutable
                && (matches!(&value.kind, ExprKind::ModuleRef { .. })
                    || matches!(
                        &value.kind,
                        ExprKind::Call { callee, trailing_block: None, .. }
                            if callee_name(callee) == "char"
                    ));

            // 3. `let reveal = scene.revealComposition().time(2000ms)` -> FluentCall with handle_name
            if !*mutable
                && !is_cast_or_module_import
                && let Some((
                    kind,
                    summary,
                    CommandFields::FluentCall {
                        root_callee,
                        receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        ..
                    },
                )) = try_parse_fluent_call(source, value, handle_env)
            {
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("{summary} → {name}"),
                    raw_source: slice(source, span.start..span.end),
                    fields: CommandFields::FluentCall {
                        root_callee,
                        receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        handle_name: name.clone(),
                    },
                });
                return;
            }

            // 4. `let res = ui.open(@...)` / `let t = someFn(...)` -> Invoke with ResultBinding.
            //    Pure value reads (`profile.read`, `storage.{exists,thumbnail,problem}`,
            //    `display.screenEffects`, `randomInt`) and explicitly annotated `let x: T = ...`
            //    bindings stay `CommandFields::Variable` so `: T?` and `<T>` are preserved.
            let is_pure_value_query = matches!(
                &value.kind,
                ExprKind::Call { callee, trailing_block: None, .. }
                    if matches!(
                        callee_name(callee).as_str(),
                        "profile.read"
                            | "storage.exists"
                            | "storage.thumbnail"
                            | "storage.problem"
                            | "display.screenEffects"
                            | "randomInt"
                    )
            );
            if !*mutable
                && type_annotation.is_none()
                && !is_pure_value_query
                && !is_cast_or_module_import
                && let Some((kind, summary, fields)) = try_parse_invocation(
                    source,
                    value,
                    Some(super::semantic::ResultBinding {
                        mutable: false,
                        global: false,
                        name: name.clone(),
                        annotation: None,
                    }),
                    Some(span.start..span.end),
                )
            {
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary,
                    raw_source: slice(source, span.start..span.end),
                    fields,
                });
                return;
            }

            let val_src = slice(source, value.span.start..value.span.end);
            let ty_src = type_annotation
                .as_ref()
                .map(|t| slice(source, t.span.start..t.span.end))
                .unwrap_or_default();
            let kw = if *mutable { "var" } else { "let" };
            let val_summary = collapse_single_line(&val_src);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: if is_cast_or_module_import {
                    CommandKind::Declaration
                } else {
                    CommandKind::Variable
                },
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: if is_cast_or_module_import {
                    format!("Cast / Alias {name} = {val_summary}")
                } else {
                    format!("{kw} {name} = {val_summary}")
                },
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Variable {
                    global: false,
                    mutable: *mutable,
                    name: name.clone(),
                    type_annotation: ty_src,
                    expr: val_src,
                },
            });
            // If RHS has a trailing block, also expose nested commands.
            if let ExprKind::Call {
                trailing_block: Some(block),
                ..
            } = &value.kind
            {
                let mut child_env = handle_env.clone();
                for child in &block.statements {
                    collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
                }
            }
        }
        Stmt::Global {
            mutable,
            name,
            type_annotation,
            value,
            span,
        } => {
            record_handle_binding(name, type_annotation.as_ref(), value.as_ref(), handle_env);
            let raw = slice(source, span.start..span.end);
            let ty_src = type_annotation
                .as_ref()
                .map(|t| slice(source, t.span.start..t.span.end))
                .unwrap_or_default();
            let kw = if *mutable { "var" } else { "let" };
            if let Some(val) = value {
                let val_src = slice(source, val.span.start..val.span.end);
                let val_summary = collapse_single_line(&val_src);
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Variable,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("global {kw} {name} = {val_summary}"),
                    raw_source: raw,
                    fields: CommandFields::Variable {
                        global: true,
                        mutable: *mutable,
                        name: name.clone(),
                        type_annotation: ty_src,
                        expr: val_src,
                    },
                });
            } else {
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Variable,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("global {kw} {name}: {ty_src}"),
                    raw_source: raw.clone(),
                    fields: CommandFields::Raw { code: raw },
                });
            }
        }
        Stmt::Assign {
            target,
            value,
            span,
        } => {
            if let ExprKind::Ident(target_name) = &target.kind {
                record_handle_binding(target_name, None, Some(value), handle_env);
            }
            let target_src = slice(source, target.span.start..target.span.end);
            let val_src = slice(source, value.span.start..value.span.end);
            let val_summary = collapse_single_line(&val_src);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Variable,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("{target_src} = {val_summary}"),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Assign {
                    target: target_src,
                    expr: val_src,
                },
            });
        }
        Stmt::If {
            condition,
            then_block,
            else_block,
            span,
        } => {
            collect_if_stmt(
                source,
                line_idx,
                condition,
                then_block,
                else_block.as_ref(),
                span.start..span.end,
                indent,
                false,
                handle_env,
                out,
            );
        }
        Stmt::While {
            condition,
            body,
            span,
        } => {
            let cond_src = slice(source, condition.span.start..condition.span.end);
            let human = super::super::condition_expr::humanize_condition(&cond_src);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("While {human}"),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::While {
                    condition: cond_src,
                },
            });
            let mut child_env = handle_env.clone();
            for child in &body.statements {
                collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
            }
        }
        Stmt::Break { span } => {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: "Break".to_string(),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Raw {
                    code: "break".to_string(),
                },
            });
        }
        Stmt::Continue { span } => {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: "Continue".to_string(),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Raw {
                    code: "continue".to_string(),
                },
            });
        }
        Stmt::Return { value, span } => {
            let raw = slice(source, span.start..span.end);
            let summary = match value {
                Some(expr) => {
                    let v = slice(source, expr.span.start..expr.span.end);
                    format!("Return {}", collapse_single_line(&v))
                }
                None => "Return".to_string(),
            };
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary,
                raw_source: raw.clone(),
                fields: CommandFields::Raw { code: raw },
            });
        }
        Stmt::Function {
            name,
            parameters,
            body,
            span,
            ..
        } => {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Declaration,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("Function {name}(...)"),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Raw {
                    code: slice(source, span.start..span.end),
                },
            });
            let mut fn_env = handle_env.clone();
            for p in parameters {
                record_handle_binding(&p.name, p.ty.as_ref(), None, &mut fn_env);
            }
            for child in &body.statements {
                collect_stmt(source, line_idx, child, indent + 1, &mut fn_env, out);
            }
        }
        other => {
            let span = stmt_span(other);
            let raw = slice(source, span.clone());
            let first_line = raw.lines().next().unwrap_or("").trim().to_string();
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Raw,
                span: span.clone(),
                line: line_idx.line_at(span.start),
                summary: first_line,
                raw_source: raw.clone(),
                fields: CommandFields::Raw { code: raw },
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_if_stmt(
    source: &str,
    line_idx: &LineIndex,
    condition: &Expr,
    then_block: &Block,
    else_block: Option<&Block>,
    span: Range<usize>,
    indent: usize,
    is_else_if: bool,
    handle_env: &HandleTypeEnv,
    out: &mut Vec<CommandItem>,
) {
    let cond_src = slice(source, condition.span.start..condition.span.end);
    let prefix = if is_else_if { "Else when" } else { "When" };
    let human = super::super::condition_expr::humanize_condition(&cond_src);
    out.push(CommandItem {
        id: 0,
        indent,
        kind: CommandKind::ControlFlow,
        span: span.clone(),
        line: line_idx.line_at(span.start),
        summary: format!("{prefix} {human}"),
        raw_source: slice(source, span),
        fields: CommandFields::If {
            condition: cond_src,
            is_else_if,
            has_else: else_block.is_some(),
        },
    });
    let mut then_env = handle_env.clone();
    for child in &then_block.statements {
        collect_stmt(source, line_idx, child, indent + 1, &mut then_env, out);
    }
    if let Some(else_blk) = else_block {
        if else_blk.statements.len() == 1
            && let Stmt::If {
                condition: next_cond,
                then_block: next_then,
                else_block: next_else,
                span: next_span,
            } = &else_blk.statements[0]
        {
            collect_if_stmt(
                source,
                line_idx,
                next_cond,
                next_then,
                next_else.as_ref(),
                next_span.start..next_span.end,
                indent,
                true,
                handle_env,
                out,
            );
        } else {
            let else_span = else_blk.span.start..else_blk.span.end;
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: else_span.clone(),
                line: line_idx.line_at(else_span.start),
                summary: "Otherwise".to_string(),
                raw_source: slice(source, else_span),
                fields: CommandFields::Else,
            });
            let mut else_env = handle_env.clone();
            for child in &else_blk.statements {
                collect_stmt(source, line_idx, child, indent + 1, &mut else_env, out);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ExprContext<'a> {
    pub(super) source: &'a str,
    pub(super) line_idx: &'a LineIndex,
    pub(super) expr: &'a Expr,
    pub(super) indent: usize,
    pub(super) handle_env: &'a HandleTypeEnv,
}

fn collect_expr_stmt(
    source: &str,
    line_idx: &LineIndex,
    expr: &Expr,
    indent: usize,
    handle_env: &HandleTypeEnv,
    out: &mut Vec<CommandItem>,
) {
    let span = expr.span.start..expr.span.end;
    let raw = slice(source, span.clone());
    let ctx = ExprContext {
        source,
        line_idx,
        expr,
        indent,
        handle_env,
    };

    // A helper consumes the source on success or returns it unchanged for the next parser.
    let Some(raw) = collect_dialogue(ctx, raw, out) else {
        return;
    };
    let Some(raw) = collect_container(ctx, raw, out) else {
        return;
    };

    // 3. Fluent call chains (`bg(...).time(...)`, `char(...).pose(...)`, `bgm(...)`, `audio.stop(...)`, `delay().time(...)`, `story.goto(...)`)
    let chain = flatten_call_chain(expr);
    let Some(raw) = collect_dialogue_call(ctx, &chain, raw, out) else {
        return;
    };
    let Some(raw) = collect_fluent_chain(ctx, &chain, raw, out) else {
        return;
    };
    let Some(raw) = collect_execution(ctx, raw, out) else {
        return;
    };

    if let Some((kind, summary, fields)) = try_parse_fluent_call(source, expr, handle_env) {
        out.push(CommandItem {
            id: 0,
            indent,
            kind,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields,
        });
        return;
    }

    collect_fallback(ctx, raw, out);
}
