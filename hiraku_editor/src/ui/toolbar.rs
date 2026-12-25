//! Top IDE toolbar built with Bevy 0.20 `bsn!`, official `bevy_feathers` controls,
//! and Lucide icons.
//!
//! Blender-style workspace top bar:
//! - Left: Hub Home, Project switcher, Workspace Tabs (`Story` | `Characters`), and Search filter
//! - Right: Right-aligned Playback Transport (`Play/Pause`, `Step`, `Run File`, `Restart`),
//!   followed by `Undo`, `Redo`, `Save`, `Check`, `Build`, and OS window controls

use bevy::{
    ecs::system::SystemParam,
    feathers::{
        constants::{fonts, size},
        font_styles::InheritableFont,
    },
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui::{Checked, InteractionDisabled},
    ui_widgets::{Activate, ValueChange},
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_petals::{
    PetalsButton, PetalsButtonVariant, PetalsCheckbox, PetalsCollapsible, PetalsTextInput,
    PetalsTextInputContainer, PetalsToolButton, petals_caption,
};
use hiraku_engine::{
    HirakuCanvas,
    input::{HirakuAction, HirakuActionInput},
    runtime_control::{RestartState, RuntimeControl, RuntimeControlStatus},
};
#[cfg(not(target_arch = "wasm32"))]
use hiraku_hdp::{
    CompressionMethod, CompressionOptions, EncryptionOptions, HdpKey, PackOptions,
};

use crate::i18n::LocalizedText;
use crate::icons::{self, Icon};
#[cfg(not(target_arch = "wasm32"))]
use crate::ipc_host::{EngineProcessState, EngineRestartRequest, EngineStepFrameRequest};
use crate::layout::{
    EditorLayoutState, PendingLeaveDestination, Tooltip, UnsavedLeaveGuard, WorkbenchWorkspaceTab,
    dispatch_leave_destination, guard_workbench_leave,
};
use crate::model::{EditorProject, UastcQualityPreset};
use crate::theme::colors;
use crate::ui::about_window::OpenAboutWindowRequest;
use crate::ui::file_dialog::{FileDialogMode, FileDialogPurpose, FileDialogResult, OpenFileDialogRequest};
use crate::ui::multi_window::{DialogOpenUpdateSet, MultiWindowManager, PanelWindowQuery};
use crate::ui::project_settings_panel::{OpenPreferencesRequest, PreferencesSection};
use crate::ui::script_editor::{CodeEditorSurface, ScriptEditorState};
use crate::ui::start_screen::{AppViewMode, OpenProjectRequest, ReturnToHubRequest};
use crate::ui::viewport::{ViewportPlaybackState, ViewportSeekFreezeState};
use crate::ui::viewport_gizmo::ViewportGizmoState;
use crate::ui::widgets::{
    OverlayDismissReason, OverlayDismissed, OverlayStack, PopoverPlacement,
    clamp_overlay, compute_popover_position, dismiss_overlay,
};
#[cfg(test)]
use crate::ui::widgets::VIEWPORT_MARGIN;
use crate::ui::window_chrome::{
    MACOS_TRAFFIC_LIGHT_PADDING, WindowDragRegion, on_titlebar_drag_press, window_controls_scene,
};

#[derive(Component, Default, Clone, Copy)]
pub struct ProjectTitleLabel;

#[derive(Component, Default, Clone, Copy)]
struct UndoButton;

#[derive(Component, Default, Clone, Copy)]
struct RedoButton;

#[derive(Component, Default, Clone, Copy)]
struct UndoButtonIcon;

#[derive(Component, Default, Clone, Copy)]
struct RedoButtonIcon;

#[derive(Component, Default, Clone, Copy)]
pub struct SearchInputField;

#[derive(Component, Default, Clone, Copy)]
pub struct PlayPauseButton;

#[derive(Component, Default, Clone, Copy)]
pub struct PlayPauseIcon;

#[derive(Component, Default, Clone, Copy)]
pub struct StepPlaybackButton;

#[derive(Component, Default, Clone, Copy)]
pub struct SaveDirtyDot;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct WorkspaceTabButton(WorkbenchWorkspaceTab);

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct WorkspaceTabLabel(WorkbenchWorkspaceTab);

#[derive(Resource, Default)]
struct RuntimeFeedbackTracker {
    last_restart: RestartState,
    last_diag_count: usize,
    last_seek_outcome: Option<hiraku_engine::runtime_control::SeekOutcome>,
    last_switch_failed: bool,
    last_seeking: bool,
    last_settling: bool,
    last_error: Option<String>,
}

/// Requests launching or restarting live preview, automatically using `temp/preview_stage/`
/// when unsaved in-memory edits exist so `project/` is never modified before explicit Save.
#[derive(Message, Clone, Debug)]
pub struct PreviewLaunchRequest {
    /// `EditorProject::root` that authored this preview request; mismatched requests queued
    /// before a project switch are rejected so old requests never acquire a new project's epoch.
    pub origin_project_root: std::path::PathBuf,
    /// Immutable `EditorProject::session_id` of the session that authored this request. Requests
    /// from an earlier session are rejected even when the exact same directory was reopened.
    pub origin_project_epoch: u64,
    pub script_path: Option<String>,
    /// Optional 1-based line number inside `script_path` to fast-forward to (command-level jump).
    pub target_line: Option<usize>,
    /// When `true`, preserves `playback.paused` instead of forcing live unpaused playback
    /// (used when clicking Command List rows in Pre-Play / Paused Edit mode).
    pub preserve_pause: bool,
}

pub struct ToolbarPlugin;

#[derive(Resource, Default)]
struct HdpBuildJob {
    rx: Option<std::sync::Mutex<std::sync::mpsc::Receiver<Result<crate::model::HdpBuildReport, String>>>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BuildCompressionPreset {
    #[default]
    ZstdFast,
    ZstdBest,
    Store,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BuildVolumePreset {
    #[default]
    Single,
    MiB8,
    MiB32,
    MiB128,
    MiB512,
    GiB1,
    GiB2,
    Custom,
}

impl BuildVolumePreset {
    fn label(self) -> &'static str {
        match self {
            Self::Single => "Single",
            Self::MiB8 => "8 MiB",
            Self::MiB32 => "32 MiB",
            Self::MiB128 => "128 MiB",
            Self::MiB512 => "512 MiB",
            Self::GiB1 => "1 GiB",
            Self::GiB2 => "2 GiB",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BuildVideoPreset {
    High,
    #[default]
    Balanced,
    Compact,
}

#[derive(Resource)]
struct BuildPopoverState {
    open: bool,
    just_opened: bool,
    pending_seed_output: bool,
    pending_seed_custom_vol: bool,
    volume_dropdown_open: bool,
    overlay_token: Option<Entity>,
    volume_overlay_token: Option<Entity>,
    last_project_root: Option<std::path::PathBuf>,
    output_filename: String,
    compression: BuildCompressionPreset,
    enable_uastc: bool,
    uastc_quality: UastcQualityPreset,
    uastc_rdo: bool,
    compile_bytecode: bool,
    volume_split: BuildVolumePreset,
    custom_volume_mib: String,
    video_quality: BuildVideoPreset,
    encryption_passphrase: String,
}

impl Default for BuildPopoverState {
    fn default() -> Self {
        Self {
            open: false,
            just_opened: false,
            pending_seed_output: false,
            pending_seed_custom_vol: false,
            volume_dropdown_open: false,
            overlay_token: None,
            volume_overlay_token: None,
            last_project_root: None,
            output_filename: String::new(),
            compression: BuildCompressionPreset::default(),
            enable_uastc: false,
            uastc_quality: UastcQualityPreset::default(),
            uastc_rdo: false,
            compile_bytecode: false,
            volume_split: BuildVolumePreset::default(),
            custom_volume_mib: "64".to_string(),
            video_quality: BuildVideoPreset::default(),
            encryption_passphrase: String::new(),
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct BuildPopoverOverlay;

#[derive(Component, Default, Clone, Copy)]
struct BuildToolbarButton;

#[derive(Component, Default, Clone, Copy)]
struct BuildOutputNameInput;

#[derive(Component, Default, Clone, Copy)]
struct BuildEncryptionPassphraseInput;

#[derive(Component, Default, Clone, Copy)]
struct BuildOutputDirLabel;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct BuildCompressionPill(BuildCompressionPreset);

#[derive(Component, Default, Clone, Copy)]
struct BuildUastcCheckbox;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct BuildUastcLevelPill(UastcQualityPreset);

#[derive(Component, Default, Clone, Copy)]
struct BuildUastcRdoCheckbox;

#[derive(Component, Default, Clone, Copy)]
struct BuildUastcSummaryLabel;

#[derive(Component, Default, Clone, Copy)]
struct BuildBytecodeCheckbox;

#[derive(Component, Default, Clone, Copy)]
struct BuildVolumeDropdownButton;

#[derive(Component, Default, Clone, Copy)]
struct BuildVolumeDropdownLabel;

#[derive(Component, Default, Clone, Copy)]
struct BuildVolumeDropdownMenu;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct BuildVolumeOption(BuildVolumePreset);

#[derive(Component, Default, Clone, Copy)]
struct BuildCustomVolumeWrapper;

#[derive(Component, Default, Clone, Copy)]
struct BuildCustomVolumeInput;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct BuildVideoPill(BuildVideoPreset);

#[derive(Component, Default, Clone, Copy)]
struct BuildConfirmButton;

#[derive(Component, Default, Clone, Copy)]
struct BuildConfirmLabel;

#[derive(Resource, Default)]
struct HelpMenuState {
    open: bool,
    just_opened: bool,
    overlay_token: Option<Entity>,
}

#[derive(Component, Default, Clone, Copy)]
struct HelpToolbarButton;

#[derive(Component, Default, Clone, Copy)]
pub struct HelpMenuPopoverOverlay;

#[derive(Component, Default, Clone, Copy)]
struct HelpAboutMenuItem;

impl Plugin for ToolbarPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PreviewLaunchRequest>()
            .init_resource::<MultiWindowManager>()
            .init_resource::<OverlayStack>()
            .init_resource::<RuntimeFeedbackTracker>()
            .init_resource::<HdpBuildJob>()
            .init_resource::<BuildPopoverState>()
            .init_resource::<HelpMenuState>()
            .add_systems(
                Update,
                (
                    dismiss_build_popover,
                    dismiss_help_menu_popover,
                    sync_toolbar_overlay_stack,
                )
                    .chain()
                    .before(DialogOpenUpdateSet),
            )
            .add_systems(
                Update,
                (sync_build_popover_ui, sync_help_menu_popover_ui).after(DialogOpenUpdateSet),
            )
            .add_systems(
                Update,
                (
                    handle_preview_launch_requests,
                    handle_toolbar_file_dialog_results,
                    poll_hdp_build_job,
                    handle_editor_shortcuts,
                    sync_runtime_feedback,
                    sync_toolbar_labels,
                    sync_undo_redo_buttons,
                ),
            );
    }
}

/// Anchored Help dropdown menu overlay (contains About).
pub fn help_menu_popover_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            top: px(42),
            left: px(180),
            min_width: px(152),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(4)),
            row_gap: px(2),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        ZIndex(95)
        HelpMenuPopoverOverlay
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Pickable::default()
        on(on_help_popover_absorb_press)
        Children [
            Node {
                width: percent(100),
                height: px(28),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border_radius: BorderRadius::all(px(4)),
            }
            HelpAboutMenuItem
            BackgroundColor({Color::NONE})
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_help_about_press)
            on(on_help_item_over)
            on(on_help_item_out)
            Children [
                @{icons::icon(Icon::Info, 13.0, colors::TEXT_MUTED)}
                --
                Text("About")
                LocalizedText("toolbar.about")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        ]
    }
}

/// Pop-up Build Package settings dialog anchored below the top-right Build button.
pub fn build_popover_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            top: px(46),
            right: px(10),
            width: px(356),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(8)),
            overflow: Overflow::visible(),
        }
        ZIndex(85)
        BuildPopoverOverlay
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.65))
        Pickable::default()
        on(on_build_popover_absorb_press)
        Children [
            // Header
            Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
                border_radius: BorderRadius::top(px(7)),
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
                Pickable::IGNORE
                Children [
                    @{icons::icon(Icon::Package, 13.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("Build Package")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::X, 13.5)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Close (Esc)")
                on(on_build_popover_close_clicked)
            ]
            --
            // Options body
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(12)),
                row_gap: px(11),
            }
            Children [
                // Output file name
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                Children [
                    Text("Output File")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        min_height: px(26),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    Children [
                        @PetalsTextInput
                        BuildOutputNameInput
                        InheritableFont {
                            font: fonts::MONO,
                            font_size: size::COMPACT_FONT,
                        }
                        on(on_build_output_name_changed)
                    ]
                    --
                    Text("build/")
                    BuildOutputDirLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                ]
                --
                // Compression preset
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                Children [
                    Text("Compression")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        column_gap: px(4),
                    }
                    Children [
                        @build_option_pill("Zstd Fast")
                        BuildCompressionPill(BuildCompressionPreset::ZstdFast)
                        on(on_build_compression_press)
                        --
                        @build_option_pill("Zstd Best")
                        BuildCompressionPill(BuildCompressionPreset::ZstdBest)
                        on(on_build_compression_press)
                        --
                        @build_option_pill("Store")
                        BuildCompressionPill(BuildCompressionPreset::Store)
                        on(on_build_compression_press)
                    ]
                ]
                --
                // Enable UASTC (PetalsCheckbox, right-aligned)
                @PetalsCheckbox {
                    @align_trailing: true,
                    @caption: bsn! {
                        Text("Enable UASTC")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    },
                }
                BuildUastcCheckbox
                on(on_build_uastc_toggle_changed)
                --
                // UASTC Options collapsible disclosure (animated expand + inset visual group)
                @PetalsCollapsible {
                    @title: "UASTC Options",
                    @expanded: false,
                    @trailing: bsn_list! {
                        Text("Quality")
                        BuildUastcSummaryLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    },
                    @body: bsn_list! {
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(4),
                        }
                        Children [
                            Text("UASTC Level")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                column_gap: px(4),
                            }
                            Children [
                                @build_option_pill("Fast")
                                BuildUastcLevelPill(UastcQualityPreset::Fast)
                                on(on_build_uastc_level_press)
                                --
                                @build_option_pill("Balanced")
                                BuildUastcLevelPill(UastcQualityPreset::Balanced)
                                on(on_build_uastc_level_press)
                                --
                                @build_option_pill("Quality")
                                BuildUastcLevelPill(UastcQualityPreset::Quality)
                                on(on_build_uastc_level_press)
                            ]
                        ]
                        --
                        @PetalsCheckbox {
                            @align_trailing: true,
                            @caption: bsn! {
                                Text("RDO")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.0),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                                Pickable::IGNORE
                            },
                        }
                        BuildUastcRdoCheckbox
                        on(on_build_uastc_rdo_toggle_changed)
                    },
                }
                --
                // Compile Bytecode (PetalsCheckbox, right-aligned)
                @PetalsCheckbox {
                    @align_trailing: true,
                    @caption: bsn! {
                        Text("Compile Bytecode")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    },
                }
                BuildBytecodeCheckbox
                on(on_build_bytecode_toggle_changed)
                --
                // Volume size dropdown (+ optional Custom MiB integer input)
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                Children [
                    Text("Volume Size")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(6),
                    }
                    Children [
                        // Dropdown anchor wrapper
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                        }
                        Children [
                            Node {
                                width: percent(100),
                                height: px(26),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::SpaceBetween,
                                padding: UiRect::horizontal(px(8)),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BuildVolumeDropdownButton
                            BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                            BorderColor::all(colors::PANEL_BORDER)
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_build_volume_dropdown_press)
                            Children [
                                Text("Single")
                                BuildVolumeDropdownLabel
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                                TextLayout { linebreak: LineBreak::NoWrap }
                                Pickable::IGNORE
                                --
                                @{icons::icon(Icon::ChevronDown, 12.5, colors::TEXT_MUTED)}
                            ]
                            --
                            // Dropdown menu list
                            Node {
                                position_type: PositionType::Absolute,
                                left: px(0),
                                top: px(28),
                                width: percent(100),
                                display: Display::None,
                                flex_direction: FlexDirection::Column,
                                padding: UiRect::all(px(4)),
                                row_gap: px(2),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(6)),
                            }
                            GlobalZIndex(200)
                            BuildVolumeDropdownMenu
                            BackgroundColor({Color::srgb(0.105, 0.112, 0.128)})
                            BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.6))
                            Pickable::default()
                            on(on_build_popover_absorb_press)
                            Children [
                                @build_volume_dropdown_item(BuildVolumePreset::Single)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::MiB8)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::MiB32)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::MiB128)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::MiB512)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::GiB1)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::GiB2)
                                --
                                @build_volume_dropdown_item(BuildVolumePreset::Custom)
                            ]
                        ]
                        --
                        // Custom integer MiB input (visible only when Custom is selected)
                        Node {
                            width: px(116),
                            flex_shrink: 0.0,
                            display: Display::None,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                        }
                        BuildCustomVolumeWrapper
                        Children [
                            @PetalsTextInputContainer
                            Node {
                                flex_grow: 1.0,
                                flex_basis: px(0),
                                min_width: px(0),
                                min_height: px(26),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                            }
                            Children [
                                @PetalsTextInput
                                BuildCustomVolumeInput
                                InheritableFont {
                                    font: fonts::MONO,
                                    font_size: size::COMPACT_FONT,
                                }
                                on(on_build_custom_volume_changed)
                            ]
                            --
                            Text("MiB")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            Pickable::IGNORE
                        ]
                    ]
                ]
                --
                // Video quality preset (used when converting non-AV1 videos)
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                Children [
                    Text("Video Quality")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        column_gap: px(4),
                    }
                    Children [
                        @build_option_pill("High")
                        BuildVideoPill(BuildVideoPreset::High)
                        on(on_build_video_press)
                        --
                        @build_option_pill("Balanced")
                        BuildVideoPill(BuildVideoPreset::Balanced)
                        on(on_build_video_press)
                        --
                        @build_option_pill("Compact")
                        BuildVideoPill(BuildVideoPreset::Compact)
                        on(on_build_video_press)
                    ]
                ]
                --
                // Optional ChaCha20-Poly1305 encryption passphrase
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(4),
                }
                Children [
                    Text("Encryption Passphrase (Optional)")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    --
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        min_height: px(26),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    Children [
                        @PetalsTextInput
                        BuildEncryptionPassphraseInput
                        InheritableFont {
                            font: fonts::MONO,
                            font_size: size::COMPACT_FONT,
                        }
                        on(on_build_encryption_passphrase_changed)
                    ]
                ]
            ]
            --
            // Footer actions
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexEnd,
                padding: UiRect::axes(px(12), px(8)),
                column_gap: px(6),
                border: UiRect::top(px(1)),
                border_radius: BorderRadius::bottom(px(7)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                @PetalsButton {
                    @caption: bsn! { @petals_caption("Cancel") },
                    @variant: PetalsButtonVariant::Plain,
                }
                on(on_build_popover_close_clicked)
                --
                @PetalsButton {
                    @caption: bsn! {
                        Text("Build")
                        BuildConfirmLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    },
                    @variant: PetalsButtonVariant::Primary,
                }
                BuildConfirmButton
                on(on_build_confirm_clicked)
            ]
        ]
    }
}

