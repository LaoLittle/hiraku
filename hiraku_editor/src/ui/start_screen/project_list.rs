use super::*;
use super::new_project_modal::preview_slug;
use super::observers::{
    on_import_project_clicked, on_open_new_modal_clicked, on_project_row_press, on_project_row_over,
    on_project_row_out, on_star_button_press, on_remove_button_press,
};
use super::scene::spawn_settings_content;
use super::state::{
    HUB_BLUE_ACCENT, HubSyncState, HubIconCache, HubNavItem, HubProjectsView, HubSettingsView,
    HubStatusBanner, HubStatusBannerLabel, HubProjectsTableHeader, HubProjectsListContainer,
    HubSettingsContainer, HubNewProjectModal, HubNewCustomCanvasRow, HubNewPreviewLabel,
    HubNewModalErrorLabel, HubProjectRow, HubStarButton, HubRemoveButton, ModalResolutionChip,
    active_palette,
};

#[derive(SystemParam)]
pub(super) struct HubRebuildQueries<'w, 's> {
    q_nav: Query<'w, 's, (&'static HubNavItem, &'static mut BackgroundColor, &'static Children)>,
    q_text_color: Query<'w, 's, &'static mut TextColor>,
    q_projects_view: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_settings_view: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubSettingsView>,
            Without<HubProjectsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_modal: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubNewProjectModal>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_custom_canvas_row: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubNewCustomCanvasRow>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_banner: Query<
        'w,
        's,
        (
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            With<HubStatusBanner>,
            Without<HubNavItem>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubProjectsTableHeader>,
            Without<HubNewModalErrorLabel>,
            Without<ModalResolutionChip>,
        ),
    >,
    q_table_hdr: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<HubProjectsTableHeader>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_banner_lbl: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<HubStatusBannerLabel>,
            Without<HubNewPreviewLabel>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_modal_preview: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<HubNewPreviewLabel>,
            Without<HubStatusBannerLabel>,
            Without<HubNewModalErrorLabel>,
        ),
    >,
    q_modal_err: Query<
        'w,
        's,
        (&'static mut Node, &'static Children),
        (
            With<HubNewModalErrorLabel>,
            Without<HubProjectsView>,
            Without<HubSettingsView>,
            Without<HubNewProjectModal>,
            Without<HubNewCustomCanvasRow>,
            Without<HubStatusBanner>,
            Without<HubProjectsTableHeader>,
        ),
    >,
    q_any_text: Query<
        'w,
        's,
        &'static mut Text,
        (
            Without<HubStatusBannerLabel>,
            Without<HubNewPreviewLabel>,
        ),
    >,
    q_modal_chips: Query<
        'w,
        's,
        (
            &'static ModalResolutionChip,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (Without<HubNavItem>, Without<HubStatusBanner>),
    >,
    q_list_container: Query<'w, 's, Entity, With<HubProjectsListContainer>>,
    q_settings_container: Query<'w, 's, Entity, With<HubSettingsContainer>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_hub_on_change(
    view_mode: Res<AppViewMode>,
    hub: Res<HubState>,
    lang: Res<LanguageState>,
    theme: Option<Res<ThemeManager>>,
    mut sync: ResMut<HubSyncState>,
    mut icon_cache: ResMut<HubIconCache>,
    mut images: ResMut<Assets<Image>>,
    mut ui: HubRebuildQueries,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if *view_mode != AppViewMode::Hub {
        sync.last_view_mode = Some(*view_mode);
        return;
    }
    let theme_rev = theme.as_deref().map_or(0, |t| t.revision);
    if sync.last_revision == hub.revision
        && sync.last_lang_revision == lang.revision
        && sync.last_theme_revision == theme_rev
        && sync.last_view_mode == Some(AppViewMode::Hub)
    {
        return;
    }
    sync.last_revision = hub.revision;
    sync.last_lang_revision = lang.revision;
    sync.last_theme_revision = theme_rev;
    sync.last_view_mode = Some(AppViewMode::Hub);
    redraw.write(RequestRedraw);

    let palette = active_palette(theme.as_deref());

    // 1. Update sidebar nav item active highlight.
    for (&HubNavItem(tab), mut bg, children) in &mut ui.q_nav {
        let active = hub.tab == tab;
        bg.0 = if active {
            palette.hub_sidebar_active
        } else {
            Color::NONE
        };
        let fg = if active {
            palette.text_primary
        } else {
            palette.text_muted
        };
        for child in children.iter() {
            if let Ok(mut tc) = ui.q_text_color.get_mut(child) {
                tc.0 = fg;
            }
        }
    }

    // 2. Toggle Projects vs Settings right card views.
    if let Ok(mut node) = ui.q_projects_view.single_mut() {
        node.display = if hub.tab == HubTab::Projects {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut node) = ui.q_settings_view.single_mut() {
        node.display = if hub.tab == HubTab::Settings {
            Display::Flex
        } else {
            Display::None
        };
    }

    // 3. Update status banner (when modal is closed).
    if let Ok((mut b_node, mut b_bg, mut b_border)) = ui.q_banner.single_mut() {
        if !hub.new_modal_open
            && let Some((is_err, msg)) = &hub.status_message
        {
            b_node.display = Display::Flex;
            b_bg.0 = if *is_err {
                if palette.is_dark {
                    Color::srgba(0.45, 0.14, 0.14, 0.34)
                } else {
                    Color::srgba(0.92, 0.28, 0.28, 0.14)
                }
            } else if palette.is_dark {
                Color::srgba(0.14, 0.30, 0.45, 0.34)
            } else {
                Color::srgba(0.18, 0.48, 0.90, 0.14)
            };
            *b_border = BorderColor::all(if *is_err {
                colors::ERROR_RED.with_alpha(0.48)
            } else {
                HUB_BLUE_ACCENT.with_alpha(0.48)
            });
            if let Ok(mut lbl) = ui.q_banner_lbl.single_mut() {
                lbl.0 = msg.clone();
            }
        } else {
            b_node.display = Display::None;
        }
    }

    // 4. Sync New Project Modal visibility and dynamic labels.
    if let Ok(mut modal_node) = ui.q_modal.single_mut() {
        modal_node.display = if hub.new_modal_open {
            Display::Flex
        } else {
            Display::None
        };
    }
    if hub.new_modal_open {
        if let Ok(mut row_node) = ui.q_custom_canvas_row.single_mut() {
            row_node.display = if hub.new_canvas_preset == CanvasSizePreset::Custom {
                Display::Flex
            } else {
                Display::None
            };
        }
        if let Ok(mut preview_lbl) = ui.q_modal_preview.single_mut() {
            let slug = preview_slug(&hub.new_name);
            let (pw, ph) = match hub.new_canvas_preset.dimensions() {
                Some(d) => d,
                None => validate_canvas_dimensions(&hub.new_custom_w, &hub.new_custom_h)
                    .unwrap_or(hub.new_canvas),
            };
            preview_lbl.0 = format!(
                "{}/{slug}/  ({pw} × {ph})\n  ├── project.hson   (editor metadata & graph layout)\n  ├── project/       (scripts, textures, characters, audio, fonts, ui)\n  ├── temp/          (local session, gitignored)\n  └── build/         (exported HDP outputs, gitignored)",
                hub.new_location.display(),
            );
        }
        if let Ok((mut err_node, children)) = ui.q_modal_err.single_mut() {
            let msg = match &hub.status_message {
                Some((true, msg)) => msg.clone(),
                _ => String::new(),
            };
            err_node.display = if msg.is_empty() {
                Display::None
            } else {
                Display::Flex
            };
            for child in children.iter() {
                if let Ok(mut err_lbl) = ui.q_any_text.get_mut(child) {
                    err_lbl.0 = msg.clone();
                }
            }
        }
        for (&ModalResolutionChip(preset), mut bg, mut border) in &mut ui.q_modal_chips {
            let active = hub.new_canvas_preset == preset;
            bg.0 = if active {
                palette.row_selected_bg
            } else {
                palette.graph_port_bg
            };
            *border = BorderColor::all(if active {
                palette.row_selected_border
            } else {
                palette.panel_border
            });
        }
    }

    // 5. Rebuild Projects list or centered Empty State.
    let all_projects = hub.config.inspect_projects();
    if let Ok(mut hdr) = ui.q_table_hdr.single_mut() {
        hdr.display = if all_projects.is_empty() {
            Display::None
        } else {
            Display::Flex
        };
    }
    if let Ok(list_ent) = ui.q_list_container.single() {
        commands.entity(list_ent).despawn_children();
        if all_projects.is_empty() {
            spawn_empty_projects_state(&mut commands, list_ent, &palette);
        } else {
            let needle = hub.search_query.trim().to_ascii_lowercase();
            let filtered: Vec<&HubProjectSummary> = all_projects
                .iter()
                .filter(|p| {
                    needle.is_empty()
                        || p.name.to_ascii_lowercase().contains(&needle)
                        || p.path
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains(&needle)
                })
                .collect();
            if filtered.is_empty() {
                spawn_no_search_matches(&mut commands, list_ent, &hub.search_query, &palette);
            } else {
                for summary in filtered {
                    let icon_handle = summary
                        .icon_path
                        .as_deref()
                        .and_then(|p| icon_cache.get_or_load(p, &mut images));
                    spawn_project_row(&mut commands, list_ent, summary, icon_handle, &palette);
                }
            }
        }
    }

    // 6. Rebuild Settings view when active.
    if hub.tab == HubTab::Settings
        && let Ok(settings_ent) = ui.q_settings_container.single()
    {
        commands.entity(settings_ent).despawn_children();
        spawn_settings_content(&mut commands, settings_ent, &hub.config, &palette);
    }
}

fn spawn_empty_projects_state(commands: &mut Commands, parent: Entity, palette: &EditorPalette) {
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;
    let empty = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_height: px(360),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                row_gap: px(12),
                padding: UiRect::all(px(32)),
            }
            Children [
                @{icons::icon(Icon::Box, 52.0, text_muted)}
                --
                Text("No projects")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(19.0),
                }
                TextColor({text_primary})
                --
                Text("Import an existing Hiraku project from disk, or create a new workspace project to begin.")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({text_muted})
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(10),
                    margin: UiRect::top(px(10)),
                }
                Children [
                    @FeathersButton {
                        @caption: bsn_list! {
                            @{icons::button_icon(Icon::FolderOpen, 14.0)}
                            --
                            Node { margin: UiRect::left(px(6)) }
                            @caption("Import project")
                        },
                        @variant: ButtonVariant::Normal,
                    }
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
                    on(on_open_new_modal_clicked)
                ]
            ]
        })
        .id();
    commands.entity(parent).add_child(empty);
}

