//! Structured Command List model extracted from real Hiraku `.hks` AST + comments.
//!
//! `.hks` source text always remains the single source of truth; each [`CommandItem`]
//! keeps its exact byte span so Inspector edits modify source text losslessly and
//! compose cleanly with undo/redo and formatting.

use std::ops::Range;
use std::sync::LazyLock;

use hiraku_engine::authoring::{FluentApiSchema, fluent_api_schema};
use hiraku_script::ast::{BinaryOp, Block, Expr, ExprKind, Stmt};

static STORY_FLUENT_SCHEMA: LazyLock<FluentApiSchema> = LazyLock::new(fluent_api_schema);

/// Cached read-only fluent constructor, builder method, and enum schemas from `hiraku_engine`.
pub fn story_fluent_schema() -> &'static FluentApiSchema {
    &STORY_FLUENT_SCHEMA
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandKind {
    Comment,
    Dialogue,
    Background,
    Character,
    Audio,
    Choice,
    ChoiceOption,
    Wait,
    Navigate,
    Variable,
    Ui,
    ControlFlow,
    Parallel,
    Sequence,
    AwaitTask,
    Action,
    Declaration,
    Raw,
}

impl CommandKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Comment => "Comment",
            Self::Dialogue => "Dialogue",
            Self::Background => "Background",
            Self::Character => "Character",
            Self::Audio => "Audio",
            Self::Choice => "Choice",
            Self::ChoiceOption => "Choice Option",
            Self::Wait => "Wait",
            Self::Navigate => "Navigate",
            Self::Variable => "Variable",
            Self::Ui => "UI / Printer",
            Self::ControlFlow => "Control Flow",
            Self::Parallel => "Parallel Block",
            Self::Sequence => "Sequence Block",
            Self::AwaitTask => "Await Task",
            Self::Action => "Action Call",
            Self::Declaration => "Import / Cast",
            Self::Raw => "Script Statement",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncExecMode {
    /// `par { ... }.await()` / `seq { ... }.await()`
    WaitHere,
    /// `par { ... }` / `seq { ... }` (background fire-and-forget)
    Background,
    /// `let handle = par { ... }` (track handle for deferred `handle.await()`)
    Handle,
}

