use super::parse::{extract_option_chain, find_chain_arg_text};
use super::parse_fluent::try_parse_fluent_call;
use super::parse_statements::{ExprContext, collect_stmt};
use super::semantic::{
    BoundInvocation, CompletionMode, InvocationSpans, ResultBinding, ScopedCommand,
    SemanticContext, classify_call,
};
use super::source_patch::slice;
use super::summaries::format_action_summary;
use super::types::{CommandFields, CommandItem, CommandKind};
use super::values::{callee_name, expr_as_string};
use hiraku_script::ast::{Expr, ExprKind, Stmt};

pub(super) fn collect_ui_call(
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
    // B3: Try FluentCall BEFORE Invoke so `printer.hide()` and `ui.mount(...)`
    // expose `.keep()` / `.time(Duration)` modifiers in Inspector!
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
        return None;
    }
    if let Some((kind, summary, fields)) = try_parse_invocation(source, expr, None, None) {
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
        return None;
    }
    let first_line = raw.lines().next().unwrap_or("").trim().to_string();
    out.push(CommandItem {
        id: 0,
        indent,
        kind: CommandKind::Ui,
        span,
        line: line_idx.line_at(expr.span.start),
        summary: first_line,
        raw_source: raw.clone(),
        fields: CommandFields::Raw { code: raw },
    });
    return None;
}

pub(super) fn collect_audio_call(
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
        return None;
    }
    if let Some((kind, summary, fields)) = try_parse_invocation(source, expr, None, None) {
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
        return None;
    }

    let first_line = raw.lines().next().unwrap_or("").trim().to_string();
    out.push(CommandItem {
        id: 0,
        indent,
        kind: CommandKind::Audio,
        span,
        line: line_idx.line_at(expr.span.start),
        summary: first_line,
        raw_source: raw.clone(),
        fields: CommandFields::Raw { code: raw },
    });
    return None;
}

