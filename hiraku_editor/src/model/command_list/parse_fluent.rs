use super::handles::HandleTypeEnv;
use super::operations::params_arity_range;
use super::parse::{
    find_chain_all_args_text, find_chain_arg_string, find_chain_arg_text, format_extra_chain,
    has_zero_arg_chain,
};
use super::parse_calls::{collect_audio_call, collect_ui_call};
use super::parse_statements::ExprContext;
use super::source_patch::slice;
use super::summaries::{command_kind_for_fluent, format_fluent_summary};
use super::types::{
    AudioStopAction, CommandFields, CommandItem, CommandKind, FluentModifierCall,
    story_fluent_schema,
};
use super::values::{AudioValues, audio_values};
use super::values::{
    callee_name, expr_as_string, has_repeated_chain_modifier, is_static_actor_position_expr,
    is_static_numeric_or_duration_expr, parse_audio_stop_target,
};
use hiraku_engine::authoring::FluentApiSchema;
use hiraku_script::ast::{Expr, ExprKind};

fn has_comment_in_span(source: &str, span: &std::ops::Range<usize>) -> bool {
    let Some(slice) = source.get(span.clone()) else {
        return false;
    };
    if !slice.contains("//") && !slice.contains("/*") {
        return false;
    }
    let tree = hiraku_script::cst::SyntaxTree::parse(slice);
    tree.tokens.iter().any(|tok| {
        matches!(
            tok.kind,
            hiraku_script::lex::TokenKind::LineComment { .. }
                | hiraku_script::lex::TokenKind::BlockComment { .. }
        )
    })
}

