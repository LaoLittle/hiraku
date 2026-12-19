use super::source_patch::{
    escape_hks_string, extract_balanced_brace_slice, find_matching_brace,
    find_top_level_open_brace, patch_root_call_first_string_arg,
};
use super::types::{AsyncExecMode, AudioStopAction, CommandFields, CommandItem, DialogueMode};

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
            let mut s = format!("char(\"{}\")", escape_hks_string(name.trim()));
            if !pose.trim().is_empty() {
                s.push_str(&format!(".pose(\"{}\")", escape_hks_string(pose.trim())));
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
        CommandFields::Choice { prompt } => {
            let old = &source[item.span.clone()];
            let body = find_top_level_open_brace(old)
                .map(|pos| &old[pos..])
                .unwrap_or("{}");
            if prompt.trim().is_empty() {
                format!("choice {body}")
            } else {
                format!("choice(\"{}\") {body}", escape_hks_string(prompt.trim()))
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
        CommandFields::ScopedBlock { callee, args } => {
            let existing = &source[item.span.clone()];
            let body_part = if let Some(open_rel) = find_top_level_open_brace(existing)
                && let Some(close_rel) = find_matching_brace(existing, open_rel)
            {
                &existing[open_rel..=close_rel]
            } else {
                "{\n    delay().time(500ms).await()\n}"
            };
            format!("{}({}) {body_part}", callee.trim(), args.join(", "))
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
        CommandFields::ActionCall {
            callee,
            args,
            awaited,
            handle_name,
        } => {
            let mut call = format!("{}({})", callee.trim(), args.join(", "));
            if *awaited {
                call.push_str(".await()");
            }
            if !handle_name.trim().is_empty() {
                format!("let {} = {call}", handle_name.trim())
            } else {
                call
            }
        }
        CommandFields::Raw { code } => code.clone(),
    };
    Some(replacement)
}
