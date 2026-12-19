use super::*;
use super::new_project_modal::new_project_modal_scene;
use super::observers::{
    on_nav_item_press, on_nav_item_over, on_nav_item_out, on_hub_search_changed,
    on_import_project_clicked, on_open_new_modal_clicked, on_theme_card_over, on_theme_card_out,
};
use super::state::{
    HUB_CANVAS_BG, HUB_CARD_BG, HUB_CARD_BORDER, HUB_SIDEBAR_ACTIVE, HUB_ROW_BORDER,
    HUB_BLUE_ACCENT, HubNavItem, HubProjectsView, HubSettingsView, HubSearchInput, HubStatusBanner,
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
                                @FeathersTextInputContainer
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
                                    @FeathersTextInput
                                    HubSearchInput
                                    InheritableFont {
                                        font: fonts::REGULAR,
                                        font_size: FontSize::Px(12.5),
                                    }
                                    on(on_hub_search_changed)
                                ]
                                --
                                @FeathersButton {
                                    @caption: bsn_list! {
                                        @{icons::button_icon(Icon::FolderOpen, 13.5)}
                                        --
                                        Node { margin: UiRect::left(px(6)) }
                                        @caption("Import")
                                    },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Import existing Hiraku project from disk")
                                on(on_import_project_clicked)
                                --
                                @FeathersButton {
                                    @caption: bsn_list! {
                                        @{icons::button_icon(Icon::Plus, 14.0)}
                                        --
                                        Node { margin: UiRect::left(px(5)) }
                                        @caption("New project")
                                    },
                                    @variant: ButtonVariant::Primary,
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
                        // Scrollable projects list or centered empty state
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            overflow: Overflow::scroll_y(),
                        }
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
                    // === Settings View ===
                    Node {
                        width: percent(100),
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                    }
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

pub(super) fn spawn_settings_content(
    commands: &mut Commands,
    parent: Entity,
    cfg: &HubConfig,
    palette: &EditorPalette,
) {
    let title = tr("settings.title");
    let text_primary = palette.text_primary;
    let hub_row_border = palette.hub_row_border;
    let header = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::bottom(px(8)),
                border: UiRect::bottom(px(1)),
            }
            BorderColor::all(hub_row_border)
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(22.0),
                }
                TextColor({text_primary})
            ]
        })
        .id();
    commands.entity(parent).add_child(header);

    spawn_editor_settings_cards(commands, parent, cfg, palette);
}