pub(super) fn collect_fluent_chain(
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
            "bg" => {
                let asset_opt = (root_args.len() == 1)
                    .then(|| root_args.first().and_then(|a| expr_as_string(&a.value)))
                    .flatten();
                let asset = asset_opt.clone().unwrap_or_else(|| {
                    root_args
                        .first()
                        .map(|a| slice(source, a.value.span.start..a.value.span.end))
                        .unwrap_or_default()
                });
                let transition = find_chain_arg_text(source, chain, "transition");
                let duration = find_chain_arg_text(source, chain, "time");
                let frame = find_chain_all_args_text(source, chain, "frame");
                let awaited = has_zero_arg_chain(chain, "await");
                let extra_chain = format_extra_chain(source, chain, |m, argc| {
                    matches!(
                        (m, argc),
                        ("transition", 1) | ("time", 1) | ("frame", 1..=5) | ("await", 0)
                    )
                });
                let has_advanced_chain = asset_opt.is_none()
                    || !extra_chain.is_empty()
                    || has_repeated_chain_modifier(chain)
                    || has_comment_in_span(source, &span);
                let has_advanced_chain =
                    has_advanced_chain || has_comment_in_span(source, &span);
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr, handle_env)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: fluent_summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
                let mut summary = format!("back {asset}");
                if !frame.is_empty() {
                    summary.push_str(" [frame]");
                }
                if !transition.is_empty() {
                    summary.push_str(&format!(" ({transition})"));
                }
                if !duration.is_empty() {
                    summary.push_str(&format!(" time:{duration}"));
                }
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Background,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary,
                    raw_source: raw.clone(),
                    fields: if asset_opt.is_none() {
                        CommandFields::Raw { code: raw }
                    } else {
                        CommandFields::Background {
                            asset,
                            transition,
                            duration,
                            frame,
                            extra_chain,
                            awaited,
                        }
                    },
                });
                return None;
            }
            "char" => {
                let name_opt = (root_args.len() == 1)
                    .then(|| root_args.first().and_then(|a| expr_as_string(&a.value)))
                    .flatten();
                let name = name_opt.clone().unwrap_or_else(|| {
                    root_args
                        .first()
                        .map(|a| slice(source, a.value.span.start..a.value.span.end))
                        .unwrap_or_default()
                });
                let pose = find_chain_arg_string(chain, "pose");
                let slot = find_chain_arg_text(source, chain, "at");
                let duration = find_chain_arg_text(source, chain, "time");
                let has_show = has_zero_arg_chain(chain, "show");
                let has_hide = has_zero_arg_chain(chain, "hide");
                let awaited = has_zero_arg_chain(chain, "await");
                let visibility = if has_show && !has_hide {
                    "show".to_string()
                } else if has_hide && !has_show {
                    "hide".to_string()
                } else {
                    String::new()
                };
                let pose_is_nonempty_literal = chain
                    .iter()
                    .skip(1)
                    .filter(|(m, _)| m == "pose")
                    .all(|(_, args)| {
                        args.len() == 1
                            && args[0].label.is_none()
                            && expr_as_string(&args[0].value).is_some_and(|s| !s.is_empty())
                    });
                let at_is_static = chain
                    .iter()
                    .skip(1)
                    .filter(|(m, _)| m == "at")
                    .all(|(_, args)| {
                        args.len() == 1
                            && args[0].label.is_none()
                            && is_static_actor_position_expr(&args[0].value)
                    });
                let time_is_static = chain
                    .iter()
                    .skip(1)
                    .filter(|(m, _)| m == "time")
                    .all(|(_, args)| {
                        args.len() == 1
                            && args[0].label.is_none()
                            && is_static_numeric_or_duration_expr(&args[0].value)
                    });
                let pose_count = chain.iter().skip(1).filter(|(m, _)| m == "pose").count();
                let has_advanced_chain = name_opt.is_none()
                    || (has_show && has_hide)
                    || !pose_is_nonempty_literal
                    || !at_is_static
                    || !time_is_static
                    || pose_count > 1
                    || has_repeated_chain_modifier(chain)
                    || has_comment_in_span(source, &span)
                    || chain.iter().skip(1).any(|(m, args)| {
                        !matches!(
                            (m.as_str(), args.len()),
                            ("pose", 1)
                                | ("at", 1)
                                | ("time", 1)
                                | ("show", 0)
                                | ("hide", 0)
                                | ("await", 0)
                        )
                    });
                let has_advanced_chain =
                    has_advanced_chain || has_comment_in_span(source, &span);
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr, handle_env)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: fluent_summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
                let mut summary = format!("char {name}");
                if !pose.is_empty() {
                    summary.push_str(&format!(".{pose}"));
                }
                if !visibility.is_empty() {
                    summary.push_str(&format!(" {visibility}"));
                }
                if !slot.is_empty() {
                    summary.push_str(&format!(" at:{slot}"));
                }
                if !duration.is_empty() {
                    summary.push_str(&format!(" time:{duration}"));
                }
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Character,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary,
                    raw_source: raw.clone(),
                    fields: if has_advanced_chain {
                        CommandFields::Raw { code: raw }
                    } else {
                        CommandFields::Character {
                            name,
                            pose,
                            slot,
                            visibility,
                            duration,
                            awaited,
                        }
                    },
                });
                return None;
            }
            "bgm" | "sfx" | "voice" => {
                let AudioValues {
                    track,
                    channel,
                    volume,
                    duration,
                    awaited,
                    looped,
                    has_advanced_chain,
                } = audio_values(source, root_name, root_args, chain);
                let has_advanced_chain =
                    has_advanced_chain || has_comment_in_span(source, &span);
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr, handle_env)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: fluent_summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
                let mut summary = format!("{root_name} {track}");
                if !channel.is_empty() {
                    summary.push_str(&format!(" ch:{channel}"));
                }
                if !volume.is_empty() {
                    summary.push_str(&format!(" vol:{volume}"));
                }
                if let Some(lp) = looped {
                    summary.push_str(if lp { " loop" } else { " once" });
                }
                if !duration.is_empty() {
                    summary.push_str(&format!(" time:{duration}"));
                }
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Audio,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary,
                    raw_source: raw.clone(),
                    fields: if has_advanced_chain {
                        CommandFields::Raw { code: raw }
                    } else {
                        CommandFields::Audio {
                            kind: root_name.clone(),
                            track,
                            channel,
                            volume,
                            duration,
                            looped,
                            awaited,
                        }
                    },
                });
                return None;
            }
            "audio.stop" => {
                let target = (root_args.len() == 1)
                    .then(|| {
                        root_args
                            .first()
                            .and_then(|a| parse_audio_stop_target(&a.value))
                    })
                    .flatten();
                let duration = find_chain_arg_text(source, chain, "time");
                let awaited = has_zero_arg_chain(chain, "await");
                let has_advanced_chain = target.is_none()
                    || has_repeated_chain_modifier(chain)
                    || has_comment_in_span(source, &span)
                    || chain.iter().skip(1).any(|(m, args)| {
                        !matches!((m.as_str(), args.len()), ("time", 1) | ("await", 0))
                    });
                let has_advanced_chain =
                    has_advanced_chain || has_comment_in_span(source, &span);
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr, handle_env)
                {
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: fluent_summary,
                        raw_source: raw,
                        fields,
                    });
                    return None;
                }
                let target_summary = match &target {
                    Some((true, _)) => "bgm".to_string(),
                    Some((false, ch)) => format!("channel \"{ch}\""),
                    None => root_args
                        .first()
                        .map(|a| slice(source, a.value.span.start..a.value.span.end))
                        .unwrap_or_default(),
                };
                let mut summary = format!("stop {target_summary}");
                if !duration.is_empty() {
                    summary.push_str(&format!(" time:{duration}"));
                }
                if awaited {
                    summary.push_str(" await");
                }
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Audio,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary,
                    raw_source: raw.clone(),
                    fields: if has_advanced_chain {
                        CommandFields::Raw { code: raw }
                    } else {
                        let (is_bgm, channel) = target.unwrap();
                        CommandFields::AudioStop {
                            action: if is_bgm {
                                AudioStopAction::StopBgm
                            } else {
                                AudioStopAction::StopNamed
                            },
                            channel,
                            duration,
                            awaited,
                        }
                    },
                });
                return None;
            }
            "audio.stopVoice" | "audio.pauseVoice" | "audio.resumeVoice" => {
                if chain.len() == 1 && root_args.is_empty() {
                    let (action, summary) = match root_name.as_str() {
                        "audio.pauseVoice" => (AudioStopAction::PauseVoice, "pause voice"),
                        "audio.resumeVoice" => (AudioStopAction::ResumeVoice, "resume voice"),
                        _ => (AudioStopAction::StopVoice, "stop voice"),
                    };
                    out.push(CommandItem {
                        id: 0,
                        indent,
                        kind: CommandKind::Audio,
                        span,
                        line: line_idx.line_at(expr.span.start),
                        summary: summary.to_string(),
                        raw_source: raw,
                        fields: CommandFields::AudioStop {
                            action,
                            channel: String::new(),
                            duration: String::new(),
                            awaited: false,
                        },
                    });
                    return None;
                }
            }
            name if name.starts_with("audio.") => return collect_audio_call(ctx, raw, out),
            "delay" => {
                let duration = find_chain_arg_text(source, chain, "time");
                let unscaled = has_zero_arg_chain(chain, "unscaled");
                let interruptible = has_zero_arg_chain(chain, "interruptible");
                let awaited = has_zero_arg_chain(chain, "await");
                let has_advanced_chain = !root_args.is_empty()
                    || chain.iter().skip(1).any(|(m, args)| {
                        !matches!(
                            (m.as_str(), args.len()),
                            ("time", 1) | ("unscaled", 0) | ("interruptible", 0) | ("await", 0)
                        )
                    });
                let mut summary = format!(
                    "wait {}",
                    if duration.is_empty() { "0s" } else { &duration }
                );
                if interruptible {
                    summary.push_str(" (interruptible)");
                }
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Wait,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary,
                    raw_source: raw.clone(),
                    fields: if has_advanced_chain {
                        CommandFields::Raw { code: raw }
                    } else {
                        CommandFields::Wait {
                            duration,
                            unscaled,
                            interruptible,
                            awaited,
                        }
                    },
                });
                return None;
            }
            "story.goto" | "story.call" => {
                let is_call = root_name == "story.call";
                let target_opt = root_args
                    .first()
                    .and_then(|a| super::super::graph::extract_nav_target(&a.value));
                let target = target_opt.clone().unwrap_or_else(|| {
                    root_args
                        .first()
                        .map(|a| slice(source, a.value.span.start..a.value.span.end))
                        .unwrap_or_default()
                });
                let reset = root_args
                    .get(1)
                    .map(|a| slice(source, a.value.span.start..a.value.span.end))
                    .unwrap_or_default();
                let has_advanced_chain =
                    chain.len() > 1 || root_args.len() > 2 || target_opt.is_none();
                let verb = if is_call { "call" } else { "goto" };
                let summary_target = if target.trim().is_empty() {
                    "(unconnected)"
                } else {
                    target.as_str()
                };
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Navigate,
                    span,
                    line: line_idx.line_at(expr.span.start),
                    summary: format!("{verb} {summary_target}"),
                    raw_source: raw.clone(),
                    fields: if has_advanced_chain {
                        CommandFields::Raw { code: raw }
                    } else {
                        CommandFields::Navigate {
                            is_call,
                            target,
                            reset,
                        }
                    },
                });
                return None;
            }
            name if name.starts_with("ui.") || name.starts_with("printer.") => {
                return collect_ui_call(ctx, raw, out);
            }
            _ => {}
        }
    }
    Some(raw)
}