pub(super) fn collect_container(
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
    // 2. Choice block (`choice { prompt("...") option("Label") { ... } }`)
    //    and ChoiceOption (`option("Label") { ... }`, optionally chained with `.enable(cond)` / `.params(val)`).
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && callee_name(callee) == "choice"
    {
        let mut prompt = String::new();
        let mut prompt_is_expr = false;
        let mut prompt_span: Option<std::ops::Range<usize>> = None;
        let mut direct_prompt_stmt_idx: Option<usize> = None;

        for (idx, child) in block.statements.iter().enumerate() {
            if let Stmt::Expr(call_expr) = child
                && let ExprKind::Call {
                    callee: inner_callee,
                    arguments: inner_args,
                    trailing_block: None,
                    ..
                } = &call_expr.kind
                && callee_name(inner_callee.as_ref()) == "prompt"
                && inner_args.len() == 1
            {
                prompt_span = Some(call_expr.span.start..call_expr.span.end);
                direct_prompt_stmt_idx = Some(idx);
                if let Some(lit) = expr_as_string(&inner_args[0].value) {
                    prompt = lit;
                    prompt_is_expr = false;
                } else {
                    prompt = source
                        .get(inner_args[0].value.span.start..inner_args[0].value.span.end)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    prompt_is_expr = true;
                }
                break;
            }
        }

        // Check for conditional/nested `prompt(...)` inside branches when no direct top-level
        // `prompt(...)` statement is present.
        let has_dynamic_prompt_branch = prompt_span.is_none()
            && block
                .statements
                .iter()
                .any(|s| stmt_contains_prompt_call(s));

        // Fallback for reading legacy `choice("Prompt") { ... }` if no in-body prompt exists.
        if prompt_span.is_none()
            && !has_dynamic_prompt_branch
            && let Some(first_arg) = arguments.first()
        {
            if let Some(lit) = expr_as_string(&first_arg.value) {
                prompt = lit;
            } else {
                prompt = source
                    .get(first_arg.value.span.start..first_arg.value.span.end)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                prompt_is_expr = !prompt.is_empty();
            }
        }

        let option_count = block
            .statements
            .iter()
            .filter(|s| matches!(s, Stmt::Expr(e) if extract_option_chain(e).is_some()))
            .count();
        let summary = if !prompt.is_empty() {
            if prompt_is_expr {
                format!("choice ({prompt})")
            } else {
                format!("choice \"{prompt}\"")
            }
        } else if has_dynamic_prompt_branch {
            format!("choice (conditional prompt, {option_count} options)")
        } else {
            format!("choice ({option_count} options)")
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::Choice,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::Choice {
                prompt,
                prompt_is_expr,
                prompt_span,
                has_dynamic_prompt_branch,
            },
        });
        let mut child_env = handle_env.clone();
        for (idx, child) in block.statements.iter().enumerate() {
            if direct_prompt_stmt_idx == Some(idx) {
                continue;
            }
            collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
        }
        return None;
    }

    if let Some((root_args, opt_block, modifiers)) = extract_option_chain(expr) {
        let label = root_args
            .first()
            .and_then(|a| expr_as_string(&a.value))
            .unwrap_or_else(|| "Option".to_string());
        let enable = find_chain_arg_text(source, &modifiers, "enable");
        let params = find_chain_arg_text(source, &modifiers, "params");
        let mut summary = format!("option \"{label}\"");
        if !enable.is_empty() {
            summary.push_str(&format!("  if:{enable}"));
        }
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::ChoiceOption,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::ChoiceOption {
                label,
                enable,
                params,
            },
        });
        if let Some(block) = opt_block {
            let mut child_env = handle_env.clone();
            for child in &block.statements {
                collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
            }
        }
        return None;
    }

    // 2b. Scoped container blocks (`story.withClickSkip() { ... }`, `story.withInput(...) { ... }`, `ui.withRole(...) { ... }`)
    // Driven 100% by `requires_trailing_block` (`CallableRole::TrailingBody`) on `EngineCatalog`!
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && crate::model::authoring::engine_catalog()
            .operation_by_callee(
                hiraku_engine::authoring::ScriptDomain::Story,
                &callee_name(callee),
            )
            .is_some_and(|op| op.execution.requires_trailing_block)
    {
        let callee_str = callee_name(callee);
        let args: Vec<String> = arguments
            .iter()
            .map(|a| slice(source, a.value.span.start..a.value.span.end))
            .collect();
        let count = block.statements.len();
        let (kind, summary) = if callee_str == "story.withClickSkip" {
            (
                CommandKind::ControlFlow,
                format!("Click-Skip Block ({count})"),
            )
        } else if callee_str == "ui.withRole" {
            let summary = if args.len() >= 2 {
                let role = args[0].trim().trim_start_matches('.');
                format!("With UI Role · {role} → {} ({count})", args[1].trim())
            } else {
                format!("With UI Role ({count})")
            };
            (CommandKind::Ui, summary)
        } else if args.is_empty() {
            (CommandKind::ControlFlow, format!("Input Scope ({count})"))
        } else {
            (
                CommandKind::ControlFlow,
                format!("Input Scope · {} ({count})", args.join(", ")),
            )
        };
        let ctx = SemanticContext::for_source("", source, None);
        let scoped = ScopedCommand::from_call_expr(source, expr, Some(&ctx))
            .unwrap_or_else(|| ScopedCommand::Custom {
                callee: callee_str,
                args: Vec::new(),
            });
        out.push(CommandItem {
            id: 0,
            indent,
            kind,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::ScopedBlock(scoped),
        });
        let mut child_env = handle_env.clone();
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
        }
        return None;
    }
    Some(raw)
}