/// Shared Editor Settings cards used by both Hub Settings and the Preferences window:
/// - Default Projects Directory
/// - Language (`rust-i18n`)
/// - Theme (`Dark` / `Bright` / `Follow System`) with visual miniature editor thumbnails
pub fn spawn_editor_settings_cards(
    commands: &mut Commands,
    parent: Entity,
    cfg: &HubConfig,
    palette: &EditorPalette,
) {
    let dir_str = cfg.default_projects_dir.to_string_lossy().into_owned();
    let dir_title = tr("settings.default_projects_dir");
    let browse_label = tr("settings.browse");

    let panel_bg = palette.panel_bg;
    let hub_row_border = palette.hub_row_border;
    let graph_bg = palette.graph_bg;
    let panel_border = palette.panel_border;
    let text_primary = palette.text_primary;
    let row_selected_bg = palette.row_selected_bg;
    let row_selected_border = palette.row_selected_border;
    let graph_port_bg = palette.graph_port_bg;

    // Card 1: Default Projects Directory
    let dir_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(8),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({dir_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                }
                Children [
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: px(32),
                        display: Display::Flex,
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(10)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                        overflow: Overflow::clip(),
                    }
                    BackgroundColor({graph_bg})
                    BorderColor::all(panel_border)
                    Children [
                        Text({dir_str})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(12.0),
                        }
                        TextColor({text_primary})
                    ]
                    --
                    @FeathersButton {
                        @caption: bsn! {
                            Text({browse_label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(12.0),
                            }
                            ~{PropagateOver::<TextFont>::default()}
                            ThemedText
                            Pickable::IGNORE
                        },
                        @variant: ButtonVariant::Normal,
                    }
                    on(on_settings_browse_dir_clicked)
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(dir_section);

    // Card 2: Language (`rust-i18n`)
    let lang_title = tr("settings.language");
    let current_lang = EditorLanguage::from_code(&cfg.language);
    let lang_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(10),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({lang_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
            ]
        })
        .id();
    let lang_row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(8),
                row_gap: px(8),
            }
        })
        .id();
    for lang in EditorLanguage::ALL {
        let active = current_lang == lang;
        let label = lang.native_name();
        let chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(14), px(7)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                SettingsLanguageChip(lang)
                BackgroundColor({if active { row_selected_bg } else { graph_port_bg }})
                BorderColor::all(if active { row_selected_border } else { panel_border })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_settings_language_press)
                Children [
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(12.0),
                    }
                    TextColor({text_primary})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(lang_row).add_child(chip);
    }
    commands.entity(lang_section).add_child(lang_row);
    commands.entity(parent).add_child(lang_section);

    // Card 3: Theme (`Dark` / `Bright` / `Follow System`) with visual miniature editor thumbnails
    let theme_title = tr("settings.theme");
    let theme_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(12),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({theme_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
            ]
        })
        .id();
    spawn_theme_thumbnail_picker(commands, theme_section, cfg.theme, palette);
    commands.entity(parent).add_child(theme_section);

    // Card 4: Code Editor preferences (`Soft Word Wrap`)
    let code_title = tr("settings.code_editor");
    let wrap_label = tr("settings.word_wrap");
    let wrap_desc = tr("settings.word_wrap_desc");
    let wrap_on = cfg.code_word_wrap;
    let text_muted = palette.text_muted;
    let pill_bg = if wrap_on {
        HUB_BLUE_ACCENT
    } else {
        palette.graph_port_bg
    };
    let pill_border = if wrap_on {
        HUB_BLUE_ACCENT
    } else {
        palette.panel_border
    };
    let knob_left = if wrap_on { 18.0 } else { 2.0 };
    let knob_color = if wrap_on {
        Color::WHITE
    } else {
        palette.text_muted
    };
    let code_section = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                max_width: px(720),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(12),
                padding: UiRect::all(px(16)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor({panel_bg})
            BorderColor::all(hub_row_border)
            Children [
                Text({code_title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({text_primary})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    column_gap: px(16),
                }
                SettingsWordWrapToggle
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_settings_word_wrap_press)
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(3),
                    }
                    Pickable::IGNORE
                    Children [
                        Text({wrap_label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(12.5),
                        }
                        TextColor({text_primary})
                        Pickable::IGNORE
                        --
                        Text({wrap_desc})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({text_muted})
                        Pickable::IGNORE
                    ]
                    --
                    Node {
                        width: px(36),
                        height: px(20),
                        flex_shrink: 0.0,
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(10)),
                    }
                    BackgroundColor({pill_bg})
                    BorderColor::all(pill_border)
                    ThemeLockedColor
                    Pickable::IGNORE
                    Children [
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(knob_left),
                            top: px(2),
                            width: px(14),
                            height: px(14),
                            border_radius: BorderRadius::all(px(7)),
                        }
                        BackgroundColor({knob_color})
                        ThemeLockedColor
                        Pickable::IGNORE
                    ]
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(code_section);
}