impl AsyncExecMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::WaitHere => "Wait Here",
            Self::Background => "Background",
            Self::Handle => "Wait Later",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentModifierCall {
    pub method: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandFields {
    Comment {
        text: String,
    },
    Dialogue {
        speaker: String,
        speaker_is_ident: bool,
        text: String,
    },
    Background {
        asset: String,
        transition: String,
        duration: String,
        frame: String,
        extra_chain: String,
        awaited: bool,
    },
    Character {
        name: String,
        pose: String,
        slot: String,
        visibility: String,
        duration: String,
        awaited: bool,
    },
    Audio {
        kind: String,
        track: String,
        channel: String,
        volume: String,
        duration: String,
        awaited: bool,
    },
    AudioStop {
        is_bgm: bool,
        channel: String,
        duration: String,
        awaited: bool,
    },
    Choice {
        prompt: String,
    },
    ChoiceOption {
        label: String,
        enable: String,
        params: String,
    },
    If {
        condition: String,
        is_else_if: bool,
        has_else: bool,
    },
    Else,
    While {
        condition: String,
    },
    Wait {
        duration: String,
        unscaled: bool,
        interruptible: bool,
        awaited: bool,
    },
    Navigate {
        is_call: bool,
        target: String,
        reset: String,
    },
    Variable {
        global: bool,
        mutable: bool,
        name: String,
        type_annotation: String,
        expr: String,
    },
    Assign {
        target: String,
        expr: String,
    },
    FluentCall {
        root_callee: String,
        receiver_is_var: bool,
        builder_type: String,
        root_args: Vec<String>,
        modifiers: Vec<FluentModifierCall>,
        /// Non-empty when bound via `let <handle_name> = <fluent_call>` for deferred `.await()`.
        handle_name: String,
    },
    AsyncBlock {
        is_par: bool,
        exec_mode: AsyncExecMode,
        handle_name: String,
    },
    ScopedBlock {
        callee: String,
        args: Vec<String>,
    },
    AwaitTask {
        handle: String,
        is_cancel: bool,
    },
    ActionCall {
        callee: String,
        args: Vec<String>,
        awaited: bool,
        handle_name: String,
    },
    Raw {
        code: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandItem {
    pub id: usize,
    pub indent: usize,
    pub kind: CommandKind,
    pub span: Range<usize>,
    pub line: usize,
    pub summary: String,
    pub raw_source: String,
    pub fields: CommandFields,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    Story,
    StagingAndEffects,
    Audio,
    TimingAndAsync,
    FlowAndNavigation,
    UiAndPrinter,
    DataAndState,
    Declarations,
}

impl CommandCategory {
    pub const ALL: [Self; 8] = [
        Self::Story,
        Self::StagingAndEffects,
        Self::Audio,
        Self::TimingAndAsync,
        Self::FlowAndNavigation,
        Self::UiAndPrinter,
        Self::DataAndState,
        Self::Declarations,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Story => "Story",
            Self::StagingAndEffects => "Staging & Effects",
            Self::Audio => "Audio",
            Self::TimingAndAsync => "Timing & Async",
            Self::FlowAndNavigation => "Flow & Navigation",
            Self::UiAndPrinter => "UI & Printer",
            Self::DataAndState => "Data & State",
            Self::Declarations => "Declarations",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Story => "Story",
            Self::StagingAndEffects => "Stage",
            Self::Audio => "Audio",
            Self::TimingAndAsync => "Async",
            Self::FlowAndNavigation => "Flow",
            Self::UiAndPrinter => "UI",
            Self::DataAndState => "Data",
            Self::Declarations => "Decl",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewCommandPreset {
    Dialogue,
    Narration,
    Background,
    Character,
    Picture,
    TransformPicture,
    HidePicture,
    TintPicture,
    NoisePicture,
    CaptureComp,
    RevealComp,
    Curtain,
    Shake,
    ClearPictures,
    HideCharacters,
    Video,
    Movie,
    Camera,
    PostProcess,
    Audio,
    Sfx,
    Voice,
    StopAudio,
    AudioVolume,
    Choice,
    If,
    While,
    Parallel,
    Sequence,
    AwaitTask,
    ClickSkip,
    Wait,
    ActionCall,
    Navigate,
    Call,
    SceneTitles,
    BindUi,
    OpenUi,
    PrinterHide,
    PrinterClear,
    Variable,
    GlobalVariable,
    Assign,
    ProfileWrite,
    StorageSuspend,
    CastActor,
    ModuleImport,
    Function,
    RawCode,
    Comment,
}

impl NewCommandPreset {
    pub const ALL: [Self; 50] = [
        // Story
        Self::Dialogue,
        Self::Narration,
        Self::Choice,
        Self::Comment,
        // Staging & Effects
        Self::Background,
        Self::Character,
        Self::Picture,
        Self::TransformPicture,
        Self::HidePicture,
        Self::TintPicture,
        Self::NoisePicture,
        Self::CaptureComp,
        Self::RevealComp,
        Self::Curtain,
        Self::Shake,
        Self::ClearPictures,
        Self::HideCharacters,
        Self::Video,
        Self::Movie,
        Self::Camera,
        Self::PostProcess,
        // Audio
        Self::Audio,
        Self::Sfx,
        Self::Voice,
        Self::StopAudio,
        Self::AudioVolume,
        // Timing & Async
        Self::Wait,
        Self::Parallel,
        Self::Sequence,
        Self::AwaitTask,
        Self::ClickSkip,
        // Flow & Navigation
        Self::Navigate,
        Self::Call,
        Self::If,
        Self::While,
        Self::SceneTitles,
        // UI & Printer
        Self::BindUi,
        Self::OpenUi,
        Self::PrinterHide,
        Self::PrinterClear,
        // Data & State
        Self::Variable,
        Self::GlobalVariable,
        Self::Assign,
        Self::ProfileWrite,
        Self::StorageSuspend,
        Self::ActionCall,
        Self::RawCode,
        // Declarations
        Self::CastActor,
        Self::ModuleImport,
        Self::Function,
    ];

    pub fn category(self) -> CommandCategory {
        match self {
            Self::Dialogue | Self::Narration | Self::Choice | Self::Comment => {
                CommandCategory::Story
            }
            Self::Background
            | Self::Character
            | Self::Picture
            | Self::TransformPicture
            | Self::HidePicture
            | Self::TintPicture
            | Self::NoisePicture
            | Self::CaptureComp
            | Self::RevealComp
            | Self::Curtain
            | Self::Shake
            | Self::ClearPictures
            | Self::HideCharacters
            | Self::Video
            | Self::Movie
            | Self::Camera
            | Self::PostProcess => CommandCategory::StagingAndEffects,
            Self::Audio | Self::Sfx | Self::Voice | Self::StopAudio | Self::AudioVolume => {
                CommandCategory::Audio
            }
            Self::Wait | Self::Parallel | Self::Sequence | Self::AwaitTask | Self::ClickSkip => {
                CommandCategory::TimingAndAsync
            }
            Self::Navigate | Self::Call | Self::If | Self::While | Self::SceneTitles => {
                CommandCategory::FlowAndNavigation
            }
            Self::BindUi | Self::OpenUi | Self::PrinterHide | Self::PrinterClear => {
                CommandCategory::UiAndPrinter
            }
            Self::Variable
            | Self::GlobalVariable
            | Self::Assign
            | Self::ProfileWrite
            | Self::StorageSuspend
            | Self::ActionCall
            | Self::RawCode => CommandCategory::DataAndState,
            Self::CastActor | Self::ModuleImport | Self::Function => CommandCategory::Declarations,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dialogue => "Dialogue",
            Self::Narration => "Narration",
            Self::Background => "Background",
            Self::Character => "Character",
            Self::Picture => "Picture",
            Self::TransformPicture => "Transform Picture",
            Self::HidePicture => "Hide Picture",
            Self::TintPicture => "Tint Picture",
            Self::NoisePicture => "Noise Picture",
            Self::CaptureComp => "Capture Comp",
            Self::RevealComp => "Reveal Comp",
            Self::Curtain => "Curtain",
            Self::Shake => "Shake",
            Self::ClearPictures => "Clear Pictures",
            Self::HideCharacters => "Hide Characters",
            Self::Video => "Video Picture",
            Self::Movie => "Movie",
            Self::Camera => "Camera",
            Self::PostProcess => "Post-Process",
            Self::Audio => "BGM Audio",
            Self::Sfx => "SFX",
            Self::Voice => "Voice",
            Self::StopAudio => "Stop Audio",
            Self::AudioVolume => "Audio Volume",
            Self::Choice => "Choice Block",
            Self::If => "If Branch",
            Self::While => "While Loop",
            Self::Parallel => "Parallel Block",
            Self::Sequence => "Sequence Block",
            Self::AwaitTask => "Await Task",
            Self::ClickSkip => "Click-Skip Block",
            Self::Wait => "Wait / Delay",
            Self::ActionCall => "Action / Call Fn",
            Self::Navigate => "Goto Script",
            Self::Call => "Call Script",
            Self::SceneTitles => "Scene Titles",
            Self::BindUi => "Bind UI",
            Self::OpenUi => "Open UI",
            Self::PrinterHide => "Printer Hide",
            Self::PrinterClear => "Printer Clear",
            Self::Variable => "Variable",
            Self::GlobalVariable => "Global Variable",
            Self::Assign => "Set Variable",
            Self::ProfileWrite => "Profile Write",
            Self::StorageSuspend => "Storage Suspend",
            Self::CastActor => "Cast Actor",
            Self::ModuleImport => "Module Import",
            Self::Function => "Function",
            Self::RawCode => "Code Statement",
            Self::Comment => "Comment",
        }
    }

    pub fn snippet(self) -> &'static str {
        match self {
            Self::Dialogue => "\"Speaker\": \"New dialogue line.\"",
            Self::Narration => "\"New narration line.\"",
            Self::Background => "bg(\"bg/default\").time(500ms)",
            Self::Character => "char(\"Hero\").pose(\"neutral\").show().time(300ms)",
            Self::Picture => "scene.picture(\"pic1\", \"bg/default\").at(.rel(50, 50)).time(500ms)",
            Self::TransformPicture => "scene.transformPicture(\"pic1\").at(.rel(50, 50)).time(500ms)",
            Self::HidePicture => "scene.hidePicture(\"pic1\").time(500ms)",
            Self::TintPicture => "scene.tintPicture(\"pic1\", 255, 255, 255, 255).time(500ms)",
            Self::NoisePicture => "scene.noisePicture(\"pic1\", 64, 50ms)",
            Self::CaptureComp => "scene.captureComposition().await()",
            Self::RevealComp => "scene.revealComposition().time(500ms).await()",
            Self::Curtain => "scene.curtain(1.0).time(500ms).await()",
            Self::Shake => "scene.shake(8, 8, 50ms).time(400ms)",
            Self::ClearPictures => "scene.clearPictures()",
            Self::HideCharacters => "scene.hideCharacters().time(300ms)",
            Self::Video => "scene.video(\"vid1\", \"movie/intro\").looped(false)",
            Self::Movie => "movie(\"movie/intro\").await()",
            Self::Camera => "camera(.canvas).zoom(1.05).time(500ms)",
            Self::PostProcess => "scene.postProcess(.canvas, .identity.saturation(0.0))",
            Self::Audio => "bgm(\"theme\").time(500ms)",
            Self::Sfx => "sfx(\"sfx/click\")",
            Self::Voice => "voice(\"voice/01\")",
            Self::StopAudio => "audio.stop(.bgm).time(500ms)",
            Self::AudioVolume => "audio.volume(.bgm, 0.5).time(500ms)",
            Self::Choice => {
                "choice {\n    option(\"Option A\") {\n        \"Narrator\": \"You chose A.\"\n    }\n    option(\"Option B\") {\n        \"Narrator\": \"You chose B.\"\n    }\n}"
            }
            Self::If => "if flag {\n    \"Narrator\": \"Condition matched.\"\n}",
            Self::While => "while flag {\n    delay().time(100ms).await()\n}",
            Self::Parallel => "par {\n    delay().time(500ms)\n}.await()",
            Self::Sequence => "seq {\n    delay().time(500ms)\n}.await()",
            Self::AwaitTask => "task_1.await()",
            Self::ClickSkip => "story.withClickSkip() {\n    delay().time(500ms).await()\n}",
            Self::Wait => "delay().time(500ms).await()",
            Self::ActionCall => "printer.hide().await()",
            Self::Navigate => "story.goto(\"\")",
            Self::Call => "story.call(\"\")",
            Self::SceneTitles => "story.sceneTitles([\"Chapter 1\"])",
            Self::BindUi => "ui.set(.dialogue, @ui.dialogue.view)",
            Self::OpenUi => "ui.open(@ui.title.view)",
            Self::PrinterHide => "printer.hide().await()",
            Self::PrinterClear => "printer.clear()",
            Self::Variable => "let flag = true",
            Self::GlobalVariable => "global var flag = false",
            Self::Assign => "flag = true",
            Self::ProfileWrite => "profile.write(\"flag\", true)",
            Self::StorageSuspend => "storage.setSuspendSlot(\"continue\")",
            Self::CastActor => "let hero = char(\"Hero\")",
            Self::ModuleImport => "let route = @root.route",
            Self::Function => "fn helper() {\n    delay().time(100ms).await()\n}",
            Self::RawCode => "printer.clear()",
            Self::Comment => "// Note",
        }
    }

    pub fn command_kind(self) -> CommandKind {
        match self {
            Self::Dialogue | Self::Narration => CommandKind::Dialogue,
            Self::Comment => CommandKind::Comment,
            Self::Choice => CommandKind::Choice,
            Self::Background
            | Self::Picture
            | Self::TransformPicture
            | Self::HidePicture
            | Self::TintPicture
            | Self::NoisePicture
            | Self::CaptureComp
            | Self::RevealComp
            | Self::Curtain
            | Self::Shake
            | Self::ClearPictures
            | Self::Video
            | Self::Movie
            | Self::Camera
            | Self::PostProcess => CommandKind::Background,
            Self::Character | Self::HideCharacters => CommandKind::Character,
            Self::Audio | Self::Sfx | Self::Voice | Self::StopAudio | Self::AudioVolume => {
                CommandKind::Audio
            }
            Self::Wait => CommandKind::Wait,
            Self::Parallel => CommandKind::Parallel,
            Self::Sequence => CommandKind::Sequence,
            Self::AwaitTask => CommandKind::AwaitTask,
            Self::If | Self::While | Self::ClickSkip => CommandKind::ControlFlow,
            Self::Navigate | Self::Call | Self::SceneTitles => CommandKind::Navigate,
            Self::BindUi | Self::OpenUi | Self::PrinterHide | Self::PrinterClear => CommandKind::Ui,
            Self::Variable | Self::GlobalVariable | Self::Assign => CommandKind::Variable,
            Self::ProfileWrite | Self::StorageSuspend | Self::ActionCall => CommandKind::Action,
            Self::CastActor | Self::ModuleImport | Self::Function => CommandKind::Declaration,
            Self::RawCode => CommandKind::Raw,
        }
    }
}

/// Precomputed byte offsets of every line start for $O(\log L)$ line-number lookups.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(source: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, &b) in source.as_bytes().iter().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    fn line_at(&self, byte_offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= byte_offset).max(1)
    }
}

/// Parses a `.hks` script into a flattened, indented Command List combining
/// AST statements and standalone `//` comments in source order.
pub fn parse_command_list(source: &str) -> (Vec<CommandItem>, Option<String>) {
    let line_idx = LineIndex::new(source);
    let mut items = Vec::new();
    let comments = collect_comment_items(source, &line_idx);

    let parse_error = match hiraku_script::parse_program(source) {
        Ok(program) => {
            for stmt in &program.statements {
                collect_stmt(source, &line_idx, stmt, 0, &mut items);
            }
            None
        }
        Err(errors) => {
            let msg = errors
                .into_iter()
                .map(|e| format!("{}..{}: {}", e.span.start, e.span.end, e.message))
                .collect::<Vec<_>>()
                .join("\n");
            // Fall back to line-based raw items so the user can still inspect & fix broken scripts.
            let mut offset = 0;
            for line_text in source.split_inclusive('\n') {
                let trimmed = line_text.trim();
                let start = offset + line_text.find(trimmed).unwrap_or(0);
                let end = start + trimmed.len();
                if !trimmed.is_empty() && !trimmed.starts_with("//") {
                    items.push(CommandItem {
                        id: 0,
                        indent: leading_indent_level(line_text),
                        kind: CommandKind::Raw,
                        span: start..end,
                        line: line_idx.line_at(start),
                        summary: trimmed.to_string(),
                        raw_source: trimmed.to_string(),
                        fields: CommandFields::Raw {
                            code: trimmed.to_string(),
                        },
                    });
                }
                offset += line_text.len();
            }
            Some(msg)
        }
    };

    items.extend(comments);
    items.sort_by_key(|item| (item.span.start, item.indent));
    for (idx, item) in items.iter_mut().enumerate() {
        item.id = idx;
    }

    (items, parse_error)
}

fn collect_comment_items(source: &str, line_idx: &LineIndex) -> Vec<CommandItem> {
    let mut out = Vec::new();
    let mut offset = 0;
    for raw_line in source.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        if let Some(body) = trimmed.strip_prefix("//") {
            let rel = raw_line.find("//").unwrap_or(0);
            let start = offset + rel;
            let end = start + trimmed.len();
            let text = body.trim().to_string();
            out.push(CommandItem {
                id: 0,
                indent: leading_indent_level(raw_line),
                kind: CommandKind::Comment,
                span: start..end,
                line: line_idx.line_at(start),
                summary: text.clone(),
                raw_source: trimmed.to_string(),
                fields: CommandFields::Comment { text },
            });
        }
        offset += raw_line.len();
    }
    out
}

fn collect_stmt(
    source: &str,
    line_idx: &LineIndex,
    stmt: &Stmt,
    indent: usize,
    out: &mut Vec<CommandItem>,
) {
    match stmt {
        Stmt::Expr(expr) => collect_expr_stmt(source, line_idx, expr, indent, out),
        Stmt::LetDestructure {
            names,
            value,
            span,
        } => {
            let val_src = slice(source, value.span.start..value.span.end);
            let joined: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
            let raw = slice(source, span.start..span.end);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Declaration,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("Import {} from {}", joined.join(", "), collapse_single_line(&val_src)),
                raw_source: raw.clone(),
                fields: CommandFields::Raw { code: raw },
            });
        }
        Stmt::Let {
            mutable,
            name,
            type_annotation,
            value,
            span,
        } => {
            // 1. `let h = par { ... }` or `let h = seq { ... }` -> first-class AsyncBlock container!
            if !*mutable
                && let Some((is_par, block, _awaited)) = try_extract_async_block(value)
            {
                let kind = if is_par {
                    CommandKind::Parallel
                } else {
                    CommandKind::Sequence
                };
                let label = if is_par { "Parallel" } else { "Sequence" };
                let count = block.statements.len();
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("{label} ({count}) → {name}"),
                    raw_source: slice(source, span.start..span.end),
                    fields: CommandFields::AsyncBlock {
                        is_par,
                        exec_mode: AsyncExecMode::Handle,
                        handle_name: name.clone(),
                    },
                });
                for child in &block.statements {
                    collect_stmt(source, line_idx, child, indent + 1, out);
                }
                return;
            }

            // 2. `let alice = char("alice")` or `let mod = @root.common` -> Declaration (collapsible Imports & Cast)
            let is_cast_or_module_import = !*mutable
                && (matches!(&value.kind, ExprKind::ModuleRef { .. })
                    || matches!(
                        &value.kind,
                        ExprKind::Call { callee, trailing_block: None, .. }
                            if callee_name(callee) == "char"
                    ));

            // 3. `let reveal = scene.revealComposition().time(2000ms)` -> FluentCall with handle_name
            if !*mutable
                && !is_cast_or_module_import
                && let Some((
                    kind,
                    summary,
                    CommandFields::FluentCall {
                        root_callee,
                        receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        ..
                    },
                )) = try_parse_fluent_call(source, value)
            {
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("{summary} → {name}"),
                    raw_source: slice(source, span.start..span.end),
                    fields: CommandFields::FluentCall {
                        root_callee,
                        receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        handle_name: name.clone(),
                    },
                });
                return;
            }

            // 4. `let res = ui.open(@...)` / `let t = someFn(...)` -> ActionCall with handle_name
            if !*mutable
                && !is_cast_or_module_import
                && let Some((kind, summary, fields)) =
                    try_parse_action_call(source, value, Some(name.clone()))
            {
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary,
                    raw_source: slice(source, span.start..span.end),
                    fields,
                });
                return;
            }

            let val_src = slice(source, value.span.start..value.span.end);
            let ty_src = type_annotation
                .as_ref()
                .map(|t| slice(source, t.span.start..t.span.end))
                .unwrap_or_default();
            let kw = if *mutable { "var" } else { "let" };
            let val_summary = collapse_single_line(&val_src);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: if is_cast_or_module_import {
                    CommandKind::Declaration
                } else {
                    CommandKind::Variable
                },
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: if is_cast_or_module_import {
                    format!("Cast / Alias {name} = {val_summary}")
                } else {
                    format!("{kw} {name} = {val_summary}")
                },
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Variable {
                    global: false,
                    mutable: *mutable,
                    name: name.clone(),
                    type_annotation: ty_src,
                    expr: val_src,
                },
            });
            // If RHS has a trailing block, also expose nested commands.
            if let ExprKind::Call {
                trailing_block: Some(block),
                ..
            } = &value.kind
            {
                for child in &block.statements {
                    collect_stmt(source, line_idx, child, indent + 1, out);
                }
            }
        }
        Stmt::Global {
            mutable,
            name,
            type_annotation,
            value,
            span,
        } => {
            let raw = slice(source, span.start..span.end);
            let ty_src = type_annotation
                .as_ref()
                .map(|t| slice(source, t.span.start..t.span.end))
                .unwrap_or_default();
            let kw = if *mutable { "var" } else { "let" };
            if let Some(val) = value {
                let val_src = slice(source, val.span.start..val.span.end);
                let val_summary = collapse_single_line(&val_src);
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Variable,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("global {kw} {name} = {val_summary}"),
                    raw_source: raw,
                    fields: CommandFields::Variable {
                        global: true,
                        mutable: *mutable,
                        name: name.clone(),
                        type_annotation: ty_src,
                        expr: val_src,
                    },
                });
            } else {
                out.push(CommandItem {
                    id: 0,
                    indent,
                    kind: CommandKind::Variable,
                    span: span.start..span.end,
                    line: line_idx.line_at(span.start),
                    summary: format!("global {kw} {name}: {ty_src}"),
                    raw_source: raw.clone(),
                    fields: CommandFields::Raw { code: raw },
                });
            }
        }
        Stmt::Assign {
            target,
            value,
            span,
        } => {
            let target_src = slice(source, target.span.start..target.span.end);
            let val_src = slice(source, value.span.start..value.span.end);
            let val_summary = collapse_single_line(&val_src);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Variable,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("{target_src} = {val_summary}"),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Assign {
                    target: target_src,
                    expr: val_src,
                },
            });
        }
        Stmt::If {
            condition,
            then_block,
            else_block,
            span,
        } => {
            collect_if_stmt(source, line_idx, condition, then_block, else_block.as_ref(), span.start..span.end, indent, false, out);
        }
        Stmt::While {
            condition,
            body,
            span,
        } => {
            let cond_src = slice(source, condition.span.start..condition.span.end);
            let human = super::condition_expr::humanize_condition(&cond_src);
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("While {human}"),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::While {
                    condition: cond_src,
                },
            });
            for child in &body.statements {
                collect_stmt(source, line_idx, child, indent + 1, out);
            }
        }
        Stmt::Break { span } => {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: "Break".to_string(),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Raw {
                    code: "break".to_string(),
                },
            });
        }
        Stmt::Continue { span } => {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: "Continue".to_string(),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Raw {
                    code: "continue".to_string(),
                },
            });
        }
        Stmt::Function {
            name, body, span, ..
        } => {
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Declaration,
                span: span.start..span.end,
                line: line_idx.line_at(span.start),
                summary: format!("Function {name}(...)"),
                raw_source: slice(source, span.start..span.end),
                fields: CommandFields::Raw {
                    code: slice(source, span.start..span.end),
                },
            });
            for child in &body.statements {
                collect_stmt(source, line_idx, child, indent + 1, out);
            }
        }
        other => {
            let span = stmt_span(other);
            let raw = slice(source, span.clone());
            let first_line = raw.lines().next().unwrap_or("").trim().to_string();
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::Raw,
                span: span.clone(),
                line: line_idx.line_at(span.start),
                summary: first_line,
                raw_source: raw.clone(),
                fields: CommandFields::Raw { code: raw },
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_if_stmt(
    source: &str,
    line_idx: &LineIndex,
    condition: &Expr,
    then_block: &Block,
    else_block: Option<&Block>,
    span: Range<usize>,
    indent: usize,
    is_else_if: bool,
    out: &mut Vec<CommandItem>,
) {
    let cond_src = slice(source, condition.span.start..condition.span.end);
    let prefix = if is_else_if { "Else when" } else { "When" };
    let human = super::condition_expr::humanize_condition(&cond_src);
    out.push(CommandItem {
        id: 0,
        indent,
        kind: CommandKind::ControlFlow,
        span: span.clone(),
        line: line_idx.line_at(span.start),
        summary: format!("{prefix} {human}"),
        raw_source: slice(source, span),
        fields: CommandFields::If {
            condition: cond_src,
            is_else_if,
            has_else: else_block.is_some(),
        },
    });
    for child in &then_block.statements {
        collect_stmt(source, line_idx, child, indent + 1, out);
    }
    if let Some(else_blk) = else_block {
        if else_blk.statements.len() == 1
            && let Stmt::If {
                condition: next_cond,
                then_block: next_then,
                else_block: next_else,
                span: next_span,
            } = &else_blk.statements[0]
        {
            collect_if_stmt(
                source,
                line_idx,
                next_cond,
                next_then,
                next_else.as_ref(),
                next_span.start..next_span.end,
                indent,
                true,
                out,
            );
        } else {
            let else_span = else_blk.span.start..else_blk.span.end;
            out.push(CommandItem {
                id: 0,
                indent,
                kind: CommandKind::ControlFlow,
                span: else_span.clone(),
                line: line_idx.line_at(else_span.start),
                summary: "Otherwise".to_string(),
                raw_source: slice(source, else_span),
                fields: CommandFields::Else,
            });
            for child in &else_blk.statements {
                collect_stmt(source, line_idx, child, indent + 1, out);
            }
        }
    }
}

fn collect_expr_stmt(
    source: &str,
    line_idx: &LineIndex,
    expr: &Expr,
    indent: usize,
    out: &mut Vec<CommandItem>,
) {
    let span = expr.span.start..expr.span.end;
    let raw = slice(source, span.clone());

    // 1. Dialogue: `"Speaker": "Text"` or standalone `"Narration"`
    if let ExprKind::Binary {
        left,
        op: BinaryOp::Colon,
        right,
    } = &expr.kind
    {
        let left_str = expr_as_string(left);
        let right_str = expr_as_string(right);
        let speaker_ident = expr_as_ident_path(left);
        let speaker = left_str
            .clone()
            .or_else(|| speaker_ident.clone())
            .unwrap_or_else(|| slice(source, left.span.start..left.span.end));
        let text = right_str
            .clone()
            .unwrap_or_else(|| slice(source, right.span.start..right.span.end));
        let summary = if speaker.is_empty() {
            text.clone()
        } else {
            format!("{speaker}: {text}")
        };
        let fields = match (left_str, speaker_ident, right_str) {
            (Some(s), _, Some(t)) => CommandFields::Dialogue {
                speaker: s,
                speaker_is_ident: false,
                text: t,
            },
            (None, Some(ident), Some(t)) => CommandFields::Dialogue {
                speaker: ident,
                speaker_is_ident: true,
                text: t,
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
        return;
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
                speaker: String::new(),
                speaker_is_ident: false,
                text: value.clone(),
            },
        });
        return;
    }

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
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, out);
        }
        return;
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
            for child in &block.statements {
                collect_stmt(source, line_idx, child, indent + 1, out);
            }
        }
        return;
    }

    // 2b. Scoped container blocks (`story.withClickSkip() { ... }`, `story.withInput(...) { ... }`)
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && matches!(
            callee_name(callee).as_str(),
            "story.withClickSkip" | "story.withInput"
        )
    {
        let callee_str = callee_name(callee);
        let args: Vec<String> = arguments
            .iter()
            .map(|a| slice(source, a.value.span.start..a.value.span.end))
            .collect();
        let count = block.statements.len();
        let summary = if callee_str == "story.withClickSkip" {
            format!("Click-Skip Block ({count})")
        } else if args.is_empty() {
            format!("{callee_str} ({count})")
        } else {
            format!("{callee_str}({}) ({count})", args.join(", "))
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::ControlFlow,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::ScopedBlock {
                callee: callee_str,
                args,
            },
        });
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, out);
        }
        return;
    }

    // 3. Fluent call chains (`bg(...).time(...)`, `char(...).pose(...)`, `bgm(...)`, `audio.stop(...)`, `delay().time(...)`, `story.goto(...)`)
    let chain = flatten_call_chain(expr);
    if let Some((root_name, root_args)) = chain.first() {
        match root_name.as_str() {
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
                if let Some((_, fluent_summary, fields)) = try_parse_fluent_call(source, expr) {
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
                    return;
                }
                if let Some((_, _, fields)) = try_parse_action_call(source, expr, None) {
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
                    return;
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
                return;
            }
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
                let transition = find_chain_arg_text(source, &chain, "transition");
                let duration = find_chain_arg_text(source, &chain, "time");
                let frame = find_chain_all_args_text(source, &chain, "frame");
                let awaited = has_zero_arg_chain(&chain, "await");
                let extra_chain = format_extra_chain(source, &chain, |m, argc| {
                    matches!(
                        (m, argc),
                        ("transition", 1) | ("time", 1) | ("frame", 1..=5) | ("await", 0)
                    )
                });
                let has_advanced_chain = asset_opt.is_none() || !extra_chain.is_empty();
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr)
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
                    return;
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
                return;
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
                let pose = find_chain_arg_string(&chain, "pose");
                let slot = find_chain_arg_text(source, &chain, "at");
                let duration = find_chain_arg_text(source, &chain, "time");
                let has_show = has_zero_arg_chain(&chain, "show");
                let has_hide = has_zero_arg_chain(&chain, "hide");
                let awaited = has_zero_arg_chain(&chain, "await");
                let visibility = if has_show && !has_hide {
                    "show".to_string()
                } else if has_hide && !has_show {
                    "hide".to_string()
                } else {
                    String::new()
                };
                let pose_is_literal = chain
                    .iter()
                    .skip(1)
                    .filter(|(m, _)| m == "pose")
                    .all(|(_, args)| args.len() == 1 && expr_as_string(&args[0].value).is_some());
                let pose_count = chain
                    .iter()
                    .skip(1)
                    .filter(|(m, _)| m == "pose")
                    .count();
                let has_advanced_chain = name_opt.is_none()
                    || (has_show && has_hide)
                    || !pose_is_literal
                    || pose_count > 1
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
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr)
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
                    return;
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
                return;
            }
            "bgm" | "sfx" | "voice" => {
                let track_opt = (root_args.len() == 1)
                    .then(|| root_args.first().and_then(|a| expr_as_string(&a.value)))
                    .flatten();
                let track = track_opt.clone().unwrap_or_else(|| {
                    root_args
                        .first()
                        .map(|a| slice(source, a.value.span.start..a.value.span.end))
                        .unwrap_or_default()
                });
                let channel = find_chain_arg_string(&chain, "channel");
                let channel_is_literal = chain
                    .iter()
                    .skip(1)
                    .filter(|(m, _)| m == "channel")
                    .all(|(_, args)| args.len() == 1 && expr_as_string(&args[0].value).is_some());
                let volume = find_chain_arg_text(source, &chain, "volume");
                let duration = find_chain_arg_text(source, &chain, "time");
                let awaited = has_zero_arg_chain(&chain, "await");
                let is_voice = root_name == "voice";
                let has_advanced_chain = track_opt.is_none()
                    || !channel_is_literal
                    || chain.iter().skip(1).any(|(m, args)| {
                        !matches!(
                            (m.as_str(), args.len()),
                            ("channel", 1) | ("volume", 1) | ("await", 0)
                        ) && !(m == "time" && args.len() == 1 && !is_voice)
                    });
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr)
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
                    return;
                }
                let mut summary = format!("{root_name} {track}");
                if !channel.is_empty() {
                    summary.push_str(&format!(" ch:{channel}"));
                }
                if !volume.is_empty() {
                    summary.push_str(&format!(" vol:{volume}"));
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
                            awaited,
                        }
                    },
                });
                return;
            }
            "audio.stop" => {
                let target = (root_args.len() == 1)
                    .then(|| root_args.first().and_then(|a| parse_audio_stop_target(&a.value)))
                    .flatten();
                let duration = find_chain_arg_text(source, &chain, "time");
                let awaited = has_zero_arg_chain(&chain, "await");
                let has_advanced_chain = target.is_none()
                    || chain.iter().skip(1).any(|(m, args)| {
                        !matches!((m.as_str(), args.len()), ("time", 1) | ("await", 0))
                    });
                if has_advanced_chain
                    && let Some((kind, fluent_summary, fields)) =
                        try_parse_fluent_call(source, expr)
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
                    return;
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
                            is_bgm,
                            channel,
                            duration,
                            awaited,
                        }
                    },
                });
                return;
            }
            name if name.starts_with("audio.") => {
                if let Some((kind, summary, fields)) = try_parse_fluent_call(source, expr) {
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
                return;
            }
            "delay" => {
                let duration = find_chain_arg_text(source, &chain, "time");
                let unscaled = has_zero_arg_chain(&chain, "unscaled");
                let interruptible = has_zero_arg_chain(&chain, "interruptible");
                let awaited = has_zero_arg_chain(&chain, "await");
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
                return;
            }
            "story.goto" | "story.call" => {
                let is_call = root_name == "story.call";
                let target_opt = root_args
                    .first()
                    .and_then(|a| super::graph::extract_nav_target(&a.value));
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
                return;
            }
            name if name.starts_with("ui.") || name.starts_with("printer.") => {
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
                if let Some((kind, summary, fields)) = try_parse_fluent_call(source, expr) {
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
                return;
            }
            _ => {}
        }
    }

    // 1. Standalone `par { ... }` / `par { ... }.await()` / `seq { ... }` / `seq { ... }.await()`
    if let Some((is_par, block, awaited)) = try_extract_async_block(expr) {
        let kind = if is_par {
            CommandKind::Parallel
        } else {
            CommandKind::Sequence
        };
        let label = if is_par { "Parallel" } else { "Sequence" };
        let count = block.statements.len();
        let exec_mode = if awaited {
            AsyncExecMode::WaitHere
        } else {
            AsyncExecMode::Background
        };
        let summary = if awaited {
            format!("{label} ({count}) · Wait")
        } else {
            format!("{label} ({count}) · Background")
        };
        out.push(CommandItem {
            id: 0,
            indent,
            kind,
            span,
            line: line_idx.line_at(expr.span.start),
            summary,
            raw_source: raw,
            fields: CommandFields::AsyncBlock {
                is_par,
                exec_mode,
                handle_name: String::new(),
            },
        });
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, out);
        }
        return;
    }

    // 2. Standalone deferred `handle.await()` / `handle.cancel()`
    if let Some((handle, is_cancel)) = try_parse_await_task(expr) {
        let verb = if is_cancel { "Cancel" } else { "Await" };
        out.push(CommandItem {
            id: 0,
            indent,
            kind: CommandKind::AwaitTask,
            span,
            line: line_idx.line_at(expr.span.start),
            summary: format!("{verb} {handle}"),
            raw_source: raw,
            fields: CommandFields::AwaitTask { handle, is_cancel },
        });
        return;
    }

    if let Some((kind, summary, fields)) = try_parse_fluent_call(source, expr) {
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

    // 3. General builtin or user-defined function calls (`profile.write(...)`, `beginAdvUi()`, `@mod.fn(...)`)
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
        for child in &block.statements {
            collect_stmt(source, line_idx, child, indent + 1, out);
        }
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
            speaker,
            speaker_is_ident,
            text,
        } => {
            let esc_text = escape_hks_string(text);
            if speaker.trim().is_empty() {
                format!("\"{esc_text}\"")
            } else if *speaker_is_ident {
                format!("{}: \"{esc_text}\"", speaker.trim())
            } else {
                let esc_speaker = escape_hks_string(speaker.trim());
                format!("\"{esc_speaker}\": \"{esc_text}\"")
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
            is_bgm,
            channel,
            duration,
            awaited,
        } => {
            let mut s = if *is_bgm {
                "audio.stop(.bgm)".to_string()
            } else {
                format!("audio.stop(.named(\"{}\"))", escape_hks_string(channel.trim()))
            };
            if !duration.trim().is_empty() {
                s.push_str(&format!(".time({})", duration.trim()));
            }
            if *awaited {
                s.push_str(".await()");
            }
            s
        }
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
            let mut s = format!("option(\"{}\") {body}", escape_hks_string(label));
            if !enable.trim().is_empty() {
                s.push_str(&format!(".enable({})", enable.trim()));
            }
            if !params.trim().is_empty() {
                s.push_str(&format!(".params({})", params.trim()));
            }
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

/// Generates updated `.hks` code for a single command and splices it into `source`
/// at `item.span`.
pub fn apply_command_edit(source: &str, item: &CommandItem, fields: &CommandFields) -> Option<String> {
    let replacement = render_command_replacement(source, item, fields)?;
    let mut out = String::with_capacity(source.len() + replacement.len());
    out.push_str(&source[..item.span.start]);
    out.push_str(&replacement);
    out.push_str(&source[item.span.end..]);
    Some(out)
}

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
            is_bgm,
            channel,
            duration,
            awaited,
        } => {
            let mut s = if *is_bgm {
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
    try_parse_fluent_call(&synthesized, expr).map(|(_, _, fluent)| fluent)
}

/// Inserts a new command snippet right after `after_item` (or at the end of the file).
pub fn insert_command_after(
    source: &str,
    after_item: Option<&CommandItem>,
    preset: NewCommandPreset,
) -> String {
    let snippet = preset.snippet();
    let Some(item) = after_item else {
        let mut out = source.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(snippet);
        out.push('\n');
        return out;
    };

    let line_end = source[item.span.end..]
        .find('\n')
        .map(|i| item.span.end + i + 1)
        .unwrap_or(source.len());
    let indent_str = "    ".repeat(item.indent);
    let indented = snippet
        .lines()
        .map(|l| format!("{indent_str}{l}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out = String::with_capacity(source.len() + indented.len() + 2);
    out.push_str(&source[..line_end]);
    if line_end == source.len() && !source.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&indented);
    out.push('\n');
    out.push_str(&source[line_end..]);
    out
}

/// Inserts a new `option("New Option") { ... }` inside a selected `choice` block,
/// or directly after a selected `option` sibling inside its parent `choice` block.
pub fn insert_option_into_choice(
    source: &str,
    items: &[CommandItem],
    selected_idx: usize,
) -> Option<String> {
    let item = items.get(selected_idx)?;
    match item.kind {
        CommandKind::Choice => {
            let body_snippet = "option(\"New Option\") {\n    \"Narrator\": \"Branch dialogue.\"\n}";
            insert_snippet_into_block(source, item, body_snippet)
        }
        CommandKind::ChoiceOption => {
            let line_end = source[item.span.end..]
                .find('\n')
                .map(|i| item.span.end + i + 1)
                .unwrap_or(source.len());
            let indent_str = "    ".repeat(item.indent);
            let snippet = format!(
                "{indent_str}option(\"New Option\") {{\n{indent_str}    \"Narrator\": \"Branch dialogue.\"\n{indent_str}}}\n"
            );
            let mut out = String::with_capacity(source.len() + snippet.len() + 2);
            out.push_str(&source[..line_end]);
            if line_end == source.len() && !source.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&snippet);
            out.push_str(&source[line_end..]);
            Some(out)
        }
        _ => None,
    }
}

/// Inserts an `else { ... }` branch right after the `then` block of an `if` / `else if` command
/// (if it does not already have an `else` clause).
pub fn insert_else_into_if(source: &str, item: &CommandItem) -> Option<String> {
    if !matches!(item.fields, CommandFields::If { has_else: false, .. }) {
        return None;
    }
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }
    let slice_text = &source[item.span.clone()];
    let open_rel = find_top_level_open_brace(slice_text)?;
    let close_rel = find_matching_brace(slice_text, open_rel)?;
    let after_then = item.span.start + close_rel + 1;
    if source[after_then..item.span.end]
        .trim_start()
        .starts_with("else")
    {
        return None;
    }
    let outer_indent = "    ".repeat(item.indent);
    let inner_indent = "    ".repeat(item.indent + 1);
    let else_snippet = format!(
        " else {{\n{inner_indent}\"Narrator\": \"Else branch.\"\n{outer_indent}}}"
    );
    let mut out = String::with_capacity(source.len() + else_snippet.len());
    out.push_str(&source[..after_then]);
    out.push_str(&else_snippet);
    out.push_str(&source[after_then..]);
    Some(out)
}

