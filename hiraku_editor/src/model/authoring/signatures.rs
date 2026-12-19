use super::types::{
    OperationCategory, ParamSpec, ParamValueKind, PresentationMeta, SignatureId, SignatureSpec,
    TypeRef,
};
use crate::icons::Icon;
use hiraku_engine::authoring::{AssetHint, FluentParamKind, FluentParamSchema};
use hiraku_script::{BuiltinId, BuiltinManifest, ScriptType, ast::TypeExpr};

pub(super) fn source_type(source: &str, ty: &TypeExpr) -> TypeRef {
    TypeRef(ty.span.str_slice(source).trim().to_owned())
}

fn native_type(ty: &ScriptType, manifest: &BuiltinManifest) -> String {
    use ScriptType as T;
    let show = |t: &ScriptType| native_type(t, manifest);
    let list = |items: &[ScriptType], sep| items.iter().map(show).collect::<Vec<_>>().join(sep);
    let name = |id| manifest.symbols().resolve(id).unwrap_or("Any");
    match ty {
        T::Named(id) | T::TypeParameter(id) => name(*id).to_owned(),
        T::Enum {
            name: id,
            arguments,
            ..
        }
        | T::Struct {
            name: id,
            arguments,
            ..
        } => {
            if arguments.is_empty() {
                name(*id).into()
            } else {
                format!("{}<{}>", name(*id), list(arguments, ", "))
            }
        }
        T::Optional(t) => format!("{}?", show(t)),
        T::List(t) => format!("[{}]", show(t)),
        T::Map(k, v) => format!("Map<{}, {}>", show(k), show(v)),
        T::TupleOf(items) => format!("({})", list(items, ", ")),
        T::Union(items) => list(items, " | "),
        T::Callable {
            receiver,
            parameters,
            result,
        } => {
            let prefix = receiver
                .as_ref()
                .map(|t| format!("{}.", show(t)))
                .unwrap_or_default();
            format!("{prefix}({}) -> {}", list(parameters, ", "), show(result))
        }
        T::Record(fields) | T::PartialRecord(fields) => {
            let fields = fields
                .iter()
                .map(|(n, t)| format!("{n}: {}", show(t)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{fields}}}")
        }
        T::Ellipsis => "...".into(),
        _ => format!("{ty:?}"),
    }
}

fn humanize(name: &str) -> String {
    let mut out = String::new();
    let mut lower = false;
    for c in name.chars() {
        if matches!(c, '_' | '.' | ' ') {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            lower = false;
            continue;
        }
        if lower && c.is_uppercase() {
            out.push(' ');
        }
        out.push(if out.is_empty() || out.ends_with(' ') {
            c.to_ascii_uppercase()
        } else {
            c
        });
        lower = c.is_lowercase();
    }
    out
}