fn build_option_pill(label: &'static str) -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            height: px(25),
            display: Display::Flex,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
            padding: UiRect::horizontal(px(6)),
        }
        BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        Children [
            Text({label})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(11.0),
            }
            TextColor({colors::TEXT_PRIMARY})
            TextLayout { linebreak: LineBreak::NoWrap }
            Pickable::IGNORE
        ]
    }
}

fn build_volume_dropdown_item(preset: BuildVolumePreset) -> impl Scene {
    let label = preset.label();
    bsn! {
        Node {
            width: percent(100),
            height: px(24),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            padding: UiRect::horizontal(px(8)),
            border_radius: BorderRadius::all(px(4)),
        }
        BuildVolumeOption(preset)
        BackgroundColor({Color::NONE})
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_build_volume_option_press)
        Children [
            Text({label})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(11.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            TextLayout { linebreak: LineBreak::NoWrap }
            Pickable::IGNORE
        ]
    }
}

pub fn toolbar_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: px(40),
            flex_shrink: 0.0,
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            padding: UiRect::horizontal(px(10)),
            column_gap: px(8),
            border: UiRect::bottom(px(1)),
        }
        BackgroundColor({colors::TOOLBAR_BG})
        BorderColor::all(colors::PANEL_BORDER)
        WindowDragRegion
        on(on_titlebar_drag_press)
        Children [
            // Left group: Hub Home + Project title + Blender-style Workspace Tabs + Search
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexStart,
                padding: UiRect::left(px(MACOS_TRAFFIC_LIGHT_PADDING)),
                column_gap: px(6),
                overflow: Overflow::clip(),
            }
            WindowDragRegion
            on(on_titlebar_drag_press)
            Children [
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::House, 14.0)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Back to Projects")
                on(on_back_to_hub_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::FolderOpen, 13.5)}
                        --
                        Node { margin: UiRect::left(px(5)) }
                        @petals_caption("Hiraku Project")
                        ProjectTitleLabel
                    },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Open Project Directory")
                on(on_open_project_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::SlidersHorizontal, 13.0)}
                        --
                        Node { margin: UiRect::left(px(5)) }
                        Text("Preferences")
                        LocalizedText("toolbar.preferences")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        Pickable::IGNORE
                    },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("Editor & Project Preferences")
                on(on_open_preferences_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn_list! {
                        Text("Help")
                        LocalizedText("toolbar.help")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: size::COMPACT_FONT,
                        }
                        Pickable::IGNORE
                        --
                        Node { margin: UiRect::left(px(3)) }
                        @{icons::button_icon(Icon::ChevronDown, 11.5)}
                    },
                    @variant: PetalsButtonVariant::Plain,
                }
                HelpToolbarButton
                Tooltip("Help")
                on(on_help_menu_clicked)
                --
                // Subtle separator
                Node {
                    width: px(1),
                    height: px(18),
                    flex_shrink: 0.0,
                    margin: UiRect::horizontal(px(2)),
                }
                BackgroundColor({colors::PANEL_BORDER})
                Pickable::IGNORE
                --
                // Blender-style top-level Workspace Tabs (Story | Characters)
                Node {
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::all(px(2)),
                    column_gap: px(2),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({colors::WORKSPACE_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Story)
                    BackgroundColor({colors::TAB_ACTIVE_BG})
                    BorderColor::all(colors::TAB_ACTIVE_BORDER)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Story Workbench (Cmd+1)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::Workflow, 12.5, colors::TEXT_PRIMARY)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Story)
                        --
                        Text("Story")
                        LocalizedText("toolbar.tab_story")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Story)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Characters)
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::NONE)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Characters & Standing-Art Preview (Cmd+2)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::Sparkles, 12.5, colors::TEXT_MUTED)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Characters)
                        --
                        Text("Characters")
                        LocalizedText("toolbar.tab_characters")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Characters)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Ui)
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::NONE)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("UI Layout & Screen Editor (Cmd+3)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::LayoutGrid, 12.5, colors::TEXT_MUTED)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Ui)
                        --
                        Text("UI")
                        LocalizedText("toolbar.tab_ui")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Ui)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::axes(px(10), px(3)),
                        column_gap: px(5),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    WorkspaceTabButton(WorkbenchWorkspaceTab::Script)
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::NONE)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Script Code Editor (Cmd+4)")
                    on(on_workspace_tab_pressed)
                    Children [
                        @{icons::icon(Icon::Code, 12.5, colors::TEXT_MUTED)}
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Script)
                        --
                        Text("Script")
                        LocalizedText("toolbar.tab_script")
                        WorkspaceTabLabel(WorkbenchWorkspaceTab::Script)
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_MUTED})
                        Pickable::IGNORE
                    ]
                ]
                --
                @PetalsTextInputContainer
                Node {
                    width: px(164),
                    height: px(24),
                    flex_grow: 0.0,
                    flex_shrink: 1.0,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @{icons::icon(Icon::Search, 12.0, colors::TEXT_MUTED)}
                    --
                    @PetalsTextInput
                    SearchInputField
                    InheritableFont {
                        font: fonts::REGULAR,
                        font_size: size::COMPACT_FONT,
                    }
                    on(on_search_changed)
                ]
            ]
            --
            // Right group: Right-aligned Playback Transport + Utility Actions + Log + OS Window Controls
            Node {
                flex_shrink: 0.0,
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexEnd,
                column_gap: px(4),
            }
            WindowDragRegion
            on(on_titlebar_drag_press)
            Children [
                // Right-aligned playback transport cluster (Play/Pause, Step, Run File, Restart)
                Node {
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(3),
                    padding: UiRect::axes(px(5), px(2)),
                    border_radius: BorderRadius::all(px(6)),
                    border: UiRect::all(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @PetalsToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::Pause, 13.5)}
                            PlayPauseIcon
                        },
                        @variant: PetalsButtonVariant::Primary,
                    }
                    PlayPauseButton
                    Tooltip("Pause Preview")
                    on(on_play_pause_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::StepForward, 13.5)} },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    StepPlaybackButton
                    Tooltip("Step Next Dialogue")
                    on(on_step_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::FilePlay, 13.5)} },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    Tooltip("Run Active Script")
                    on(on_run_active_script_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 13.0)} },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    Tooltip("Restart Project (F5)")
                    on(on_restart_clicked)
                ]
                --
                // Subtle separator
                Node {
                    width: px(1),
                    height: px(18),
                    flex_shrink: 0.0,
                    margin: UiRect::horizontal(px(2)),
                }
                BackgroundColor({colors::PANEL_BORDER})
                Pickable::IGNORE
                --
                @PetalsToolButton {
                    @caption: bsn! {
                        @{icons::button_icon_colored(Icon::Undo2, 14.0, colors::TEXT_MUTED.with_alpha(0.35))}
                        UndoButtonIcon
                    },
                    @variant: PetalsButtonVariant::Plain,
                }
                UndoButton
                InteractionDisabled
                Tooltip("Undo (Cmd+Z)")
                on(on_undo_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! {
                        @{icons::button_icon_colored(Icon::Redo2, 14.0, colors::TEXT_MUTED.with_alpha(0.35))}
                        RedoButtonIcon
                    },
                    @variant: PetalsButtonVariant::Plain,
                }
                RedoButton
                InteractionDisabled
                Tooltip("Redo (Cmd+Shift+Z)")
                on(on_redo_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn_list! {
                        @{icons::button_icon(Icon::Save, 14.0)}
                        --
                        Node {
                            width: px(5),
                            height: px(5),
                            margin: UiRect::left(px(3)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        SaveDirtyDot
                        BackgroundColor({Color::NONE})
                        Pickable::IGNORE
                    },
                    @variant: PetalsButtonVariant::Normal,
                }
                Tooltip("Save All Scripts (Cmd+S)")
                on(on_save_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::CircleCheck, 14.0)} },
                    @variant: PetalsButtonVariant::Normal,
                }
                Tooltip("Check Project Diagnostics")
                on(on_check_clicked)
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Package, 14.0)} },
                    @variant: PetalsButtonVariant::Normal,
                }
                BuildToolbarButton
                Tooltip("Build")
                on(on_build_hdp_clicked)
                --
                @window_controls_scene(true)
            ]
        ]
    }
}

