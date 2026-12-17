//! Right column: Context-sensitive Inspector built with Bevy 0.20 `bsn!` and `bevy_feathers`.
//!
//! - In Command mode (matching Naninovel's Inspector): displays the selected command's
//!   type banner and structured two-column Feathers form fields (`FeathersTextInput`,
//!   `FeathersCheckbox`, `FeathersButton`) with lossless write-back to `.hks`.
//! - In Project mode: displays script browser, asset catalogs, and `hiraku_engine::authoring`
//!   compiler diagnostics.

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersCheckbox, FeathersTextInput,
            FeathersTextInputContainer, FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui::Checked,
    ui_widgets::{Activate, ValueChange},
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};

use hiraku_engine::authoring::{
    AssetHint, FluentCardinality, FluentMethodSchema, FluentParamKind, FluentParamSchema,
};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    AsyncExecMode, AudioStopAction, AudioVolumeTarget, BUILTIN_CONDITION_QUERIES, CommandFields,
    ConditionAtom, ConditionCombinator, ConditionNode, ConditionOp, DialogueMode, DurationUnit,
    EditorProject, FluentModifierCall, InputPatchModel, InputPermissionsModel, NewCommandPreset,
    PointKind, ValueSourceMode, active_task_candidates_before, classify_value_expr,
    collect_project_functions, command_list::promote_to_fluent_call,
    default_fluent_method_args_with, fluent_family_alternatives, format_audio_volume_target,
    format_duration_expr, format_input_patch_expr, format_point_expr, parse_audio_volume_target,
    parse_condition_tree, parse_duration_expr, parse_input_patch_expr, parse_point_expr,
    project::OpenProjectSettingsRequest, script_handles_for_type, serialize_condition_tree,
    story_fluent_schema,
};
use crate::theme::{colors, command_accent};
use crate::ui::autocomplete::AutocompleteContext;
use crate::ui::toolbar::PreviewLaunchRequest;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorTab {
    #[default]
    Command,
    Project,
}

#[derive(Clone, Debug)]
struct ConditionDraftCache {
    script: Option<String>,
    cmd_idx: Option<usize>,
    synced_hks: String,
    tree: crate::model::ConditionTree,
}

#[derive(Resource, Default)]
struct InspectorState {
    tab: InspectorTab,
    last_revision: u64,
    last_tab: InspectorTab,
    last_active_script: Option<String>,
    last_selected_command: Option<usize>,
    draft: Option<CommandFields>,
    pending_text_seed: bool,
    source_preview_expanded: bool,
    last_source_preview_expanded: bool,
    raw_condition_mode: bool,
    last_raw_condition_mode: bool,
    condition_popout_open: bool,
    last_condition_popout_open: bool,
    last_popout_revision: u64,
    last_popout_raw_mode: bool,
    last_popout_selected_cmd: Option<usize>,
    condition_draft: Option<ConditionDraftCache>,
    condition_draft_revision: u64,
    last_condition_draft_revision: u64,
    last_popout_draft_revision: u64,
}

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorBody;

#[derive(Component, Default, Clone, Copy)]
struct InspectorSourcePreview;

#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
enum FieldBinding {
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
struct ScopedArgFieldBinding {
    arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct DialogueModeChip(DialogueMode);

#[derive(Component, Clone, Copy, Default)]
struct AudioLoopedChip(Option<bool>);

#[derive(Component, Clone, Copy)]
struct AudioStopActionChip(AudioStopAction);

impl Default for AudioStopActionChip {
    fn default() -> Self {
        Self(AudioStopAction::StopBgm)
    }
}

#[derive(Component, Clone, Default)]
struct ScopedArgPresetChip {
    arg_index: usize,
    value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputPatchTarget {
    ActionArg(usize),
    ScopedArg(usize),
}

impl Default for InputPatchTarget {
    fn default() -> Self {
        Self::ActionArg(0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum InputPatchField {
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
struct InputPatchToggleBtn {
    target: InputPatchTarget,
    field: InputPatchField,
    value: Option<bool>,
}

#[derive(Component, Clone, Default)]
struct InputPatchPresetBtn {
    target: InputPatchTarget,
    expr: String,
}

#[derive(Component, Clone, Default)]
struct RgbaPresetChip {
    mod_index: Option<usize>,
    start_arg: usize,
    has_alpha: bool,
    is_byte_range: bool,
    rgba: [f32; 4],
}

#[derive(Component, Clone, Default)]
struct AudioVolumeTargetChip {
    value: String,
}

#[derive(Component, Clone, Default)]
struct FluentFamilySwitchChip {
    target: String,
    is_var_method: bool,
}

const UI_ROLE_PRESETS: &[(&str, &str)] = &[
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

const PRINTER_SPEED_PRESETS: &[(&str, &str)] = &[
    ("0.5", "0.5x (Slow)"),
    ("1.0", "1x (Normal)"),
    ("2.0", "2x (Fast)"),
    ("4.0", "4x (Very Fast)"),
];

#[derive(Component, Clone, Default)]
struct InitialFieldValue(String);

#[derive(Component, Clone, Default)]
struct OpenProjectScriptRow {
    path: String,
}

#[derive(Component, Clone, Default)]
struct QuickPickChip {
    binding: FieldBinding,
    value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
enum DropdownTarget {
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
struct DropdownOption {
    label: String,
    insert_value: String,
    detail: String,
    selected: bool,
}

#[derive(Resource, Default)]
struct InspectorDropdownState {
    open: bool,
    just_opened: bool,
    revision: u64,
    last_built_revision: u64,
    list_revision: u64,
    last_built_list_revision: u64,
    filter: String,
    anchor_below: Vec2,
    anchor_above_y: f32,
    anchor_width: f32,
    target: DropdownTarget,
    items: Vec<DropdownOption>,
    last_project_revision: u64,
    last_selected_command: Option<usize>,
    last_active_script: Option<String>,
    last_tab: InspectorTab,
}

#[derive(Component, Default, Clone, Copy)]
pub struct InspectorDropdownRoot;

#[derive(Component, Default, Clone, Copy)]
struct InspectorDropdownFilterRow;

#[derive(Component, Default, Clone, Copy)]
struct InspectorDropdownFilterInput;

#[derive(Component, Default, Clone, Copy)]
struct InspectorDropdownScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct InspectorDropdownListBody;

#[derive(Component, Clone, Default)]
struct DropdownTrigger {
    target: DropdownTarget,
}

#[derive(Component, Clone, Copy, Default)]
struct DropdownOptionItem {
    index: usize,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Default)]
struct FluentFieldBinding {
    mod_index: Option<usize>,
    arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct RemoveFluentModifierBtn(usize);

#[derive(Component, Clone, Default)]
struct ActivateFluentPropertyBtn {
    builder_type: String,
    method: String,
}

#[derive(Component, Clone, Copy, Default)]
struct SwapFluentModifiersBtn {
    a: usize,
    b: usize,
}

#[derive(Component, Clone, Default)]
struct SetFluentExclusiveGroupBtn {
    builder_type: String,
    group_methods: Vec<String>,
    selected_method: Option<String>,
}

#[derive(Component, Default, Clone, Copy)]
struct ToggleDialogueSpeakerModeBtn;

#[derive(Component, Default, Clone, Copy)]
struct ToggleSourcePreviewBtn;

#[derive(Component, Default, Clone, Copy)]
struct ActionArgFieldBinding {
    arg_index: usize,
}

#[derive(Component, Default, Clone, Copy)]
struct RemoveActionArgBtn(usize);

#[derive(Component, Default, Clone, Copy)]
struct AddActionArgBtn;

#[derive(Component, Clone, Default)]
struct ActionArgPresetChip {
    arg_index: usize,
    value: String,
}

#[derive(Component, Clone, Default)]
struct ActionCalleePresetChip(String);

#[derive(Component, Clone, Copy)]
struct AddInsideBlockBtn(NewCommandPreset);

impl Default for AddInsideBlockBtn {
    fn default() -> Self {
        Self(NewCommandPreset::Wait)
    }
}

#[derive(Component, Default, Clone, Copy)]
struct OpenFullProjectSettingsBtn;

#[derive(Component, Default, Clone, Copy)]
struct SplitDeferredAwaitBtn;

#[derive(Component, Clone, Copy, Default)]
struct JumpToCommandBtn {
    cmd_id: usize,
}

#[derive(Component, Clone, Default)]
struct JumpToScriptLineBtn {
    path: String,
    line: usize,
}

#[derive(Component, Default, Clone, Copy)]
struct ToggleRawConditionModeBtn;

#[derive(Component, Default, Clone, Copy)]
struct ToggleConditionPopoutBtn;

#[derive(Component, Default, Clone, Copy)]
struct CloseConditionPopoutBtn;

#[derive(Component, Default, Clone, Copy)]
pub struct ConditionPopoutModalRoot;

#[derive(Component, Default, Clone, Copy)]
struct ConditionPopoutScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct ConditionPopoutBody;

#[derive(Component, Default, Clone, Copy)]
struct ConditionLivePreviewText;

#[derive(Component, Clone, Default)]
struct ConditionTextBinding {
    path: Vec<usize>,
    is_rhs: bool,
}

#[derive(Component, Clone)]
enum ConditionActionBtn {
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
struct ConditionDragHandle {
    path: Vec<usize>,
    label: String,
    is_group: bool,
    in_popout: bool,
}

#[derive(Component, Clone, Default)]
struct ConditionDropNode {
    path: Vec<usize>,
    is_group: bool,
    in_popout: bool,
}

#[derive(Component, Default, Clone, Copy)]
struct ConditionDragGhost;

#[derive(Component, Default, Clone, Copy)]
struct ConditionDragGhostText;

#[derive(Component, Default, Clone, Copy)]
struct ConditionDropLine;

#[derive(Component, Default, Clone, Copy)]
struct ConditionDropGroupHighlight;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConditionDropKind {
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
struct ActiveConditionDrag {
    src_path: Vec<usize>,
    label: String,
    is_group: bool,
    in_popout: bool,
    press_pos: Vec2,
    dragging: bool,
    drop_target: Option<(ConditionDropKind, Rect)>,
}

#[derive(Resource, Default)]
struct ConditionDragState {
    active: Option<ActiveConditionDrag>,
}

#[derive(Component, Clone, Copy, Default)]
struct ActionArgSourceModeBtn {
    arg_index: usize,
    mode: u8, // 0=Val, 1=Var, 2=Fn, 3=fx
}

#[derive(Component, Clone, Copy, Default)]
struct FluentPointAxisBinding {
    mod_index: Option<usize>,
    arg_index: usize,
    is_y: bool,
}

#[derive(Component, Clone, Copy, Default)]
struct FluentPointKindToggleBtn {
    mod_index: Option<usize>,
    arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct FluentDurationBinding {
    mod_index: Option<usize>,
    arg_index: usize,
}

#[derive(Component, Clone, Copy, Default)]
struct FluentDurationUnitToggleBtn {
    mod_index: Option<usize>,
    arg_index: usize,
}

pub struct InspectorPlugin;

impl Plugin for InspectorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InspectorState>()
            .init_resource::<InspectorDropdownState>()
            .init_resource::<ConditionDragState>()
            .add_systems(
                Update,
                (
                    (
                        rebuild_inspector_on_change,
                        rebuild_condition_popout_on_change,
                        seed_initial_text_inputs,
                    )
                        .chain(),
                    handle_inspector_scroll,
                    handle_condition_popout_scroll,
                    dismiss_dropdown_on_context_or_input,
                    rebuild_dropdown_overlay_on_change,
                    update_condition_drag,
                ),
            );
    }
}

/// Wide pop-out Condition Rule Builder modal + floating drag-and-drop overlay.
pub fn condition_popout_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
        }
        Pickable::IGNORE
        Children [
            // Full-screen modal backdrop + centered 640px wide Condition Rule Builder dialog
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(24)),
            }
            ZIndex(120)
            ConditionPopoutModalRoot
            BackgroundColor({Color::srgba(0.0, 0.0, 0.0, 0.52)})
            Pickable::default()
            on(on_condition_popout_backdrop_press)
            Children [
                Node {
                    width: px(660),
                    max_width: percent(92),
                    max_height: percent(84),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({colors::PANEL_BG})
                BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
                Pickable::default()
                on(swallow_popout_panel_press)
                Children [
                    // Modal title bar
                    Node {
                        width: percent(100),
                        height: px(38),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::horizontal(px(14)),
                        border: UiRect::bottom(px(1)),
                    }
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(8),
                        }
                        Children [
                            @{icons::icon(Icon::GitFork, 14.0, command_accent(crate::model::CommandKind::ControlFlow))}
                            --
                            Text("Condition Rule Builder")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        Node {
                            width: px(24),
                            height: px(24),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CloseConditionPopoutBtn
                        Tooltip("Close (Esc)")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_close_condition_popout_press)
                        Children [
                            @{icons::icon(Icon::X, 14.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    ]
                    --
                    // Scrollable wide builder content
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_height: px(160),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(12)),
                        overflow: Overflow {
                            x: OverflowAxis::Clip,
                            y: OverflowAxis::Scroll,
                        },
                    }
                    ConditionPopoutScrollArea
                    ScrollPosition::default()
                    Pickable::default()
                    Children [
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(8),
                        }
                        ConditionPopoutBody
                    ]
                ]
            ]
            --
            // Floating horizontal blue insertion line for sibling reorder drag
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: px(120),
                height: px(2.5),
                display: Display::None,
                border_radius: BorderRadius::all(px(2)),
            }
            ZIndex(145)
            ConditionDropLine
            BackgroundColor({Color::srgb(0.32, 0.62, 1.0)})
            Pickable::IGNORE
            --
            // Floating highlight frame when dropping into a group container
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: px(120),
                height: px(40),
                display: Display::None,
                border: UiRect::all(px(2)),
                border_radius: BorderRadius::all(px(5)),
            }
            ZIndex(144)
            ConditionDropGroupHighlight
            BackgroundColor({Color::srgba(0.32, 0.62, 1.0, 0.12)})
            BorderColor::all(Color::srgb(0.32, 0.62, 1.0))
            Pickable::IGNORE
            --
            // Floating drag ghost pill following the pointer
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                max_width: px(280),
                padding: UiRect::axes(px(9), px(5)),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            ZIndex(146)
            ConditionDragGhost
            BackgroundColor({Color::srgba(0.11, 0.14, 0.19, 0.94)})
            BorderColor::all(Color::srgb(0.38, 0.64, 1.0))
            Pickable::IGNORE
            Children [
                @{icons::icon(Icon::GripVertical, 11.0, Color::srgb(0.45, 0.72, 1.0))}
                --
                Text("")
                ConditionDragGhostText
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        ]
    }
}

/// Floating schema/enum/asset dropdown mounted directly under `WorkbenchRootNode` so it never clips.
pub fn inspector_dropdown_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            min_width: px(210),
            max_width: px(320),
            max_height: px(300),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(4)),
            row_gap: px(4),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            overflow: Overflow::clip(),
        }
        ZIndex(135)
        InspectorDropdownRoot
        BackgroundColor({Color::srgb(0.105, 0.118, 0.138)})
        BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        Children [
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
            }
            InspectorDropdownFilterRow
            Children [
                @FeathersTextInputContainer
                Node {
                    width: percent(100),
                    min_height: px(24),
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersTextInput
                    InspectorDropdownFilterInput
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    on(on_dropdown_filter_changed)
                ]
            ]
            --
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_shrink: 1.0,
                min_height: px(0),
                max_height: px(256),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
            }
            InspectorDropdownScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(2),
                }
                InspectorDropdownListBody
            ]
        ]
    }
}

pub fn inspector_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Header bar: Inspector title + Command / Project tabs
            Node {
                width: percent(100),
                height: px(32),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(6),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    @{icons::icon(Icon::SlidersHorizontal, 13.5, colors::TEXT_MUTED)}
                    --
                    Text("Inspector")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    column_gap: px(4),
                }
                Children [
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::Code, 13.5)} },
                        @variant: ButtonVariant::Normal,
                    }
                    Tooltip("Command Inspector")
                    on(on_select_command_tab)
                    --
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FolderTree, 13.5)} },
                        @variant: ButtonVariant::Plain,
                    }
                    Tooltip("Project Overview & Diagnostics")
                    on(on_select_project_tab)
                ]
            ]
            --
            // Scrollable Inspector content
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(10)),
            }
            InspectorScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(8),
                }
                InspectorBody
            ]
        ]
    }
}

fn on_select_command_tab(_: On<Activate>, mut state: ResMut<InspectorState>) {
    state.tab = InspectorTab::Command;
}

fn on_select_project_tab(_: On<Activate>, mut state: ResMut<InspectorState>) {
    state.tab = InspectorTab::Project;
}

#[allow(clippy::type_complexity)]
fn on_field_text_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_all: Query<(
        &EditableText,
        Option<&FieldBinding>,
        Option<&FluentFieldBinding>,
        Option<&ActionArgFieldBinding>,
        Option<&ScopedArgFieldBinding>,
        Option<&ConditionTextBinding>,
        Option<&FluentPointAxisBinding>,
        Option<&FluentDurationBinding>,
    )>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut q_cond_preview: Query<
        &mut Text,
        (
            With<ConditionLivePreviewText>,
            Without<InspectorSourcePreview>,
        ),
    >,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    // Only commit live auto-save when the user is actively typing in this focused field;
    // ignore programmatic `seed_initial_text_inputs` edits so multi-line or initial text never mutates disk.
    if state.pending_text_seed || focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((
        editable,
        field_binding,
        fluent_binding,
        action_binding,
        scoped_binding,
        cond_binding,
        point_binding,
        dur_binding,
    )) = q_all.get(change.event_target())
    else {
        return;
    };
    let val = editable.value().to_string();
    let mut changed = false;
    let mut updated_condition_expr: Option<String> = None;
    if let Some(cond_b) = cond_binding {
        let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
            CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                Some(condition.clone())
            }
            _ => None,
        }) else {
            return;
        };
        let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
        if let Some(node) = tree.node_mut(&cond_b.path) {
            match node {
                ConditionNode::Atom(atom) => {
                    if cond_b.is_rhs {
                        atom.rhs = val;
                    } else {
                        atom.lhs = val;
                    }
                }
                ConditionNode::Raw(expr) => {
                    *expr = val;
                }
                ConditionNode::Group { .. } => return,
            }
            let next_cond = serialize_condition_tree(&tree);
            state.condition_draft = Some(ConditionDraftCache {
                script: project.active_tab.clone(),
                cmd_idx: project.selected_command,
                synced_hks: next_cond.clone(),
                tree,
            });
            if let Some(CommandFields::If { condition, .. } | CommandFields::While { condition }) =
                state.draft.as_mut()
                && *condition != next_cond
            {
                *condition = next_cond.clone();
                updated_condition_expr = Some(next_cond);
                changed = true;
            }
        }
    } else if let Some(draft) = state.draft.as_mut() {
        if let Some(pt_b) = point_binding {
        if let CommandFields::FluentCall {
            root_args,
            modifiers,
            ..
        } = draft
        {
            let slot = match pt_b.mod_index {
                None => root_args.get_mut(pt_b.arg_index),
                Some(m) => modifiers
                    .get_mut(m)
                    .and_then(|entry| entry.args.get_mut(pt_b.arg_index)),
            };
            if let Some(slot) = slot
                && let Some((kind, mut x, mut y)) = parse_point_expr(slot)
            {
                if pt_b.is_y {
                    y = val;
                } else {
                    x = val;
                }
                let formatted = format_point_expr(kind, &x, &y);
                if *slot != formatted {
                    *slot = formatted;
                    changed = true;
                }
            }
        }
    } else if let Some(dur_b) = dur_binding {
        if let CommandFields::FluentCall {
            root_args,
            modifiers,
            ..
        } = draft
        {
            let slot = match dur_b.mod_index {
                None => root_args.get_mut(dur_b.arg_index),
                Some(m) => modifiers
                    .get_mut(m)
                    .and_then(|entry| entry.args.get_mut(dur_b.arg_index)),
            };
            if let Some(slot) = slot {
                let unit = parse_duration_expr(slot)
                    .map(|(_, u)| u)
                    .unwrap_or(DurationUnit::Sec);
                let formatted = format_duration_expr(&val, unit);
                if *slot != formatted {
                    *slot = formatted;
                    changed = true;
                }
            }
        }
    } else if let Some(scoped_b) = scoped_binding {
        if let CommandFields::ScopedBlock { args, .. } = draft {
            while args.len() <= scoped_b.arg_index {
                args.push(String::new());
            }
            if args[scoped_b.arg_index] != val {
                args[scoped_b.arg_index] = val;
                changed = true;
            }
        }
    } else if let Some(action_b) = action_binding {
        if let CommandFields::ActionCall { args, .. } = draft
            && let Some(slot) = args.get_mut(action_b.arg_index)
            && *slot != val
        {
            *slot = val;
            changed = true;
        }
    } else if let Some(fluent_b) = fluent_binding {
        if let CommandFields::FluentCall {
            root_args,
            modifiers,
            ..
        } = draft
        {
            let slot = match fluent_b.mod_index {
                None => root_args.get_mut(fluent_b.arg_index),
                Some(m) => modifiers
                    .get_mut(m)
                    .and_then(|entry| entry.args.get_mut(fluent_b.arg_index)),
            };
            if let Some(slot) = slot
                && *slot != val
            {
                *slot = val;
                changed = true;
            }
        }
    } else if let Some(&binding) = field_binding {
        let slot = match (draft, binding) {
            (CommandFields::Comment { text }, FieldBinding::TextA) => text,
            (CommandFields::Dialogue { speaker, .. }, FieldBinding::TextA) => speaker,
            (CommandFields::Dialogue { text, .. }, FieldBinding::TextB) => text,
            (CommandFields::Dialogue { reading, .. }, FieldBinding::TextC) => reading,
            (CommandFields::Dialogue { language, .. }, FieldBinding::TextD) => language,
            (CommandFields::Dialogue { reading_summary, .. }, FieldBinding::TextE) => {
                reading_summary
            }
            (CommandFields::Background { asset, .. }, FieldBinding::TextA) => asset,
            (CommandFields::Background { transition, .. }, FieldBinding::TextB) => transition,
            (CommandFields::Background { duration, .. }, FieldBinding::TextC) => duration,
            (CommandFields::Background { frame, .. }, FieldBinding::TextD) => frame,
            (CommandFields::Character { name, .. }, FieldBinding::TextA) => name,
            (CommandFields::Character { pose, .. }, FieldBinding::TextB) => pose,
            (CommandFields::Character { slot, .. }, FieldBinding::TextC) => slot,
            (CommandFields::Character { duration, .. }, FieldBinding::TextD) => duration,
            (CommandFields::Audio { track, .. }, FieldBinding::TextA) => track,
            (CommandFields::Audio { channel, .. }, FieldBinding::TextB) => channel,
            (CommandFields::Audio { volume, .. }, FieldBinding::TextC) => volume,
            (CommandFields::Audio { duration, .. }, FieldBinding::TextD) => duration,
            (CommandFields::AudioStop { channel, .. }, FieldBinding::TextA) => channel,
            (CommandFields::AudioStop { duration, .. }, FieldBinding::TextB) => duration,
            (CommandFields::Choice { prompt }, FieldBinding::TextA) => prompt,
            (CommandFields::ChoiceOption { label, .. }, FieldBinding::TextA) => label,
            (CommandFields::ChoiceOption { enable, .. }, FieldBinding::TextB) => enable,
            (CommandFields::ChoiceOption { params, .. }, FieldBinding::TextC) => params,
            (CommandFields::If { condition, .. }, FieldBinding::TextA) => condition,
            (CommandFields::While { condition }, FieldBinding::TextA) => condition,
            (CommandFields::Wait { duration, .. }, FieldBinding::TextA) => duration,
            (CommandFields::Navigate { target, .. }, FieldBinding::TextA) => target,
            (CommandFields::Navigate { reset, .. }, FieldBinding::TextB) => reset,
            (CommandFields::Variable { name, .. }, FieldBinding::TextA) => name,
            (CommandFields::Variable { expr, .. }, FieldBinding::TextB) => expr,
            (CommandFields::Variable { type_annotation, .. }, FieldBinding::TextC) => type_annotation,
            (CommandFields::Assign { target, .. }, FieldBinding::TextA) => target,
            (CommandFields::Assign { expr, .. }, FieldBinding::TextB) => expr,
            (CommandFields::AsyncBlock { handle_name, .. }, FieldBinding::TextA) => handle_name,
            (CommandFields::AwaitTask { handle, .. }, FieldBinding::TextA) => handle,
            (CommandFields::ActionCall { callee, .. }, FieldBinding::TextA) => callee,
            (CommandFields::ActionCall { handle_name, .. }, FieldBinding::TextB) => handle_name,
            (CommandFields::FluentCall { handle_name, .. }, FieldBinding::TextA) => handle_name,
            (CommandFields::Raw { code }, FieldBinding::TextA) => code,
            _ => return,
        };
        if *slot != val {
            *slot = val;
            changed = true;
        }
        }
    }

    if !changed {
        return;
    }
    if let Some(updated) = state.draft.clone()
        && project.apply_inspector_edit_and_save(updated)
    {
        // Keep focus & cursor inside the active FeathersTextInput without rebuilding InspectorBody or PopoutBody.
        state.last_revision = project.revision;
        state.last_popout_revision = project.revision;
        if let Some(expr_text) = updated_condition_expr {
            for mut cond_preview in &mut q_cond_preview {
                cond_preview.0 = expr_text.clone();
            }
        }
        if let Ok(mut preview) = q_preview.single_mut()
            && let Some(item) = project.selected_command_item()
        {
            preview.0 = truncate_multiline(&item.raw_source, 8, 480);
        }
    }
}

fn on_field_bool_changed(
    change: On<ValueChange<bool>>,
    q_checks: Query<&FieldBinding>,
    mut q_preview: Query<&mut Text, With<InspectorSourcePreview>>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut commands: Commands,
) {
    let Ok(&binding) = q_checks.get(change.source) else {
        return;
    };
    if !matches!(
        binding,
        FieldBinding::BoolFlag | FieldBinding::BoolFlagB | FieldBinding::BoolFlagC
    ) {
        return;
    }
    if change.value {
        commands.entity(change.source).insert(Checked);
    } else {
        commands.entity(change.source).remove::<Checked>();
    }
    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    let flag = match (draft, binding) {
        (CommandFields::Background { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::Character { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::Audio { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::AudioStop { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::Wait { unscaled, .. }, FieldBinding::BoolFlag) => unscaled,
        (CommandFields::Wait { interruptible, .. }, FieldBinding::BoolFlagB) => interruptible,
        (CommandFields::Wait { awaited, .. }, FieldBinding::BoolFlagC) => awaited,
        (CommandFields::Navigate { is_call, .. }, FieldBinding::BoolFlag) => is_call,
        (CommandFields::Variable { mutable, .. }, FieldBinding::BoolFlag) => mutable,
        (CommandFields::Variable { global, .. }, FieldBinding::BoolFlagB) => global,
        (CommandFields::ActionCall { awaited, .. }, FieldBinding::BoolFlag) => awaited,
        (CommandFields::AwaitTask { is_cancel, .. }, FieldBinding::BoolFlag) => is_cancel,
        _ => return,
    };
    if *flag == change.value {
        return;
    }
    *flag = change.value;
    if let Some(updated) = state.draft.clone()
        && project.apply_inspector_edit_and_save(updated)
    {
        state.last_revision = project.revision;
        if let Ok(mut preview) = q_preview.single_mut()
            && let Some(item) = project.selected_command_item()
        {
            preview.0 = truncate_multiline(&item.raw_source, 8, 480);
        }
    }
}

fn on_add_choice_option_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.add_option_to_selected_choice();
}

fn on_add_option_dialogue_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.insert_command_inside_selected_block(NewCommandPreset::Dialogue);
}

fn on_add_option_goto_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.insert_command_inside_selected_block(NewCommandPreset::Navigate);
}

fn on_add_else_branch_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.add_else_to_selected_if();
}

fn on_project_script_press(
    mut press: On<PointerPress>,
    rows: Query<&OpenProjectScriptRow>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<InspectorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(row) = rows.get(press.event_target()) {
        project.open_script(&row.path);
        state.tab = InspectorTab::Command;
        press.propagate(false);
    }
}

fn on_quick_pick_chip_press(
    mut press: On<PointerPress>,
    chips: Query<&QuickPickChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = chips.get(press.event_target()) else {
        return;
    };
    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    let text = chip.value.clone();
    match (draft, chip.binding) {
        (CommandFields::Dialogue { speaker, .. }, FieldBinding::TextA) => *speaker = text,
        (CommandFields::Dialogue { language, .. }, FieldBinding::TextD) => *language = text,
        (CommandFields::Background { asset, .. }, FieldBinding::TextA) => *asset = text,
        (CommandFields::Background { frame, .. }, FieldBinding::ModeSelect) => *frame = text,
        (CommandFields::ChoiceOption { params, .. }, FieldBinding::TextC) => *params = text,
        (CommandFields::Character { name, .. }, FieldBinding::TextA) => *name = text,
        (CommandFields::Character { visibility, .. }, FieldBinding::ModeSelect) => {
            *visibility = text;
        }
        (CommandFields::Audio { kind, duration, looped, .. }, FieldBinding::ModeSelect) => {
            if text == "voice" {
                duration.clear();
                *looped = None;
            }
            *kind = text;
        }
        (CommandFields::Audio { track, .. }, FieldBinding::TextA) => *track = text,
        (CommandFields::Navigate { target, .. }, FieldBinding::TextA) => *target = text,
        (CommandFields::Navigate { reset, .. }, FieldBinding::TextB) => *reset = text,
        (CommandFields::Variable { expr, .. }, FieldBinding::TextB) => *expr = text,
        (CommandFields::Assign { target, .. }, FieldBinding::TextA) => *target = text,
        (CommandFields::Assign { expr, .. }, FieldBinding::TextB) => *expr = text,
        (
            CommandFields::AsyncBlock {
                is_par,
                exec_mode,
                handle_name,
            },
            FieldBinding::ModeSelect,
        ) => match text.as_str() {
            "par" => *is_par = true,
            "seq" => *is_par = false,
            "wait" => *exec_mode = AsyncExecMode::WaitHere,
            "bg" => *exec_mode = AsyncExecMode::Background,
            "handle" => {
                if handle_name.trim().is_empty() {
                    *handle_name = "task_1".to_string();
                }
                *exec_mode = AsyncExecMode::Handle;
            }
            _ => {}
        },
        (CommandFields::AwaitTask { is_cancel, .. }, FieldBinding::ModeSelect) => {
            *is_cancel = text == "cancel";
        }
        (CommandFields::AwaitTask { handle, .. }, FieldBinding::TextA) => {
            *handle = text;
        }
        _ => return,
    }
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_inspector_scroll(
    hover_map: Res<HoverMap>,
    dropdown: Res<InspectorDropdownState>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    q_dropdown_root: Query<Entity, With<InspectorDropdownRoot>>,
    mut q_dropdown_scroll: Query<
        (&ComputedNode, &mut ScrollPosition),
        (
            With<InspectorDropdownScrollArea>,
            Without<InspectorScrollArea>,
            Without<InspectorDropdownListBody>,
            Without<InspectorBody>,
        ),
    >,
    q_dropdown_body: Query<
        &ComputedNode,
        (
            With<InspectorDropdownListBody>,
            Without<InspectorDropdownScrollArea>,
            Without<InspectorScrollArea>,
            Without<InspectorBody>,
        ),
    >,
    mut scroll_areas: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (
            With<InspectorScrollArea>,
            Without<InspectorDropdownScrollArea>,
            Without<InspectorDropdownListBody>,
            Without<InspectorBody>,
        ),
    >,
    q_body: Query<
        &ComputedNode,
        (
            With<InspectorBody>,
            Without<InspectorScrollArea>,
            Without<InspectorDropdownScrollArea>,
            Without<InspectorDropdownListBody>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }

    // Prioritize scrolling the floating Inspector dropdown overlay when open and hovered.
    if dropdown.open
        && let Ok(root_ent) = q_dropdown_root.single()
    {
        let dropdown_hovered = hover_map.values().any(|map| {
            map.keys().any(|&ent| {
                ent == root_ent || parents.iter_ancestors(ent).any(|anc| anc == root_ent)
            })
        });
        if dropdown_hovered {
            if let Ok((dd_computed, mut dd_scroll)) = q_dropdown_scroll.single_mut() {
                let viewport_h =
                    (dd_computed.size().y * dd_computed.inverse_scale_factor()).max(1.0);
                let content_h = q_dropdown_body
                    .single()
                    .ok()
                    .map(|b| b.size().y * b.inverse_scale_factor())
                    .unwrap_or(0.0);
                let max_scroll = (content_h - viewport_h).max(0.0);
                let next_y = (dd_scroll.y - delta_y).clamp(0.0, max_scroll);
                if (next_y - dd_scroll.y).abs() > 0.01 {
                    dd_scroll.y = next_y;
                    redraw.write(RequestRedraw);
                }
            }
            return;
        }
    }

    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scroll_areas.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_entity
                || parents
                    .iter_ancestors(ent)
                    .any(|anc| anc == scroll_entity)
        })
    });
    if hovered {
        let viewport_h = (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 20.0)
            .max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
    }
}

