use super::parse_calls::try_parse_invocation;
use super::parse_fluent::try_parse_fluent_call;
use super::parse_statements::ExprContext;
use super::source_patch::slice;
use super::types::{CommandFields, CommandItem, CommandKind, DialogueMode};
use super::values::{expr_as_ident_path, expr_as_string};
use hiraku_script::ast::{BinaryOp, ExprKind};

pub(super) fn collect_dialogue(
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
    // 1. Dialogue: `"Speaker": "Text"`, `actor: "Text"`, `...: "Text"`, `actor.pose(...): "Text"`, or standalone `"Narration"`
    if let ExprKind::Binary {
        left,
        op: BinaryOp::Colon,
        right,
    } = &expr.kind
    {
        let right_str = expr_as_string(right);
        if matches!(left.kind, ExprKind::Ellipsis)
            && let Some(t) = right_str.clone()
        {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Dialogue,
                span,
                line: line_idx.line_at(expr.span.start),
                summary: format!("...: {t}"),
                raw_source: raw,
                fields: CommandFields::Dialogue {
                    mode: DialogueMode::Continue,
                    speaker: String::new(),
                    speaker_is_ident: false,
                    text: t,
                    reading: String::new(),
                    language: String::new(),
                    reading_summary: String::new(),
                },
            });
            return None;
        }
        let left_str = expr_as_string(left);
        let speaker_ident = expr_as_ident_path(left);
        let actor_chain_src = (left_str.is_none() && speaker_ident.is_none())
            .then(|| {
                try_parse_fluent_call(source, left, handle_env).and_then(|(_, _, fields)| {
                    if let CommandFields::FluentCall { builder_type, .. } = fields
                        && builder_type.starts_with("Actor")
                    {
                        Some(slice(source, left.span.start..left.span.end))
                    } else {
                        None
                    }
                })
            })
            .flatten();
        let speaker = left_str
            .clone()
            .or_else(|| speaker_ident.clone())
            .or_else(|| actor_chain_src.clone())
            .unwrap_or_else(|| slice(source, left.span.start..left.span.end));
        let text = right_str
            .clone()
            .unwrap_or_else(|| slice(source, right.span.start..right.span.end));
        let summary = if speaker.is_empty() {
            text.clone()
        } else {
            format!("{speaker}: {text}")
        };
        let fields = match (left_str, speaker_ident, actor_chain_src, right_str) {
            (Some(s), _, _, Some(t)) => CommandFields::Dialogue {
                mode: DialogueMode::Speak,
                speaker: s,
                speaker_is_ident: false,
                text: t,
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            },
            (None, Some(ident), _, Some(t)) => CommandFields::Dialogue {
                mode: DialogueMode::Speak,
                speaker: ident,
                speaker_is_ident: true,
                text: t,
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            },
            (None, None, Some(chain_src), Some(t)) => CommandFields::Dialogue {
                mode: DialogueMode::ActorSpeak,
                speaker: chain_src,
                speaker_is_ident: true,
                text: t,
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            },
            _ => CommandFields::Raw { code: raw.clone() },
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::Dialogue,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields,
        });
        return None;
    }

    if let ExprKind::String { value, .. } = &expr.kind {
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::Dialogue,
            span,
            line: line_idx.line_at(expr.span.start),
            summary: value.clone(),
            raw_source: raw,
            fields: CommandFields::Dialogue {
                mode: DialogueMode::Speak,
                speaker: String::new(),
                speaker_is_ident: false,
                text: value.clone(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            },
        });
        return None;
    }
    Some(raw)
}

pub(super) fn collect_dialogue_call(
    ctx: ExprContext<'_>,
    chain: &[(String, &[hiraku_script::ast::Argument])],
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
    if let Some((root_name, root_args)) = chain.first() {
        match root_name.as_str() {
            "narrate" => {
                if chain.len() == 1
                    && root_args.len() == 1
                    && let Some(t) = expr_as_string(&root_args[0].value)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind: CommandKind::Dialogue,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: t.clone(),
                        raw_source: raw,
                        fields: CommandFields::Dialogue {
                            mode: DialogueMode::Narrate,
                            speaker: String::new(),
                            speaker_is_ident: false,
                            text: t,
                            reading: String::new(),
                            language: String::new(),
                            reading_summary: String::new(),
                        },
                    });
                    return None;
                }
                if let Some((_, summary, fields)) =
                    try_parse_invocation(source, expr, None, None)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind: CommandKind::Dialogue,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
            }
            "sayWithReading" | "sayLineWithReading" | "presentDialogueWithReading" => {
                let mode = match root_name.as_str() {
                    "sayLineWithReading" => DialogueMode::SayLineWithReading,
                    "presentDialogueWithReading" => DialogueMode::PresentWithReading,
                    _ => DialogueMode::SayWithReading,
                };
                if chain.len() == 1 && root_args.len() == 5 {
                    let sp_str = expr_as_string(&root_args[0].value);
                    let sp_ident = expr_as_ident_path(&root_args[0].value);
                    let text_opt = expr_as_string(&root_args[1].value);
                    let reading_opt = expr_as_string(&root_args[2].value);
                    let lang_opt = expr_as_string(&root_args[3].value);
                    let sum_opt = match &root_args[4].value.kind {
                        ExprKind::Null => Some(String::new()),
                        ExprKind::String { value, .. } => Some(value.clone()),
                        _ => None,
                    };
                    if let (Some(text), Some(reading), Some(language), Some(reading_summary)) =
                        (text_opt, reading_opt, lang_opt, sum_opt)
                        && (sp_str.is_some() || sp_ident.is_some())
                    {
                        let (speaker, speaker_is_ident) = match sp_str {
                            Some(s) => (s, false),
                            None => (sp_ident.unwrap(), true),
                        };
                        let summary = if speaker.is_empty() {
                            text.clone()
                        } else {
                            format!("{speaker}: {text}")
                        };
                        out.push(CommandItem {
                            id: 0,
                            indent,
                            kind: CommandKind::Dialogue,
                            span,
                            line: line_idx.line_at(expr.span.start),
                            summary,
                            raw_source: raw,
                            fields: CommandFields::Dialogue {
                                mode,
                                speaker,
                                speaker_is_ident,
                                text,
                                reading,
                                language,
                                reading_summary,
                            },
                        });
                        return None;
                    }
                }
                if let Some((_, summary, fields)) =
                    try_parse_invocation(source, expr, None, None)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind: CommandKind::Dialogue,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
            }
            "say" | "sayLine" | "presentDialogue" => {
                let speaker = root_args
                    .first()
                    .and_then(|a| expr_as_string(&a.value))
                    .unwrap_or_default();
                let text = root_args
                    .get(1)
                    .and_then(|a| expr_as_string(&a.value))
                    .unwrap_or_default();
                let summary = if speaker.is_empty() && text.is_empty() {
                    raw.lines().next().unwrap_or("").trim().to_string()
                } else if speaker.is_empty() {
                    text.clone()
                } else {
                    format!("{speaker}: {text}")
                };
                if let Some((_, fluent_summary, fields)) =
                    try_parse_fluent_call(source, expr, handle_env)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind: CommandKind::Dialogue,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: if speaker.is_empty() && text.is_empty() {
                            fluent_summary
                        } else {
                            summary
                        },
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
                if let Some((_, _, fields)) = try_parse_invocation(source, expr, None, None) {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind: CommandKind::Dialogue,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Dialogue,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary,
                    raw_source: raw.clone(),
                    fields: CommandFields::Raw { code: raw },
                });
                return None;
            }
            _ => {}
        }
    }
    Some(raw)
}
