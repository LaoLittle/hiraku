use super::*;
use super::new_project_modal::new_project_modal_scene;
use super::observers::{
    on_nav_item_press, on_nav_item_over, on_nav_item_out, on_hub_search_changed,
    on_import_project_clicked, on_open_new_modal_clicked,
};
use super::state::{
    HUB_CANVAS_BG, HUB_CARD_BG, HUB_CARD_BORDER, HUB_SIDEBAR_ACTIVE, HUB_ROW_BORDER, HubNavItem, HubProjectsView, HubSettingsView, HubSearchInput, HubStatusBanner,
    HubStatusBannerLabel, HubProjectsTableHeader, HubProjectsScrollArea, HubProjectsListContainer,
    HubSettingsContainer,
};

/// Top-level Project Hub Start Screen UI tree (`HubRootNode`).
pub fn start_screen_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
        }
        HubRootNode
        BackgroundColor({HUB_CANVAS_BG})
        Children [
            // Top bar (frameless draggable titlebar; macOS reserves traffic lights on left, Windows/Linux show controls on right)
            Node {
                width: percent(100),
                height: px(42),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect {
                    left: px(if MACOS_TRAFFIC_LIGHT_PADDING > 0.0 {
                        MACOS_TRAFFIC_LIGHT_PADDING + 8.0
                    } else {
                        16.0
                    }),
                    right: px(8.0),
                    top: px(0.0),
                    bottom: px(0.0),
                },
            }
            WindowDragRegion
            on(on_titlebar_drag_press)
            Children [
                Text("Hiraku Editor")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(14.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
                --
                @window_controls_scene(false)
            ]
            --
            // Two-column rounded-card layout: Left Sidebar + Right Main Content
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                padding: UiRect {
                    left: px(12),
                    right: px(12),
                    top: px(0),
                    bottom: px(12),
                },
                column_gap: px(10),
            }
            Children [
                // Left sidebar card (`Projects` & `Settings`)
                Node {
                    width: px(190),
                    height: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::all(px(10)),
                    row_gap: px(4),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({HUB_CARD_BG})
                BorderColor::all(HUB_CARD_BORDER)
                Children [
                    @sidebar_nav_button(HubTab::Projects, Icon::Folder, "Projects", "hub.projects")
                    --
                    @sidebar_nav_button(HubTab::Settings, Icon::Settings, "Settings", "hub.settings")
                ]
                --
                // Right main card
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: percent(100),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor({HUB_CARD_BG})
                BorderColor::all(HUB_CARD_BORDER)
                Children [
                    // === Projects View ===
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                    }
                    HubProjectsView
                    Children [
                        // Header bar: Title + Search + Import + New project
                        Node {
                            width: percent(100),
                            height: px(64),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::horizontal(px(22)),
                            column_gap: px(12),
                        }
                        Children [
                            Text("Projects")
                            LocalizedText("hub.projects")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(22.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            --
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(8),
                            }
                            Children [
                                @PetalsTextInputContainer
                                Node {
                                    width: px(196),
                                    height: px(32),
                                    flex_grow: 0.0,
                                    align_items: AlignItems::Center,
                                    column_gap: px(6),
                                    padding: UiRect::horizontal(px(8)),
                                }
                                Children [
                                    @{icons::icon(Icon::Search, 13.0, colors::TEXT_MUTED)}
                                    --
                                    @PetalsTextInput
                                    HubSearchInput
                                    InheritableFont {
                                        font: fonts::REGULAR,
                                        font_size: FontSize::Px(12.5),
                                    }
                                    on(on_hub_search_changed)
                                ]
                                --
                                @PetalsButton {
                                    @caption: bsn_list! {
                                        @{icons::button_icon(Icon::FolderOpen, 13.5)}
                                        --
                                        Node { margin: UiRect::left(px(6)) }
                                        @petals_caption("Import")
                                    },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                Tooltip("Import existing Hiraku project from disk")
                                on(on_import_project_clicked)
                                --
                                @PetalsButton {
                                    @caption: bsn_list! {
                                        @{icons::button_icon(Icon::Plus, 14.0)}
                                        --
                                        Node { margin: UiRect::left(px(5)) }
                                        @petals_caption("New project")
                                    },
                                    @variant: PetalsButtonVariant::Primary,
                                }
                                Tooltip("Create a new Hiraku workspace project")
                                on(on_open_new_modal_clicked)
                            ]
                        ]
                        --
                        // Optional feedback banner (hidden when None)
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::None,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::axes(px(22), px(8)),
                            border: UiRect::vertical(px(1)),
                        }
                        HubStatusBanner
                        BackgroundColor({Color::srgba(0.45, 0.14, 0.14, 0.32)})
                        BorderColor::all(colors::ERROR_RED.with_alpha(0.45))
                        Children [
                            Text("")
                            HubStatusBannerLabel
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                        ]
                        --
                        // Table column header row
                        Node {
                            width: percent(100),
                            height: px(34),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(22)),
                            column_gap: px(12),
                            border: UiRect::bottom(px(1)),
                        }
                        HubProjectsTableHeader
                        BorderColor::all(HUB_ROW_BORDER)
                        Children [
                            Node { width: px(24), flex_shrink: 0.0, justify_content: JustifyContent::Center }
                            Children [ @{icons::icon(Icon::Star, 12.0, colors::TEXT_MUTED)} ]
                            --
                            Node { flex_grow: 1.0, flex_basis: px(0), min_width: px(0) }
                            Children [
                                Text("Name")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node { width: px(108), flex_shrink: 0.0 }
                            Children [
                                Text("Resolution")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node { width: px(100), flex_shrink: 0.0 }
                            Children [
                                Text("Modified")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(11.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node { width: px(42), flex_shrink: 0.0 }
                        ]
                        --
                        // Scrollable projects list or centered empty state (native wheel scrolling)
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            overflow: Overflow::scroll_y(),
                        }
                        ScrollArea
                        HubProjectsScrollArea
                        Children [
                            Node {
                                width: percent(100),
                                flex_shrink: 0.0,
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                            }
                            HubProjectsListContainer
                        ]
                    ]
                    --
                    // === Settings View (native wheel scrolling) ===
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                    }
                    ScrollArea
                    HubSettingsView
                    Children [
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(24)),
                            row_gap: px(18),
                        }
                        HubSettingsContainer
                    ]
                ]
            ]
            --
            // === New Project Modal Dialog ===
            @new_project_modal_scene()
        ]
    }
}

fn sidebar_nav_button(
    tab: HubTab,
    glyph: Icon,
    label: &'static str,
    i18n_key: &'static str,
) -> impl Scene {
    let is_default_active = tab == HubTab::Projects;
    let bg = if is_default_active {
        HUB_SIDEBAR_ACTIVE
    } else {
        Color::NONE
    };
    let fg = if is_default_active {
        colors::TEXT_PRIMARY
    } else {
        colors::TEXT_MUTED
    };
    bsn! {
        Node {
            width: percent(100),
            height: px(36),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            padding: UiRect::horizontal(px(12)),
            column_gap: px(10),
            border_radius: BorderRadius::all(px(6)),
        }
        HubNavItem(tab)
        BackgroundColor({bg})
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_nav_item_press)
        on(on_nav_item_over)
        on(on_nav_item_out)
        Children [
            @{icons::icon(glyph, 15.0, fg)}
            --
            Text({label})
            LocalizedText(i18n_key)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(13.5),
            }
            TextColor({fg})
            Pickable::IGNORE
        ]
    }
}
