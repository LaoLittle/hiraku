//! Deterministic virtual read-only `.hks` declaration files for Hiraku standard libraries
//! and engine native/capability APIs.
//!
//! Real embedded `.hks` libraries (`core.hks`, `dialogue.hks`, `ui.hks`, `profile.hks`) are
//! exposed verbatim under the `builtin://` URI prefix. Engine native capabilities and fluent
//! builders registered via `CompletionSymbol`s are synthesized into valid, documented virtual
//! `.hks` declaration files (e.g. `builtin://scene.hks`, `builtin://audio.hks`,
//! `builtin://story.hks`) so Go to Definition, Hover, syntax highlighting, and symbol outlines
//! work seamlessly without writing anything to disk.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use hiraku_script::{Stmt, cst::SyntaxTree};

use crate::completion::{CompletionKind, CompletionSymbol};

/// Virtual URI prefix for all read-only built-in library files.
pub const BUILTIN_URI_PREFIX: &str = "builtin://";

/// Returns `true` when `uri` refers to a read-only built-in library document.
pub fn is_builtin_uri(uri: &str) -> bool {
    uri.starts_with(BUILTIN_URI_PREFIX)
}

/// Normalizes a library file name or embedded path into a canonical `builtin://...` URI.
pub fn builtin_uri_for_name(name: &str) -> String {
    if is_builtin_uri(name) {
        return name.to_string();
    }
    let leaf = name.rsplit('/').next().unwrap_or(name).trim();
    if leaf.ends_with(".hks") {
        format!("{BUILTIN_URI_PREFIX}{leaf}")
    } else {
        format!("{BUILTIN_URI_PREFIX}{leaf}.hks")
    }
}

/// One read-only built-in library file served in-memory by [`crate::LanguageService`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltinLibraryFile {
    /// Virtual URI such as `"builtin://dialogue.hks"` or `"builtin://scene.hks"`.
    pub uri: String,
    /// Optional canonical module namespace (e.g. `Some("scene")`, `Some("profile")`).
    pub canonical_module: Option<String>,
    /// Read-only HKS source text.
    pub source: Arc<str>,
}

impl BuiltinLibraryFile {
    pub fn new(
        uri: impl Into<String>,
        canonical_module: Option<String>,
        source: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            uri: uri.into(),
            canonical_module,
            source: source.into(),
        }
    }
}

/// Returns the bundled HKS core standard library (`builtin://core.hks`).
pub fn core_builtin_file() -> BuiltinLibraryFile {
    BuiltinLibraryFile::new(
        format!("{BUILTIN_URI_PREFIX}core.hks"),
        None,
        hiraku_script::CORE_STDLIB_SOURCE,
    )
}

/// Returns the bundled HKS testing standard library (`builtin://testing.hks`, namespace `std.testing`).
pub fn testing_builtin_file() -> BuiltinLibraryFile {
    BuiltinLibraryFile::new(
        format!("{BUILTIN_URI_PREFIX}testing.hks"),
        Some("std.testing".to_string()),
        hiraku_script::TESTING_STDLIB_SOURCE,
    )
}

/// Returns the declared associated type names of a bundled `core.hks` protocol (if any).
pub(crate) fn core_protocol_associated_types(protocol_name: &str) -> &'static [String] {
    static CORE_PROTOCOLS: std::sync::LazyLock<BTreeMap<String, Vec<String>>> =
        std::sync::LazyLock::new(|| {
            let mut map = BTreeMap::new();
            let tree = SyntaxTree::parse(hiraku_script::CORE_STDLIB_SOURCE);
            if let Some(ast) = &tree.ast {
                for stmt in &ast.statements {
                    if let Stmt::Protocol {
                        name,
                        associated_types,
                        ..
                    } = stmt
                        && !associated_types.is_empty()
                    {
                        map.insert(name.clone(), associated_types.clone());
                    }
                }
            }
            map
        });
    CORE_PROTOCOLS
        .get(protocol_name)
        .map_or(&[], Vec::as_slice)
}

