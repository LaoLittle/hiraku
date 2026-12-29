//! Typed semantic operations: every HKS call resolves to a domain command, a fluent chain, a
//! signature-driven catalog call, a project function, or an explicit dynamic escape hatch.

use std::ops::Range;

use super::values::{TypeSelection, ValueExpr};
use crate::model::authoring::{AuthoringParamSig, ExecutionContract, OperationId, TypeRef};

/// One call argument, preserving `label:` spellings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallArg {
    pub label: Option<String>,
    pub value: ValueExpr,
}

impl CallArg {
    pub fn positional(value: ValueExpr) -> Self {
        Self { label: None, value }
    }

    pub fn to_hks(&self) -> String {
        match &self.label {
            Some(label) => format!("{label}: {}", self.value.to_hks()),
            None => self.value.to_hks(),
        }
    }
}

/// Persistent cross-save profile store (`hiraku.profile.bhson`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileCommand {
    /// `profile.write<T>(key, value)`; `ty` keeps an explicit `<T>` only if the source had one.
    Write {
        key: ValueExpr,
        value: ValueExpr,
        ty: TypeSelection,
    },
}

/// `storage.setSuspendSlot` is both optional and nullable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuspendPolicy {
    /// `storage.setSuspendSlot()`.
    Omitted,
    /// `storage.setSuspendSlot(null)` disables suspend checkpoints.
    Disabled,
    Slot(ValueExpr),
}

/// Save-slot checkpoints and suspend policy (`storage.*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveSlotCommand {
    Save { slot: ValueExpr },
    Load { slot: ValueExpr },
    Delete { slot: ValueExpr },
    /// Story domain only.
    Suspend(SuspendPolicy),
    /// UI domain only.
    SaveTitled { slot: ValueExpr, title: ValueExpr },
    /// UI domain only.
    SetComment { slot: ValueExpr, comment: ValueExpr },
    /// UI domain only.
    Copy { from: ValueExpr, to: ValueExpr },
    /// UI domain only.
    Move { from: ValueExpr, to: ValueExpr },
}

/// UI role binding and modal opening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiCommand {
    /// `ui.set(roles.<role>, @ui.screen.view)`.
    SetRole { role: ValueExpr, screen: ValueExpr },
    /// `ui.open(@ui.screen.view, props)` — always 2 arguments.
    Open {
        target: ValueExpr,
        props: ValueExpr,
    },
    /// `ui.openRole(roles.<role>, props)` — always 2 arguments.
    OpenRole {
        role: ValueExpr,
        props: ValueExpr,
    },
}

/// Synchronous dialogue printer controls (`printer.hide` / `printer.waitForReveal` are fluent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrinterCommand {
    Show,
    Clear,
    Keep,
    Speed(ValueExpr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoryCommand {
    Goto {
        target: ValueExpr,
        options: Option<ValueExpr>,
    },
    Call {
        target: ValueExpr,
        options: Option<ValueExpr>,
    },
    SceneTitles(ValueExpr),
    Input(ValueExpr),
    MarkScene,
    MarkOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioActionCommand {
    StopVoice,
    PauseVoice,
    ResumeVoice,
    PlayGuide(ValueExpr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneActionCommand {
    StartShake {
        x: ValueExpr,
        y: ValueExpr,
        interval: ValueExpr,
    },
    StopShake,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SystemCommand {
    AdjustSetting { name: ValueExpr, delta: ValueExpr },
    Exit,
    Log(ValueExpr),
    RandomInt { min: ValueExpr, max: ValueExpr },
    ScreenEffects,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FluentRoot {
    /// `bg("sky")`, `scene.picture("id", "tex")`.
    Constructor { callee: String, args: Vec<CallArg> },
    /// A tracked handle receiver such as `hero` in `hero.pose("smile")`.
    Handle { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentModifier {
    pub name: String,
    pub args: Vec<CallArg>,
}

/// Unified fluent builder chain; the final `.await()` lives in [`CompletionMode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluentCommand {
    pub root: FluentRoot,
    /// Builder or handle type of the root (`PictureShowBuilder`, `Actor`).
    pub builder_type: String,
    pub modifiers: Vec<FluentModifier>,
}

/// Any other engine builtin known to [`crate::model::authoring::EngineCatalog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogOperation {
    pub operation: OperationId,
    pub callee: String,
    pub type_arguments: Vec<String>,
    pub args: Vec<CallArg>,
}

/// A user-defined `fn` / `global fn` resolved through the project index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFnCall {
    /// Spelling used at the call site (`setClearBool`, `common.fadeOut`, `@common.fadeOut`).
    pub callee: String,
    pub definition_path: String,
    pub definition_line: usize,
    pub params: Vec<AuthoringParamSig>,
    pub return_type: TypeRef,
    pub type_arguments: Vec<String>,
    pub args: Vec<CallArg>,
}

/// Unresolved identifier or dynamic callee expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicCall {
    pub callee: String,
    pub type_arguments: Vec<String>,
    pub args: Vec<CallArg>,
    pub diagnostic: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Profile(ProfileCommand),
    SaveSlot(SaveSlotCommand),
    Ui(UiCommand),
    Printer(PrinterCommand),
    Story(StoryCommand),
    AudioAction(AudioActionCommand),
    SceneAction(SceneActionCommand),
    System(SystemCommand),
    Fluent(FluentCommand),
    Catalog(CatalogOperation),
    ProjectFn(ProjectFnCall),
    Dynamic(DynamicCall),
}

/// Canonical `callee<type>(args)` shape shared by every non-fluent operation.
pub struct CallShape<'a> {
    pub callee: String,
    pub type_argument: Option<String>,
    pub args: Vec<ArgRef<'a>>,
}

pub enum ArgRef<'a> {
    Value(&'a ValueExpr),
    Arg(&'a CallArg),
}

impl ArgRef<'_> {
    fn to_hks(&self) -> String {
        match self {
            Self::Value(v) => v.to_hks(),
            Self::Arg(a) => a.to_hks(),
        }
    }

    pub fn value(&self) -> &ValueExpr {
        match self {
            Self::Value(v) => v,
            Self::Arg(a) => &a.value,
        }
    }
}

fn vals<'a>(values: impl IntoIterator<Item = &'a ValueExpr>) -> Vec<ArgRef<'a>> {
    values.into_iter().map(ArgRef::Value).collect()
}

fn args(args: &[CallArg]) -> Vec<ArgRef<'_>> {
    args.iter().map(ArgRef::Arg).collect()
}