pub(super) fn presentation(callee: &str) -> PresentationMeta {
    use OperationCategory as C;
    let (category, icon, subtitle, accent_rgb) = match callee.split('.').next().unwrap_or_default()
    {
        "profile" => (
            C::Persistence,
            Icon::FileText,
            "Shared across all save slots",
            [178, 143, 242],
        ),
        "storage" => (
            C::SaveSlots,
            Icon::Save,
            "Playthrough checkpoints and saved progress",
            [93, 181, 217],
        ),
        "printer"
        | "say"
        | "sayLine"
        | "presentDialogue"
        | "sayWithReading"
        | "sayLineWithReading"
        | "presentDialogueWithReading" => (
            C::Dialogue,
            Icon::MessageSquare,
            "Dialogue and text display",
            [133, 195, 242],
        ),
        "bg" | "cg" | "scene" | "movie" => (
            C::Scene,
            Icon::Image,
            "Scene layers and visual effects",
            [90, 197, 158],
        ),
        "char" => (
            C::Character,
            Icon::User,
            "Character staging and performance",
            [248, 162, 183],
        ),
        "camera" => (
            C::Camera,
            Icon::Crosshair,
            "Framing and camera motion",
            [151, 149, 243],
        ),
        "stage" => (
            C::Stage,
            Icon::Box,
            "3D environments and animation",
            [127, 211, 206],
        ),
        "audio" | "bgm" | "voice" | "sfx" | "playback" => (
            C::Audio,
            Icon::Music,
            "Music, voices and sound effects",
            [248, 183, 123],
        ),
        "ui" | "screen" | "canvas" | "row" | "column" | "scrollable" | "image" | "spacer"
        | "term" | "button" | "text" | "close" => (
            C::Ui,
            Icon::LayoutPanelTop,
            "Screens, overlays and controls",
            [142, 182, 246],
        ),
        "story" | "choice" | "option" | "par" | "seq" => (
            C::StoryFlow,
            Icon::GitBranch,
            "Story navigation and player input",
            [221, 161, 242],
        ),
        "delay" | "clock" => (C::Timing, Icon::Clock, "Delays and timers", [237, 204, 124]),
        _ => (
            C::System,
            Icon::SlidersHorizontal,
            "Runtime utilities and settings",
            [158, 174, 195],
        ),
    };
    let fallback;
    let title = match callee {
        "profile.write" => "Write Persistent Profile",
        "profile.read" => "Read Persistent Profile",
        "storage.save" => "Save Slot",
        "storage.load" => "Load Slot",
        "storage.delete" => "Delete Slot",
        "storage.setSuspendSlot" => "Suspend Policy",
        "storage.exists" => "Check Slot Exists",
        "storage.thumbnail" => "Slot Thumbnail",
        "storage.problem" => "Slot Error",
        "storage.peekSlot" => "Preview Slot",
        "storage.details" => "Slot Details",
        "storage.saveTitled" => "Save Slot with Title",
        "storage.setComment" => "Set Slot Comment",
        "storage.copy" => "Copy Slot",
        "storage.move" => "Move Slot",
        "bg" => "Show Background",
        "cg" => "Show Illustration",
        "char" => "Character Staging",
        "scene.picture" => "Show Picture",
        "scene.curtain" => "Screen Curtain",
        "ui.mount" => "Mount UI Overlay",
        "ui.set" => "Bind UI Role",
        "ui.open" => "Open UI Screen",
        "ui.withRole" => "Override UI Role",
        "clock.countdown" => "Countdown Timer",
        "audio.volume" => "Audio Volume",
        "audio.stop" => "Stop Audio",
        "stage.open" => "Open 3D Stage",
        "bgm" => "Play Music",
        "sfx" => "Play Sound Effect",
        "voice" => "Play Voice",
        "movie" => "Play Movie",
        "movie.stop" => "Stop Movie",
        "printer.hide" => "Hide Dialogue Box",
        "printer.show" => "Show Dialogue Box",
        "printer.keep" => "Keep Dialogue",
        "printer.clear" => "Clear Dialogue",
        "printer.speed" => "Text Speed",
        "printer.waitForReveal" => "Wait for Text Reveal",
        "story.goto" => "Go to Script",
        "story.call" => "Call Script",
        "story.input" => "Input Policy",
        "story.withInput" => "Override Input Policy",
        "story.withClickSkip" => "Allow Click to Skip",
        "randomInt" => "Random Integer",
        "log" => "Write Log",
        "exit" => "Exit Application",
        _ => {
            fallback = humanize(callee);
            &fallback
        }
    }
    .to_owned();
    PresentationMeta {
        title,
        category,
        icon,
        subtitle,
        accent_rgb,
    }
}