/// Inserts a new command preset inside the `{ ... }` body of a block command (such as `ChoiceOption`).
pub fn insert_command_into_block(
    source: &str,
    item: &CommandItem,
    preset: NewCommandPreset,
) -> Option<String> {
    insert_snippet_into_block(source, item, preset.snippet())
}

fn insert_snippet_into_block(
    source: &str,
    item: &CommandItem,
    snippet: &str,
) -> Option<String> {
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }
    let slice_text = &source[item.span.clone()];
    let open_rel = find_top_level_open_brace(slice_text)?;
    let close_rel = find_matching_brace(slice_text, open_rel)?;
    let close_abs = item.span.start + close_rel;
    let insert_pos = source[..close_abs]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(close_abs);
    let inner_indent = "    ".repeat(item.indent + 1);
    let indented = snippet
        .lines()
        .map(|l| format!("{inner_indent}{l}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out = String::with_capacity(source.len() + indented.len() + 4);
    if insert_pos <= item.span.start + open_rel {
        // Single-line `{}` block: expand into multi-line block.
        let outer_indent = "    ".repeat(item.indent);
        out.push_str(&source[..item.span.start + open_rel + 1]);
        out.push('\n');
        out.push_str(&indented);
        out.push('\n');
        out.push_str(&outer_indent);
        out.push_str(&source[close_abs..]);
    } else {
        out.push_str(&source[..insert_pos]);
        out.push_str(&indented);
        out.push('\n');
        out.push_str(&source[insert_pos..]);
    }
    Some(out)
}

/// Deletes `item`'s line(s) from `source`.
pub fn delete_command(source: &str, item: &CommandItem) -> Option<String> {
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }
    let line_start = source[..item.span.start]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let line_end = source[item.span.end..]
        .find('\n')
        .map(|i| item.span.end + i + 1)
        .unwrap_or(source.len());
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..line_start]);
    out.push_str(&source[line_end..]);
    Some(out)
}