fn joined_types(types: &[String]) -> Option<String> {
    (!types.is_empty()).then(|| types.join(", "))
}

impl Operation {
    /// The call shape, or `None` for fluent chains.
    pub fn call_shape<'a>(&'a self) -> Option<CallShape<'a>> {
        let shape = |callee: &str,
                     type_argument: Option<String>,
                     args: Vec<ArgRef<'a>>|
         -> Option<CallShape<'a>> {
            Some(CallShape {
                callee: callee.to_string(),
                type_argument,
                args,
            })
        };
        match self {
            Self::Profile(ProfileCommand::Write { key, value, ty }) => {
                shape("profile.write", ty.type_argument(), vals([key, value]))
            }
            Self::SaveSlot(cmd) => match cmd {
                SaveSlotCommand::Save { slot } => shape("storage.save", None, vals([slot])),
                SaveSlotCommand::Load { slot } => shape("storage.load", None, vals([slot])),
                SaveSlotCommand::Delete { slot } => shape("storage.delete", None, vals([slot])),
                SaveSlotCommand::Suspend(policy) => match policy {
                    SuspendPolicy::Omitted => shape("storage.setSuspendSlot", None, vec![]),
                    SuspendPolicy::Disabled => shape(
                        "storage.setSuspendSlot",
                        None,
                        vec![ArgRef::Value(&NULL_VALUE)],
                    ),
                    SuspendPolicy::Slot(slot) => {
                        shape("storage.setSuspendSlot", None, vals([slot]))
                    }
                },
                SaveSlotCommand::SaveTitled { slot, title } => {
                    shape("storage.saveTitled", None, vals([slot, title]))
                }
                SaveSlotCommand::SetComment { slot, comment } => {
                    shape("storage.setComment", None, vals([slot, comment]))
                }
                SaveSlotCommand::Copy { from, to } => shape("storage.copy", None, vals([from, to])),
                SaveSlotCommand::Move { from, to } => shape("storage.move", None, vals([from, to])),
            },
            Self::Ui(UiCommand::SetRole { role, screen }) => {
                shape("ui.set", None, vals([role, screen]))
            }
            Self::Ui(UiCommand::Open { target, props }) => {
                shape("ui.open", None, vals([target, props]))
            }
            Self::Ui(UiCommand::OpenRole { role, props }) => {
                shape("ui.openRole", None, vals([role, props]))
            }
            Self::Printer(cmd) => match cmd {
                PrinterCommand::Show => shape("printer.show", None, vec![]),
                PrinterCommand::Clear => shape("printer.clear", None, vec![]),
                PrinterCommand::Keep => shape("printer.keep", None, vec![]),
                PrinterCommand::Speed(v) => shape("printer.speed", None, vals([v])),
            },
            Self::Story(cmd) => match cmd {
                StoryCommand::Goto { target, options } => {
                    shape("story.goto", None, vals(std::iter::once(target).chain(options)))
                }
                StoryCommand::Call { target, options } => {
                    shape("story.call", None, vals(std::iter::once(target).chain(options)))
                }
                StoryCommand::SceneTitles(v) => shape("story.sceneTitles", None, vals([v])),
                StoryCommand::Input(v) => shape("story.input", None, vals([v])),
                StoryCommand::MarkScene => shape("story.markScene", None, vec![]),
                StoryCommand::MarkOrigin => shape("story.markOrigin", None, vec![]),
            },
            Self::AudioAction(cmd) => match cmd {
                AudioActionCommand::StopVoice => shape("audio.stopVoice", None, vec![]),
                AudioActionCommand::PauseVoice => shape("audio.pauseVoice", None, vec![]),
                AudioActionCommand::ResumeVoice => shape("audio.resumeVoice", None, vec![]),
                AudioActionCommand::PlayGuide(v) => shape("playback.playGuide", None, vals([v])),
            },
            Self::SceneAction(cmd) => match cmd {
                SceneActionCommand::StartShake { x, y, interval } => {
                    shape("scene.startShake", None, vals([x, y, interval]))
                }
                SceneActionCommand::StopShake => shape("scene.stopShake", None, vec![]),
            },
            Self::System(cmd) => match cmd {
                SystemCommand::AdjustSetting { name, delta } => {
                    shape("adjustSetting", None, vals([name, delta]))
                }
                SystemCommand::Exit => shape("exit", None, vec![]),
                SystemCommand::Log(v) => shape("log", None, vals([v])),
                SystemCommand::RandomInt { min, max } => shape("randomInt", None, vals([min, max])),
                SystemCommand::ScreenEffects => shape("display.screenEffects", None, vec![]),
            },
            Self::Fluent(_) => None,
            Self::Catalog(op) => shape(&op.callee, joined_types(&op.type_arguments), args(&op.args)),
            Self::ProjectFn(f) => shape(&f.callee, joined_types(&f.type_arguments), args(&f.args)),
            Self::Dynamic(d) => shape(&d.callee, joined_types(&d.type_arguments), args(&d.args)),
        }
    }

    /// Engine-facing callee (`profile.write`, `bg`), or the call-site spelling for project and
    /// dynamic calls.
    pub fn callee(&self) -> String {
        match self {
            Self::Fluent(FluentCommand {
                root: FluentRoot::Constructor { callee, .. },
                ..
            }) => callee.clone(),
            Self::Fluent(FluentCommand {
                root: FluentRoot::Handle { name },
                ..
            }) => name.clone(),
            other => other.call_shape().map(|s| s.callee).unwrap_or_default(),
        }
    }

    pub fn to_hks(&self) -> String {
        if let Self::Fluent(fluent) = self {
            let mut out = match &fluent.root {
                FluentRoot::Constructor { callee, args } => format!("{callee}({})", join(args)),
                FluentRoot::Handle { name } => name.clone(),
            };
            for m in &fluent.modifiers {
                out.push_str(&format!(".{}({})", m.name, join(&m.args)));
            }
            return out;
        }
        let Some(shape) = self.call_shape() else {
            return String::new();
        };
        let ty = shape
            .type_argument
            .map(|t| format!("<{t}>"))
            .unwrap_or_default();
        let args = shape
            .args
            .iter()
            .map(ArgRef::to_hks)
            .collect::<Vec<_>>()
            .join(", ");
        format!("{}{ty}({args})", shape.callee)
    }
}

