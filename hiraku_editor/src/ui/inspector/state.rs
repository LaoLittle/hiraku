use crate::model::{
    AudioStopAction, CommandFields, ConditionCombinator, DialogueMode, NewCommandPreset,
};
use bevy::prelude::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorTab {
    #[default]
    Command,
    Project,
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
    pub(super) draft: Option<CommandFields>,
    pub(super) pending_text_seed: bool,
    pub(super) source_preview_expanded: bool,
    pub(super) last_source_preview_expanded: bool,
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
}

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorSourcePreview;

#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum FieldBinding {
    #[default]
    TextA,
    TextB,
    TextC,
    TextD,
    TextE,
    BoolFlag,
    BoolFlagB,
    BoolFlagC,
    ModeSelect,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct ScopedArgFieldBinding {
    pub(super) arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct DialogueModeChip(pub(super) DialogueMode);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct AudioLoopedChip(pub(super) Option<bool>);

#[derive(Component, Clone, Copy)]
pub(super) struct AudioStopActionChip(pub(super) AudioStopAction);

impl Default for AudioStopActionChip {
    fn default() -> Self {
        Self(AudioStopAction::StopBgm)
    }
}

#[derive(Component, Clone, Default)]
pub(super) struct ScopedArgPresetChip {
    pub(super) arg_index: usize,
    pub(super) value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputPatchTarget {
    ActionArg(usize),
    ScopedArg(usize),
}

impl Default for InputPatchTarget {
    fn default() -> Self {
        Self::ActionArg(0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum InputPatchField {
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

#[derive(Component, Clone, Copy, Default)]
pub(super) struct InputPatchToggleBtn {
    pub(super) target: InputPatchTarget,
    pub(super) field: InputPatchField,
    pub(super) value: Option<bool>,
}

#[derive(Component, Clone, Default)]
pub(super) struct InputPatchPresetBtn {
    pub(super) target: InputPatchTarget,
    pub(super) expr: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct RgbaPresetChip {
    pub(super) mod_index: Option<usize>,
    pub(super) start_arg: usize,
    pub(super) has_alpha: bool,
    pub(super) is_byte_range: bool,
    pub(super) rgba: [f32; 4],
}

#[derive(Component, Clone, Default)]
pub(super) struct AudioVolumeTargetChip {
    pub(super) value: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct FluentFamilySwitchChip {
    pub(super) target: String,
    pub(super) is_var_method: bool,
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

#[derive(Component, Clone, Default)]
pub(super) struct InitialFieldValue(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct OpenProjectScriptRow {
    pub(super) path: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct QuickPickChip {
    pub(super) binding: FieldBinding,
    pub(super) value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(super) enum DropdownTarget {
    #[default]
    None,
    BackgroundTransition,
    DialogueSpeaker,
    CharacterQuickMotion,
    CharacterQuickPlay,
    FluentRootArg {
        arg_index: usize,
    },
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
    ActionCallee,
    ActionArgVar {
        arg_index: usize,
    },
    ActionArgFn {
        arg_index: usize,
    },
    ActionArgUiScreen {
        arg_index: usize,
    },
    ScopedArgUiScreen {
        arg_index: usize,
    },
    FluentReceiverHandle {
        builder_type: String,
    },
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

#[derive(Resource, Default)]
pub(super) struct InspectorDropdownState {
    pub(super) open: bool,
    pub(super) just_opened: bool,
    pub(super) revision: u64,
    pub(super) last_built_revision: u64,
    pub(super) list_revision: u64,
    pub(super) last_built_list_revision: u64,
    pub(super) filter: String,
    pub(super) anchor_below: Vec2,
    pub(super) anchor_above_y: f32,
    pub(super) anchor_width: f32,
    pub(super) target: DropdownTarget,
    pub(super) items: Vec<DropdownOption>,
    pub(super) last_project_revision: u64,
    pub(super) last_selected_command: Option<usize>,
    pub(super) last_active_script: Option<String>,
    pub(super) last_tab: InspectorTab,
}

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorDropdownRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorDropdownFilterRow;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorDropdownFilterInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorDropdownScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct InspectorDropdownListBody;

#[derive(Component, Clone, Default)]
pub(super) struct DropdownTrigger {
    pub(super) target: DropdownTarget,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct DropdownOptionItem {
    pub(super) index: usize,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct FluentFieldBinding {
    pub(super) mod_index: Option<usize>,
    pub(super) arg_index: usize,
}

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
pub(super) struct SetFluentExclusiveGroupBtn {
    pub(super) builder_type: String,
    pub(super) group_methods: Vec<String>,
    pub(super) selected_method: Option<String>,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ToggleDialogueSpeakerModeBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ToggleSourcePreviewBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ActionArgFieldBinding {
    pub(super) arg_index: usize,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct RemoveActionArgBtn(pub(super) usize);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct AddActionArgBtn;

#[derive(Component, Clone, Default)]
pub(super) struct ActionArgPresetChip {
    pub(super) arg_index: usize,
    pub(super) value: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct ActionCalleePresetChip(pub(super) String);

#[derive(Component, Clone, Copy)]
pub(super) struct AddInsideBlockBtn(pub(super) NewCommandPreset);

impl Default for AddInsideBlockBtn {
    fn default() -> Self {
        Self(NewCommandPreset::Wait)
    }
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct OpenFullProjectSettingsBtn;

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

#[derive(Component, Default, Clone, Copy)]
pub struct ConditionPopoutModalRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionPopoutScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionPopoutBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ConditionLivePreviewText;

#[derive(Component, Clone, Default)]
pub(super) struct ConditionTextBinding {
    pub(super) path: Vec<usize>,
    pub(super) is_rhs: bool,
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

#[derive(Component, Clone, Copy, Default)]
pub(super) struct ActionArgSourceModeBtn {
    pub(super) arg_index: usize,
    pub(super) mode: u8, // 0=Val, 1=Var, 2=Fn, 3=fx
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct FluentPointAxisBinding {
    pub(super) mod_index: Option<usize>,
    pub(super) arg_index: usize,
    pub(super) is_y: bool,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct FluentPointKindToggleBtn {
    pub(super) mod_index: Option<usize>,
    pub(super) arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct FluentDurationBinding {
    pub(super) mod_index: Option<usize>,
    pub(super) arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct FluentDurationUnitToggleBtn {
    pub(super) mod_index: Option<usize>,
    pub(super) arg_index: usize,
}
