use super::types::{CommandKind, FluentModifierCall};

pub(super) fn command_kind_for_fluent(builder_type: &str, root_callee: &str) -> CommandKind {
    if builder_type.starts_with("Actor")
        || root_callee == "char"
        || root_callee == "scene.hideCharacters"
    {
        CommandKind::Character
    } else if root_callee == "bg" || root_callee == "cg" {
        CommandKind::Background
    } else if builder_type.starts_with("Movie")
        || root_callee == "movie"
        || root_callee.starts_with("movie.")
        || root_callee == "scene.video"
    {
        CommandKind::Movie
    } else if builder_type.starts_with("Stage") || root_callee.starts_with("stage.") {
        CommandKind::Stage
    } else if builder_type.starts_with("Camera") || root_callee == "camera" {
        CommandKind::Camera
    } else if builder_type.starts_with("Curtain")
        || builder_type.starts_with("Composition")
        || builder_type.starts_with("PostProcess")
        || matches!(
            root_callee,
            "scene.curtain"
                | "scene.shake"
                | "scene.startShake"
                | "scene.stopShake"
                | "scene.captureComposition"
                | "scene.revealComposition"
                | "scene.postProcess"
                | "scene.postProcessPicture"
        )
    {
        CommandKind::Effect
    } else if builder_type.starts_with("Picture")
        || builder_type.starts_with("SceneClip")
        || root_callee.starts_with("scene.")
    {
        CommandKind::Picture
    } else if builder_type.starts_with("Music")
        || builder_type.starts_with("Sfx")
        || builder_type.starts_with("NamedSfx")
        || builder_type.starts_with("Voice")
        || builder_type.starts_with("Audio")
        || root_callee.starts_with("audio.")
        || matches!(root_callee, "bgm" | "sfx" | "voice")
    {
        CommandKind::Audio
    } else if builder_type.starts_with("Delay")
        || builder_type.starts_with("Countdown")
        || root_callee == "delay"
        || root_callee.starts_with("clock.")
    {
        CommandKind::Wait
    } else if builder_type.starts_with("Printer")
        || builder_type.starts_with("Ui")
        || builder_type == "MountedUi"
        || root_callee.starts_with("ui.")
        || root_callee.starts_with("printer.")
    {
        CommandKind::Ui
    } else if builder_type.starts_with("Scene") || builder_type.starts_with("Fade") {
        CommandKind::Effect
    } else {
        CommandKind::Action
    }
}

pub(super) fn format_fluent_summary(
    root_callee: &str,
    receiver_is_var: bool,
    root_args: &[String],
    modifiers: &[FluentModifierCall],
) -> String {
    let mut parts = Vec::new();
    if receiver_is_var {
        parts.push(root_callee.to_string());
    } else if root_args.is_empty() {
        parts.push(format!("{root_callee}()"));
    } else {
        parts.push(format!("{root_callee}({})", root_args.join(", ")));
    }
    for m in modifiers.iter().take(4) {
        if m.args.is_empty() {
            parts.push(m.method.clone());
        } else {
            parts.push(format!("{}({})", m.method, m.args.join(", ")));
        }
    }
    if modifiers.len() > 4 {
        parts.push("...".to_string());
    }
    parts.join(" · ")
}

pub(super) fn format_action_summary(callee: &str, args: &[String], awaited: bool, handle: &str) -> String {
    let base = match callee {
        "ui.set" if args.len() >= 2 => {
            let role = args[0].trim().trim_start_matches('.');
            format!("Bind UI · {role} → {}", args[1].trim())
        }
        "ui.open" if !args.is_empty() => format!("Open UI {}", args[0].trim()),
        "printer.hide" => "Hide Dialogue Box".to_string(),
        "printer.show" => "Show Dialogue Box".to_string(),
        "printer.clear" => "Clear Dialogue Box".to_string(),
        "printer.keep" => "Keep Dialogue Text".to_string(),
        "printer.speed" if !args.is_empty() => format!("Text Speed {}x", args[0].trim()),
        "printer.waitForReveal" if !args.is_empty() => {
            format!("Wait Reveal {} chars", args[0].trim())
        }
        "story.input" if !args.is_empty() => format!("Story Input {}", args[0].trim()),
        "story.sceneTitles" if !args.is_empty() => format!("Scene Titles {}", args[0].trim()),
        "story.markScene" => "Mark Scene".to_string(),
        "story.markOrigin" => "Mark Origin".to_string(),
        "playback.playGuide" if !args.is_empty() => format!("Play Guide {}", args[0].trim()),
        "audio.stopVoice" => "Stop Voice".to_string(),
        "audio.pauseVoice" => "Pause Voice".to_string(),
        "audio.resumeVoice" => "Resume Voice".to_string(),
        "scene.startShake" if args.len() >= 3 => {
            format!(
                "Start Shake ({}, {}) @ {}",
                args[0].trim(),
                args[1].trim(),
                args[2].trim()
            )
        }
        "scene.stopShake" => "Stop Shake".to_string(),
        "profile.write" if args.len() >= 2 => {
            format!("Save Flag {} = {}", args[0].trim(), args[1].trim())
        }
        "profile.read" if !args.is_empty() => format!("Read Flag {}", args[0].trim()),
        "storage.save" if !args.is_empty() => format!("Save Slot {}", args[0].trim()),
        "storage.load" if !args.is_empty() => format!("Load Slot {}", args[0].trim()),
        "storage.delete" if !args.is_empty() => format!("Delete Slot {}", args[0].trim()),
        "storage.setSuspendSlot" if !args.is_empty() => {
            format!("Suspend Slot {}", args[0].trim())
        }
        "stage.open" if !args.is_empty() => format!("Open Stage {}", args[0].trim()),
        "adjustSetting" if args.len() >= 2 => {
            format!("Adjust Setting {} ({})", args[0].trim(), args[1].trim())
        }
        "exit" => "Exit Story".to_string(),
        "log" if !args.is_empty() => format!("Log {}", args[0].trim()),
        _ => {
            if args.is_empty() {
                format!("{callee}()")
            } else {
                format!("{callee}({})", args.join(", "))
            }
        }
    };
    let mut out = base;
    if awaited {
        out.push_str(" · Wait");
    }
    if !handle.is_empty() {
        out.push_str(&format!(" → {handle}"));
    }
    out
}
