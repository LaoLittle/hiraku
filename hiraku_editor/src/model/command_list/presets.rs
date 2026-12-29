use super::types::{CommandCategory, CommandKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewCommandPreset {
    Dialogue,
    ContinueDialogue,
    Narration,
    Background,
    Cg,
    Character,
    Picture,
    TransformPicture,
    HidePicture,
    TintPicture,
    NoisePicture,
    ClipRect,
    CaptureComp,
    RevealComp,
    Curtain,
    Shake,
    StartShake,
    StopShake,
    ClearPictures,
    HideCharacters,
    Video,
    Movie,
    StopMovie,
    Camera,
    StageOpen,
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
    WithInput,
    Wait,
    Countdown,
    Navigate,
    Call,
    SceneTitles,
    BindUi,
    OpenUi,
    MountUi,
    WithUiRole,
    PrinterHide,
    PrinterClear,
    WaitForReveal,
    Variable,
    GlobalVariable,
    Assign,
    ProfileRead,
    ProfileWrite,
    SaveSlot,
    StorageSuspend,
    ProjectFnCall,
    SystemLog,
    CastActor,
    ModuleImport,
    Function,
    RawCode,
    Comment,
}

impl NewCommandPreset {
    pub const ALL: [Self; 65] = [
        // Story
        Self::Dialogue,
        Self::ContinueDialogue,
        Self::Narration,
        Self::Choice,
        Self::Comment,
        // Staging & Effects
        Self::Background,
        Self::Cg,
        Self::Character,
        Self::Picture,
        Self::TransformPicture,
        Self::HidePicture,
        Self::TintPicture,
        Self::NoisePicture,
        Self::ClipRect,
        Self::CaptureComp,
        Self::RevealComp,
        Self::Curtain,
        Self::Shake,
        Self::StartShake,
        Self::StopShake,
        Self::ClearPictures,
        Self::HideCharacters,
        Self::Video,
        Self::Movie,
        Self::StopMovie,
        Self::Camera,
        Self::StageOpen,
        Self::PostProcess,
        // Audio
        Self::Audio,
        Self::Sfx,
        Self::Voice,
        Self::StopAudio,
        Self::AudioVolume,
        // Timing & Async
        Self::Wait,
        Self::Countdown,
        Self::Parallel,
        Self::Sequence,
        Self::AwaitTask,
        Self::ClickSkip,
        Self::WithInput,
        // Flow & Navigation
        Self::Navigate,
        Self::Call,
        Self::If,
        Self::While,
        Self::SceneTitles,
        // UI & Printer
        Self::BindUi,
        Self::OpenUi,
        Self::MountUi,
        Self::WithUiRole,
        Self::PrinterHide,
        Self::PrinterClear,
        Self::WaitForReveal,
        // Data & State
        Self::Variable,
        Self::GlobalVariable,
        Self::Assign,
        Self::ProfileRead,
        Self::ProfileWrite,
        Self::SaveSlot,
        Self::StorageSuspend,
        Self::ProjectFnCall,
        Self::SystemLog,
        Self::RawCode,
        // Declarations
        Self::CastActor,
        Self::ModuleImport,
        Self::Function,
    ];

    pub fn category(self) -> CommandCategory {
        match self {
            Self::Dialogue
            | Self::ContinueDialogue
            | Self::Narration
            | Self::Choice
            | Self::Comment => CommandCategory::Story,
            Self::Background
            | Self::Cg
            | Self::Character
            | Self::Picture
            | Self::TransformPicture
            | Self::HidePicture
            | Self::TintPicture
            | Self::NoisePicture
            | Self::ClipRect
            | Self::CaptureComp
            | Self::RevealComp
            | Self::Curtain
            | Self::Shake
            | Self::StartShake
            | Self::StopShake
            | Self::ClearPictures
            | Self::HideCharacters
            | Self::Video
            | Self::Movie
            | Self::StopMovie
            | Self::Camera
            | Self::StageOpen
            | Self::PostProcess => CommandCategory::StagingAndEffects,
            Self::Audio | Self::Sfx | Self::Voice | Self::StopAudio | Self::AudioVolume => {
                CommandCategory::Audio
            }
            Self::Wait
            | Self::Countdown
            | Self::Parallel
            | Self::Sequence
            | Self::AwaitTask
            | Self::ClickSkip
            | Self::WithInput => CommandCategory::TimingAndAsync,
            Self::Navigate | Self::Call | Self::If | Self::While | Self::SceneTitles => {
                CommandCategory::FlowAndNavigation
            }
            Self::BindUi
            | Self::OpenUi
            | Self::MountUi
            | Self::WithUiRole
            | Self::PrinterHide
            | Self::PrinterClear
            | Self::WaitForReveal => CommandCategory::UiAndPrinter,
            Self::Variable
            | Self::GlobalVariable
            | Self::Assign
            | Self::ProfileRead
            | Self::ProfileWrite
            | Self::SaveSlot
            | Self::StorageSuspend
            | Self::ProjectFnCall
            | Self::SystemLog
            | Self::RawCode => CommandCategory::DataAndState,
            Self::CastActor | Self::ModuleImport | Self::Function => CommandCategory::Declarations,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dialogue => "Dialogue",
            Self::ContinueDialogue => "Continue (...)",
            Self::Narration => "Narration",
            Self::Background => "Background",
            Self::Cg => "CG",
            Self::Character => "Character",
            Self::Picture => "Picture",
            Self::TransformPicture => "Transform Picture",
            Self::HidePicture => "Hide Picture",
            Self::TintPicture => "Tint Picture",
            Self::NoisePicture => "Noise Picture",
            Self::ClipRect => "Clip Rect",
            Self::CaptureComp => "Capture Comp",
            Self::RevealComp => "Reveal Comp",
            Self::Curtain => "Curtain",
            Self::Shake => "Shake",
            Self::StartShake => "Start Shake",
            Self::StopShake => "Stop Shake",
            Self::ClearPictures => "Clear Pictures",
            Self::HideCharacters => "Hide Characters",
            Self::Video => "Video Picture",
            Self::Movie => "Movie",
            Self::StopMovie => "Stop Movie",
            Self::Camera => "Camera",
            Self::StageOpen => "Open 3D Stage",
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
            Self::WithInput => "Input Scope",
            Self::Wait => "Wait / Delay",
            Self::Countdown => "Countdown Timer",
            Self::Navigate => "Goto Script",
            Self::Call => "Call Script",
            Self::SceneTitles => "Scene Titles",
            Self::BindUi => "Bind UI",
            Self::OpenUi => "Open UI",
            Self::MountUi => "Mount UI Overlay",
            Self::WithUiRole => "Scoped UI Role",
            Self::PrinterHide => "Printer Hide",
            Self::PrinterClear => "Printer Clear",
            Self::WaitForReveal => "Wait For Reveal",
            Self::Variable => "Story Variable",
            Self::GlobalVariable => "Global Variable",
            Self::Assign => "Set Variable",
            Self::ProfileRead => "Read Persistent Profile",
            Self::ProfileWrite => "Write Persistent Profile",
            Self::SaveSlot => "Save / Load Slot",
            Self::StorageSuspend => "Suspend Checkpoint",
            Self::ProjectFnCall => "Project Function Call",
            Self::SystemLog => "Write Log",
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
            Self::ContinueDialogue => "...: \"Continued dialogue line.\"",
            Self::Narration => "\"New narration line.\"",
            Self::Background => "bg(\"bg/default\").time(500ms)",
            Self::Cg => "cg(\"cg/default\").time(500ms)",
            Self::Character => "char(\"Hero\").pose(\"neutral\").show().time(300ms)",
            Self::Picture => {
                "scene.picture(\"pic1\", \"bg/default\").at(.rel(50, 50)).time(500ms)"
            }
            Self::TransformPicture => {
                "scene.transformPicture(\"pic1\").at(.rel(50, 50)).time(500ms)"
            }
            Self::HidePicture => "scene.hidePicture(\"pic1\").time(500ms)",
            Self::TintPicture => "scene.tintPicture(\"pic1\", 255, 255, 255, 255).time(500ms)",
            Self::NoisePicture => "scene.noisePicture(\"pic1\", 64, 64, 50ms)",
            Self::ClipRect => "scene.clipRect(\"clip1\", 640, 360).at(.rel(50, 50))",
            Self::CaptureComp => "scene.captureComposition().await()",
            Self::RevealComp => "scene.revealComposition().time(500ms).await()",
            Self::Curtain => "scene.curtain(1.0).time(500ms).await()",
            Self::Shake => "scene.shake(8, 8, 50ms).time(400ms)",
            Self::StartShake => "scene.startShake(8, 8, 50ms)",
            Self::StopShake => "scene.stopShake()",
            Self::ClearPictures => "scene.clearPictures()",
            Self::HideCharacters => "scene.hideCharacters().time(300ms)",
            Self::Video => "scene.video(\"vid1\", \"movie/intro\").looped(false)",
            Self::Movie => "movie(\"movie/intro\").await()",
            Self::StopMovie => "movie.stop().time(500ms).await()",
            Self::Camera => "camera(.canvas).zoom(1.05).time(500ms)",
            Self::StageOpen => "let room = stage.open(\"stages/room\").await()",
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
            Self::WithInput => {
                "story.withInput(.{ enabled: false }) {\n    delay().time(500ms).await()\n}"
            }
            Self::Wait => "delay().time(500ms).await()",
            Self::Countdown => "let timer = clock.countdown().time(10s)",
            Self::Navigate => "story.goto(\"\")",
            Self::Call => "story.call(\"\")",
            Self::SceneTitles => "story.sceneTitles([\"Chapter 1\"])",
            Self::BindUi => "ui.set(roles.dialogue, @ui.dialogue.view)",
            Self::OpenUi => "ui.open(@ui.title.view, ())",
            Self::MountUi => "let hud = ui.mount(@ui.hud.view, ()).time(300ms)",
            Self::WithUiRole => {
                "ui.withRole(roles.dialogue, @ui.dialogue.view) {\n    \"Narrator\": \"Custom dialogue UI.\"\n}"
            }
            Self::PrinterHide => "printer.hide().await()",
            Self::PrinterClear => "printer.clear()",
            Self::WaitForReveal => "printer.waitForReveal(8).await()",
            Self::Variable => "let flag = true",
            Self::GlobalVariable => "global var flag = false",
            Self::Assign => "flag = true",
            Self::ProfileRead => "let cleared = profile.read<Bool>(\"cleared\") ?: false",
            Self::ProfileWrite => "profile.write(\"flag\", true)",
            Self::SaveSlot => "storage.save(\"continue\")",
            Self::StorageSuspend => "storage.setSuspendSlot(\"continue\")",
            Self::ProjectFnCall => "helper()",
            Self::SystemLog => "log(\"checkpoint\")",
            Self::CastActor => "let hero = char(\"Hero\")",
            Self::ModuleImport => "let route = @root.route",
            Self::Function => "fn helper() {\n    delay().time(100ms).await()\n}",
            Self::RawCode => "printer.clear()",
            Self::Comment => "// Note",
        }
    }

    pub fn command_kind(self) -> CommandKind {
        match self {
            Self::Dialogue | Self::ContinueDialogue | Self::Narration => CommandKind::Dialogue,
            Self::Comment => CommandKind::Comment,
            Self::Choice => CommandKind::Choice,
            Self::Background | Self::Cg => CommandKind::Background,
            Self::Picture
            | Self::TransformPicture
            | Self::HidePicture
            | Self::TintPicture
            | Self::NoisePicture
            | Self::ClipRect
            | Self::ClearPictures => CommandKind::Picture,
            Self::Camera => CommandKind::Camera,
            Self::StageOpen => CommandKind::Stage,
            Self::CaptureComp
            | Self::RevealComp
            | Self::Curtain
            | Self::Shake
            | Self::StartShake
            | Self::StopShake
            | Self::PostProcess => CommandKind::Effect,
            Self::Video | Self::Movie | Self::StopMovie => CommandKind::Movie,
            Self::Character | Self::HideCharacters => CommandKind::Character,
            Self::Audio | Self::Sfx | Self::Voice | Self::StopAudio | Self::AudioVolume => {
                CommandKind::Audio
            }
            Self::Wait | Self::Countdown => CommandKind::Wait,
            Self::Parallel => CommandKind::Parallel,
            Self::Sequence => CommandKind::Sequence,
            Self::AwaitTask => CommandKind::AwaitTask,
            Self::If | Self::While | Self::ClickSkip | Self::WithInput => CommandKind::ControlFlow,
            Self::Navigate | Self::Call | Self::SceneTitles => CommandKind::Navigate,
            Self::BindUi
            | Self::OpenUi
            | Self::MountUi
            | Self::WithUiRole
            | Self::PrinterHide
            | Self::PrinterClear
            | Self::WaitForReveal => CommandKind::Ui,
            Self::Variable | Self::GlobalVariable | Self::Assign | Self::ProfileRead => {
                CommandKind::Variable
            }
            Self::ProfileWrite | Self::SaveSlot | Self::StorageSuspend => CommandKind::Storage,
            Self::ProjectFnCall | Self::SystemLog => CommandKind::Action,
            Self::CastActor | Self::ModuleImport | Self::Function => CommandKind::Declaration,
            Self::RawCode => CommandKind::Raw,
        }
    }
}