fn seed_initial_text_inputs(
    mut state: ResMut<InspectorState>,
    mut q_inputs: Query<(Entity, &InitialFieldValue, &mut EditableText)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.pending_text_seed {
        return;
    }
    let mut seeded_any = false;
    for (ent, init, mut editable) in &mut q_inputs {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(init.0.clone().into()));
        editable.queue_edit(TextEdit::LineStart(false));
        commands.entity(ent).remove::<InitialFieldValue>();
        seeded_any = true;
    }
    if seeded_any {
        state.pending_text_seed = false;
        redraw.write(RequestRedraw);
    }
}

fn rebuild_inspector_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    project: Res<EditorProject>,
    mut state: ResMut<InspectorState>,
    mut q_scroll: Query<&mut ScrollPosition, With<InspectorScrollArea>>,
    q_body: Query<Entity, With<InspectorBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if workspace_tab
        .as_deref()
        .copied()
        .unwrap_or(WorkbenchWorkspaceTab::Story)
        != WorkbenchWorkspaceTab::Story
    {
        return;
    }
    if state.last_revision == project.revision
        && state.last_tab == state.tab
        && state.last_source_preview_expanded == state.source_preview_expanded
        && state.last_raw_condition_mode == state.raw_condition_mode
        && state.last_condition_popout_open == state.condition_popout_open
        && state.last_condition_draft_revision == state.condition_draft_revision
    {
        return;
    }
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    let should_reset_scroll = state.last_tab != state.tab
        || state.last_active_script != project.active_tab
        || state.last_selected_command != project.selected_command;
    if should_reset_scroll {
        state.raw_condition_mode = false;
        state.condition_popout_open = false;
        state.condition_draft = None;
        if let Ok(mut scroll_pos) = q_scroll.single_mut() {
            scroll_pos.y = 0.0;
        }
    }
    state.last_revision = project.revision;
    state.last_tab = state.tab;
    state.last_active_script = project.active_tab.clone();
    state.last_selected_command = project.selected_command;
    state.last_source_preview_expanded = state.source_preview_expanded;
    state.last_raw_condition_mode = state.raw_condition_mode;
    state.last_condition_popout_open = state.condition_popout_open;
    state.last_condition_draft_revision = state.condition_draft_revision;
    redraw.write(RequestRedraw);

    commands.entity(body_entity).despawn_children();

    match state.tab {
        InspectorTab::Command => {
            let Some(item) = project.selected_command_item() else {
                state.draft = None;
                let msg = commands
                    .spawn_scene(bsn! {
                        Text("Select a command in the left Command List to inspect and edit its parameters.")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(body_entity).add_child(msg);
                return;
            };

            state.draft = Some(item.fields.clone());
            state.pending_text_seed = true;

            let accent = command_accent(item.kind);
            let cmd_glyph = icons::command_icon(item.kind);
            let title = item.kind.label().to_string();
            let loc = format!("Line {}", item.line);

            // Command type header banner (mirrors Naninovel's Command Line header)
            let header = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(8), px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BackgroundColor({colors::PANEL_HEADER_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(8),
                        }
                        Children [
                            Node {
                                width: px(24),
                                height: px(20),
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BackgroundColor({accent.with_alpha(0.18)})
                            Children [
                                @{icons::icon(cmd_glyph, 12.5, accent)}
                            ]
                            --
                            Text({title})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(13.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(6),
                        }
                        Children [
                            Text({loc})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            --
                            @FeathersToolButton {
                                @caption: bsn! { @{icons::button_icon_colored(Icon::Play, 12.0, colors::PLAY_GREEN)} },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Play Preview from This Command (Shift+F5)")
                            on(on_play_from_selected_command)
                        ]
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(header);

            // Structured form rows
            match &item.fields {
                CommandFields::Comment { text } => {
                    spawn_text_field(&mut commands, body_entity, "Comment", FieldBinding::TextA, text);
                }
                CommandFields::Dialogue {
                    mode,
                    speaker,
                    speaker_is_ident,
                    text,
                    reading,
                    language,
                    reading_summary,
                } => {
                    spawn_dialogue_mode_chips(&mut commands, body_entity, *mode);
                    if mode.uses_speaker() {
                        if mode.is_actor_chain() {
                            spawn_text_field(
                                &mut commands,
                                body_entity,
                                "Actor Chain",
                                FieldBinding::TextA,
                                speaker,
                            );
                            if let Some(doc) = project.active_doc() {
                                let actors =
                                    script_handles_for_type(&doc.source, "Actor", Some(item.line));
                                if !actors.is_empty() {
                                    spawn_quick_pick_chips(
                                        &mut commands,
                                        body_entity,
                                        FieldBinding::TextA,
                                        &actors,
                                        speaker.trim(),
                                    );
                                }
                            }
                        } else {
                            spawn_text_field(
                                &mut commands,
                                body_entity,
                                "Speaker",
                                FieldBinding::TextA,
                                speaker,
                            );
                            spawn_dialogue_speaker_controls(
                                &mut commands,
                                body_entity,
                                speaker,
                                *speaker_is_ident,
                                &project,
                            );
                        }
                    }
                    spawn_text_field(&mut commands, body_entity, "Text", FieldBinding::TextB, text);
                    if mode.has_reading() {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Reading",
                            FieldBinding::TextC,
                            reading,
                        );
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Language",
                            FieldBinding::TextD,
                            language,
                        );
                        spawn_bound_chips(
                            &mut commands,
                            body_entity,
                            "Locale",
                            FieldBinding::TextD,
                            &[("ja", "ja"), ("zh", "zh"), ("en", "en")],
                            language.trim(),
                        );
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Summary",
                            FieldBinding::TextE,
                            reading_summary,
                        );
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
                    spawn_text_field(&mut commands, body_entity, "Asset ID", FieldBinding::TextA, asset);
                    if !asset.trim().is_empty()
                        && (!project.assets.engine_catalog.textures.is_empty()
                            || project.assets.engine_catalog.warnings.is_empty())
                        && !project.assets.has_texture_id(asset.trim())
                    {
                        spawn_inline_warning(
                            &mut commands,
                            body_entity,
                            &format!("Texture `{}` is not defined in this project.", asset.trim()),
                        );
                    }
                    let tex_query = if project.assets.has_texture_id(asset.trim()) {
                        ""
                    } else {
                        asset.trim()
                    };
                    let tex_ids: Vec<String> = project
                        .assets
                        .matching_texture_ids(tex_query, 6)
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &tex_ids,
                        asset,
                    );
                    let current_frame_mode = if frame.trim().is_empty() {
                        ""
                    } else if frame.trim() == "50, 50, 1.125, 0, 1" {
                        "50, 50, 1.125, 0, 1"
                    } else {
                        "custom"
                    };
                    spawn_mode_chips(
                        &mut commands,
                        body_entity,
                        "Framing",
                        &[
                            ("", "Fit (Full)"),
                            ("50, 50, 1.125, 0, 1", "Cover (16:9)"),
                        ],
                        current_frame_mode,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Frame",
                        FieldBinding::TextD,
                        frame,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Transition",
                        FieldBinding::TextB,
                        transition,
                    );
                    spawn_dropdown_trigger_row(
                        &mut commands,
                        body_entity,
                        "Enum",
                        transition,
                        "Pick PictureTransition...",
                        DropdownTarget::BackgroundTransition,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Duration",
                        FieldBinding::TextC,
                        duration,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlag,
                        *awaited,
                    );
                    if !extra_chain.trim().is_empty() {
                        spawn_inline_note(
                            &mut commands,
                            body_entity,
                            &format!("Preserved modifiers: {}", extra_chain.trim()),
                        );
                    }
                    if let Some(builder) = fluent_insertion_builder(&item.fields) {
                        spawn_add_fluent_property_button(&mut commands, body_entity, builder);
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
                    spawn_text_field(&mut commands, body_entity, "Character", FieldBinding::TextA, name);
                    let char_query = if project.assets.has_character_id(name.trim()) {
                        ""
                    } else {
                        name.trim()
                    };
                    let char_ids: Vec<String> = project
                        .assets
                        .matching_character_ids(char_query, 6)
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &char_ids,
                        name,
                    );
                    spawn_mode_chips(
                        &mut commands,
                        body_entity,
                        "Visibility",
                        &[("", "Keep"), ("show", "Show"), ("hide", "Hide")],
                        visibility,
                    );
                    spawn_text_field(&mut commands, body_entity, "Pose", FieldBinding::TextB, pose);
                    spawn_text_field(&mut commands, body_entity, "Position", FieldBinding::TextC, slot);
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Duration",
                        FieldBinding::TextD,
                        duration,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlag,
                        *awaited,
                    );
                    let char_entry = project
                        .assets
                        .engine_catalog
                        .characters
                        .iter()
                        .find(|c| c.id.eq_ignore_ascii_case(name.trim()));
                    let motion_placeholder = match char_entry {
                        Some(c) if !c.motions.is_empty() => {
                            format!("Pick motion ({})...", c.motions.len())
                        }
                        _ => "Add .motion(...)...".to_string(),
                    };
                    spawn_dropdown_trigger_row(
                        &mut commands,
                        body_entity,
                        "Motion",
                        "",
                        &motion_placeholder,
                        DropdownTarget::CharacterQuickMotion,
                    );
                    spawn_dropdown_trigger_row(
                        &mut commands,
                        body_entity,
                        "Play Clip",
                        "",
                        "Add .play(...) one-shot...",
                        DropdownTarget::CharacterQuickPlay,
                    );
                    if let Some(builder) = fluent_insertion_builder(&item.fields) {
                        spawn_add_fluent_property_button(&mut commands, body_entity, builder);
                    }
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
                    spawn_mode_chips(
                        &mut commands,
                        body_entity,
                        "Kind",
                        &[("bgm", "BGM"), ("sfx", "SFX"), ("voice", "Voice")],
                        kind,
                    );
                    spawn_text_field(&mut commands, body_entity, "Track ID", FieldBinding::TextA, track);
                    if !track.trim().is_empty()
                        && (!project.assets.engine_catalog.music.is_empty()
                            || !project.assets.engine_catalog.sfx.is_empty()
                            || !project.assets.engine_catalog.voices.is_empty()
                            || project.assets.engine_catalog.warnings.is_empty())
                        && !project.assets.has_audio_id(kind.trim(), track.trim())
                    {
                        spawn_inline_warning(
                            &mut commands,
                            body_entity,
                            &format!("{} `{}` is not defined in this project.", kind.trim(), track.trim()),
                        );
                    }
                    let audio_query = if project.assets.has_audio_id(kind.trim(), track.trim()) {
                        ""
                    } else {
                        track.trim()
                    };
                    let audio_ids: Vec<String> = match kind.trim() {
                        "sfx" => project.assets.matching_sfx_ids(audio_query, 6),
                        "voice" => project.assets.matching_voice_ids(audio_query, 6),
                        _ => project.assets.matching_music_ids(audio_query, 6),
                    }
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &audio_ids,
                        track,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Channel",
                        FieldBinding::TextB,
                        channel,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Volume",
                        FieldBinding::TextC,
                        volume,
                    );
                    if kind != "voice" {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Fade Time",
                            FieldBinding::TextD,
                            duration,
                        );
                        spawn_audio_looped_chips(&mut commands, body_entity, *looped);
                    }
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlag,
                        *awaited,
                    );
                    if let Some(builder) = fluent_insertion_builder(&item.fields) {
                        spawn_add_fluent_property_button(&mut commands, body_entity, builder);
                    }
                }
                CommandFields::AudioStop {
                    action,
                    channel,
                    duration,
                    awaited,
                } => {
                    spawn_audio_stop_action_chips(&mut commands, body_entity, *action);
                    if action.uses_channel() {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Channel",
                            FieldBinding::TextA,
                            channel,
                        );
                    }
                    if action.supports_fade_and_await() {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Fade Time",
                            FieldBinding::TextB,
                            duration,
                        );
                        spawn_bool_field(
                            &mut commands,
                            body_entity,
                            "Await (.await())",
                            FieldBinding::BoolFlag,
                            *awaited,
                        );
                    }
                }
                CommandFields::Choice { prompt } => {
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Prompt",
                        FieldBinding::TextA,
                        prompt,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::Plus, 13.5)} },
                                    @variant: ButtonVariant::Primary,
                                }
                                Tooltip("Add Choice Option")
                                on(on_add_choice_option_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::ChoiceOption {
                    label,
                    enable,
                    params,
                } => {
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Summary",
                        FieldBinding::TextA,
                        label,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Enable When",
                        FieldBinding::TextB,
                        enable,
                    );
                    let param_req = project.detect_choice_param_requirement();
                    let param_label = param_req
                        .as_ref()
                        .map(|r| format!("{} ({})", r.name, r.type_name))
                        .unwrap_or_else(|| "UI Params".to_string());
                    if let Some(req) = &param_req {
                        if params.trim().is_empty() {
                            spawn_inline_warning(
                                &mut commands,
                                body_entity,
                                &format!(
                                    "Missing `.params(...)` — `{}` requires `{}: {}`.",
                                    req.ui_path, req.name, req.type_name
                                ),
                            );
                        } else {
                            spawn_inline_note(
                                &mut commands,
                                body_entity,
                                &format!("Choice UI `{}` expects `{}: {}`.", req.ui_path, req.name, req.type_name),
                            );
                        }
                        if req.type_name == "Bool" {
                            spawn_bound_chips(
                                &mut commands,
                                body_entity,
                                &param_label,
                                FieldBinding::TextC,
                                &[("", "Unset"), ("true", "True"), ("false", "False")],
                                params.trim(),
                            );
                        }
                    }
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        &param_label,
                        FieldBinding::TextC,
                        params,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::Plus, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Sibling Option")
                                on(on_add_choice_option_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Option")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Option")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::If {
                    condition,
                    has_else,
                    ..
                } => {
                    let cond_tree = active_condition_tree(&state, &project, condition);
                    spawn_condition_editor_into(
                        &mut commands,
                        body_entity,
                        condition,
                        &cond_tree,
                        state.raw_condition_mode,
                        false,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Branch")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Branch")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    if !*has_else {
                        let else_btn = commands
                            .spawn_scene(bsn! {
                                @FeathersButton {
                                    @caption: bsn! { @caption("+ Add Else Branch") },
                                    @variant: ButtonVariant::Primary,
                                }
                                Tooltip("Add Else Branch")
                                on(on_add_else_branch_clicked)
                            })
                            .id();
                        commands.entity(action_row).add_child(else_btn);
                    }
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::Else => {
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Else")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Else")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::While { condition } => {
                    let cond_tree = active_condition_tree(&state, &project, condition);
                    spawn_condition_editor_into(
                        &mut commands,
                        body_entity,
                        condition,
                        &cond_tree,
                        state.raw_condition_mode,
                        false,
                    );
                    let action_row = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                                padding: UiRect::left(px(100)),
                            }
                            Children [
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::MessageSquare, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Dialogue Inside Loop")
                                on(on_add_option_dialogue_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @{icons::button_icon(Icon::ArrowRight, 13.0)} },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Add Goto Inside Loop")
                                on(on_add_option_goto_clicked)
                            ]
                        })
                        .id();
                    commands.entity(body_entity).add_child(action_row);
                }
                CommandFields::Wait {
                    duration,
                    unscaled,
                    interruptible,
                    awaited,
                } => {
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Duration",
                        FieldBinding::TextA,
                        duration,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Unscaled (.unscaled())",
                        FieldBinding::BoolFlag,
                        *unscaled,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Interruptible (.interruptible())",
                        FieldBinding::BoolFlagB,
                        *interruptible,
                    );
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Await (.await())",
                        FieldBinding::BoolFlagC,
                        *awaited,
                    );
                }
                CommandFields::Navigate {
                    is_call,
                    target,
                    reset,
                } => {
                    spawn_bool_field(
                        &mut commands,
                        body_entity,
                        "Call (Gosub)",
                        FieldBinding::BoolFlag,
                        *is_call,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Target Path",
                        FieldBinding::TextA,
                        target,
                    );
                    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                    let story_scripts: Vec<String> = project
                        .documents
                        .keys()
                        .filter(|p| !project.is_ui_script(p))
                        .map(|p| EditorProject::format_relative_script_target(active_script, p))
                        .collect();
                    spawn_quick_pick_chips(
                        &mut commands,
                        body_entity,
                        FieldBinding::TextA,
                        &story_scripts,
                        target,
                    );
                    spawn_text_field(
                        &mut commands,
                        body_entity,
                        "Options",
                        FieldBinding::TextB,
                        reset,
                    );
                    if !*is_call {
                        spawn_bound_chips(
                            &mut commands,
                            body_entity,
                            "Presets",
                            FieldBinding::TextB,
                            &[
                                ("", "Default"),
                                (".{ reset: .session }", "reset: .session"),
                                (".{ reset: .presentation }", "reset: .presentation"),
                                (".{ preload: false }", "preload: false"),
                                (".{ reset: .session, preload: false }", "session + no preload"),
                            ],
                            reset.trim(),
                        );
                    }
                }
                CommandFields::Variable {
                    global,
                    mutable,
                    name,
                    type_annotation,
                    expr,
                } => {
                    if expr.contains('\n') {
                        spawn_multiline_readonly_notice(
                            &mut commands,
                            body_entity,
                            "Multi-line block expression — edit in the Script tab.",
                        );
                    } else {
                        spawn_bool_field(
                            &mut commands,
                            body_entity,
                            "Global (global)",
                            FieldBinding::BoolFlagB,
                            *global,
                        );
                        spawn_bool_field(
                            &mut commands,
                            body_entity,
                            "Mutable (var)",
                            FieldBinding::BoolFlag,
                            *mutable,
                        );
                        spawn_text_field(&mut commands, body_entity, "Identifier", FieldBinding::TextA, name);
                        if !type_annotation.trim().is_empty() {
                            spawn_text_field(
                                &mut commands,
                                body_entity,
                                "Type",
                                FieldBinding::TextC,
                                type_annotation,
                            );
                        }
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Expression",
                            FieldBinding::TextB,
                            expr,
                        );
                        if expr.trim().starts_with('@') {
                            let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                            let module_targets: Vec<String> = project
                                .documents
                                .keys()
                                .filter(|p| !project.is_ui_script(p) && p.as_str() != active_script)
                                .map(|p| EditorProject::format_relative_script_target(active_script, p))
                                .collect();
                            spawn_quick_pick_chips(
                                &mut commands,
                                body_entity,
                                FieldBinding::TextB,
                                &module_targets,
                                expr.trim(),
                            );
                        } else {
                            spawn_bound_chips(
                                &mut commands,
                                body_entity,
                                "Value",
                                FieldBinding::TextB,
                                &[
                                    ("false", "false"),
                                    ("true", "true"),
                                    ("0", "0"),
                                    ("\"\"", "\"\""),
                                    (
                                        "profile.read<Bool>(\"cleared\") ?: false",
                                        "Profile Flag",
                                    ),
                                ],
                                expr.trim(),
                            );
                        }
                    }
                }
                CommandFields::Assign { target, expr } => {
                    if expr.contains('\n') {
                        spawn_multiline_readonly_notice(
                            &mut commands,
                            body_entity,
                            "Multi-line assignment — edit in the Script tab.",
                        );
                    } else {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Target",
                            FieldBinding::TextA,
                            target,
                        );
                        let assignable_vars: Vec<String> = collect_script_variables(&project)
                            .into_iter()
                            .filter(|(_, detail)| {
                                detail.contains("var")
                                    || detail.contains("global")
                                    || detail == "assigned"
                            })
                            .map(|(n, _)| n)
                            .collect();
                        if !assignable_vars.is_empty() {
                            spawn_quick_pick_chips(
                                &mut commands,
                                body_entity,
                                FieldBinding::TextA,
                                &assignable_vars,
                                target.trim(),
                            );
                        }
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "Value",
                            FieldBinding::TextB,
                            expr,
                        );
                        spawn_bound_chips(
                            &mut commands,
                            body_entity,
                            "Quick",
                            FieldBinding::TextB,
                            &[("true", "true"), ("false", "false"), ("1", "1"), ("0", "0")],
                            expr.trim(),
                        );
                    }
                }
                CommandFields::AsyncBlock {
                    is_par,
                    exec_mode,
                    handle_name,
                } => {
                    spawn_async_block_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        *is_par,
                        *exec_mode,
                        handle_name,
                    );
                }
                CommandFields::ScopedBlock { callee, args } => {
                    spawn_scoped_block_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        callee,
                        args,
                    );
                }
                CommandFields::AwaitTask { handle, is_cancel } => {
                    spawn_await_task_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        handle,
                        *is_cancel,
                    );
                }
                CommandFields::ActionCall {
                    callee,
                    args,
                    awaited,
                    handle_name,
                } => {
                    spawn_action_call_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        callee,
                        args,
                        *awaited,
                        handle_name,
                    );
                }
                CommandFields::FluentCall {
                    root_callee,
                    receiver_is_var,
                    builder_type,
                    root_args,
                    modifiers,
                    handle_name,
                } => {
                    spawn_fluent_call_inspector(
                        &mut commands,
                        body_entity,
                        &project,
                        item.id,
                        root_callee,
                        *receiver_is_var,
                        builder_type,
                        root_args,
                        modifiers,
                        handle_name,
                    );
                }
                CommandFields::Raw { code } => {
                    if code.contains('\n') {
                        spawn_multiline_readonly_notice(
                            &mut commands,
                            body_entity,
                            "Multi-line HKS block — edit its nested statements below or open in the Script tab.",
                        );
                    } else {
                        spawn_text_field(
                            &mut commands,
                            body_entity,
                            "HKS Source",
                            FieldBinding::TextA,
                            code,
                        );
                    }
                }
            }

            // Collapsible Raw HKS preview drawer (collapsed by default so normal visual authoring
            // stays clean without raw script clutter, while remaining one click away).
            let raw_preview = truncate_multiline(&item.raw_source, 8, 480);
            let preview_expanded = state.source_preview_expanded;
            let preview_chevron = if preview_expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let preview_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(4),
                        padding: UiRect::axes(px(8), px(5)),
                        margin: UiRect::top(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({colors::GRAPH_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                        }
                        ToggleSourcePreviewBtn
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_source_preview)
                        Children [
                            @{icons::icon(preview_chevron, 11.5, colors::TEXT_MUTED)}
                            --
                            Text("Source Preview")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                        --
                        Text({raw_preview})
                        Node {
                            display: {if preview_expanded { Display::Flex } else { Display::None }},
                        }
                        InspectorSourcePreview
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::AnyCharacter }
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(preview_box);

            // Active script Mutations & Navigation context summary (mirrors Naninovel Script Inspector)
            spawn_script_context_summary(&mut commands, body_entity, &project);
        }
        InspectorTab::Project => {
            spawn_project_overview(&mut commands, body_entity, &project);
        }
    }
}

fn infer_autocomplete_context(label: &str) -> Option<AutocompleteContext> {
    match label {
        "Text" | "Prompt" | "Summary" => Some(AutocompleteContext::RichText),
        "Speaker" => Some(AutocompleteContext::Speaker),
        "Asset ID" => Some(AutocompleteContext::Background),
        "Character" => Some(AutocompleteContext::Character),
        "Track ID" => Some(AutocompleteContext::Audio),
        "Target Path" => Some(AutocompleteContext::ScriptTarget),
        "Condition" | "Expression" | "Value" | "Target" | "HKS Source" | "Enable When" => {
            Some(AutocompleteContext::HksCode)
        }
        _ => None,
    }
}

fn spawn_text_field(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    binding: FieldBinding,
    initial: &str,
) {
    let label_str = label.to_string();
    let init_val = initial.to_string();
    let ac_ctx = infer_autocomplete_context(label);
    let assigned = !initial.trim().is_empty();
    let label_color = if assigned {
        colors::TEXT_PRIMARY
    } else {
        colors::FIELD_UNASSIGNED_TEXT
    };
    let box_border = if assigned {
        colors::FIELD_ASSIGNED_BORDER
    } else {
        colors::FIELD_UNASSIGNED_BORDER
    };
    let input_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            binding
            InitialFieldValue({init_val})
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            on(on_field_text_changed)
        })
        .id();
    if let Some(ctx) = ac_ctx {
        commands.entity(input_entity).insert(ctx);
    }
    let container_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(25),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BorderColor::all(box_border)
        })
        .id();
    commands.entity(container_entity).add_child(input_entity);

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({label_color})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(container_entity);
    commands.entity(parent).add_child(row);
}

fn spawn_quick_pick_chips(
    commands: &mut Commands,
    parent: Entity,
    binding: FieldBinding,
    candidates: &[String],
    current: &str,
) {
    if candidates.is_empty() {
        return;
    }
    let container = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
                padding: UiRect::left(px(100)),
            }
        })
        .id();
    for item in candidates.iter().take(6) {
        let active = item == current;
        let label = item
            .rsplit('/')
            .next()
            .unwrap_or(item)
            .to_string();
        let val = item.clone();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickPickChip {
                    binding: {binding},
                    value: {val},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_pick_chip_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                ]
            })
            .id();
        commands.entity(container).add_child(chip);
    }
    commands.entity(parent).add_child(container);
}

fn spawn_script_context_summary(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
) {
    let Some(active_path) = project.active_tab.as_deref() else {
        return;
    };
    let Some(doc) = project.documents.get(active_path) else {
        return;
    };
    let mutations: Vec<String> = doc
        .commands
        .iter()
        .filter_map(|c| match &c.fields {
            CommandFields::Variable { name, expr, .. } if !name.is_empty() => {
                let short_expr = truncate_single_line(expr, 28);
                Some(format!("{name} = {short_expr}"))
            }
            CommandFields::Assign { target, expr } if !target.is_empty() => {
                let short_expr = truncate_single_line(expr, 28);
                Some(format!("{target} = {short_expr}"))
            }
            _ => None,
        })
        .take(5)
        .collect();
    let incoming: Vec<String> = project
        .graph
        .nodes
        .iter()
        .flat_map(|n| n.outgoing_ports.iter())
        .filter(|p| p.target_script == active_path)
        .map(|p| p.source_script.clone())
        .take(5)
        .collect();
    let outgoing: Vec<String> = project
        .graph
        .nodes
        .iter()
        .flat_map(|n| n.outgoing_ports.iter())
        .filter(|p| p.source_script == active_path)
        .map(|p| {
            if p.is_call {
                format!("call {}", p.target_label)
            } else {
                format!("goto {}", p.target_label)
            }
        })
        .take(5)
        .collect();

    if mutations.is_empty() && incoming.is_empty() && outgoing.is_empty() {
        return;
    }

    let mut lines = Vec::new();
    if !mutations.is_empty() {
        lines.push(format!("Mutations:\n  {}", mutations.join("\n  ")));
    }
    if !incoming.is_empty() {
        lines.push(format!("From: {}", incoming.join(", ")));
    }
    if !outgoing.is_empty() {
        lines.push(format!("To: {}", outgoing.join(", ")));
    }
    let summary_text = lines.join("\n");

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(8)),
                margin: UiRect::top(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("Script Navigation & Mutations")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Text({summary_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout { linebreak: LineBreak::AnyCharacter }
            ]
        })
        .id();
    commands.entity(parent).add_child(card);
}