/// Maps a fluent constructor identifier to its primary builder/handle type name for `Go to Definition`.
pub(crate) fn fluent_constructor_builder_type(callee: &str) -> Option<&'static str> {
    match callee {
        "char" => Some("Actor"),
        "bg" | "cg" => Some("BackgroundBuilder"),
        "bgm" => Some("BgmBuilder"),
        "sfx" => Some("SfxBuilder"),
        "voice" => Some("VoiceBuilder"),
        "camera" => Some("CameraBuilder"),
        "curtain" => Some("CurtainBuilder"),
        "picture" => Some("PictureShowBuilder"),
        "movie" => Some("MovieBuilder"),
        "delay" => Some("DelayBuilder"),
        "choice" => Some("ChoiceBuilder"),
        "option" => Some("OptionBuilder"),
        "guide" => Some("GuideBuilder"),
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct VirtualDecl {
    name: String,
    detail: String,
    kind: CompletionKind,
    doc: String,
}

#[derive(Default)]
struct VirtualModuleBucket {
    canonical_module: Option<String>,
    module_doc: String,
    globals: BTreeMap<String, VirtualDecl>,
    extensions: BTreeMap<String, BTreeMap<String, VirtualDecl>>,
}

/// Combines explicit embedded `.hks` standard library files (always including `builtin://core.hks`)
/// with deterministic synthesized virtual `.hks` declaration files for all remaining `host_symbols`.
pub fn synthesize_builtin_files(
    host_symbols: &[CompletionSymbol],
    explicit_files: &[BuiltinLibraryFile],
) -> Vec<BuiltinLibraryFile> {
    let mut files: Vec<BuiltinLibraryFile> = Vec::new();
    let mut used_uris: BTreeSet<String> = BTreeSet::new();

    // Always include `builtin://core.hks` and `builtin://testing.hks` unless overridden by caller.
    let core = core_builtin_file();
    if !explicit_files.iter().any(|f| f.uri == core.uri) {
        used_uris.insert(core.uri.clone());
        files.push(core);
    }
    let testing = testing_builtin_file();
    if !explicit_files.iter().any(|f| f.uri == testing.uri) {
        used_uris.insert(testing.uri.clone());
        files.push(testing);
    }

    for f in explicit_files {
        let uri = builtin_uri_for_name(&f.uri);
        if used_uris.insert(uri.clone()) {
            files.push(BuiltinLibraryFile {
                uri,
                canonical_module: f.canonical_module.clone(),
                source: f.source.clone(),
            });
        }
    }

    // Index all declarations already defined in verbatim embedded `.hks` files so we never
    // shadow them with synthetic stubs.
    let mut defined_globals: BTreeSet<String> = BTreeSet::new();
    let mut defined_module_members: BTreeSet<(String, String)> = BTreeSet::new();
    let mut defined_type_methods: BTreeSet<(String, String)> = BTreeSet::new();

    for file in &files {
        let tree = SyntaxTree::parse(file.source.clone());
        let Some(ast) = &tree.ast else {
            continue;
        };
        for stmt in &ast.statements {
            match stmt {
                Stmt::Function { name, .. }
                | Stmt::Global { name, .. }
                | Stmt::Struct { name, .. }
                | Stmt::Enum { name, .. }
                | Stmt::TypeAlias { name, .. }
                | Stmt::Protocol { name, .. } => {
                    if let Some(m) = &file.canonical_module {
                        defined_module_members.insert((m.clone(), name.clone()));
                    } else {
                        defined_globals.insert(name.clone());
                    }
                }
                Stmt::Extend {
                    target, methods, ..
                } => {
                    let target_name = target_type_name(target);
                    for method in methods {
                        if let Stmt::Function { name, .. } = method {
                            defined_type_methods.insert((target_name.clone(), name.clone()));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Group remaining native/capability host symbols into deterministic module buckets.
    let mut buckets: BTreeMap<String, VirtualModuleBucket> = BTreeMap::new();

    for sym in host_symbols {
        let name = sym.name.trim();
        if name.is_empty()
            || name.starts_with("__")
            || name.starts_with("intrinsics")
            || name.contains('#')
            || name.contains("::")
            || name.ends_with(".__module__")
        {
            continue;
        }

        if let Some((prefix, member)) = name.split_once('.') {
            if member.is_empty() || member.contains('.') || member.starts_with("__") {
                continue;
            }
            let first_char = prefix.chars().next();
            let is_type_name = first_char.is_some_and(char::is_uppercase);

            if is_type_name {
                if defined_type_methods.contains(&(prefix.to_string(), member.to_string())) {
                    continue;
                }
                let (bucket_name, canonical) = bucket_for_type(prefix);
                let bucket = get_or_init_bucket(&mut buckets, bucket_name, canonical);
                let doc = sym
                    .documentation
                    .clone()
                    .unwrap_or_else(|| fallback_member_doc(prefix, member));
                bucket
                    .extensions
                    .entry(prefix.to_string())
                    .or_default()
                    .entry(member.to_string())
                    .or_insert_with(|| VirtualDecl {
                        name: member.to_string(),
                        detail: sym.detail.clone(),
                        kind: sym.kind,
                        doc,
                    });
            } else if let Some(builder_ty) = fluent_constructor_builder_type(prefix) {
                // Fluent constructor alias (`char.pose`, `bg.time`, `bgm.volume`, etc.).
                if defined_type_methods.contains(&(builder_ty.to_string(), member.to_string())) {
                    continue;
                }
                let (bucket_name, canonical) = bucket_for_type(builder_ty);
                let bucket = get_or_init_bucket(&mut buckets, bucket_name, canonical);
                let doc = sym
                    .documentation
                    .clone()
                    .unwrap_or_else(|| fallback_member_doc(prefix, member));
                bucket
                    .extensions
                    .entry(builder_ty.to_string())
                    .or_default()
                    .entry(member.to_string())
                    .or_insert_with(|| VirtualDecl {
                        name: member.to_string(),
                        detail: sym.detail.clone(),
                        kind: sym.kind,
                        doc,
                    });
            } else {
                // Namespace/module capability (`scene.hideCharacters`, `audio.stopBgm`, `story.goto`, ...).
                if defined_module_members.contains(&(prefix.to_string(), member.to_string())) {
                    continue;
                }
                let (bucket_name, canonical) = bucket_for_namespace(prefix, &used_uris);
                let bucket = get_or_init_bucket(&mut buckets, &bucket_name, canonical);
                let doc = sym
                    .documentation
                    .clone()
                    .unwrap_or_else(|| fallback_member_doc(prefix, member));
                bucket
                    .globals
                    .entry(member.to_string())
                    .or_insert_with(|| VirtualDecl {
                        name: member.to_string(),
                        detail: sym.detail.clone(),
                        kind: sym.kind,
                        doc,
                    });
            }
        } else {
            // Unqualified global function / type / variable.
            if defined_globals.contains(name) {
                continue;
            }
            let (bucket_name, canonical) = bucket_for_global(name);
            let bucket = get_or_init_bucket(&mut buckets, bucket_name, canonical);
            let doc = sym
                .documentation
                .clone()
                .unwrap_or_else(|| fallback_global_doc(name));
            bucket
                .globals
                .entry(name.to_string())
                .or_insert_with(|| VirtualDecl {
                    name: name.to_string(),
                    detail: sym.detail.clone(),
                    kind: sym.kind,
                    doc,
                });
        }
    }

    // Render each non-empty bucket into a deterministic, parse-clean `.hks` file.
    for (bucket_name, bucket) in buckets {
        if bucket.globals.is_empty() && bucket.extensions.is_empty() {
            continue;
        }
        let uri = format!("{BUILTIN_URI_PREFIX}{bucket_name}.hks");
        if used_uris.contains(&uri) {
            continue;
        }
        let source = render_virtual_module_source(&bucket_name, &bucket);
        used_uris.insert(uri.clone());
        files.push(BuiltinLibraryFile::new(uri, bucket.canonical_module, source));
    }

    files
}

fn target_type_name(ty: &hiraku_script::TypeExpr) -> String {
    match &ty.kind {
        hiraku_script::TypeExprKind::Named(name)
        | hiraku_script::TypeExprKind::Applied { name, .. } => name.clone(),
        _ => String::new(),
    }
}

fn get_or_init_bucket<'a>(
    buckets: &'a mut BTreeMap<String, VirtualModuleBucket>,
    bucket_name: &str,
    canonical_module: Option<String>,
) -> &'a mut VirtualModuleBucket {
    buckets
        .entry(bucket_name.to_string())
        .or_insert_with(|| VirtualModuleBucket {
            canonical_module,
            module_doc: module_doc_for(bucket_name).to_string(),
            globals: BTreeMap::new(),
            extensions: BTreeMap::new(),
        })
}

fn bucket_for_namespace(prefix: &str, used_uris: &BTreeSet<String>) -> (String, Option<String>) {
    let preferred_uri = format!("{BUILTIN_URI_PREFIX}{prefix}.hks");
    if used_uris.contains(&preferred_uri) {
        (format!("{prefix}_api"), Some(prefix.to_string()))
    } else {
        (prefix.to_string(), Some(prefix.to_string()))
    }
}

fn bucket_for_type(type_name: &str) -> (&'static str, Option<String>) {
    match type_name {
        "BackgroundBuilder"
        | "BackgroundOperation"
        | "CameraBuilder"
        | "CameraOperation"
        | "CameraScope"
        | "CameraProjection"
        | "CurtainBuilder"
        | "CurtainOperation"
        | "PictureBuilder"
        | "PictureShowBuilder"
        | "PictureHideBuilder"
        | "PictureExitBuilder"
        | "PictureTintBuilder"
        | "PictureOperation"
        | "FadeTransition"
        | "FadeTransitionHandle"
        | "SceneFadeBuilder"
        | "SceneEffectBuilder"
        | "PostProcessBuilder"
        | "PostProcess"
        | "ShaderEffect"
        | "ActorBuilder"
        | "ActorOperation"
        | "ActorIdentity"
        | "ActorSlot"
        | "Point"
        | "Easing" => ("scene", Some("scene".to_string())),
        "BgmBuilder"
        | "BgmOperation"
        | "SfxBuilder"
        | "SfxOperation"
        | "VoiceBuilder"
        | "VoiceOperation"
        | "AudioOperation"
        | "GuideBuilder" => ("audio", Some("audio".to_string())),
        "MovieBuilder" | "MovieStopBuilder" | "MovieOperation" => {
            ("movie", Some("movie".to_string()))
        }
        "Stage"
        | "StageLoadBuilder"
        | "StageLoadOperation"
        | "StageAnimationBuilder"
        | "StageCameraBuilder"
        | "StageShakeBuilder"
        | "StageViewBuilder" => ("stage", Some("stage".to_string())),
        "CountdownBuilder" | "Countdown" | "CountdownResetBuilder" => {
            ("clock", Some("clock".to_string()))
        }
        "ChoiceBuilder" | "OptionBuilder" | "Task" | "DelayBuilder" | "DelayOperation" => {
            ("story", Some("story".to_string()))
        }
        "UiNode" | "UiEffect" | "UiLength" | "UiOverlayBuilder" | "UiMountBuilder"
        | "MountedUi" | "UiUnmountBuilder" => ("ui_api", Some("ui".to_string())),
        "StorageOperation" => ("storage", Some("storage".to_string())),
        "PrinterBuilder" | "PrinterHideBuilder" | "PrinterRevealOperation" => {
            ("printer", Some("printer".to_string()))
        }
        _ => ("engine", None),
    }
}

fn bucket_for_global(name: &str) -> (&'static str, Option<String>) {
    match name {
        "bg" | "cg" | "camera" | "curtain" | "picture" | "screenEffect" | "postProcess"
        | "point" | "rect" | "color" => ("scene", Some("scene".to_string())),
        "bgm" | "sfx" | "voice" | "guide" => ("audio", Some("audio".to_string())),
        "movie" => ("movie", Some("movie".to_string())),
        "choice" | "option" | "par" | "seq" | "await" | "wait" | "delay" | "randomInt"
        | "log" | "exit" | "narrate" => ("story", Some("story".to_string())),
        "stage" => ("stage", Some("stage".to_string())),
        "Column" | "Row" | "Stack" | "Panel" | "Scroll" | "Text" | "Image" | "Button"
        | "Slider" | "Checkbox" | "TextInput" | "Spacer" | "text" | "button" | "slider"
        | "checkbox" | "textInput" | "choiceOptions" | "backlogItems" | "saveSlots" => {
            ("ui_api", Some("ui".to_string()))
        }
        _ => ("engine", None),
    }
}

fn module_doc_for(bucket: &str) -> &'static str {
    match bucket {
        "scene" => "Built-in scene, background, camera, curtain, and picture visual APIs.",
        "audio" => "Built-in audio APIs for background music (`bgm`), sound effects (`sfx`), and voice playback.",
        "movie" => "Built-in video and animated movie background playback APIs.",
        "storage" => "Built-in save-slot persistence and storage management APIs.",
        "story" => "Built-in story flow, branching choices, timing (`delay`), and concurrency (`par` / `seq`) APIs.",
        "clock" => "Built-in runtime clock and timing query APIs.",
        "printer" => "Built-in dialogue printer visibility, speed, and text-reveal APIs.",
        "stage" => "Built-in 3D/spatial stage loading, lighting, and actor placement APIs.",
        "ui_api" => "Built-in declarative UI overlay, screen management, and widget APIs.",
        "profile_api" => "Built-in low-level profile storage primitives.",
        "input" => "Built-in player input mode and policy APIs.",
        "localization" => "Built-in localization state, active language switching, and declared language queries.",
        "system" => "Built-in host environment and system locale query APIs.",
        _ => "Built-in Hiraku Engine native API declarations.",
    }
}

fn fallback_global_doc(name: &str) -> String {
    match name {
        "bg" => "Displays or transitions the scene background texture and returns a fluent `BackgroundBuilder`.".into(),
        "bgm" => "Starts or transitions background music playback and returns a fluent `BgmBuilder`.".into(),
        "sfx" => "Plays a sound effect clip and returns a fluent `SfxBuilder`.".into(),
        "voice" => "Plays a character voice clip and returns a fluent `VoiceBuilder`.".into(),
        "guide" => "Plays a UI/system voice guide clip.".into(),
        "camera" => "Configures camera zoom, pan, rotation, blur, or projection transitions.".into(),
        "curtain" => "Displays a full-screen color or dissolve mask curtain overlay.".into(),
        "picture" => "Displays and animates an independent foreground/overlay picture layer.".into(),
        "delay" => "Pauses story execution for the specified duration (chain `.interruptible()` or `.unscaled()`).".into(),
        "wait" => "Waits for the specified duration before advancing.".into(),
        "choice" => "Presents an interactive branching choice block to the player.".into(),
        "option" => "Declares a selectable branch inside a `choice` block.".into(),
        "par" => "Spawns a parallel task block executing concurrent story actions.".into(),
        "seq" => "Spawns a sequential task block executing ordered story actions.".into(),
        "await" => "Suspends execution until the given asynchronous task or operation completes.".into(),
        "randomInt" => "Returns a deterministic pseudo-random integer in the inclusive range `[min, max]`.".into(),
        "log" => "Writes a diagnostic message to the engine/editor log output.".into(),
        "exit" => "Terminates the current story session cleanly.".into(),
        "movie" => "Starts playing a movie asset on the background or overlay layer.".into(),
        _ => format!("Built-in Hiraku Engine API `{name}`."),
    }
}

fn fallback_member_doc(prefix: &str, member: &str) -> String {
    match (prefix, member) {
        ("story", "goto") => "Transfers story execution to the target script module.".into(),
        ("story", "call") => "Calls a target script module and resumes after it completes.".into(),
        ("story", "markScene") => "Marks the current execution point as a scene/rollback boundary.".into(),
        ("scene", "hideCharacters") => "Fades out and hides all currently visible character actors.".into(),
        ("audio", "stopBgm") => "Stops active background music playback with an optional fade-out.".into(),
        ("audio", "stopVoice") => "Stops any currently playing voice line.".into(),
        ("audio", "stopSfx") => "Stops active sound effects on the given channel.".into(),
        ("audio", "setBgmVolume") => "Adjusts the active background music volume over a duration.".into(),
        ("printer", "show") => "Shows the dialogue text printer UI.".into(),
        ("printer", "hide") => "Hides the dialogue text printer UI (optionally clearing displayed text).".into(),
        ("printer", "clear") => "Clears the currently displayed dialogue text.".into(),
        ("printer", "speed") => "Sets the character reveal speed multiplier for dialogue text.".into(),
        ("storage", "save") => "Saves the current story state into the specified save slot.".into(),
        ("storage", "load") => "Loads story state from the specified save slot.".into(),
        ("storage", "delete") => "Deletes the saved data stored in the specified slot.".into(),
        ("ui", "set") => "Binds a UI role (such as `.dialogue` or `.choice`) to a declarative UI component.".into(),
        ("ui", "open") => "Opens a modal declarative UI screen and awaits its return value.".into(),
        ("ui", "mount") => "Mounts a persistent declarative UI overlay by name.".into(),
        ("ui", "unmount") => "Unmounts a previously mounted declarative UI overlay.".into(),
        ("stage", "open") => "Loads and activates a 3D/spatial stage scene.".into(),
        ("system", "locale") => "Read-only normalized BCP-47 locale tag of the host OS or browser (e.g. `\"zh-CN\"`, `\"ja-JP\"`, `\"en-US\"`).".into(),
        ("localization", "lang") => "Active display language ID (must be declared in `settings.hson` `localization.languages`).".into(),
        ("localization", "secondary") => "Optional secondary display language ID for dual-language dialogue and history.".into(),
        ("localization", "languages") => "Returns the list of `{ id, name }` languages declared in `settings.hson`.".into(),
        ("ShaderEffect", "none") => "Clears any active custom shader effect on the target layer or picture.".into(),
        ("ShaderEffect", "named") => "Selects a project-authored `.effect.hson` / `.wesl` shader by its registered effect name.".into(),
        ("ShaderEffect", "strength") => "Sets the effect blend strength (`0.0..=1.0`, exposed via `fx.timing.y`).".into(),
        ("ShaderEffect", "param") => "Encodes a struct, record, tuple, list, or scalar into WGSL `var<uniform>` (`std140`) bytes in declaration order right after `timing: vec4<f32>`.".into(),
        ("UiNode", "shaderParam") => "Encodes a struct, record, tuple, list, or scalar into WGSL `var<uniform>` (`std140`) bytes bound at `@group(1) @binding(10)` for custom UI image shaders.".into(),
        ("String", "startsWith") => "Returns `true` when this string begins with `prefix`.".into(),
        (_, "time") => "Sets the transition or animation duration for this builder command.".into(),
        (_, "easing") => "Sets the interpolation easing curve for this transition.".into(),
        (_, "await") => "Suspends script execution until this operation finishes.".into(),
        (_, "cancel") => "Cancels this in-flight asynchronous operation.".into(),
        (_, "commit") => "Commits the configured builder command to the engine runtime.".into(),
        (_, "volume") => "Sets the playback gain multiplier (`0.0..=1.0`).".into(),
        (_, "looped") => "Controls whether playback repeats continuously.".into(),
        (_, "fadeIn") => "Sets the fade-in transition duration.".into(),
        (_, "dissolve") => "Transitions using a rule-image dissolve mask and edge softness.".into(),
        _ => format!("Built-in engine API `{prefix}.{member}`."),
    }
}

fn render_virtual_module_source(bucket_name: &str, bucket: &VirtualModuleBucket) -> String {
    let mut out = String::new();
    out.push_str(&format!("//! {}\n", bucket.module_doc));
    out.push_str("//!\n");
    out.push_str(&format!(
        "//! Read-only virtual declaration file (`builtin://{bucket_name}.hks`).\n\n"
    ));

    let mut first_section = true;
    for decl in bucket.globals.values() {
        if !first_section {
            out.push('\n');
        }
        first_section = false;
        write_doc_comment(&mut out, "", &decl.doc);
        out.push_str(&render_top_level_decl(decl));
        out.push('\n');
    }

    for (ty_name, methods) in &bucket.extensions {
        if methods.is_empty() {
            continue;
        }
        if !first_section {
            out.push('\n');
        }
        first_section = false;
        out.push_str(&format!("extend {ty_name} {{\n"));
        for (idx, method) in methods.values().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            write_doc_comment(&mut out, "    ", &method.doc);
            out.push_str(&render_method_decl(ty_name, method));
            out.push('\n');
        }
        out.push_str("}\n");
    }

    out
}

fn write_doc_comment(out: &mut String, indent: &str, doc: &str) {
    for line in doc.lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            out.push_str(indent);
            out.push_str("///\n");
        } else {
            out.push_str(indent);
            out.push_str("/// ");
            out.push_str(trimmed);
            out.push('\n');
        }
    }
}

fn render_top_level_decl(decl: &VirtualDecl) -> String {
    match decl.kind {
        CompletionKind::Type => format!("global struct {} {{}}", decl.name),
        CompletionKind::Variable => {
            let trimmed = decl.detail.trim();
            let kw = if trimmed.starts_with("var ") || trimmed.starts_with("global var ") {
                "var"
            } else {
                "let"
            };
            let ty = trimmed
                .split_once(':')
                .map(|(_, rhs)| sanitize_type_expr(rhs.trim()))
                .unwrap_or_else(|| "Any".to_string());
            let default_val = match ty.as_str() {
                "String" => "\"\"",
                "Bool" => "false",
                "Int" | "UInt" => "0",
                "Float" => "0.0",
                _ => "null",
            };
            let candidate = format!("global {kw} {}: {ty} = {default_val}", decl.name);
            if SyntaxTree::parse(candidate.as_str()).errors.is_empty() {
                candidate
            } else {
                format!("global {kw} {}: Any = null", decl.name)
            }
        }
        _ => {
            let (params, ret) = parse_detail_signature(&decl.detail, None);
            let candidate = format_fn_declaration("", &decl.name, &params, ret.as_deref());
            ensure_valid_hks_decl(candidate, "", &decl.name, false)
        }
    }
}

fn render_method_decl(receiver_type: &str, decl: &VirtualDecl) -> String {
    let (params, ret) = parse_detail_signature(&decl.detail, Some(receiver_type));
    let candidate = format_fn_declaration("    ", &decl.name, &params, ret.as_deref());
    ensure_valid_hks_decl(candidate, "    ", &decl.name, true)
}

fn format_fn_declaration(
    indent: &str,
    name: &str,
    params: &str,
    ret: Option<&str>,
) -> String {
    let ret_part = match ret {
        Some(r) if !r.is_empty() && r != "()" && r != "Unit" => format!(" -> {r}"),
        _ => String::new(),
    };
    format!(
        "{indent}global fn {name}({params}){ret_part} {{\n{indent}    // Native engine implementation\n{indent}}}"
    )
}

/// Validates that a generated HKS declaration parses with zero syntax errors; falls back to
/// a guaranteed-valid `Any` signature if a host detail string used non-HKS pseudo-syntax.
fn ensure_valid_hks_decl(candidate: String, indent: &str, name: &str, is_method: bool) -> String {
    let check_src = if is_method {
        format!("extend __Check {{\n{candidate}\n}}")
    } else {
        candidate.clone()
    };
    if SyntaxTree::parse(check_src.as_str()).errors.is_empty() {
        return candidate;
    }
    let fallback_params = if is_method { "self" } else { "" };
    format!(
        "{indent}global fn {name}({fallback_params}) {{\n{indent}    // Native engine implementation\n{indent}}}"
    )
}

/// Parses a `CompletionSymbol::detail` string such as `"fn scene.hideCharacters() -> FadeTransition"`
/// or `"fn bg(String) -> BackgroundBuilder"` into valid HKS parameter list + optional return type.
fn parse_detail_signature(detail: &str, receiver_type: Option<&str>) -> (String, Option<String>) {
    let trimmed = detail.trim();
    let Some(open_paren) = trimmed.find('(') else {
        let params = if receiver_type.is_some() {
            "self".to_string()
        } else {
            String::new()
        };
        return (params, None);
    };
    let Some(close_paren) = find_matching_paren(trimmed, open_paren) else {
        let params = if receiver_type.is_some() {
            "self".to_string()
        } else {
            String::new()
        };
        return (params, None);
    };

    let raw_params = trimmed[open_paren + 1..close_paren].trim();
    let raw_ret = trimmed[close_paren + 1..]
        .trim()
        .strip_prefix("->")
        .map(|s| sanitize_type_expr(s.trim()));

    let parts = split_top_level_commas(raw_params);
    let mut formatted: Vec<String> = Vec::new();
    let mut arg_index = 0usize;

    if receiver_type.is_some() {
        formatted.push("self".to_string());
    }

    for (idx, part) in parts.iter().enumerate() {
        let p = strip_leading_param_attributes(part).trim();
        if p.is_empty() || p == "..." {
            continue;
        }
        // Skip explicit leading `self` or receiver type when rendering an `extend` method.
        if idx == 0
            && let Some(recv) = receiver_type
            && (p == "self" || p.starts_with("self:") || p == recv)
        {
            continue;
        }
        if let Some((pname, pty)) = split_param_name_type(p) {
            let clean_ty = sanitize_type_expr(strip_param_default(pty));
            formatted.push(format!("{pname}: {clean_ty}"));
        } else if let Some(var_ty) = p.strip_prefix("...") {
            let clean_ty = sanitize_type_expr(strip_param_default(var_ty.trim()));
            let pname = if arg_index == 0 {
                "args".to_string()
            } else {
                format!("args{arg_index}")
            };
            formatted.push(format!("{pname}: [{clean_ty}]"));
            arg_index += 1;
        } else {
            let clean_ty = sanitize_type_expr(strip_param_default(p));
            let pname = infer_param_name(&clean_ty, arg_index, parts.len());
            formatted.push(format!("{pname}: {clean_ty}"));
            arg_index += 1;
        }
    }

    (formatted.join(", "), raw_ret)
}

fn strip_leading_param_attributes(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(after_at) = s.strip_prefix("@:") else {
            return s;
        };
        let ident_len = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_at.len());
        if ident_len == 0 {
            return s;
        }
        let rest = &after_at[ident_len..];
        if rest.starts_with('(') {
            if let Some(close) = find_matching_paren(rest, 0) {
                s = &rest[close + 1..];
                continue;
            }
            return s;
        }
        s = rest;
    }
}

