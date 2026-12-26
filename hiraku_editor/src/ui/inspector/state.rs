use std::collections::HashMap;

use bevy::prelude::*;

use crate::icons::Icon;
use crate::model::command_list::semantic::SemanticStatement;
use crate::model::{CommandFields, ConditionCombinator, NewCommandPreset, ValueSourceMode};
use crate::ui::widgets::{PickerKind, ValidationState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorTab {
    #[default]
    Command,
    Project,
}

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorHeaderRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorFormRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorUniversalRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorExtrasRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorFooterRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorSourcePreview;

#[derive(Component, Default, Clone, Copy)]
pub struct ConditionPopoutModalRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionPopoutScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionPopoutBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionLivePreviewText;

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorDropdownRoot;

#[derive(Clone, Debug)]
pub(super) struct InspectorHeaderMeta {
    pub(super) title: String,
    pub(super) subtitle: Option<String>,
    pub(super) badge: Option<String>,
    pub(super) icon: Icon,
    pub(super) accent: Color,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InputPatchField {
    #[default]
    Enabled,
    FastForward,
    Auto,
    PermAdvance,
    PermPause,
    PermFastForward,
    PermSkipMovie,
    PermAuto,
    PermVisibility,
    PermHistory,
    PermRollback,
}

/// Deterministic domain-keyed identifier for every declarative control in `PropertyForm<InspectorField>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum InspectorField {
    CommentText,

    DialogueMode,
    DialogueSpeaker,
    DialogueSpeakerKind,
    DialogueSpeakerPicker,
    DialogueText,
    DialogueReading,
    DialogueLanguage,
    DialogueSummary,

    BackgroundAsset,
    BackgroundAssetPicker,
    BackgroundFraming,
    BackgroundFrame,
    BackgroundTransition,
    BackgroundTransitionPicker,
    BackgroundDuration,
    BackgroundAwait,

    CharacterName,
    CharacterNamePicker,
    CharacterVisibility,
    CharacterPose,
    CharacterPosition,
    CharacterDuration,
    CharacterAwait,

    AudioKind,
    AudioTrack,
    AudioTrackPicker,
    AudioChannel,
    AudioVolume,
    AudioDuration,
    AudioLooped,
    AudioAwait,

    AudioStopAction,
    AudioStopChannel,
    AudioStopDuration,
    AudioStopAwait,

    ChoicePrompt,
    ChoiceOptionLabel,
    ChoiceOptionEnable,
    ChoiceOptionParams,

    ConditionRawExpr,

    WaitDuration,
    WaitUnscaled,
    WaitInterruptible,
    WaitAwait,

    NavigateIsCall,
    NavigateTarget,
    NavigateTargetPicker,
    NavigateOptions,

    // Variable & Assignment + Structured Value Source
    VarGlobal,
    VarMutable,
    VarName,
    VarTypeAnnotation,
    AssignTarget,
    ValueSourceKind,
    ValueExprInput,
    ValueFnPicker,
    ValueModulePicker,
    ProfileReadKey,
    ProfileReadKeyPicker,
    ProfileReadType,
    ProfileReadCustomType,
    ProfileReadFallbackMode,
    ProfileReadFallbackValue,
    SaveSlotQueryKindField,
    SaveSlotQuerySlot,
    SaveSlotQueryPicker,

    // Persistent Profile Write
    ProfileWriteKey,
    ProfileWriteKeyPicker,
    ProfileWriteType,
    ProfileWriteCustomType,
    ProfileWriteValue,

    // Save Slot & Suspend Policy
    SaveSlotAction,
    SaveSlotName,
    SaveSlotPicker,
    SaveSlotTargetName,
    SaveSlotExtraText,
    SuspendMode,

    // UI Operations
    UiAction,
    UiRole,
    UiScreen,
    UiScreenPicker,
    UiPropsEnabled,
    UiPropsExpr,

    // Dialogue Printer Operations
    PrinterAction,
    PrinterValue,

    // Story Operations
    StoryAction,
    StoryTarget,
    StoryTargetPicker,
    StoryOptions,
    SceneTitleItem(usize),
    SceneTitlesRaw,
    InputPatchPreset,
    InputPatchToggle(InputPatchField),

    // Audio / Scene / System / Catalog Operations
    AudioActionKind,
    AudioActionGuide,
    SceneActionKind,
    SceneShakeX,
    SceneShakeY,
    SceneShakeInterval,
    SystemAction,
    SystemArgA,
    SystemArgB,
    CatalogArg(usize),

    // Project Function & Unresolved Dynamic Escape Hatch
    ProjectFnTarget,
    ProjectFnParam(usize),
    DynamicSwitchToProjectFn,
    DynamicRawCall,

    // ExecutionContract-gated Result Binding & Completion
    ResultBindingEnabled,
    ResultBindingMutable,
    ResultBindingName,
    CompletionAwait,

    // Scoped Containers
    ScopedClickSkipInfo,
    ScopedUiRole,
    ScopedUiScreen,
    ScopedUiScreenPicker,
    ScopedCustomArg(usize),
    ScopedInputPatchPreset,
    ScopedInputPatchToggle(InputPatchField),

    // Async Blocks & Deferred Task Handles
    AsyncGroupKind,
    AsyncTiming,
    AsyncHandleName,
    AwaitTaskMode,
    AwaitTaskTargetPicker,
    AwaitTaskHandle,

    // Fluent Builder Chains
    FluentFamily,
    FluentReceiverHandle,
    FluentRootArg(usize),
    FluentRootArgPicker(usize),
    FluentModifierArg { mod_index: usize, arg_index: usize },
    FluentModifierArgPicker { mod_index: usize, arg_index: usize },
    FluentExclusiveGroup(String),
    FluentHandleName,

    // Fallback single-line raw source
    RawCode,
}

#[derive(Clone, Debug)]
pub(super) struct ConditionDraftCache {
    pub(super) script: Option<String>,
    pub(super) cmd_idx: Option<usize>,
    pub(super) synced_hks: String,
    pub(super) tree: crate::model::ConditionTree,
}

#[derive(Resource, Default)]
pub(super) struct InspectorState {
    pub(super) tab: InspectorTab,
    pub(super) last_revision: u64,
    pub(super) last_tab: InspectorTab,
    pub(super) last_active_script: Option<String>,
    pub(super) last_selected_command: Option<usize>,
    pub(super) form_generation: u64,
    pub(super) draft: Option<CommandFields>,
    pub(super) semantic_draft: Option<SemanticStatement>,
    pub(super) invalid_drafts: HashMap<InspectorField, (String, ValidationState)>,
    pub(super) value_mode_override: Option<String>,
    pub(super) arg_mode_overrides: HashMap<InspectorField, ValueSourceMode>,
    pub(super) source_preview_expanded: bool,
    pub(super) raw_condition_mode: bool,
    pub(super) last_raw_condition_mode: bool,
    pub(super) condition_popout_open: bool,
    pub(super) last_condition_popout_open: bool,
    pub(super) last_popout_revision: u64,
    pub(super) last_popout_raw_mode: bool,
    pub(super) last_popout_selected_cmd: Option<usize>,
    pub(super) condition_draft: Option<ConditionDraftCache>,
    pub(super) condition_draft_revision: u64,
    pub(super) last_condition_draft_revision: u64,
    pub(super) last_popout_draft_revision: u64,
    pub(super) property_session: crate::model::universal_inspector::PropertySession,
    pub(super) synced_catalog_version: u64,
    pub(super) synced_session_script: Option<String>,
    pub(super) synced_catalog_assets_rev: u64,
    pub(super) active_overload_signatures: std::collections::HashMap<
        crate::model::universal_inspector::PropertyAddress,
        hiraku_schema::SignatureKey,
    >,
    pub(super) last_doc_source_generation: Option<u64>,
    pub(super) token_anchors: std::collections::HashMap<
        crate::model::universal_inspector::InteractionToken,
        (String, crate::model::universal_inspector::EditAnchor),
    >,
}

impl InspectorState {
    pub(super) fn reset_command_transient_state(&mut self) {
        self.form_generation = self.form_generation.wrapping_add(1);
        self.property_session.bump_form_generation();
        self.token_anchors.clear();
        self.invalid_drafts.clear();
        self.value_mode_override = None;
        self.arg_mode_overrides.clear();
    }
}

pub(super) const UI_ROLE_PRESETS: &[(&str, &str)] = &[
    (".dialogue", ".dialogue"),
    (".choice", ".choice"),
    (".title", ".title"),
    (".menu", ".menu"),
    (".settings", ".settings"),
    (".save", ".save"),
    (".load", ".load"),
    (".history", ".history"),
    (".gallery", ".gallery"),
    (".book", ".book"),
    (".loading", ".loading"),
];

pub(super) const PRINTER_SPEED_PRESETS: &[(&str, &str)] = &[
    ("0.5", "0.5x (Slow)"),
    ("1.0", "1x (Normal)"),
    ("2.0", "2x (Fast)"),
    ("4.0", "4x (Very Fast)"),
];

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(super) enum DropdownTarget {
    #[default]
    None,
    PropertyPicker {
        key: InspectorField,
        kind: PickerKind,
    },
    CharacterQuickMotion,
    CharacterQuickPlay,
    FluentModifierArg {
        mod_index: usize,
        arg_index: usize,
    },
    AddFluentModifier {
        current_builder: String,
    },
    AddFluentListItem {
        builder_type: String,
        method: String,
    },
    AwaitTaskTarget,
    ConditionLhs {
        path: Vec<usize>,
    },
    ConditionOp {
        path: Vec<usize>,
    },
    ConditionRhs {
        path: Vec<usize>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct DropdownOption {
    pub(super) label: String,
    pub(super) insert_value: String,
    pub(super) detail: String,
    pub(super) selected: bool,
}

#[derive(Component, Clone, Default)]
pub(super) struct DropdownTrigger {
    pub(super) target: DropdownTarget,
}

#[derive(Component, Clone)]
pub(super) struct ActiveInspectorDropdownTarget(pub(super) DropdownTarget);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct RemoveFluentModifierBtn(pub(super) usize);

#[derive(Component, Clone, Default)]
pub(super) struct ActivateFluentPropertyBtn {
    pub(super) builder_type: String,
    pub(super) method: String,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct SwapFluentModifiersBtn {
    pub(super) a: usize,
    pub(super) b: usize,
}

#[derive(Component, Clone, Default)]
pub(super) struct OrderedListItemInput {
    pub(super) mod_index: usize,
}

#[derive(Component, Clone, Copy)]
pub(super) struct AddInsideBlockBtn(pub(super) NewCommandPreset);

impl Default for AddInsideBlockBtn {
    fn default() -> Self {
        Self(NewCommandPreset::Wait)
    }
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct AddSceneTitleBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct RemoveSceneTitleBtn(pub(super) usize);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct OpenFullProjectSettingsBtn;

#[derive(Component, Clone, Default)]
pub(super) struct OpenProjectScriptRow {
    pub(super) path: String,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct SplitDeferredAwaitBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct JumpToCommandBtn {
    pub(super) cmd_id: usize,
}

#[derive(Component, Clone, Default)]
pub(super) struct JumpToScriptLineBtn {
    pub(super) path: String,
    pub(super) line: usize,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ToggleRawConditionModeBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ToggleConditionPopoutBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CloseConditionPopoutBtn;

#[derive(Component, Clone, Default)]
pub(super) struct ConditionAtomInputBinding {
    pub(super) path: Vec<usize>,
    pub(super) is_rhs: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ConditionSourceKind {
    #[default]
    Variable,
    Profile,
    SaveSlot,
    DisplayPref,
    ProjectFn,
    RawFx,
}

impl ConditionSourceKind {
    pub(super) const ALL: [Self; 6] = [
        Self::Variable,
        Self::Profile,
        Self::SaveSlot,
        Self::DisplayPref,
        Self::ProjectFn,
        Self::RawFx,
    ];

    pub(super) fn short_label(self) -> &'static str {
        match self {
            Self::Variable => "Var",
            Self::Profile => "Profile",
            Self::SaveSlot => "Slot",
            Self::DisplayPref => "Pref",
            Self::ProjectFn => "Fn",
            Self::RawFx => "fx",
        }
    }

    pub(super) fn tooltip(self) -> &'static str {
        match self {
            Self::Variable => "Story Variable",
            Self::Profile => "Persistent Profile Flag",
            Self::SaveSlot => "Save Slot Exists",
            Self::DisplayPref => "Display Preference",
            Self::ProjectFn => "Project Function",
            Self::RawFx => "Expression (fx)",
        }
    }
}

#[derive(Component, Clone, Default)]
pub(super) struct ConditionSourceKindBtn {
    pub(super) path: Vec<usize>,
    pub(super) kind: ConditionSourceKind,
}

#[derive(Component, Clone)]
pub(super) enum ConditionActionBtn {
    ToggleCombinator(Vec<usize>),
    ToggleNegate(Vec<usize>),
    AddAtom {
        parent_path: Vec<usize>,
        promote_combinator: ConditionCombinator,
    },
    AddGroup {
        parent_path: Vec<usize>,
        combinator: ConditionCombinator,
    },
    RemoveNode(Vec<usize>),
}

impl Default for ConditionActionBtn {
    fn default() -> Self {
        Self::ToggleCombinator(Vec::new())
    }
}

#[derive(Component, Clone, Default)]
pub(super) struct ConditionDragHandle {
    pub(super) path: Vec<usize>,
    pub(super) label: String,
    pub(super) is_group: bool,
    pub(super) in_popout: bool,
}

#[derive(Component, Clone, Default)]
pub(super) struct ConditionDropNode {
    pub(super) path: Vec<usize>,
    pub(super) is_group: bool,
    pub(super) in_popout: bool,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionDragGhost;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionDragGhostText;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionDropLine;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionDropGroupHighlight;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ConditionDropKind {
    BeforeSibling {
        parent_path: Vec<usize>,
        index: usize,
    },
    AfterSibling {
        parent_path: Vec<usize>,
        index: usize,
    },
    IntoGroup {
        group_path: Vec<usize>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct ActiveConditionDrag {
    pub(super) src_path: Vec<usize>,
    pub(super) label: String,
    pub(super) is_group: bool,
    pub(super) in_popout: bool,
    pub(super) press_pos: Vec2,
    pub(super) dragging: bool,
    pub(super) drop_target: Option<(ConditionDropKind, Rect)>,
}

#[derive(Resource, Default)]
pub(super) struct ConditionDragState {
    pub(super) active: Option<ActiveConditionDrag>,
}
