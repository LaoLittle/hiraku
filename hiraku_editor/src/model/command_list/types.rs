use super::semantic::{BoundInvocation, ScopedCommand};
use hiraku_engine::authoring::{FluentApiSchema, fluent_api_schema};
use std::ops::Range;
use std::sync::LazyLock;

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
    Picture,
    Character,
    Camera,
    Stage,
    Effect,
    Movie,
    Audio,
    Choice,
    ChoiceOption,
    Wait,
    Navigate,
    Variable,
    Ui,
    Storage,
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
            Self::Picture => "Picture",
            Self::Character => "Character",
            Self::Camera => "Camera",
            Self::Stage => "3D Stage",
            Self::Effect => "Effect",
            Self::Movie => "Movie",
            Self::Audio => "Audio",
            Self::Choice => "Choice",
            Self::ChoiceOption => "Choice Option",
            Self::Wait => "Wait",
            Self::Navigate => "Navigate",
            Self::Variable => "Variable",
            Self::Ui => "UI / Printer",
            Self::Storage => "Storage",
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

/// Visual mode for Tier-1 [`CommandFields::Dialogue`] statements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DialogueMode {
    /// `"Speaker": "Text"`, `actor: "Text"`, or standalone `"Narration"` (when `speaker` is empty).
    #[default]
    Speak,
    /// `...: "Text"` (continue previous speaker's dialogue).
    Continue,
    /// `narrate("Text")`.
    Narrate,
    /// `actor.pose("smile").show(): "Text"` (`ActorBuilder: "Text"`).
    ActorSpeak,
    /// `sayWithReading("Speaker", "Text", "reading", "language", summary)`.
    SayWithReading,
    /// `sayLineWithReading("Speaker", "Text", "reading", "language", summary)`.
    SayLineWithReading,
    /// `presentDialogueWithReading("Speaker", "Text", "reading", "language", summary)`.
    PresentWithReading,
}

impl DialogueMode {
    pub const ALL: [Self; 7] = [
        Self::Speak,
        Self::Continue,
        Self::Narrate,
        Self::ActorSpeak,
        Self::SayWithReading,
        Self::SayLineWithReading,
        Self::PresentWithReading,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Speak => "Speak",
            Self::Continue => "Continue (...)",
            Self::Narrate => "Narrate",
            Self::ActorSpeak => "Actor + Speak",
            Self::SayWithReading => "Say w/ Reading",
            Self::SayLineWithReading => "Say Line w/ Reading",
            Self::PresentWithReading => "Present w/ Reading",
        }
    }

    pub fn uses_speaker(self) -> bool {
        !matches!(self, Self::Continue | Self::Narrate)
    }

    pub fn has_reading(self) -> bool {
        matches!(
            self,
            Self::SayWithReading | Self::SayLineWithReading | Self::PresentWithReading
        )
    }

    pub fn is_actor_chain(self) -> bool {
        matches!(self, Self::ActorSpeak)
    }
}

/// Action kind for Tier-1 [`CommandFields::AudioStop`] (covers BGM/named stop + voice control).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioStopAction {
    StopBgm,
    StopNamed,
    StopVoice,
    PauseVoice,
    ResumeVoice,
}

impl AudioStopAction {
    pub const ALL: [Self; 5] = [
        Self::StopBgm,
        Self::StopNamed,
        Self::StopVoice,
        Self::PauseVoice,
        Self::ResumeVoice,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::StopBgm => "Stop BGM",
            Self::StopNamed => "Stop Channel",
            Self::StopVoice => "Stop Voice",
            Self::PauseVoice => "Pause Voice",
            Self::ResumeVoice => "Resume Voice",
        }
    }

    pub fn uses_channel(self) -> bool {
        matches!(self, Self::StopNamed)
    }

    pub fn supports_fade_and_await(self) -> bool {
        matches!(self, Self::StopBgm | Self::StopNamed)
    }
}

/// Typed representation of the union target accepted by `audio.volume(target, vol)`:
/// `AudioStopTarget | String` (`.bgm`, `.named("ch")`, or `"ch"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioVolumeTarget {
    Bgm,
    Named(String),
    ChannelString(String),
}

/// Tracked handle variable binding discovered in a script (`Actor`, `Stage`, `Countdown`,
/// `MountedUi`, `MovieOperation`, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptHandleBinding {
    pub name: String,
    pub type_name: String,
    pub line: usize,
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
        mode: DialogueMode,
        speaker: String,
        speaker_is_ident: bool,
        text: String,
        reading: String,
        language: String,
        reading_summary: String,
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
        looped: Option<bool>,
        awaited: bool,
    },
    AudioStop {
        action: AudioStopAction,
        channel: String,
        duration: String,
        awaited: bool,
    },
    Choice {
        prompt: String,
        prompt_is_expr: bool,
        prompt_span: Option<Range<usize>>,
        has_dynamic_prompt_branch: bool,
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
    ScopedBlock(ScopedCommand),
    AwaitTask {
        handle: String,
        is_cancel: bool,
    },
    Invoke(BoundInvocation),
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