/// Returns whether `item` is an attached continuation clause (`else` / `else if`)
/// that moves with its owning `if` statement rather than independently.
fn is_attached_branch_clause(item: &CommandItem) -> bool {
    matches!(
        item.fields,
        CommandFields::Else
            | CommandFields::If {
                is_else_if: true,
                ..
            }
    )
}

/// Finds the innermost enclosing block command whose byte span strictly contains `items[idx].span`.
fn enclosing_command_owner(items: &[CommandItem], idx: usize) -> Option<usize> {
    let target = &items[idx].span;
    (0..idx)
        .rev()
        .find(|&p| items[p].span.start < target.start && target.end <= items[p].span.end)
}

/// Returns the exclusive index immediately after `items[idx]` and all commands nested inside its span.
pub fn command_subtree_end(items: &[CommandItem], idx: usize) -> usize {
    let Some(item) = items.get(idx) else {
        return idx;
    };
    let end_byte = item.span.end;
    let mut end_idx = idx + 1;
    while end_idx < items.len() && items[end_idx].span.end <= end_byte {
        end_idx += 1;
    }
    end_idx
}

/// Computes all movable direct siblings sharing the same enclosing block as `command_idx`,
/// together with `command_idx`'s position in that sibling list.
///
/// Guarantees every returned sibling occupies a disjoint, line-aligned byte range safely inside
/// its enclosing block (so single-line `{ a; b }` blocks and `else` continuations are never corrupted).
pub fn movable_sibling_indices(
    source: &str,
    items: &[CommandItem],
    command_idx: usize,
) -> Option<(Vec<usize>, usize)> {
    let selected = items.get(command_idx)?;
    if is_attached_branch_clause(selected) {
        return None;
    }
    let owner = enclosing_command_owner(items, command_idx);
    let owner_span = owner.map(|p| items[p].span.clone());

    let mut siblings = Vec::new();
    let mut prev_end = 0usize;
    for (idx, item) in items.iter().enumerate() {
        if is_attached_branch_clause(item) {
            continue;
        }
        if enclosing_command_owner(items, idx) != owner {
            continue;
        }
        if item.span.start > item.span.end || item.span.end > source.len() {
            return None;
        }
        let range = full_lines_range(source, &item.span);
        if let Some(ref pspan) = owner_span
            && (range.start <= pspan.start || range.end > pspan.end)
        {
            return None;
        }
        if !siblings.is_empty() && range.start < prev_end {
            return None;
        }
        prev_end = range.end;
        siblings.push(idx);
    }

    let from_pos = siblings.iter().position(|&i| i == command_idx)?;
    if siblings.len() < 2 {
        return None;
    }
    Some((siblings, from_pos))
}