fn strip_param_default(raw: &str) -> &str {
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    let mut angle = 0usize;
    let bytes = raw.as_bytes();
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' => angle += 1,
            '>' => {
                if idx > 0 && bytes[idx - 1] == b'-' {
                    continue;
                }
                angle = angle.saturating_sub(1);
            }
            '=' if paren == 0 && bracket == 0 && brace == 0 && angle == 0 => {
                let prev = idx.checked_sub(1).map(|p| bytes[p]);
                let next = bytes.get(idx + 1).copied();
                if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || next == Some(b'=') {
                    continue;
                }
                return raw[..idx].trim();
            }
            _ => {}
        }
    }
    raw.trim()
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (rel, ch) in s[open_idx..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut angle = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            ',' if paren == 0 && bracket == 0 && angle == 0 => {
                out.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn split_param_name_type(param: &str) -> Option<(&str, &str)> {
    let colon = param.find(':')?;
    let name = param[..colon].trim();
    let ty = param[colon + 1..].trim();
    if !name.is_empty()
        && !ty.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        Some((name, ty))
    } else {
        None
    }
}

fn infer_param_name(ty: &str, idx: usize, total: usize) -> String {
    let base = ty.trim_end_matches('?');
    let candidate = match base {
        "String" if total == 1 => "value",
        "Duration" => "duration",
        "Bool" => "enabled",
        "Point" => "position",
        "Easing" => "easing",
        "Module" => "target",
        "Task" => "task",
        "Actor" => "actor",
        _ => return if total == 1 { "value".to_string() } else { format!("arg{idx}") },
    };
    if idx == 0 {
        candidate.to_string()
    } else {
        format!("{candidate}{idx}")
    }
}

fn sanitize_type_expr(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "..." {
        return "Any".to_string();
    }
    if trimmed == "()" {
        return "Unit".to_string();
    }
    // Check if the type expression parses cleanly inside a dummy HKS type alias.
    let probe = format!("type __T = {trimmed}");
    if SyntaxTree::parse(probe.as_str()).errors.is_empty() {
        trimmed.to_string()
    } else {
        "Any".to_string()
    }
}
