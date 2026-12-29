use std::ops::Range;

use hiraku_script::ast::{Expr, ExprKind, Stmt};

use super::semantic::{EditPlan, ProtectedSpan, SourcePatch};
use super::source_patch::{
    escape_hks_string, extract_balanced_brace_slice, find_matching_brace,
    find_top_level_open_brace, patch_root_call_first_string_arg,
};
use super::types::{
    AsyncExecMode, AudioStopAction, CommandFields, CommandItem, DialogueMode, FluentModifierCall,
};
use super::values::callee_name;

fn try_patch_fluent_call_args_in_place(
    old_slice: &str,
    root_callee: &str,
    receiver_is_var: bool,
    root_args: &[String],
    modifiers: &[FluentModifierCall],
    handle_name: &str,
) -> Option<String> {
    let probe = format!("{old_slice}\n");
    let program = hiraku_script::parse_program(&probe).ok()?;
    if program.statements.len() != 1 {
        return None;
    }
    let root_expr: &Expr = match &program.statements[0] {
        Stmt::Expr(expr) if handle_name.trim().is_empty() => expr,
        Stmt::Let {
            name,
            mutable: false,
            type_annotation: None,
            value,
            ..
        } if name == handle_name.trim() && !handle_name.trim().is_empty() => value,
        _ => return None,
    };

    let mut rev_mod_spans: Vec<(String, Vec<Range<usize>>)> = Vec::new();
    let mut cur = root_expr;
    for _ in 0..modifiers.len() {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } = &cur.kind
        else {
            return None;
        };
        let ExprKind::Member { object, name } = &callee.kind else {
            return None;
        };
        let arg_spans: Vec<Range<usize>> = arguments
            .iter()
            .map(|a| a.value.span.start..a.value.span.end)
            .collect();
        rev_mod_spans.push((name.clone(), arg_spans));
        cur = object;
    }
    rev_mod_spans.reverse();

    let root_arg_spans: Vec<Range<usize>> = if receiver_is_var {
        let ExprKind::Ident(ident) = &cur.kind else {
            return None;
        };
        if ident != root_callee.trim() || !root_args.is_empty() {
            return None;
        }
        Vec::new()
    } else {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } = &cur.kind
        else {
            return None;
        };
        if callee_name(callee) != root_callee.trim() || arguments.len() != root_args.len() {
            return None;
        }
        arguments
            .iter()
            .map(|a| a.value.span.start..a.value.span.end)
            .collect()
    };

    let mut plan = EditPlan::default();
    for (span, new_val) in root_arg_spans.into_iter().zip(root_args.iter()) {
        let old_val = old_slice.get(span.clone())?;
        if old_val == new_val.as_str() {
            plan.protected_spans.push(ProtectedSpan {
                range: span,
                expected_text: old_val.to_string(),
            });
        } else {
            plan.push(SourcePatch::replace(span, new_val.clone()));
        }
    }

    for (mod_call, (ast_method, arg_spans)) in modifiers.iter().zip(rev_mod_spans.into_iter()) {
        if ast_method != mod_call.method.trim() || arg_spans.len() != mod_call.args.len() {
            return None;
        }
        for (span, new_val) in arg_spans.into_iter().zip(mod_call.args.iter()) {
            let old_val = old_slice.get(span.clone())?;
            if old_val == new_val.as_str() {
                plan.protected_spans.push(ProtectedSpan {
                    range: span,
                    expected_text: old_val.to_string(),
                });
            } else {
                plan.push(SourcePatch::replace(span, new_val.clone()));
            }
        }
    }

    if plan.is_empty() {
        Some(old_slice.to_string())
    } else {
        plan.apply_validated(old_slice).ok()
    }
}