/// Moves `items[from_idx]` (including any nested child statements in its block) to `target_slot`
/// (`0..=siblings.len()`) within its movable sibling list.
///
/// Returns `(updated_source, new_command_index)`.
pub fn reorder_command_in_siblings(
    source: &str,
    items: &[CommandItem],
    from_idx: usize,
    target_slot: usize,
) -> Option<(String, usize)> {
    let (siblings, from_pos) = movable_sibling_indices(source, items, from_idx)?;
    if target_slot > siblings.len() || target_slot == from_pos || target_slot == from_pos + 1 {
        return None;
    }

    let from_range = full_lines_range(source, &items[from_idx].span);
    let moved_text = &source[from_range.clone()];

    let (out, moved_start_byte) = if target_slot < from_pos {
        let insert_at = full_lines_range(source, &items[siblings[target_slot]].span).start;
        if insert_at > from_range.start {
            return None;
        }
        let mut out = String::with_capacity(source.len() + 2);
        out.push_str(&source[..insert_at]);
        out.push_str(moved_text);
        if !moved_text.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&source[insert_at..from_range.start]);
        out.push_str(&source[from_range.end..]);
        (out, insert_at)
    } else {
        let after_idx = siblings[target_slot - 1];
        let insert_at = full_lines_range(source, &items[after_idx].span).end;
        if from_range.end > insert_at {
            return None;
        }
        let middle = &source[from_range.end..insert_at];
        let mut out = String::with_capacity(source.len() + 2);
        out.push_str(&source[..from_range.start]);
        out.push_str(middle);
        let extra_nl = if !middle.is_empty() && !middle.ends_with('\n') {
            out.push('\n');
            1
        } else {
            0
        };
        let moved_start = from_range.start + middle.len() + extra_nl;
        out.push_str(moved_text);
        out.push_str(&source[insert_at..]);
        (out, moved_start)
    };

    let (reparsed, _) = parse_command_list(&out);
    let new_idx = reparsed
        .iter()
        .position(|it| it.span.start >= moved_start_byte)
        .unwrap_or_else(|| reparsed.len().saturating_sub(1));
    Some((out, new_idx))
}

/// Moves a command up or down by one sibling position (`delta = -1` or `+1`) within its block.
pub fn move_top_level_command(
    source: &str,
    items: &[CommandItem],
    selected_idx: usize,
    delta: isize,
) -> Option<(String, usize)> {
    let (siblings, from_pos) = movable_sibling_indices(source, items, selected_idx)?;
    let target_slot = if delta < 0 {
        let up = (-delta) as usize;
        from_pos.checked_sub(up)?
    } else if delta > 0 {
        let down = delta as usize;
        let slot = from_pos + 1 + down;
        if slot > siblings.len() {
            return None;
        }
        slot
    } else {
        return None;
    };
    reorder_command_in_siblings(source, items, selected_idx, target_slot)
}