fn spawn_multiline_readonly_notice(commands: &mut Commands, parent: Entity, msg: &str) {
    let note = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                padding: UiRect::all(px(8)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({msg.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(note);
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let first = s.lines().next().unwrap_or("").trim();
    let has_more_lines = s.contains('\n');
    let mut chars = first.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() || has_more_lines {
        format!("{prefix}...")
    } else {
        prefix
    }
}

fn truncate_multiline(s: &str, max_lines: usize, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (i, line) in s.lines().enumerate() {
        if i >= max_lines {
            truncated = true;
            break;
        }
        if i > 0 {
            out.push('\n');
        }
        for ch in line.chars() {
            if out.chars().count() >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
        }
        if truncated {
            break;
        }
    }
    if truncated {
        out.push_str("\n...");
    }
    out
}

fn spawn_mode_chips(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    options: &[(&str, &str)],
    current: &str,
) {
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
            ]
        })
        .id();
    let chips = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
            }
        })
        .id();
    for &(val, display_lbl) in options {
        let active = val == current;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickPickChip {
                    binding: FieldBinding::ModeSelect,
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_pick_chip_press)
                Children [
                    Text({display_lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(chips).add_child(chip);
    }
    commands.entity(row).add_child(chips);
    commands.entity(parent).add_child(row);
}

fn spawn_bound_chips(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    binding: FieldBinding,
    options: &[(&str, &str)],
    current: &str,
) {
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let chips = commands
        .spawn(Node {
            flex_grow: 1.0,
            min_width: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();
    for &(val, display_lbl) in options {
        let active = current == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                QuickPickChip {
                    binding: {binding},
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_quick_pick_chip_press)
                Children [
                    Text({display_lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(chips).add_child(chip);
    }
    commands.entity(row).add_child(chips);
    commands.entity(parent).add_child(row);
}

fn spawn_inline_warning(commands: &mut Commands, parent: Entity, message: &str) {
    let text = message.to_string();
    let banner = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::srgba(0.45, 0.24, 0.08, 0.35)})
            BorderColor::all(colors::PAUSE_AMBER.with_alpha(0.65))
            Children [
                Text({text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::PAUSE_AMBER})
            ]
        })
        .id();
    commands.entity(parent).add_child(banner);
}

fn spawn_inline_note(commands: &mut Commands, parent: Entity, message: &str) {
    let text = message.to_string();
    let note = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                padding: UiRect::axes(px(8), px(4)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            Children [
                Text({text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(note);
}

fn spawn_bool_field(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    binding: FieldBinding,
    checked: bool,
) {
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::vertical(px(2)),
            }
            Children [
                @FeathersCheckbox {
                    @caption: bsn! { @caption({label_str}) },
                }
                binding
                on(on_field_bool_changed)
            ]
        })
        .id();
    // Apply initial `Checked` state on the checkbox child, and immediately hide the
    // checkmark child when unchecked so it never flashes visible for 1 frame before
    // `bevy_feathers`'s `PreUpdate` checkbox style system runs.
    commands.queue(move |world: &mut World| {
        let checkbox_ent = world
            .get::<Children>(row)
            .and_then(|children| children.first().copied());
        if let Some(ent) = checkbox_ent {
            if checked {
                world.entity_mut(ent).insert(Checked);
            } else {
                let mark_ent = world
                    .get::<Children>(ent)
                    .and_then(|children| children.first().copied())
                    .and_then(|outline| {
                        world
                            .get::<Children>(outline)
                            .and_then(|children| children.first().copied())
                    });
                if let Some(mark) = mark_ent {
                    world.entity_mut(mark).insert(Visibility::Hidden);
                }
            }
        }
    });
    commands.entity(parent).add_child(row);
}

#[derive(Component, Clone, Copy, Default)]
struct ProjectCanvasSizePresetBtn(u32, u32);

#[derive(Component, Clone, Default)]
struct ProjectStartupScriptBtn(String);

fn on_project_canvas_size_press(
    mut press: On<PointerPress>,
    q: Query<&ProjectCanvasSizePresetBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(preset) = q.get(press.event_target()) {
        if let Err(err) = project.update_project_canvas_size(preset.0, preset.1) {
            project.log_error(err);
        }
        press.propagate(false);
    }
}

fn on_project_startup_script_press(
    mut press: On<PointerPress>,
    q: Query<&ProjectStartupScriptBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q.get(press.event_target()) {
        if let Err(err) = project.update_project_startup_script(&btn.0) {
            project.log_error(err);
        }
        press.propagate(false);
    }
}

fn on_open_full_project_settings_press(
    mut press: On<PointerPress>,
    mut open_settings: MessageWriter<OpenProjectSettingsRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    open_settings.write(OpenProjectSettingsRequest);
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn spawn_project_overview(commands: &mut Commands, parent: Entity, project: &EditorProject) {
    let mut header_info = format!(
        "Workspace: {}\nAssets: {}\nResolution: {}×{}  |  Startup: {}\nScripts: {}  |  Textures: {}  |  Audio: {}",
        project.workspace_root.display(),
        project.root.display(),
        project.canvas_size.0,
        project.canvas_size.1,
        project.startup_script,
        project.documents.len(),
        project.assets.textures.len(),
        project.assets.audio.len(),
    );
    if let Some(icon) = &project.settings_icon {
        header_info.push_str(&format!("\nIcon: {icon}"));
    }
    if !project.metadata.author.is_empty() {
        header_info.push_str(&format!("\nAuthor: {}", project.metadata.author));
    }
    if !project.metadata.description.is_empty() {
        header_info.push_str(&format!("\nDescription: {}", project.metadata.description));
    }
    let summary = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_width: px(0),
                padding: UiRect::all(px(8)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({header_info})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                TextLayout { linebreak: LineBreak::AnyCharacter }
            ]
        })
        .id();
    commands.entity(parent).add_child(summary);

    // Interactive Project Settings (Canvas Size & Startup Script)
    let settings_card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(8)),
                row_gap: px(7),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("Project Settings")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();

    let res_label = commands
        .spawn_scene(bsn! {
            Text("Canvas Resolution")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(settings_card).add_child(res_label);

    let res_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            column_gap: px(4),
            ..default()
        })
        .id();
    for (w, h, lbl) in [
        (1280u32, 720u32, "1280×720"),
        (1920u32, 1080u32, "1920×1080"),
        (1600u32, 900u32, "1600×900"),
    ] {
        let active = project.canvas_size == (w, h);
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    height: px(24),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ProjectCanvasSizePresetBtn(w, h)
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_canvas_size_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(res_row).add_child(pill);
    }
    commands.entity(settings_card).add_child(res_row);

    let startup_label = commands
        .spawn_scene(bsn! {
            Text("Startup Script")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::TEXT_MUTED})
        })
        .id();
    commands.entity(settings_card).add_child(startup_label);

    let startup_row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();
    for (path, doc) in &project.documents {
        if doc.is_ui_script || path.contains('/') {
            continue;
        }
        let active = project.startup_script == *path;
        let lbl = path.clone();
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ProjectStartupScriptBtn({path.clone()})
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_startup_script_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(startup_row).add_child(pill);
    }
    commands.entity(settings_card).add_child(startup_row);

    let full_settings_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(6)),
                margin: UiRect::top(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::TAB_ACTIVE_BG})
            BorderColor::all(colors::TAB_ACTIVE_BORDER)
            OpenFullProjectSettingsBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_open_full_project_settings_press)
            Children [
                @{icons::icon(Icon::Settings, 12.5, colors::TEXT_PRIMARY)}
                --
                Text("Edit Full Project Settings...")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(settings_card).add_child(full_settings_btn);
    commands.entity(parent).add_child(settings_card);

    // Diagnostics section
    let diag_title = format!("Diagnostics ({})", project.diagnostics.len());
    let diag_hdr = commands
        .spawn_scene(bsn! {
            Text({diag_title})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(12.0),
            }
            TextColor({if project.diagnostics.is_empty() { colors::PLAY_GREEN } else { colors::ERROR_RED }})
        })
        .id();
    commands.entity(parent).add_child(diag_hdr);

    for diag in project.diagnostics.iter().take(12) {
        let msg = format!("{}: {}", diag.display_location(), diag.message);
        let diag_path = diag.path.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::FlexStart,
                    column_gap: px(6),
                    padding: UiRect::all(px(6)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({Color::srgba(0.45, 0.14, 0.14, 0.35)})
                OpenProjectScriptRow { path: {diag_path} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_script_press)
                Children [
                    @{icons::icon(Icon::CircleAlert, 12.5, colors::ERROR_RED)}
                    --
                    Text({msg})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::ERROR_RED})
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
    }

    // Project scripts browser (filtered by search query and capped so 600-script projects stay instant)
    const MAX_PROJECT_SCRIPTS_SHOWN: usize = 80;
    let query = project.search_query.trim().to_ascii_lowercase();
    let matching: Vec<(&String, &crate::model::ScriptDocument)> = project
        .documents
        .iter()
        .filter(|(p, _)| query.is_empty() || p.to_ascii_lowercase().contains(&query))
        .collect();
    let total_matching = matching.len();
    let scripts_hdr = commands
        .spawn_scene(bsn! {
            Text({if query.is_empty() {
                format!("Project Scripts ({total_matching})")
            } else {
                format!("Project Scripts ({total_matching} matching)")
            }})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(12.0),
            }
            TextColor({colors::TEXT_PRIMARY})
        })
        .id();
    commands.entity(parent).add_child(scripts_hdr);

    for (path, doc) in matching.iter().take(MAX_PROJECT_SCRIPTS_SHOWN) {
        let active = project.active_tab.as_deref() == Some(path.as_str());
        let label = if doc.dirty {
            format!("{path} *")
        } else {
            (*path).clone()
        };
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                OpenProjectScriptRow { path: {(*path).clone()} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_project_script_press)
                Children [
                    @{icons::icon(
                        if project.is_ui_script(path) { Icon::LayoutPanelTop } else { Icon::FileText },
                        12.0,
                        if active { colors::GRAPH_NODE_SELECTED_BORDER } else { colors::TEXT_MUTED },
                    )}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
            })
            .id();
        commands.entity(parent).add_child(row);
    }

    if total_matching > MAX_PROJECT_SCRIPTS_SHOWN {
        let extra = total_matching - MAX_PROJECT_SCRIPTS_SHOWN;
        let more_note = commands
            .spawn_scene(bsn! {
                Text({format!("+{extra} more scripts — use the top Search bar to filter")})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(parent).add_child(more_note);
    }
}

fn spawn_dialogue_speaker_controls(
    commands: &mut Commands,
    parent: Entity,
    speaker: &str,
    speaker_is_ident: bool,
    project: &EditorProject,
) {
    let mode_lbl = if speaker_is_ident {
        "Mode: Identifier (actor: ...)"
    } else {
        "Mode: String (\"Speaker\": ...)"
    };
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                padding: UiRect::left(px(100)),
            }
        })
        .id();
    let mode_btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({if speaker_is_ident { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
            BorderColor::all(if speaker_is_ident { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
            ToggleDialogueSpeakerModeBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_toggle_dialogue_speaker_mode)
            Children [
                Text({mode_lbl.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(row).add_child(mode_btn);

    if !project.assets.engine_catalog.characters.is_empty() {
        let pick_lbl = if speaker.trim().is_empty() {
            "Characters...".to_string()
        } else {
            format!("Pick ({})", speaker.trim())
        };
        let char_btn = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                DropdownTrigger {
                    target: DropdownTarget::DialogueSpeaker,
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_trigger_press)
                Children [
                    Text({pick_lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                    --
                    @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(char_btn);
    }
    commands.entity(parent).add_child(row);
}

fn on_toggle_dialogue_speaker_mode(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Some(CommandFields::Dialogue {
        speaker_is_ident, ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    *speaker_is_ident = !*speaker_is_ident;
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn spawn_dropdown_trigger_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    current_value: &str,
    placeholder: &str,
    target: DropdownTarget,
) {
    let display = if current_value.trim().is_empty() {
        placeholder.to_string()
    } else {
        current_value.trim().to_string()
    };
    let label_str = label.to_string();
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label_str})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let btn = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger { target: {target} }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                Text({display})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({if current_value.trim().is_empty() { colors::TEXT_MUTED } else { colors::TEXT_PRIMARY }})
                Pickable::IGNORE
                --
                @{icons::icon(Icon::ChevronDown, 12.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(row).add_child(btn);
    commands.entity(parent).add_child(row);
}

fn default_action_arg_expr(type_hint: &str) -> String {
    match type_hint {
        "Bool" => "false".to_string(),
        "Int" => "0".to_string(),
        "Float" => "1.0".to_string(),
        "Duration" => "0.5s".to_string(),
        "String" => "\"\"".to_string(),
        "Module" => "@startup".to_string(),
        _ => "\"\"".to_string(),
    }
}

fn on_toggle_source_preview(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.source_preview_expanded = !state.source_preview_expanded;
    press.propagate(false);
}

fn on_split_deferred_await_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    project.split_selected_command_to_deferred_await();
    press.propagate(false);
}

fn on_jump_to_command_press(
    mut press: On<PointerPress>,
    q_btns: Query<&JumpToCommandBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.select_command(Some(btn.cmd_id));
        project.pending_scroll_to_command = Some(btn.cmd_id);
        press.propagate(false);
    }
}

fn on_jump_to_script_line_press(
    mut press: On<PointerPress>,
    q_btns: Query<&JumpToScriptLineBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.focus_playing(&btn.path, Some(btn.line));
        press.propagate(false);
    }
}

fn on_add_action_arg_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(CommandFields::ActionCall { args, .. }) = state.draft.as_mut() {
        args.push("\"\"".to_string());
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_remove_action_arg_press(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveActionArgBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ActionCall { args, .. }) = state.draft.as_mut()
        && btn.0 < args.len()
    {
        args.remove(btn.0);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_async_block_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    cmd_id: usize,
    is_parallel: bool,
    mode: AsyncExecMode,
    handle_name: &str,
) {
    // 1. Block kind switcher: Parallel (par) vs Sequence (seq)
    let kind_choices: &[(&str, &str)] = &[("par", "Parallel (par)"), ("seq", "Sequence (seq)")];
    let current_kind = if is_parallel { "par" } else { "seq" };
    spawn_mode_chips(
        commands,
        parent,
        "Group Type",
        kind_choices,
        current_kind,
    );

    // 2. Execution / Await timing mode
    let mode_choices: &[(&str, &str)] = &[
        ("wait", "Wait Here"),
        ("bg", "Background"),
        ("handle", "Wait Later"),
    ];
    let current_mode = match mode {
        AsyncExecMode::WaitHere => "wait",
        AsyncExecMode::Background => "bg",
        AsyncExecMode::Handle => "handle",
    };
    spawn_mode_chips(
        commands,
        parent,
        "Timing",
        mode_choices,
        current_mode,
    );

    if mode == AsyncExecMode::Handle {
        spawn_text_field(
            commands,
            parent,
            "Task Handle",
            FieldBinding::TextA,
            handle_name,
        );
        // Show paired await jump button if found
        if let Some(doc) = project.active_doc() {
            let analysis = &doc.task_analysis;
            if let Some(info) = analysis.info_for_cmd(cmd_id)
                && let Some(&consumer_cmd) = info.consumer_cmd_indices.first()
            {
                let consumer_line = info.consumer_lines.first().copied().unwrap_or(0);
                let btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                            column_gap: px(6),
                            padding: UiRect::axes(px(8), px(5)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::CMD_AWAIT.with_alpha(0.6))
                        JumpToCommandBtn { cmd_id: {consumer_cmd} }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_jump_to_command_press)
                        Children [
                            @{icons::icon(Icon::CornerDownRight, 12.0, colors::CMD_AWAIT)}
                            --
                            Text({format!("Jump to Await ({} · L{})", info.tag, consumer_line)})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(parent).add_child(btn);
            }
        }
    } else {
        // One-click Split Deferred Await button
        let split_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                SplitDeferredAwaitBtn
                Tooltip("Split to Deferred Await")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_split_deferred_await_press)
                Children [
                    @{icons::icon(Icon::Hourglass, 12.0, colors::CMD_AWAIT)}
                    --
                    Text("Split Deferred Await (Wait Later)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(split_btn);
    }

    // Expanded quick add-inside-block buttons (staging, pictures, audio, wait, nested par/seq, action)
    spawn_add_inside_block_buttons(commands, parent, "Add Inside Group");
}

fn spawn_add_inside_block_buttons(commands: &mut Commands, parent: Entity, title: &str) {
    let section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(5),
                padding: UiRect::all(px(6)),
                margin: UiRect::top(px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({title.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();

    let grid = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();

    let presets: &[(Icon, &str, NewCommandPreset)] = &[
        (Icon::Image, "BG", NewCommandPreset::Background),
        (Icon::User, "Char", NewCommandPreset::Character),
        (Icon::Layers, "Picture", NewCommandPreset::Picture),
        (Icon::Square, "Curtain", NewCommandPreset::Curtain),
        (Icon::Crosshair, "Camera", NewCommandPreset::Camera),
        (Icon::Music, "BGM", NewCommandPreset::Audio),
        (Icon::Music, "SFX", NewCommandPreset::Sfx),
        (Icon::Music, "Voice", NewCommandPreset::Voice),
        (Icon::Clock, "Wait", NewCommandPreset::Wait),
        (Icon::Layers, "Par", NewCommandPreset::Parallel),
        (Icon::List, "Seq", NewCommandPreset::Sequence),
        (Icon::Sparkles, "Action", NewCommandPreset::ActionCall),
    ];
    for &(glyph, lbl, preset) in presets {
        let accent = command_accent(preset.command_kind());
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(6), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                AddInsideBlockBtn(preset)
                Tooltip({preset.label()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_add_inside_block_press)
                Children [
                    @{icons::icon(glyph, 11.0, accent)}
                    --
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(grid).add_child(chip);
    }
    commands.entity(section).add_child(grid);
    commands.entity(parent).add_child(section);
}

fn on_add_inside_block_press(
    mut press: On<PointerPress>,
    q_btns: Query<&AddInsideBlockBtn>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btns.get(press.event_target()) {
        project.insert_command_inside_selected_block(btn.0);
        press.propagate(false);
    }
}

fn spawn_await_task_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    cmd_id: usize,
    handle: &str,
    is_cancel: bool,
) {
    let mode_choices: &[(&str, &str)] = &[("await", "Await Completion"), ("cancel", "Cancel Task")];
    spawn_mode_chips(
        commands,
        parent,
        "Action",
        mode_choices,
        if is_cancel { "cancel" } else { "await" },
    );

    spawn_dropdown_trigger_row(
        commands,
        parent,
        "Target Task",
        handle,
        "Select started task...",
        DropdownTarget::AwaitTaskTarget,
    );
    spawn_text_field(commands, parent, "Handle Name", FieldBinding::TextA, handle);

    if let Some(doc) = project.active_doc() {
        let analysis = &doc.task_analysis;
        if analysis.unresolved_awaits.contains(&cmd_id) {
            spawn_multiline_readonly_notice(
                commands,
                parent,
                "No task producer found for this handle in the current script.",
            );
        } else if let Some(info) = analysis.info_for_cmd(cmd_id) {
            if analysis.invalid_order_awaits.contains(&cmd_id) {
                spawn_multiline_readonly_notice(
                    commands,
                    parent,
                    "Warning: this await appears BEFORE its task starts! Drag it below the producer.",
                );
            }
            let btn = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        column_gap: px(6),
                        padding: UiRect::axes(px(8), px(5)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::CMD_AWAIT.with_alpha(0.6))
                    JumpToCommandBtn { cmd_id: {info.producer_cmd_idx} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_jump_to_command_press)
                    Children [
                        @{icons::icon(Icon::ArrowUp, 12.0, colors::CMD_AWAIT)}
                        --
                        Text({format!("Jump to Task Start ({} · L{})", info.tag, info.producer_line)})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(parent).add_child(btn);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_action_call_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    _cmd_id: usize,
    callee: &str,
    args: &[String],
    awaited: bool,
    handle_name: &str,
) {
    let catalog = collect_project_functions(project, project.active_tab.as_deref());
    let matched_sig = catalog.iter().find(|s| s.call_name == callee.trim());

    spawn_dropdown_trigger_row(
        commands,
        parent,
        "Function",
        callee,
        "Pick function...",
        DropdownTarget::ActionCallee,
    );
    spawn_text_field(commands, parent, "Callee", FieldBinding::TextA, callee);

    // Quick-switch chips for printer.*, storage.*, profile.*, and story.* actions
    if callee.trim().starts_with("printer.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Printer",
            &[
                ("printer.hide", "Hide"),
                ("printer.show", "Show"),
                ("printer.clear", "Clear"),
                ("printer.keep", "Keep"),
                ("printer.speed", "Speed"),
                ("printer.waitForReveal", "Wait Reveal"),
            ],
            callee.trim(),
        );
    } else if callee.trim().starts_with("storage.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Storage",
            &[
                ("storage.save", "Save"),
                ("storage.load", "Load"),
                ("storage.delete", "Delete"),
                ("storage.setSuspendSlot", "Suspend Slot"),
            ],
            callee.trim(),
        );
    } else if callee.trim().starts_with("profile.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Profile",
            &[("profile.write", "Write"), ("profile.read", "Read")],
            callee.trim(),
        );
    } else if callee.trim().starts_with("story.") {
        spawn_action_callee_chips(
            commands,
            parent,
            "Story",
            &[
                ("story.sceneTitles", "Titles"),
                ("story.input", "Input"),
                ("story.markScene", "Mark Scene"),
                ("story.markOrigin", "Mark Origin"),
            ],
            callee.trim(),
        );
    }

    if let Some(sig) = matched_sig
        && let (Some(src_path), Some(src_line)) = (&sig.source_path, sig.line)
    {
        let target_path = src_path.clone();
        let jump_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                JumpToScriptLineBtn { path: {target_path}, line: {src_line} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_jump_to_script_line_press)
                Children [
                    @{icons::icon(Icon::ExternalLink, 11.5, colors::CMD_ACTION)}
                    --
                    Text({format!("Go to Definition ({src_path}:{src_line})")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(jump_btn);
    }

    // Arguments with parameter names + Value Source Mode (`Val` | `Var` | `Fn` | `fx`)
    for (idx, arg_val) in args.iter().enumerate() {
        let param_label = matched_sig
            .and_then(|s| s.params.get(idx))
            .map(|p| {
                if p.type_name.is_empty() || p.type_name == "Any" {
                    p.name.clone()
                } else {
                    format!("{} ({})", p.name, p.type_name)
                }
            })
            .unwrap_or_else(|| format!("Arg {}", idx + 1));

        let mode = classify_value_expr(arg_val);
        let arg_block = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                    padding: UiRect::all(px(5)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                BorderColor::all(colors::PANEL_BORDER.with_alpha(0.7))
            })
            .id();

        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(4),
                }
                Children [
                    Text({param_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
            })
            .id();

        let mode_bar = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(2),
                }
            })
            .id();
        for (m_idx, (m_kind, m_label)) in [
            (ValueSourceMode::Literal, "Val"),
            (ValueSourceMode::Variable, "Var"),
            (ValueSourceMode::FunctionCall, "Fn"),
            (ValueSourceMode::Expression, "fx"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = mode == m_kind;
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    ActionArgSourceModeBtn { arg_index: {idx}, mode: {m_idx as u8} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_action_arg_source_mode_press)
                    Children [
                        Text({m_label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(mode_bar).add_child(chip);
        }
        let remove_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(4), px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                RemoveActionArgBtn(idx)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_remove_action_arg_press)
                Children [
                    @{icons::icon(Icon::X, 10.5, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(mode_bar).add_child(remove_btn);
        commands.entity(header).add_child(mode_bar);
        commands.entity(arg_block).add_child(header);

        let input_entity = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                ActionArgFieldBinding { arg_index: {idx} }
                InitialFieldValue({arg_val.clone()})
                InheritableFont {
                    font: fonts::MONO,
                    font_size: size::COMPACT_FONT,
                }
                AutocompleteContext::HksCode
                on(on_field_text_changed)
            })
            .id();
        let assigned = !arg_val.trim().is_empty();
        let container_entity = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(24),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(if assigned { colors::FIELD_ASSIGNED_BORDER } else { colors::FIELD_UNASSIGNED_BORDER })
            })
            .id();
        commands.entity(container_entity).add_child(input_entity);

        let val_row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
            })
            .id();
        commands.entity(val_row).add_child(container_entity);

        if matches!(mode, ValueSourceMode::Variable | ValueSourceMode::FunctionCall) {
            let dd_target = if mode == ValueSourceMode::Variable {
                DropdownTarget::ActionArgVar { arg_index: idx }
            } else {
                DropdownTarget::ActionArgFn { arg_index: idx }
            };
            let drop_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        height: px(24),
                        padding: UiRect::horizontal(px(6)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DropdownTrigger { target: {dd_target} }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_dropdown_trigger_press)
                    Children [
                        @{icons::icon(Icon::ChevronDown, 11.5, colors::TEXT_PRIMARY)}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(val_row).add_child(drop_btn);
        }

        commands.entity(arg_block).add_child(val_row);

        // Structured contextual helpers for built-in action arguments
        spawn_action_arg_structured_helpers(commands, arg_block, project, callee.trim(), idx, arg_val);

        commands.entity(parent).add_child(arg_block);
    }

    let add_arg_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(5),
                padding: UiRect::axes(px(8), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            AddActionArgBtn
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_add_action_arg_press)
            Children [
                @{icons::icon(Icon::Plus, 11.5, colors::TEXT_PRIMARY)}
                --
                Text("Add Argument")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(add_arg_btn);

    spawn_bool_field(commands, parent, "Await (.await())", FieldBinding::BoolFlag, awaited);
    spawn_text_field(commands, parent, "Save Result / Handle", FieldBinding::TextB, handle_name);
}

fn spawn_action_callee_chips(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    options: &[(&str, &str)],
    current: &str,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                }
                Children [
                    Text({label.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let chips = commands
        .spawn(Node {
            flex_grow: 1.0,
            min_width: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(4),
            ..default()
        })
        .id();
    for &(callee_val, lbl) in options {
        let active = current == callee_val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                ActionCalleePresetChip({callee_val.to_string()})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_action_callee_preset_chip_press)
                Children [
                    Text({lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(chips).add_child(chip);
    }
    commands.entity(row).add_child(chips);
    commands.entity(parent).add_child(row);
}

fn apply_action_callee_preset(callee: &mut String, args: &mut Vec<String>, next_callee: &str) {
    *callee = next_callee.to_string();
    match callee.as_str() {
        "printer.show"
        | "printer.clear"
        | "printer.keep"
        | "printer.hide"
        | "story.markScene"
        | "story.markOrigin" => args.clear(),
        "printer.waitForReveal" => {
            let valid = args
                .first()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .is_some_and(|v| v >= 0);
            if !valid {
                *args = vec!["8".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "printer.speed" => {
            let valid = args
                .first()
                .and_then(|s| s.trim().parse::<f32>().ok())
                .is_some_and(|v| v.is_finite() && v > 0.0);
            if !valid {
                *args = vec!["1.0".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "storage.save" | "storage.load" | "storage.delete" | "storage.setSuspendSlot" => {
            let valid = args
                .first()
                .is_some_and(|s| {
                    let t = s.trim();
                    !t.is_empty() && !t.starts_with('[') && !t.starts_with(".{")
                });
            if !valid {
                *args = vec!["\"continue\"".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "story.sceneTitles" => {
            let valid = args.first().is_some_and(|s| s.trim().starts_with('['));
            if !valid {
                *args = vec!["[\"Chapter 1\"]".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "story.input" => {
            let valid = args.first().is_some_and(|s| s.trim().starts_with(".{"));
            if !valid {
                *args = vec![".{ enabled: false }".to_string()];
            } else {
                args.truncate(1);
            }
        }
        "profile.write" => {
            if args.is_empty() {
                args.push("\"flag\"".to_string());
            }
            if args.len() < 2 {
                args.push("true".to_string());
            }
            args.truncate(2);
        }
        "profile.read" => {
            if args.is_empty() {
                args.push("\"flag\"".to_string());
            }
            args.truncate(1);
        }
        _ => {}
    }
}

fn on_action_callee_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&ActionCalleePresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ActionCall { callee, args, .. }) = state.draft.as_mut() {
        apply_action_callee_preset(callee, args, &chip.0);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_action_arg_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&ActionArgPresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ActionCall { args, .. }) = state.draft.as_mut()
        && let Some(slot) = args.get_mut(chip.arg_index)
    {
        *slot = chip.value.clone();
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_action_arg_preset_chips(
    commands: &mut Commands,
    parent: Entity,
    arg_index: usize,
    options: &[(&str, &str)],
    current: &str,
) {
    if options.is_empty() {
        return;
    }
    let wrap = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(4),
            row_gap: px(3),
            margin: UiRect::top(px(2)),
            ..default()
        })
        .id();
    for &(val, lbl) in options {
        let active = current.trim() == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                ActionArgPresetChip {
                    arg_index: {arg_index},
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_action_arg_preset_chip_press)
                Children [
                    Text({lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(parent).add_child(wrap);
}

fn spawn_action_arg_structured_helpers(
    commands: &mut Commands,
    arg_block: Entity,
    project: &EditorProject,
    callee: &str,
    arg_index: usize,
    current_val: &str,
) {
    match (callee, arg_index) {
        ("ui.set", 0) => {
            spawn_action_arg_preset_chips(commands, arg_block, 0, UI_ROLE_PRESETS, current_val);
        }
        ("ui.set", 1) | ("ui.open", 0) => {
            if !project.assets.ui_scripts.is_empty() {
                spawn_dropdown_trigger_row(
                    commands,
                    arg_block,
                    "UI Screen",
                    current_val,
                    "Pick @ui screen...",
                    DropdownTarget::ActionArgUiScreen { arg_index },
                );
            }
            if callee == "ui.open" {
                spawn_action_arg_preset_chips(
                    commands,
                    arg_block,
                    0,
                    &[
                        (".title", ".title"),
                        (".menu", ".menu"),
                        (".settings", ".settings"),
                        (".save", ".save"),
                        (".load", ".load"),
                        (".history", ".history"),
                        (".gallery", ".gallery"),
                        (".book", ".book"),
                    ],
                    current_val,
                );
            }
        }
        ("profile.write" | "profile.read", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                &[
                    ("\"cleared\"", "cleared"),
                    ("\"route_a\"", "route_a"),
                    ("\"ending_1\"", "ending_1"),
                ],
                current_val,
            );
        }
        ("profile.write", 1) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                1,
                &[("true", "true"), ("false", "false"), ("0", "0"), ("1", "1"), ("\"\"", "\"\"")],
                current_val,
            );
        }
        ("storage.save" | "storage.load" | "storage.delete" | "storage.setSuspendSlot", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                &[
                    ("\"continue\"", "continue"),
                    ("\"quick\"", "quick"),
                    ("\"auto\"", "auto"),
                    ("\"slot_1\"", "slot_1"),
                    ("\"slot_2\"", "slot_2"),
                ],
                current_val,
            );
        }
        ("story.sceneTitles", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                &[
                    ("[\"Chapter 1\"]", "Single Title"),
                    ("[\"Chapter 1\", \"Opening\"]", "Chapter + Subtitle"),
                    ("[]", "Clear"),
                ],
                current_val,
            );
        }
        ("story.input", 0) => {
            spawn_input_patch_editor(
                commands,
                arg_block,
                InputPatchTarget::ActionArg(0),
                current_val,
            );
        }
        ("printer.speed", 0) => {
            spawn_action_arg_preset_chips(
                commands,
                arg_block,
                0,
                PRINTER_SPEED_PRESETS,
                current_val,
            );
        }
        _ => {}
    }
}

/// Resolves the active fluent builder type at the insertion point (stopping before any trailing
/// `.await()` / `.commit()` terminal call so `+ Add Property` works on awaited commands too).
fn fluent_insertion_builder(fields: &CommandFields) -> Option<String> {
    let fluent = promote_to_fluent_call(fields)?;
    let CommandFields::FluentCall {
        builder_type,
        modifiers,
        ..
    } = fluent
    else {
        return None;
    };
    let schema = story_fluent_schema();
    let mut cur = builder_type.as_str();
    let mut pre_terminal = cur;
    for (idx, m) in modifiers.iter().enumerate() {
        let is_trailing_terminal =
            idx + 1 == modifiers.len() && matches!(m.method.as_str(), "await" | "commit");
        if is_trailing_terminal {
            pre_terminal = cur;
            break;
        }
        if let Some(ms) = schema
            .builder(cur)
            .and_then(|b| b.methods.iter().find(|entry| entry.name == m.method))
        {
            cur = ms.return_type.as_str();
            pre_terminal = cur;
        } else {
            break;
        }
    }
    schema.builder(pre_terminal).map(|b| b.type_name.clone())
}

fn spawn_add_fluent_property_button(commands: &mut Commands, parent: Entity, current_builder: String) {
    let add_target = DropdownTarget::AddFluentModifier { current_builder };
    let add_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                column_gap: px(6),
                padding: UiRect::axes(px(8), px(5)),
                margin: UiRect::top(px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger {
                target: {add_target},
            }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                @{icons::icon(Icon::Plus, 12.0, colors::TEXT_PRIMARY)}
                Pickable::IGNORE
                --
                Text("Add Property")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
                --
                @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(parent).add_child(add_btn);
}

fn fluent_group_rank(group: &str) -> u16 {
    match group {
        "Character" => 10,
        "Transform" => 20,
        "Appearance" => 30,
        "Audio" => 40,
        "Playback" => 45,
        "Timing" => 50,
        "Motion" => 60,
        "Options" => 70,
        "Properties" => 80,
        "Actions" => 90,
        _ => 100,
    }
}

fn fluent_property_display_label(ms: &FluentMethodSchema) -> String {
    if !ms.property.label.is_empty() {
        ms.property.label.to_string()
    } else {
        let mut chars = ms.name.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => String::new(),
        }
    }
}

fn fluent_exclusive_group_label(group_key: &str) -> String {
    match group_key {
        "visibility" => "Visibility".to_string(),
        "transition" => "Transition".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Mode".to_string(),
            }
        }
    }
}

fn default_fluent_method_args(
    ms: &FluentMethodSchema,
    project: &EditorProject,
    actor_hint: Option<&str>,
) -> Vec<String> {
    default_fluent_method_args_with(ms, |kind| default_expr_for_kind(kind, project, actor_hint))
}

/// Inserts a new fluent modifier cleanly:
/// - `OrderedList` methods (e.g. `.pose(...)`) are grouped right after the last existing call
///   of the same method so consecutive poses stay contiguous in `.hks`.
/// - Other non-terminal modifiers are inserted right before any trailing `.await()` / `.commit()`.
fn insert_fluent_modifier_smart(
    modifiers: &mut Vec<FluentModifierCall>,
    new_mod: FluentModifierCall,
    is_ordered_list: bool,
) {
    if is_ordered_list
        && let Some(last_same) = modifiers.iter().rposition(|m| m.method == new_mod.method)
    {
        modifiers.insert(last_same + 1, new_mod);
        return;
    }
    let insert_before_terminal = !matches!(new_mod.method.as_str(), "await" | "commit")
        && modifiers
            .last()
            .is_some_and(|m| matches!(m.method.as_str(), "await" | "commit"));
    if insert_before_terminal {
        let pos = modifiers.len() - 1;
        modifiers.insert(pos, new_mod);
    } else {
        modifiers.push(new_mod);
    }
}

fn swap_fluent_modifiers(modifiers: &mut [FluentModifierCall], a: usize, b: usize) -> bool {
    if a < modifiers.len() && b < modifiers.len() && a != b {
        modifiers.swap(a, b);
        true
    } else {
        false
    }
}

fn set_fluent_exclusive_group_modifier(
    modifiers: &mut Vec<FluentModifierCall>,
    group_methods: &[String],
    replacement: Option<FluentModifierCall>,
) {
    let first_pos = modifiers
        .iter()
        .position(|m| group_methods.iter().any(|g| g == &m.method));
    modifiers.retain(|m| !group_methods.iter().any(|g| g == &m.method));
    if let Some(new_mod) = replacement {
        if let Some(pos) = first_pos {
            let clamped = pos.min(modifiers.len());
            modifiers.insert(clamped, new_mod);
        } else {
            insert_fluent_modifier_smart(modifiers, new_mod, false);
        }
    }
}

fn spawn_fluent_group_header(commands: &mut Commands, parent: Entity, title: &str) {
    let hdr = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
                margin: UiRect::top(px(6)),
                padding: UiRect::bottom(px(2)),
                border: UiRect::bottom(px(1)),
            }
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.55))
            Children [
                Text({title.to_ascii_uppercase()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(hdr);
}

fn spawn_fluent_reset_button(commands: &mut Commands, mod_idx: usize) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                height: px(25),
                width: px(22),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::NONE})
            RemoveFluentModifierBtn(mod_idx)
            Tooltip("Reset to default")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_remove_fluent_modifier)
            Children [
                @{icons::icon(Icon::RotateCcw, 11.0, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id()
}

fn spawn_ghost_fluent_property_row(
    commands: &mut Commands,
    parent: Entity,
    builder_type: &str,
    ms: &FluentMethodSchema,
) {
    let label = fluent_property_display_label(ms);
    let placeholder = if ms.params.is_empty() {
        "off".to_string()
    } else if ms.params.len() == 1 {
        match &ms.params[0].kind {
            FluentParamKind::Duration => "default (0s)".to_string(),
            FluentParamKind::Bool => "default (false)".to_string(),
            FluentParamKind::Float => "default".to_string(),
            FluentParamKind::Int => "default (0)".to_string(),
            _ => "default".to_string(),
        }
    } else {
        "default".to_string()
    };
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::FIELD_UNASSIGNED_TEXT})
                ]
                --
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    height: px(25),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.55)})
                BorderColor::all(colors::FIELD_UNASSIGNED_BORDER)
                ActivateFluentPropertyBtn {
                    builder_type: {builder_type.to_string()},
                    method: {ms.name.clone()},
                }
                Tooltip("Set property override")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_activate_fluent_property)
                Children [
                    Text({placeholder})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::FIELD_UNASSIGNED_TEXT})
                    Pickable::IGNORE
                    --
                    @{icons::icon(Icon::Plus, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(row);
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_ordered_list_widget(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    builder_type: &str,
    ms: &FluentMethodSchema,
    entries: &[(usize, &FluentModifierCall)],
) {
    let label = fluent_property_display_label(ms);
    let is_empty = entries.is_empty();
    let header_title = format!("{label} ({})", entries.len());
    let add_target = DropdownTarget::AddFluentListItem {
        builder_type: builder_type.to_string(),
        method: ms.name.clone(),
    };
    let card_border = if is_empty {
        colors::PANEL_BORDER.with_alpha(0.7)
    } else {
        colors::FIELD_ASSIGNED_BORDER
    };
    let title_color = if is_empty {
        colors::TEXT_MUTED
    } else {
        colors::TEXT_PRIMARY
    };

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.6)})
            BorderColor::all(card_border)
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                }
                Children [
                    Text({header_title})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({title_color})
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    DropdownTrigger { target: {add_target} }
                    Tooltip("Add item to list")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_dropdown_trigger_press)
                    Children [
                        @{icons::icon(Icon::Plus, 10.5, colors::TEXT_PRIMARY)}
                        Pickable::IGNORE
                        --
                        Text("Add")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                ]
            ]
        })
        .id();

    if entries.is_empty() {
        let hint = commands
            .spawn_scene(bsn! {
                Text("Default basis — click + Add to stack poses")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(card).add_child(hint);
    } else {
        let param0 = ms.params.first().cloned().unwrap_or(FluentParamSchema {
            name: String::new(),
            kind: FluentParamKind::Any,
            optional: false,
            nullable: false,
        });
        let has_dropdown = match &param0.kind {
            FluentParamKind::Enum { .. }
            | FluentParamKind::Bool
            | FluentParamKind::Handle { .. } => true,
            FluentParamKind::String { asset_hint } => !matches!(asset_hint, AssetHint::None),
            _ => false,
        };
        for (list_idx, &(mod_idx, m)) in entries.iter().enumerate() {
            let val = m.args.first().map(String::as_str).unwrap_or("");
            let input_entity = commands
                .spawn_scene(bsn! {
                    @FeathersTextInput
                    FluentFieldBinding { mod_index: {Some(mod_idx)}, arg_index: 0 }
                    InitialFieldValue({val.to_string()})
                    InheritableFont {
                        font: fonts::MONO,
                        font_size: size::COMPACT_FONT,
                    }
                    AutocompleteContext::HksCode
                    on(on_field_text_changed)
                })
                .id();
            let input_box = commands
                .spawn_scene(bsn! {
                    @FeathersTextInputContainer
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        min_height: px(24),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
                })
                .id();
            commands.entity(input_box).add_child(input_entity);

            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Node {
                            width: px(18),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                        }
                        Children [
                            Text({format!("{}.", list_idx + 1)})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                        ]
                    ]
                })
                .id();
            commands.entity(row).add_child(input_box);

            if has_dropdown {
                let drop_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            height: px(24),
                            padding: UiRect::horizontal(px(5)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_PORT_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        DropdownTrigger {
                            target: {DropdownTarget::FluentModifierArg { mod_index: mod_idx, arg_index: 0 }},
                        }
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_dropdown_trigger_press)
                        Children [
                            @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_PRIMARY)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row).add_child(drop_btn);
            }

            if entries.len() > 1 {
                if list_idx > 0 {
                    let prev_mod_idx = entries[list_idx - 1].0;
                    let up_btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                height: px(24),
                                width: px(20),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({Color::NONE})
                            SwapFluentModifiersBtn { a: {mod_idx}, b: {prev_mod_idx} }
                            Tooltip("Move up")
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_swap_fluent_modifiers)
                            Children [
                                @{icons::icon(Icon::ChevronUp, 11.0, colors::TEXT_MUTED)}
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(row).add_child(up_btn);
                }
                if list_idx + 1 < entries.len() {
                    let next_mod_idx = entries[list_idx + 1].0;
                    let down_btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                height: px(24),
                                width: px(20),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({Color::NONE})
                            SwapFluentModifiersBtn { a: {mod_idx}, b: {next_mod_idx} }
                            Tooltip("Move down")
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_swap_fluent_modifiers)
                            Children [
                                @{icons::icon(Icon::ChevronDown, 11.0, colors::TEXT_MUTED)}
                                Pickable::IGNORE
                            ]
                        })
                        .id();
                    commands.entity(row).add_child(down_btn);
                }
            }

            let del_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        height: px(24),
                        width: px(20),
                        flex_shrink: 0.0,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({Color::NONE})
                    RemoveFluentModifierBtn(mod_idx)
                    Tooltip("Remove")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_remove_fluent_modifier)
                    Children [
                        @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(row).add_child(del_btn);
            commands.entity(card).add_child(row);

            // If this list item ever has extra trailing arguments, still render them losslessly.
            for (arg_idx, extra_val) in m.args.iter().enumerate().skip(1) {
                let p_schema = ms.params.get(arg_idx).cloned().unwrap_or(FluentParamSchema {
                    name: String::new(),
                    kind: FluentParamKind::Any,
                    optional: false,
                    nullable: false,
                });
                let arg_lbl = fluent_param_label(arg_idx, &p_schema, false);
                spawn_fluent_param_control(
                    commands,
                    card,
                    project,
                    &arg_lbl,
                    &p_schema,
                    extra_val,
                    FluentFieldBinding {
                        mod_index: Some(mod_idx),
                        arg_index: arg_idx,
                    },
                    DropdownTarget::FluentModifierArg {
                        mod_index: mod_idx,
                        arg_index: arg_idx,
                    },
                );
            }
        }
    }

    commands.entity(parent).add_child(card);
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_exclusive_group_widget(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    builder_type: &str,
    group_key: &str,
    group_methods: &[&FluentMethodSchema],
    active: Option<(usize, &FluentModifierCall, &FluentMethodSchema)>,
) {
    let all_names: Vec<String> = group_methods.iter().map(|m| m.name.clone()).collect();
    let label = fluent_exclusive_group_label(group_key);

    let pills_row = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: px(4),
                row_gap: px(4),
            }
        })
        .id();

    let is_none = active.is_none();
    let none_pill = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(8), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({if is_none { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
            BorderColor::all(if is_none { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
            SetFluentExclusiveGroupBtn {
                builder_type: {builder_type.to_string()},
                group_methods: {all_names.clone()},
                selected_method: None,
            }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_set_fluent_exclusive_group)
            Children [
                Text("Default")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({if is_none { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(pills_row).add_child(none_pill);

    for ms in group_methods {
        let is_selected = active.is_some_and(|(_, m, _)| m.method == ms.name);
        let pill_label = fluent_property_display_label(ms);
        let pill = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(8), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if is_selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if is_selected { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                SetFluentExclusiveGroupBtn {
                    builder_type: {builder_type.to_string()},
                    group_methods: {all_names.clone()},
                    selected_method: {Some(ms.name.clone())},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_set_fluent_exclusive_group)
                Children [
                    Text({pill_label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({if is_selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(pills_row).add_child(pill);
    }

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if is_none { colors::FIELD_UNASSIGNED_TEXT } else { colors::TEXT_PRIMARY }})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(pills_row);
    commands.entity(parent).add_child(row);

    if let Some((mod_idx, m, ms)) = active {
        for (arg_idx, val) in m.args.iter().enumerate() {
            let p_schema = ms.params.get(arg_idx).cloned().unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
            let arg_lbl = fluent_param_label(arg_idx, &p_schema, m.args.len() == 1);
            spawn_fluent_param_control(
                commands,
                parent,
                project,
                &arg_lbl,
                &p_schema,
                val,
                FluentFieldBinding {
                    mod_index: Some(mod_idx),
                    arg_index: arg_idx,
                },
                DropdownTarget::FluentModifierArg {
                    mod_index: mod_idx,
                    arg_index: arg_idx,
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_active_fluent_modifier(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    mod_idx: usize,
    m: &FluentModifierCall,
    method_schema: Option<&FluentMethodSchema>,
) {
    let display_label = method_schema
        .map(fluent_property_display_label)
        .unwrap_or_else(|| format!(".{}", m.method));

    // Compact single-row property for 1-arg methods: `Label [control] [↺]`
    if m.args.len() == 1 {
        let param_schema = method_schema
            .and_then(|ms| ms.params.first())
            .cloned()
            .unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
        let row = spawn_fluent_param_control(
            commands,
            parent,
            project,
            &display_label,
            &param_schema,
            &m.args[0],
            FluentFieldBinding {
                mod_index: Some(mod_idx),
                arg_index: 0,
            },
            DropdownTarget::FluentModifierArg {
                mod_index: mod_idx,
                arg_index: 0,
            },
        );
        let reset_btn = spawn_fluent_reset_button(commands, mod_idx);
        commands.entity(row).add_child(reset_btn);
        return;
    }

    // Zero-arg flag or multi-arg property: clean header + indented argument controls.
    let mod_header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(6), px(3)),
                margin: UiRect::top(px(2)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            Children [
                Text({if m.args.is_empty() { format!("{display_label} (active)") } else { display_label }})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();
    let reset_btn = spawn_fluent_reset_button(commands, mod_idx);
    commands.entity(mod_header).add_child(reset_btn);
    commands.entity(parent).add_child(mod_header);

    if let Some(spec) = rgba_channel_spec(&m.method, &m.args) {
        spawn_rgba_swatch_editor(commands, parent, Some(mod_idx), spec, &m.args);
    }

    for (arg_idx, val) in m.args.iter().enumerate() {
        let param_schema = method_schema
            .and_then(|ms| ms.params.get(arg_idx))
            .cloned()
            .unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
        let lbl = fluent_param_label(arg_idx, &param_schema, m.args.len() == 1);
        spawn_fluent_param_control(
            commands,
            parent,
            project,
            &lbl,
            &param_schema,
            val,
            FluentFieldBinding {
                mod_index: Some(mod_idx),
                arg_index: arg_idx,
            },
            DropdownTarget::FluentModifierArg {
                mod_index: mod_idx,
                arg_index: arg_idx,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_call_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    _cmd_id: usize,
    root_callee: &str,
    receiver_is_var: bool,
    builder_type: &str,
    root_args: &[String],
    modifiers: &[FluentModifierCall],
    handle_name: &str,
) {
    let schema = story_fluent_schema();
    let root_kind = if receiver_is_var {
        format!("{builder_type} Handle")
    } else {
        format!("Fluent Call · {builder_type}")
    };
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text({root_callee.to_string()})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                --
                Text({root_kind})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();
    commands.entity(parent).add_child(card);

    if receiver_is_var
        && let Some(doc) = project.active_doc()
    {
        let cur_line = project
            .selected_command
            .and_then(|id| doc.commands.iter().find(|c| c.id == id))
            .map(|c| c.line);
        let handles = script_handles_for_type(&doc.source, builder_type, cur_line);
        if handles.len() > 1 || (!handles.is_empty() && !handles.iter().any(|h| h == root_callee)) {
            spawn_dropdown_trigger_row(
                commands,
                parent,
                "Target Handle",
                root_callee,
                &format!("Pick {builder_type} handle..."),
                DropdownTarget::FluentReceiverHandle {
                    builder_type: builder_type.to_string(),
                },
            );
        }
    }

    let family_alts = fluent_family_alternatives(root_callee, receiver_is_var, builder_type);
    if !family_alts.is_empty() {
        let active_key = if receiver_is_var {
            modifiers.first().map(|m| m.method.as_str()).unwrap_or("")
        } else {
            root_callee
        };
        spawn_fluent_family_switcher(commands, parent, family_alts, active_key, receiver_is_var);
    }

    if !receiver_is_var
        && let Some(ctor) = schema.constructor(root_callee)
    {
        if let Some(spec) = rgba_channel_spec(root_callee, root_args) {
            spawn_rgba_swatch_editor(commands, parent, None, spec, root_args);
        }
        for (idx, param) in ctor.params.iter().enumerate() {
            let Some(val) = root_args.get(idx) else {
                continue;
            };
            let lbl = fluent_param_label(idx, param, ctor.params.len() == 1);
            spawn_fluent_param_control(
                commands,
                parent,
                project,
                &lbl,
                param,
                val,
                FluentFieldBinding {
                    mod_index: None,
                    arg_index: idx,
                },
                DropdownTarget::FluentRootArg { arg_index: idx },
            );
            if root_callee == "ui.mount" && idx == 0 {
                spawn_dropdown_trigger_row(
                    commands,
                    parent,
                    "UI Target",
                    val,
                    "Pick @ui screen or role...",
                    DropdownTarget::FluentRootArg { arg_index: 0 },
                );
            } else if root_callee == "audio.volume" && idx == 0 {
                spawn_audio_volume_target_chips(commands, parent, val);
            }
        }
    }

    // Partition modifiers into builder stages (most commands have 1 stage; e.g. `SfxBuilder -> NamedSfxBuilder`
    // cleanly gets 2 stages so properties stay scoped to their owning builder).
    struct BuilderStage<'a> {
        builder_name: &'a str,
        items: Vec<(usize, &'a FluentModifierCall, Option<&'a FluentMethodSchema>)>,
    }
    let mut stages: Vec<BuilderStage<'_>> = vec![BuilderStage {
        builder_name: builder_type,
        items: Vec::new(),
    }];
    let mut cur_builder = builder_type;
    let mut pre_terminal_builder = builder_type;

    for (mod_idx, m) in modifiers.iter().enumerate() {
        let is_trailing_terminal =
            mod_idx + 1 == modifiers.len() && matches!(m.method.as_str(), "await" | "commit");
        let method_schema = schema
            .builder(cur_builder)
            .and_then(|b| b.methods.iter().find(|entry| entry.name == m.method));
        if is_trailing_terminal {
            pre_terminal_builder = cur_builder;
            if let Some(ms) = method_schema {
                cur_builder = ms.return_type.as_str();
            }
            // Trailing `.await()` / `.commit()` is already represented by execution mode controls.
            continue;
        }
        stages
            .last_mut()
            .expect("stages is non-empty")
            .items
            .push((mod_idx, m, method_schema));

        if let Some(ms) = method_schema {
            let next_builder = ms.return_type.as_str();
            if next_builder != cur_builder && schema.builder(next_builder).is_some() {
                cur_builder = next_builder;
                pre_terminal_builder = cur_builder;
                stages.push(BuilderStage {
                    builder_name: cur_builder,
                    items: Vec::new(),
                });
            } else {
                cur_builder = next_builder;
                pre_terminal_builder = cur_builder;
            }
        }
    }

    // Render each builder stage in clean grouped property-centric form.
    for stage in &stages {
        let Some(builder_schema) = schema.builder(stage.builder_name) else {
            for &(mod_idx, m, ms) in &stage.items {
                spawn_active_fluent_modifier(commands, parent, project, mod_idx, m, ms);
            }
            continue;
        };

        let mut singletons: std::collections::HashMap<&str, (usize, &FluentModifierCall, &FluentMethodSchema)> =
            std::collections::HashMap::new();
        let mut ordered_lists: std::collections::HashMap<&str, Vec<(usize, &FluentModifierCall)>> =
            std::collections::HashMap::new();
        let mut exclusive_active: std::collections::HashMap<&str, (usize, &FluentModifierCall, &FluentMethodSchema)> =
            std::collections::HashMap::new();
        let mut extra_sequential: Vec<(usize, &FluentModifierCall, Option<&FluentMethodSchema>)> =
            Vec::new();

        for &(mod_idx, m, ms_opt) in &stage.items {
            let Some(ms) = ms_opt else {
                extra_sequential.push((mod_idx, m, None));
                continue;
            };
            match ms.property.cardinality {
                FluentCardinality::Singleton => {
                    if !singletons.contains_key(ms.name.as_str()) {
                        singletons.insert(ms.name.as_str(), (mod_idx, m, ms));
                    } else {
                        // Preserve hand-written duplicate calls losslessly.
                        extra_sequential.push((mod_idx, m, Some(ms)));
                    }
                }
                FluentCardinality::OrderedList => {
                    ordered_lists
                        .entry(ms.name.as_str())
                        .or_default()
                        .push((mod_idx, m));
                }
                FluentCardinality::ExclusiveGroup(gk) => {
                    if !exclusive_active.contains_key(gk) {
                        exclusive_active.insert(gk, (mod_idx, m, ms));
                    } else {
                        extra_sequential.push((mod_idx, m, Some(ms)));
                    }
                }
                FluentCardinality::Sequential => {
                    extra_sequential.push((mod_idx, m, Some(ms)));
                }
            }
        }

        // Collect all renderable property slots for this stage (pinned + active).
        enum StageEntry<'a> {
            ActiveSingleton {
                mod_idx: usize,
                m: &'a FluentModifierCall,
                ms: &'a FluentMethodSchema,
            },
            GhostSingleton {
                ms: &'a FluentMethodSchema,
            },
            OrderedList {
                ms: &'a FluentMethodSchema,
                entries: Vec<(usize, &'a FluentModifierCall)>,
            },
            ExclusiveGroup {
                group_key: &'static str,
                methods: Vec<&'a FluentMethodSchema>,
                active: Option<(usize, &'a FluentModifierCall, &'a FluentMethodSchema)>,
            },
            Sequential {
                mod_idx: usize,
                m: &'a FluentModifierCall,
                ms: Option<&'a FluentMethodSchema>,
            },
        }

        let mut planned: Vec<(&'static str, u16, String, StageEntry<'_>)> = Vec::new();
        let mut seen_exclusive: std::collections::HashSet<&'static str> =
            std::collections::HashSet::new();

        for ms in &builder_schema.methods {
            if matches!(ms.name.as_str(), "await" | "commit") {
                continue;
            }
            match ms.property.cardinality {
                FluentCardinality::Singleton => {
                    if let Some(&(mod_idx, m, m_schema)) = singletons.get(ms.name.as_str()) {
                        planned.push((
                            ms.property.group,
                            ms.property.order,
                            ms.name.clone(),
                            StageEntry::ActiveSingleton {
                                mod_idx,
                                m,
                                ms: m_schema,
                            },
                        ));
                    } else if ms.property.pinned {
                        planned.push((
                            ms.property.group,
                            ms.property.order,
                            ms.name.clone(),
                            StageEntry::GhostSingleton { ms },
                        ));
                    }
                }
                FluentCardinality::OrderedList => {
                    let entries = ordered_lists.remove(ms.name.as_str()).unwrap_or_default();
                    if ms.property.pinned || !entries.is_empty() {
                        planned.push((
                            ms.property.group,
                            ms.property.order,
                            ms.name.clone(),
                            StageEntry::OrderedList { ms, entries },
                        ));
                    }
                }
                FluentCardinality::ExclusiveGroup(gk) => {
                    if !seen_exclusive.insert(gk) {
                        continue;
                    }
                    let mut group_methods: Vec<&FluentMethodSchema> = builder_schema
                        .methods
                        .iter()
                        .filter(|entry| {
                            entry.property.cardinality == FluentCardinality::ExclusiveGroup(gk)
                        })
                        .collect();
                    group_methods.sort_by_key(|m| (m.property.order, m.name.as_str()));
                    let active = exclusive_active.get(gk).copied();
                    let any_pinned = group_methods.iter().any(|m| m.property.pinned);
                    if active.is_some() || any_pinned || gk == "visibility" {
                        let first_order = group_methods
                            .first()
                            .map(|m| m.property.order)
                            .unwrap_or(50);
                        let first_group = group_methods
                            .first()
                            .map(|m| m.property.group)
                            .unwrap_or("Properties");
                        planned.push((
                            first_group,
                            first_order,
                            gk.to_string(),
                            StageEntry::ExclusiveGroup {
                                group_key: gk,
                                methods: group_methods,
                                active,
                            },
                        ));
                    }
                }
                FluentCardinality::Sequential => {}
            }
        }

        for (mod_idx, m, ms) in extra_sequential {
            let grp = ms.map(|s| s.property.group).unwrap_or("Properties");
            let ord = ms.map(|s| s.property.order).unwrap_or(600);
            planned.push((
                grp,
                ord,
                format!("{:04}_{}", mod_idx, m.method),
                StageEntry::Sequential { mod_idx, m, ms },
            ));
        }

        planned.sort_by(|a, b| {
            (fluent_group_rank(a.0), a.1, a.2.as_str())
                .cmp(&(fluent_group_rank(b.0), b.1, b.2.as_str()))
        });

        let mut current_group: Option<&str> = None;
        for (group, _, _, entry) in planned {
            if current_group != Some(group) {
                spawn_fluent_group_header(commands, parent, group);
                current_group = Some(group);
            }
            match entry {
                StageEntry::ActiveSingleton { mod_idx, m, ms } => {
                    spawn_active_fluent_modifier(commands, parent, project, mod_idx, m, Some(ms));
                }
                StageEntry::GhostSingleton { ms } => {
                    spawn_ghost_fluent_property_row(commands, parent, stage.builder_name, ms);
                }
                StageEntry::OrderedList { ms, entries } => {
                    spawn_fluent_ordered_list_widget(
                        commands,
                        parent,
                        project,
                        stage.builder_name,
                        ms,
                        &entries,
                    );
                }
                StageEntry::ExclusiveGroup {
                    group_key,
                    methods,
                    active,
                } => {
                    spawn_fluent_exclusive_group_widget(
                        commands,
                        parent,
                        project,
                        stage.builder_name,
                        group_key,
                        &methods,
                        active,
                    );
                }
                StageEntry::Sequential { mod_idx, m, ms } => {
                    spawn_active_fluent_modifier(commands, parent, project, mod_idx, m, ms);
                }
            }
        }
    }

    let add_builder = if schema.builder(cur_builder).is_some() {
        Some(cur_builder)
    } else if schema.builder(pre_terminal_builder).is_some() {
        Some(pre_terminal_builder)
    } else {
        None
    };
    if let Some(b_name) = add_builder {
        spawn_add_fluent_property_button(commands, parent, b_name.to_string());
    }

    // Optional Task Handle / Split Deferred Await controls for async-capable fluent operations
    if !handle_name.trim().is_empty() {
        spawn_text_field(commands, parent, "Task Handle", FieldBinding::TextA, handle_name);
    } else if cur_builder != "Unit" {
        let split_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(4)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                SplitDeferredAwaitBtn
                Tooltip("Split to Deferred Await")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_split_deferred_await_press)
                Children [
                    @{icons::icon(Icon::Hourglass, 11.5, colors::CMD_AWAIT)}
                    --
                    Text("Wait Later (Split Await)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(parent).add_child(split_btn);
    }
}

fn fluent_param_label(index: usize, param: &FluentParamSchema, single: bool) -> String {
    if !param.name.trim().is_empty() {
        return param.name.clone();
    }
    match &param.kind {
        FluentParamKind::Enum { enum_names } if single => {
            enum_names.first().cloned().unwrap_or_else(|| "Enum".into())
        }
        FluentParamKind::Duration if single => "Duration".into(),
        FluentParamKind::Bool if single => "Enabled".into(),
        FluentParamKind::String { asset_hint } if single => match asset_hint {
            AssetHint::Texture => "Texture".into(),
            AssetHint::Character => "Character".into(),
            AssetHint::CharacterPose => "Pose".into(),
            AssetHint::CharacterMotion => "Motion".into(),
            AssetHint::Music => "Music".into(),
            AssetHint::Sfx => "SFX".into(),
            AssetHint::Voice => "Voice".into(),
            AssetHint::Script => "Script".into(),
            AssetHint::Stage => "Stage".into(),
            AssetHint::Movie => "Movie".into(),
            AssetHint::Effect => "Effect".into(),
            AssetHint::None => "Value".into(),
        },
        _ if single => "Value".into(),
        _ => format!("Arg {}", index + 1),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_fluent_param_control(
    commands: &mut Commands,
    parent: Entity,
    _project: &EditorProject,
    label: &str,
    param: &FluentParamSchema,
    value: &str,
    binding: FluentFieldBinding,
    dropdown_target: DropdownTarget,
) -> Entity {
    // Typed `.pos(x, y)` / `.rel(x, y)` dual-axis numeric editor
    if let Some((pt_kind, x_str, y_str)) = parse_point_expr(value) {
        let kind_label = pt_kind.prefix().to_string();
        let x_input = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                FluentPointAxisBinding { mod_index: {binding.mod_index}, arg_index: {binding.arg_index}, is_y: false }
                InitialFieldValue({x_str})
                InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                on(on_field_text_changed)
            })
            .id();
        let x_box = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
            })
            .id();
        commands.entity(x_box).add_child(x_input);

        let y_input = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                FluentPointAxisBinding { mod_index: {binding.mod_index}, arg_index: {binding.arg_index}, is_y: true }
                InitialFieldValue({y_str})
                InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                on(on_field_text_changed)
            })
            .id();
        let y_box = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
            })
            .id();
        commands.entity(y_box).add_child(y_input);

        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    Node {
                        width: px(92),
                        flex_shrink: 0.0,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        Text({label.to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(11.0) }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Node {
                        height: px(25),
                        padding: UiRect::horizontal(px(6)),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::TAB_ACTIVE_BG})
                    BorderColor::all(colors::TAB_ACTIVE_BORDER)
                    FluentPointKindToggleBtn { mod_index: {binding.mod_index}, arg_index: {binding.arg_index} }
                    Tooltip("Toggle .pos / .rel")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_fluent_point_kind_toggle)
                    Children [
                        Text({kind_label})
                        TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Text("X")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(row).add_child(x_box);
        let y_lbl = commands
            .spawn_scene(bsn! {
                Text("Y")
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(row).add_child(y_lbl);
        commands.entity(row).add_child(y_box);
        commands.entity(parent).add_child(row);
        return row;
    }

    // Typed Duration (`0.5s` / `500ms`) numeric + unit toggle editor
    if matches!(param.kind, FluentParamKind::Duration)
        && let Some((num_str, unit)) = parse_duration_expr(value)
    {
        let unit_label = unit.suffix().to_string();
        let dur_input = commands
            .spawn_scene(bsn! {
                @FeathersTextInput
                FluentDurationBinding { mod_index: {binding.mod_index}, arg_index: {binding.arg_index} }
                InitialFieldValue({num_str})
                InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                on(on_field_text_changed)
            })
            .id();
        let dur_box = commands
            .spawn_scene(bsn! {
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
            })
            .id();
        commands.entity(dur_box).add_child(dur_input);

        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                }
                Children [
                    Node {
                        width: px(92),
                        flex_shrink: 0.0,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        Text({label.to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(11.0) }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                ]
            })
            .id();
        commands.entity(row).add_child(dur_box);
        let unit_btn = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(25),
                    min_width: px(34),
                    padding: UiRect::horizontal(px(6)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::TAB_ACTIVE_BG})
                BorderColor::all(colors::TAB_ACTIVE_BORDER)
                FluentDurationUnitToggleBtn { mod_index: {binding.mod_index}, arg_index: {binding.arg_index} }
                Tooltip("Toggle s / ms")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_fluent_duration_unit_toggle)
                Children [
                    Text({unit_label})
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.5) }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(unit_btn);
        commands.entity(parent).add_child(row);
        return row;
    }

    let input_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            binding
            InitialFieldValue({value.to_string()})
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            AutocompleteContext::HksCode
            on(on_field_text_changed)
        })
        .id();
    let assigned = !value.trim().is_empty();
    let container_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(25),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BorderColor::all(if assigned { colors::FIELD_ASSIGNED_BORDER } else { colors::FIELD_UNASSIGNED_BORDER })
        })
        .id();
    commands.entity(container_entity).add_child(input_entity);

    let has_dropdown = match &param.kind {
        FluentParamKind::Enum { .. }
        | FluentParamKind::Bool
        | FluentParamKind::Handle { .. } => true,
        FluentParamKind::String { asset_hint } => !matches!(asset_hint, AssetHint::None),
        _ => false,
    };

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if assigned { colors::TEXT_PRIMARY } else { colors::FIELD_UNASSIGNED_TEXT }})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(container_entity);

    if has_dropdown {
        let drop_btn = commands
            .spawn_scene(bsn! {
                Node {
                    height: px(25),
                    padding: UiRect::horizontal(px(6)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                DropdownTrigger { target: {dropdown_target} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_trigger_press)
                Children [
                    @{icons::icon(Icon::ChevronDown, 12.0, colors::TEXT_PRIMARY)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(drop_btn);
    }
    commands.entity(parent).add_child(row);
    row
}

fn on_remove_fluent_modifier(
    mut press: On<PointerPress>,
    q_btns: Query<&RemoveFluentModifierBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall { modifiers, .. }) = state.draft.as_mut() else {
        return;
    };
    if btn.0 < modifiers.len() {
        modifiers.remove(btn.0);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_activate_fluent_property(
    mut press: On<PointerPress>,
    q_btns: Query<&ActivateFluentPropertyBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let schema = story_fluent_schema();
    let Some(builder) = schema.builder(&btn.builder_type) else {
        return;
    };
    let Some(ms) = builder.methods.iter().find(|entry| entry.name == btn.method) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let actor_hint = infer_actor_character_id(&project, root_callee, *receiver_is_var, root_args);
    let default_args = default_fluent_method_args(ms, &project, actor_hint.as_deref());
    let new_mod = FluentModifierCall {
        method: ms.name.clone(),
        args: default_args,
    };
    insert_fluent_modifier_smart(
        modifiers,
        new_mod,
        ms.property.cardinality == FluentCardinality::OrderedList,
    );
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn on_swap_fluent_modifiers(
    mut press: On<PointerPress>,
    q_btns: Query<&SwapFluentModifiersBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall { modifiers, .. }) = state.draft.as_mut() else {
        return;
    };
    if swap_fluent_modifiers(modifiers, btn.a, btn.b)
        && let Some(updated) = state.draft.clone()
    {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn on_set_fluent_exclusive_group(
    mut press: On<PointerPress>,
    q_btns: Query<&SetFluentExclusiveGroupBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let schema = story_fluent_schema();
    let Some(CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let replacement = btn.selected_method.as_deref().and_then(|sel| {
        let builder = schema.builder(&btn.builder_type)?;
        let ms = builder.methods.iter().find(|entry| entry.name == sel)?;
        let actor_hint =
            infer_actor_character_id(&project, root_callee, *receiver_is_var, root_args);
        Some(FluentModifierCall {
            method: ms.name.clone(),
            args: default_fluent_method_args(ms, &project, actor_hint.as_deref()),
        })
    });
    set_fluent_exclusive_group_modifier(modifiers, &btn.group_methods, replacement);
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn on_dropdown_trigger_press(
    mut press: On<PointerPress>,
    q_triggers: Query<(&DropdownTrigger, &UiGlobalTransform, &ComputedNode)>,
    state: Res<InspectorState>,
    project: Res<EditorProject>,
    mut dropdown: ResMut<InspectorDropdownState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((trigger, tf, computed)) = q_triggers.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    if dropdown.open && dropdown.target == trigger.target {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
        return;
    }

    let Some(draft) = state.draft.as_ref() else {
        return;
    };
    let options = build_dropdown_options(
        &trigger.target,
        draft,
        &project,
        state.condition_draft.as_ref(),
    );
    if options.is_empty() {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
        return;
    }

    let inv = computed.inverse_scale_factor();
    let (_, _, center) = tf.to_scale_angle_translation();
    let half = computed.size() * 0.5;
    dropdown.open = true;
    dropdown.just_opened = true;
    dropdown.target = trigger.target.clone();
    dropdown.items = options;
    dropdown.filter.clear();
    dropdown.anchor_below = Vec2::new((center.x - half.x) * inv, (center.y + half.y) * inv + 4.0);
    dropdown.anchor_above_y = (center.y - half.y) * inv - 4.0;
    dropdown.anchor_width = (computed.size().x * inv).max(210.0);
    dropdown.last_project_revision = project.revision;
    dropdown.last_selected_command = project.selected_command;
    dropdown.last_active_script = project.active_tab.clone();
    dropdown.last_tab = state.tab;
    dropdown.revision = dropdown.revision.wrapping_add(1);
    dropdown.list_revision = dropdown.list_revision.wrapping_add(1);
}

fn build_dropdown_options(
    target: &DropdownTarget,
    draft: &CommandFields,
    project: &EditorProject,
    condition_draft: Option<&ConditionDraftCache>,
) -> Vec<DropdownOption> {
    let schema = story_fluent_schema();
    match target {
        DropdownTarget::BackgroundTransition => {
            let current = match draft {
                CommandFields::Background { transition, .. } => transition.trim(),
                _ => "",
            };
            let Some(en) = schema.enum_schema("PictureTransition") else {
                return Vec::new();
            };
            en.variants
                .iter()
                .map(|v| {
                    let val = format!(".{}", v.name);
                    DropdownOption {
                        selected: current == val,
                        label: val.clone(),
                        insert_value: val,
                        detail: "PictureTransition".to_string(),
                    }
                })
                .collect()
        }
        DropdownTarget::DialogueSpeaker => {
            let current = match draft {
                CommandFields::Dialogue { speaker, .. } => speaker.trim(),
                _ => "",
            };
            project
                .assets
                .engine_catalog
                .characters
                .iter()
                .map(|c| DropdownOption {
                    selected: current.eq_ignore_ascii_case(&c.id)
                        || current.eq_ignore_ascii_case(&c.display_name),
                    label: if c.display_name.is_empty() || c.display_name == c.id {
                        c.id.clone()
                    } else {
                        format!("{} ({})", c.id, c.display_name)
                    },
                    insert_value: c.id.clone(),
                    detail: format!("{} poses", c.poses.len()),
                })
                .collect()
        }
        DropdownTarget::CharacterQuickMotion | DropdownTarget::CharacterQuickPlay => {
            let actor_id = match draft {
                CommandFields::Character { name, .. } => {
                    let t = name.trim();
                    (!t.is_empty()).then_some(t)
                }
                _ => None,
            };
            let is_play = matches!(target, DropdownTarget::CharacterQuickPlay);
            let mut opts = collect_character_motion_options(project, actor_id, "");
            if !is_play {
                opts.push(DropdownOption {
                    selected: false,
                    label: ".stopMotion()".to_string(),
                    insert_value: "__stopMotion__".to_string(),
                    detail: "stop active motion".to_string(),
                });
            }
            opts
        }
        DropdownTarget::FluentRootArg { arg_index } => {
            let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                ..
            } = draft
            else {
                return Vec::new();
            };
            if *receiver_is_var {
                return Vec::new();
            }
            let Some(ctor) = schema.constructor(root_callee) else {
                return Vec::new();
            };
            let Some(param) = ctor.params.get(*arg_index) else {
                return Vec::new();
            };
            let current = root_args.get(*arg_index).map(String::as_str).unwrap_or("");
            if root_callee == "ui.mount" && *arg_index == 0 {
                let mut opts = collect_ui_screen_options(project, current.trim());
                for &(val, lbl) in UI_ROLE_PRESETS {
                    opts.push(DropdownOption {
                        selected: current.trim() == val,
                        label: lbl.to_string(),
                        insert_value: val.to_string(),
                        detail: "UiRole".to_string(),
                    });
                }
                return opts;
            }
            if root_callee == "audio.volume" && *arg_index == 0 {
                return vec![
                    DropdownOption {
                        selected: current.trim() == ".bgm",
                        label: ".bgm (BGM)".to_string(),
                        insert_value: ".bgm".to_string(),
                        detail: "AudioStopTarget".to_string(),
                    },
                    DropdownOption {
                        selected: current.trim().starts_with(".named("),
                        label: ".named(\"se1\")".to_string(),
                        insert_value: ".named(\"se1\")".to_string(),
                        detail: "AudioStopTarget".to_string(),
                    },
                    DropdownOption {
                        selected: current.trim().starts_with('"'),
                        label: "\"se1\"".to_string(),
                        insert_value: "\"se1\"".to_string(),
                        detail: "Channel String".to_string(),
                    },
                ];
            }
            options_for_param(param, current, project, None)
        }
        DropdownTarget::FluentModifierArg {
            mod_index,
            arg_index,
        } => {
            let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                builder_type,
                root_args,
                modifiers,
                ..
            } = draft
            else {
                return Vec::new();
            };
            let mut cur_builder = builder_type.as_str();
            let mut found_param = None;
            for (idx, m) in modifiers.iter().enumerate() {
                let Some(b) = schema.builder(cur_builder) else {
                    break;
                };
                let Some(ms) = b.methods.iter().find(|entry| entry.name == m.method) else {
                    break;
                };
                if idx == *mod_index {
                    found_param = ms.params.get(*arg_index).cloned();
                    break;
                }
                cur_builder = ms.return_type.as_str();
            }
            let Some(param) = found_param else {
                return Vec::new();
            };
            let current = modifiers
                .get(*mod_index)
                .and_then(|m| m.args.get(*arg_index))
                .map(String::as_str)
                .unwrap_or("");
            let actor_hint = infer_actor_character_id(project, root_callee, *receiver_is_var, root_args);
            options_for_param(&param, current, project, actor_hint.as_deref())
        }
        DropdownTarget::AddFluentModifier { current_builder } => {
            let Some(builder) = schema.builder(current_builder) else {
                return Vec::new();
            };
            let existing_methods: std::collections::HashSet<&str> = match draft {
                CommandFields::FluentCall { modifiers, .. } => {
                    modifiers.iter().map(|m| m.method.as_str()).collect()
                }
                _ => std::collections::HashSet::new(),
            };
            let mut methods: Vec<&FluentMethodSchema> = builder
                .methods
                .iter()
                .filter(|m| {
                    if matches!(m.name.as_str(), "await" | "commit")
                        && existing_methods.contains(m.name.as_str())
                    {
                        return false;
                    }
                    if m.property.cardinality == FluentCardinality::Singleton
                        && existing_methods.contains(m.name.as_str())
                    {
                        return false;
                    }
                    true
                })
                .collect();
            methods.sort_by(|a, b| {
                (
                    fluent_group_rank(a.property.group),
                    a.property.order,
                    a.name.as_str(),
                )
                    .cmp(&(
                        fluent_group_rank(b.property.group),
                        b.property.order,
                        b.name.as_str(),
                    ))
            });
            methods
                .into_iter()
                .map(|m| {
                    let sig = if m.params.is_empty() {
                        "()".to_string()
                    } else {
                        format!(
                            "({})",
                            m.params
                                .iter()
                                .map(short_param_kind_name)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    };
                    let nice = fluent_property_display_label(m);
                    DropdownOption {
                        label: if nice.eq_ignore_ascii_case(&m.name) {
                            format!(".{}{sig}", m.name)
                        } else {
                            format!("{nice} · .{}{sig}", m.name)
                        },
                        insert_value: m.name.clone(),
                        detail: m.property.group.to_string(),
                        selected: false,
                    }
                })
                .collect()
        }
        DropdownTarget::AddFluentListItem {
            builder_type,
            method,
        } => {
            let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                ..
            } = draft
            else {
                return Vec::new();
            };
            let Some(ms) = schema
                .builder(builder_type)
                .and_then(|b| b.methods.iter().find(|entry| entry.name == *method))
            else {
                return Vec::new();
            };
            let param0 = ms.params.first().cloned().unwrap_or(FluentParamSchema {
                name: String::new(),
                kind: FluentParamKind::Any,
                optional: false,
                nullable: false,
            });
            let actor_hint =
                infer_actor_character_id(project, root_callee, *receiver_is_var, root_args);
            let mut opts = options_for_param(&param0, "", project, actor_hint.as_deref());
            if opts.is_empty() {
                let def = default_expr_for_kind(&param0.kind, project, actor_hint.as_deref());
                opts.push(DropdownOption {
                    label: def.clone(),
                    insert_value: def,
                    detail: format!(".{method}"),
                    selected: false,
                });
            }
            opts
        }
        DropdownTarget::AwaitTaskTarget => {
            let current = match draft {
                CommandFields::AwaitTask { handle, .. } => handle.trim(),
                _ => "",
            };
            let Some(doc) = project.active_doc() else {
                return Vec::new();
            };
            let cur_cmd = project.selected_command.unwrap_or(doc.commands.len());
            active_task_candidates_before(&doc.commands, cur_cmd)
                .into_iter()
                .map(|cand| DropdownOption {
                    selected: current == cand.handle,
                    label: cand.handle.clone(),
                    insert_value: cand.handle,
                    detail: format!("L{} {}", cand.line, cand.label),
                })
                .collect()
        }
        DropdownTarget::ActionCallee => {
            let current = match draft {
                CommandFields::ActionCall { callee, .. } => callee.trim(),
                _ => "",
            };
            collect_project_functions(project, project.active_tab.as_deref())
                .into_iter()
                .map(|sig| {
                    let params_str = sig
                        .params
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let detail = if sig.is_builtin {
                        format!("builtin -> {}", sig.return_type)
                    } else {
                        sig.source_path
                            .as_deref()
                            .unwrap_or("local")
                            .to_string()
                    };
                    DropdownOption {
                        selected: current == sig.call_name,
                        label: format!("{}({params_str})", sig.call_name),
                        insert_value: sig.call_name,
                        detail,
                    }
                })
                .collect()
        }
        DropdownTarget::ActionArgVar { arg_index } => {
            let current = match draft {
                CommandFields::ActionCall { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_script_variables(project)
                .into_iter()
                .map(|(name, detail)| DropdownOption {
                    selected: current == name,
                    label: name.clone(),
                    insert_value: name,
                    detail,
                })
                .collect()
        }
        DropdownTarget::ActionArgFn { arg_index } => {
            let current = match draft {
                CommandFields::ActionCall { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_project_functions(project, project.active_tab.as_deref())
                .into_iter()
                .map(|sig| {
                    let default_args: Vec<String> = sig
                        .params
                        .iter()
                        .map(|p| default_action_arg_expr(&p.type_name))
                        .collect();
                    let call_expr = format!("{}({})", sig.call_name, default_args.join(", "));
                    DropdownOption {
                        selected: current.starts_with(&format!("{}(", sig.call_name)),
                        label: format!("{}(...)", sig.call_name),
                        insert_value: call_expr,
                        detail: sig.return_type,
                    }
                })
                .collect()
        }
        DropdownTarget::ActionArgUiScreen { arg_index } => {
            let current = match draft {
                CommandFields::ActionCall { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_ui_screen_options(project, current)
        }
        DropdownTarget::ScopedArgUiScreen { arg_index } => {
            let current = match draft {
                CommandFields::ScopedBlock { args, .. } => {
                    args.get(*arg_index).map(String::as_str).unwrap_or("").trim()
                }
                _ => "",
            };
            collect_ui_screen_options(project, current)
        }
        DropdownTarget::FluentReceiverHandle { builder_type } => {
            let current = match draft {
                CommandFields::FluentCall { root_callee, .. } => root_callee.trim(),
                _ => "",
            };
            collect_tracked_handle_options(project, builder_type, current)
        }
        DropdownTarget::ConditionLhs { path } => {
            let current = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    let tree = resolve_condition_tree(condition_draft, project, condition);
                    match tree.node(path) {
                        Some(ConditionNode::Atom(a)) => a.lhs.clone(),
                        _ => String::new(),
                    }
                }
                _ => String::new(),
            };
            let mut opts: Vec<DropdownOption> = collect_script_variables(project)
                .into_iter()
                .map(|(name, detail)| DropdownOption {
                    selected: current.trim() == name,
                    label: name.clone(),
                    insert_value: name,
                    detail,
                })
                .collect();
            for (key, ty) in collect_project_profile_keys(project) {
                let default_val = match ty.as_str() {
                    "Int" => "0",
                    "Float" => "0.0",
                    "String" => "\"\"",
                    _ => "false",
                };
                let expr = format!("profile.read<{ty}>(\"{key}\") ?: {default_val}");
                opts.push(DropdownOption {
                    selected: current.trim() == expr,
                    label: format!("profile[\"{key}\"]"),
                    insert_value: expr,
                    detail: format!("profile {ty}"),
                });
            }
            for q in BUILTIN_CONDITION_QUERIES {
                opts.push(DropdownOption {
                    selected: current.trim() == q.expr,
                    label: q.label.to_string(),
                    insert_value: q.expr.to_string(),
                    detail: q.description.to_string(),
                });
            }
            for sig in collect_project_functions(project, project.active_tab.as_deref()) {
                if matches!(sig.return_type.as_str(), "Bool" | "Int" | "Float" | "String" | "Any") {
                    let default_args: Vec<String> = sig
                        .params
                        .iter()
                        .map(|p| default_action_arg_expr(&p.type_name))
                        .collect();
                    let call_expr = format!("{}({})", sig.call_name, default_args.join(", "));
                    opts.push(DropdownOption {
                        selected: current.trim() == call_expr,
                        label: call_expr.clone(),
                        insert_value: call_expr,
                        detail: format!("fn -> {}", sig.return_type),
                    });
                }
            }
            opts
        }
        DropdownTarget::ConditionOp { path } => {
            let current_op = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    let tree = resolve_condition_tree(condition_draft, project, condition);
                    match tree.node(path) {
                        Some(ConditionNode::Atom(a)) => Some(a.op),
                        _ => None,
                    }
                }
                _ => None,
            };
            ConditionOp::ALL
                .into_iter()
                .map(|op| DropdownOption {
                    selected: current_op == Some(op),
                    label: op.label().to_string(),
                    insert_value: op.label().to_string(),
                    detail: match op {
                        ConditionOp::Truthy => "Bool".to_string(),
                        ConditionOp::IsNull | ConditionOp::IsNotNull => "Null".to_string(),
                        _ => "Compare".to_string(),
                    },
                })
                .collect()
        }
        DropdownTarget::ConditionRhs { path } => {
            let current = match draft {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    let tree = resolve_condition_tree(condition_draft, project, condition);
                    match tree.node(path) {
                        Some(ConditionNode::Atom(a)) => a.rhs.clone(),
                        _ => String::new(),
                    }
                }
                _ => String::new(),
            };
            let mut opts: Vec<DropdownOption> = [
                ("true", "Bool literal"),
                ("false", "Bool literal"),
                ("null", "Null literal"),
                ("0", "Int literal"),
                ("1", "Int literal"),
                ("\"\"", "String literal"),
            ]
            .into_iter()
            .map(|(val, detail)| DropdownOption {
                selected: current.trim() == val,
                label: val.to_string(),
                insert_value: val.to_string(),
                detail: detail.to_string(),
            })
            .collect();
            for (name, detail) in collect_script_variables(project) {
                opts.push(DropdownOption {
                    selected: current.trim() == name,
                    label: name.clone(),
                    insert_value: name,
                    detail,
                });
            }
            opts
        }
        DropdownTarget::None => Vec::new(),
    }
}

fn short_param_kind_name(param: &FluentParamSchema) -> String {
    let base = match &param.kind {
        FluentParamKind::Bool => "Bool".to_string(),
        FluentParamKind::Int => "Int".to_string(),
        FluentParamKind::Float => "Float".to_string(),
        FluentParamKind::Duration => "Duration".to_string(),
        FluentParamKind::String { asset_hint } => match asset_hint {
            AssetHint::Character => "Character".into(),
            AssetHint::CharacterPose => "Pose".into(),
            AssetHint::CharacterMotion => "Motion".into(),
            AssetHint::Texture => "Texture".into(),
            AssetHint::Music => "Music".into(),
            AssetHint::Sfx => "SFX".into(),
            AssetHint::Voice => "Voice".into(),
            AssetHint::Movie => "Movie".into(),
            AssetHint::Stage => "Stage".into(),
            AssetHint::Effect => "Effect".into(),
            AssetHint::Script => "Script".into(),
            AssetHint::None => "String".into(),
        },
        FluentParamKind::Enum { enum_names } => enum_names.join(" | "),
        FluentParamKind::Handle { type_name } => type_name.clone(),
        FluentParamKind::Any => "Any".to_string(),
    };
    if param.optional {
        format!("{base}?")
    } else {
        base
    }
}

fn options_for_param(
    param: &FluentParamSchema,
    current: &str,
    project: &EditorProject,
    actor_char_id: Option<&str>,
) -> Vec<DropdownOption> {
    let schema = story_fluent_schema();
    match &param.kind {
        FluentParamKind::Enum { enum_names } => {
            let mut out = Vec::new();
            for enum_name in enum_names {
                if let Some(en) = schema.enum_schema(enum_name) {
                    for variant in &en.variants {
                        let insert_value = if variant.params.is_empty() {
                            format!(".{}", variant.name)
                        } else {
                            let args: Vec<String> = variant
                                .params
                                .iter()
                                .map(|pk| default_expr_for_kind(pk, project, None))
                                .collect();
                            format!(".{}({})", variant.name, args.join(", "))
                        };
                        out.push(DropdownOption {
                            selected: current.trim() == insert_value
                                || current.trim().starts_with(&format!(".{}(", variant.name)),
                            label: insert_value.clone(),
                            insert_value,
                            detail: enum_name.clone(),
                        });
                    }
                }
            }
            out
        }
        FluentParamKind::Bool => ["true", "false"]
            .into_iter()
            .map(|b| DropdownOption {
                selected: current.trim() == b,
                label: b.to_string(),
                insert_value: b.to_string(),
                detail: "Bool".to_string(),
            })
            .collect(),
        FluentParamKind::String { asset_hint } => {
            let unquoted = current.trim().trim_matches('"');
            match asset_hint {
                AssetHint::Texture => {
                    let q = if project.assets.has_texture_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_texture_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "texture".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Music => {
                    let q = if project.assets.has_audio_id("bgm", unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_music_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "bgm".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Sfx => {
                    let q = if project.assets.has_audio_id("sfx", unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_sfx_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "sfx".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Voice => {
                    let q = if project.assets.has_voice_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_voice_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "voice".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Movie => {
                    let q = if project.assets.has_movie_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_movie_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "movie".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::Character => {
                    let q = if project.assets.has_character_id(unquoted) { "" } else { unquoted };
                    project
                        .assets
                        .matching_character_ids(q, 64)
                        .into_iter()
                        .map(|id| {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(id));
                            DropdownOption {
                                selected: current.trim() == quoted,
                                label: id.to_string(),
                                insert_value: quoted,
                                detail: "character".to_string(),
                            }
                        })
                        .collect()
                }
                AssetHint::CharacterPose => {
                    let mut out = Vec::new();
                    for c in &project.assets.engine_catalog.characters {
                        if let Some(target_char) = actor_char_id
                            && !c.id.eq_ignore_ascii_case(target_char)
                            && !c.display_name.eq_ignore_ascii_case(target_char)
                        {
                            continue;
                        }
                        for pose in &c.poses {
                            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(pose));
                            out.push(DropdownOption {
                                selected: current.trim() == quoted,
                                label: pose.clone(),
                                insert_value: quoted,
                                detail: c.id.clone(),
                            });
                            if out.len() >= 120 {
                                break;
                            }
                        }
                        if out.len() >= 120 {
                            break;
                        }
                    }
                    if out.is_empty() && actor_char_id.is_some() {
                        return options_for_param(param, current, project, None);
                    }
                    out
                }
                AssetHint::CharacterMotion => {
                    collect_character_motion_options(project, actor_char_id, current)
                }
                AssetHint::Script => {
                    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
                    project
                        .documents
                        .keys()
                        .filter(|p| !project.is_ui_script(p))
                        .take(80)
                        .map(|p| {
                            let target_at = EditorProject::format_relative_script_target(active_script, p);
                            DropdownOption {
                                selected: current.trim() == target_at,
                                label: target_at.clone(),
                                insert_value: target_at,
                                detail: p.clone(),
                            }
                        })
                        .collect()
                }
                AssetHint::Stage => discover_project_assets_by_suffix(
                    &project.root,
                    &[".stage.hson", ".glb", ".gltf"],
                    64,
                )
                .into_iter()
                .map(|rel| {
                    let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(&rel));
                    DropdownOption {
                        selected: current.trim() == quoted,
                        label: rel,
                        insert_value: quoted,
                        detail: "stage".to_string(),
                    }
                })
                .collect(),
                AssetHint::Effect => discover_project_assets_by_suffix(
                    &project.root,
                    &[".effect.hson"],
                    64,
                )
                .into_iter()
                .map(|rel| {
                    let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(&rel));
                    DropdownOption {
                        selected: current.trim() == quoted,
                        label: rel,
                        insert_value: quoted,
                        detail: "effect".to_string(),
                    }
                })
                .collect(),
                _ => Vec::new(),
            }
        }
        FluentParamKind::Handle { type_name } => {
            collect_tracked_handle_options(project, type_name, current.trim())
        }
        FluentParamKind::Int | FluentParamKind::Float | FluentParamKind::Duration | FluentParamKind::Any => {
            Vec::new()
        }
    }
}

fn collect_character_motion_options(
    project: &EditorProject,
    actor_char_id: Option<&str>,
    current: &str,
) -> Vec<DropdownOption> {
    let mut out = Vec::new();
    let mut matched_kind: Option<&str> = None;
    for c in &project.assets.engine_catalog.characters {
        if let Some(target_char) = actor_char_id
            && !c.id.eq_ignore_ascii_case(target_char)
            && !c.display_name.eq_ignore_ascii_case(target_char)
        {
            continue;
        }
        matched_kind = Some(c.kind.as_str());
        for motion in &c.motions {
            let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(motion));
            out.push(DropdownOption {
                selected: current.trim() == quoted,
                label: motion.clone(),
                insert_value: quoted,
                detail: format!("{} ({})", c.id, c.kind),
            });
            if out.len() >= 120 {
                break;
            }
        }
        if out.len() >= 120 {
            break;
        }
    }
    if out.is_empty() && actor_char_id.is_some() && matched_kind != Some("layered2d") {
        // Fall back to all project character motions if target actor had none declared yet.
        for c in &project.assets.engine_catalog.characters {
            for motion in &c.motions {
                let quoted = format!("\"{}\"", crate::model::command_list::escape_hks_string(motion));
                out.push(DropdownOption {
                    selected: current.trim() == quoted,
                    label: motion.clone(),
                    insert_value: quoted,
                    detail: format!("{} ({})", c.id, c.kind),
                });
                if out.len() >= 64 {
                    break;
                }
            }
        }
    }
    if out.is_empty() || matched_kind == Some("layered2d") {
        for (preset, desc) in [
            ("breathe", "2D procedural breathing"),
            ("bob", "2D procedural bobbing"),
        ] {
            let quoted = format!("\"{preset}\"");
            if !out.iter().any(|o| o.insert_value == quoted) {
                out.push(DropdownOption {
                    selected: current.trim() == quoted,
                    label: preset.to_string(),
                    insert_value: quoted,
                    detail: desc.to_string(),
                });
            }
        }
    }
    out
}

fn infer_actor_character_id(
    project: &EditorProject,
    root_callee: &str,
    receiver_is_var: bool,
    root_args: &[String],
) -> Option<String> {
    project.resolve_actor_character_id(
        project.active_tab.as_deref(),
        root_callee,
        receiver_is_var,
        root_args,
    )
}

fn default_expr_for_kind(
    kind: &FluentParamKind,
    project: &EditorProject,
    actor_char_id: Option<&str>,
) -> String {
    let schema = story_fluent_schema();
    match kind {
        FluentParamKind::Bool => "false".into(),
        FluentParamKind::Int => "0".into(),
        FluentParamKind::Float => "1.0".into(),
        FluentParamKind::Duration => "0.5s".into(),
        FluentParamKind::String { asset_hint } => match asset_hint {
            AssetHint::CharacterPose => project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| {
                    actor_char_id
                        .map(|t| c.id.eq_ignore_ascii_case(t) || c.display_name.eq_ignore_ascii_case(t))
                        .unwrap_or(true)
                })
                .and_then(|c| c.poses.first())
                .map(|p| format!("\"{}\"", crate::model::command_list::escape_hks_string(p)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::CharacterMotion => project
                .assets
                .engine_catalog
                .characters
                .iter()
                .find(|c| {
                    actor_char_id
                        .map(|t| c.id.eq_ignore_ascii_case(t) || c.display_name.eq_ignore_ascii_case(t))
                        .unwrap_or(true)
                })
                .and_then(|c| c.motions.first())
                .map(|m| format!("\"{}\"", crate::model::command_list::escape_hks_string(m)))
                .unwrap_or_else(|| "\"breathe\"".into()),
            AssetHint::Texture => project
                .assets
                .matching_texture_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Music => project
                .assets
                .matching_music_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Sfx => project
                .assets
                .matching_sfx_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Voice => project
                .assets
                .matching_voice_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Movie => project
                .assets
                .matching_movie_ids("", 1)
                .first()
                .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
                .unwrap_or_else(|| "\"\"".into()),
            AssetHint::Stage => discover_project_assets_by_suffix(
                &project.root,
                &[".stage.hson", ".glb", ".gltf"],
                1,
            )
            .first()
            .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
            .unwrap_or_else(|| "\"room.stage.hson\"".into()),
            AssetHint::Effect => discover_project_assets_by_suffix(
                &project.root,
                &[".effect.hson"],
                1,
            )
            .first()
            .map(|id| format!("\"{}\"", crate::model::command_list::escape_hks_string(id)))
            .unwrap_or_else(|| "\"effect\"".into()),
            _ => "\"\"".into(),
        },
        FluentParamKind::Enum { enum_names } => enum_names
            .first()
            .and_then(|en| schema.enum_schema(en))
            .and_then(|en| en.variants.first())
            .map(|v| {
                if v.params.is_empty() {
                    format!(".{}", v.name)
                } else {
                    let args: Vec<String> = v
                        .params
                        .iter()
                        .map(|pk| default_expr_for_kind(pk, project, None))
                        .collect();
                    format!(".{}({})", v.name, args.join(", "))
                }
            })
            .unwrap_or_else(|| ".".into()),
        FluentParamKind::Handle { type_name } => {
            if type_name == "PostProcess" {
                ".identity".into()
            } else {
                collect_tracked_handle_options(project, type_name, "")
                    .into_iter()
                    .next()
                    .map(|o| o.insert_value)
                    .unwrap_or_else(|| match type_name.as_str() {
                        "Stage" => "room".into(),
                        "Countdown" => "timer".into(),
                        "MountedUi" => "hud".into(),
                        "MovieOperation" => "movie_op".into(),
                        "Actor" => "actor".into(),
                        _ => "handle".into(),
                    })
            }
        }
        FluentParamKind::Any => "\"\"".into(),
    }
}

fn dismiss_dropdown_on_context_or_input(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_root: Query<Entity, With<InspectorDropdownRoot>>,
    state: Res<InspectorState>,
    project: Res<EditorProject>,
    mut dropdown: ResMut<InspectorDropdownState>,
) {
    if !dropdown.open {
        dropdown.just_opened = false;
        return;
    }
    if dropdown.just_opened {
        dropdown.just_opened = false;
        return;
    }
    let context_changed = dropdown.last_tab != state.tab
        || dropdown.last_selected_command != project.selected_command
        || dropdown.last_active_script != project.active_tab;
    if context_changed || keys.just_pressed(KeyCode::Escape) {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
        return;
    }
    if mouse.just_pressed(MouseButton::Left) {
        let Ok(root_ent) = q_root.single() else {
            return;
        };
        let inside_dropdown = hover_map.values().any(|map| {
            map.keys().any(|&ent| {
                ent == root_ent || parents.iter_ancestors(ent).any(|anc| anc == root_ent)
            })
        });
        if !inside_dropdown {
            dropdown.open = false;
            dropdown.revision = dropdown.revision.wrapping_add(1);
        }
    }
}

const DROPDOWN_FILTER_THRESHOLD: usize = 8;

fn filter_dropdown_indices(items: &[DropdownOption], filter: &str) -> Vec<usize> {
    let q = filter.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (0..items.len()).collect();
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.label.to_ascii_lowercase().contains(&q)
                || item.detail.to_ascii_lowercase().contains(&q)
                || item.insert_value.to_ascii_lowercase().contains(&q)
        })
        .map(|(idx, _)| idx)
        .collect()
}

fn compute_dropdown_popup_rect(
    item_count: usize,
    anchor_below: Vec2,
    anchor_above_y: f32,
    anchor_width: f32,
    win_size: Vec2,
) -> (f32, f32, f32, bool) {
    let has_filter = item_count > DROPDOWN_FILTER_THRESHOLD;
    let list_h = ((item_count.min(9) as f32) * 26.0 + 4.0).min(256.0);
    let est_h = list_h + if has_filter { 34.0 } else { 0.0 } + 10.0;
    let width = anchor_width.clamp(210.0, 320.0);
    let x = anchor_below.x.clamp(8.0, (win_size.x - width - 8.0).max(8.0));
    let y = if anchor_below.y + est_h > win_size.y - 12.0 {
        (anchor_above_y - est_h).max(8.0)
    } else {
        anchor_below.y.max(8.0)
    };
    let y = y.clamp(8.0, (win_size.y - est_h - 8.0).max(8.0));
    (x, y, width, has_filter)
}

fn on_dropdown_filter_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_input: Query<&EditableText, With<InspectorDropdownFilterInput>>,
    mut dropdown: ResMut<InspectorDropdownState>,
) {
    if !dropdown.open || focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok(editable) = q_input.get(change.event_target()) else {
        return;
    };
    let next = editable.value().to_string();
    if dropdown.filter != next {
        dropdown.filter = next;
        dropdown.list_revision = dropdown.list_revision.wrapping_add(1);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn rebuild_dropdown_overlay_on_change(
    mut commands: Commands,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut focus: ResMut<InputFocus>,
    mut dropdown: ResMut<InspectorDropdownState>,
    mut q_root: Query<&mut Node, (With<InspectorDropdownRoot>, Without<InspectorDropdownFilterRow>)>,
    mut q_filter_row: Query<
        &mut Node,
        (With<InspectorDropdownFilterRow>, Without<InspectorDropdownRoot>),
    >,
    mut q_filter_input: Query<(Entity, &mut EditableText), With<InspectorDropdownFilterInput>>,
    mut q_scroll: Query<&mut ScrollPosition, With<InspectorDropdownScrollArea>>,
    q_list_body: Query<Entity, With<InspectorDropdownListBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let rev_changed = dropdown.last_built_revision != dropdown.revision;
    let list_changed = dropdown.last_built_list_revision != dropdown.list_revision;
    if !rev_changed && !list_changed {
        return;
    }
    dropdown.last_built_revision = dropdown.revision;
    dropdown.last_built_list_revision = dropdown.list_revision;

    let Ok(mut style) = q_root.single_mut() else {
        return;
    };
    let Ok(list_body) = q_list_body.single() else {
        return;
    };

    if !dropdown.open || dropdown.items.is_empty() {
        commands.entity(list_body).despawn_children();
        if let Ok(mut scroll) = q_scroll.single_mut() {
            scroll.y = 0.0;
        }
        if let Ok((input_ent, _)) = q_filter_input.single_mut()
            && focus.get() == Some(input_ent)
        {
            focus.clear();
        }
        style.display = Display::None;
        redraw.write(RequestRedraw);
        return;
    }

    if rev_changed {
        let win_size = windows
            .single()
            .map(|w| Vec2::new(w.width(), w.height()))
            .unwrap_or(Vec2::new(1540.0, 920.0));
        let (x, y, width, has_filter) = compute_dropdown_popup_rect(
            dropdown.items.len(),
            dropdown.anchor_below,
            dropdown.anchor_above_y,
            dropdown.anchor_width,
            win_size,
        );
        style.left = px(x);
        style.top = px(y);
        style.width = px(width);
        style.display = Display::Flex;

        if let Ok(mut filter_style) = q_filter_row.single_mut() {
            filter_style.display = if has_filter {
                Display::Flex
            } else {
                Display::None
            };
        }
        if let Ok((_, mut editable)) = q_filter_input.single_mut()
            && editable.value() != ""
        {
            editable.queue_edit(TextEdit::SelectAll);
            editable.queue_edit(TextEdit::Backspace);
        }
    }

    commands.entity(list_body).despawn_children();
    if let Ok(mut scroll) = q_scroll.single_mut() {
        scroll.y = 0.0;
    }
    redraw.write(RequestRedraw);

    let visible_indices = filter_dropdown_indices(&dropdown.items, &dropdown.filter);
    if visible_indices.is_empty() {
        let empty = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    padding: UiRect::axes(px(8), px(6)),
                }
                Children [
                    Text("No matching items")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            })
            .id();
        commands.entity(list_body).add_child(empty);
        return;
    }

    for idx in visible_indices {
        let item = &dropdown.items[idx];
        let bg = if item.selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
        let label = item.label.clone();
        let detail = item.detail.clone();
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(8),
                    padding: UiRect::axes(px(8), px(4)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({bg})
                DropdownOptionItem { index: {idx} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dropdown_option_over)
                on(on_dropdown_option_out)
                on(on_dropdown_option_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Text({detail})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(list_body).add_child(row);
    }
}

fn on_dropdown_option_over(
    over: On<PointerOver>,
    dropdown: Res<InspectorDropdownState>,
    mut q_rows: Query<(&DropdownOptionItem, &mut BackgroundColor)>,
) {
    if let Ok((item, mut bg)) = q_rows.get_mut(over.event_target())
        && dropdown.items.get(item.index).is_some_and(|opt| !opt.selected)
    {
        bg.0 = colors::ROW_HOVER;
    }
}

fn on_dropdown_option_out(
    out: On<PointerOut>,
    dropdown: Res<InspectorDropdownState>,
    mut q_rows: Query<(&DropdownOptionItem, &mut BackgroundColor)>,
) {
    if let Ok((item, mut bg)) = q_rows.get_mut(out.event_target()) {
        let selected = dropdown.items.get(item.index).is_some_and(|opt| opt.selected);
        bg.0 = if selected {
            colors::ROW_SELECTED_BG
        } else {
            Color::NONE
        };
    }
}

fn on_dropdown_option_press(
    mut press: On<PointerPress>,
    q_rows: Query<&DropdownOptionItem>,
    mut dropdown: ResMut<InspectorDropdownState>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(row) = q_rows.get(press.event_target()) else {
        return;
    };
    let Some(opt) = dropdown.items.get(row.index).cloned() else {
        return;
    };
    let target = dropdown.target.clone();
    dropdown.open = false;
    dropdown.revision = dropdown.revision.wrapping_add(1);
    press.propagate(false);

    let Some(draft) = state.draft.as_mut() else {
        return;
    };
    let schema = story_fluent_schema();
    match target {
        DropdownTarget::BackgroundTransition => {
            if let CommandFields::Background { transition, .. } = draft {
                *transition = opt.insert_value;
            }
        }
        DropdownTarget::DialogueSpeaker => {
            if let CommandFields::Dialogue { speaker, .. } = draft {
                *speaker = opt.insert_value;
            }
        }
        DropdownTarget::CharacterQuickMotion | DropdownTarget::CharacterQuickPlay => {
            let is_play = matches!(target, DropdownTarget::CharacterQuickPlay);
            if !matches!(draft, CommandFields::FluentCall { .. })
                && let Some(promoted) = promote_to_fluent_call(draft)
            {
                *draft = promoted;
            }
            if let CommandFields::FluentCall { modifiers, .. } = draft {
                let new_mod = if opt.insert_value == "__stopMotion__" {
                    FluentModifierCall {
                        method: "stopMotion".to_string(),
                        args: Vec::new(),
                    }
                } else {
                    FluentModifierCall {
                        method: if is_play { "play" } else { "motion" }.to_string(),
                        args: vec![opt.insert_value],
                    }
                };
                insert_fluent_modifier_smart(modifiers, new_mod, false);
            }
        }
        DropdownTarget::FluentRootArg { arg_index } => {
            if let CommandFields::FluentCall { root_args, .. } = draft
                && let Some(slot) = root_args.get_mut(arg_index)
            {
                *slot = opt.insert_value;
            }
        }
        DropdownTarget::FluentModifierArg {
            mod_index,
            arg_index,
        } => {
            if let CommandFields::FluentCall { modifiers, .. } = draft
                && let Some(m) = modifiers.get_mut(mod_index)
                && let Some(slot) = m.args.get_mut(arg_index)
            {
                *slot = opt.insert_value;
            }
        }
        DropdownTarget::AddFluentModifier { current_builder } => {
            if !matches!(draft, CommandFields::FluentCall { .. })
                && let Some(promoted) = promote_to_fluent_call(draft)
            {
                *draft = promoted;
            }
            if let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                modifiers,
                ..
            } = draft
                && let Some(builder) = schema.builder(&current_builder)
                && let Some(ms) = builder.methods.iter().find(|entry| entry.name == opt.insert_value)
            {
                let actor_hint = infer_actor_character_id(
                    &project,
                    root_callee,
                    *receiver_is_var,
                    root_args,
                );
                let default_args = default_fluent_method_args(ms, &project, actor_hint.as_deref());
                let new_mod = FluentModifierCall {
                    method: ms.name.clone(),
                    args: default_args,
                };
                match ms.property.cardinality {
                    FluentCardinality::ExclusiveGroup(gk) => {
                        let group_methods: Vec<String> = builder
                            .methods
                            .iter()
                            .filter(|entry| {
                                entry.property.cardinality == FluentCardinality::ExclusiveGroup(gk)
                            })
                            .map(|entry| entry.name.clone())
                            .collect();
                        set_fluent_exclusive_group_modifier(modifiers, &group_methods, Some(new_mod));
                    }
                    FluentCardinality::OrderedList => {
                        insert_fluent_modifier_smart(modifiers, new_mod, true);
                    }
                    _ => {
                        insert_fluent_modifier_smart(modifiers, new_mod, false);
                    }
                }
            }
        }
        DropdownTarget::AddFluentListItem {
            builder_type,
            method,
        } => {
            if let CommandFields::FluentCall {
                root_callee,
                receiver_is_var,
                root_args,
                modifiers,
                ..
            } = draft
            {
                let mut args = vec![opt.insert_value];
                if let Some(ms) = schema
                    .builder(&builder_type)
                    .and_then(|b| b.methods.iter().find(|entry| entry.name == method))
                {
                    let actor_hint = infer_actor_character_id(
                        &project,
                        root_callee,
                        *receiver_is_var,
                        root_args,
                    );
                    for p in ms.params.iter().skip(1).filter(|p| !p.optional) {
                        args.push(default_expr_for_kind(
                            &p.kind,
                            &project,
                            actor_hint.as_deref(),
                        ));
                    }
                }
                let new_mod = FluentModifierCall { method, args };
                insert_fluent_modifier_smart(modifiers, new_mod, true);
            }
        }
        DropdownTarget::AwaitTaskTarget => {
            if let CommandFields::AwaitTask { handle, .. } = draft {
                *handle = opt.insert_value;
            }
        }
        DropdownTarget::ActionCallee => {
            if let CommandFields::ActionCall { callee, args, .. } = draft {
                *callee = opt.insert_value.clone();
                if let Some(sig) = collect_project_functions(&project, project.active_tab.as_deref())
                    .into_iter()
                    .find(|s| s.call_name == opt.insert_value)
                {
                    let target_count = sig.params.len();
                    while args.len() < target_count {
                        let p = &sig.params[args.len()];
                        args.push(default_action_arg_expr(&p.type_name));
                    }
                }
            }
        }
        DropdownTarget::ActionArgVar { arg_index }
        | DropdownTarget::ActionArgFn { arg_index }
        | DropdownTarget::ActionArgUiScreen { arg_index } => {
            if let CommandFields::ActionCall { args, .. } = draft
                && let Some(slot) = args.get_mut(arg_index)
            {
                *slot = opt.insert_value;
            }
        }
        DropdownTarget::ScopedArgUiScreen { arg_index } => {
            if let CommandFields::ScopedBlock { args, .. } = draft {
                while args.len() <= arg_index {
                    args.push(String::new());
                }
                args[arg_index] = opt.insert_value;
            }
        }
        DropdownTarget::FluentReceiverHandle { .. } => {
            if let CommandFields::FluentCall { root_callee, .. } = draft {
                *root_callee = opt.insert_value;
            }
        }
        DropdownTarget::ConditionLhs { path } => {
            let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) else {
                return;
            };
            let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
            if let Some(ConditionNode::Atom(a)) = tree.node_mut(&path) {
                a.lhs = opt.insert_value;
                commit_condition_tree_edit(&mut state, &mut project, tree, true);
            }
            return;
        }
        DropdownTarget::ConditionOp { path } => {
            let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) else {
                return;
            };
            if let Some(new_op) = ConditionOp::ALL
                .into_iter()
                .find(|op| op.label() == opt.insert_value)
            {
                let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
                if let Some(ConditionNode::Atom(a)) = tree.node_mut(&path) {
                    a.op = new_op;
                    if !new_op.takes_rhs() {
                        a.rhs.clear();
                    } else if a.rhs.trim().is_empty() {
                        a.rhs = if a.lhs.contains("<Bool>") {
                            "true".to_string()
                        } else if a.lhs.contains("<String>") {
                            "\"\"".to_string()
                        } else {
                            "0".to_string()
                        };
                    }
                    commit_condition_tree_edit(&mut state, &mut project, tree, true);
                }
            }
            return;
        }
        DropdownTarget::ConditionRhs { path } => {
            let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            }) else {
                return;
            };
            let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
            if let Some(ConditionNode::Atom(a)) = tree.node_mut(&path) {
                a.rhs = opt.insert_value;
                commit_condition_tree_edit(&mut state, &mut project, tree, true);
            }
            return;
        }
        DropdownTarget::None => return,
    }

    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
}

fn on_play_from_selected_command(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    let Some(path) = project.active_tab.clone() else {
        return;
    };
    if project.is_ui_script(&path)
        || project
            .documents
            .get(&path)
            .is_some_and(|d| crate::model::graph::is_library_module(&d.source))
    {
        project.log_warn("Select a playable story .hks script (not UI or module) to run directly");
        project.bump();
        return;
    }
    let target_line = project.selected_command_item().map(|c| c.line);
    preview_req.write(PreviewLaunchRequest {
        script_path: Some(path),
        target_line,
    });
}

fn parse_condition_tree_or_raw(condition: &str) -> crate::model::ConditionTree {
    parse_condition_tree(condition).unwrap_or_else(|| crate::model::ConditionTree {
        root: ConditionNode::Raw(condition.trim().to_string()),
    })
}

fn resolve_condition_tree(
    cache: Option<&ConditionDraftCache>,
    project: &EditorProject,
    condition: &str,
) -> crate::model::ConditionTree {
    if let Some(cached) = cache
        && cached.script == project.active_tab
        && cached.cmd_idx == project.selected_command
        && cached.synced_hks.trim() == condition.trim()
    {
        return cached.tree.clone();
    }
    parse_condition_tree_or_raw(condition)
}

fn active_condition_tree(
    state: &InspectorState,
    project: &EditorProject,
    condition: &str,
) -> crate::model::ConditionTree {
    resolve_condition_tree(state.condition_draft.as_ref(), project, condition)
}

fn commit_condition_tree_edit(
    state: &mut InspectorState,
    project: &mut EditorProject,
    tree: crate::model::ConditionTree,
    rebuild_ui: bool,
) -> String {
    let next_cond = serialize_condition_tree(&tree);
    let mut hks_changed = false;
    if let Some(draft) = state.draft.as_mut()
        && let CommandFields::If { condition, .. } | CommandFields::While { condition } = draft
        && *condition != next_cond
    {
        *condition = next_cond.clone();
        hks_changed = true;
    }
    state.condition_draft = Some(ConditionDraftCache {
        script: project.active_tab.clone(),
        cmd_idx: project.selected_command,
        synced_hks: next_cond.clone(),
        tree,
    });
    if rebuild_ui {
        state.condition_draft_revision = state.condition_draft_revision.wrapping_add(1);
    }
    if hks_changed && let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    next_cond
}

/// Scans project scripts for `profile.read<T>("key")` and `profile.write("key", ...)` keys
/// so the Condition Rule Builder can suggest existing profile flags directly.
fn collect_project_profile_keys(project: &EditorProject) -> Vec<(String, String)> {
    let mut keys: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (path, doc) in &project.documents {
        if project.is_ui_script(path) {
            continue;
        }
        let src = doc.source.as_str();
        let mut cursor = 0usize;
        while let Some(rel) = src[cursor..].find("profile.") {
            let start = cursor + rel + "profile.".len();
            let rest = &src[start..];
            if let Some(after_read) = rest.strip_prefix("read") {
                let mut ty = "Bool".to_string();
                let mut inner = after_read.trim_start();
                if let Some(after_lt) = inner.strip_prefix('<')
                    && let Some(gt) = after_lt.find('>')
                {
                    let parsed_ty = after_lt[..gt].trim();
                    if matches!(parsed_ty, "Bool" | "Int" | "Float" | "String") {
                        ty = parsed_ty.to_string();
                    }
                    inner = after_lt[gt + 1..].trim_start();
                }
                if let Some(after_lp) = inner.strip_prefix('(') {
                    let after_lp = after_lp.trim_start();
                    if let Some(after_q) = after_lp.strip_prefix('"')
                        && let Some(end_q) = after_q.find('"')
                    {
                        let key = after_q[..end_q].trim();
                        if !key.is_empty() {
                            keys.entry(key.to_string()).or_insert(ty);
                        }
                    }
                }
            } else if let Some(after_write) = rest.strip_prefix("write") {
                let inner = after_write.trim_start();
                if let Some(after_lp) = inner.strip_prefix('(') {
                    let after_lp = after_lp.trim_start();
                    if let Some(after_q) = after_lp.strip_prefix('"')
                        && let Some(end_q) = after_q.find('"')
                    {
                        let key = after_q[..end_q].trim();
                        let val_rest = after_q[end_q + 1..]
                            .trim_start()
                            .strip_prefix(',')
                            .map(str::trim_start)
                            .unwrap_or("");
                        let ty = if val_rest.starts_with('"') {
                            "String"
                        } else if val_rest.starts_with("true") || val_rest.starts_with("false") {
                            "Bool"
                        } else if val_rest
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit() || c == '-')
                        {
                            if val_rest
                                .chars()
                                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                                .any(|c| c == '.')
                            {
                                "Float"
                            } else {
                                "Int"
                            }
                        } else {
                            "Bool"
                        };
                        if !key.is_empty() {
                            keys.entry(key.to_string()).or_insert_with(|| ty.to_string());
                        }
                    }
                }
            }
            cursor = start;
        }
    }
    keys.into_iter().collect()
}

fn collect_script_variables(project: &EditorProject) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut module_aliases: Vec<(String, String)> = Vec::new();
    if let Some(doc) = project.active_doc() {
        for item in &doc.commands {
            match &item.fields {
                CommandFields::Variable {
                    global,
                    name,
                    mutable,
                    expr,
                    ..
                } if !name.trim().is_empty() => {
                    let n = name.trim().to_string();
                    let trimmed_expr = expr.trim();
                    if trimmed_expr.starts_with('@') {
                        module_aliases.push((n.clone(), trimmed_expr.to_string()));
                    } else if seen.insert(n.clone()) {
                        let detail = match (*global, *mutable) {
                            (true, true) => "global var",
                            (true, false) => "global let",
                            (false, true) => "local var",
                            (false, false) => "local let",
                        };
                        out.push((n, detail.into()));
                    }
                }
                CommandFields::Assign { target, .. } if !target.trim().is_empty() => {
                    let n = target.trim().to_string();
                    if seen.insert(n.clone()) {
                        out.push((n, "assigned".into()));
                    }
                }
                _ => {}
            }
        }
    }
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    for (path, doc) in &project.documents {
        if project.is_ui_script(path) {
            continue;
        }
        let Ok(prog) = hiraku_script::parse_program(&doc.source) else {
            continue;
        };
        let mod_ref = EditorProject::format_relative_script_target(active_script, path);
        let root_ref = format!("@root.{}", path.trim_end_matches(".hks").replace('/', "."));
        let matching_aliases: Vec<&str> = module_aliases
            .iter()
            .filter(|(_, target)| target == &mod_ref || target == &root_ref)
            .map(|(alias, _)| alias.as_str())
            .collect();
        for stmt in &prog.statements {
            if let hiraku_script::ast::Stmt::Global { name, mutable, .. } = stmt {
                let kind_lbl = if *mutable { "global var" } else { "global let" };
                for alias in &matching_aliases {
                    let qualified = format!("{alias}.{name}");
                    if seen.insert(qualified.clone()) {
                        out.push((qualified, format!("{kind_lbl} ({path})")));
                    }
                }
                if path == active_script && seen.insert(name.clone()) {
                    out.push((name.clone(), format!("{kind_lbl} ({path})")));
                } else if matching_aliases.is_empty() {
                    let direct = format!("{mod_ref}.{name}");
                    if seen.insert(direct.clone()) {
                        out.push((direct, format!("{kind_lbl} ({path})")));
                    }
                }
            }
        }
    }
    out
}

fn on_toggle_raw_condition_mode(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.raw_condition_mode = !state.raw_condition_mode;
    press.propagate(false);
}

fn on_toggle_condition_popout_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.condition_popout_open = !state.condition_popout_open;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_close_condition_popout_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut drag: ResMut<ConditionDragState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.condition_popout_open = false;
    drag.active = None;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_condition_popout_backdrop_press(
    mut press: On<PointerPress>,
    mut state: ResMut<InspectorState>,
    mut drag: ResMut<ConditionDragState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    state.condition_popout_open = false;
    drag.active = None;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn swallow_popout_panel_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_condition_action_press(
    mut press: On<PointerPress>,
    q_btns: Query<&ConditionActionBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(action) = q_btns.get(press.event_target()).cloned() else {
        return;
    };
    let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
        CommandFields::If { condition, .. } | CommandFields::While { condition } => {
            Some(condition.clone())
        }
        _ => None,
    }) else {
        return;
    };
    let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
    match action {
        ConditionActionBtn::ToggleCombinator(path) => {
            tree.toggle_combinator(&path);
        }
        ConditionActionBtn::ToggleNegate(path) => {
            tree.toggle_negated(&path);
        }
        ConditionActionBtn::AddAtom {
            parent_path,
            promote_combinator,
        } => {
            tree.add_child(
                &parent_path,
                ConditionNode::Atom(ConditionAtom::default()),
                promote_combinator,
            );
        }
        ConditionActionBtn::AddGroup {
            parent_path,
            combinator,
        } => {
            // Create a clean empty container in the Editor's in-memory draft tree.
            // Empty containers are skipped during `.hks` serialization so the script stays
            // valid while the user drags existing rules in or clicks `+ Rule`.
            let group = ConditionNode::Group {
                combinator,
                negated: false,
                children: Vec::new(),
            };
            let promote_comb = combinator.toggle();
            tree.add_child(&parent_path, group, promote_comb);
        }
        ConditionActionBtn::RemoveNode(path) => {
            tree.remove_node(&path);
        }
    }
    commit_condition_tree_edit(&mut state, &mut project, tree, true);
    press.propagate(false);
}

#[allow(clippy::too_many_arguments)]
fn rebuild_condition_popout_on_change(
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    keys: Res<ButtonInput<KeyCode>>,
    dropdown: Res<InspectorDropdownState>,
    drag: Res<ConditionDragState>,
    project: Res<EditorProject>,
    mut state: ResMut<InspectorState>,
    mut q_root: Query<&mut Node, With<ConditionPopoutModalRoot>>,
    mut q_scroll: Query<&mut ScrollPosition, With<ConditionPopoutScrollArea>>,
    q_body: Query<Entity, With<ConditionPopoutBody>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let in_story = workspace_tab
        .as_deref()
        .copied()
        .unwrap_or(WorkbenchWorkspaceTab::Story)
        == WorkbenchWorkspaceTab::Story;

    if state.condition_popout_open
        && keys.just_pressed(KeyCode::Escape)
        && !dropdown.open
        && drag.active.is_none()
    {
        state.condition_popout_open = false;
        redraw.write(RequestRedraw);
    }

    let condition_opt = if in_story && state.condition_popout_open {
        match state.draft.as_ref() {
            Some(CommandFields::If { condition, .. } | CommandFields::While { condition }) => {
                Some(condition.clone())
            }
            _ => None,
        }
    } else {
        None
    };

    if condition_opt.is_none() && state.condition_popout_open {
        state.condition_popout_open = false;
    }

    let Ok(mut root_node) = q_root.single_mut() else {
        return;
    };
    let should_show = condition_opt.is_some();
    let desired_display = if should_show {
        Display::Flex
    } else {
        Display::None
    };
    let visibility_changed = root_node.display != desired_display;
    if visibility_changed {
        root_node.display = desired_display;
        redraw.write(RequestRedraw);
    }

    if !should_show {
        if visibility_changed && let Ok(body_ent) = q_body.single() {
            commands.entity(body_ent).despawn_children();
        }
        return;
    }

    let needs_rebuild = visibility_changed
        || state.last_popout_revision != project.revision
        || state.last_popout_raw_mode != state.raw_condition_mode
        || state.last_popout_selected_cmd != project.selected_command
        || state.last_popout_draft_revision != state.condition_draft_revision;
    if !needs_rebuild {
        return;
    }

    if visibility_changed && let Ok(mut scroll_pos) = q_scroll.single_mut() {
        scroll_pos.y = 0.0;
    }

    state.last_popout_revision = project.revision;
    state.last_popout_raw_mode = state.raw_condition_mode;
    state.last_popout_selected_cmd = project.selected_command;
    state.last_popout_draft_revision = state.condition_draft_revision;
    redraw.write(RequestRedraw);

    let Ok(body_ent) = q_body.single() else {
        return;
    };
    commands.entity(body_ent).despawn_children();
    if let Some(condition) = condition_opt {
        let cond_tree = active_condition_tree(&state, &project, &condition);
        spawn_condition_editor_into(
            &mut commands,
            body_ent,
            &condition,
            &cond_tree,
            state.raw_condition_mode,
            true,
        );
        state.pending_text_seed = true;
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_condition_popout_scroll(
    hover_map: Res<HoverMap>,
    state: Res<InspectorState>,
    dropdown: Res<InspectorDropdownState>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    q_dropdown_root: Query<Entity, With<InspectorDropdownRoot>>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        (
            With<ConditionPopoutScrollArea>,
            Without<ConditionPopoutBody>,
        ),
    >,
    q_body: Query<
        &ComputedNode,
        (
            With<ConditionPopoutBody>,
            Without<ConditionPopoutScrollArea>,
        ),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.condition_popout_open {
        return;
    }
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    if dropdown.open
        && let Ok(dd_root) = q_dropdown_root.single()
        && hover_map.values().any(|map| {
            map.keys()
                .any(|&ent| ent == dd_root || parents.iter_ancestors(ent).any(|a| a == dd_root))
        })
    {
        return;
    }
    let Ok((scroll_ent, scroll_comp, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys()
            .any(|&ent| ent == scroll_ent || parents.iter_ancestors(ent).any(|a| a == scroll_ent))
    });
    if hovered {
        let viewport_h = (scroll_comp.size().y * scroll_comp.inverse_scale_factor() - 24.0).max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            redraw.write(RequestRedraw);
        }
    }
}

fn on_condition_drag_handle_press(
    mut press: On<PointerPress>,
    q_handles: Query<&ConditionDragHandle>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut drag: ResMut<ConditionDragState>,
    mut dropdown: ResMut<InspectorDropdownState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(handle) = q_handles.get(press.event_target()) else {
        return;
    };
    if handle.path.is_empty() {
        return;
    }
    let press_pos = windows
        .single()
        .ok()
        .and_then(Window::cursor_position)
        .unwrap_or(Vec2::ZERO);
    if dropdown.open {
        dropdown.open = false;
        dropdown.revision = dropdown.revision.wrapping_add(1);
    }
    drag.active = Some(ActiveConditionDrag {
        src_path: handle.path.clone(),
        label: handle.label.clone(),
        is_group: handle.is_group,
        in_popout: handle.in_popout,
        press_pos,
        dragging: false,
        drop_target: None,
    });
    redraw.write(RequestRedraw);
    press.propagate(false);
}

/// Computes the best drop target for a dragged condition node given all visible drop nodes' screen rects.
fn compute_condition_drop_target(
    cursor: Vec2,
    src_path: &[usize],
    nodes: &[(Vec<usize>, bool, Rect)],
) -> Option<(ConditionDropKind, Rect)> {
    // Filter out self and descendants of src_path so cycles are impossible.
    let valid: Vec<&(Vec<usize>, bool, Rect)> = nodes
        .iter()
        .filter(|(path, _, _)| path.as_slice() != src_path && !path.starts_with(src_path))
        .collect();

    // 1. Find the deepest node whose rect contains cursor (with slight horizontal forgiveness).
    let mut best_hit: Option<&(Vec<usize>, bool, Rect)> = None;
    for candidate in &valid {
        let (_, _, rect) = *candidate;
        if cursor.x >= rect.min.x - 16.0
            && cursor.x <= rect.max.x + 16.0
            && cursor.y >= rect.min.y - 3.0
            && cursor.y <= rect.max.y + 3.0
        {
            match best_hit {
                None => best_hit = Some(*candidate),
                Some(prev) if candidate.0.len() >= prev.0.len() => best_hit = Some(*candidate),
                _ => {}
            }
        }
    }

    if let Some((path, is_group, rect)) = best_hit {
        if !*is_group && !path.is_empty() {
            let parent_path = path[..path.len() - 1].to_vec();
            let idx = *path.last().unwrap();
            if cursor.y < rect.center().y {
                return Some((
                    ConditionDropKind::BeforeSibling {
                        parent_path,
                        index: idx,
                    },
                    *rect,
                ));
            } else {
                return Some((
                    ConditionDropKind::AfterSibling {
                        parent_path,
                        index: idx + 1,
                    },
                    *rect,
                ));
            }
        }
        if *is_group {
            if !path.is_empty() {
                let edge_zone = (rect.height() * 0.22).clamp(10.0, 16.0);
                let parent_path = path[..path.len() - 1].to_vec();
                let idx = *path.last().unwrap();
                if cursor.y < rect.min.y + edge_zone {
                    return Some((
                        ConditionDropKind::BeforeSibling {
                            parent_path,
                            index: idx,
                        },
                        *rect,
                    ));
                }
                if cursor.y > rect.max.y - edge_zone {
                    return Some((
                        ConditionDropKind::AfterSibling {
                            parent_path,
                            index: idx + 1,
                        },
                        *rect,
                    ));
                }
            }
            return Some((
                ConditionDropKind::IntoGroup {
                    group_path: path.clone(),
                },
                *rect,
            ));
        }
    }

    // 2. Fallback: nearest non-root child node within 26px vertically.
    let mut nearest: Option<(&Vec<usize>, Rect, f32)> = None;
    for (path, _, rect) in &valid {
        if path.is_empty() {
            continue;
        }
        if cursor.x < rect.min.x - 36.0 || cursor.x > rect.max.x + 36.0 {
            continue;
        }
        let dy = if cursor.y < rect.min.y {
            rect.min.y - cursor.y
        } else if cursor.y > rect.max.y {
            cursor.y - rect.max.y
        } else {
            0.0
        };
        if dy <= 26.0 && nearest.as_ref().is_none_or(|n| dy < n.2) {
            nearest = Some((path, *rect, dy));
        }
    }
    if let Some((path, rect, _)) = nearest {
        let parent_path = path[..path.len() - 1].to_vec();
        let idx = *path.last().unwrap();
        if cursor.y < rect.center().y {
            return Some((
                ConditionDropKind::BeforeSibling {
                    parent_path,
                    index: idx,
                },
                rect,
            ));
        } else {
            return Some((
                ConditionDropKind::AfterSibling {
                    parent_path,
                    index: idx + 1,
                },
                rect,
            ));
        }
    }

    None
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_condition_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_drop_nodes: Query<(&ConditionDropNode, &ComputedNode, &UiGlobalTransform)>,
    mut q_ghost: Query<
        &mut Node,
        (
            With<ConditionDragGhost>,
            Without<ConditionDropLine>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
    mut q_ghost_text: Query<&mut Text, With<ConditionDragGhostText>>,
    mut q_line: Query<
        &mut Node,
        (
            With<ConditionDropLine>,
            Without<ConditionDragGhost>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
    mut q_group_hl: Query<
        &mut Node,
        (
            With<ConditionDropGroupHighlight>,
            Without<ConditionDragGhost>,
            Without<ConditionDropLine>,
        ),
    >,
    mut drag: ResMut<ConditionDragState>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let hide_overlays = |q_ghost: &mut Query<
        &mut Node,
        (
            With<ConditionDragGhost>,
            Without<ConditionDropLine>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
                         q_line: &mut Query<
        &mut Node,
        (
            With<ConditionDropLine>,
            Without<ConditionDragGhost>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
                         q_group_hl: &mut Query<
        &mut Node,
        (
            With<ConditionDropGroupHighlight>,
            Without<ConditionDragGhost>,
            Without<ConditionDropLine>,
        ),
    >| {
        if let Ok(mut n) = q_ghost.single_mut() {
            n.display = Display::None;
        }
        if let Ok(mut n) = q_line.single_mut() {
            n.display = Display::None;
        }
        if let Ok(mut n) = q_group_hl.single_mut() {
            n.display = Display::None;
        }
    };

    if drag.active.is_none() {
        return;
    }

    if keys.just_pressed(KeyCode::Escape) {
        drag.active = None;
        hide_overlays(&mut q_ghost, &mut q_line, &mut q_group_hl);
        redraw.write(RequestRedraw);
        return;
    }

    let cursor = windows
        .single()
        .ok()
        .and_then(Window::cursor_position);

    if mouse.just_released(MouseButton::Left) || !mouse.pressed(MouseButton::Left) {
        let finished = drag.active.take();
        hide_overlays(&mut q_ghost, &mut q_line, &mut q_group_hl);
        if let Some(active) = finished
            && active.dragging
            && let Some((drop_kind, _)) = active.drop_target
            && let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            })
        {
            let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
            let moved = match drop_kind {
                ConditionDropKind::BeforeSibling { parent_path, index }
                | ConditionDropKind::AfterSibling { parent_path, index } => {
                    tree.move_node(&active.src_path, &parent_path, Some(index))
                }
                ConditionDropKind::IntoGroup { group_path } => {
                    tree.move_node(&active.src_path, &group_path, None)
                }
            };
            if moved {
                commit_condition_tree_edit(&mut state, &mut project, tree, true);
            }
        }
        redraw.write(RequestRedraw);
        return;
    }

    let Some(cursor) = cursor else {
        return;
    };
    let Some(active) = drag.active.as_mut() else {
        return;
    };

    if !active.dragging {
        if cursor.distance(active.press_pos) < 5.0 {
            return;
        }
        active.dragging = true;
    }

    // Collect logical screen rects of all eligible drop nodes in the same view (Inspector or Popout).
    let mut candidates: Vec<(Vec<usize>, bool, Rect)> = Vec::new();
    for (node_meta, comp, tf) in &q_drop_nodes {
        if node_meta.in_popout != active.in_popout {
            continue;
        }
        let inv = comp.inverse_scale_factor();
        let sz = comp.size() * inv;
        if sz.x <= 1.0 || sz.y <= 1.0 {
            continue;
        }
        let center = tf.translation * inv;
        let rect = Rect::from_center_size(center, sz);
        candidates.push((node_meta.path.clone(), node_meta.is_group, rect));
    }

    active.drop_target = compute_condition_drop_target(cursor, &active.src_path, &candidates);

    // Position drag ghost near cursor.
    if let Ok(mut ghost_node) = q_ghost.single_mut() {
        ghost_node.display = Display::Flex;
        ghost_node.left = px(cursor.x + 12.0);
        ghost_node.top = px(cursor.y - 12.0);
    }
    if let Ok(mut ghost_text) = q_ghost_text.single_mut() {
        let prefix = if active.is_group { "[Group] " } else { "" };
        let desired = format!("{prefix}{}", active.label);
        if ghost_text.0 != desired {
            ghost_text.0 = desired;
        }
    }

    // Position drop line or group highlight box.
    match &active.drop_target {
        Some((ConditionDropKind::BeforeSibling { .. }, rect)) => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::Flex;
                line.left = px(rect.min.x);
                line.top = px(rect.min.y - 1.5);
                line.width = px(rect.width().max(24.0));
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::None;
            }
        }
        Some((ConditionDropKind::AfterSibling { .. }, rect)) => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::Flex;
                line.left = px(rect.min.x);
                line.top = px(rect.max.y - 1.0);
                line.width = px(rect.width().max(24.0));
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::None;
            }
        }
        Some((ConditionDropKind::IntoGroup { .. }, rect)) => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::None;
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::Flex;
                hl.left = px(rect.min.x);
                hl.top = px(rect.min.y);
                hl.width = px(rect.width().max(24.0));
                hl.height = px(rect.height().max(20.0));
            }
        }
        None => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::None;
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::None;
            }
        }
    }
    redraw.write(RequestRedraw);
}

fn on_action_arg_source_mode_press(
    mut press: On<PointerPress>,
    q_btns: Query<&ActionArgSourceModeBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::ActionCall { callee, args, .. }) = state.draft.as_mut() else {
        return;
    };
    let Some(slot) = args.get_mut(btn.arg_index) else {
        return;
    };
    let callee_copy = callee.clone();
    match btn.mode {
        0 => {
            let type_hint = collect_project_functions(&project, project.active_tab.as_deref())
                .into_iter()
                .find(|s| s.call_name == callee_copy.trim())
                .and_then(|s| s.params.get(btn.arg_index).map(|p| p.type_name.clone()))
                .unwrap_or_default();
            *slot = default_action_arg_expr(&type_hint);
        }
        1 => {
            if classify_value_expr(slot) != ValueSourceMode::Variable {
                *slot = collect_script_variables(&project)
                    .into_iter()
                    .next()
                    .map(|(n, _)| n)
                    .unwrap_or_else(|| "flag".to_string());
            }
        }
        2 => {
            if classify_value_expr(slot) != ValueSourceMode::FunctionCall {
                *slot = "fn_name()".to_string();
            }
        }
        _ => {
            if classify_value_expr(slot) != ValueSourceMode::Expression {
                *slot = format!("({slot})");
            }
        }
    }
    if let Some(updated) = state.draft.clone() {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn on_fluent_point_kind_toggle(
    mut press: On<PointerPress>,
    q_btns: Query<&FluentPointKindToggleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let slot = match btn.mod_index {
        None => root_args.get_mut(btn.arg_index),
        Some(m) => modifiers
            .get_mut(m)
            .and_then(|entry| entry.args.get_mut(btn.arg_index)),
    };
    if let Some(slot) = slot
        && let Some((kind, x, y)) = parse_point_expr(slot)
    {
        let next_kind = match kind {
            PointKind::Pos => PointKind::Rel,
            PointKind::Rel => PointKind::Pos,
        };
        *slot = format_point_expr(next_kind, &x, &y);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_fluent_duration_unit_toggle(
    mut press: On<PointerPress>,
    q_btns: Query<&FluentDurationUnitToggleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let slot = match btn.mod_index {
        None => root_args.get_mut(btn.arg_index),
        Some(m) => modifiers
            .get_mut(m)
            .and_then(|entry| entry.args.get_mut(btn.arg_index)),
    };
    if let Some(slot) = slot
        && let Some((num_str, unit)) = parse_duration_expr(slot)
    {
        let (next_num, next_unit) = match unit {
            DurationUnit::Sec => {
                let converted = num_str
                    .parse::<f64>()
                    .map(|v| format!("{}", (v * 1000.0).round() as i64))
                    .unwrap_or(num_str);
                (converted, DurationUnit::Ms)
            }
            DurationUnit::Ms => {
                let converted = num_str
                    .parse::<f64>()
                    .map(|v| {
                        let s = v / 1000.0;
                        let formatted = format!("{s:.3}");
                        formatted
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_string()
                    })
                    .unwrap_or(num_str);
                (converted, DurationUnit::Sec)
            }
        };
        *slot = format_duration_expr(&next_num, next_unit);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn combinator_accent(combinator: ConditionCombinator) -> Color {
    match combinator {
        ConditionCombinator::All => Color::srgb(0.32, 0.58, 0.96),
        ConditionCombinator::Any => Color::srgb(0.68, 0.45, 0.96),
    }
}

fn condition_node_drag_label(node: &ConditionNode) -> String {
    let raw = match node {
        ConditionNode::Atom(a) => {
            let neg = if a.negated { "!" } else { "" };
            if a.op.takes_rhs() {
                format!("{neg}{} {} {}", a.lhs.trim(), a.op.label(), a.rhs.trim())
            } else {
                format!("{neg}{} {}", a.lhs.trim(), a.op.label())
            }
        }
        ConditionNode::Group {
            combinator,
            negated,
            children,
        } => {
            let neg = if *negated { "NOT " } else { "" };
            format!("{neg}{} ({} rules)", combinator.short_label(), children.len())
        }
        ConditionNode::Raw(expr) => expr.trim().to_string(),
    };
    if raw.chars().count() > 36 {
        let cut: String = raw.chars().take(35).collect();
        format!("{cut}…")
    } else {
        raw
    }
}

fn spawn_condition_editor_into(
    commands: &mut Commands,
    parent: Entity,
    condition: &str,
    tree: &crate::model::ConditionTree,
    raw_mode: bool,
    wide_layout: bool,
) {
    let serialized_preview = serialize_condition_tree(tree);

    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(7),
                padding: UiRect::all(px(if wide_layout { 10 } else { 7 })),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
        })
        .id();

    // Header row: Condition label + Pop-out button (sidebar only) + fx raw-code toggle
    let header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                column_gap: px(6),
            }
            Children [
                Text("Condition")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({colors::TEXT_PRIMARY})
            ]
        })
        .id();

    let right_controls = commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
        })
        .id();

    if !wide_layout {
        let popout_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                ToggleConditionPopoutBtn
                Tooltip("Open Wide Condition Builder")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_toggle_condition_popout_press)
                Children [
                    @{icons::icon(Icon::Maximize2, 10.5, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(right_controls).add_child(popout_btn);
    }

    let fx_btn = commands
        .spawn_scene(bsn! {
            Node {
                padding: UiRect::axes(px(6), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({if raw_mode { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
            BorderColor::all(if raw_mode { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
            ToggleRawConditionModeBtn
            Tooltip("Toggle Visual Condition Builder / Raw Expression (fx)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_toggle_raw_condition_mode)
            Children [
                Text("fx")
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                TextColor({if raw_mode { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(right_controls).add_child(fx_btn);
    commands.entity(header).add_child(right_controls);
    commands.entity(card).add_child(header);

    if raw_mode {
        spawn_text_field(commands, card, "Expression", FieldBinding::TextA, condition);
        commands.entity(parent).add_child(card);
        return;
    }

    // Recursive condition tree root
    spawn_condition_node(commands, card, &tree.root, &[], wide_layout, 0);

    // Quick-add footer when root is a single unwrapped rule (Group containers already have + Rule / + Group in their header)
    if !tree.root.is_group() {
        let footer = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    row_gap: px(4),
                    margin: UiRect::top(px(1)),
                }
            })
            .id();

        let and_accent = combinator_accent(ConditionCombinator::All);
        let or_accent = combinator_accent(ConditionCombinator::Any);

        let add_and_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({and_accent.with_alpha(0.14)})
                BorderColor::all(and_accent.with_alpha(0.5))
                ConditionActionBtn::AddAtom {
                    parent_path: {Vec::new()},
                    promote_combinator: {ConditionCombinator::All},
                }
                Tooltip("Combine with another rule using AND")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    Text("+ AND")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(footer).add_child(add_and_btn);

        let add_or_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({or_accent.with_alpha(0.14)})
                BorderColor::all(or_accent.with_alpha(0.5))
                ConditionActionBtn::AddAtom {
                    parent_path: {Vec::new()},
                    promote_combinator: {ConditionCombinator::Any},
                }
                Tooltip("Combine with another rule using OR")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    Text("+ OR")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(footer).add_child(add_or_btn);

        let add_group_btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(7), px(3)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                ConditionActionBtn::AddGroup {
                    parent_path: {Vec::new()},
                    combinator: {ConditionCombinator::Any},
                }
                Tooltip("Add a nested OR group")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    Text("+ Group")
                    TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(10.0) }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(footer).add_child(add_group_btn);
        commands.entity(card).add_child(footer);
    }

    // Live monospace .hks expression preview strip
    let preview_bar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexStart,
                column_gap: px(6),
                padding: UiRect::axes(px(7), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({Color::srgb(0.08, 0.09, 0.11)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.55))
            Children [
                Text("hks")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                }
                Children [
                    Text({serialized_preview})
                    ConditionLivePreviewText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY.with_alpha(0.88)})
                ]
            ]
        })
        .id();
    commands.entity(card).add_child(preview_bar);

    commands.entity(parent).add_child(card);
}

fn spawn_condition_node(
    commands: &mut Commands,
    parent: Entity,
    node: &ConditionNode,
    path: &[usize],
    wide_layout: bool,
    depth: usize,
) {
    match node {
        ConditionNode::Group {
            combinator,
            negated,
            children,
        } => {
            let accent = combinator_accent(*combinator);
            let can_drag_or_delete = !path.is_empty();
            let drag_label = condition_node_drag_label(node);

            let group_box = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                        padding: UiRect {
                            left: px(7),
                            right: px(6),
                            top: px(6),
                            bottom: px(6),
                        },
                        border: UiRect {
                            left: px(2.5),
                            right: px(1.0),
                            top: px(1.0),
                            bottom: px(1.0),
                        },
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BackgroundColor({accent.with_alpha(if depth % 2 == 0 { 0.055 } else { 0.085 })})
                    ConditionDropNode {
                        path: {path.to_vec()},
                        is_group: true,
                        in_popout: {wide_layout},
                    }
                })
                .insert(BorderColor {
                    left: accent.with_alpha(0.9),
                    top: colors::PANEL_BORDER.with_alpha(0.75),
                    right: colors::PANEL_BORDER.with_alpha(0.75),
                    bottom: colors::PANEL_BORDER.with_alpha(0.75),
                })
                .id();

            // Group header bar
            let header = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: px(4),
                    }
                })
                .id();

            let left_grp = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                })
                .id();

            if can_drag_or_delete {
                let grip = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(14),
                            height: px(20),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionDragHandle {
                            path: {path.to_vec()},
                            label: {drag_label},
                            is_group: true,
                            in_popout: {wide_layout},
                        }
                        Tooltip("Drag group to reorder or reparent")
                        EntityCursor::System(SystemCursorIcon::Grab)
                        on(on_condition_drag_handle_press)
                        Children [
                            @{icons::icon(Icon::GripVertical, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(left_grp).add_child(grip);
            }

            // Combinator toggle pill: [AND ▾] / [OR ▾]
            let comb_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                    }
                    BackgroundColor({accent.with_alpha(0.22)})
                    BorderColor::all(accent.with_alpha(0.75))
                    ConditionActionBtn::ToggleCombinator({path.to_vec()})
                    Tooltip("Click to toggle AND / OR container")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text({combinator.short_label().to_string()})
                        TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(10.0) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                        --
                        @{icons::icon(Icon::ChevronDown, 9.5, colors::TEXT_PRIMARY.with_alpha(0.8))}
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(left_grp).add_child(comb_btn);

            // Container NOT toggle pill
            let neg_active = *negated;
            let not_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if neg_active { colors::PAUSE_AMBER.with_alpha(0.24) } else { Color::NONE }})
                    BorderColor::all(if neg_active { colors::PAUSE_AMBER } else { colors::PANEL_BORDER })
                    ConditionActionBtn::ToggleNegate({path.to_vec()})
                    Tooltip("Negate this entire container: !( ... )")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text("NOT")
                        TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(9.5) }
                        TextColor({if neg_active { colors::PAUSE_AMBER } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(left_grp).add_child(not_btn);
            commands.entity(header).add_child(left_grp);

            // Right actions: [+ Rule] [+ Group] [×]
            let right_grp = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(3),
                    }
                })
                .id();

            let add_rule_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    ConditionActionBtn::AddAtom {
                        parent_path: {path.to_vec()},
                        promote_combinator: {*combinator},
                    }
                    Tooltip("Add rule inside this container")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text("+ Rule")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(right_grp).add_child(add_rule_btn);

            let add_subgroup_btn = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    ConditionActionBtn::AddGroup {
                        parent_path: {path.to_vec()},
                        combinator: {combinator.toggle()},
                    }
                    Tooltip("Add nested container")
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_condition_action_press)
                    Children [
                        Text("+ Group")
                        TextFont { font: FontSourceTemplate::Handle(fonts::REGULAR), font_size: FontSize::Px(9.5) }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(right_grp).add_child(add_subgroup_btn);

            if can_drag_or_delete {
                let del_btn = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(3), px(2)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionActionBtn::RemoveNode({path.to_vec()})
                        Tooltip("Remove group")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_condition_action_press)
                        Children [
                            @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(right_grp).add_child(del_btn);
            }

            commands.entity(header).add_child(right_grp);
            commands.entity(group_box).add_child(header);

            // Children column
            let children_col = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                        padding: UiRect::left(px(2)),
                    }
                })
                .id();

            if children.is_empty() {
                let empty_hint = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(8), px(7)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BackgroundColor({colors::GRAPH_BG.with_alpha(0.45)})
                        BorderColor::all(accent.with_alpha(0.32))
                        Pickable::IGNORE
                        Children [
                            Text("Drop rules here or click + Rule")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(children_col).add_child(empty_hint);
            } else {
                for (idx, child) in children.iter().enumerate() {
                    let mut child_path = path.to_vec();
                    child_path.push(idx);
                    spawn_condition_node(
                        commands,
                        children_col,
                        child,
                        &child_path,
                        wide_layout,
                        depth + 1,
                    );
                }
            }
            commands.entity(group_box).add_child(children_col);
            commands.entity(parent).add_child(group_box);
        }
        ConditionNode::Atom(atom) => {
            spawn_condition_atom_card(commands, parent, atom, path, wide_layout);
        }
        ConditionNode::Raw(raw_expr) => {
            let can_drag_or_delete = !path.is_empty();
            let drag_label = condition_node_drag_label(node);

            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        padding: UiRect::all(px(5)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::PANEL_BG.with_alpha(0.85)})
                    BorderColor::all(colors::PANEL_BORDER)
                    ConditionDropNode {
                        path: {path.to_vec()},
                        is_group: false,
                        in_popout: {wide_layout},
                    }
                })
                .id();

            if can_drag_or_delete {
                let grip = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: px(14),
                            height: px(22),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                        }
                        ConditionDragHandle {
                            path: {path.to_vec()},
                            label: {drag_label},
                            is_group: false,
                            in_popout: {wide_layout},
                        }
                        Tooltip("Drag rule to reorder or move into a group")
                        EntityCursor::System(SystemCursorIcon::Grab)
                        on(on_condition_drag_handle_press)
                        Children [
                            @{icons::icon(Icon::GripVertical, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row).add_child(grip);
            }

            let fx_tag = commands
                .spawn_scene(bsn! {
                    Text("fx")
                    TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px(10.0) }
                    TextColor({colors::PAUSE_AMBER})
                })
                .id();
            commands.entity(row).add_child(fx_tag);

            let raw_input = commands
                .spawn_scene(bsn! {
                    @FeathersTextInput
                    ConditionTextBinding { path: {path.to_vec()}, is_rhs: false }
                    InitialFieldValue({raw_expr.clone()})
                    InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
                    AutocompleteContext::HksCode
                    on(on_field_text_changed)
                })
                .id();
            let raw_box = commands
                .spawn_scene(bsn! {
                    @FeathersTextInputContainer
                    Node {
                        flex_grow: 1.0,
                        min_width: px(0),
                        min_height: px(24),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
                })
                .id();
            commands.entity(raw_box).add_child(raw_input);
            commands.entity(row).add_child(raw_box);

            if can_drag_or_delete {
                let del_btn = commands
                    .spawn_scene(bsn! {
                        Node { padding: UiRect::axes(px(3), px(2)) }
                        ConditionActionBtn::RemoveNode({path.to_vec()})
                        Tooltip("Remove rule")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_condition_action_press)
                        Children [
                            @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(row).add_child(del_btn);
            }

            commands.entity(parent).add_child(row);
        }
    }
}

fn spawn_condition_input_with_dropdown(
    commands: &mut Commands,
    parent: Entity,
    path: &[usize],
    value: &str,
    is_rhs: bool,
    dropdown_target: DropdownTarget,
    flex_grow: f32,
    wide_layout: bool,
) {
    let combo = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: {flex_grow},
                flex_shrink: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                min_height: px(24),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::FIELD_ASSIGNED_BORDER)
        })
        .id();

    let text_input = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            ConditionTextBinding { path: {path.to_vec()}, is_rhs: {is_rhs} }
            InitialFieldValue({value.to_string()})
            InheritableFont { font: fonts::MONO, font_size: size::COMPACT_FONT }
            AutocompleteContext::HksCode
            on(on_field_text_changed)
        })
        .id();
    let input_wrap = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                flex_shrink: 1.0,
                min_width: px(0),
                min_height: px(22),
            }
        })
        .id();
    commands.entity(input_wrap).add_child(text_input);
    commands.entity(combo).add_child(input_wrap);

    let drop_w = if wide_layout { 20.0 } else { 16.0 };
    let chev_sz = if wide_layout { 10.5 } else { 9.5 };
    let drop_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: px(drop_w),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::left(px(1)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger { target: {dropdown_target} }
            Tooltip({if is_rhs { "Pick value or variable" } else { "Pick variable, profile flag, or function" }})
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                @{icons::icon(Icon::ChevronDown, chev_sz, colors::TEXT_MUTED)}
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(combo).add_child(drop_btn);
    commands.entity(parent).add_child(combo);
}