pub(super) fn collect_fallback(ctx: ExprContext<'_>, raw: String, out: &mut Vec<CommandItem>) {
    let ExprContext {
        source,
        line_idx,
        expr,
        indent,
        handle_env,
    } = ctx;
    let span = expr.span.start..expr.span.end;
    // 3. General builtin or user-defined function calls (`profile.write(...)`, `storage.save(...)`, `beginAdvUi()`, `@mod.fn(...)`)
    if let Some((kind, summary, fields)) = try_parse_invocation(source, expr, None, None) {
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

    let first_line = raw.lines().next().unwrap_or("").trim().to_string();
    let is_block_call = matches!(
        &expr.kind,
        ExprKind::Call {
            trailing_block: Some(_),
            ..
        }
    );
    out.push(CommandItem {
        id: 0,
        indent,
        kind: if is_block_call {
            CommandKind::ControlFlow
        } else {
            CommandKind::Raw
        },
        span,
        line: line_idx.line_at(expr.span.start),
        summary: first_line,
        raw_source: raw.clone(),
        fields: CommandFields::Raw { code: raw },
    });
    if let ExprKind::Call {
        trailing_block: Some(block),
        ..
    } = &expr.kind
    {
        let mut child_env = handle_env.clone();
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, &mut child_env, out);
        }
    }
}

/// Extracts a structured semantic [`BoundInvocation`] (`ui.set(...)`, `profile.write(...)`,
/// `storage.save(...)`, `beginAdvUi()`, `@common.fadeOut(500ms)`), optionally awaited or bound.
pub(super) fn try_parse_invocation(
    source: &str,
    expr: &Expr,
    binding: Option<ResultBinding>,
    stmt_span_override: Option<std::ops::Range<usize>>,
) -> Option<(CommandKind, String, CommandFields)> {
    let (inner, awaited) = if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
        && arguments.is_empty()
        && let ExprKind::Member { object, name } = &callee.kind
        && name == "await"
    {
        (object.as_ref(), true)
    } else {
        (expr, false)
    };

    let ExprKind::Call {
        callee,
        type_arguments,
        arguments,
        trailing_block: None,
    } = &inner.kind
    else {
        return None;
    };

    let base_callee = slice(source, callee.span.start..callee.span.end);
    if base_callee.is_empty() || base_callee.contains('\n') {
        return None;
    }
    let callee_str = if type_arguments.is_empty() {
        base_callee.clone()
    } else {
        let joined = type_arguments
            .iter()
            .map(|t| slice(source, t.span.start..t.span.end))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{base_callee}<{joined}>")
    };
    fn is_callable_path(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::ModuleRef { .. } => true,
            ExprKind::Member { object, .. } => is_callable_path(object),
            _ => false,
        }
    }
    if !is_callable_path(callee) {
        return None;
    }

    let args: Vec<String> = arguments
        .iter()
        .map(|a| slice(source, a.span.start..a.span.end))
        .collect();

    let kind = if base_callee.starts_with("ui.") || base_callee.starts_with("printer.") {
        CommandKind::Ui
    } else if base_callee.starts_with("stage.") {
        CommandKind::Stage
    } else if matches!(base_callee.as_str(), "scene.startShake" | "scene.stopShake") {
        CommandKind::Effect
    } else if base_callee.starts_with("scene.") {
        CommandKind::Picture
    } else if base_callee.starts_with("audio.") || base_callee.starts_with("playback.") {
        CommandKind::Audio
    } else if base_callee.starts_with("storage.") || base_callee.starts_with("profile.") {
        CommandKind::Storage
    } else if matches!(
        base_callee.as_str(),
        "story.sceneTitles" | "story.markScene" | "story.markOrigin"
    ) {
        CommandKind::Navigate
    } else if base_callee == "story.input" {
        CommandKind::ControlFlow
    } else if matches!(
        base_callee.as_str(),
        "say"
            | "sayLine"
            | "presentDialogue"
            | "narrate"
            | "sayWithReading"
            | "sayLineWithReading"
            | "presentDialogueWithReading"
    ) {
        CommandKind::Dialogue
    } else {
        CommandKind::Action
    };

    let ctx = SemanticContext::for_source("", source, None);
    let classified = classify_call(&ctx, source, inner)?;
    let handle_str = binding
        .as_ref()
        .map(|b| b.name.clone())
        .unwrap_or_default();
    let summary = format_action_summary(&callee_str, &args, awaited, &handle_str);
    let statement = stmt_span_override.unwrap_or(expr.span.start..expr.span.end);
    Some((
        kind,
        summary,
        CommandFields::Invoke(BoundInvocation {
            binding,
            operation: classified.operation,
            completion: if awaited {
                CompletionMode::Await
            } else {
                CompletionMode::Direct
            },
            execution: classified.execution,
            spans: Some(InvocationSpans {
                statement,
                operation: inner.span.start..inner.span.end,
                args: classified.arg_spans,
            }),
        }),
    ))
}