fn full_lines_range(source: &str, span: &Range<usize>) -> Range<usize> {
    let start = source[..span.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = source[span.end..]
        .find('\n')
        .map(|i| span.end + i + 1)
        .unwrap_or(source.len());
    start..end
}

pub fn escape_hks_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn slice(source: &str, range: Range<usize>) -> String {
    source
        .get(range)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Collapses multi-line expressions (such as `par { ... }`) into a compact single-line summary.
fn collapse_single_line(text: &str) -> String {
    let mut first = text.lines().next().unwrap_or("").trim().to_string();
    if text.contains('\n') {
        if first.ends_with('{') {
            first.push_str(" ... }");
        } else {
            first.push_str(" ...");
        }
    }
    first
}

fn leading_indent_level(line: &str) -> usize {
    let spaces = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .map(|b| if b == b'\t' { 4 } else { 1 })
        .sum::<usize>();
    spaces / 4
}

fn expr_as_string(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::String { value, .. } => Some(value.clone()),
        _ => None,
    }
}

fn callee_name(expr: &Expr) -> String {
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

fn extract_option_chain<'a>(
    expr: &'a Expr,
) -> Option<(
    &'a [hiraku_script::ast::Argument],
    Option<&'a hiraku_script::ast::Block>,
    Vec<(String, &'a [hiraku_script::ast::Argument])>,
)> {
    let mut modifiers = Vec::new();
    let mut cur = expr;
    while let ExprKind::Call {
        callee,
        arguments,
        trailing_block,
        ..
    } = &cur.kind
    {
        match &callee.kind {
            ExprKind::Ident(name) if name == "option" => {
                modifiers.reverse();
                return Some((arguments.as_slice(), trailing_block.as_ref(), modifiers));
            }
            ExprKind::Member { object, name } if matches!(object.kind, ExprKind::Call { .. }) => {
                modifiers.push((name.clone(), arguments.as_slice()));
                cur = object;
            }
            _ => return None,
        }
    }
    None
}

fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    for (idx, &b) in bytes.iter().enumerate().skip(open_idx) {
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_balanced_brace_slice(s: &str) -> Option<&str> {
    let open = find_top_level_open_brace(s)?;
    let close = find_matching_brace(s, open)?;
    Some(&s[open..=close])
}

/// Finds the first `{` at top level (outside string literals, parentheses, and `.{ ... }` struct literals).
fn find_top_level_open_brace(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut paren_depth = 0usize;
    let mut struct_depth = 0usize;
    let mut in_str = false;
    let mut escape = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'.' if bytes.get(i + 1) == Some(&b'{') => {
                struct_depth += 1;
                i += 1;
            }
            b'{' => {
                if paren_depth == 0 && struct_depth == 0 {
                    return Some(i);
                }
                if struct_depth > 0 {
                    struct_depth += 1;
                }
            }
            b'}' => {
                struct_depth = struct_depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn expr_as_ident_path(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(ident) => Some(ident.clone()),
        ExprKind::Member { object, name } => {
            let base = expr_as_ident_path(object)?;
            Some(format!("{base}.{name}"))
        }
        _ => None,
    }
}

fn params_arity_range(params: &[hiraku_engine::authoring::FluentParamSchema]) -> (usize, usize) {
    let min = params.iter().filter(|p| !p.optional).count();
    (min, params.len())
}

fn command_kind_for_fluent(builder_type: &str, root_callee: &str) -> CommandKind {
    if builder_type.starts_with("Actor")
        || root_callee == "char"
        || root_callee == "scene.hideCharacters"
    {
        CommandKind::Character
    } else if builder_type.starts_with("Picture")
        || builder_type.starts_with("Curtain")
        || builder_type.starts_with("Camera")
        || builder_type.starts_with("Composition")
        || builder_type.starts_with("Scene")
        || builder_type.starts_with("Fade")
        || builder_type.starts_with("Stage")
        || builder_type.starts_with("Movie")
        || root_callee.starts_with("scene.")
        || root_callee == "camera"
        || root_callee == "cg"
        || root_callee == "bg"
        || root_callee == "movie"
        || root_callee.starts_with("movie.")
    {
        CommandKind::Background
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
    {
        CommandKind::Wait
    } else if builder_type.starts_with("Printer")
        || builder_type.starts_with("Ui")
        || root_callee.starts_with("ui.")
        || root_callee.starts_with("printer.")
    {
        CommandKind::Ui
    } else {
        CommandKind::Raw
    }
}

fn format_fluent_summary(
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

fn try_parse_fluent_call(
    source: &str,
    expr: &Expr,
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
        if !callee_str.is_empty() && schema.constructor(&callee_str).is_some() {
            let ctor = schema.constructor(&callee_str)?;
            let (min_args, max_args) = params_arity_range(&ctor.params);
            if arguments.len() < min_args || arguments.len() > max_args {
                return None;
            }
            let root_args: Vec<String> = arguments
                .iter()
                .map(|a| slice(source, a.value.span.start..a.value.span.end))
                .collect();
            let modifiers: Vec<FluentModifierCall> = rev_modifiers.into_iter().rev().collect();

            let mut current_builder = ctor.builder_type.as_str();
            for m in &modifiers {
                let builder = schema.builder(current_builder)?;
                let method = builder.methods.iter().find(|entry| entry.name == m.method)?;
                let (min_m, max_m) = params_arity_range(&method.params);
                if m.args.len() < min_m || m.args.len() > max_m {
                    return None;
                }
                current_builder = method.return_type.as_str();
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
                | "intrinsics"
                | "dialogue"
                | "physics"
                | "system"
        )
    {
        let modifiers: Vec<FluentModifierCall> = rev_modifiers.into_iter().rev().collect();
        let mut current_builder = "Actor";
        for m in &modifiers {
            let builder = schema.builder(current_builder)?;
            let method = builder.methods.iter().find(|entry| entry.name == m.method)?;
            let (min_m, max_m) = params_arity_range(&method.params);
            if m.args.len() < min_m || m.args.len() > max_m {
                return None;
            }
            current_builder = method.return_type.as_str();
        }
        let kind = command_kind_for_fluent("Actor", var_name);
        let summary = format_fluent_summary(var_name, true, &[], &modifiers);
        return Some((
            kind,
            summary,
            CommandFields::FluentCall {
                root_callee: var_name.clone(),
                receiver_is_var: true,
                builder_type: "Actor".to_string(),
                root_args: Vec::new(),
                modifiers,
                handle_name: String::new(),
            },
        ));
    }

    None
}

/// Extracts `par { ... }`, `par { ... }.await()`, `seq { ... }`, or `seq { ... }.await()`.
fn try_extract_async_block(expr: &Expr) -> Option<(bool, &Block, bool)> {
    // Case A: `par { ... }.await()` or `seq { ... }.await()`
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
        && arguments.is_empty()
        && let ExprKind::Member { object, name } = &callee.kind
        && name == "await"
        && let Some((is_par, block, false)) = try_extract_async_block(object)
    {
        return Some((is_par, block, true));
    }

    // Case B: `par { ... }` or `seq { ... }`
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
        && arguments.is_empty()
        && let ExprKind::Ident(name) = &callee.kind
        && (name == "par" || name == "seq")
    {
        return Some((name == "par", block, false));
    }

    None
}

/// Extracts standalone `<ident>.await()` or `<ident>.cancel()`.
fn try_parse_await_task(expr: &Expr) -> Option<(String, bool)> {
    let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
    else {
        return None;
    };
    if !arguments.is_empty() {
        return None;
    }
    let ExprKind::Member { object, name } = &callee.kind else {
        return None;
    };
    if name != "await" && name != "cancel" {
        return None;
    }
    let ExprKind::Ident(handle) = &object.kind else {
        return None;
    };
    Some((handle.clone(), name == "cancel"))
}

/// Extracts a general single call (`ui.set(...)`, `printer.hide().await()`, `profile.write(...)`,
/// `beginAdvUi()`, `@common.fadeOut(500ms)`), optionally awaited or bound to `handle_name`.
fn try_parse_action_call(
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
    } else if callee_str.starts_with("stage.") || callee_str.starts_with("scene.") {
        CommandKind::Background
    } else if callee_str.starts_with("audio.") {
        CommandKind::Audio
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

fn format_action_summary(callee: &str, args: &[String], awaited: bool, handle: &str) -> String {
    let base = match callee {
        "ui.set" if args.len() >= 2 => {
            let role = args[0].trim().trim_start_matches('.');
            format!("Bind UI · {role} → {}", args[1].trim())
        }
        "ui.open" if !args.is_empty() => format!("Open UI {}", args[0].trim()),
        "printer.hide" => "Hide Dialogue Box".to_string(),
        "printer.show" => "Show Dialogue Box".to_string(),
        "printer.clear" => "Clear Dialogue Box".to_string(),
        "story.input" if !args.is_empty() => format!("Story Input {}", args[0].trim()),
        "story.sceneTitles" if !args.is_empty() => format!("Scene Titles {}", args[0].trim()),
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

/// Parses an `AudioStopTarget` argument: `.bgm` -> `Some((true, ""))`,
/// `.named("ch")` -> `Some((false, "ch"))`.
fn parse_audio_stop_target(expr: &Expr) -> Option<(bool, String)> {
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

fn has_zero_arg_chain(
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> bool {
    chain
        .iter()
        .skip(1)
        .any(|(m, args)| m == method && args.is_empty())
}

fn flatten_call_chain<'a>(expr: &'a Expr) -> Vec<(String, &'a [hiraku_script::ast::Argument])> {
    let mut chain = Vec::new();
    let mut cur = expr;
    while let ExprKind::Call {
        callee, arguments, ..
    } = &cur.kind
    {
        match &callee.kind {
            ExprKind::Member { object, name } => {
                // If `object` is another Call, it's a fluent method chain; otherwise it's `ns.fn(...)`.
                if matches!(object.kind, ExprKind::Call { .. }) {
                    chain.push((name.clone(), arguments.as_slice()));
                    cur = object;
                } else {
                    chain.push((callee_name(callee), arguments.as_slice()));
                    break;
                }
            }
            _ => {
                chain.push((callee_name(callee), arguments.as_slice()));
                break;
            }
        }
    }
    chain.reverse();
    chain
}

fn find_chain_arg_text(
    source: &str,
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> String {
    chain
        .iter()
        .find(|(m, _)| m == method)
        .and_then(|(_, args)| args.first())
        .map(|a| slice(source, a.value.span.start..a.value.span.end))
        .unwrap_or_default()
}

fn find_chain_all_args_text(
    source: &str,
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> String {
    chain
        .iter()
        .find(|(m, _)| m == method)
        .map(|(_, args)| {
            args.iter()
                .map(|a| slice(source, a.value.span.start..a.value.span.end))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn format_extra_chain(
    source: &str,
    chain: &[(String, &[hiraku_script::ast::Argument])],
    is_handled: impl Fn(&str, usize) -> bool,
) -> String {
    let mut out = String::new();
    for (method, args) in chain.iter().skip(1) {
        if is_handled(method.as_str(), args.len()) {
            continue;
        }
        let arg_str = args
            .iter()
            .map(|a| slice(source, a.value.span.start..a.value.span.end))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(".{method}({arg_str})"));
    }
    out
}

/// Replaces only the first string literal argument of the root call in a fluent chain
/// (e.g. `bg("old").frame(...).transition(.fade)` -> `bg("new").frame(...).transition(.fade)`).
fn patch_root_call_first_string_arg(old: &str, new_val: &str) -> Option<String> {
    let parsed = hiraku_script::parse_program(old).ok()?;
    let Stmt::Expr(expr) = parsed.statements.first()? else {
        return None;
    };
    let mut cur = expr;
    let first_arg_span = loop {
        match &cur.kind {
            ExprKind::Call {
                callee, arguments, ..
            } => match &callee.kind {
                ExprKind::Member { object, .. }
                    if matches!(object.kind, ExprKind::Call { .. }) =>
                {
                    cur = object.as_ref();
                }
                _ => {
                    let first = arguments.first()?;
                    break first.value.span.start..first.value.span.end;
                }
            },
            _ => return None,
        }
    };
    if first_arg_span.start > first_arg_span.end || first_arg_span.end > old.len() {
        return None;
    }
    let mut out = String::with_capacity(old.len() + new_val.len() + 4);
    out.push_str(&old[..first_arg_span.start]);
    out.push('"');
    out.push_str(&escape_hks_string(new_val));
    out.push('"');
    out.push_str(&old[first_arg_span.end..]);
    Some(out)
}

fn find_chain_arg_string(
    chain: &[(String, &[hiraku_script::ast::Argument])],
    method: &str,
) -> String {
    chain
        .iter()
        .find(|(m, _)| m == method)
        .and_then(|(_, args)| args.first())
        .and_then(|a| expr_as_string(&a.value))
        .unwrap_or_default()
}

fn stmt_span(stmt: &Stmt) -> Range<usize> {
    match stmt {
        Stmt::Return { span, .. }
        | Stmt::Property { span, .. }
        | Stmt::Extend { span, .. }
        | Stmt::Protocol { span, .. }
        | Stmt::Enum { span, .. }
        | Stmt::Struct { span, .. }
        | Stmt::TypeAlias { span, .. }
        | Stmt::Function { span, .. }
        | Stmt::Let { span, .. }
        | Stmt::LetDestructure { span, .. }
        | Stmt::Global { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span } => span.start..span.end,
        Stmt::Expr(e) => e.span.start..e.span.end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dialogue_choice_and_navigation_with_indentation() {
        let src = r#"// Intro comment
"Hero": "Hello world!"
choice {
    option("Go A") {
        story.goto(@route_a.day1)
    }
    option("Go B") {
        delay().time(500ms).await()
    }
}
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items[0].kind, CommandKind::Comment);
        assert_eq!(items[1].kind, CommandKind::Dialogue);
        assert_eq!(items[2].kind, CommandKind::Choice);
        assert_eq!(items[3].kind, CommandKind::ChoiceOption);
        assert_eq!(items[3].indent, 1);
        assert_eq!(items[4].kind, CommandKind::Navigate);
        assert_eq!(items[4].indent, 2);
        assert_eq!(items[5].kind, CommandKind::ChoiceOption);
        assert_eq!(items[6].kind, CommandKind::Wait);
        assert_eq!(items[6].indent, 2);
    }

    #[test]
    fn lossless_dialogue_edit_updates_exact_span() {
        let src = "\"Hero\": \"Old line\"\ndelay().time(500ms).await()\n";
        let (items, _) = parse_command_list(src);
        let updated = apply_command_edit(
            src,
            &items[0],
            &CommandFields::Dialogue {
                speaker: "Guide".into(),
                speaker_is_ident: false,
                text: "New line".into(),
            },
        )
        .unwrap();
        assert_eq!(
            updated,
            "\"Guide\": \"New line\"\ndelay().time(500ms).await()\n"
        );
    }

    #[test]
    fn choice_and_chained_option_roundtrip_and_insert_option() {
        let src = r#"choice("Pick a door") {
    option("Secret Door") {
        story.call(@secret_route)
    }.enable(g_clearedA && g_clearedB)
}
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items[0].kind, CommandKind::Choice);
        assert_eq!(
            items[0].fields,
            CommandFields::Choice {
                prompt: "Pick a door".into()
            }
        );
        assert_eq!(items[1].kind, CommandKind::ChoiceOption);
        assert_eq!(
            items[1].fields,
            CommandFields::ChoiceOption {
                label: "Secret Door".into(),
                enable: "g_clearedA && g_clearedB".into(),
                params: String::new(),
            }
        );
        assert_eq!(items[2].kind, CommandKind::Navigate);
        assert_eq!(items[2].indent, 2);

        let edited = apply_command_edit(
            src,
            &items[1],
            &CommandFields::ChoiceOption {
                label: "True Door".into(),
                enable: "g_unlocked".into(),
                params: "{ slot: 1 }".into(),
            },
        )
        .unwrap();
        assert!(edited.contains("option(\"True Door\") {"));
        assert!(edited.contains(".enable(g_unlocked).params({ slot: 1 })"));
        assert!(edited.contains("story.call(@secret_route)"));

        let added = insert_option_into_choice(&edited, &parse_command_list(&edited).0, 0).unwrap();
        let (items_after, err_after) = parse_command_list(&added);
        assert!(err_after.is_none(), "inserted option should parse cleanly: {err_after:?}");
        let option_count = items_after
            .iter()
            .filter(|i| i.kind == CommandKind::ChoiceOption)
            .count();
        assert_eq!(option_count, 2);
    }

    #[test]
    fn parses_structured_if_else_if_else_and_edits_losslessly() {
        let src = r#"if a > 1 {
    "A": "Branch 1"
} else {
    if b == 2 {
        "B": "Branch 2"
    } else {
        "C": "Fallback"
    }
}
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].summary, "When a > 1");
        assert_eq!(items[0].indent, 0);
        assert_eq!(
            items[0].fields,
            CommandFields::If {
                condition: "a > 1".into(),
                is_else_if: false,
                has_else: true,
            }
        );
        assert_eq!(items[1].indent, 1);
        assert_eq!(items[2].summary, "Else when b == 2");
        assert_eq!(items[2].indent, 0);
        assert_eq!(
            items[2].fields,
            CommandFields::If {
                condition: "b == 2".into(),
                is_else_if: true,
                has_else: true,
            }
        );
        assert_eq!(items[3].indent, 1);
        assert_eq!(items[4].summary, "Otherwise");
        assert_eq!(items[4].indent, 0);
        assert_eq!(items[4].fields, CommandFields::Else);
        assert_eq!(items[5].indent, 1);

        // Lossless condition edit preserves `then` and `else { if ... }` bodies.
        let edited = apply_command_edit(
            src,
            &items[0],
            &CommandFields::If {
                condition: "score >= 10".into(),
                is_else_if: false,
                has_else: true,
            },
        )
        .unwrap();
        assert!(edited.starts_with("if score >= 10 {"));
        assert!(edited.contains("if b == 2"));
        assert!(edited.contains("\"C\": \"Fallback\""));

        // `insert_else_into_if` appends an else block when absent.
        let simple = "if flag {\n    \"A\": \"Hi\"\n}\n";
        let (s_items, s_err) = parse_command_list(simple);
        assert!(s_err.is_none());
        let with_else = insert_else_into_if(simple, &s_items[0]).unwrap();
        let (w_items, w_err) = parse_command_list(&with_else);
        assert!(w_err.is_none(), "with_else error: {w_err:?}");
        assert!(w_items.iter().any(|i| i.fields == CommandFields::Else));
    }

    #[test]
    fn parses_and_edits_audio_stop_audio_wait_assign_and_character_losslessly() {
        let src = r#"audio.stop(.bgm)
audio.stop(.named("lse1")).time(1000ms)
bgm("bgm/007/001").volume(0.8).time(500ms)
voice("voice/01").volume(0.9)
delay().unscaled().interruptible().time(2000ms).await()
g_flag = true
char("Hero").pose("neutral").show().time(300ms)
bgm("theme").looped()
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 8);

        // 0: audio.stop(.bgm) -> switch to named channel + add fade time + await
        assert_eq!(
            items[0].fields,
            CommandFields::AudioStop {
                is_bgm: true,
                channel: String::new(),
                duration: String::new(),
                awaited: false,
            }
        );
        let edited_stop = apply_command_edit(
            src,
            &items[0],
            &CommandFields::AudioStop {
                is_bgm: false,
                channel: "se1".into(),
                duration: "500ms".into(),
                awaited: true,
            },
        )
        .unwrap();
        assert!(edited_stop.starts_with("audio.stop(.named(\"se1\")).time(500ms).await()\n"));

        // 1: audio.stop(.named("lse1")).time(1000ms) -> edit channel name cleanly
        assert_eq!(
            items[1].fields,
            CommandFields::AudioStop {
                is_bgm: false,
                channel: "lse1".into(),
                duration: "1000ms".into(),
                awaited: false,
            }
        );
        let edited_named = apply_command_edit(
            src,
            &items[1],
            &CommandFields::AudioStop {
                is_bgm: false,
                channel: "lse2".into(),
                duration: "250ms".into(),
                awaited: false,
            },
        )
        .unwrap();
        assert!(edited_named.contains("audio.stop(.named(\"lse2\")).time(250ms)\n"));

        // 2: bgm with .volume and .time
        assert_eq!(
            items[2].fields,
            CommandFields::Audio {
                kind: "bgm".into(),
                track: "bgm/007/001".into(),
                channel: String::new(),
                volume: "0.8".into(),
                duration: "500ms".into(),
                awaited: false,
            }
        );

        // 3: voice with .volume (must never emit `.time(...)`)
        assert_eq!(
            items[3].fields,
            CommandFields::Audio {
                kind: "voice".into(),
                track: "voice/01".into(),
                channel: String::new(),
                volume: "0.9".into(),
                duration: String::new(),
                awaited: false,
            }
        );

        // 4: delay().unscaled().interruptible().time(2000ms).await() preserves modifiers
        assert_eq!(
            items[4].fields,
            CommandFields::Wait {
                duration: "2000ms".into(),
                unscaled: true,
                interruptible: true,
                awaited: true,
            }
        );
        let edited_wait = apply_command_edit(
            src,
            &items[4],
            &CommandFields::Wait {
                duration: "1500ms".into(),
                unscaled: true,
                interruptible: true,
                awaited: true,
            },
        )
        .unwrap();
        assert!(edited_wait.contains("delay().unscaled().interruptible().time(1500ms).await()\n"));

        // 5: Assign stays assignment (NEVER turns into `var g_flag = ...`)
        assert_eq!(
            items[5].fields,
            CommandFields::Assign {
                target: "g_flag".into(),
                expr: "true".into(),
            }
        );
        let edited_assign = apply_command_edit(
            src,
            &items[5],
            &CommandFields::Assign {
                target: "g_flag".into(),
                expr: "false".into(),
            },
        )
        .unwrap();
        assert!(edited_assign.contains("\ng_flag = false\n"));
        assert!(!edited_assign.contains("var g_flag"));

        // 6: Character with .show() stays structured
        assert_eq!(
            items[6].fields,
            CommandFields::Character {
                name: "Hero".into(),
                pose: "neutral".into(),
                slot: String::new(),
                visibility: "show".into(),
                duration: "300ms".into(),
                awaited: false,
            }
        );

        // 7: Advanced audio modifier (.looped()) routes through FluentCall cleanly
        assert!(matches!(
            &items[7].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "bgm"
                && builder_type == "MusicBuilder"
                && modifiers.len() == 1
                && modifiers[0].method == "looped"
        ));
    }

    #[test]
    fn choice_and_if_with_braces_in_header_preserve_body() {
        let src = "choice(\"Pick {A}\") {\n    option(\"A\") {\n        \"N\": \"ok\"\n    }\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());
        let edited = apply_command_edit(
            src,
            &items[0],
            &CommandFields::Choice {
                prompt: "Pick {B}".into(),
            },
        )
        .unwrap();
        assert!(edited.starts_with("choice(\"Pick {B}\") {\n"));
        assert!(edited.contains("option(\"A\")"));
    }

    #[test]
    fn drag_reorder_moves_top_level_and_nested_block_siblings_cleanly() {
        let src = "\"A\": \"one\"\nif flag {\n    \"B\": \"in_if_1\"\n    \"C\": \"in_if_2\"\n} else {\n    \"D\": \"in_else\"\n}\n\"E\": \"last\"";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());

        // Move last top-level command ("E") before first ("A") — handles EOF without trailing newline.
        let e_idx = items.iter().position(|c| c.summary.contains("last")).unwrap();
        let (moved_up, new_idx) = reorder_command_in_siblings(src, &items, e_idx, 0).unwrap();
        assert!(moved_up.starts_with("\"E\": \"last\"\n\"A\": \"one\"\n"));
        assert_eq!(new_idx, 0);

        // Move whole `if/else` block down past "E" (preserving nested body intact).
        let if_idx = items
            .iter()
            .position(|c| matches!(&c.fields, CommandFields::If { condition, .. } if condition == "flag"))
            .unwrap();
        let (siblings, _) = movable_sibling_indices(src, &items, if_idx).unwrap();
        assert_eq!(siblings.len(), 3, "top-level siblings: A, if/else, E");
        let (moved_down, new_if_idx) =
            reorder_command_in_siblings(src, &items, if_idx, 3).unwrap();
        assert!(moved_down.starts_with("\"A\": \"one\"\n\"E\": \"last\"\nif flag {"));
        let (reparsed, err2) = parse_command_list(&moved_down);
        assert!(err2.is_none());
        assert!(matches!(
            &reparsed[new_if_idx].fields,
            CommandFields::If { condition, .. } if condition == "flag"
        ));

        // Reorder nested siblings inside `if` without crossing into `else`.
        let b_idx = items.iter().position(|c| c.summary.contains("in_if_1")).unwrap();
        let (if_siblings, from_pos) = movable_sibling_indices(src, &items, b_idx).unwrap();
        assert_eq!(if_siblings.len(), 2);
        assert_eq!(from_pos, 0);
        let (nested_moved, new_b_idx) =
            reorder_command_in_siblings(src, &items, b_idx, 2).unwrap();
        assert!(nested_moved.contains("    \"C\": \"in_if_2\"\n    \"B\": \"in_if_1\"\n} else {"));
        let (reparsed2, err3) = parse_command_list(&nested_moved);
        assert!(err3.is_none());
        assert!(reparsed2[new_b_idx].summary.contains("in_if_1"));

        // `else` clause itself cannot be independently dragged away from its `if`.
        let else_idx = items
            .iter()
            .position(|c| matches!(c.fields, CommandFields::Else))
            .unwrap();
        assert!(movable_sibling_indices(src, &items, else_idx).is_none());
    }

    #[test]
    fn background_with_frame_stays_structured_and_preserves_call_order_when_swapping_asset() {
        let src = "bg(\"bg/023/002\").frame(50, 50, 1.125, 0, 1).transition(.fade).time(350ms)\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].fields,
            CommandFields::Background {
                asset: "bg/023/002".into(),
                transition: ".fade".into(),
                duration: "350ms".into(),
                frame: "50, 50, 1.125, 0, 1".into(),
                extra_chain: String::new(),
                awaited: false,
            }
        );

        // Swapping only the asset ID must keep frame, transition, duration, and exact order intact.
        let mut edited_fields = items[0].fields.clone();
        if let CommandFields::Background { asset, .. } = &mut edited_fields {
            *asset = "bg/023/001".into();
        }
        let edited = apply_command_edit(src, &items[0], &edited_fields).unwrap();
        assert_eq!(
            edited,
            "bg(\"bg/023/001\").frame(50, 50, 1.125, 0, 1).transition(.fade).time(350ms)\n"
        );

        // Removing frame (Fit preset) preserves transition and duration cleanly.
        if let CommandFields::Background { frame, .. } = &mut edited_fields {
            frame.clear();
        }
        let fit = apply_command_edit(src, &items[0], &edited_fields).unwrap();
        assert_eq!(fit, "bg(\"bg/023/001\").transition(.fade).time(350ms)\n");
    }

    #[test]
    fn identifier_speaker_and_fluent_chains_roundtrip_via_engine_schema() {
        let src = concat!(
            "alice: \"早上好！\"\n",
            "alice.depth(3).pose(\"Smile1\").pose(\"ArmR3\").at(.pos(502, -585)).scale(0.6).show()\n",
            "scene.curtain(1.0).time(500ms).await()\n",
            "camera(.canvas).zoom(1.08).time(1s)\n",
            "scene.hideCharacters().time(0ms)\n",
        );
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 5);

        assert_eq!(
            items[0].fields,
            CommandFields::Dialogue {
                speaker: "alice".into(),
                speaker_is_ident: true,
                text: "早上好！".into(),
            }
        );
        let d_edited = apply_command_edit(
            src,
            &items[0],
            &CommandFields::Dialogue {
                speaker: "bob".into(),
                speaker_is_ident: true,
                text: "早。".into(),
            },
        )
        .unwrap();
        assert!(d_edited.starts_with("bob: \"早。\"\n"));

        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: true,
                builder_type,
                modifiers,
                ..
            } if root_callee == "alice" && builder_type == "Actor" && modifiers.len() == 6
        ));
        let mut actor_edited = items[1].fields.clone();
        if let CommandFields::FluentCall { modifiers, .. } = &mut actor_edited {
            modifiers[1].args[0] = "\"Flushed1\"".into();
        }
        let a_out = apply_command_edit(src, &items[1], &actor_edited).unwrap();
        assert!(a_out.contains("alice.depth(3).pose(\"Flushed1\").pose(\"ArmR3\")"));

        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: false,
                modifiers,
                ..
            } if root_callee == "scene.curtain" && modifiers.len() == 2
        ));
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: false,
                modifiers,
                ..
            } if root_callee == "camera" && modifiers.len() == 2
        ));
        assert!(matches!(
            &items[4].fields,
            CommandFields::FluentCall {
                root_callee,
                receiver_is_var: false,
                modifiers,
                ..
            } if root_callee == "scene.hideCharacters" && modifiers.len() == 1
        ));
    }

    #[test]
    fn parses_and_losslessly_edits_while_condition() {
        let src = "var solved = false\nwhile !solved {\n    \"Alice\": \"Try again.\"\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());
        let while_item = items
            .iter()
            .find(|c| matches!(&c.fields, CommandFields::While { .. }))
            .expect("should parse while statement as CommandFields::While");
        assert_eq!(
            while_item.fields,
            CommandFields::While {
                condition: "!solved".to_string()
            }
        );
        let edited = apply_command_edit(
            src,
            while_item,
            &CommandFields::While {
                condition: "true".to_string(),
            },
        )
        .expect("should apply while edit");
        assert!(edited.contains("while true {\n    \"Alice\": \"Try again.\"\n}"));
    }

    #[test]
    fn parses_and_edits_par_seq_await_action_and_declarations() {
        let src = r#"let .{ hero, guide } = @root.cast
let intro_anim = par {
    bg("bg/room").fade(0.5s)
    wait(0.2s)
}
ui.open(@root.ui.hud)
hero: "Welcome!"
intro_anim.await()
seq {
    wait(0.1s)
}.await()
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items[0].kind, CommandKind::Declaration);
        assert_eq!(items[1].kind, CommandKind::Parallel);
        assert_eq!(
            items[1].fields,
            CommandFields::AsyncBlock {
                is_par: true,
                exec_mode: AsyncExecMode::Handle,
                handle_name: "intro_anim".into(),
            }
        );
        assert_eq!(items[2].indent, 1);
        assert_eq!(items[3].indent, 1);
        let ui_item = items
            .iter()
            .find(|c| matches!(&c.fields, CommandFields::ActionCall { callee, .. } if callee == "ui.open"))
            .expect("ui.open should parse as ActionCall");
        assert_eq!(ui_item.kind, CommandKind::Ui);
        let await_item = items
            .iter()
            .find(|c| matches!(&c.fields, CommandFields::AwaitTask { handle, is_cancel: false } if handle == "intro_anim"))
            .expect("intro_anim.await() should parse as AwaitTask");
        assert_eq!(await_item.kind, CommandKind::AwaitTask);
        let seq_item = items
            .iter()
            .find(|c| c.kind == CommandKind::Sequence)
            .expect("seq { ... }.await() should parse as Sequence");
        assert_eq!(
            seq_item.fields,
            CommandFields::AsyncBlock {
                is_par: false,
                exec_mode: AsyncExecMode::WaitHere,
                handle_name: String::new(),
            }
        );

        // Losslessly switch `seq { ... }.await()` to `par { ... }` (background) preserving body
        let edited_seq = apply_command_edit(
            src,
            seq_item,
            &CommandFields::AsyncBlock {
                is_par: true,
                exec_mode: AsyncExecMode::Background,
                handle_name: String::new(),
            },
        )
        .expect("should edit async block");
        assert!(edited_seq.contains("par {\n    wait(0.1s)\n}"));
        assert!(!edited_seq.contains("seq {"));

        // Losslessly switch `intro_anim.await()` to `intro_anim.cancel()`
        let edited_await = apply_command_edit(
            src,
            await_item,
            &CommandFields::AwaitTask {
                handle: "intro_anim".into(),
                is_cancel: true,
            },
        )
        .expect("should edit await task");
        assert!(edited_await.contains("intro_anim.cancel()"));
    }

    #[test]
    fn parses_picture_advanced_staging_audio_composition_and_say_line_without_raw() {
        let src = concat!(
            "scene.picture(\"overlay\", \"cg/sunset\").at(.rel(50, 50)).layer(10).tint(255, 240, 220, 200).blur(2.0).time(500ms).await()\n",
            "bg(\"bg/plaza\").blur(3.5).grayscaleGamma(0.8, 0.8, 0.8).dissolve(\"fx/wipe\", 0.2).time(600ms)\n",
            "char(\"Hero\").pose(\"smile\").scale(1.1).rotation(5.0).colorGrade(255, 240, 220, 255, 0.1, 0.05).show().time(300ms)\n",
            "sfx(\"sfx/rain\").channel(\"ambient\").looped().voices(4).volume(0.6).time(1s)\n",
            "voice(\"voice/hero_01\").channel(\"hero\").enabled(true).volume(0.9)\n",
            "scene.captureComposition().await()\n",
            "scene.revealComposition().dissolve(\"fx/wipe\", 0.25).easing(.easeOut).time(500ms).await()\n",
            "sayLine(\"Guide\", \"Step inside.\")\n",
        );
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 8);

        for (i, item) in items.iter().enumerate() {
            assert!(
                !matches!(item.fields, CommandFields::Raw { .. }),
                "item {i} ({}) should not fall back to Raw: {:?}",
                item.raw_source,
                item.fields
            );
        }

        // 0: scene.picture -> FluentCall on PictureShowBuilder
        assert!(matches!(
            &items[0].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                root_args,
                modifiers,
                ..
            } if root_callee == "scene.picture"
                && builder_type == "PictureShowBuilder"
                && root_args.len() == 2
                && modifiers.len() == 6
        ));
        let mut pic_edited = items[0].fields.clone();
        if let CommandFields::FluentCall { root_args, .. } = &mut pic_edited {
            root_args[1] = "\"cg/dawn\"".into();
        }
        let pic_out = apply_command_edit(src, &items[0], &pic_edited).unwrap();
        assert!(pic_out.starts_with("scene.picture(\"overlay\", \"cg/dawn\").at(.rel(50, 50))"));

        // 1: advanced bg -> FluentCall (no opaque extra_chain)
        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "bg"
                && builder_type == "PictureShowBuilder"
                && modifiers.iter().any(|m| m.method == "blur")
                && modifiers.iter().any(|m| m.method == "grayscaleGamma")
                && modifiers.iter().any(|m| m.method == "dissolve")
        ));

        // 2: advanced char -> FluentCall
        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "char"
                && builder_type == "Actor"
                && modifiers.iter().any(|m| m.method == "colorGrade")
        ));

        // 3: advanced sfx -> FluentCall transitioning SfxBuilder -> NamedSfxBuilder
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "sfx"
                && builder_type == "SfxBuilder"
                && modifiers.iter().any(|m| m.method == "looped")
                && modifiers.iter().any(|m| m.method == "voices")
        ));

        // 4: advanced voice -> FluentCall
        assert!(matches!(
            &items[4].fields,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "voice"
                && builder_type == "VoiceBuilder"
                && modifiers.iter().any(|m| m.method == "enabled")
        ));

        // 5 & 6: captureComposition & revealComposition -> FluentCall
        assert!(matches!(
            &items[5].fields,
            CommandFields::FluentCall { root_callee, .. } if root_callee == "scene.captureComposition"
        ));
        assert!(matches!(
            &items[6].fields,
            CommandFields::FluentCall { root_callee, modifiers, .. }
                if root_callee == "scene.revealComposition"
                    && modifiers.iter().any(|m| m.method == "dissolve")
        ));

        // 7: sayLine -> structured Dialogue ActionCall
        assert_eq!(items[7].kind, CommandKind::Dialogue);
        assert!(matches!(
            &items[7].fields,
            CommandFields::ActionCall { callee, args, awaited: false, .. }
                if callee == "sayLine" && args.len() == 2
        ));
        let say_out = apply_command_edit(
            src,
            &items[7],
            &CommandFields::ActionCall {
                callee: "sayLine".into(),
                args: vec!["\"Guide\"".into(), "\"Welcome!\"".into()],
                awaited: false,
                handle_name: String::new(),
            },
        )
        .unwrap();
        assert!(say_out.contains("sayLine(\"Guide\", \"Welcome!\")"));
    }

    #[test]
    fn parses_click_skip_container_block_and_inserts_inside() {
        let src = "story.withClickSkip() {\n    delay().time(1s).await()\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, CommandKind::ControlFlow);
        assert_eq!(
            items[0].fields,
            CommandFields::ScopedBlock {
                callee: "story.withClickSkip".into(),
                args: Vec::new(),
            }
        );
        assert_eq!(items[1].indent, 1);
        assert_eq!(items[1].kind, CommandKind::Wait);

        let inserted = insert_command_into_block(src, &items[0], NewCommandPreset::Curtain)
            .expect("should insert inside click-skip block");
        let (after, err2) = parse_command_list(&inserted);
        assert!(err2.is_none(), "inserted click-skip should parse: {err2:?}");
        assert_eq!(after.len(), 3);
        assert_eq!(after[2].indent, 1);
    }

    #[test]
    fn promote_to_fluent_call_upgrades_bg_char_audio_losslessly() {
        let bg = CommandFields::Background {
            asset: "bg/sky".into(),
            transition: ".fade".into(),
            duration: "500ms".into(),
            frame: String::new(),
            extra_chain: String::new(),
            awaited: true,
        };
        let promoted_bg = promote_to_fluent_call(&bg).expect("bg promotes to FluentCall");
        assert!(matches!(
            &promoted_bg,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "bg"
                && builder_type == "PictureShowBuilder"
                && modifiers.len() == 3
        ));

        let ch = CommandFields::Character {
            name: "Hero".into(),
            pose: "neutral".into(),
            slot: ".center".into(),
            visibility: "show".into(),
            duration: "300ms".into(),
            awaited: false,
        };
        let promoted_ch = promote_to_fluent_call(&ch).expect("char promotes to FluentCall");
        let src = "char(\"Hero\").pose(\"neutral\").at(.center).show().time(300ms)\n";
        let (items, _) = parse_command_list(src);
        let mut with_scale = promoted_ch.clone();
        if let CommandFields::FluentCall { modifiers, .. } = &mut with_scale {
            modifiers.push(FluentModifierCall {
                method: "scale".into(),
                args: vec!["1.2".into()],
            });
        }
        let serialized = apply_command_edit(src, &items[0], &with_scale).unwrap();
        assert_eq!(
            serialized,
            "char(\"Hero\").pose(\"neutral\").at(.center).show().time(300ms).scale(1.2)\n"
        );
        let (reparsed, err) = parse_command_list(&serialized);
        assert!(err.is_none());
        assert!(matches!(reparsed[0].fields, CommandFields::FluentCall { .. }));

        let sfx = CommandFields::Audio {
            kind: "sfx".into(),
            track: "sfx/wind".into(),
            channel: "ambient".into(),
            volume: "0.7".into(),
            duration: "500ms".into(),
            awaited: false,
        };
        let promoted_sfx = promote_to_fluent_call(&sfx).expect("sfx promotes to FluentCall");
        assert!(matches!(
            &promoted_sfx,
            CommandFields::FluentCall {
                root_callee,
                builder_type,
                modifiers,
                ..
            } if root_callee == "sfx"
                && builder_type == "SfxBuilder"
                && modifiers.len() == 3
        ));
    }

    #[test]
    fn all_command_presets_parse_cleanly_and_have_categories() {
        for preset in NewCommandPreset::ALL {
            let (items, err) = parse_command_list(preset.snippet());
            assert!(
                err.is_none(),
                "preset {:?} snippet failed to parse: {err:?}\nsnippet:\n{}",
                preset,
                preset.snippet()
            );
            assert!(
                !items.is_empty(),
                "preset {:?} produced zero command items",
                preset
            );
            assert!(!preset.label().is_empty());
            assert!(!preset.category().label().is_empty());
        }
    }

    #[test]
    fn assign_preset_and_if_else_branch_roundtrip() {
        let src = "var flag = false\nchoice {\n    option(\"Pick\") {\n        \"Narrator\": \"Picked.\"\n    }\n}\nif flag {\n    \"Narrator\": \"True.\"\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());

        // Insert `Set Variable` inside the choice option block.
        let opt_item = items
            .iter()
            .find(|c| matches!(c.fields, CommandFields::ChoiceOption { .. }))
            .expect("choice option");
        let with_assign =
            insert_command_into_block(src, opt_item, NewCommandPreset::Assign).expect("insert assign");
        let (items2, err2) = parse_command_list(&with_assign);
        assert!(err2.is_none());
        let assign_item = items2
            .iter()
            .find(|c| matches!(c.fields, CommandFields::Assign { .. }))
            .expect("assign command");
        let edited = apply_command_edit(
            &with_assign,
            assign_item,
            &CommandFields::Assign {
                target: "flag".into(),
                expr: "true".into(),
            },
        )
        .expect("edit assign");
        assert!(edited.contains("flag = true"));

        // Add `else` branch to `if flag { ... }` and insert a command inside `else`.
        let (items3, err3) = parse_command_list(&edited);
        assert!(err3.is_none());
        let if_item = items3
            .iter()
            .find(|c| matches!(c.fields, CommandFields::If { has_else: false, .. }))
            .expect("if item without else");
        let with_else = insert_else_into_if(&edited, if_item).expect("insert else");
        let (items4, err4) = parse_command_list(&with_else);
        assert!(err4.is_none());
        assert!(items4.iter().any(|c| matches!(c.fields, CommandFields::Else)));
        assert!(
            items4
                .iter()
                .any(|c| matches!(c.fields, CommandFields::If { has_else: true, .. }))
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn global_var_module_import_post_process_and_ending_flow_validate_against_engine() {
        // 1. Parse & edit GlobalVariable preset cleanly
        let (g_items, g_err) = parse_command_list(NewCommandPreset::GlobalVariable.snippet());
        assert!(g_err.is_none());
        let g_item = &g_items[0];
        assert!(matches!(
            &g_item.fields,
            CommandFields::Variable {
                global: true,
                mutable: true,
                name,
                ..
            } if name == "flag"
        ));
        let edited_global = apply_command_edit(
            NewCommandPreset::GlobalVariable.snippet(),
            g_item,
            &CommandFields::Variable {
                global: true,
                mutable: true,
                name: "trust".into(),
                type_annotation: String::new(),
                expr: "0".into(),
            },
        )
        .expect("edit global var");
        assert_eq!(edited_global, "global var trust = 0");

        // 2. ModuleImport preset parses as editable Variable/Declaration (not Raw)
        let (m_items, m_err) = parse_command_list(NewCommandPreset::ModuleImport.snippet());
        assert!(m_err.is_none());
        assert!(matches!(
            &m_items[0].fields,
            CommandFields::Variable {
                global: false,
                mutable: false,
                name,
                expr,
                ..
            } if name == "route" && expr == "@root.route"
        ));

        // 3. PostProcess preset parses as structured FluentCall (not Raw)
        let (pp_items, pp_err) = parse_command_list(NewCommandPreset::PostProcess.snippet());
        assert!(pp_err.is_none());
        assert!(
            matches!(&pp_items[0].fields, CommandFields::FluentCall { root_callee, .. } if root_callee == "scene.postProcess"),
            "expected FluentCall for PostProcess, got {:?}",
            pp_items[0].fields
        );

        // 4. Validate end-to-end multi-script route state + profile unlock + post-process + reset against engine
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_full_arc_story_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = crate::model::workspace::scaffold_new_project(&tmp, "FullArcStory", (1280, 720))
            .expect("scaffold project");
        let assets = ws.join("project");
        std::fs::create_dir_all(assets.join("scripts")).unwrap();
        std::fs::write(assets.join("route.hks"), "global var trust = 0\n").unwrap();
        std::fs::write(
            assets.join("startup.hks"),
            "let route = @root.route\nroute.trust = 0\nstory.goto(@root.scripts.act2)\n",
        )
        .unwrap();
        std::fs::write(
            assets.join("scripts/act2.hks"),
            format!(
                "let route = @root.route\n\
                 route.trust = route.trust + 1\n\
                 {}\n\
                 if route.trust >= 1 && (profile.read<Bool>(\"cleared\") ?: false) {{\n\
                     \"Narrator\": \"Unlocked path.\"\n\
                 }} else {{\n\
                     \"Narrator\": \"First run.\"\n\
                 }}\n\
                 profile.write(\"end_true\", true)\n\
                 audio.stop(.bgm).time(500ms)\n\
                 story.goto(@root.startup, .{{ reset: .session }})\n",
                NewCommandPreset::PostProcess.snippet()
            ),
        )
        .unwrap();

        hiraku_engine::validate_configured_story_project(&assets, "settings.hson", "startup.hks")
            .expect("full-arc story scripts must pass engine validation");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_actor_motion_play_and_stop_motion_fluent_chains() {
        let src = r#"let hero = char("hero")
char("hero").pose("smile").motion("idle_breathe").show().time(200ms)
hero.play("wave").await()
hero.stopMotion()
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 4);

        assert_eq!(items[1].kind, CommandKind::Character);
        assert!(matches!(
            &items[1].fields,
            CommandFields::FluentCall { root_callee, modifiers, .. }
                if root_callee == "char"
                    && modifiers.iter().any(|m| m.method == "motion" && m.args == vec!["\"idle_breathe\""])
        ));

        assert_eq!(items[2].kind, CommandKind::Character);
        assert!(matches!(
            &items[2].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, modifiers, .. }
                if root_callee == "hero"
                    && modifiers.iter().any(|m| m.method == "play" && m.args == vec!["\"wave\""])
                    && modifiers.iter().any(|m| m.method == "await")
        ));

        assert_eq!(items[3].kind, CommandKind::Character);
        assert!(matches!(
            &items[3].fields,
            CommandFields::FluentCall { root_callee, receiver_is_var: true, modifiers, .. }
                if root_callee == "hero"
                    && modifiers.iter().any(|m| m.method == "stopMotion")
        ));
    }
}