fn spawn_condition_atom_card(
    commands: &mut Commands,
    parent: Entity,
    atom: &ConditionAtom,
    path: &[usize],
    wide_layout: bool,
) {
    let can_drag_or_delete = !path.is_empty();
    let drag_label = condition_node_drag_label(&ConditionNode::Atom(atom.clone()));

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(if wide_layout { 5 } else { 3 }),
                padding: UiRect::axes(px(if wide_layout { 6 } else { 4 }), px(4)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::PANEL_BG.with_alpha(0.85)})
            BorderColor::all(colors::PANEL_BORDER)
            ConditionDropNode {
                path: {path.to_vec()},
                is_group: false,
                in_popout: {wide_layout},
            }
        })
        .id();

    if can_drag_or_delete {
        let grip = commands
            .spawn_scene(bsn! {
                Node {
                    width: px(if wide_layout { 14 } else { 12 }),
                    height: px(24),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                ConditionDragHandle {
                    path: {path.to_vec()},
                    label: {drag_label},
                    is_group: false,
                    in_popout: {wide_layout},
                }
                Tooltip("Drag rule to reorder or move into a group")
                EntityCursor::System(SystemCursorIcon::Grab)
                on(on_condition_drag_handle_press)
                Children [
                    @{icons::icon(Icon::GripVertical, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(grip);
    }

    // `!` Negate toggle chip
    let negated = atom.negated;
    let neg_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: px(if wide_layout { 22 } else { 19 }),
                height: px(24),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({if negated { colors::PAUSE_AMBER.with_alpha(0.24) } else { Color::NONE }})
            BorderColor::all(if negated { colors::PAUSE_AMBER } else { colors::PANEL_BORDER })
            ConditionActionBtn::ToggleNegate({path.to_vec()})
            Tooltip("Negate this rule (!)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_condition_action_press)
            Children [
                Text("!")
                TextFont { font: FontSourceTemplate::Handle(fonts::BOLD), font_size: FontSize::Px(11.0) }
                TextColor({if negated { colors::PAUSE_AMBER } else { colors::TEXT_MUTED }})
                Pickable::IGNORE
            ]
        })
        .id();
    commands.entity(row).add_child(neg_btn);

    // LHS combo input + picker
    spawn_condition_input_with_dropdown(
        commands,
        row,
        path,
        &atom.lhs,
        false,
        DropdownTarget::ConditionLhs {
            path: path.to_vec(),
        },
        if atom.op.takes_rhs() { 1.3 } else { 1.0 },
        wide_layout,
    );

    // Operator dropdown chip
    let op_label = atom.op.label().to_string();
    let op_font_px: f32 = if wide_layout { 10.5 } else { 10.0 };
    let op_btn = commands
        .spawn_scene(bsn! {
            Node {
                height: px(24),
                flex_shrink: 0.0,
                padding: UiRect::horizontal(px(if wide_layout { 6 } else { 5 })),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                column_gap: px(3),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BorderColor::all(colors::PANEL_BORDER)
            DropdownTrigger {
                target: {DropdownTarget::ConditionOp { path: path.to_vec() }},
            }
            Tooltip("Select comparison operator")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_dropdown_trigger_press)
            Children [
                Text({op_label})
                TextFont { font: FontSourceTemplate::Handle(fonts::MONO), font_size: FontSize::Px({op_font_px}) }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        })
        .id();
    if wide_layout {
        let chev = commands
            .spawn_scene(bsn! {
                @{icons::icon(Icon::ChevronDown, 9.5, colors::TEXT_MUTED)}
                Pickable::IGNORE
            })
            .id();
        commands.entity(op_btn).add_child(chev);
    }
    commands.entity(row).add_child(op_btn);

    // RHS combo input + picker (only for comparison operators)
    if atom.op.takes_rhs() {
        spawn_condition_input_with_dropdown(
            commands,
            row,
            path,
            &atom.rhs,
            true,
            DropdownTarget::ConditionRhs {
                path: path.to_vec(),
            },
            0.9,
            wide_layout,
        );
    }

    if can_drag_or_delete {
        let del_btn = commands
            .spawn_scene(bsn! {
                Node {
                    width: px(if wide_layout { 18 } else { 15 }),
                    height: px(22),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                }
                ConditionActionBtn::RemoveNode({path.to_vec()})
                Tooltip("Remove rule")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_condition_action_press)
                Children [
                    @{icons::icon(Icon::X, 11.0, colors::TEXT_MUTED)}
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(del_btn);
    }

    commands.entity(parent).add_child(row);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RgbaChannelSpec {
    start_arg: usize,
    has_alpha: bool,
    is_byte_range: bool,
}

fn rgba_channel_spec(callee_or_method: &str, args: &[String]) -> Option<RgbaChannelSpec> {
    match callee_or_method {
        "tint" if args.len() >= 3 => Some(RgbaChannelSpec {
            start_arg: 0,
            has_alpha: args.len() >= 4,
            is_byte_range: true,
        }),
        "colorGrade" if args.len() >= 4 => Some(RgbaChannelSpec {
            start_arg: 0,
            has_alpha: true,
            is_byte_range: true,
        }),
        "color" if args.len() == 3 || args.len() == 4 => Some(RgbaChannelSpec {
            start_arg: 0,
            has_alpha: args.len() == 4,
            is_byte_range: true,
        }),
        "scene.tintPicture" if args.len() >= 4 => Some(RgbaChannelSpec {
            start_arg: 1,
            has_alpha: args.len() >= 5,
            is_byte_range: true,
        }),
        "setLightColor" if args.len() >= 4 => Some(RgbaChannelSpec {
            start_arg: 1,
            has_alpha: false,
            is_byte_range: false,
        }),
        _ => None,
    }
}

fn parse_rgba_preview(spec: RgbaChannelSpec, args: &[String]) -> ([f32; 4], String) {
    let parse_ch = |idx: usize, default_val: f32| -> f32 {
        let Some(raw) = args.get(idx).map(|s| s.trim()) else {
            return default_val;
        };
        let Ok(v) = raw.parse::<f32>() else {
            return default_val;
        };
        if spec.is_byte_range {
            (v / 255.0).clamp(0.0, 1.0)
        } else {
            v.clamp(0.0, 1.0)
        }
    };
    let r = parse_ch(spec.start_arg, 1.0);
    let g = parse_ch(spec.start_arg + 1, 1.0);
    let b = parse_ch(spec.start_arg + 2, 1.0);
    let a = if spec.has_alpha {
        parse_ch(spec.start_arg + 3, 1.0)
    } else {
        1.0
    };
    let rb = (r * 255.0).round() as u8;
    let gb = (g * 255.0).round() as u8;
    let bb = (b * 255.0).round() as u8;
    let hex = if spec.has_alpha {
        let ab = (a * 255.0).round() as u8;
        format!("#{rb:02X}{gb:02X}{bb:02X}{ab:02X}")
    } else {
        format!("#{rb:02X}{gb:02X}{bb:02X}")
    };
    ([r, g, b, a], hex)
}

fn format_rgba_channel(val: f32, is_byte_range: bool) -> String {
    if is_byte_range {
        ((val * 255.0).round() as i32).clamp(0, 255).to_string()
    } else {
        let clamped = val.clamp(0.0, 1.0);
        let s = format!("{clamped:.2}");
        let trimmed = s.trim_end_matches('0');
        if trimmed.ends_with('.') {
            format!("{trimmed}0")
        } else {
            trimmed.to_string()
        }
    }
}

fn spawn_rgba_swatch_editor(
    commands: &mut Commands,
    parent: Entity,
    mod_index: Option<usize>,
    spec: RgbaChannelSpec,
    args: &[String],
) {
    let ([r, g, b, a], hex) = parse_rgba_preview(spec, args);
    let swatch_color = Color::srgba(r, g, b, a);
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(5)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.6)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.8))
            Children [
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(6),
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        Node {
                            width: px(28),
                            height: px(16),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        BackgroundColor({swatch_color})
                        BorderColor::all(colors::PANEL_BORDER)
                        --
                        Text({hex})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Text({if spec.is_byte_range { "0..255" } else { "0.0..1.0" }})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();

    let presets: &[(&str, [f32; 4])] = &[
        ("White", [1.0, 1.0, 1.0, 1.0]),
        ("Warm", [1.0, 0.86, 0.71, 1.0]),
        ("Sunset", [1.0, 0.65, 0.45, 1.0]),
        ("Cool", [0.71, 0.84, 1.0, 1.0]),
        ("Night", [0.35, 0.42, 0.62, 1.0]),
        ("Sepia", [0.86, 0.75, 0.58, 1.0]),
        ("Black", [0.0, 0.0, 0.0, 1.0]),
    ];
    let preset_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for &(lbl, rgba) in presets {
        let dot_col = Color::srgba(rgba[0], rgba[1], rgba[2], 1.0);
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                RgbaPresetChip {
                    mod_index: {mod_index},
                    start_arg: {spec.start_arg},
                    has_alpha: {spec.has_alpha},
                    is_byte_range: {spec.is_byte_range},
                    rgba: {rgba},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_rgba_preset_chip_press)
                Children [
                    Node {
                        width: px(8),
                        height: px(8),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(2)),
                    }
                    BackgroundColor({dot_col})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::IGNORE
                    --
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_row).add_child(chip);
    }
    if spec.has_alpha {
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(5), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({colors::GRAPH_PORT_BG})
                BorderColor::all(colors::PANEL_BORDER)
                RgbaPresetChip {
                    mod_index: {mod_index},
                    start_arg: {spec.start_arg},
                    has_alpha: true,
                    is_byte_range: {spec.is_byte_range},
                    rgba: {[r, g, b, 0.5]},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_rgba_preset_chip_press)
                Children [
                    Text("50% Alpha")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_row).add_child(chip);
    }
    commands.entity(card).add_child(preset_row);
    commands.entity(parent).add_child(card);
}

fn on_rgba_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&RgbaPresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    let Some(CommandFields::FluentCall {
        root_args,
        modifiers,
        ..
    }) = state.draft.as_mut()
    else {
        return;
    };
    let args = match chip.mod_index {
        None => Some(root_args),
        Some(idx) => modifiers.get_mut(idx).map(|m| &mut m.args),
    };
    if let Some(args) = args {
        let count = if chip.has_alpha { 4 } else { 3 };
        while args.len() < chip.start_arg + count {
            args.push(format_rgba_channel(1.0, chip.is_byte_range));
        }
        for i in 0..count {
            args[chip.start_arg + i] = format_rgba_channel(chip.rgba[i], chip.is_byte_range);
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_dialogue_mode_chips(commands: &mut Commands, parent: Entity, active_mode: DialogueMode) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexStart,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    padding: UiRect::top(px(3)),
                }
                Children [
                    Text("Mode")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for mode in DialogueMode::ALL {
        let active = mode == active_mode;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                DialogueModeChip({mode})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_dialogue_mode_chip_press)
                Children [
                    Text({mode.label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(row).add_child(wrap);
    commands.entity(parent).add_child(row);
}

fn on_dialogue_mode_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&DialogueModeChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&DialogueModeChip(next_mode)) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::Dialogue {
        mode,
        speaker,
        speaker_is_ident,
        language,
        ..
    }) = state.draft.as_mut()
    {
        *mode = next_mode;
        if next_mode.is_actor_chain() {
            *speaker_is_ident = true;
            if speaker.trim().is_empty() {
                *speaker = "actor.pose(\"smile\")".to_string();
            }
        } else if next_mode.has_reading() && language.trim().is_empty() {
            *language = "ja".to_string();
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_audio_looped_chips(commands: &mut Commands, parent: Entity, current: Option<bool>) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                }
                Children [
                    Text("Looped")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for (val, lbl) in [
        (None, "Default"),
        (Some(true), "Loop On"),
        (Some(false), "Loop Off"),
    ] {
        let active = current == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                AudioLoopedChip({val})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_audio_looped_chip_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(row).add_child(wrap);
    commands.entity(parent).add_child(row);
}

fn on_audio_looped_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AudioLoopedChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&AudioLoopedChip(val)) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::Audio {
        kind,
        channel,
        looped,
        ..
    }) = state.draft.as_mut()
    {
        *looped = val;
        if val.is_some() && kind == "sfx" && channel.trim().is_empty() {
            *channel = "se1".to_string();
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_audio_stop_action_chips(
    commands: &mut Commands,
    parent: Entity,
    active_action: AudioStopAction,
) {
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::FlexStart,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    padding: UiRect::top(px(3)),
                }
                Children [
                    Text("Action")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                ]
            ]
        })
        .id();
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for action in AudioStopAction::ALL {
        let active = action == active_action;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                AudioStopActionChip({action})
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_audio_stop_action_chip_press)
                Children [
                    Text({action.label()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(row).add_child(wrap);
    commands.entity(parent).add_child(row);
}

fn on_audio_stop_action_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AudioStopActionChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&AudioStopActionChip(next_action)) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::AudioStop {
        action,
        channel,
        duration,
        awaited,
    }) = state.draft.as_mut()
    {
        *action = next_action;
        if next_action.uses_channel() && channel.trim().is_empty() {
            *channel = "se1".to_string();
        }
        if !next_action.supports_fade_and_await() {
            duration.clear();
            *awaited = false;
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_scoped_arg_text_field(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    arg_index: usize,
    value: &str,
) {
    let input_entity = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            ScopedArgFieldBinding { arg_index: {arg_index} }
            InitialFieldValue({value.to_string()})
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            AutocompleteContext::HksCode
            on(on_field_text_changed)
        })
        .id();
    let assigned = !value.trim().is_empty();
    let box_ent = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                min_height: px(25),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BorderColor::all(if assigned { colors::FIELD_ASSIGNED_BORDER } else { colors::FIELD_UNASSIGNED_BORDER })
        })
        .id();
    commands.entity(box_ent).add_child(input_entity);
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Node {
                    width: px(92),
                    flex_shrink: 0.0,
                    overflow: Overflow::clip(),
                }
                Children [
                    Text({label.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({if assigned { colors::TEXT_PRIMARY } else { colors::FIELD_UNASSIGNED_TEXT }})
                ]
            ]
        })
        .id();
    commands.entity(row).add_child(box_ent);
    commands.entity(parent).add_child(row);
}

fn spawn_scoped_arg_preset_chips(
    commands: &mut Commands,
    parent: Entity,
    arg_index: usize,
    options: &[(&str, &str)],
    current: &str,
) {
    let wrap = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for &(val, lbl) in options {
        let active = current.trim() == val;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                ScopedArgPresetChip {
                    arg_index: {arg_index},
                    value: {val.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_scoped_arg_preset_chip_press)
                Children [
                    Text({lbl.to_string()})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(wrap).add_child(chip);
    }
    commands.entity(parent).add_child(wrap);
}

fn on_scoped_arg_preset_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&ScopedArgPresetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::ScopedBlock { args, .. }) = state.draft.as_mut() {
        while args.len() <= chip.arg_index {
            args.push(String::new());
        }
        args[chip.arg_index] = chip.value.clone();
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_scoped_block_inspector(
    commands: &mut Commands,
    parent: Entity,
    project: &EditorProject,
    callee: &str,
    args: &[String],
) {
    match callee.trim() {
        "story.withClickSkip" => {
            spawn_inline_note(
                commands,
                parent,
                "Click-Skip Container: players can click to fast-forward animations inside this block.",
            );
        }
        "story.withInput" => {
            spawn_inline_note(
                commands,
                parent,
                "Scoped Input Policy: temporarily overrides player input inside this block.",
            );
            let current = args.first().map(String::as_str).unwrap_or(".{ enabled: false }");
            spawn_scoped_arg_text_field(commands, parent, "Patch", 0, current);
            spawn_input_patch_editor(commands, parent, InputPatchTarget::ScopedArg(0), current);
        }
        "ui.withRole" => {
            spawn_inline_note(
                commands,
                parent,
                "Scoped UI Role: temporarily swaps a UI role screen for commands inside this block.",
            );
            let role_val = args.first().map(String::as_str).unwrap_or(".dialogue");
            let screen_val = args.get(1).map(String::as_str).unwrap_or("");
            spawn_scoped_arg_text_field(commands, parent, "Role", 0, role_val);
            spawn_scoped_arg_preset_chips(commands, parent, 0, UI_ROLE_PRESETS, role_val);
            spawn_scoped_arg_text_field(commands, parent, "UI Screen", 1, screen_val);
            if !project.assets.ui_scripts.is_empty() {
                spawn_dropdown_trigger_row(
                    commands,
                    parent,
                    "Pick Screen",
                    screen_val,
                    "Pick @ui screen...",
                    DropdownTarget::ScopedArgUiScreen { arg_index: 1 },
                );
            }
        }
        _ => {
            let note = if args.is_empty() {
                format!("Scoped container block `{callee}()`")
            } else {
                format!("Scoped container block `{callee}({})`", args.join(", "))
            };
            spawn_inline_note(commands, parent, &note);
            for (idx, val) in args.iter().enumerate() {
                spawn_scoped_arg_text_field(commands, parent, &format!("Arg {}", idx + 1), idx, val);
            }
        }
    }
    spawn_add_inside_block_buttons(commands, parent, "Add Inside Scope");
}

fn spawn_input_patch_editor(
    commands: &mut Commands,
    parent: Entity,
    target: InputPatchTarget,
    current_expr: &str,
) {
    let parsed = parse_input_patch_expr(current_expr).unwrap_or_default();
    let card = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(4),
                padding: UiRect::all(px(6)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
            BorderColor::all(colors::PANEL_BORDER.with_alpha(0.8))
            Children [
                Text("Input Policy Presets")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            ]
        })
        .id();

    let presets = [
        ("Lock All", ".{ enabled: false }"),
        ("Unlock All", ".{ enabled: true }"),
        ("Stop Auto/Skip", ".{ fastForward: false, auto: false }"),
        (
            "Cutscene",
            ".{ permissions: .{ fastForward: false, auto: false, rollback: false } }",
        ),
    ];
    let preset_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
            }
        })
        .id();
    for (lbl, expr) in presets {
        let active = current_expr.trim() == expr;
        let btn = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::ROW_SELECTED_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::ROW_SELECTED_BORDER } else { colors::PANEL_BORDER })
                InputPatchPresetBtn {
                    target: {target},
                    expr: {expr.to_string()},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_input_patch_preset_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(preset_row).add_child(btn);
    }
    commands.entity(card).add_child(preset_row);

    let perms = parsed.permissions.clone().unwrap_or_default();
    let rows: &[(&str, InputPatchField, Option<bool>)] = &[
        ("Enabled", InputPatchField::Enabled, parsed.enabled),
        ("Fast-Forward", InputPatchField::FastForward, parsed.fast_forward),
        ("Auto Mode", InputPatchField::Auto, parsed.auto),
        ("Perm: Advance", InputPatchField::PermAdvance, perms.advance),
        ("Perm: Pause", InputPatchField::PermPause, perms.pause),
        ("Perm: Skip", InputPatchField::PermFastForward, perms.fast_forward),
        ("Perm: Skip Movie", InputPatchField::PermSkipMovie, perms.skip_movie),
        ("Perm: Auto", InputPatchField::PermAuto, perms.auto),
        ("Perm: Hide UI", InputPatchField::PermVisibility, perms.visibility),
        ("Perm: History", InputPatchField::PermHistory, perms.history),
        ("Perm: Rollback", InputPatchField::PermRollback, perms.rollback),
    ];

    for &(lbl, field, cur_val) in rows {
        let row = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(4),
                }
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if cur_val.is_some() { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                ]
            })
            .id();
        let segs = commands
            .spawn_scene(bsn! {
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(2),
                }
            })
            .id();
        for (opt_val, opt_lbl) in [(None, "—"), (Some(true), "On"), (Some(false), "Off")] {
            let active = cur_val == opt_val;
            let pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    InputPatchToggleBtn {
                        target: {target},
                        field: {field},
                        value: {opt_val},
                    }
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_input_patch_toggle_press)
                    Children [
                        Text({opt_lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(segs).add_child(pill);
        }
        commands.entity(row).add_child(segs);
        commands.entity(card).add_child(row);
    }

    commands.entity(parent).add_child(card);
}

