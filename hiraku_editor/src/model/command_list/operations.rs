use super::handles::HandleTypeEnv;
use super::parse_fluent::try_parse_fluent_call;
use super::source_patch::escape_hks_string;
use super::types::{AudioStopAction, CommandFields};
use hiraku_engine::authoring::{FluentMethodSchema, FluentParamKind, FluentParamSchema};
use hiraku_script::ast::Stmt;

/// Upgrades a simple structured command (`Background`, `Character`, `Audio`, `AudioStop`, `Wait`)
/// into a schema-driven [`CommandFields::FluentCall`] so any engine modifier
/// (`colorGrade`, `grayscaleGamma`, `blur`, `tint`, `scale`, `rotation`, `easing`, `clip`,
/// `depth`, `oscillate`, `jitter`, `dissolve`, `looped`, `voices`, etc.) can be added visually.
pub fn promote_to_fluent_call(fields: &CommandFields) -> Option<CommandFields> {
    if matches!(fields, CommandFields::FluentCall { .. }) {
        return Some(fields.clone());
    }
    let synthesized = match fields {
        CommandFields::Background {
            asset,
            transition,
            duration,
            frame,
            extra_chain,
            awaited,
        } => {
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
            AudioStopAction::StopVoice
            | AudioStopAction::PauseVoice
            | AudioStopAction::ResumeVoice => return None,
        },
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
        _ => return None,
    };

    let program = hiraku_script::parse_program(&synthesized).ok()?;
    let Stmt::Expr(expr) = program.statements.first()? else {
        return None;
    };
    let empty_env = HandleTypeEnv::new();
    try_parse_fluent_call(&synthesized, expr, &empty_env).map(|(_, _, fluent)| fluent)
}

pub(super) fn params_arity_range(params: &[FluentParamSchema]) -> (usize, usize) {
    let min = params.iter().filter(|p| !p.optional).count();
    (min, params.len())
}

/// Builds default argument expressions for a fluent method call (B6: respects `nullable`).
///
/// - Required non-nullable params (`!optional && !nullable`) use `default_for_kind(&param.kind)`.
/// - Required nullable params (`!optional && nullable`, e.g. `Actor.clip(String?)`,
///   `Actor.focus(Bool?)`) emit `"null"` instead of being omitted.
/// - Single optional nullable string params (e.g. `ActorBuilder.clip(Option<String>)`) also emit
///   `"null"` so the slot is immediately editable, while optional boolean flags like `.looped()`
///   stay 0-arg.
pub fn default_fluent_method_args_with(
    ms: &FluentMethodSchema,
    mut default_for_kind: impl FnMut(&FluentParamKind) -> String,
) -> Vec<String> {
    let mut out = Vec::new();
    for p in &ms.params {
        if !p.optional {
            if p.nullable {
                out.push("null".to_string());
            } else {
                out.push(default_for_kind(&p.kind));
            }
        } else if p.nullable
            && ms.params.len() == 1
            && matches!(p.kind, FluentParamKind::String { .. })
        {
            out.push("null".to_string());
        }
    }
    out
}

/// Returns related fluent command alternatives `(callee_or_method, label)` for rendering a
/// family Mode Switcher bar in the Inspector.
pub fn fluent_family_alternatives(
    root_callee: &str,
    receiver_is_var: bool,
    builder_type: &str,
) -> &'static [(&'static str, &'static str)] {
    if receiver_is_var {
        return match builder_type {
            "Stage" => &[
                ("camera", "Camera"),
                ("shakeCamera", "Shake Cam"),
                ("play", "Play Anim"),
                ("showView", "Show View"),
                ("hideView", "Hide View"),
                ("clipView", "Clip View"),
                ("place", "Place Actor"),
                ("setLightColor", "Light Color"),
                ("resetLightColor", "Reset Light"),
                ("setEffect", "Effect"),
                ("close", "Close"),
            ],
            "Countdown" => &[
                ("reset", "Reset"),
                ("pause", "Pause"),
                ("resume", "Resume"),
                ("named", "Name"),
                ("onExpire", "On Expire"),
                ("dispose", "Dispose"),
            ],
            _ => &[],
        };
    }
    match root_callee {
        "bg" | "cg" => &[("bg", "Background"), ("cg", "CG")],
        "scene.picture"
        | "scene.transformPicture"
        | "scene.movePicture"
        | "scene.hidePicture"
        | "scene.tintPicture"
        | "scene.blurPicture"
        | "scene.noisePicture"
        | "scene.pivotPicture"
        | "scene.oscillatePicture"
        | "scene.startPictureJitter"
        | "scene.stopPictureMotion"
        | "scene.animatePictureX"
        | "scene.waitPictureReady"
        | "scene.clearPictures" => &[
            ("scene.picture", "Show"),
            ("scene.transformPicture", "Transform"),
            ("scene.hidePicture", "Hide"),
            ("scene.tintPicture", "Tint"),
            ("scene.blurPicture", "Blur"),
            ("scene.noisePicture", "Noise"),
            ("scene.oscillatePicture", "Oscillate"),
            ("scene.clearPictures", "Clear All"),
        ],
        "scene.clipRect" | "scene.clipPicture" | "scene.removeClip" => &[
            ("scene.clipRect", "Define Rect"),
            ("scene.clipPicture", "Apply Clip"),
            ("scene.removeClip", "Remove Clip"),
        ],
        "scene.curtain"
        | "scene.shake"
        | "scene.captureComposition"
        | "scene.revealComposition"
        | "scene.postProcess"
        | "scene.postProcessPicture" => &[
            ("scene.curtain", "Curtain"),
            ("scene.shake", "Shake"),
            ("scene.captureComposition", "Capture"),
            ("scene.revealComposition", "Reveal"),
            ("scene.postProcess", "Post-Process"),
            ("scene.postProcessPicture", "Pic Post-FX"),
        ],
        "movie" | "movie.stop" | "scene.video" => &[
            ("movie", "Play Movie"),
            ("movie.stop", "Stop Movie"),
            ("scene.video", "Video Picture"),
        ],
        _ => &[],
    }
}