pub(super) fn param(callee: &str, index: usize, raw: &str, ty: TypeRef) -> ParamSpec {
    let nullable = ty.as_str().ends_with('?');
    let kind = match (callee, index) {
        ("profile.read" | "profile.write", 0) => ParamValueKind::ProfileKey,
        ("storage.copy" | "storage.move", 0..=1) => ParamValueKind::SaveSlot,
        (s, 0) if s.starts_with("storage.") => ParamValueKind::SaveSlot,
        _ => match ty.as_str().trim_end_matches('?') {
            "Bool" => ParamValueKind::Bool,
            "Int" | "UInt" => ParamValueKind::Int,
            "Float" => ParamValueKind::Float,
            "Duration" => ParamValueKind::Duration,
            "String" => ParamValueKind::String,
            "Any" => ParamValueKind::Any,
            _ => ParamValueKind::Custom,
        },
    };
    let name = if !raw.is_empty() {
        raw.to_owned()
    } else {
        let fallback;
        match (callee, index) {
            ("storage.copy" | "storage.move", 0) => "source",
            ("storage.copy" | "storage.move", 1) => "destination",
            ("storage.saveTitled", 1) => "title",
            ("storage.setComment", 1) => "comment",
            (s, 0) if s.starts_with("storage.") => "slot",
            ("randomInt", 0) => "minimum",
            ("randomInt", 1) => "maximum",
            ("ui.open", 0) => "target",
            ("ui.open", 1) => "props",
            ("ui.withRole", 0) => "role",
            ("ui.withRole", 1) => "component",
            ("story.withInput", 0) => "patch",
            ("log", 0) => "message",
            _ => {
                fallback = format!("argument{}", index + 1);
                &fallback
            }
        }
        .to_owned()
    };
    ParamSpec {
        label: humanize(&name),
        name,
        ty,
        kind,
        optional: false,
        nullable,
        asset_hint: AssetHint::None,
    }
}

pub(super) fn native_signature(
    manifest: &BuiltinManifest,
    id: BuiltinId,
    callee: &str,
) -> Option<SignatureSpec> {
    let sig = manifest.signature(id)?;
    if sig.receiver.is_some() {
        return None;
    }
    let variants = || std::iter::once(sig).chain(manifest.overloads(id).unwrap_or_default());
    let required = variants()
        .map(|s| {
            s.parameters
                .iter()
                .rposition(|t| !matches!(t, ScriptType::Optional(_)))
                .map_or(0, |i| i + 1)
        })
        .min()?;
    let count = variants().map(|s| s.parameters.len()).max()?;
    let mut params = Vec::new();
    for i in 0..count {
        let ty = variants().find_map(|s| s.parameters.get(i))?;
        let mut p = param(callee, i, "", TypeRef(native_type(ty, manifest)));
        p.optional = i >= required;
        p.nullable =
            variants().any(|s| matches!(s.parameters.get(i), Some(ScriptType::Optional(_))));
        params.push(p);
    }
    Some(SignatureSpec {
        id: SignatureId(0),
        type_parameters: sig
            .type_parameters()
            .iter()
            .filter_map(|id| manifest.symbols().resolve(*id).map(String::from))
            .collect(),
        params,
        variadic: sig
            .variadic
            .as_ref()
            .map(|t| TypeRef(native_type(t, manifest))),
        return_type: TypeRef(native_type(&sig.result, manifest)),
    })
}

pub(super) fn fluent_params(
    callee: &str,
    schema: &[FluentParamSchema],
    base: &[ParamSpec],
) -> Vec<ParamSpec> {
    use FluentParamKind as K;
    schema
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let spelling = match &s.kind {
                K::Enum { enum_names } => enum_names.join(" | "),
                K::Handle { type_name } => type_name.clone(),
                K::String { .. } => "String".to_owned(),
                other => format!("{other:?}"),
            };
            let ty = base.get(i).map(|p| p.ty.clone()).unwrap_or_else(|| {
                TypeRef(if s.nullable {
                    format!("{spelling}?")
                } else {
                    spelling
                })
            });
            let raw = base
                .get(i)
                .filter(|p| !p.name.starts_with("argument"))
                .map_or_else(
                    || s.name.replace(' ', "_").to_lowercase(),
                    |p| p.name.clone(),
                );
            let mut p = param(callee, i, &raw, ty);
            if !s.name.is_empty() {
                p.label = s.name.clone();
            }
            p.nullable = s.nullable;
            p.optional = s.optional;
            match &s.kind {
                K::String { asset_hint } => p.asset_hint = *asset_hint,
                K::Enum { enum_names } => p.kind = ParamValueKind::Enum(enum_names.clone()),
                K::Handle { type_name } => p.kind = ParamValueKind::Handle(type_name.clone()),
                _ => {}
            }
            p
        })
        .collect()
}