fn apply_input_patch_field(
    patch: &mut InputPatchModel,
    field: InputPatchField,
    value: Option<bool>,
) {
    match field {
        InputPatchField::Enabled => patch.enabled = value,
        InputPatchField::FastForward => patch.fast_forward = value,
        InputPatchField::Auto => patch.auto = value,
        _ => {
            let perms = patch
                .permissions
                .get_or_insert_with(InputPermissionsModel::default);
            match field {
                InputPatchField::PermAdvance => perms.advance = value,
                InputPatchField::PermPause => perms.pause = value,
                InputPatchField::PermFastForward => perms.fast_forward = value,
                InputPatchField::PermSkipMovie => perms.skip_movie = value,
                InputPatchField::PermAuto => perms.auto = value,
                InputPatchField::PermVisibility => perms.visibility = value,
                InputPatchField::PermHistory => perms.history = value,
                InputPatchField::PermRollback => perms.rollback = value,
                _ => {}
            }
            if perms.is_empty() {
                patch.permissions = None;
            }
        }
    }
}

fn get_input_patch_slot(draft: &mut CommandFields, target: InputPatchTarget) -> Option<&mut String> {
    match (draft, target) {
        (CommandFields::ActionCall { args, .. }, InputPatchTarget::ActionArg(idx))
        | (CommandFields::ScopedBlock { args, .. }, InputPatchTarget::ScopedArg(idx)) => {
            while args.len() <= idx {
                args.push(".{}".to_string());
            }
            args.get_mut(idx)
        }
        _ => None,
    }
}