fn on_back_to_hub_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut guard: ResMut<UnsavedLeaveGuard>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
    mut open_project: MessageWriter<OpenProjectRequest>,
) {
    if let Some(destination) = guard_workbench_leave(
        &mut project,
        script_editor.as_deref_mut(),
        &mut guard,
        PendingLeaveDestination::ReturnToHub,
    ) {
        dispatch_leave_destination(destination, &mut return_hub, &mut open_project);
    }
}

fn on_open_project_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Open Hiraku Project Directory".to_string(),
        mode: FileDialogMode::PickFolder,
        initial_dir: Some(project.workspace_root.clone()),
        filters: Vec::new(),
        purpose: FileDialogPurpose::ToolbarOpenProject,
    });
}

/// Routes the toolbar **Open Project Directory** result through the unsaved-change guard so a
/// dirty `.hks` / `.hson` Workbench is NEVER replaced without an explicit Save / Discard decision.
fn handle_toolbar_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    guard: Option<ResMut<UnsavedLeaveGuard>>,
    mut return_hub: MessageWriter<ReturnToHubRequest>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    let mut guard = guard;
    let mut latest = None;
    for res in results.read() {
        if res.purpose == FileDialogPurpose::ToolbarOpenProject
            && let Some(dir) = res.paths.first().cloned()
        {
            latest = Some(OpenProjectRequest {
                dir,
                initial_script: None,
            });
        }
    }
    let Some(req) = latest else {
        return;
    };
    let destination = PendingLeaveDestination::OpenProject(req);
    let proceed = match guard.as_deref_mut() {
        Some(guard) => guard_workbench_leave(
            &mut project,
            script_editor.as_deref_mut(),
            guard,
            destination,
        ),
        None => Some(destination),
    };
    if let Some(destination) = proceed {
        dispatch_leave_destination(destination, &mut return_hub, &mut open_writer);
    }
}

fn on_search_changed(
    _: On<TextEditChange>,
    q_search: Single<&EditableText, With<SearchInputField>>,
    mut project: ResMut<EditorProject>,
) {
    let text = q_search.value().to_string();
    if project.search_query != text {
        project.search_query = text;
        project.bump();
    }
}

fn on_play_pause_clicked(
    _: On<Activate>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if playback.paused
        && runtime_status
            .as_deref()
            .is_some_and(RuntimeControlStatus::is_switch_quarantined)
    {
        let status = runtime_status.as_deref();
        if status.is_some_and(|s| s.switch_failed) {
            let detail = status
                .and_then(|s| s.last_error.as_deref())
                .unwrap_or("runtime failed to switch to the active project");
            project.log_error(format!(
                "Cannot start playback while project switch failed ({detail}). Press Restart (F5) to retry."
            ));
        } else {
            project.log_warn("Cannot start playback while the project switch is still pending");
        }
        project.open_logs_drawer();
        project.bump();
        redraw.write(RequestRedraw);
        return;
    }
    playback.paused = !playback.paused;
    if playback.paused {
        project.log_info("Preview paused");
    } else {
        project.log_info("Preview playing");
    }
    redraw.write(RequestRedraw);
}

#[cfg(not(target_arch = "wasm32"))]
fn on_step_clicked(
    _: On<Activate>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    playback: Res<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
    mut actions: MessageWriter<HirakuActionInput>,
    mut step_frame: MessageWriter<EngineStepFrameRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if runtime_status
        .as_deref()
        .is_some_and(|status| status.switch_failed)
    {
        let detail = runtime_status
            .as_deref()
            .and_then(|s| s.last_error.as_deref())
            .unwrap_or("runtime failed to switch to the active project");
        project.log_error(format!(
            "Cannot step runtime while project switch failed ({detail}). Press Restart (F5) to retry."
        ));
        project.open_logs_drawer();
        project.bump();
        redraw.write(RequestRedraw);
        return;
    }
    if playback.paused {
        step_frame.write(EngineStepFrameRequest);
    } else {
        actions.write(HirakuActionInput(HirakuAction::NextDialogue));
    }
    redraw.write(RequestRedraw);
}

#[cfg(target_arch = "wasm32")]
fn on_step_clicked(
    _: On<Activate>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut project: ResMut<EditorProject>,
    mut actions: MessageWriter<HirakuActionInput>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if runtime_status
        .as_deref()
        .is_some_and(|status| status.switch_failed)
    {
        let detail = runtime_status
            .as_deref()
            .and_then(|s| s.last_error.as_deref())
            .unwrap_or("runtime failed to switch to the active project");
        project.log_error(format!(
            "Cannot step runtime while project switch failed ({detail}). Press Restart (F5) to retry."
        ));
        project.open_logs_drawer();
        project.bump();
        redraw.write(RequestRedraw);
        return;
    }
    playback.paused = false;
    actions.write(HirakuActionInput(HirakuAction::NextDialogue));
    redraw.write(RequestRedraw);
}

/// Returns `true` only when `req` was authored by the exact live `EditorProject` session
/// (matching both root and immutable session ID), so requests queued before any project
/// replacement — including reopening the very same directory — are dropped (P0-A).
pub fn preview_request_matches_session(req: &PreviewLaunchRequest, project: &EditorProject) -> bool {
    req.origin_project_epoch == project.session_id && req.origin_project_root == project.root
}

/// Returns `true` while the runtime has not reconciled the active project (failed or still pending
/// switch, epoch mismatch, or a runner that is not yet ready to accept lifecycle requests), so
/// playback must stay paused and the old runner project can never start playing under B's identity.
pub fn runtime_switch_blocks_playback(status: &RuntimeControlStatus) -> bool {
    status.is_switch_quarantined() || !status.ready
}

#[allow(clippy::too_many_arguments)]
fn handle_preview_launch_requests(
    mut requests: MessageReader<PreviewLaunchRequest>,
    canvas: Option<Res<HirakuCanvas>>,
    status: Option<Res<RuntimeControlStatus>>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut gizmo: Option<ResMut<ViewportGizmoState>>,
    mut freeze: ResMut<ViewportSeekFreezeState>,
    mut images: ResMut<Assets<Image>>,
    mut control: MessageWriter<RuntimeControl>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let mut latest = None;
    for req in requests.read() {
        // Strictly reject delayed requests queued for a different project root (P0-A) so an old
        // preview can NEVER acquire the newly opened project's identity or epoch!
        if preview_request_matches_session(req, &project) {
            latest = Some(req.clone());
        }
    }
    let Some(req) = latest else {
        return;
    };
    // Never unpause while the runtime has not reconciled the active project (failed or still
    // pending switch): the old runner project would otherwise start playing under B's identity.
    let switch_blocks_playback = status
        .as_deref()
        .is_some_and(runtime_switch_blocks_playback);

    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(&mut project);
        if let Err(err) = se.flush_dirty_hson_to_project(&mut project) {
            project.log_error(err);
            project.bump();
        }
    }
    if !req.preserve_pause && !switch_blocks_playback {
        playback.paused = false;
        if let Some(g) = gizmo.as_deref_mut() {
            g.clear_for_play();
        }
    } else if let Some(g) = gizmo.as_deref_mut() {
        g.reset_transient_for_launch();
    }
    project.mark_preview_synced();
    let target_script = req.script_path;
    let target_line = req.target_line.filter(|&l| l > 0);

    let is_dirty = project.has_dirty_documents();
    let overlay = project.build_vfs_overlay();
    let rt_cmd = RuntimeControl::RestartWithOverlayAtLine {
        overlay,
        entry_script: target_script.clone(),
        target_line,
    };
    let seek_label = match (&target_script, target_line) {
        (Some(path), Some(line)) => {
            if is_dirty {
                project.log_info(format!("Previewing unsaved draft {path}:{line}..."));
            } else {
                project.log_info(format!("Running {path}:{line}..."));
            }
            Some(format!("{path}:{line}"))
        }
        (Some(path), None) => {
            if is_dirty {
                project.log_info(format!("Previewing unsaved draft {path}..."));
            } else {
                project.log_info(format!("Running {path}..."));
            }
            None
        }
        (None, _) => {
            if is_dirty {
                project.log_info("Previewing unsaved project drafts...");
            } else {
                project.log_info("Restarting saved project...");
            }
            None
        }
    };

    // For command-level jumps (`target_line > 1`), freeze the Game Preview on the previous frame
    // while fast-forwarding silently in the background, then cut straight to the destination frame.
    if let Some(label) = seek_label {
        freeze.record_launch_status_baseline(status.as_deref());
        freeze.begin_seek(
            &mut commands,
            canvas.as_deref(),
            rt_cmd,
            label,
            &mut control,
            &mut redraw,
        );
    } else {
        freeze.clear(&mut commands, &mut images);
        control.write(rt_cmd);
        redraw.write(RequestRedraw);
    }
}

fn on_run_active_script_clicked(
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
    preview_req.write(PreviewLaunchRequest {
        origin_project_root: project.root.clone(),
        origin_project_epoch: project.session_id,
        script_path: Some(path),
        target_line: None,
        preserve_pause: false,
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn on_restart_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    process_state: Option<Res<EngineProcessState>>,
    mut engine_restarts: MessageWriter<EngineRestartRequest>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if matches!(process_state.as_deref(), Some(EngineProcessState::Crashed { .. })) {
        engine_restarts.write(EngineRestartRequest);
        redraw.write(RequestRedraw);
        return;
    }
    preview_req.write(PreviewLaunchRequest {
        origin_project_root: project.root.clone(),
        origin_project_epoch: project.session_id,
        script_path: None,
        target_line: None,
        preserve_pause: false,
    });
}

#[cfg(target_arch = "wasm32")]
fn on_restart_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    preview_req.write(PreviewLaunchRequest {
        origin_project_root: project.root.clone(),
        origin_project_epoch: project.session_id,
        script_path: None,
        target_line: None,
        preserve_pause: false,
    });
}

fn on_undo_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
) {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(&mut project);
    }
    if project.can_undo_active()
        && let Some(target) = project.undo_active_with_target()
        && let Some(se) = script_editor.as_deref_mut()
    {
        se.sync_undo_target_from_project(&project, &target);
    }
}

fn on_redo_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
) {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(&mut project);
    }
    if project.can_redo_active()
        && let Some(target) = project.redo_active_with_target()
        && let Some(se) = script_editor.as_deref_mut()
    {
        se.sync_undo_target_from_project(&project, &target);
    }
}

fn on_save_clicked(
    _: On<Activate>,
    layout: Res<EditorLayoutState>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
) {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(&mut project);
        if let Err(err) = se.flush_dirty_hson_to_project(&mut project) {
            project.log_error(err);
            project.bump();
        }
        if let Err(err) = se.save_dirty_hson_buffers(&mut project) {
            project.log_error(err);
            project.bump();
        }
    }
    if project.has_unsaved_changes()
        && let Err(err) = project.save_all_dirty()
    {
        project.log_error(err);
        project.bump();
    }
    if let Some(se) = script_editor.as_deref_mut() {
        se.sync_all_hson_saved_state_from_project(&project);
    }
    project.persist_metadata_and_session(
        layout.left_width,
        layout.right_width,
        layout.viewport_ratio,
    );
}

fn on_workspace_tab_pressed(
    mut press: On<PointerPress>,
    tabs: Query<&WorkspaceTabButton>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = tabs.get(press.event_target()) {
        *workspace_tab = btn.0;
        press.propagate(false);
    }
}

fn on_check_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
) {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(&mut project);
    }
    project.run_diagnostics();
}

