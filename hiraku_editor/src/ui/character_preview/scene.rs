use super::*;

// ---------------------------------------------------------------------------
// Full-Window Characters Workspace Tab Scene
// ---------------------------------------------------------------------------

pub fn characters_workspace_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Stretch,
            column_gap: px(6),
            overflow: Overflow::clip(),
        }
        CharactersWorkspaceRoot
        BackgroundColor({colors::WORKSPACE_BG})
        Children [
            // =================================================================
            // Left Pane: Character Roster (+ Import) & Expression / Pose Editor
            // =================================================================
            Node {
                width: px(330),
                flex_shrink: 0.0,
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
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
                        @{icons::icon(Icon::User, 13.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Characters & Poses")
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
                        column_gap: px(4),
                    }
                    Children [
                        @crate::ui::character_composer::char_new_button_scene()
                        --
                        @FeathersToolButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Plus, 12.5)}
                                --
                                Node { margin: UiRect::left(px(4)) }
                                @caption("Import")
                            },
                            @variant: ButtonVariant::Normal,
                        }
                        Tooltip("Import .char.hson character bundle")
                        on(on_import_character_clicked)
                    ]
                ]
                --
                @crate::ui::character_composer::char_new_bar_scene()
                --
                // Persistent Roster & Pose search filter bar (kept outside rebuilt scroll body
                // so typing never loses focus).
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(6),
                    padding: UiRect::axes(px(8), px(6)),
                    border: UiRect::bottom(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Text("Char")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            min_height: px(22),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            CharRosterSearchInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: size::COMPACT_FONT,
                            }
                            on(on_roster_search_changed)
                        ]
                    ]
                    --
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Text("Pose")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({colors::TEXT_MUTED})
                        --
                        @FeathersTextInputContainer
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_width: px(0),
                            min_height: px(22),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            @FeathersTextInput
                            CharPoseSearchInput
                            InheritableFont {
                                font: fonts::MONO,
                                font_size: size::COMPACT_FONT,
                            }
                            on(on_pose_search_changed)
                        ]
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
                    padding: UiRect::all(px(10)),
                }
                CharLeftScrollArea
                ScrollPosition::default()
                Pickable::default()
                Children [
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(10),
                    }
                    CharLeftBody
                ]
            ]
            --
            // =================================================================
            // Center Pane: Large Interactive Standing-Art Canvas
            // =================================================================
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(300),
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Canvas top bar: character metadata + backdrop/zoom/reload controls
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
                }
                BackgroundColor({colors::PANEL_HEADER_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(7),
                        overflow: Overflow::clip(),
                    }
                    Children [
                        @{icons::icon(Icon::Sparkles, 13.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Standing-Art Canvas")
                        CharMetaLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        flex_shrink: 0.0,
                    }
                    Children [
                        Node {
                            display: Display::None,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        CharAnimControlsRow
                        Children [
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @{icons::button_icon(Icon::Pause, 12.5)}
                                    CharPlayPauseIcon
                                },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Play / Pause Character Animation")
                            on(on_toggle_preview_paused)
                            --
                            @FeathersToolButton {
                                @caption: bsn! { @{icons::button_icon(Icon::RotateCcw, 12.5)} },
                                @variant: ButtonVariant::Plain,
                            }
                            Tooltip("Replay Active Motion from Start")
                            on(on_replay_preview_motion)
                        ]
                        --
                        @FeathersToolButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::LayoutGrid, 12.5)}
                                --
                                Node { margin: UiRect::left(px(4)) }
                                @caption("Checker")
                                CharBackdropLabel
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Cycle Backdrop (Checker / Dark / Light)")
                        on(on_cycle_backdrop)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomOut, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Zoom Out")
                        on(on_zoom_out)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @caption("Fit")
                                CharZoomLabel
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Reset View (Fit, Pan & 3D Orbit)")
                        on(on_zoom_fit)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::ZoomIn, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Zoom In")
                        on(on_zoom_in)
                        --
                        @FeathersToolButton {
                            @caption: bsn! { @{icons::button_icon(Icon::RefreshCw, 12.5)} },
                            @variant: ButtonVariant::Plain,
                        }
                        Tooltip("Reload Character Assets from Disk")
                        on(on_reload_catalog)
                        --
                        @FeathersToolButton {
                            @caption: bsn! {
                                @{icons::button_icon(Icon::ExternalLink, 12.5)}
                                DetachPanelIcon(DetachablePanel::Characters)
                            },
                            @variant: ButtonVariant::Plain,
                        }
                        DetachPanelButton(DetachablePanel::Characters)
                        Tooltip("Pop Out to Separate OS Window")
                        on(on_toggle_detach_panel_clicked)
                    ]
                ]
                --
                // Interactive pan/zoom canvas stage
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                    padding: UiRect::all(px(14)),
                }
                CharStageViewport
                BackgroundColor({colors::WORKSPACE_BG})
                EntityCursor::System(SystemCursorIcon::Grab)
                Pickable::default()
                on(on_stage_pan_press)
                Children [
                    Node {
                        position_type: PositionType::Relative,
                        left: px(0),
                        top: px(0),
                        width: px(0),
                        height: px(0),
                        flex_shrink: 0.0,
                        display: Display::None,
                    }
                    ImageNode::default()
                    CharCanvasImage
                    Pickable::IGNORE
                    --
                    Text("No characters in project. Click + New to compose one or + Import for a .char.hson bundle.")
                    CharEmptyLabel
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                ]
            ]
            --
            // =================================================================
            // Right Pane: Resolved Active Layers Inspector & HKS Chain Builder
            // =================================================================
            Node {
                width: px(340),
                flex_shrink: 0.0,
                height: percent(100),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(6)),
                overflow: Overflow::clip(),
            }
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                // Right pane header: Layers readout title + Layers | Compose mode switcher
                Node {
                    width: percent(100),
                    height: px(34),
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
                        min_width: px(0),
                        overflow: Overflow::clip(),
                    }
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::Layers, 13.5, colors::CALL_CYAN)}
                        --
                        Text("Layers (0)")
                        CharLayersHeaderLabel
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: size::COMPACT_FONT,
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                    --
                    @crate::ui::character_composer::char_right_mode_tabs_scene()
                ]
                --
                @crate::ui::character_composer::char_composer_panel_scene()
                --
                // Scrollable resolved layer stack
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
                    padding: UiRect::all(px(8)),
                }
                CharLayersScrollArea
                ScrollPosition::default()
                Pickable::default()
                Children [
                    Node {
                        width: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(5),
                    }
                    CharLayersBody
                ]
                --
                // Collapsible HKS Fluent Chain Builder (collapsed by default so visual pose editing
                // stays clutter-free while keeping one-click Insert always visible).
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(8),
                    border: UiRect::top(px(1)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                CharSnippetDrawer
                Children [
                    // Always-visible compact header: toggle HKS snippet drawer + one-click Insert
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
                            column_gap: px(5),
                            padding: UiRect::axes(px(4), px(3)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        CharSnippetDrawerToggle
                        Tooltip("Toggle HKS Snippet")
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_char_snippet_drawer)
                        Children [
                            Text({String::from(Icon::ChevronRight.unicode())})
                            TextFont {
                                font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            icons::LucideIconGlyph
                            CharSnippetChevron
                            Pickable::IGNORE
                            --
                            Text("HKS Snippet")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            Pickable::IGNORE
                        ]
                        --
                        @FeathersButton {
                            @caption: bsn_list! {
                                @{icons::button_icon(Icon::Plus, 12.5)}
                                --
                                Node { margin: UiRect::left(px(5)) }
                                @caption("Insert to Script")
                            },
                            @variant: ButtonVariant::Primary,
                        }
                        Tooltip("Insert into Script")
                        on(on_insert_char_snippet)
                    ]
                    --
                    // Collapsible body (hidden by default)
                    Node {
                        width: percent(100),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(7),
                    }
                    CharSnippetCollapsibleBox
                    Children [
                        // Chain modifier toggles (.show, .at, .scale)
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: px(5),
                            row_gap: px(5),
                        }
                        Children [
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @caption(".show(): On")
                                    CharOptShowLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Toggle appending .show() to the HKS snippet")
                            on(on_toggle_opt_show)
                            --
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @caption("At: Off")
                                    CharOptAtLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Cycle .at(...) placement preset")
                            on(on_cycle_opt_at)
                            --
                            @FeathersToolButton {
                                @caption: bsn! {
                                    @caption("Scale: Off")
                                    CharOptScaleLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Cycle .scale(...) preset")
                            on(on_cycle_opt_scale)
                        ]
                        --
                        // Monospace HKS readout
                        Node {
                            width: percent(100),
                            padding: UiRect::axes(px(8), px(7)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        BackgroundColor({colors::WORKSPACE_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Text("// Select a character to build HKS")
                            CharSnippetLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::CALL_CYAN})
                            TextLayout::new(Justify::Left, LineBreak::AnyCharacter)
                        ]
                        --
                        // Copy action
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::FlexEnd,
                        }
                        Children [
                            @FeathersButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Copy, 12.5)}
                                    --
                                    Node { margin: UiRect::left(px(5)) }
                                    @caption("Copy HKS")
                                    CharCopyBtnLabel
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Copy HKS snippet to clipboard")
                            on(on_copy_char_snippet)
                        ]
                    ]
                ]
            ]
        ]
    }
}