fn on_input_patch_preset_press(
    mut press: On<PointerPress>,
    q_btns: Query<&InputPatchPresetBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = q_btns.get(press.event_target()) else {
        return;
    };
    if let Some(draft) = state.draft.as_mut()
        && let Some(slot) = get_input_patch_slot(draft, btn.target)
    {
        *slot = btn.expr.clone();
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn on_input_patch_toggle_press(
    mut press: On<PointerPress>,
    q_btns: Query<&InputPatchToggleBtn>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&btn) = q_btns.get(press.event_target()) else {
        return;
    };
    if let Some(draft) = state.draft.as_mut()
        && let Some(slot) = get_input_patch_slot(draft, btn.target)
    {
        let mut patch = parse_input_patch_expr(slot).unwrap_or_default();
        apply_input_patch_field(&mut patch, btn.field, btn.value);
        *slot = format_input_patch_expr(&patch);
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_audio_volume_target_chips(commands: &mut Commands, parent: Entity, current: &str) {
    let parsed = parse_audio_volume_target(current);
    let named_ch = match &parsed {
        Some(AudioVolumeTarget::Named(ch)) | Some(AudioVolumeTarget::ChannelString(ch))
            if !ch.trim().is_empty() =>
        {
            ch.clone()
        }
        _ => "se1".to_string(),
    };
    let options = [
        (
            format_audio_volume_target(&AudioVolumeTarget::Bgm),
            "BGM (.bgm)",
            matches!(parsed, Some(AudioVolumeTarget::Bgm)),
        ),
        (
            format_audio_volume_target(&AudioVolumeTarget::Named(named_ch.clone())),
            "Named (.named)",
            matches!(parsed, Some(AudioVolumeTarget::Named(_))),
        ),
        (
            format_audio_volume_target(&AudioVolumeTarget::ChannelString(named_ch)),
            "Channel String",
            matches!(parsed, Some(AudioVolumeTarget::ChannelString(_))),
        ),
    ];
    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
                padding: UiRect::left(px(98)),
            }
        })
        .id();
    for (val, lbl, active) in options {
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(3)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                AudioVolumeTargetChip { value: {val} }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_audio_volume_target_chip_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(row).add_child(chip);
    }
    commands.entity(parent).add_child(row);
}