/// Surgically patches an existing compact `char("...")` statement in place on its parsed AST/CST
/// chain so existing modifier ordering (e.g. `char("Hero").hide().time(200ms)`) and untouched
/// links survive byte-for-byte without reordering or dropping siblings (Astra P0-A).
fn try_patch_compact_character_in_place(
    old_slice: &str,
    old_fields: &CommandFields,
    name: &str,
    pose: &str,
    slot: &str,
    visibility: &str,
    duration: &str,
    awaited: bool,
) -> Option<String> {
    let probe = format!("{old_slice}\n");
    let tree = hiraku_script::cst::SyntaxTree::parse(probe.as_str());
    if !tree.errors.is_empty() {
        return None;
    }
    let program = tree.ast.as_ref()?;
    if program.statements.len() != 1 {
        return None;
    }
    let Stmt::Expr(top_expr) = &program.statements[0] else {
        return None;
    };

    struct LinkInfo {
        method: String,
        link_range: Range<usize>,
        arg_range: Option<Range<usize>>,
    }

    let mut rev_links: Vec<LinkInfo> = Vec::new();
    let mut cur = top_expr;
    let (root_call_end, root_arg_range) = loop {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } = &cur.kind
        else {
            return None;
        };
        match &callee.kind {
            ExprKind::Member { object, name: m_name } => {
                let dot_tok = tree.tokens.iter().find(|t| {
                    t.kind == hiraku_script::lex::TokenKind::Dot
                        && t.span.start >= object.span.end
                        && t.span.end <= callee.span.end
                })?;
                if arguments.len() > 1 {
                    return None;
                }
                rev_links.push(LinkInfo {
                    method: m_name.clone(),
                    link_range: dot_tok.span.start..cur.span.end,
                    arg_range: arguments.first().map(|a| a.value.span.range()),
                });
                cur = object.as_ref();
            }
            ExprKind::Ident(fn_name) if fn_name == "char" && arguments.len() == 1 => {
                break (cur.span.end, arguments[0].value.span.range());
            }
            _ => return None,
        }
    };
    rev_links.reverse();

    // Refuse in-place compact rewrite if any modifier appears more than once or is unrecognized.
    for (idx, l) in rev_links.iter().enumerate() {
        if !matches!(
            l.method.as_str(),
            "pose" | "at" | "show" | "hide" | "time" | "await"
        ) {
            return None;
        }
        if rev_links[idx + 1..].iter().any(|o| o.method == l.method) {
            return None;
        }
        if matches!(l.method.as_str(), "show" | "hide")
            && rev_links[idx + 1..]
                .iter()
                .any(|o| matches!(o.method.as_str(), "show" | "hide"))
        {
            return None;
        }
    }

    let (name_changed, pose_changed, slot_changed, dur_changed) = match old_fields {
        CommandFields::Character {
            name: old_name,
            pose: old_pose,
            slot: old_slot,
            duration: old_dur,
            ..
        } => (
            name != old_name,
            pose != old_pose,
            slot != old_slot,
            duration != old_dur,
        ),
        _ => (true, true, true, true),
    };

    let mut plan = EditPlan::default();
    if name_changed {
        let new_name_lit = format!("\"{}\"", escape_hks_string(name.trim()));
        if old_slice.get(root_arg_range.clone())? != new_name_lit {
            plan.push(SourcePatch::replace(root_arg_range, new_name_lit));
        }
    } else if let Some(orig) = old_slice.get(root_arg_range.clone()) {
        plan.protected_spans.push(ProtectedSpan {
            range: root_arg_range,
            expected_text: orig.to_string(),
        });
    }

    // Never `.trim()` `pose` — leading/trailing spaces in `.pose(" smile ")` are runtime-significant!
    let desired_pose = (!pose.is_empty()).then(|| format!("\"{}\"", escape_hks_string(pose)));
    let desired_slot = (!slot.trim().is_empty()).then(|| slot.trim().to_string());
    let desired_vis = match visibility.trim() {
        "show" => Some("show"),
        "hide" => Some("hide"),
        _ => None,
    };
    let desired_dur = (!duration.trim().is_empty()).then(|| duration.trim().to_string());

    let mut saw_pose = false;
    let mut saw_at = false;
    let mut saw_vis = false;
    let mut saw_time = false;
    let mut saw_await = false;
    let mut await_dot_start: Option<usize> = None;

    for link in &rev_links {
        match link.method.as_str() {
            "pose" => {
                saw_pose = true;
                if !pose_changed {
                    if let Some(orig) = old_slice.get(link.link_range.clone()) {
                        plan.protected_spans.push(ProtectedSpan {
                            range: link.link_range.clone(),
                            expected_text: orig.to_string(),
                        });
                    }
                    continue;
                }
                match (&desired_pose, &link.arg_range) {
                    (Some(val), Some(ar)) => {
                        if old_slice.get(ar.clone())? != val {
                            plan.push(SourcePatch::replace(ar.clone(), val.clone()));
                        }
                    }
                    (None, _) => plan.push(SourcePatch::replace(link.link_range.clone(), "")),
                    _ => return None,
                }
            }
            "at" => {
                saw_at = true;
                if !slot_changed {
                    if let Some(orig) = old_slice.get(link.link_range.clone()) {
                        plan.protected_spans.push(ProtectedSpan {
                            range: link.link_range.clone(),
                            expected_text: orig.to_string(),
                        });
                    }
                    continue;
                }
                match (&desired_slot, &link.arg_range) {
                    (Some(val), Some(ar)) => {
                        if old_slice.get(ar.clone())? != val {
                            plan.push(SourcePatch::replace(ar.clone(), val.clone()));
                        }
                    }
                    (None, _) => plan.push(SourcePatch::replace(link.link_range.clone(), "")),
                    _ => return None,
                }
            }
            "show" | "hide" => {
                saw_vis = true;
                match desired_vis {
                    Some(v) if v == link.method => {}
                    Some(v) => {
                        plan.push(SourcePatch::replace(
                            link.link_range.clone(),
                            format!(".{v}()"),
                        ));
                    }
                    None => plan.push(SourcePatch::replace(link.link_range.clone(), "")),
                }
            }
            "time" => {
                saw_time = true;
                if !dur_changed {
                    if let Some(orig) = old_slice.get(link.link_range.clone()) {
                        plan.protected_spans.push(ProtectedSpan {
                            range: link.link_range.clone(),
                            expected_text: orig.to_string(),
                        });
                    }
                    continue;
                }
                match (&desired_dur, &link.arg_range) {
                    (Some(val), Some(ar)) => {
                        if old_slice.get(ar.clone())? != val {
                            plan.push(SourcePatch::replace(ar.clone(), val.clone()));
                        }
                    }
                    (None, _) => plan.push(SourcePatch::replace(link.link_range.clone(), "")),
                    _ => return None,
                }
            }
            "await" => {
                saw_await = true;
                await_dot_start = Some(link.link_range.start);
                if !awaited {
                    plan.push(SourcePatch::replace(link.link_range.clone(), ""));
                }
            }
            _ => return None,
        }
    }

    // Insert newly added modifiers while preserving existing link order:
    // `.pose(...)` inserts right after `char("...")`; `.at(...)`, `.show()`/`.hide()`, `.time(...)`
    // insert right before `.await()` (or at the end of the chain); `.await()` appends at the end.
    if !saw_pose
        && let Some(val) = desired_pose
    {
        plan.push(SourcePatch::insert(root_call_end, format!(".pose({val})")));
    }

    let mut before_await_suffix = String::new();
    if !saw_at
        && let Some(val) = desired_slot
    {
        before_await_suffix.push_str(&format!(".at({val})"));
    }
    if !saw_vis
        && let Some(v) = desired_vis
    {
        before_await_suffix.push_str(&format!(".{v}()"));
    }
    if !saw_time
        && let Some(val) = desired_dur
    {
        before_await_suffix.push_str(&format!(".time({val})"));
    }

    let chain_end = rev_links
        .last()
        .map(|l| l.link_range.end)
        .unwrap_or(root_call_end);

    if let Some(aw_pos) = await_dot_start {
        if !before_await_suffix.is_empty() {
            if awaited {
                plan.push(SourcePatch::insert(aw_pos, before_await_suffix));
            } else {
                // `aw_pos..chain_end` is already being deleted; replace it with `before_await_suffix`!
                if let Some(p) = plan
                    .patches
                    .iter_mut()
                    .find(|p| p.range.start == aw_pos && p.replacement.is_empty())
                {
                    p.replacement = before_await_suffix;
                }
            }
        }
    } else {
        if !saw_await && awaited {
            before_await_suffix.push_str(".await()");
        }
        if !before_await_suffix.is_empty() {
            plan.push(SourcePatch::insert(chain_end, before_await_suffix));
        }
    }

    if plan.is_empty() {
        Some(old_slice.to_string())
    } else {
        plan.apply_validated(old_slice).ok()
    }
}

