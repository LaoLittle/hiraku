use super::*;

pub fn command_list_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_width: px(0),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
        }
        CommandListPanelRoot
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Top tab strip + mode toggle
            Node {
                width: percent(100),
                height: px(34),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(6), px(4)),
                column_gap: px(4),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Clipped horizontal scroll viewport for open script tabs (never expands left pane width)
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: percent(100),
                    overflow: Overflow::clip(),
                }
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        top: px(0),
                        bottom: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        overflow: Overflow {
                            x: OverflowAxis::Scroll,
                            y: OverflowAxis::Clip,
                        },
                    }
                    ScriptTabBarScrollArea
                    ScrollPosition::default()
                    Pickable::default()
                    Children [
                        Node {
                            height: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        ScriptTabBarContainer
                    ]
                ]
                --
                @PetalsToolButton {
                    @caption: bsn! { @{icons::button_icon(Icon::Plus, 14.0)} },
                    @variant: PetalsButtonVariant::Plain,
                }
                Tooltip("New Script")
                on(on_new_script_clicked)
            ]
            --
            // Scrollable Command List body + drag-and-drop overlay viewport
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                min_height: px(0),
                overflow: Overflow::clip(),
            }
            CommandListScrollViewport
            Children [
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    top: px(0),
                    bottom: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow {
                        x: OverflowAxis::Clip,
                        y: OverflowAxis::Scroll,
                    },
                    padding: UiRect::all(px(6)),
                }
                CommandListScrollArea
                ScrollPosition::default()
                Pickable::default()
                Children [
                    Node {
                        width: percent(100),
                        min_width: px(0),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(2),
                    }
                    CommandListBody
                ]
                --
                // Live horizontal drop insertion indicator line (visible during row drag)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(6),
                    right: px(6),
                    top: px(0),
                    height: px(2.5),
                    display: Display::None,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(2)),
                }
                ZIndex(20)
                CommandDropIndicator
                BackgroundColor({colors::ROW_SELECTED_BORDER})
                Pickable::IGNORE
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(-3.5),
                        top: px(-2.25),
                        width: px(7),
                        height: px(7),
                        border_radius: BorderRadius::all(px(99)),
                    }
                    BackgroundColor({colors::ROW_SELECTED_BORDER})
                    Pickable::IGNORE
                ]
                --
                // Floating ghost pill following the cursor while dragging a command row
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    right: px(10),
                    top: px(0),
                    height: px(CMD_ROW_HEIGHT),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                    padding: UiRect::axes(px(8), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                    overflow: Overflow::clip(),
                }
                ZIndex(25)
                CommandDragGhost
                BackgroundColor({Color::srgba(0.14, 0.16, 0.20, 0.94)})
                BorderColor::all(colors::ROW_SELECTED_BORDER)
                Pickable::IGNORE
                Children [
                    Node {
                        width: px(8),
                        height: px(8),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(99)),
                    }
                    CommandDragGhostDot
                    BackgroundColor({colors::ROW_SELECTED_BORDER})
                    Pickable::IGNORE
                    --
                    Text("")
                    CommandDragGhostText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    TextLayout { linebreak: LineBreak::NoWrap }
                    Pickable::IGNORE
                ]
                --
                // Scheme A: Floating bottom-seam `+` insertion bar (zero layout shift, smooth fade-in)
                Node {
                    position_type: PositionType::Absolute,
                    left: px(6),
                    right: px(6),
                    top: px(0),
                    height: px(16),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                }
                ZIndex(22)
                CommandSeamAddOverlay
                Pickable::IGNORE
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        top: px(7.25),
                        height: px(1.5),
                        border_radius: BorderRadius::all(px(1)),
                    }
                    CommandSeamAddLine
                    BackgroundColor({colors::ROW_SELECTED_BORDER.with_alpha(0.0)})
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(26),
                        height: px(16),
                        display: Display::Flex,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(99)),
                    }
                    CommandSeamAddButton
                    BackgroundColor({Color::srgba(0.14, 0.16, 0.21, 0.0)})
                    BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.0))
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_seam_add_over)
                    on(on_seam_add_out)
                    on(on_seam_add_press)
                    Children [
                        Text({Icon::Plus.unicode()})
                        CommandSeamAddIcon
                        icons::LucideIconGlyph
                        TextFont {
                            font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_PRIMARY.with_alpha(0.0)})
                        Pickable::IGNORE
                    ]
                ]
            ]
            --
            // Floating right-click Command context menu & categorized preset picker
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                min_width: px(168),
                max_width: px(320),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(6)),
                row_gap: px(4),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(7)),
            }
            ZIndex(90)
            CommandContextMenuOverlay
            BackgroundColor({Color::srgb(0.105, 0.112, 0.128)})
            BorderColor::all(Color::srgb(0.24, 0.26, 0.31))
            Pickable::default()
            on(on_command_ctx_menu_backdrop_press)
        ]
    }
}

fn on_new_script_clicked(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let target_folder = project
        .active_tab
        .as_deref()
        .and_then(crate::model::graph::nested_story_folder);
    let suggested = suggest_next_script_path(&project, target_folder.as_deref());
    create_modal.open_for_script(suggested, None);
}

pub(super) fn on_tab_press(
    mut press: On<PointerPress>,
    tabs: Query<&ScriptTabButton>,
    mut project: ResMut<EditorProject>,
) {
    if let Ok(tab) = tabs.get(press.event_target()) {
        match press.button {
            PointerButton::Primary => {
                project.open_script(&tab.path);
                press.propagate(false);
            }
            PointerButton::Middle => {
                if project.open_tabs.len() > 1 {
                    project.close_tab(&tab.path);
                    press.propagate(false);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn on_tab_close_press(
    mut press: On<PointerPress>,
    closes: Query<&CloseTabButton>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = closes.get(press.event_target()) {
        project.close_tab(&btn.path);
        press.propagate(false);
    }
}