static NULL_VALUE: ValueExpr = ValueExpr::Literal(super::values::LiteralValue::Null);

fn join(args: &[CallArg]) -> String {
    args.iter().map(CallArg::to_hks).collect::<Vec<_>>().join(", ")
}

/// `let <name> [: <annotation>] = <invocation>` result or task binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultBinding {
    pub mutable: bool,
    pub global: bool,
    pub name: String,
    pub annotation: Option<String>,
}

impl ResultBinding {
    pub fn keyword(&self) -> &'static str {
        match (self.global, self.mutable) {
            (false, false) => "let",
            (false, true) => "var",
            (true, false) => "global let",
            (true, true) => "global var",
        }
    }

    pub fn to_hks_prefix(&self) -> String {
        match &self.annotation {
            Some(ty) => format!("{} {}: {ty} = ", self.keyword(), self.name),
            None => format!("{} {} = ", self.keyword(), self.name),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompletionMode {
    #[default]
    Direct,
    /// Trailing `.await()`.
    Await,
}

/// Byte ranges of a parsed invocation statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvocationSpans {
    pub statement: Range<usize>,
    /// The operation without a trailing `.await()`.
    pub operation: Range<usize>,
    /// Arguments of the root call, aligned with the source argument list.
    pub args: Vec<Range<usize>>,
}

/// Standalone or bound engine operation, fluent chain or project function call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundInvocation {
    pub binding: Option<ResultBinding>,
    pub operation: Operation,
    pub completion: CompletionMode,
    pub execution: ExecutionContract,
    pub spans: Option<InvocationSpans>,
}

impl BoundInvocation {
    /// Only builders and operations whose final type supports `.await()`.
    pub fn can_await(&self) -> bool {
        self.execution.allows_await()
    }

    pub fn can_cancel(&self) -> bool {
        self.execution.allows_cancel()
    }

    /// `let task = <expr>` + `task.await()` is valid only for unbound awaitable results.
    pub fn can_split_deferred(&self) -> bool {
        self.binding.is_none() && self.execution.allows_deferred_handle()
    }

    pub fn can_bind_result(&self) -> bool {
        self.execution.allows_result_binding()
    }

    pub fn to_hks(&self) -> String {
        let mut out = self
            .binding
            .as_ref()
            .map(ResultBinding::to_hks_prefix)
            .unwrap_or_default();
        out.push_str(&self.operation.to_hks());
        if self.completion == CompletionMode::Await {
            out.push_str(".await()");
        }
        out
    }
}