fn spawn_no_search_matches(
    commands: &mut Commands,
    parent: Entity,
    query: &str,
    palette: &EditorPalette,
) {
    let msg = format!("No projects match \"{query}\"");
    let text_muted = palette.text_muted;
    let empty = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                min_height: px(240),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                row_gap: px(8),
            }
            Children [
                @{icons::icon(Icon::Search, 28.0, text_muted)}
                --
                Text({msg})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(13.0),
                }
                TextColor({text_muted})
            ]
        })
        .id();
    commands.entity(parent).add_child(empty);
}

fn spawn_project_row(
    commands: &mut Commands,
    parent: Entity,
    summary: &HubProjectSummary,
    icon_handle: Option<Handle<Image>>,
    palette: &EditorPalette,
) {
    let star_color = if summary.starred {
        Color::srgb(0.95, 0.76, 0.24)
    } else {
        palette.text_muted
    };
    let title = if summary.exists {
        summary.name.clone()
    } else {
        format!("{} (Missing)", summary.name)
    };
    let title_color = if summary.exists {
        palette.text_primary
    } else {
        colors::ERROR_RED
    };
    let text_muted = palette.text_muted;
    let panel_header_bg = palette.panel_header_bg;
    let panel_border = palette.panel_border;
    let hub_row_border = palette.hub_row_border;
    let path_str = summary.path.to_string_lossy().into_owned();
    let res_label = format!("{} × {}", summary.canvas_size.0, summary.canvas_size.1);
    let mod_label = format_relative_time(summary.modified_secs);

    let row_path = summary.path.clone();
    let star_path = summary.path.clone();
    let remove_path = summary.path.clone();

    let icon_slot = if let Some(handle) = icon_handle {
        commands
            .spawn((
                Node {
                    width: px(32),
                    height: px(32),
                    flex_shrink: 0.0,
                    border_radius: BorderRadius::all(px(6)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                ImageNode::new(handle),
                Pickable::IGNORE,
            ))
            .id()
    } else {
        commands
            .spawn_scene(bsn! {
                Node {
                    width: px(32),
                    height: px(32),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(6)),
                }
                BackgroundColor({panel_header_bg})
                BorderColor::all(panel_border)
                Pickable::IGNORE
                Children [
                    @{icons::icon(Icon::Box, 16.0, HUB_BLUE_ACCENT)}
                ]
            })
            .id()
    };

    let name_block = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(12),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
        })
        .id();

    let name_texts = commands
        .spawn_scene(bsn! {
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                row_gap: px(2),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
            Children [
                Text({title})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({title_color})
                Pickable::IGNORE
                --
                Text({path_str})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.0),
                }
                TextColor({text_muted})
                Pickable::IGNORE
            ]
        })
        .id();
    commands
        .entity(name_block)
        .add_children(&[icon_slot, name_texts]);

    let row = commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                height: px(60),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(22)),
                column_gap: px(12),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({Color::NONE})
            BorderColor::all(hub_row_border)
            HubProjectRow { path: {row_path}, exists: {summary.exists} }
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_project_row_press)
            on(on_project_row_over)
            on(on_project_row_out)
        })
        .id();

    let star_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: px(24),
                height: px(24),
                flex_shrink: 0.0,
                display: Display::Flex,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            HubStarButton({star_path})
            Tooltip("Pin / Unpin project")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_star_button_press)
            Children [
                @{icons::icon(Icon::Star, 13.5, star_color)}
            ]
        })
        .id();

    let res_col = commands
        .spawn_scene(bsn! {
            Node {
                width: px(108),
                flex_shrink: 0.0,
            }
            Pickable::IGNORE
            Children [
                Text({res_label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({text_muted})
                Pickable::IGNORE
            ]
        })
        .id();

    let mod_col = commands
        .spawn_scene(bsn! {
            Node {
                width: px(100),
                flex_shrink: 0.0,
            }
            Pickable::IGNORE
            Children [
                Text({mod_label})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({text_muted})
                Pickable::IGNORE
            ]
        })
        .id();

    let remove_btn = commands
        .spawn_scene(bsn! {
            Node {
                width: px(42),
                height: px(28),
                flex_shrink: 0.0,
                display: Display::Flex,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            HubRemoveButton({remove_path})
            Tooltip("Remove from project list (keeps files on disk)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_remove_button_press)
            Children [
                @{icons::icon(Icon::X, 13.5, text_muted)}
            ]
        })
        .id();

    commands.entity(row).add_children(&[
        star_btn,
        name_block,
        res_col,
        mod_col,
        remove_btn,
    ]);
    commands.entity(parent).add_child(row);
}
