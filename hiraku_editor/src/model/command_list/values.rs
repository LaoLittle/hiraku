use super::parse::{find_chain_arg_string, find_chain_arg_text, has_zero_arg_chain};
use super::source_patch::escape_hks_string;
use super::source_patch::slice;
use super::types::AudioVolumeTarget;
use hiraku_script::ast::{Expr, ExprKind, Stmt};

/// Parses an `audio.volume` union target expression (`.bgm`, `.named("ch")`, or `"ch"`).
pub fn parse_audio_volume_target(expr_src: &str) -> Option<AudioVolumeTarget> {
    let trimmed = expr_src.trim();
    if trimmed.is_empty() {
        return None;
    }
    let wrapper = format!("let _v = {trimmed}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let Stmt::Let { value, .. } = program.statements.first()? else {
        return None;
    };
    if let Some((is_bgm, ch)) = parse_audio_stop_target(value) {
        return Some(if is_bgm {
            AudioVolumeTarget::Bgm
        } else {
            AudioVolumeTarget::Named(ch)
        });
    }
    expr_as_string(value).map(AudioVolumeTarget::ChannelString)
}

/// Formats an [`AudioVolumeTarget`] back into clean `.hks` syntax.
pub fn format_audio_volume_target(target: &AudioVolumeTarget) -> String {
    match target {
        AudioVolumeTarget::Bgm => ".bgm".to_string(),
        AudioVolumeTarget::Named(ch) => format!(".named(\"{}\")", escape_hks_string(ch.trim())),
        AudioVolumeTarget::ChannelString(ch) => format!("\"{}\"", escape_hks_string(ch.trim())),
    }
}

/// Parses an `AudioStopTarget` argument: `.bgm` -> `Some((true, ""))`,
/// `.named("ch")` -> `Some((false, "ch"))`.
pub(super) fn parse_audio_stop_target(expr: &Expr) -> Option<(bool, String)> {
    match &expr.kind {
        ExprKind::Symbol(sym) if sym == "bgm" => Some((true, String::new())),
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } if matches!(&callee.kind, ExprKind::Symbol(sym) if sym == "named")
            && arguments.len() == 1 =>
        {
            let ch = expr_as_string(&arguments[0].value)?;
            Some((false, ch))
        }
        _ => None,
    }
}

pub(super) fn expr_as_string(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::String {
            value,
            interpolations,
            ..
        } => {
            if interpolations.is_empty() {
                return Some(value.clone());
            }
            let all_escaped_dollars = interpolations.iter().all(|piece| {
                matches!(
                    &piece.kind,
                    ExprKind::String {
                        value: piece_val,
                        env,
                        interpolations: inner_interps,
                    } if piece_val == "$" && env.is_empty() && inner_interps.is_empty()
                )
            });
            if all_escaped_dollars {
                Some(value.replace("${\"$\"}", "$"))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn has_repeated_chain_modifier(
    chain: &[(String, &[hiraku_script::ast::Argument])],
) -> bool {
    let mods = &chain[1.min(chain.len())..];
    for (idx, (m, _)) in mods.iter().enumerate() {
        if mods[idx + 1..].iter().any(|(other, _)| other == m) {
            return true;
        }
    }
    false
}

pub(super) fn is_static_numeric_or_duration_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Integer(_) | ExprKind::Number { .. } | ExprKind::Duration(_) => true,
        ExprKind::UnaryMinus(inner) => matches!(
            inner.kind,
            ExprKind::Integer(_) | ExprKind::Number { .. } | ExprKind::Duration(_)
        ),
        _ => false,
    }
}

pub(super) fn is_static_actor_position_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Symbol(sym) => matches!(sym.as_str(), "left" | "center" | "right"),
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } if matches!(&callee.kind, ExprKind::Symbol(sym) if matches!(sym.as_str(), "rel" | "abs"))
            && arguments.len() == 2 =>
        {
            arguments
                .iter()
                .all(|a| a.label.is_none() && is_static_numeric_or_duration_expr(&a.value))
        }
        _ => false,
    }
}

pub(super) fn callee_name(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => name.clone(),
        ExprKind::Member { object, name } => {
            let prefix = callee_name(object);
            if prefix.is_empty() {
                String::new()
            } else {
                format!("{prefix}.{name}")
            }
        }
        _ => String::new(),
    }
}

pub(super) fn expr_as_ident_path(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(ident) => Some(ident.clone()),
        ExprKind::Member { object, name } => {
            let base = expr_as_ident_path(object)?;
            Some(format!("{base}.{name}"))
        }
        _ => None,
    }
}

pub(super) struct AudioValues {
    pub(super) track: String,
    pub(super) channel: String,
    pub(super) volume: String,
    pub(super) duration: String,
    pub(super) awaited: bool,
    pub(super) looped: Option<bool>,
    pub(super) has_advanced_chain: bool,
}

pub(super) fn audio_values(
    source: &str,
    root_name: &str,
    root_args: &[hiraku_script::ast::Argument],
    chain: &[(String, &[hiraku_script::ast::Argument])],
) -> AudioValues {
    let track_opt = (root_args.len() == 1)
        .then(|| root_args.first().and_then(|a| expr_as_string(&a.value)))
        .flatten();
    let track = track_opt.clone().unwrap_or_else(|| {
        root_args
            .first()
            .map(|a| slice(source, a.value.span.start..a.value.span.end))
            .unwrap_or_default()
    });
    let channel = find_chain_arg_string(chain, "channel");
    let channel_is_literal = chain
        .iter()
        .skip(1)
        .filter(|(m, _)| m == "channel")
        .all(|(_, args)| args.len() == 1 && expr_as_string(&args[0].value).is_some());
    let volume = find_chain_arg_text(source, chain, "volume");
    let duration = find_chain_arg_text(source, chain, "time");
    let awaited = has_zero_arg_chain(chain, "await");
    let is_voice = root_name == "voice";
    let can_inline_looped = root_name == "bgm" || (root_name == "sfx" && !channel.is_empty());
    let mut looped: Option<bool> = None;
    let mut looped_invalid = false;
    let mut looped_count = 0usize;
    for (m, args) in chain.iter().skip(1) {
        if m == "looped" {
            looped_count += 1;
            if !can_inline_looped || looped_count > 1 {
                looped_invalid = true;
            } else if args.is_empty() {
                looped = Some(true);
            } else if args.len() == 1
                && let ExprKind::Bool(b) = args[0].value.kind
            {
                looped = Some(b);
            } else {
                looped_invalid = true;
            }
        }
    }
    let has_advanced_chain = track_opt.is_none()
        || !channel_is_literal
        || looped_invalid
        || has_repeated_chain_modifier(chain)
        || chain.iter().skip(1).any(|(m, args)| {
            !matches!(
                (m.as_str(), args.len()),
                ("channel", 1) | ("volume", 1) | ("await", 0)
            ) && !(m == "time" && args.len() == 1 && !is_voice)
                && !(m == "looped" && args.len() <= 1 && can_inline_looped)
        });
    AudioValues {
        track,
        channel,
        volume,
        duration,
        awaited,
        looped,
        has_advanced_chain,
    }
}