fn on_build_hdp_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if popover.open {
        popover.open = false;
        popover.volume_dropdown_open = false;
        redraw.write(RequestRedraw);
        return;
    }
    let switched_project = popover.last_project_root.as_ref() != Some(&project.root);
    if switched_project || popover.output_filename.trim().is_empty() {
        let slug = crate::model::asset_import::normalize_asset_slug(&project.name);
        popover.output_filename = format!("{slug}.hdp");
        popover.last_project_root = Some(project.root.clone());
    }
    popover.pending_seed_output = true;
    popover.pending_seed_custom_vol = popover.volume_split == BuildVolumePreset::Custom;
    popover.volume_dropdown_open = false;
    popover.open = true;
    popover.just_opened = true;
    redraw.write(RequestRedraw);
}

fn on_build_popover_absorb_press(
    mut press: On<PointerPress>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if popover.volume_dropdown_open {
        popover.volume_dropdown_open = false;
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

fn on_build_popover_close_clicked(
    _: On<Activate>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    popover.open = false;
    popover.volume_dropdown_open = false;
    redraw.write(RequestRedraw);
}

fn on_build_output_name_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<BuildOutputNameInput>>,
    mut popover: ResMut<BuildPopoverState>,
) {
    popover.output_filename = q_input.value().to_string();
}

fn on_build_encryption_passphrase_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<BuildEncryptionPassphraseInput>>,
    mut popover: ResMut<BuildPopoverState>,
) {
    popover.encryption_passphrase = q_input.value().to_string();
}

fn on_build_custom_volume_changed(
    _: On<TextEditChange>,
    mut q_input: Single<&mut EditableText, With<BuildCustomVolumeInput>>,
    mut popover: ResMut<BuildPopoverState>,
) {
    let raw = q_input.value().to_string();
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits != raw {
        q_input.queue_edit(TextEdit::SelectAll);
        q_input.queue_edit(TextEdit::Insert(digits.clone().into()));
    }
    popover.custom_volume_mib = digits;
}

fn on_build_compression_press(
    mut press: On<PointerPress>,
    q_pills: Query<&BuildCompressionPill>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(pill) = q_pills.get(press.event_target()) {
        popover.compression = pill.0;
        popover.volume_dropdown_open = false;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_build_uastc_toggle_changed(
    ev: On<ValueChange<bool>>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    popover.enable_uastc = ev.value;
    popover.volume_dropdown_open = false;
    redraw.write(RequestRedraw);
}

fn on_build_uastc_level_press(
    mut press: On<PointerPress>,
    q_pills: Query<&BuildUastcLevelPill>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(pill) = q_pills.get(press.event_target()) {
        popover.uastc_quality = pill.0;
        popover.volume_dropdown_open = false;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_build_uastc_rdo_toggle_changed(
    ev: On<ValueChange<bool>>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    popover.uastc_rdo = ev.value;
    popover.volume_dropdown_open = false;
    redraw.write(RequestRedraw);
}

fn on_build_bytecode_toggle_changed(
    ev: On<ValueChange<bool>>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    popover.compile_bytecode = ev.value;
    popover.volume_dropdown_open = false;
    redraw.write(RequestRedraw);
}

fn on_build_volume_dropdown_press(
    mut press: On<PointerPress>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    popover.volume_dropdown_open = !popover.volume_dropdown_open;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_build_volume_option_press(
    mut press: On<PointerPress>,
    q_opts: Query<&BuildVolumeOption>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(opt) = q_opts.get(press.event_target()) {
        popover.volume_split = opt.0;
        popover.volume_dropdown_open = false;
        if opt.0 == BuildVolumePreset::Custom {
            if popover.custom_volume_mib.trim().is_empty() {
                popover.custom_volume_mib = "64".to_string();
            }
            popover.pending_seed_custom_vol = true;
        }
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_build_video_press(
    mut press: On<PointerPress>,
    q_pills: Query<&BuildVideoPill>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(pill) = q_pills.get(press.event_target()) {
        popover.video_quality = pill.0;
        popover.volume_dropdown_open = false;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn save_project_before_build(
    project: &mut EditorProject,
    mut script_editor: Option<&mut ScriptEditorState>,
) -> Result<(), String> {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(project);
        se.flush_dirty_hson_to_project(project)?;
        se.save_dirty_hson_buffers(project)?;
    }
    if project.has_unsaved_changes() {
        project.save_all_dirty()?;
    }
    if let Some(se) = script_editor {
        se.sync_all_hson_saved_state_from_project(project);
    }
    Ok(())
}

fn on_build_confirm_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut popover: ResMut<BuildPopoverState>,
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    mut build_job: ResMut<HdpBuildJob>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if build_job.rx.is_some() {
        project.log_warn("Build already in progress.");
        project.open_logs_drawer();
        return;
    }
    if let Err(err) = save_project_before_build(&mut project, script_editor.as_deref_mut()) {
        project.log_error(format!("Save before build failed: {err}"));
        project.open_logs_drawer();
        project.bump();
        redraw.write(RequestRedraw);
        return;
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = build_job;
        popover.open = false;
        project.log_warn("Packaging is only available on desktop.");
        project.open_logs_drawer();
        redraw.write(RequestRedraw);
        return;
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let project_root = project.root.clone();
        let temp_dir = project.structure.temp_dir.clone();
        let build_dir = project.structure.build_dir.clone();
        let name = project.name.clone();

        let raw_name = popover.output_filename.trim();
        let filename = if raw_name.is_empty() {
            format!("{}.hdp", crate::model::asset_import::normalize_asset_slug(&name))
        } else if raw_name.ends_with(".hdp") {
            raw_name.to_string()
        } else {
            format!("{raw_name}.hdp")
        };
        let output_path = build_dir.join(&filename);

        let compression = match popover.compression {
            BuildCompressionPreset::ZstdFast => CompressionOptions {
                method: CompressionMethod::ZSTD,
                level: 3,
                ..Default::default()
            },
            BuildCompressionPreset::ZstdBest => CompressionOptions {
                method: CompressionMethod::ZSTD,
                level: 9,
                ..Default::default()
            },
            BuildCompressionPreset::Store => CompressionOptions {
                method: CompressionMethod::STORED,
                level: 0,
                ..Default::default()
            },
        };
        let max_volume_size = match popover.volume_split {
            BuildVolumePreset::Single => None,
            BuildVolumePreset::MiB8 => Some(8 * 1024 * 1024),
            BuildVolumePreset::MiB32 => Some(32 * 1024 * 1024),
            BuildVolumePreset::MiB128 => Some(128 * 1024 * 1024),
            BuildVolumePreset::MiB512 => Some(512 * 1024 * 1024),
            BuildVolumePreset::GiB1 => Some(1024 * 1024 * 1024),
            BuildVolumePreset::GiB2 => Some(2 * 1024 * 1024 * 1024),
            BuildVolumePreset::Custom => {
                let mib = popover
                    .custom_volume_mib
                    .trim()
                    .parse::<usize>()
                    .unwrap_or(64)
                    .max(1);
                Some(mib.saturating_mul(1024 * 1024))
            }
        };
        let uastc = popover.enable_uastc;
        let uastc_quality = popover.uastc_quality;
        let uastc_rdo = popover.uastc_rdo;
        let uastc_cache = true;
        let bytecode = popover.compile_bytecode;
        let av1_crf = match popover.video_quality {
            BuildVideoPreset::High => 26,
            BuildVideoPreset::Balanced => 32,
            BuildVideoPreset::Compact => 38,
        };
        let encryption = if popover.encryption_passphrase.is_empty() {
            None
        } else {
            Some(EncryptionOptions::chacha20_poly1305(HdpKey::passphrase(
                popover.encryption_passphrase.clone(),
            )))
        };
        let options = crate::model::HdpBuildOptions {
            av1_crf,
            output_path: Some(output_path),
            pack: PackOptions {
                compression,
                max_volume_size,
                encryption,
                ..Default::default()
            },
            uastc,
            uastc_quality,
            uastc_rdo,
            uastc_cache,
            bytecode,
            ..Default::default()
        };

        popover.open = false;
        popover.volume_dropdown_open = false;
        project.log_info(format!("Building {filename}..."));
        project.open_logs_drawer();
        redraw.write(RequestRedraw);

        let (tx, rx) = std::sync::mpsc::channel();
        build_job.rx = Some(std::sync::Mutex::new(rx));
        std::thread::spawn(move || {
            let res = crate::model::build_hdp_package(
                &project_root,
                &temp_dir,
                &build_dir,
                &name,
                &options,
            );
            let _ = tx.send(res);
        });
    }
}

fn on_build_popover_overlay_dismissed(
    ev: On<OverlayDismissed>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if popover.overlay_token == Some(ev.entity) {
        popover.overlay_token = None;
        if popover.open {
            popover.open = false;
            popover.volume_dropdown_open = false;
            redraw.write(RequestRedraw);
        }
    }
}

fn on_build_volume_overlay_dismissed(
    ev: On<OverlayDismissed>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if popover.volume_overlay_token == Some(ev.entity) {
        popover.volume_overlay_token = None;
        if popover.volume_dropdown_open {
            popover.volume_dropdown_open = false;
            redraw.write(RequestRedraw);
        }
    }
}

fn on_help_overlay_dismissed(
    ev: On<OverlayDismissed>,
    mut help_menu: ResMut<HelpMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if help_menu.overlay_token == Some(ev.entity) {
        help_menu.overlay_token = None;
        if help_menu.open {
            help_menu.open = false;
            redraw.write(RequestRedraw);
        }
    }
}

/// Synchronizes toolbar popovers (and the nested Build volume dropdown) with `OverlayStack` so
/// pressing `Escape` dismisses strictly the most-recently-opened overlay before reaching any
/// underlying `DialogShell`.
fn sync_toolbar_overlay_stack(
    focus: Option<Res<InputFocus>>,
    mut stack: ResMut<OverlayStack>,
    mut build_popover: ResMut<BuildPopoverState>,
    mut help_menu: ResMut<HelpMenuState>,
    entities: Query<()>,
    mut commands: Commands,
) {
    let previous_focus = focus.as_deref().and_then(InputFocus::get);

    if let Some(tok) = build_popover.overlay_token
        && !entities.contains(tok)
    {
        build_popover.overlay_token = None;
    }
    if let Some(tok) = build_popover.volume_overlay_token
        && !entities.contains(tok)
    {
        build_popover.volume_overlay_token = None;
    }
    if let Some(tok) = help_menu.overlay_token
        && !entities.contains(tok)
    {
        help_menu.overlay_token = None;
    }

    if build_popover.open {
        if build_popover.overlay_token.is_none() {
            let tok = commands
                .spawn_empty()
                .observe(on_build_popover_overlay_dismissed)
                .id();
            stack.push(tok, previous_focus);
            build_popover.overlay_token = Some(tok);
        }
        if build_popover.volume_dropdown_open {
            if build_popover.volume_overlay_token.is_none() {
                let tok = commands
                    .spawn_empty()
                    .observe(on_build_volume_overlay_dismissed)
                    .id();
                stack.push(tok, previous_focus);
                build_popover.volume_overlay_token = Some(tok);
            }
        } else if let Some(tok) = build_popover.volume_overlay_token.take() {
            commands.queue(move |world: &mut World| {
                dismiss_overlay(world, tok, OverlayDismissReason::Programmatic);
            });
        }
    } else {
        if let Some(tok) = build_popover.volume_overlay_token.take() {
            commands.queue(move |world: &mut World| {
                dismiss_overlay(world, tok, OverlayDismissReason::Programmatic);
            });
        }
        if let Some(tok) = build_popover.overlay_token.take() {
            commands.queue(move |world: &mut World| {
                dismiss_overlay(world, tok, OverlayDismissReason::Programmatic);
            });
        }
    }

    if help_menu.open {
        if help_menu.overlay_token.is_none() {
            let tok = commands
                .spawn_empty()
                .observe(on_help_overlay_dismissed)
                .id();
            stack.push(tok, previous_focus);
            help_menu.overlay_token = Some(tok);
        }
    } else if let Some(tok) = help_menu.overlay_token.take() {
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, tok, OverlayDismissReason::Programmatic);
        });
    }
}

fn anchor_logical_rect(comp: &ComputedNode, tf: &UiGlobalTransform) -> Option<Rect> {
    let size = comp.size() * comp.inverse_scale_factor();
    if size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let (_, _, center) = tf.to_scale_angle_translation();
    Some(Rect::from_center_size(
        center * comp.inverse_scale_factor(),
        size,
    ))
}

fn resolve_popover_viewport(
    entity: Entity,
    q_cam: &Query<&ComputedUiTargetCamera>,
    panels: &PanelWindowQuery,
    headless: Option<&crate::automation::HeadlessRenderTarget>,
) -> Vec2 {
    let win = q_cam
        .get(entity)
        .ok()
        .and_then(ComputedUiTargetCamera::get)
        .and_then(|c| panels.multi.window_for_camera(c))
        .and_then(|w| panels.windows.get(w).ok().map(|(_, win)| win))
        .or_else(|| panels.primary_window());
    win.map(Window::size)
        .or_else(|| headless.map(|h| h.size.as_vec2()))
        .unwrap_or(Vec2::new(1280.0, 800.0))
}

fn dismiss_build_popover(
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_overlay: Query<Entity, (With<BuildPopoverOverlay>, Without<BuildToolbarButton>)>,
    q_trigger: Query<Entity, (With<BuildToolbarButton>, Without<BuildPopoverOverlay>)>,
    mut popover: ResMut<BuildPopoverState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !popover.open {
        return;
    }
    if popover.just_opened {
        popover.just_opened = false;
        return;
    }
    if mouse.just_pressed(MouseButton::Left) || mouse.just_pressed(MouseButton::Right) {
        let Ok(overlay_ent) = q_overlay.single() else {
            return;
        };
        let trigger_ent = q_trigger.single().ok();
        let inside = hover_map.values().any(|map| {
            map.keys().any(|&e| {
                e == overlay_ent
                    || trigger_ent == Some(e)
                    || parents
                        .iter_ancestors(e)
                        .any(|a| a == overlay_ent || trigger_ent == Some(a))
            })
        });
        if !inside {
            popover.open = false;
            popover.volume_dropdown_open = false;
            redraw.write(RequestRedraw);
        }
    }
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct BuildPopoverQueries<'w, 's> {
    overlay: Query<
        'w,
        's,
        (Entity, &'static mut Node, Option<&'static ComputedNode>),
        (
            With<BuildPopoverOverlay>,
            Without<BuildVolumeDropdownMenu>,
            Without<BuildCustomVolumeWrapper>,
        ),
    >,
    build_btn: Query<
        'w,
        's,
        (&'static ComputedNode, &'static UiGlobalTransform),
        With<BuildToolbarButton>,
    >,
    target_cam: Query<'w, 's, &'static ComputedUiTargetCamera>,
    vol_menu: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<BuildVolumeDropdownMenu>,
            Without<BuildPopoverOverlay>,
            Without<BuildCustomVolumeWrapper>,
        ),
    >,
    custom_wrap: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<BuildCustomVolumeWrapper>,
            Without<BuildPopoverOverlay>,
            Without<BuildVolumeDropdownMenu>,
        ),
    >,
    output_input: Query<
        'w,
        's,
        &'static mut EditableText,
        (With<BuildOutputNameInput>, Without<BuildCustomVolumeInput>),
    >,
    custom_input: Query<
        'w,
        's,
        &'static mut EditableText,
        (With<BuildCustomVolumeInput>, Without<BuildOutputNameInput>),
    >,
    dir_label: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<BuildOutputDirLabel>,
            Without<BuildConfirmLabel>,
            Without<BuildVolumeDropdownLabel>,
            Without<BuildUastcSummaryLabel>,
        ),
    >,
    vol_label: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<BuildVolumeDropdownLabel>,
            Without<BuildOutputDirLabel>,
            Without<BuildConfirmLabel>,
            Without<BuildUastcSummaryLabel>,
        ),
    >,
    uastc_summary_label: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<BuildUastcSummaryLabel>,
            Without<BuildOutputDirLabel>,
            Without<BuildVolumeDropdownLabel>,
            Without<BuildConfirmLabel>,
        ),
    >,
    comp_pills: Query<
        'w,
        's,
        (
            &'static BuildCompressionPill,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            Without<BuildUastcLevelPill>,
            Without<BuildVideoPill>,
            Without<BuildVolumeOption>,
        ),
    >,
    uastc_level_pills: Query<
        'w,
        's,
        (
            &'static BuildUastcLevelPill,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            Without<BuildCompressionPill>,
            Without<BuildVideoPill>,
            Without<BuildVolumeOption>,
        ),
    >,
    uastc_checkbox: Query<'w, 's, (Entity, Has<Checked>), With<BuildUastcCheckbox>>,
    uastc_rdo_checkbox: Query<'w, 's, (Entity, Has<Checked>), With<BuildUastcRdoCheckbox>>,
    bytecode_checkbox: Query<'w, 's, (Entity, Has<Checked>), With<BuildBytecodeCheckbox>>,
    vol_opts: Query<
        'w,
        's,
        (&'static BuildVolumeOption, &'static mut BackgroundColor),
        (
            Without<BuildCompressionPill>,
            Without<BuildUastcLevelPill>,
            Without<BuildVideoPill>,
        ),
    >,
    vid_pills: Query<
        'w,
        's,
        (
            &'static BuildVideoPill,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            Without<BuildCompressionPill>,
            Without<BuildUastcLevelPill>,
            Without<BuildVolumeOption>,
        ),
    >,
    confirm_btn: Query<'w, 's, (Entity, Has<InteractionDisabled>), With<BuildConfirmButton>>,
    confirm_lbl: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<BuildConfirmLabel>,
            Without<BuildOutputDirLabel>,
            Without<BuildVolumeDropdownLabel>,
            Without<BuildUastcSummaryLabel>,
        ),
    >,
}