fn block_contains_prompt_call(block: &hiraku_script::ast::Block) -> bool {
    block.statements.iter().any(stmt_contains_prompt_call)
}

fn stmt_contains_prompt_call(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(expr) => expr_contains_prompt_call(expr),
        Stmt::Let { value, .. }
        | Stmt::LetTuple { value, .. }
        | Stmt::LetDestructure { value, .. } => expr_contains_prompt_call(value),
        Stmt::Global { value: Some(expr), .. } | Stmt::Return { value: Some(expr), .. } => {
            expr_contains_prompt_call(expr)
        }
        Stmt::Assign { target, value, .. } => {
            expr_contains_prompt_call(target) || expr_contains_prompt_call(value)
        }
        Stmt::While {
            condition, body, ..
        } => expr_contains_prompt_call(condition) || block_contains_prompt_call(body),
        Stmt::WhileLet { clauses, body, .. } => {
            clauses.iter().any(|clause| match clause {
                hiraku_script::IfLetClause::Let { value, .. }
                | hiraku_script::IfLetClause::Condition(value) => expr_contains_prompt_call(value),
            }) || block_contains_prompt_call(body)
        }
        _ => false,
    }
}

fn expr_contains_prompt_call(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            let name = callee_name(callee.as_ref());
            if name == "prompt" {
                return true;
            }
            if arguments.iter().any(|a| expr_contains_prompt_call(&a.value)) {
                return true;
            }
            // Builder-scope awareness: `option("...") { ... }` runs after selection, and nested
            // `choice { ... }` opens an inner choice builder scope; neither belongs to this
            // choice's prompt slot.
            if matches!(name.as_str(), "option" | "choice") {
                return false;
            }
            let callee_has_prompt = match &callee.kind {
                ExprKind::Lambda { body, .. } => block_contains_prompt_call(body),
                _ => expr_contains_prompt_call(callee),
            };
            callee_has_prompt
                || trailing_block
                    .as_ref()
                    .is_some_and(block_contains_prompt_call)
        }
        ExprKind::Block(b) => block_contains_prompt_call(b),
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            expr_contains_prompt_call(condition)
                || block_contains_prompt_call(then_block)
                || else_block
                    .as_ref()
                    .is_some_and(block_contains_prompt_call)
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            clauses.iter().any(|clause| match clause {
                hiraku_script::IfLetClause::Let { value, .. }
                | hiraku_script::IfLetClause::Condition(value) => expr_contains_prompt_call(value),
            }) || block_contains_prompt_call(then_block)
                || else_block
                    .as_ref()
                    .is_some_and(block_contains_prompt_call)
        }
        ExprKind::When { value, arms } => {
            expr_contains_prompt_call(value)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(expr_contains_prompt_call)
                        || block_contains_prompt_call(&arm.body)
                })
        }
        ExprKind::UnaryMinus(e)
        | ExprKind::Not(e)
        | ExprKind::NonNull(e)
        | ExprKind::Cast { value: e, .. }
        | ExprKind::Member { object: e, .. }
        | ExprKind::SafeMember { object: e, .. }
        | ExprKind::TupleIndex { object: e, .. } => expr_contains_prompt_call(e),
        ExprKind::Binary { left, right, .. }
        | ExprKind::Elvis {
            value: left,
            fallback: right,
        } => expr_contains_prompt_call(left) || expr_contains_prompt_call(right),
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            items.iter().any(expr_contains_prompt_call)
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            fields.iter().any(|f| expr_contains_prompt_call(&f.value))
        }
        ExprKind::String { interpolations, .. } => {
            interpolations.iter().any(expr_contains_prompt_call)
        }
        _ => false,
    }
}