/// Reusable visual Theme Thumbnail picker rendered in both Hub Settings and Preferences.
///
/// Each option (`Dark`, `Bright`, `Follow System`) displays a miniature Hiraku IDE preview
/// card with locked Dark/Bright preview swatches, highlighted accent border, active check
/// badge, mode icon, and localized label.
pub fn spawn_theme_thumbnail_picker(
    commands: &mut Commands,
    parent: Entity,
    selected: ThemePreference,
    palette: &EditorPalette,
) {
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(12),
            row_gap: px(12),
            ..default()
        })
        .id();

    let dark_preview = EditorPalette::dark();
    let bright_preview = EditorPalette::bright();

    for pref in ThemePreference::ALL {
        let active = selected == pref;
        let label = match pref {
            ThemePreference::Dark => tr("settings.theme_dark"),
            ThemePreference::Bright => tr("settings.theme_bright"),
            ThemePreference::FollowSystem => tr("settings.theme_system"),
        };
        let mode_icon = match pref {
            ThemePreference::Dark => Icon::Moon,
            ThemePreference::Bright => Icon::Sun,
            ThemePreference::FollowSystem => Icon::Monitor,
        };
        let card_bg = if active {
            palette.row_selected_bg
        } else {
            palette.graph_port_bg
        };
        let card_border = if active {
            palette.row_selected_border
        } else {
            palette.panel_border
        };
        let preview_border = if active {
            palette.row_selected_border.with_alpha(0.65)
        } else {
            palette.panel_border
        };
        let icon_color = if active {
            palette.row_selected_border
        } else {
            palette.text_muted
        };
        let label_color = if active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let label_font = if active { fonts::BOLD } else { fonts::REGULAR };

        let card = commands
            .spawn((
                Node {
                    width: px(188),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Stretch,
                    padding: UiRect::all(px(8)),
                    row_gap: px(8),
                    border: UiRect::all(px(2)),
                    border_radius: BorderRadius::all(px(8)),
                    ..default()
                },
                SettingsThemeChip(pref),
                BackgroundColor(card_bg),
                BorderColor::all(card_border),
                EntityCursor::System(SystemCursorIcon::Pointer),
            ))
            .observe(on_settings_theme_press)
            .observe(on_theme_card_over)
            .observe(on_theme_card_out)
            .id();

        let preview_box = commands
            .spawn((
                Node {
                    width: percent(100),
                    height: px(100),
                    position_type: PositionType::Relative,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BorderColor::all(preview_border),
                Pickable::IGNORE,
            ))
            .id();

        match pref {
            ThemePreference::Dark => {
                let half = spawn_theme_thumbnail_pane(commands, &dark_preview, false);
                commands.entity(preview_box).add_child(half);
            }
            ThemePreference::Bright => {
                let half = spawn_theme_thumbnail_pane(commands, &bright_preview, false);
                commands.entity(preview_box).add_child(half);
            }
            ThemePreference::FollowSystem => {
                let light_half = spawn_theme_thumbnail_pane(commands, &bright_preview, true);
                let seam = commands
                    .spawn((
                        Node {
                            width: px(1),
                            height: percent(100),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        BackgroundColor(Color::srgba(0.45, 0.50, 0.58, 0.55)),
                        ThemeLockedColor,
                        Pickable::IGNORE,
                    ))
                    .id();
                let dark_half = spawn_theme_thumbnail_pane(commands, &dark_preview, true);
                commands
                    .entity(preview_box)
                    .add_children(&[light_half, seam, dark_half]);
            }
        }

        if active {
            let check_badge = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        right: px(6),
                        top: px(6),
                        width: px(18),
                        height: px(18),
                        display: Display::Flex,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        border_radius: BorderRadius::all(px(9)),
                    }
                    BackgroundColor({HUB_BLUE_ACCENT})
                    ThemeLockedColor
                    Pickable::IGNORE
                    Children [
                        @{icons::icon(Icon::Check, 11.0, Color::WHITE)}
                        ThemeLockedColor
                    ]
                })
                .id();
            commands.entity(preview_box).add_child(check_badge);
        }

        let footer = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    column_gap: px(6),
                    padding: UiRect::vertical(px(1)),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(mode_icon, 13.5, icon_color)}
                    --
                    Text({label})
                    TextFont {
                        font: FontSourceTemplate::Handle(label_font),
                        font_size: FontSize::Px(12.5),
                    }
                    TextColor({label_color})
                    Pickable::IGNORE
                ]
            })
            .id();

        commands.entity(card).add_children(&[preview_box, footer]);
        commands.entity(row).add_child(card);
    }

    commands.entity(parent).add_child(row);
}