fn validate_fluent_chain(
    schema: &FluentApiSchema,
    initial_builder: &str,
    modifiers: &[FluentModifierCall],
) -> bool {
    let mut current_builder = initial_builder;
    for m in modifiers {
        let Some(builder) = schema.builder(current_builder) else {
            return false;
        };
        let Some(method) = builder.methods.iter().find(|entry| entry.name == m.method) else {
            return false;
        };
        let (min_m, max_m) = params_arity_range(&method.params);
        if m.args.len() < min_m || m.args.len() > max_m {
            return false;
        }
        current_builder = method.return_type.as_str();
    }
    true
}

pub(super) fn try_parse_fluent_call(
    source: &str,
    expr: &Expr,
    handle_env: &HandleTypeEnv,
) -> Option<(CommandKind, String, CommandFields)> {
    let schema = story_fluent_schema();
    let mut rev_modifiers: Vec<FluentModifierCall> = Vec::new();
    let mut cur = expr;

    loop {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } = &cur.kind
        else {
            break;
        };
        if trailing_block.is_some() {
            return None;
        }
        let callee_str = callee_name(callee);
        if !callee_str.is_empty()
            && let Some(ctor) = schema.constructor(&callee_str)
        {
            // B2 safety guard: non-builder Unit/Never namespace calls belong in Invoke, never FluentCall.
            if matches!(ctor.builder_type.as_str(), "Unit" | "Never") {
                return None;
            }
            let (min_args, max_args) = params_arity_range(&ctor.params);
            if arguments.len() < min_args || arguments.len() > max_args {
                return None;
            }
            let root_args: Vec<String> = arguments
                .iter()
                .map(|a| slice(source, a.value.span.start..a.value.span.end))
                .collect();
            let modifiers: Vec<FluentModifierCall> = rev_modifiers.into_iter().rev().collect();

            if !validate_fluent_chain(schema, &ctor.builder_type, &modifiers) {
                return None;
            }

            let kind = command_kind_for_fluent(&ctor.builder_type, &callee_str);
            let summary = format_fluent_summary(&callee_str, false, &root_args, &modifiers);
            return Some((
                kind,
                summary,
                CommandFields::FluentCall {
                    root_callee: callee_str,
                    receiver_is_var: false,
                    builder_type: ctor.builder_type.clone(),
                    root_args,
                    modifiers,
                    handle_name: String::new(),
                },
            ));
        }

        if let ExprKind::Member { object, name } = &callee.kind {
            let args: Vec<String> = arguments
                .iter()
                .map(|a| slice(source, a.value.span.start..a.value.span.end))
                .collect();
            rev_modifiers.push(FluentModifierCall {
                method: name.clone(),
                args,
            });
            cur = object;
        } else {
            return None;
        }
    }

    if let ExprKind::Ident(var_name) = &cur.kind
        && !rev_modifiers.is_empty()
        && !matches!(
            var_name.as_str(),
            "story"
                | "scene"
                | "audio"
                | "ui"
                | "storage"
                | "stage"
                | "clock"
                | "movie"
                | "printer"
                | "profile"
                | "playback"
                | "display"
                | "intrinsics"
                | "dialogue"
                | "physics"
                | "system"
        )
    {
        let modifiers: Vec<FluentModifierCall> = rev_modifiers.into_iter().rev().collect();

        // B1: Resolve receiver handle type from tracked `let`/`var`/`global`/`fn` bindings first,
        // then fall back to `Actor` (for imported cast handles), then uniquely matching handle types
        // among `["Stage", "Countdown", "MountedUi"]`.
        let resolved_builder: Option<String> = if let Some(tracked) = handle_env.get(var_name) {
            validate_fluent_chain(schema, tracked, &modifiers).then(|| tracked.clone())
        } else if validate_fluent_chain(schema, "Actor", &modifiers) {
            Some("Actor".to_string())
        } else {
            let candidates: Vec<&str> = ["Stage", "Countdown", "MountedUi"]
                .into_iter()
                .filter(|&ty| validate_fluent_chain(schema, ty, &modifiers))
                .collect();
            if candidates.len() == 1 {
                Some(candidates[0].to_string())
            } else {
                None
            }
        };

        let builder_type = resolved_builder?;
        let kind = command_kind_for_fluent(&builder_type, var_name);
        let summary = format_fluent_summary(var_name, true, &[], &modifiers);
        return Some((
            kind,
            summary,
            CommandFields::FluentCall {
                root_callee: var_name.clone(),
                receiver_is_var: true,
                builder_type,
                root_args: Vec::new(),
                modifiers,
                handle_name: String::new(),
            },
        ));
    }

    None
}