fn on_audio_volume_target_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&AudioVolumeTargetChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(CommandFields::FluentCall { root_args, .. }) = state.draft.as_mut() {
        if root_args.is_empty() {
            root_args.push(chip.value.clone());
        } else {
            root_args[0] = chip.value.clone();
        }
        if let Some(updated) = state.draft.clone() {
            project.apply_inspector_edit_and_save(updated);
        }
    }
    press.propagate(false);
}

fn spawn_fluent_family_switcher(
    commands: &mut Commands,
    parent: Entity,
    alternatives: &[(&str, &str)],
    active_key: &str,
    is_var_method: bool,
) {
    let bar = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(3),
                padding: UiRect::vertical(px(2)),
            }
        })
        .id();
    for &(target, lbl) in alternatives {
        let active = active_key == target;
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
                BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                FluentFamilySwitchChip {
                    target: {target.to_string()},
                    is_var_method: {is_var_method},
                }
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_fluent_family_switch_press)
                Children [
                    Text({lbl})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(bar).add_child(chip);
    }
    commands.entity(parent).add_child(bar);
}

fn default_expr_for_fluent_param(
    param: &FluentParamSchema,
    callee: &str,
    project: &EditorProject,
) -> String {
    if param.nullable {
        return "null".to_string();
    }
    match (param.name.as_str(), &param.kind) {
        ("Width", FluentParamKind::Int) => "64".to_string(),
        ("Height", FluentParamKind::Int) => "64".to_string(),
        ("Width", FluentParamKind::Float) => "640".to_string(),
        ("Height", FluentParamKind::Float) => "360".to_string(),
        ("Red" | "Green" | "Blue" | "Alpha", FluentParamKind::Int) => "255".to_string(),
        ("Red" | "Green" | "Blue" | "Alpha", FluentParamKind::Float) => "1.0".to_string(),
        ("Interval", FluentParamKind::Duration) => "50ms".to_string(),
        ("ID", FluentParamKind::String { asset_hint: AssetHint::None }) => "\"pic1\"".to_string(),
        ("Name" | "Region", FluentParamKind::String { asset_hint: AssetHint::None })
            if callee.contains("Clip") || callee.contains("clip") =>
        {
            "\"clip1\"".to_string()
        }
        _ => default_expr_for_kind(&param.kind, project, None),
    }
}