/// Renders one miniature Hiraku IDE preview (full card for Dark/Bright, or one half for Follow System).
///
/// Every swatch node carries [`ThemeLockedColor`] so the preview stays visually faithful even
/// while the outer editor UI switches between Dark and Bright themes.
fn spawn_theme_thumbnail_pane(
    commands: &mut Commands,
    preview_pal: &EditorPalette,
    compact_half: bool,
) -> Entity {
    let toolbar_bg = preview_pal.toolbar_bg;
    let workspace_bg = preview_pal.workspace_bg;
    let sidebar_bg = preview_pal.panel_bg;
    let canvas_bg = preview_pal.code_bg;
    let border_col = preview_pal.panel_border;
    let accent = preview_pal.row_selected_border;
    let line_primary = preview_pal.text_primary.with_alpha(if preview_pal.is_dark {
        0.55
    } else {
        0.48
    });
    let line_muted = preview_pal.text_muted.with_alpha(if preview_pal.is_dark {
        0.50
    } else {
        0.42
    });
    let line_keyword = preview_pal.syn_keyword.with_alpha(0.75);
    let line_string = preview_pal.syn_string.with_alpha(0.75);
    let dot_col = preview_pal.text_muted.with_alpha(0.45);
    let sidebar_w = if compact_half { 24.0 } else { 44.0 };
    let pad = if compact_half { 4.0 } else { 6.0 };

    let pane = commands
        .spawn((
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(workspace_bg),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();

    // Miniature top chrome toolbar
    let topbar = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(16),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(5)),
                border: UiRect::bottom(px(1)),
                ..default()
            },
            BackgroundColor(toolbar_bg),
            BorderColor::all(border_col),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();

    let dots = commands
        .spawn((
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(3),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    for dot_color in [
        Color::srgba(0.92, 0.38, 0.36, 0.85),
        Color::srgba(0.94, 0.72, 0.28, 0.85),
        dot_col,
    ] {
        let dot = commands
            .spawn((
                Node {
                    width: px(4.5),
                    height: px(4.5),
                    border_radius: BorderRadius::all(px(2.5)),
                    ..default()
                },
                BackgroundColor(dot_color),
                ThemeLockedColor,
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(dots).add_child(dot);
    }
    let toolbar_pill = commands
        .spawn((
            Node {
                width: px(if compact_half { 14.0 } else { 28.0 }),
                height: px(5),
                border_radius: BorderRadius::all(px(2.5)),
                ..default()
            },
            BackgroundColor(accent),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(topbar).add_children(&[dots, toolbar_pill]);

    // Miniature body: left sidebar + right canvas
    let body = commands
        .spawn((
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Stretch,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();

    let sidebar = commands
        .spawn((
            Node {
                width: px(sidebar_w),
                height: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(pad)),
                row_gap: px(4.5),
                border: UiRect::right(px(1)),
                ..default()
            },
            BackgroundColor(sidebar_bg),
            BorderColor::all(border_col),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    for (w_pct, col) in [
        (100.0, accent),
        (78.0, line_muted),
        (64.0, line_muted),
        (84.0, line_muted),
    ] {
        let item = commands
            .spawn((
                Node {
                    width: percent(w_pct),
                    height: px(5),
                    border_radius: BorderRadius::all(px(2)),
                    ..default()
                },
                BackgroundColor(col),
                ThemeLockedColor,
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(sidebar).add_child(item);
    }

    let canvas = commands
        .spawn((
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                height: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(pad + 1.0)),
                row_gap: px(5.5),
                ..default()
            },
            BackgroundColor(canvas_bg),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();

    // Mini header / card bar inside canvas with accent left stripe
    let mini_card = commands
        .spawn((
            Node {
                width: percent(100),
                height: px(16),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(4)),
                column_gap: px(4),
                border: UiRect::left(px(2.5)),
                border_radius: BorderRadius::all(px(3)),
                ..default()
            },
            BackgroundColor(preview_pal.panel_header_bg),
            BorderColor {
                left: accent,
                top: Color::NONE,
                right: Color::NONE,
                bottom: Color::NONE,
            },
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    let mini_card_bar = commands
        .spawn((
            Node {
                width: percent(62),
                height: px(5),
                border_radius: BorderRadius::all(px(2)),
                ..default()
            },
            BackgroundColor(line_primary),
            ThemeLockedColor,
            Pickable::IGNORE,
        ))
        .id();
    commands.entity(mini_card).add_child(mini_card_bar);
    commands.entity(canvas).add_child(mini_card);

    // Subtle miniature script / content lines
    for (seg_a, col_a, seg_b, col_b) in [
        (32.0, line_keyword, 46.0, line_primary),
        (22.0, line_muted, 58.0, line_string),
        (44.0, line_primary, 26.0, accent),
        (52.0, line_muted, 0.0, Color::NONE),
    ] {
        let line_row = commands
            .spawn((
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .id();
        let a = commands
            .spawn((
                Node {
                    width: percent(seg_a),
                    height: px(4.5),
                    border_radius: BorderRadius::all(px(2)),
                    ..default()
                },
                BackgroundColor(col_a),
                ThemeLockedColor,
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(line_row).add_child(a);
        if seg_b > 0.0 {
            let b = commands
                .spawn((
                    Node {
                        width: percent(seg_b),
                        height: px(4.5),
                        border_radius: BorderRadius::all(px(2)),
                        ..default()
                    },
                    BackgroundColor(col_b),
                    ThemeLockedColor,
                    Pickable::IGNORE,
                ))
                .id();
            commands.entity(line_row).add_child(b);
        }
        commands.entity(canvas).add_child(line_row);
    }

    commands.entity(body).add_children(&[sidebar, canvas]);
    commands.entity(pane).add_children(&[topbar, body]);
    pane
}
