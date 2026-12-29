use super::canvas_gestures::{
    on_toggle_code_mode_clicked, on_toggle_grid_clicked, on_ui_code_changed, on_zoom_in_clicked,
    on_zoom_out_clicked, on_zoom_reset_clicked,
};
use super::components::{
    InsertUiWidgetBtn, PreviewStateChip, UiCanvasStageRoot, UiCenterHeaderLabel, UiCodeEditorInput,
    UiCodePane, UiEditorWorkspaceRoot, UiInspectorBody, UiInspectorScrollArea, UiLeftBody,
    UiLeftScrollArea, UiModeToggleLabel, UiVisualViewport, UiZoomLabel,
};
use super::outline::{
    on_bind_ui_screen_to_startup, on_delete_selected_widget, on_insert_widget_clicked,
    on_move_widget_down, on_move_widget_up, on_select_preview_state_press,
};
use super::state::UiPreviewState;
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::model::ui_document::UiInsertWidgetKind;
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, on_toggle_detach_panel_clicked,
};
use bevy::feathers::constants::{fonts, size};
use hiraku_petals::{
    PetalsButtonVariant, PetalsTextInput, PetalsTextInputContainer, PetalsToolButton,
    petals_caption,
};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;

/// Full-window 3-pane visual UI Editor mounted under `WorkbenchUiBody`.
pub fn ui_editor_workspace_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_width: px(0),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Stretch,
            column_gap: px(6),
            overflow: Overflow::clip(),
        }
        UiEditorWorkspaceRoot
        BackgroundColor({colors::WORKSPACE_BG})
        Children [
            // LEFT PANE: UI Screens + Hierarchy + Insert Bar
            Node {
                width: px(296),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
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
                        @{icons::icon(Icon::LayoutGrid, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("UI Screens & Tree")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(2),
                    }
                    Children [
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Link2, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Bind Active UI Screen in startup.hks")
                        on(on_bind_ui_screen_to_startup)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowUp, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Move Selected Widget Backward (Draw Earlier)")
                        on(on_move_widget_up)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ArrowDown, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Move Selected Widget Forward (Draw Later)")
                        on(on_move_widget_down)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Trash2, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Delete Selected Widget")
                        on(on_delete_selected_widget)
                    ]
                ]
                --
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
                }
                UiLeftScrollArea
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(8)),
                        row_gap: px(8),
                    }
                    UiLeftBody
                ]
                --
                // Bottom widget & logic insertion palette
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(px(8), px(6)),
                    column_gap: px(4),
                    row_gap: px(4),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Img") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Image)
                    Tooltip("Insert Image Widget")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Text") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Text)
                    Tooltip("Insert Text Widget")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Btn") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Button)
                    Tooltip("Insert Button Widget")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ ImgBtn") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::ImageButton)
                    Tooltip("Insert Image Button Widget")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Box") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Box)
                    Tooltip("Insert Box Container")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Col") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Column)
                    Tooltip("Insert Column Container")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Row") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Row)
                    Tooltip("Insert Row Container")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Grid") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Grid)
                    Tooltip("Insert Grid Container")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Scroll") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Scroll)
                    Tooltip("Insert Scroll Container")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Slider") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Slider)
                    Tooltip("Insert Slider Control")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Toggle") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Toggle)
                    Tooltip("Insert Toggle Switch")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Check") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Checkbox)
                    Tooltip("Insert Checkbox Control")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Prog") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Progress)
                    Tooltip("Insert Progress Bar")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Input") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::TextInput)
                    Tooltip("Insert TextInput Field")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Space") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::Spacer)
                    Tooltip("Insert Spacer")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Choice") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::ChoiceOptions)
                    Tooltip("Insert ChoiceOptions Block")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ If") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::IfBlock)
                    Tooltip("Insert Conditional If Block")
                    on(on_insert_widget_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @petals_caption("+ Loop") },
                        @variant: PetalsButtonVariant::Normal,
                    }
                    InsertUiWidgetBtn(UiInsertWidgetKind::WhileLoop)
                    Tooltip("Insert While Loop Block")
                    on(on_insert_widget_clicked)
                ]
            ]
            --
            // CENTER PANE: Scaled Interactive Visual Canvas / Code View
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor({colors::GRAPH_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(10)),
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
                        Text("No UI screen selected")
                        UiCenterHeaderLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        // Canvas Preview State switcher: Normal | Hovered | Pressed | Disabled
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(2),
                            margin: UiRect::right(px(4)),
                        }
                        Children [
                            @{preview_state_pill(UiPreviewState::Normal, "Preview Normal State")}
                            --
                            @{preview_state_pill(UiPreviewState::Hovered, "Preview Hovered State")}
                            --
                            @{preview_state_pill(UiPreviewState::Pressed, "Preview Pressed State")}
                            --
                            @{preview_state_pill(UiPreviewState::Disabled, "Preview Disabled State")}
                        ]
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::Grid3x3, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Toggle Layout Grid")
                        on(on_toggle_grid_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomOut, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Zoom Out")
                        on(on_zoom_out_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! {
                                @petals_caption("Fit")
                                UiZoomLabel
                            },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Reset Canvas Zoom")
                        on(on_zoom_reset_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 12.5)} },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        Tooltip("Zoom In")
                        on(on_zoom_in_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! {
                                @petals_caption("Code")
                                UiModeToggleLabel
                            },
                            @variant: PetalsButtonVariant::Normal,
                        }
                        Tooltip("Toggle Visual Canvas / Raw HKS Code")
                        on(on_toggle_code_mode_clicked)
                        --
                        @PetalsToolButton {
                            @caption: bsn! {
                                @{icons::button_icon(Icon::ExternalLink, 12.5)}
                                DetachPanelIcon(DetachablePanel::UiEditor)
                            },
                            @variant: PetalsButtonVariant::Plain,
                        }
                        DetachPanelButton(DetachablePanel::UiEditor)
                        Tooltip("Pop Out to Separate OS Window")
                        on(on_toggle_detach_panel_clicked)
                    ]
                ]
                --
                // Visual Canvas Viewport
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    padding: UiRect::all(px(16)),
                }
                UiVisualViewport
                BackgroundColor({Color::srgb(0.075, 0.082, 0.095)})
                Children [
                    Node {
                        width: px(768),
                        height: px(432),
                        position_type: PositionType::Relative,
                        overflow: Overflow::clip(),
                        border: UiRect::all(px(1)),
                    }
                    UiCanvasStageRoot
                    BackgroundColor({Color::srgb(0.05, 0.055, 0.07)})
                    BorderColor::all(colors::PANEL_BORDER)
                ]
                --
                // Raw `.hks` Code Editor View (hidden unless `code_mode == true`)
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::None,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(8)),
                    overflow: Overflow::clip(),
                }
                UiCodePane
                BackgroundColor({colors::WORKSPACE_BG})
                Children [
                    @PetalsTextInputContainer
                    Node {
                        width: percent(100),
                        height: percent(100),
                        align_items: AlignItems::FlexStart,
                        padding: UiRect::all(px(8)),
                    }
                    Children [
                        @PetalsTextInput
                        UiCodeEditorInput
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(12.0),
                        }
                        on(on_ui_code_changed)
                    ]
                ]
            ]
            --
            // RIGHT PANE: Structured UI Widget Inspector & Screen Drawer
            Node {
                width: px(328),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow::clip(),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    width: percent(100),
                    height: px(34),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    padding: UiRect::horizontal(px(10)),
                    column_gap: px(6),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @{icons::icon(Icon::SlidersHorizontal, 14.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                    --
                    Text("UI Inspector")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                ]
                --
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
                }
                UiInspectorScrollArea
                Children [
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(8),
                    }
                    UiInspectorBody
                ]
            ]
        ]
    }
}

pub(super) fn preview_state_pill(preview_state: UiPreviewState, tip: &'static str) -> impl Scene {
    let label = preview_state.short_label();
    let active = preview_state == UiPreviewState::Normal;
    bsn! {
        Node {
            padding: UiRect::axes(px(5), px(2)),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG }})
        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
        PreviewStateChip(preview_state)
        Tooltip(tip)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_select_preview_state_press)
        Children [
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(9.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}