/// Renders the updated `.hks` statement text for `item` with `fields`, without splicing it
/// into the full document buffer.
pub fn render_command_replacement(
    source: &str,
    item: &CommandItem,
    fields: &CommandFields,
) -> Option<String> {
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }

    let replacement = match fields {
        CommandFields::Comment { text } => {
            let clean = text.replace('\n', " ");
            format!("// {clean}")
        }
        CommandFields::Dialogue {
            mode,
            speaker,
            speaker_is_ident,
            text,
            reading,
            language,
            reading_summary,
        } => {
            let esc_text = escape_hks_string(text);
            match mode {
                DialogueMode::Speak => {
                    if speaker.trim().is_empty() {
                        format!("\"{esc_text}\"")
                    } else if *speaker_is_ident {
                        format!("{}: \"{esc_text}\"", speaker.trim())
                    } else {
                        let esc_speaker = escape_hks_string(speaker.trim());
                        format!("\"{esc_speaker}\": \"{esc_text}\"")
                    }
                }
                DialogueMode::Continue => format!("...: \"{esc_text}\""),
                DialogueMode::Narrate => format!("narrate(\"{esc_text}\")"),
                DialogueMode::ActorSpeak => format!("{}: \"{esc_text}\"", speaker.trim()),
                DialogueMode::SayWithReading
                | DialogueMode::SayLineWithReading
                | DialogueMode::PresentWithReading => {
                    let fn_name = match mode {
                        DialogueMode::SayLineWithReading => "sayLineWithReading",
                        DialogueMode::PresentWithReading => "presentDialogueWithReading",
                        _ => "sayWithReading",
                    };
                    let sp_arg = if *speaker_is_ident && !speaker.trim().is_empty() {
                        speaker.trim().to_string()
                    } else {
                        format!("\"{}\"", escape_hks_string(speaker.trim()))
                    };
                    let esc_reading = escape_hks_string(reading);
                    let esc_lang = escape_hks_string(language.trim());
                    let sum_arg = if reading_summary.trim().is_empty()
                        || reading_summary.trim() == "null"
                    {
                        "null".to_string()
                    } else {
                        format!("\"{}\"", escape_hks_string(reading_summary))
                    };
                    format!("{fn_name}({sp_arg}, \"{esc_text}\", \"{esc_reading}\", \"{esc_lang}\", {sum_arg})")
                }
            }
        }
        CommandFields::Background {
            asset,
            transition,
            duration,
            frame,
            extra_chain,
            awaited,
        } => {
            // Surgical in-place replacement when only the asset ID changed:
            // preserves `.frame(...)`, `.transition(...)`, `.time(...)`, extra modifiers,
            // whitespace, and original call order byte-for-byte.
            if let CommandFields::Background {
                transition: old_tr,
                duration: old_dur,
                frame: old_frame,
                extra_chain: old_extra,
                awaited: old_aw,
                ..
            } = &item.fields
                && transition == old_tr
                && duration == old_dur
                && frame == old_frame
                && extra_chain == old_extra
                && awaited == old_aw
                && let Some(patched) =
                    patch_root_call_first_string_arg(&source[item.span.clone()], asset.trim())
            {
                patched
            } else {
                let mut s = format!("bg(\"{}\")", escape_hks_string(asset.trim()));
                if !frame.trim().is_empty() {
                    s.push_str(&format!(".frame({})", frame.trim()));
                }
                if !transition.trim().is_empty() {
                    s.push_str(&format!(".transition({})", transition.trim()));
                }
                if !duration.trim().is_empty() {
                    s.push_str(&format!(".time({})", duration.trim()));
                }
                if !extra_chain.trim().is_empty() {
                    s.push_str(extra_chain.trim());
                }
                if *awaited {
                    s.push_str(".await()");
                }
                s
            }
        }
        CommandFields::Character {
            name,
            pose,
            slot,
            visibility,
            duration,
            awaited,
        } => {
            if let Some(patched) = try_patch_compact_character_in_place(
                &source[item.span.clone()],
                &item.fields,
                name,
                pose,
                slot,
                visibility,
                duration,
                *awaited,
            ) {
                patched
            } else {
                let mut s = format!("char(\"{}\")", escape_hks_string(name.trim()));
                if !pose.is_empty() {
                    s.push_str(&format!(".pose(\"{}\")", escape_hks_string(pose)));
                }
                if !slot.trim().is_empty() {
                    s.push_str(&format!(".at({})", slot.trim()));
                }
                match visibility.trim() {
                    "show" => s.push_str(".show()"),
                    "hide" => s.push_str(".hide()"),
                    _ => {}
                }
                if !duration.trim().is_empty() {
                    s.push_str(&format!(".time({})", duration.trim()));
                }
                if *awaited {
                    s.push_str(".await()");
                }
                s
            }
        }
        CommandFields::Audio {
            kind,
            track,
            channel,
            volume,
            duration,
            looped,
            awaited,
        } => {
            let fn_name = match kind.trim() {
                "sfx" => "sfx",
                "voice" => "voice",
                _ => "bgm",
            };
            let mut s = format!("{fn_name}(\"{}\")", escape_hks_string(track.trim()));
            if !channel.trim().is_empty() {
                s.push_str(&format!(
                    ".channel(\"{}\")",
                    escape_hks_string(channel.trim())
                ));
            }
            if fn_name == "bgm" || (fn_name == "sfx" && !channel.trim().is_empty()) {
                match looped {
                    Some(true) => s.push_str(".looped()"),
                    Some(false) => s.push_str(".looped(false)"),
                    None => {}
                }
            }
            if !volume.trim().is_empty() {
                s.push_str(&format!(".volume({})", volume.trim()));
            }
            if fn_name != "voice" && !duration.trim().is_empty() {
                s.push_str(&format!(".time({})", duration.trim()));
            }
            if *awaited {
                s.push_str(".await()");
            }
            s
        }
        CommandFields::AudioStop {
            action,
            channel,
            duration,
            awaited,
        } => match action {
            AudioStopAction::StopVoice => "audio.stopVoice()".to_string(),
            AudioStopAction::PauseVoice => "audio.pauseVoice()".to_string(),
            AudioStopAction::ResumeVoice => "audio.resumeVoice()".to_string(),
            AudioStopAction::StopBgm | AudioStopAction::StopNamed => {
                let mut s = if *action == AudioStopAction::StopBgm {
                    "audio.stop(.bgm)".to_string()
                } else {
                    format!(
                        "audio.stop(.named(\"{}\"))",
                        escape_hks_string(channel.trim())
                    )
                };
                if !duration.trim().is_empty() {
                    s.push_str(&format!(".time({})", duration.trim()));
                }
                if *awaited {
                    s.push_str(".await()");
                }
                s
            }
        },
        CommandFields::Choice {
            prompt,
            prompt_is_expr,
            prompt_span,
            has_dynamic_prompt_branch,
        } => {
            let old = &source[item.span.clone()];
            let brace_pos = find_top_level_open_brace(old).unwrap_or(old.len());
            let body = old.get(brace_pos..).unwrap_or("{}");
            let trimmed_prompt = prompt.trim();
            let rendered_prompt = if trimmed_prompt.is_empty() {
                None
            } else if *prompt_is_expr {
                Some(format!("prompt({trimmed_prompt})"))
            } else {
                Some(format!(
                    "prompt(\"{}\")",
                    escape_hks_string(trimmed_prompt)
                ))
            };

            if let Some(ps) = prompt_span
                && ps.start >= item.span.start + brace_pos
                && ps.end <= item.span.end
            {
                let rel_start = ps.start - (item.span.start + brace_pos);
                let rel_end = ps.end - (item.span.start + brace_pos);
                let next_body = if let Some(stmt_text) = rendered_prompt {
                    format!("{}{}{}", &body[..rel_start], stmt_text, &body[rel_end..])
                } else {
                    // Remove the prompt statement cleanly (dropping its whole line when standalone).
                    let line_start = body[..rel_start].rfind('\n').map_or(0, |i| i + 1);
                    let line_end = body[rel_end..]
                        .find('\n')
                        .map_or(body.len(), |i| rel_end + i + 1);
                    if body[line_start..rel_start].trim().is_empty()
                        && body[rel_end..line_end].trim().is_empty()
                    {
                        format!("{}{}", &body[..line_start], &body[line_end..])
                    } else {
                        format!("{}{}", &body[..rel_start], &body[rel_end..])
                    }
                };
                format!("choice {next_body}")
            } else if *has_dynamic_prompt_branch {
                // Never insert an unconditional `prompt(...)` when a branch/nested expression
                // already invokes `prompt(...)` (R2-P1-5).
                format!("choice {body}")
            } else if let Some(stmt_text) = rendered_prompt {
                if let Some(inner) = body.strip_prefix('{') {
                    let choice_line_start = source[..item.span.start]
                        .rfind('\n')
                        .map_or(0, |i| i + 1);
                    let base_indent: String = source[choice_line_start..item.span.start]
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .collect();
                    let inner_indent = inner
                        .lines()
                        .find(|l| !l.trim().is_empty() && l.trim() != "}")
                        .map(|l| {
                            l.chars()
                                .take_while(|c| *c == ' ' || *c == '\t')
                                .collect::<String>()
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("{base_indent}    "));
                    if inner.starts_with('\n') || inner.starts_with("\r\n") {
                        let nl_len = if inner.starts_with("\r\n") { 2 } else { 1 };
                        let nl = &inner[..nl_len];
                        format!(
                            "choice {{{nl}{inner_indent}{stmt_text}{nl}{}",
                            &inner[nl_len..]
                        )
                    } else {
                        let trimmed_inner = inner.trim();
                        if trimmed_inner == "}" {
                            format!("choice {{\n{inner_indent}{stmt_text}\n{base_indent}}}")
                        } else {
                            format!("choice {{ {stmt_text}; {inner}")
                        }
                    }
                } else {
                    format!("choice {{\n    {stmt_text}\n}}")
                }
            } else {
                format!("choice {body}")
            }
        }
        CommandFields::ChoiceOption {
            label,
            enable,
            params,
        } => {
            // Preserve the option's `{ ... }` body while updating label, `.enable(...)`, and `.params(...)`.
            let old = &source[item.span.clone()];
            let body = extract_balanced_brace_slice(old).unwrap_or("{}");
            let mut s = format!("option(\"{}\")", escape_hks_string(label));
            if !enable.trim().is_empty() {
                s.push_str(&format!(".enable({})", enable.trim()));
            }
            if !params.trim().is_empty() {
                s.push_str(&format!(".params({})", params.trim()));
            }
            s.push(' ');
            s.push_str(body);
            s
        }
        CommandFields::If { condition, .. } => {
            let old = &source[item.span.clone()];
            let body = find_top_level_open_brace(old)
                .map(|pos| &old[pos..])
                .unwrap_or("{}");
            let cond = if condition.trim().is_empty() {
                "true"
            } else {
                condition.trim()
            };
            format!("if {cond} {body}")
        }
        CommandFields::Else => source[item.span.clone()].to_string(),
        CommandFields::While { condition } => {
            let old = &source[item.span.clone()];
            let body = find_top_level_open_brace(old)
                .map(|pos| &old[pos..])
                .unwrap_or("{}");
            let cond = if condition.trim().is_empty() {
                "true"
            } else {
                condition.trim()
            };
            format!("while {cond} {body}")
        }
        CommandFields::Wait {
            duration,
            unscaled,
            interruptible,
            awaited,
        } => {
            let mut s = "delay()".to_string();
            if *unscaled {
                s.push_str(".unscaled()");
            }
            if *interruptible {
                s.push_str(".interruptible()");
            }
            if !duration.trim().is_empty() {
                s.push_str(&format!(".time({})", duration.trim()));
            }
            if *awaited {
                s.push_str(".await()");
            }
            s
        }
        CommandFields::Navigate {
            is_call,
            target,
            reset,
        } => {
            let fn_name = if *is_call { "story.call" } else { "story.goto" };
            let t = target.trim();
            let arg = if t.starts_with('@') {
                t.to_string()
            } else if t.is_empty() {
                "\"\"".to_string()
            } else if !t.contains('/') && !t.ends_with(".hks") && t.split('.').all(hiraku_script::project::is_valid_module_segment) {
                format!("@{t}")
            } else {
                format!("\"{}\"", escape_hks_string(t))
            };
            if reset.trim().is_empty() {
                format!("{fn_name}({arg})")
            } else {
                format!("{fn_name}({arg}, {})", reset.trim())
            }
        }
        CommandFields::Variable {
            global,
            mutable,
            name,
            type_annotation,
            expr,
        } => {
            let prefix = if *global { "global " } else { "" };
            let kw = if *mutable { "var" } else { "let" };
            let ty = type_annotation.trim();
            if ty.is_empty() {
                format!("{prefix}{kw} {} = {}", name.trim(), expr.trim())
            } else {
                format!("{prefix}{kw} {}: {ty} = {}", name.trim(), expr.trim())
            }
        }
        CommandFields::Assign { target, expr } => {
            format!("{} = {}", target.trim(), expr.trim())
        }
        CommandFields::FluentCall {
            root_callee,
            receiver_is_var,
            root_args,
            modifiers,
            handle_name,
            ..
        } => {
            if let Some(patched) = try_patch_fluent_call_args_in_place(
                &source[item.span.clone()],
                root_callee,
                *receiver_is_var,
                root_args,
                modifiers,
                handle_name,
            ) {
                patched
            } else {
                let mut s = if *receiver_is_var {
                    root_callee.trim().to_string()
                } else {
                    format!("{}({})", root_callee.trim(), root_args.join(", "))
                };
                for m in modifiers {
                    s.push_str(&format!(".{}({})", m.method.trim(), m.args.join(", ")));
                }
                if !handle_name.trim().is_empty() {
                    format!("let {} = {s}", handle_name.trim())
                } else {
                    s
                }
            }
        }
        CommandFields::AsyncBlock {
            is_par,
            exec_mode,
            handle_name,
        } => {
            let existing = &source[item.span.clone()];
            let body_part = if let Some(open_rel) = find_top_level_open_brace(existing)
                && let Some(close_rel) = find_matching_brace(existing, open_rel)
            {
                &existing[open_rel..=close_rel]
            } else {
                "{\n    delay().time(500ms)\n}"
            };
            let kw = if *is_par { "par" } else { "seq" };
            match exec_mode {
                AsyncExecMode::WaitHere => format!("{kw} {body_part}.await()"),
                AsyncExecMode::Background => format!("{kw} {body_part}"),
                AsyncExecMode::Handle => {
                    let h = if handle_name.trim().is_empty() {
                        "task_1"
                    } else {
                        handle_name.trim()
                    };
                    format!("let {h} = {kw} {body_part}")
                }
            }
        }
        CommandFields::ScopedBlock(scoped) => {
            let existing = &source[item.span.clone()];
            let body_part = if let Some(open_rel) = find_top_level_open_brace(existing)
                && let Some(close_rel) = find_matching_brace(existing, open_rel)
            {
                &existing[open_rel..=close_rel]
            } else {
                "{\n    delay().time(500ms).await()\n}"
            };
            format!("{} {body_part}", scoped.to_hks_header())
        }
        CommandFields::AwaitTask { handle, is_cancel } => {
            let h = if handle.trim().is_empty() {
                "task_1"
            } else {
                handle.trim()
            };
            let method = if *is_cancel { "cancel" } else { "await" };
            format!("{h}.{method}()")
        }
        CommandFields::Invoke(invocation) => invocation.to_hks(),
        CommandFields::Raw { code } => code.clone(),
    };
    Some(replacement)
}