fn switch_fluent_family_call(
    draft: &mut CommandFields,
    target: &str,
    is_var_method: bool,
    project: &EditorProject,
) -> bool {
    let CommandFields::FluentCall {
        root_callee,
        receiver_is_var,
        builder_type,
        root_args,
        modifiers,
        ..
    } = draft
    else {
        return false;
    };
    let schema = story_fluent_schema();
    if is_var_method && *receiver_is_var {
        let Some(builder) = schema.builder(builder_type) else {
            return false;
        };
        let Some(ms) = builder.methods.iter().find(|m| m.name == target) else {
            return false;
        };
        let had_await = modifiers.last().is_some_and(|m| m.method == "await");
        let default_args = default_fluent_method_args(ms, project, None);
        modifiers.clear();
        modifiers.push(FluentModifierCall {
            method: ms.name.clone(),
            args: default_args,
        });
        if had_await
            && schema
                .builder(&ms.return_type)
                .is_some_and(|b| b.methods.iter().any(|m| m.name == "await"))
        {
            modifiers.push(FluentModifierCall {
                method: "await".to_string(),
                args: Vec::new(),
            });
        }
        return true;
    }

    let Some(new_ctor) = schema.constructor(target) else {
        return false;
    };
    let old_first = root_args.first().cloned();
    let old_ctor_first_kind = schema
        .constructor(root_callee)
        .and_then(|c| c.params.first())
        .map(|p| p.kind.clone());
    let mut next_args = Vec::new();
    for (idx, param) in new_ctor.params.iter().enumerate() {
        if param.optional {
            continue;
        }
        if idx == 0
            && let (Some(prev), Some(old_kind)) = (&old_first, &old_ctor_first_kind)
            && *old_kind == param.kind
        {
            next_args.push(prev.clone());
            continue;
        }
        next_args.push(default_expr_for_fluent_param(
            param,
            &new_ctor.callee,
            project,
        ));
    }
    *root_callee = new_ctor.callee.clone();
    *builder_type = new_ctor.builder_type.clone();
    *root_args = next_args;

    // Preserve modifiers that remain valid on the new builder (e.g. `.time`, `.easing`, `.await`).
    if let Some(new_builder) = schema.builder(builder_type) {
        modifiers.retain(|m| new_builder.methods.iter().any(|bm| bm.name == m.method));
    } else {
        modifiers.clear();
    }
    true
}

fn on_fluent_family_switch_press(
    mut press: On<PointerPress>,
    q_chips: Query<&FluentFamilySwitchChip>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(chip) = q_chips.get(press.event_target()) else {
        return;
    };
    if let Some(draft) = state.draft.as_mut()
        && switch_fluent_family_call(draft, &chip.target, chip.is_var_method, &project)
        && let Some(updated) = state.draft.clone()
    {
        project.apply_inspector_edit_and_save(updated);
    }
    press.propagate(false);
}

fn collect_ui_screen_options(project: &EditorProject, current: &str) -> Vec<DropdownOption> {
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    project
        .assets
        .ui_scripts
        .iter()
        .map(|path| {
            let mod_ref = EditorProject::format_relative_script_target(active_script, path);
            let fn_name = project
                .documents
                .get(path)
                .and_then(|d| hiraku_script::parse_program(&d.source).ok())
                .and_then(|p| hiraku_ui::exported_ui_functions(&p).into_iter().next())
                .unwrap_or_else(|| "view".to_string());
            let expr = format!("{mod_ref}.{fn_name}");
            let root_mod = path.trim_end_matches(".hks").replace('/', ".");
            let alt_root = format!("@root.{root_mod}.{fn_name}");
            let alt_short = format!("@{root_mod}.{fn_name}");
            DropdownOption {
                selected: current == expr || current == alt_root || current == alt_short,
                label: expr.clone(),
                insert_value: expr,
                detail: path.clone(),
            }
        })
        .collect()
}

fn collect_tracked_handle_options(
    project: &EditorProject,
    type_name: &str,
    current: &str,
) -> Vec<DropdownOption> {
    let Some(doc) = project.active_doc() else {
        return Vec::new();
    };
    let cur_line = project
        .selected_command
        .and_then(|id| doc.commands.iter().find(|c| c.id == id))
        .map(|c| c.line);
    let mut handles = script_handles_for_type(&doc.source, type_name, cur_line);
    if handles.is_empty() && cur_line.is_some() {
        handles = script_handles_for_type(&doc.source, type_name, None);
    }
    handles
        .into_iter()
        .map(|name| DropdownOption {
            selected: current == name,
            label: name.clone(),
            insert_value: name,
            detail: type_name.to_string(),
        })
        .collect()
}

fn discover_project_assets_by_suffix(
    root: &std::path::Path,
    suffixes: &[&str],
    limit: usize,
) -> Vec<String> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        suffixes: &[&str],
        out: &mut Vec<String>,
        limit: usize,
    ) {
        if out.len() >= limit {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<std::path::PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if out.len() >= limit {
                break;
            }
            if p.is_dir() {
                let skip = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| matches!(n, ".git" | "target" | "temp" | "node_modules"));
                if !skip {
                    walk(root, &p, suffixes, out, limit);
                }
            } else if let Some(rel) = p.strip_prefix(root).ok().and_then(|r| r.to_str()) {
                let norm = rel.replace('\\', "/");
                if suffixes.iter().any(|s| norm.ends_with(s)) {
                    out.push(norm);
                }
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        walk(root, root, suffixes, &mut out, limit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropdown_popup_flips_upward_and_filters_methods_preserving_indices() {
        let items: Vec<DropdownOption> = [
            ".at(Position)",
            ".layer(Int)",
            ".size(Float, Float)",
            ".tint(Int, Int, Int, Int)",
            ".time(Duration)",
            ".looped(Bool)",
            ".transition(String)",
            ".alpha(Float)",
            ".scale(Float)",
            ".anchor(Float, Float)",
        ]
        .iter()
        .map(|lbl| DropdownOption {
            label: (*lbl).to_string(),
            insert_value: (*lbl).to_string(),
            detail: "method".to_string(),
            selected: false,
        })
        .collect();

        // Near bottom of a 920px window -> must flip upward and stay inside viewport.
        let (x, y, w, has_filter) = compute_dropdown_popup_rect(
            items.len(),
            Vec2::new(1240.0, 820.0),
            790.0,
            240.0,
            Vec2::new(1540.0, 920.0),
        );
        assert!(has_filter);
        assert!(x + w <= 1540.0 - 8.0);
        assert!(y < 790.0, "expected popup to flip above trigger, got y={y}");
        assert!(y >= 8.0);

        // Filtering preserves original option indices so selection picks the exact method.
        assert_eq!(filter_dropdown_indices(&items, "size"), vec![2]);
        assert_eq!(filter_dropdown_indices(&items, "looped"), vec![5]);
        assert_eq!(filter_dropdown_indices(&items, "tint"), vec![3]);
        assert_eq!(filter_dropdown_indices(&items, ""), (0..items.len()).collect::<Vec<_>>());
    }

    #[test]
    fn fluent_ordered_list_insertion_swapping_and_exclusive_group_replacement() {
        let mut mods = vec![
            FluentModifierCall {
                method: "pose".into(),
                args: vec!["\"neutral\"".into()],
            },
            FluentModifierCall {
                method: "at".into(),
                args: vec![".center".into()],
            },
            FluentModifierCall {
                method: "show".into(),
                args: vec![],
            },
            FluentModifierCall {
                method: "await".into(),
                args: vec![],
            },
        ];

        // Adding another `.pose` groups it right after the last `.pose` (index 1).
        insert_fluent_modifier_smart(
            &mut mods,
            FluentModifierCall {
                method: "pose".into(),
                args: vec!["\"blush\"".into()],
            },
            true,
        );
        assert_eq!(mods[0].args, vec!["\"neutral\""]);
        assert_eq!(mods[1].args, vec!["\"blush\""]);
        assert_eq!(mods[2].method, "at");
        assert_eq!(mods.last().unwrap().method, "await");

        // Reordering `.pose` items swaps only those two slots without disturbing `.at` / `.show`.
        assert!(swap_fluent_modifiers(&mut mods, 0, 1));
        assert_eq!(mods[0].args, vec!["\"blush\""]);
        assert_eq!(mods[1].args, vec!["\"neutral\""]);

        // Inserting a singleton inserts right before trailing `.await()`.
        insert_fluent_modifier_smart(
            &mut mods,
            FluentModifierCall {
                method: "scale".into(),
                args: vec!["0.9".into()],
            },
            false,
        );
        assert_eq!(mods[mods.len() - 2].method, "scale");
        assert_eq!(mods.last().unwrap().method, "await");

        // Exclusive group replaces `.show()` in-place with `.hide()` and clears cleanly to Default.
        let vis_group = vec!["show".to_string(), "hide".to_string()];
        set_fluent_exclusive_group_modifier(
            &mut mods,
            &vis_group,
            Some(FluentModifierCall {
                method: "hide".into(),
                args: vec![],
            }),
        );
        assert!(mods.iter().any(|m| m.method == "hide"));
        assert!(!mods.iter().any(|m| m.method == "show"));

        set_fluent_exclusive_group_modifier(&mut mods, &vis_group, None);
        assert!(!mods.iter().any(|m| m.method == "hide" || m.method == "show"));
    }

    #[test]
    fn add_fluent_modifier_dropdown_deduplicates_present_singletons_but_keeps_ordered_lists() {
        let project = EditorProject::load_embedded_demo();
        let draft = CommandFields::FluentCall {
            root_callee: "char".into(),
            receiver_is_var: false,
            builder_type: "ActorBuilder".into(),
            root_args: vec!["\"hero\"".into()],
            modifiers: vec![
                FluentModifierCall {
                    method: "pose".into(),
                    args: vec!["\"smile\"".into()],
                },
                FluentModifierCall {
                    method: "scale".into(),
                    args: vec!["1.0".into()],
                },
                FluentModifierCall {
                    method: "await".into(),
                    args: vec![],
                },
            ],
            handle_name: String::new(),
        };
        let opts = build_dropdown_options(
            &DropdownTarget::AddFluentModifier {
                current_builder: "ActorBuilder".into(),
            },
            &draft,
            &project,
            None,
        );
        assert!(
            !opts.iter().any(|o| o.insert_value == "scale"),
            "already-present singleton `.scale` should not be offered twice"
        );
        assert!(
            !opts.iter().any(|o| o.insert_value == "await"),
            "already-present `.await` should not be offered twice"
        );
        assert!(
            opts.iter().any(|o| o.insert_value == "pose"),
            "ordered list `.pose` must remain available to add another pose"
        );
        assert!(
            opts.iter().any(|o| o.insert_value == "at"),
            "unset singleton `.at` must remain available"
        );
    }

    #[test]
    fn condition_builder_systems_initialize_without_ecs_query_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(rebuild_inspector_on_change).initialize(&mut world);
        IntoSystem::into_system(rebuild_condition_popout_on_change).initialize(&mut world);
        IntoSystem::into_system(handle_inspector_scroll).initialize(&mut world);
        IntoSystem::into_system(handle_condition_popout_scroll).initialize(&mut world);
        IntoSystem::into_system(update_condition_drag).initialize(&mut world);
        IntoSystem::into_system(on_field_text_changed).initialize(&mut world);
        IntoSystem::into_system(on_condition_action_press).initialize(&mut world);
    }

    #[test]
    fn condition_drag_target_handles_sibling_and_into_group_without_cycles() {
        let nodes = vec![
            (vec![], true, Rect::new(0.0, 0.0, 300.0, 200.0)),
            (vec![0], false, Rect::new(10.0, 30.0, 290.0, 70.0)),
            (vec![1], true, Rect::new(10.0, 80.0, 290.0, 180.0)),
            (vec![1, 0], false, Rect::new(20.0, 110.0, 280.0, 145.0)),
        ];

        // Dragging [0] into middle of group [1] (y=160, outside child [1,0]) -> IntoGroup([1])
        let hit = compute_condition_drop_target(Vec2::new(100.0, 160.0), &[0], &nodes);
        assert_eq!(
            hit.map(|(k, _)| k),
            Some(ConditionDropKind::IntoGroup {
                group_path: vec![1]
            })
        );

        // Dragging [0] onto upper half of [1, 0] -> BeforeSibling([1], 0)
        let hit = compute_condition_drop_target(Vec2::new(100.0, 118.0), &[0], &nodes);
        assert_eq!(
            hit.map(|(k, _)| k),
            Some(ConditionDropKind::BeforeSibling {
                parent_path: vec![1],
                index: 0,
            })
        );

        // Dragging group [1] onto its own descendant [1, 0] must NOT target [1, 0] or [1]
        let hit = compute_condition_drop_target(Vec2::new(100.0, 120.0), &[1], &nodes);
        assert_eq!(
            hit.map(|(k, _)| k),
            Some(ConditionDropKind::IntoGroup { group_path: vec![] })
        );
    }

    #[test]
    fn wave0_printer_speed_presets_are_positive_multipliers_and_ui_roles_include_book() {
        for &(val, _lbl) in PRINTER_SPEED_PRESETS {
            let parsed: f32 = val.parse().expect("numeric speed multiplier");
            assert!(parsed > 0.0, "printer.speed preset `{val}` must be > 0");
        }
        assert!(
            UI_ROLE_PRESETS.iter().any(|&(val, _)| val == ".book"),
            "UiRole presets must include `.book` (B8)"
        );
    }

    #[test]
    fn wave0_fluent_param_label_prefers_schema_name_over_generic_arg_n() {
        let schema = story_fluent_schema();
        let actor_builder = schema.builder("ActorBuilder").expect("ActorBuilder");
        let tint = actor_builder
            .methods
            .iter()
            .find(|m| m.name == "tint")
            .expect("tint method");
        let labels: Vec<String> = tint
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| fluent_param_label(i, p, tint.params.len() == 1))
            .collect();
        assert_eq!(labels, vec!["Red", "Green", "Blue", "Alpha"]);

        // B6: nullable required Actor.clip(String?) emits `null` instead of 0 args
        let project = EditorProject::load_embedded_demo();
        let actor = schema.builder("Actor").expect("Actor");
        let clip = actor
            .methods
            .iter()
            .find(|m| m.name == "clip")
            .expect("Actor.clip");
        assert_eq!(default_fluent_method_args(clip, &project, None), vec!["null"]);
    }

    #[test]
    fn rgba_swatch_handles_byte_and_float_channel_ranges() {
        let tint_args = vec!["255".into(), "128".into(), "0".into(), "255".into()];
        let spec = rgba_channel_spec("tint", &tint_args).expect("tint spec");
        assert!(spec.is_byte_range && spec.has_alpha && spec.start_arg == 0);
        let (rgba, hex) = parse_rgba_preview(spec, &tint_args);
        assert_eq!(hex, "#FF8000FF");
        assert!((rgba[0] - 1.0).abs() < 0.01);
        assert_eq!(format_rgba_channel(0.5, true), "128");

        let light_args = vec!["\"sun\"".into(), "1.0".into(), "0.5".into(), "0.25".into()];
        let lspec = rgba_channel_spec("setLightColor", &light_args).expect("setLightColor spec");
        assert!(!lspec.is_byte_range && !lspec.has_alpha && lspec.start_arg == 1);
        let (_lrgba, lhex) = parse_rgba_preview(lspec, &light_args);
        assert_eq!(lhex, "#FF8040");
        assert_eq!(format_rgba_channel(0.5, false), "0.5");
    }

    #[test]
    fn input_patch_toggle_and_fluent_family_switcher_preserve_context() {
        let mut patch = InputPatchModel::default();
        apply_input_patch_field(&mut patch, InputPatchField::Enabled, Some(false));
        apply_input_patch_field(&mut patch, InputPatchField::PermRollback, Some(false));
        let formatted = format_input_patch_expr(&patch);
        let reparsed = parse_input_patch_expr(&formatted).expect("reparse");
        assert_eq!(reparsed.enabled, Some(false));
        assert_eq!(reparsed.permissions.as_ref().and_then(|p| p.rollback), Some(false));

        let project = EditorProject::load_embedded_demo();
        let mut draft = CommandFields::FluentCall {
            root_callee: "scene.picture".into(),
            receiver_is_var: false,
            builder_type: "PictureShowBuilder".into(),
            root_args: vec!["\"cg_overlay\"".into(), "\"bg_room\"".into()],
            modifiers: vec![FluentModifierCall {
                method: "time".into(),
                args: vec!["0.5s".into()],
            }],
            handle_name: String::new(),
        };
        assert!(switch_fluent_family_call(
            &mut draft,
            "scene.hidePicture",
            false,
            &project
        ));
        if let CommandFields::FluentCall {
            root_callee,
            root_args,
            modifiers,
            ..
        } = &draft
        {
            assert_eq!(root_callee, "scene.hidePicture");
            assert_eq!(root_args.first().map(String::as_str), Some("\"cg_overlay\""));
            assert!(modifiers.iter().any(|m| m.method == "time"));
        } else {
            panic!("expected FluentCall");
        }
    }

    #[test]
    fn action_callee_preset_chips_emit_valid_arity_and_arg_shapes() {
        let mut callee = "story.sceneTitles".to_string();
        let mut args = vec!["[\"Chapter 1\"]".to_string()];

        apply_action_callee_preset(&mut callee, &mut args, "story.input");
        assert_eq!(callee, "story.input");
        assert_eq!(args, vec![".{ enabled: false }"]);

        apply_action_callee_preset(&mut callee, &mut args, "story.sceneTitles");
        assert_eq!(callee, "story.sceneTitles");
        assert_eq!(args, vec!["[\"Chapter 1\"]"]);

        apply_action_callee_preset(&mut callee, &mut args, "story.markScene");
        assert_eq!(callee, "story.markScene");
        assert!(args.is_empty(), "story.markScene is 0-arg");

        args = vec!["\"stale\"".to_string()];
        apply_action_callee_preset(&mut callee, &mut args, "story.markOrigin");
        assert_eq!(callee, "story.markOrigin");
        assert!(args.is_empty(), "story.markOrigin is 0-arg");

        apply_action_callee_preset(&mut callee, &mut args, "printer.waitForReveal");
        assert_eq!(callee, "printer.waitForReveal");
        assert_eq!(args, vec!["8"]);

        args = vec!["0".to_string()];
        apply_action_callee_preset(&mut callee, &mut args, "printer.speed");
        assert_eq!(callee, "printer.speed");
        assert_eq!(args, vec!["1.0"]);

        args = vec!["2.0".to_string()];
        apply_action_callee_preset(&mut callee, &mut args, "printer.speed");
        assert_eq!(args, vec!["2.0"]);
    }

    #[test]
    fn fluent_family_switcher_emits_valid_defaults_for_post_process_noise_clip_and_tint() {
        let project = EditorProject::load_embedded_demo();

        let mut draft = CommandFields::FluentCall {
            root_callee: "scene.curtain".into(),
            receiver_is_var: false,
            builder_type: "CurtainBuilder".into(),
            root_args: vec!["1.0".into()],
            modifiers: Vec::new(),
            handle_name: String::new(),
        };
        assert!(switch_fluent_family_call(
            &mut draft,
            "scene.postProcess",
            false,
            &project
        ));
        if let CommandFields::FluentCall { root_args, .. } = &draft {
            assert_eq!(root_args.get(1).map(String::as_str), Some(".identity"));
        } else {
            panic!("expected FluentCall");
        }

        let mut pic = CommandFields::FluentCall {
            root_callee: "scene.picture".into(),
            receiver_is_var: false,
            builder_type: "PictureShowBuilder".into(),
            root_args: vec!["\"p1\"".into(), "\"bg\"".into()],
            modifiers: Vec::new(),
            handle_name: String::new(),
        };
        assert!(switch_fluent_family_call(
            &mut pic,
            "scene.noisePicture",
            false,
            &project
        ));
        if let CommandFields::FluentCall { root_args, .. } = &pic {
            assert_eq!(root_args, &["\"p1\"", "64", "64", "50ms"]);
        } else {
            panic!("expected FluentCall");
        }

        assert!(switch_fluent_family_call(
            &mut pic,
            "scene.tintPicture",
            false,
            &project
        ));
        if let CommandFields::FluentCall { root_args, .. } = &pic {
            assert_eq!(root_args, &["\"p1\"", "255", "255", "255", "255"]);
        } else {
            panic!("expected FluentCall");
        }

        let mut clip = CommandFields::FluentCall {
            root_callee: "scene.removeClip".into(),
            receiver_is_var: false,
            builder_type: "ClipRemoveBuilder".into(),
            root_args: vec!["\"mask1\"".into()],
            modifiers: Vec::new(),
            handle_name: String::new(),
        };
        assert!(switch_fluent_family_call(
            &mut clip,
            "scene.clipRect",
            false,
            &project
        ));
        if let CommandFields::FluentCall { root_args, .. } = &clip {
            assert_eq!(root_args, &["\"mask1\"", "640", "360"]);
        } else {
            panic!("expected FluentCall");
        }
    }
}