fn sync_build_popover_ui(
    project: Res<EditorProject>,
    build_job: Res<HdpBuildJob>,
    panels: PanelWindowQuery,
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    mut popover: ResMut<BuildPopoverState>,
    mut ui: BuildPopoverQueries,
    mut commands: Commands,
) {
    if let Ok((overlay_ent, mut node, overlay_comp)) = ui.overlay.single_mut() {
        let desired = if popover.open {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != desired {
            node.display = desired;
        }
        if popover.open {
            let viewport = resolve_popover_viewport(
                overlay_ent,
                &ui.target_cam,
                &panels,
                headless.as_deref(),
            );
            let measured = overlay_comp
                .map(|c| c.size() * c.inverse_scale_factor())
                .filter(|s| s.x > 0.0 && s.y > 0.0)
                .unwrap_or(Vec2::new(356.0, 380.0));
            let pos = if let Ok((btn_comp, btn_tf)) = ui.build_btn.single()
                && let Some(anchor_rect) = anchor_logical_rect(btn_comp, btn_tf)
            {
                compute_popover_position(
                    anchor_rect,
                    measured,
                    viewport,
                    PopoverPlacement::BottomEnd,
                    6.0,
                )
            } else {
                clamp_overlay(
                    Vec2::new(viewport.x - measured.x - 10.0, 46.0),
                    measured,
                    viewport,
                )
                .min
            };
            node.right = Val::Auto;
            if node.left != px(pos.x) || node.top != px(pos.y) {
                node.left = px(pos.x);
                node.top = px(pos.y);
            }
        }
    }
    if !popover.open {
        return;
    }

    if popover.pending_seed_output
        && let Ok(mut editable) = ui.output_input.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(popover.output_filename.clone().into()));
        popover.pending_seed_output = false;
    }

    if popover.pending_seed_custom_vol
        && let Ok(mut editable) = ui.custom_input.single_mut()
    {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(popover.custom_volume_mib.clone().into()));
        popover.pending_seed_custom_vol = false;
    }

    if let Ok(mut dir_txt) = ui.dir_label.single_mut() {
        let desired = format!("Output: {}", project.structure.build_dir.display());
        if dir_txt.0 != desired {
            dir_txt.0 = desired;
        }
    }

    if let Ok(mut vol_lbl) = ui.vol_label.single_mut() {
        let desired = popover.volume_split.label();
        if vol_lbl.0 != desired {
            vol_lbl.0 = desired.to_string();
        }
    }

    if let Ok(mut menu_node) = ui.vol_menu.single_mut() {
        let desired = if popover.volume_dropdown_open {
            Display::Flex
        } else {
            Display::None
        };
        if menu_node.display != desired {
            menu_node.display = desired;
        }
    }

    if let Ok(mut custom_node) = ui.custom_wrap.single_mut() {
        let desired = if popover.volume_split == BuildVolumePreset::Custom {
            Display::Flex
        } else {
            Display::None
        };
        if custom_node.display != desired {
            custom_node.display = desired;
        }
    }

    let style_pill = |active: bool, bg: &mut BackgroundColor, border: &mut BorderColor| {
        let next_bg = if active {
            colors::TAB_ACTIVE_BG
        } else {
            colors::GRAPH_PORT_BG.with_alpha(0.45)
        };
        let next_border = BorderColor::all(if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            colors::PANEL_BORDER
        });
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
        if *border != next_border {
            *border = next_border;
        }
    };

    for (pill, mut bg, mut border) in &mut ui.comp_pills {
        style_pill(pill.0 == popover.compression, &mut bg, &mut border);
    }
    if let Ok((ent, is_checked)) = ui.uastc_checkbox.single() {
        if popover.enable_uastc && !is_checked {
            commands.entity(ent).insert(Checked);
        } else if !popover.enable_uastc && is_checked {
            commands.entity(ent).remove::<Checked>();
        }
    }
    for (pill, mut bg, mut border) in &mut ui.uastc_level_pills {
        style_pill(pill.0 == popover.uastc_quality, &mut bg, &mut border);
    }
    if let Ok((ent, is_checked)) = ui.uastc_rdo_checkbox.single() {
        if popover.uastc_rdo && !is_checked {
            commands.entity(ent).insert(Checked);
        } else if !popover.uastc_rdo && is_checked {
            commands.entity(ent).remove::<Checked>();
        }
    }
    if let Ok(mut summary) = ui.uastc_summary_label.single_mut() {
        let desired = if popover.uastc_rdo {
            format!("{} · RDO", popover.uastc_quality.label())
        } else {
            popover.uastc_quality.label().to_string()
        };
        if summary.0 != desired {
            summary.0 = desired;
        }
    }
    if let Ok((ent, is_checked)) = ui.bytecode_checkbox.single() {
        if popover.compile_bytecode && !is_checked {
            commands.entity(ent).insert(Checked);
        } else if !popover.compile_bytecode && is_checked {
            commands.entity(ent).remove::<Checked>();
        }
    }
    for (opt, mut bg) in &mut ui.vol_opts {
        let next_bg = if opt.0 == popover.volume_split {
            colors::TAB_ACTIVE_BG
        } else {
            Color::NONE
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
    }
    for (pill, mut bg, mut border) in &mut ui.vid_pills {
        style_pill(pill.0 == popover.video_quality, &mut bg, &mut border);
    }

    let running = build_job.rx.is_some();
    if let Ok((btn_ent, is_disabled)) = ui.confirm_btn.single() {
        if running && !is_disabled {
            commands.entity(btn_ent).insert(InteractionDisabled);
        } else if !running && is_disabled {
            commands.entity(btn_ent).remove::<InteractionDisabled>();
        }
    }
    if let Ok(mut lbl) = ui.confirm_lbl.single_mut() {
        let desired = if running { "Building..." } else { "Build" };
        if lbl.0 != desired {
            lbl.0 = desired.to_string();
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_duration_ms(ms: u128) -> String {
    if ms >= 1000 {
        format!("{:.1}s", (ms as f64) / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

fn poll_hdp_build_job(
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    mut build_job: ResMut<HdpBuildJob>,
    mut project: ResMut<EditorProject>,
) {
    let result = {
        let Some(rx_mutex) = build_job.rx.as_ref() else {
            return;
        };
        let Ok(rx) = rx_mutex.lock() else {
            return;
        };
        match rx.try_recv() {
            Ok(res) => Some(res),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("Build worker exited unexpectedly".to_string()))
            }
        }
    };
    let Some(res) = result else {
        return;
    };
    build_job.rx = None;
    match res {
        Ok(report) => {
            let mut details = vec![
                format!("{} files", report.total_files),
                format_bytes(report.archive_bytes),
                format_duration_ms(report.elapsed_ms),
            ];
            if report.uastc_enabled {
                details.push("UASTC".to_string());
            }
            if report.bytecode_enabled {
                details.push("Bytecode".to_string());
            }
            if report.volume_count > 1 {
                details.push(format!("{} volumes", report.volume_count));
            }
            if !report.transcoded_videos.is_empty() {
                details.push(format!("{} video(s) converted", report.transcoded_videos.len()));
            }
            project.log_info(format!(
                "Build complete: {} ({})",
                report.output_path.display(),
                details.join(", "),
            ));
            for warn in &report.warnings {
                project.log_warn(warn.clone());
            }
        }
        Err(err) => {
            project.log_error(format!("Build failed: {err}"));
        }
    }
    project.open_logs_drawer();
    project.bump();
}

#[allow(clippy::too_many_arguments)]
fn handle_editor_shortcuts(
    view_mode: Res<AppViewMode>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), With<EditableText>>,
    code_surface: Query<(), With<CodeEditorSurface>>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    layout: Res<EditorLayoutState>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    if *view_mode != AppViewMode::Workbench {
        return;
    }
    let cmd = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    if cmd && keys.just_pressed(KeyCode::KeyS) {
        if let Some(se) = script_editor.as_deref_mut() {
            se.flush_pending_edits(&mut project);
            if let Err(err) = se.flush_dirty_hson_to_project(&mut project) {
                project.log_error(err);
                project.bump();
            }
            if let Err(err) = se.save_dirty_hson_buffers(&mut project) {
                project.log_error(err);
                project.bump();
            }
        }
        if project.has_unsaved_changes()
            && let Err(err) = project.save_all_dirty()
        {
            project.log_error(err);
            project.bump();
        }
        if let Some(se) = script_editor.as_deref_mut() {
            se.sync_all_hson_saved_state_from_project(&project);
        }
        project.persist_metadata_and_session(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
        return;
    }

    if keys.just_pressed(KeyCode::F5) {
        if let Some(se) = script_editor.as_deref_mut() {
            se.flush_pending_edits(&mut project);
        }
        if shift
            && let Some(path) = project.active_tab.clone()
            && !project.is_ui_script(&path)
            && project
                .documents
                .get(&path)
                .is_some_and(|d| !crate::model::graph::is_library_module(&d.source))
        {
            let target_line = project.selected_command_item().map(|c| c.line);
            preview_req.write(PreviewLaunchRequest {
                origin_project_root: project.root.clone(),
                origin_project_epoch: project.session_id,
                script_path: Some(path),
                target_line,
                preserve_pause: false,
            });
        } else {
            preview_req.write(PreviewLaunchRequest {
                origin_project_root: project.root.clone(),
                origin_project_epoch: project.session_id,
                script_path: None,
                target_line: None,
                preserve_pause: false,
            });
        }
        return;
    }

    let in_feathers_input = focus.get().is_some_and(|e| editable.contains(e));
    let in_code_editor = focus.get().is_some_and(|e| code_surface.contains(e));

    if !in_feathers_input && cmd && !shift {
        if keys.just_pressed(KeyCode::Digit1) {
            *workspace_tab = WorkbenchWorkspaceTab::Story;
            return;
        }
        if keys.just_pressed(KeyCode::Digit2) {
            *workspace_tab = WorkbenchWorkspaceTab::Characters;
            return;
        }
        if keys.just_pressed(KeyCode::Digit3) {
            *workspace_tab = WorkbenchWorkspaceTab::Ui;
            return;
        }
        if keys.just_pressed(KeyCode::Digit4) {
            *workspace_tab = WorkbenchWorkspaceTab::Script;
            return;
        }
    }

    // Don't hijack editing shortcuts while typing inside a FeathersTextInput or CodeEditorSurface.
    if in_feathers_input || in_code_editor {
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyL) {
        project.show_line_numbers = !project.show_line_numbers;
        project.session_dirty = true;
        project.bump();
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyX) {
        if let Some(script) = runtime_status
            .as_deref()
            .and_then(|s| s.current_script.as_deref())
        {
            let line = runtime_status.as_deref().and_then(|s| s.current_line);
            project.focus_playing(script, line);
        }
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyD) {
        project.duplicate_selected_command();
        return;
    }

    if cmd && keys.just_pressed(KeyCode::Slash) {
        project.toggle_comment_selected_command();
        return;
    }

    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if alt && keys.just_pressed(KeyCode::ArrowUp) {
        project.move_selected_command(-1);
        return;
    }
    if alt && keys.just_pressed(KeyCode::ArrowDown) {
        project.move_selected_command(1);
        return;
    }

    if cmd && keys.just_pressed(KeyCode::KeyZ) {
        if let Some(se) = script_editor.as_deref_mut() {
            se.flush_pending_edits(&mut project);
        }
        let target = if shift {
            project.redo_active_with_target()
        } else {
            project.undo_active_with_target()
        };
        if let Some(target) = target
            && let Some(se) = script_editor.as_deref_mut()
        {
            se.sync_undo_target_from_project(&project, &target);
        }
    }
}

fn sync_runtime_feedback(
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut tracker: ResMut<RuntimeFeedbackTracker>,
    mut project: ResMut<EditorProject>,
) {
    use hiraku_engine::runtime_control::SeekOutcome;

    let Some(status) = runtime_status else {
        return;
    };
    if !status.is_changed() {
        return;
    };
    let state = status.restart;
    let diag_count = status.diagnostics.len();
    let seek_outcome = status.seek_outcome;
    let switch_failed = status.switch_failed;
    let seeking = status.seeking;
    let settling = status.settling;
    let last_error = status.last_error.clone();
    if state == tracker.last_restart
        && diag_count == tracker.last_diag_count
        && seek_outcome == tracker.last_seek_outcome
        && switch_failed == tracker.last_switch_failed
        && seeking == tracker.last_seeking
        && settling == tracker.last_settling
        && last_error == tracker.last_error
    {
        return;
    }
    tracker.last_restart = state;
    tracker.last_diag_count = diag_count;
    tracker.last_seek_outcome = seek_outcome;
    tracker.last_switch_failed = switch_failed;
    tracker.last_seeking = seeking;
    tracker.last_settling = settling;
    tracker.last_error = last_error;

    if switch_failed {
        let detail = status
            .last_error
            .as_deref()
            .unwrap_or("runtime retained previous project");
        project.log_error(format!(
            "Project switch failed: {detail} (press Restart / F5 to retry)"
        ));
        project.open_logs_drawer();
        project.bump();
        return;
    }

    let where_at = match (status.current_script.as_deref(), status.current_line) {
        (Some(script), Some(line)) => format!(" ({script}:{line})"),
        (Some(script), None) => format!(" ({script})"),
        _ => String::new(),
    };

    match state {
        RestartState::Compiling => {
            project.log_info("Compiling story scripts...");
        }
        RestartState::Failed => {
            project.apply_runtime_diagnostics(&status.diagnostics, status.last_error.as_deref());
        }
        RestartState::Restarted | RestartState::Applying => {
            if !status.diagnostics.is_empty() {
                project.apply_runtime_diagnostics(&status.diagnostics, None);
            } else if state == RestartState::Restarted {
                project.diagnostics.clear();
                match seek_outcome {
                    Some(SeekOutcome::BlockedByChoice) => {
                        project.log_warn(format!(
                            "Seek blocked by choice prompt{where_at} — select an option to continue"
                        ));
                    }
                    Some(SeekOutcome::BlockedByModal) => {
                        project.log_warn(format!(
                            "Seek blocked by interactive modal screen{where_at}"
                        ));
                    }
                    Some(SeekOutcome::Unreachable) => {
                        project.log_warn(format!(
                            "Seek target line was unreachable on current execution path{where_at}"
                        ));
                    }
                    Some(SeekOutcome::TimedOut) => {
                        project.log_warn(format!(
                            "Seek timed out before reaching target line{where_at}"
                        ));
                    }
                    Some(SeekOutcome::Failed) => {
                        let detail = status
                            .last_error
                            .as_deref()
                            .map(|e| format!(": {e}"))
                            .unwrap_or_default();
                        project.log_error(format!("Seek failed{where_at}{detail}"));
                    }
                    None | Some(SeekOutcome::Arrived) => {
                        // A blocked or in-flight seek (or unfinished settling) has no terminal
                        // outcome yet: never report a stale "ready" for that restarted request.
                        if seeking || settling {
                            return;
                        }
                        project.log_info("Live runtime ready");
                    }
                }
                project.bump();
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_toolbar_labels(
    project: Res<EditorProject>,
    script_editor: Option<Res<ScriptEditorState>>,
    playback: Res<ViewportPlaybackState>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    mut q_title: Query<
        &mut Text,
        (
            With<ProjectTitleLabel>,
            Without<PlayPauseIcon>,
            Without<WorkspaceTabLabel>,
        ),
    >,
    mut q_play_icon: Query<
        &mut Text,
        (
            With<PlayPauseIcon>,
            Without<ProjectTitleLabel>,
            Without<WorkspaceTabLabel>,
        ),
    >,
    mut q_play_tip: Query<&mut Tooltip, (With<PlayPauseButton>, Without<StepPlaybackButton>)>,
    mut q_step_tip: Query<&mut Tooltip, (With<StepPlaybackButton>, Without<PlayPauseButton>)>,
    mut q_save_dot: Query<
        &mut BackgroundColor,
        (
            With<SaveDirtyDot>,
            Without<WorkspaceTabButton>,
        ),
    >,
    mut q_tab_btns: Query<
        (&WorkspaceTabButton, &mut BackgroundColor, &mut BorderColor),
        Without<SaveDirtyDot>,
    >,
    mut q_tab_labels: Query<(&WorkspaceTabLabel, &mut TextColor)>,
) {
    let dirty = project.has_unsaved_changes()
        || script_editor
            .as_deref()
            .is_some_and(ScriptEditorState::has_dirty_hson_buffers);
    if let Ok(mut text) = q_title.single_mut() {
        let suffix = if dirty { " *" } else { "" };
        let desired = format!("{}{suffix}", project.name);
        if text.0 != desired {
            text.0 = desired;
        }
    }
    if let Ok(mut icon_text) = q_play_icon.single_mut() {
        let desired = String::from(if playback.paused {
            Icon::Play.unicode()
        } else {
            Icon::Pause.unicode()
        });
        if icon_text.0 != desired {
            icon_text.0 = desired;
        }
    }
    if let Ok(mut tip) = q_play_tip.single_mut() {
        let desired = if playback.paused {
            "Resume Preview"
        } else {
            "Pause Preview"
        };
        if tip.0 != desired {
            tip.0 = desired;
        }
    }
    if let Ok(mut tip) = q_step_tip.single_mut() {
        let desired = std::cfg_select! {
            target_arch = "wasm32" => { "Step Next Dialogue" }
            _ => {
                if playback.paused {
                    "Step 1 Frame (Paused)"
                } else {
                    "Step Next Dialogue"
                }
            }
        };
        if tip.0 != desired {
            tip.0 = desired;
        }
    }
    if let Ok(mut save_dot) = q_save_dot.single_mut() {
        let color = if dirty { colors::DIRTY_DOT } else { Color::NONE };
        if save_dot.0 != color {
            save_dot.0 = color;
        }
    }
    for (btn, mut bg, mut border) in &mut q_tab_btns {
        let active = btn.0 == *workspace_tab;
        let next_bg = if active {
            colors::TAB_ACTIVE_BG
        } else {
            Color::NONE
        };
        let next_border = if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            Color::NONE
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
        let next_bc = BorderColor::all(next_border);
        if *border != next_bc {
            *border = next_bc;
        }
    }
    for (lbl, mut color) in &mut q_tab_labels {
        let next = if lbl.0 == *workspace_tab {
            colors::TEXT_PRIMARY
        } else {
            colors::TEXT_MUTED
        };
        if color.0 != next {
            color.0 = next;
        }
    }
}

#[allow(clippy::type_complexity)]
fn sync_undo_redo_buttons(
    project: Res<EditorProject>,
    q_undo_btn: Query<(Entity, Has<InteractionDisabled>), (With<UndoButton>, Without<RedoButton>)>,
    q_redo_btn: Query<(Entity, Has<InteractionDisabled>), (With<RedoButton>, Without<UndoButton>)>,
    mut q_undo_icon: Query<&mut TextColor, (With<UndoButtonIcon>, Without<RedoButtonIcon>)>,
    mut q_redo_icon: Query<&mut TextColor, (With<RedoButtonIcon>, Without<UndoButtonIcon>)>,
    mut commands: Commands,
) {
    let can_undo = project.can_undo_active();
    let can_redo = project.can_redo_active();
    let enabled_col = colors::TEXT_PRIMARY;
    let disabled_col = colors::TEXT_MUTED.with_alpha(0.35);

    if let Ok((ent, is_disabled)) = q_undo_btn.single() {
        if can_undo && is_disabled {
            commands.entity(ent).remove::<InteractionDisabled>();
        } else if !can_undo && !is_disabled {
            commands.entity(ent).insert(InteractionDisabled);
        }
    }
    if let Ok(mut icon_col) = q_undo_icon.single_mut() {
        let desired = if can_undo { enabled_col } else { disabled_col };
        if icon_col.0 != desired {
            icon_col.0 = desired;
        }
    }

    if let Ok((ent, is_disabled)) = q_redo_btn.single() {
        if can_redo && is_disabled {
            commands.entity(ent).remove::<InteractionDisabled>();
        } else if !can_redo && !is_disabled {
            commands.entity(ent).insert(InteractionDisabled);
        }
    }
    if let Ok(mut icon_col) = q_redo_icon.single_mut() {
        let desired = if can_redo { enabled_col } else { disabled_col };
        if icon_col.0 != desired {
            icon_col.0 = desired;
        }
    }
}

fn on_open_preferences_clicked(
    _: On<Activate>,
    mut help_menu: ResMut<HelpMenuState>,
    mut open_prefs: MessageWriter<OpenPreferencesRequest>,
) {
    help_menu.open = false;
    open_prefs.write(OpenPreferencesRequest {
        section: PreferencesSection::Editor,
    });
}

fn on_help_menu_clicked(
    _: On<Activate>,
    mut help_menu: ResMut<HelpMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    help_menu.open = !help_menu.open;
    help_menu.just_opened = help_menu.open;
    redraw.write(RequestRedraw);
}

fn on_help_popover_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

fn on_help_about_press(
    mut press: On<PointerPress>,
    mut help_menu: ResMut<HelpMenuState>,
    mut open_about: MessageWriter<OpenAboutWindowRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    help_menu.open = false;
    open_about.write(OpenAboutWindowRequest);
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_help_item_over(
    over: On<PointerOver>,
    mut q: Query<&mut BackgroundColor, With<HelpAboutMenuItem>>,
) {
    if let Ok(mut bg) = q.get_mut(over.event_target()) {
        bg.0 = colors::ROW_HOVER;
    }
}

fn on_help_item_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<HelpAboutMenuItem>>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

fn dismiss_help_menu_popover(
    mouse: Res<ButtonInput<MouseButton>>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    q_popover: Query<Entity, With<HelpMenuPopoverOverlay>>,
    q_help_btn: Query<Entity, With<HelpToolbarButton>>,
    mut help_menu: ResMut<HelpMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !help_menu.open {
        return;
    }
    if help_menu.just_opened {
        help_menu.just_opened = false;
        return;
    }
    if mouse.just_pressed(MouseButton::Left) || mouse.just_pressed(MouseButton::Right) {
        let pop_ent = q_popover.single().ok();
        let btn_ent = q_help_btn.single().ok();
        let over_menu_or_btn = hover_map.values().any(|map| {
            map.keys().any(|&e| {
                Some(e) == pop_ent
                    || Some(e) == btn_ent
                    || parents
                        .iter_ancestors(e)
                        .any(|a| Some(a) == pop_ent || Some(a) == btn_ent)
            })
        });
        if !over_menu_or_btn {
            help_menu.open = false;
            redraw.write(RequestRedraw);
        }
    }
}

fn sync_help_menu_popover_ui(
    help_menu: Res<HelpMenuState>,
    panels: PanelWindowQuery,
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    q_cam: Query<&ComputedUiTargetCamera>,
    q_help_btn: Query<(&ComputedNode, &UiGlobalTransform), With<HelpToolbarButton>>,
    mut q_popover: Query<(Entity, &mut Node, Option<&ComputedNode>), With<HelpMenuPopoverOverlay>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((pop_ent, mut pop_node, pop_comp)) = q_popover.single_mut() else {
        return;
    };
    let desired = if help_menu.open {
        Display::Flex
    } else {
        Display::None
    };
    if pop_node.display != desired {
        pop_node.display = desired;
        redraw.write(RequestRedraw);
    }
    if help_menu.open {
        let viewport = resolve_popover_viewport(pop_ent, &q_cam, &panels, headless.as_deref());
        let measured = pop_comp
            .map(|c| c.size() * c.inverse_scale_factor())
            .filter(|s| s.x > 0.0 && s.y > 0.0)
            .unwrap_or(Vec2::new(152.0, 38.0));
        let pos = if let Ok((btn_comp, btn_tf)) = q_help_btn.single()
            && let Some(anchor_rect) = anchor_logical_rect(btn_comp, btn_tf)
        {
            compute_popover_position(
                anchor_rect,
                measured,
                viewport,
                PopoverPlacement::BottomStart,
                4.0,
            )
        } else {
            clamp_overlay(Vec2::new(180.0, 42.0), measured, viewport).min
        };
        if pop_node.left != px(pos.x) || pop_node.top != px(pos.y) {
            pop_node.left = px(pos.x);
            pop_node.top = px(pos.y);
            redraw.write(RequestRedraw);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const DATA: &str = "data.hson";
    const SCRIPT: &str = "startup.hks";

    struct Workspace(PathBuf);

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dirty_project() -> (Workspace, EditorProject, ScriptEditorState) {
        let id = bevy::asset::uuid::Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("hiraku-build-{id}"));
        fs::create_dir(&path).unwrap();
        let workspace = Workspace(path);
        let root = workspace.0.join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(SCRIPT), "// original").unwrap();
        let mut project = EditorProject::load_directory(&workspace.0);
        let mut editor = ScriptEditorState::default();
        editor.edit_file_for_test(&mut project, DATA, "{}");
        (workspace, project, editor)
    }

    #[test]
    fn failed_hson_save_reports_path_and_keeps_buffer_dirty() {
        let (_workspace, mut project, mut editor) = dirty_project();
        let target = project.root.join(DATA);
        fs::create_dir(&target).unwrap();
        let error = save_project_before_build(&mut project, Some(&mut editor)).unwrap_err();
        assert!(error.contains(&target.display().to_string()), "{error}");
        assert!(editor.has_dirty_hson_buffers());
    }

    #[test]
    fn confirm_aborts_build_and_keeps_popover_open_on_hson_error() {
        let (_workspace, project, editor) = dirty_project();
        fs::create_dir(project.root.join(DATA)).unwrap();
        let mut app = App::new();
        app.insert_resource(project)
            .insert_resource(editor)
            .insert_resource(BuildPopoverState {
                open: true,
                ..default()
            })
            .init_resource::<HdpBuildJob>()
            .add_message::<RequestRedraw>()
            .add_observer(on_build_confirm_clicked);
        let entity = app.world_mut().spawn_empty().id();
        app.world_mut().trigger(Activate { entity });

        let world = app.world();
        assert!(world.resource::<HdpBuildJob>().rx.is_none());
        assert!(world.resource::<BuildPopoverState>().open);
        let project = world.resource::<EditorProject>();
        assert!(project.log_window_open);
        assert!(project.logs.iter().any(|entry| {
            entry.level == crate::model::LogLevel::Error
                && entry.message.starts_with("Save before build failed:")
                && entry.message.contains(DATA)
        }));
        assert!(!world.resource::<Messages<RequestRedraw>>().is_empty());
    }

    #[test]
    fn saves_dirty_hson_and_pending_hks_before_build() {
        let (_workspace, mut project, mut editor) = dirty_project();
        let edited = "story.goto(@intro)\n";
        editor.edit_file_for_test(&mut project, SCRIPT, edited);
        assert_ne!(project.documents[SCRIPT].source, edited);
        save_project_before_build(&mut project, Some(&mut editor)).unwrap();
        assert_eq!(fs::read_to_string(project.root.join(DATA)).unwrap(), "{}");
        assert_eq!(
            fs::read_to_string(project.root.join(SCRIPT)).unwrap(),
            edited
        );
        assert!(!editor.has_dirty_hson_buffers());
        assert!(!project.has_unsaved_changes());
    }

    #[test]
    fn overlay_stack_dismisses_topmost_toolbar_popover_first_on_escape() {
        use crate::ui::widgets::EditorWidgetsPlugin;

        let mut app = App::new();
        app.add_plugins(EditorWidgetsPlugin)
            .init_resource::<MultiWindowManager>()
            .init_resource::<BuildPopoverState>()
            .init_resource::<HelpMenuState>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_message::<RequestRedraw>()
            .add_systems(
                Update,
                sync_toolbar_overlay_stack.before(DialogOpenUpdateSet),
            );

        // Step 1: open Build popover + its nested volume dropdown, then open Help menu on top.
        {
            let mut build = app.world_mut().resource_mut::<BuildPopoverState>();
            build.open = true;
            build.volume_dropdown_open = true;
        }
        app.update();
        app.world_mut().resource_mut::<HelpMenuState>().open = true;
        app.update();
        assert_eq!(app.world().resource::<OverlayStack>().entries.len(), 3);

        let press_escape = |app: &mut App| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(KeyCode::Escape);
            app.update();
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Escape);
            keys.release(KeyCode::Escape);
        };

        // 1st Escape dismisses only HelpMenuPopoverOverlay (topmost).
        press_escape(&mut app);
        assert!(!app.world().resource::<HelpMenuState>().open);
        assert!(app.world().resource::<BuildPopoverState>().open);
        assert!(app.world().resource::<BuildPopoverState>().volume_dropdown_open);

        // 2nd Escape dismisses only the nested Build volume dropdown.
        press_escape(&mut app);
        assert!(app.world().resource::<BuildPopoverState>().open);
        assert!(!app.world().resource::<BuildPopoverState>().volume_dropdown_open);

        // 3rd Escape dismisses BuildPopoverOverlay.
        press_escape(&mut app);
        assert!(!app.world().resource::<BuildPopoverState>().open);
        assert!(app.world().resource::<OverlayStack>().entries.is_empty());
    }

    #[test]
    fn toolbar_popovers_clamp_inside_narrow_window_viewport() {
        use bevy::window::{PrimaryWindow, WindowResolution};

        let mut app = App::new();
        app.init_resource::<MultiWindowManager>()
            .insert_resource(EditorProject::load_embedded_demo())
            .init_resource::<HdpBuildJob>()
            .insert_resource(BuildPopoverState {
                open: true,
                ..default()
            })
            .insert_resource(HelpMenuState {
                open: true,
                ..default()
            })
            .add_message::<RequestRedraw>()
            .add_systems(Update, (sync_build_popover_ui, sync_help_menu_popover_ui));

        app.world_mut().spawn((
            Window {
                resolution: WindowResolution::new(340, 260),
                ..default()
            },
            PrimaryWindow,
        ));

        let build_overlay = app
            .world_mut()
            .spawn((Node::default(), BuildPopoverOverlay))
            .id();
        let help_overlay = app
            .world_mut()
            .spawn((Node::default(), HelpMenuPopoverOverlay))
            .id();

        app.update();

        let build_node = app.world().get::<Node>(build_overlay).unwrap();
        assert_eq!(build_node.display, Display::Flex);
        assert_eq!(build_node.left, px(VIEWPORT_MARGIN));
        assert_eq!(build_node.top, px(VIEWPORT_MARGIN));

        let help_node = app.world().get::<Node>(help_overlay).unwrap();
        assert_eq!(help_node.display, Display::Flex);
        assert_eq!(help_node.left, px(180.0));
        assert_eq!(help_node.top, px(42.0));
    }

    #[test]
    fn stale_origin_preview_dropped_switch_failed_blocks_play_and_blocked_seek_reports_warning() {
        use hiraku_engine::runtime_control::SeekOutcome;

        let (_workspace, project, editor) = dirty_project();
        let active_root = project.root.clone();
        let active_epoch = project.session_id;
        let mut app = App::new();
        app.insert_resource(project)
            .insert_resource(editor)
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: false,
                hovered: false,
            })
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Restarted,
                switch_failed: true,
                last_error: Some("failed compiling Project B".to_string()),
                ..Default::default()
            })
            .init_resource::<RuntimeFeedbackTracker>()
            .init_resource::<ViewportSeekFreezeState>()
            .init_resource::<Assets<Image>>()
            .add_message::<PreviewLaunchRequest>()
            .add_message::<RuntimeControl>()
            .add_message::<RequestRedraw>()
            .add_observer(on_play_pause_clicked)
            .add_systems(
                Update,
                (handle_preview_launch_requests, sync_runtime_feedback),
            );

        // 1. Stale `PreviewLaunchRequest` originating from Project A MUST be dropped when Project B is active!
        app.world_mut().write_message(PreviewLaunchRequest {
            origin_project_root: PathBuf::from("/tmp/stale-project-a/project"),
            origin_project_epoch: active_epoch,
            script_path: Some("startup.hks".to_string()),
            target_line: Some(10),
            preserve_pause: true,
        });
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<RuntimeControl>>()
                .drain()
                .next()
                .is_none(),
            "PreviewLaunchRequest with mismatched origin_project_root must NEVER be forwarded to RuntimeControl!"
        );

        // Valid `PreviewLaunchRequest` matching `active_root` IS forwarded!
        app.world_mut().write_message(PreviewLaunchRequest {
            origin_project_root: active_root,
            origin_project_epoch: active_epoch,
            script_path: None,
            target_line: None,
            preserve_pause: true,
        });
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<RuntimeControl>>()
                .drain()
                .count(),
            1
        );

        // 2. Clicking Play while `status.switch_failed == true` MUST keep `playback.paused == true`!
        let play_btn = app.world_mut().spawn_empty().id();
        app.world_mut().trigger(Activate { entity: play_btn });
        assert!(
            app.world().resource::<ViewportPlaybackState>().paused,
            "Play button must NOT unpause old Runner project while switch_failed is true!"
        );
        assert!(
            app.world()
                .resource::<EditorProject>()
                .logs
                .iter()
                .any(|e| e.message.contains("Cannot start playback while project switch failed")),
            "must surface explicit project switch failure message"
        );

        // 3. `SeekOutcome::BlockedByChoice` reports an explicit warning instead of `"Live runtime ready"`!
        app.world_mut().resource_mut::<EditorProject>().logs.clear();
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.switch_failed = false;
            st.last_error = None;
            st.restart = RestartState::Restarted;
            st.current_script = Some("startup.hks".to_string());
            st.current_line = Some(15);
            st.seek_outcome = Some(SeekOutcome::BlockedByChoice);
        }
        app.update();
        let logs = &app.world().resource::<EditorProject>().logs;
        assert!(
            logs.iter()
                .any(|e| e.message.contains("Seek blocked by choice prompt")),
            "expected blocked-by-choice warning, got: {logs:?}"
        );
        assert!(
            !logs.iter().any(|e| e.message == "Live runtime ready"),
            "blocked seek must NOT report 'Live runtime ready'"
        );
    }

    #[test]
    fn preview_from_earlier_session_of_same_root_is_dropped_and_pending_switch_never_unpauses() {
        let (_workspace, project, editor) = dirty_project();
        let root = project.root.clone();
        let old_session = project.session_id;
        // Reopen the EXACT same directory: a brand-new session with the same root.
        let reopened = EditorProject::load_directory(project.workspace_root.clone());
        assert_eq!(reopened.root, root);
        assert_ne!(reopened.session_id, old_session);
        let new_session = reopened.session_id;

        let mut app = App::new();
        app.insert_resource(reopened)
            .insert_resource(editor)
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: false,
                hovered: false,
            })
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Restarted,
                switch_pending: true,
                ..Default::default()
            })
            .init_resource::<RuntimeFeedbackTracker>()
            .init_resource::<ViewportSeekFreezeState>()
            .init_resource::<Assets<Image>>()
            .add_message::<PreviewLaunchRequest>()
            .add_message::<RuntimeControl>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, (handle_preview_launch_requests, sync_runtime_feedback));

        // 1. Request authored by the earlier session of the same root is dropped.
        app.world_mut().write_message(PreviewLaunchRequest {
            origin_project_root: root.clone(),
            origin_project_epoch: old_session,
            script_path: None,
            target_line: None,
            preserve_pause: false,
        });
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<RuntimeControl>>()
                .drain()
                .count(),
            0,
            "preview from an earlier session of the same directory must be dropped"
        );
        assert!(app.world().resource::<ViewportPlaybackState>().paused);

        // 2. Current-session request is forwarded but must NOT unpause while the switch is pending.
        app.world_mut().write_message(PreviewLaunchRequest {
            origin_project_root: root.clone(),
            origin_project_epoch: new_session,
            script_path: None,
            target_line: None,
            preserve_pause: false,
        });
        app.update();
        assert_eq!(
            app.world_mut()
                .resource_mut::<Messages<RuntimeControl>>()
                .drain()
                .count(),
            1
        );
        assert!(
            app.world().resource::<ViewportPlaybackState>().paused,
            "pending project switch must never flip playback.paused = false"
        );

        // 3. Switch failed: still never unpauses.
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.switch_pending = false;
            st.switch_failed = true;
        }
        app.world_mut().write_message(PreviewLaunchRequest {
            origin_project_root: root.clone(),
            origin_project_epoch: new_session,
            script_path: None,
            target_line: None,
            preserve_pause: false,
        });
        app.update();
        assert!(app.world().resource::<ViewportPlaybackState>().paused);

        // 4. Reconciled runtime: the same request now starts playback.
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.switch_failed = false;
        }
        app.world_mut().write_message(PreviewLaunchRequest {
            origin_project_root: root,
            origin_project_epoch: new_session,
            script_path: None,
            target_line: None,
            preserve_pause: false,
        });
        app.update();
        assert!(!app.world().resource::<ViewportPlaybackState>().paused);
    }

    #[test]
    fn in_flight_seek_never_reports_stale_live_runtime_ready_toast() {
        let (_workspace, project, editor) = dirty_project();
        let mut app = App::new();
        app.insert_resource(project)
            .insert_resource(editor)
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Compiling,
                ..Default::default()
            })
            .init_resource::<RuntimeFeedbackTracker>()
            .add_systems(Update, sync_runtime_feedback);
        app.update();
        // Restarted while the seek is still fast-forwarding: no "ready" toast.
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.restart = RestartState::Restarted;
            st.seeking = true;
            st.seek_outcome = None;
        }
        app.update();
        assert!(
            !app.world()
                .resource::<EditorProject>()
                .logs
                .iter()
                .any(|e| e.message == "Live runtime ready"),
            "in-flight seek must not report 'Live runtime ready'"
        );
        // Seek finishes (only `seeking` flips): the tracker notices and reports ready exactly then.
        app.world_mut().resource_mut::<RuntimeControlStatus>().seeking = false;
        app.update();
        assert!(
            app.world()
                .resource::<EditorProject>()
                .logs
                .iter()
                .any(|e| e.message == "Live runtime ready"),
            "seek completion must be observed through the seeking flag"
        );
    }

    #[test]
    fn workbench_open_project_directory_prompts_save_discard_cancel_and_aborts_on_save_error() {
        use crate::layout::{
            PendingLeaveDestination, on_leave_cancel_clicked, on_leave_discard_clicked,
            on_leave_save_clicked,
        };

        let (_workspace, mut project, mut editor) = dirty_project();
        let root_a = project.root.clone();
        // Dirty `.hks` typing still pending in the Script editor buffer + dirty new `.hson` buffer.
        let edited_hks = "// edited in project A\n";
        editor.edit_file_for_test(&mut project, SCRIPT, edited_hks);
        assert!(editor.has_dirty_hson_buffers());

        let workspace_b = Workspace(
            std::env::temp_dir().join(format!("hiraku-open-b-{}", bevy::asset::uuid::Uuid::new_v4())),
        );
        fs::create_dir_all(workspace_b.0.join("project")).unwrap();
        fs::write(workspace_b.0.join("project/startup.hks"), "// project B\n").unwrap();
        let dir_b = workspace_b.0.clone();

        let mut app = App::new();
        app.insert_resource(project)
            .insert_resource(editor)
            .insert_resource(EditorLayoutState::default())
            .init_resource::<UnsavedLeaveGuard>()
            .add_message::<FileDialogResult>()
            .add_message::<OpenProjectRequest>()
            .add_message::<ReturnToHubRequest>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, handle_toolbar_file_dialog_results);
        let cancel_btn = app.world_mut().spawn_empty().observe(on_leave_cancel_clicked).id();
        let save_btn = app.world_mut().spawn_empty().observe(on_leave_save_clicked).id();
        let discard_btn = app.world_mut().spawn_empty().observe(on_leave_discard_clicked).id();

        let pick_project_b = |app: &mut App| {
            app.world_mut().write_message(FileDialogResult {
                purpose: FileDialogPurpose::ToolbarOpenProject,
                paths: vec![dir_b.clone()],
            });
            app.update();
        };
        let drain_open = |app: &mut App| -> Vec<OpenProjectRequest> {
            app.world_mut()
                .resource_mut::<Messages<OpenProjectRequest>>()
                .drain()
                .collect()
        };
        let assert_still_dirty_in_a = |app: &App, ctx: &str| {
            let project = app.world().resource::<EditorProject>();
            assert_eq!(project.root, root_a, "{ctx}: must stay in project A");
            assert_eq!(project.documents[SCRIPT].source, edited_hks, "{ctx}");
            assert!(project.documents[SCRIPT].dirty, "{ctx}: dirty .hks must be preserved");
            assert!(
                app.world().resource::<ScriptEditorState>().has_dirty_hson_buffers(),
                "{ctx}: dirty .hson buffer must be preserved"
            );
            assert_eq!(
                fs::read_to_string(root_a.join(SCRIPT)).unwrap(),
                "// original",
                "{ctx}: disk must be untouched"
            );
        };

        // 1. Open Project Directory with dirty HKS + HSON: prompt opens, NO project replacement.
        pick_project_b(&mut app);
        assert!(drain_open(&mut app).is_empty(), "dirty workbench must not dispatch OpenProjectRequest");
        assert!(matches!(
            app.world().resource::<UnsavedLeaveGuard>().pending,
            Some(PendingLeaveDestination::OpenProject(ref req)) if req.dir == dir_b
        ));
        assert_still_dirty_in_a(&app, "prompt");

        // 2. Cancel: prompt closes, still in A with every dirty edit preserved.
        app.world_mut().trigger(Activate { entity: cancel_btn });
        app.update();
        assert!(!app.world().resource::<UnsavedLeaveGuard>().is_open());
        assert!(drain_open(&mut app).is_empty());
        assert_still_dirty_in_a(&app, "cancel");

        // 3a. Save error on `.hks`: block BOTH `SCRIPT` and `DATA`; Save must abort on the very
        //     first dirty file, keep the prompt open with the destination retained, surface the
        //     error, preserve BOTH dirty `.hks` and dirty `.hson` buffers, and NEVER switch.
        pick_project_b(&mut app);
        assert!(app.world().resource::<UnsavedLeaveGuard>().is_open());
        let script_disk_path = root_a.join(SCRIPT);
        fs::remove_file(&script_disk_path).unwrap();
        fs::create_dir(&script_disk_path).unwrap();
        let blocker = root_a.join(DATA);
        fs::create_dir(&blocker).unwrap();
        app.world_mut().trigger(Activate { entity: save_btn });
        app.update();
        assert!(drain_open(&mut app).is_empty(), "failed .hks save must abort the project switch");
        {
            let guard = app.world().resource::<UnsavedLeaveGuard>();
            assert!(guard.is_open(), "prompt must stay open after a failed .hks save");
            assert!(matches!(
                guard.pending,
                Some(PendingLeaveDestination::OpenProject(ref req)) if req.dir == dir_b
            ));
            assert!(guard.last_error.as_deref().is_some_and(|e| e.contains(SCRIPT)));
            let project = app.world().resource::<EditorProject>();
            assert_eq!(project.root, root_a);
            assert_eq!(project.documents[SCRIPT].source, edited_hks);
            assert!(project.documents[SCRIPT].dirty, "failed .hks save must keep .hks dirty");
            assert!(
                app.world().resource::<ScriptEditorState>().has_dirty_hson_buffers(),
                "failed .hks save must keep .hson buffer dirty"
            );
        }

        // 3b. Save error on `.hson`: restore `SCRIPT` on disk while keeping `DATA` blocked; Save
        //     must still abort when `.hson` fails, retain the prompt + destination, and preserve
        //     the dirty `.hson` working copy in Project A.
        fs::remove_dir(&script_disk_path).unwrap();
        fs::write(&script_disk_path, "// original").unwrap();
        app.world_mut().trigger(Activate { entity: save_btn });
        app.update();
        assert!(drain_open(&mut app).is_empty(), "failed .hson save must abort the project switch");
        {
            let guard = app.world().resource::<UnsavedLeaveGuard>();
            assert!(guard.is_open(), "prompt must stay open after a failed .hson save");
            assert!(matches!(
                guard.pending,
                Some(PendingLeaveDestination::OpenProject(ref req)) if req.dir == dir_b
            ));
            assert!(guard.last_error.as_deref().is_some_and(|e| e.contains(DATA)));
        }
        assert!(
            app.world()
                .resource::<EditorProject>()
                .logs
                .iter()
                .any(|e| e.level == crate::model::LogLevel::Error && e.message.contains("Save failed"))
        );
        assert_eq!(app.world().resource::<EditorProject>().root, root_a);
        assert!(app.world().resource::<EditorProject>().has_unsaved_changes());
        assert!(
            app.world().resource::<ScriptEditorState>().has_dirty_hson_buffers(),
            "failed .hson save must preserve dirty .hson buffer"
        );

        // 4. Save succeeds once unblocked: edits land on disk, THEN the switch proceeds.
        fs::remove_dir(&blocker).unwrap();
        app.world_mut().trigger(Activate { entity: save_btn });
        app.update();
        let opened = drain_open(&mut app);
        assert_eq!(opened.len(), 1, "successful save must proceed with OpenProjectRequest");
        assert_eq!(opened[0].dir, dir_b);
        assert!(!app.world().resource::<UnsavedLeaveGuard>().is_open());
        assert_eq!(fs::read_to_string(root_a.join(SCRIPT)).unwrap(), edited_hks);
        assert_eq!(fs::read_to_string(root_a.join(DATA)).unwrap(), "{}");
        assert!(!app.world().resource::<EditorProject>().has_unsaved_changes());
        assert!(!app.world().resource::<ScriptEditorState>().has_dirty_hson_buffers());

        // 5. Discard: new dirty edits, prompt, explicit discard proceeds without writing to disk.
        {
            let world = app.world_mut();
            world.resource_scope(|world, mut editor: Mut<ScriptEditorState>| {
                let mut project = world.resource_mut::<EditorProject>();
                editor.edit_file_for_test(&mut project, SCRIPT, "// discarded edit\n");
                editor.edit_file_for_test(&mut project, DATA, "{ discarded: true }");
            });
        }
        pick_project_b(&mut app);
        assert!(drain_open(&mut app).is_empty());
        assert!(app.world().resource::<UnsavedLeaveGuard>().is_open());
        app.world_mut().trigger(Activate { entity: discard_btn });
        app.update();
        let opened = drain_open(&mut app);
        assert_eq!(opened.len(), 1, "explicit discard must proceed with OpenProjectRequest");
        assert_eq!(opened[0].dir, dir_b);
        assert!(!app.world().resource::<UnsavedLeaveGuard>().is_open());
        assert_eq!(fs::read_to_string(root_a.join(SCRIPT)).unwrap(), edited_hks);
        assert_eq!(fs::read_to_string(root_a.join(DATA)).unwrap(), "{}");

        // 6. Clean workbench: Open Project Directory proceeds immediately without a prompt.
        pick_project_b(&mut app);
        assert_eq!(drain_open(&mut app).len(), 1);
        assert!(!app.world().resource::<UnsavedLeaveGuard>().is_open());
    }
}
