use super::parse::{extract_option_chain, find_chain_arg_text};
use super::parse_fluent::try_parse_fluent_call;
use super::parse_statements::{ExprContext, collect_stmt};
use super::source_patch::slice;
use super::summaries::format_action_summary;
use super::types::{CommandFields, CommandItem, CommandKind};
use super::values::{callee_name, expr_as_string};
use hiraku_script::ast::{Expr, ExprKind};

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
    // B3: Try FluentCall BEFORE ActionCall so `printer.hide()` and `ui.mount(...)`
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
    if let Some((kind, summary, fields)) = try_parse_action_call(source, expr, None) {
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
    if let Some((kind, summary, fields)) = try_parse_action_call(source, expr, None) {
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
    // 2. Choice block (`choice { ... }` or `choice("Prompt") { ... }`)
    //    and ChoiceOption (`option("Label") { ... }`, optionally chained with `.enable(cond)` / `.params(val)`).
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && callee_name(callee) == "choice"
    {
        let prompt = arguments
            .first()
            .and_then(|a| expr_as_string(&a.value))
            .unwrap_or_default();
        let summary = if prompt.is_empty() {
            format!("choice ({} options)", block.statements.len())
        } else {
            format!("choice \"{prompt}\"")
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::Choice,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::Choice { prompt },
        });
        let mut child_env = handle_env.clone();
        for child in &block.statements {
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
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && matches!(
            callee_name(callee).as_str(),
            "story.withClickSkip" | "story.withInput" | "ui.withRole"
        )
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
                format!("ui.withRole({}) ({count})", args.join(", "))
            };
            (CommandKind::Ui, summary)
        } else if args.is_empty() {
            (CommandKind::ControlFlow, format!("{callee_str} ({count})"))
        } else {
            (
                CommandKind::ControlFlow,
                format!("{callee_str}({}) ({count})", args.join(", ")),
            )
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::ScopedBlock {
                callee: callee_str,
                args,
            },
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
    if let Some((kind, summary, fields)) = try_parse_action_call(source, expr, None) {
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

/// Extracts a general single call (`ui.set(...)`, `printer.hide().await()`, `profile.write(...)`,
/// `beginAdvUi()`, `@common.fadeOut(500ms)`), optionally awaited or bound to `handle_name`.
pub(super) fn try_parse_action_call(
    source: &str,
    expr: &Expr,
    handle_name: Option<String>,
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
        arguments,
        trailing_block: None,
        ..
    } = &inner.kind
    else {
        return None;
    };

    let callee_str = slice(source, callee.span.start..callee.span.end);
    if callee_str.is_empty() || callee_str.contains('\n') {
        return None;
    }
    // Reject chained calls on non-path receivers like `foo().bar()` (handled by FluentCall or Raw)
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
        .map(|a| slice(source, a.value.span.start..a.value.span.end))
        .collect();

    let kind = if callee_str.starts_with("ui.") || callee_str.starts_with("printer.") {
        CommandKind::Ui
    } else if callee_str.starts_with("stage.") {
        CommandKind::Stage
    } else if matches!(callee_str.as_str(), "scene.startShake" | "scene.stopShake") {
        CommandKind::Effect
    } else if callee_str.starts_with("scene.") {
        CommandKind::Picture
    } else if callee_str.starts_with("audio.") || callee_str.starts_with("playback.") {
        CommandKind::Audio
    } else if callee_str.starts_with("storage.") || callee_str.starts_with("profile.") {
        CommandKind::Storage
    } else if matches!(
        callee_str.as_str(),
        "story.sceneTitles" | "story.markScene" | "story.markOrigin"
    ) {
        CommandKind::Navigate
    } else if callee_str == "story.input" {
        CommandKind::ControlFlow
    } else if matches!(
        callee_str.as_str(),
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

    let handle_str = handle_name.unwrap_or_default();
    let summary = format_action_summary(&callee_str, &args, awaited, &handle_str);
    Some((
        kind,
        summary,
        CommandFields::ActionCall {
            callee: callee_str,
            args,
            awaited,
            handle_name: handle_str,
        },
    ))
}
