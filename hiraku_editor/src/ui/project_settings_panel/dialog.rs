use super::observers::{
    apply_bool_toggle, on_preferences_dialog_close_requested, on_preferences_section_clicked,
    on_settings_close_clicked, on_settings_field_committed, on_settings_reload_clicked,
    on_settings_save_clicked, select_settings_tab,
};
use super::persistence::save_settings_to_project;
use super::state::{
    PreferencesSectionBtn, PreferencesSidebar, ProjectSettingsBody, ProjectSettingsFooter,
    ProjectSettingsScrollArea, ProjectSettingsStatusText, ProjectSettingsTabsBar,
    SettingsBoolToggle, SettingsFieldInput, SettingsFieldKey, SettingsTab,
};
use super::tabs_general_dirs::{build_directories_tab, build_general_tab, build_preferences_tab};
use super::tabs_input_i18n::{build_input_printer_tab, build_localization_tab};
use super::*;

/// Shared `DialogShell` contract for the Preferences window: `sync_dialog_shells` derives the
/// backdrop `Node::display` through `dialog_backdrop_display` (Frame-0 detach, no primary flash),
/// and Escape arrives as `DialogCloseRequested` only after `OverlayStack` popovers are dismissed.
pub(super) const PREFERENCES_DIALOG_SHELL: DialogShell = DialogShell {
    host: DialogHost::Detachable(DetachablePanel::Preferences),
    open: false,
    close_on_backdrop: false,
    close_on_escape: true,
};

/// Full-screen centered Preferences modal overlay mounted inside `editor_root_scene`
/// (automatically detached into its own native OS window on desktop via `MultiWindowManager`).
pub fn project_settings_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            padding: UiRect::all(px(18)),
        }
        ZIndex(165)
        ProjectSettingsBackdrop
        ~{PREFERENCES_DIALOG_SHELL}
        on(on_preferences_dialog_close_requested)
        BackgroundColor({Color::srgba(0.02, 0.025, 0.035, 0.72)})
        Pickable::default()
        Children [
            Node {
                width: px(920),
                max_width: percent(94),
                height: px(660),
                max_height: percent(90),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Stretch,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(8)),
                overflow: Overflow::clip(),
            }
            ProjectSettingsFrame
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.55))
            Pickable::default()
            Children [
                // Modal Header (hidden automatically when running inside native secondary OS window)
                Node {
                    width: percent(100),
                    height: px(42),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::horizontal(px(16)),
                    border: UiRect::bottom(px(1)),
                    border_radius: BorderRadius::top(px(7)),
                }
                ProjectSettingsHeader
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
                        @{icons::icon(Icon::SlidersHorizontal, 15.0, colors::GRAPH_NODE_SELECTED_BORDER)}
                        --
                        Text("Preferences")
                        LocalizedText("preferences.title")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(14.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                    ]
                    --
                    @PetalsToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    Tooltip("Close (Esc)")
                    on(on_settings_close_clicked)
                ]
                --
                // Main split: Left Sidebar (Editor / Project) + Right Content Column
                Node {
                    width: percent(100),
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Stretch,
                    overflow: Overflow::clip(),
                }
                Children [
                    // Left category sidebar
                    Node {
                        width: px(184),
                        height: percent(100),
                        flex_shrink: 0.0,
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::all(px(10)),
                        row_gap: px(4),
                        border: UiRect::right(px(1)),
                    }
                    PreferencesSidebar
                    BackgroundColor({colors::TOOLBAR_BG})
                    BorderColor::all(colors::PANEL_BORDER)
                    --
                    // Right content area (sub-tabs + scroll body + project footer)
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        height: percent(100),
                        min_height: px(0),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Stretch,
                        overflow: Overflow::clip(),
                    }
                    Children [
                        // Project sub-tabs bar (hidden when on Editor section)
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            align_items: AlignItems::Center,
                            padding: UiRect::axes(px(16), px(9)),
                            column_gap: px(6),
                            row_gap: px(6),
                            border: UiRect::bottom(px(1)),
                        }
                        BackgroundColor({colors::TOOLBAR_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        ProjectSettingsTabsBar
                        --
                        // Scrollable body
                        Node {
                            width: percent(100),
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            min_height: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(20)),
                            overflow: Overflow {
                                x: OverflowAxis::Clip,
                                y: OverflowAxis::Scroll,
                            },
                        }
                        ProjectSettingsScrollArea
                        ScrollArea
                        Pickable::default()
                        Children [
                            Node {
                                width: percent(100),
                                flex_shrink: 0.0,
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                                row_gap: px(14),
                            }
                            ProjectSettingsBody
                        ]
                        --
                        // Footer (shown on Project section: status/validation + Reload / Cancel / Save Settings)
                        Node {
                            width: percent(100),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::axes(px(16), px(10)),
                            column_gap: px(10),
                            border: UiRect::top(px(1)),
                        }
                        ProjectSettingsFooter
                        BackgroundColor({colors::PANEL_HEADER_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Node {
                                flex_grow: 1.0,
                                min_width: px(0),
                                overflow: Overflow::clip(),
                            }
                            Children [
                                Text("")
                                ProjectSettingsStatusText
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(12.0),
                                }
                                TextColor({colors::TEXT_MUTED})
                            ]
                            --
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(8),
                                flex_shrink: 0.0,
                            }
                            Children [
                                @PetalsButton {
                                    @caption: bsn! {
                                        Text("Reload")
                                        LocalizedText("preferences.reload")
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: size::COMPACT_FONT,
                                        }
                                        ~{PropagateOver::<TextFont>::default()}
                                        ThemedText
                                        Pickable::IGNORE
                                    },
                                    @variant: PetalsButtonVariant::Plain,
                                }
                                on(on_settings_reload_clicked)
                                --
                                @PetalsButton {
                                    @caption: bsn! {
                                        Text("Close")
                                        LocalizedText("preferences.close")
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: size::COMPACT_FONT,
                                        }
                                        ~{PropagateOver::<TextFont>::default()}
                                        ThemedText
                                        Pickable::IGNORE
                                    },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                on(on_settings_close_clicked)
                                --
                                @PetalsButton {
                                    @caption: bsn! {
                                        Text("Save Settings")
                                        LocalizedText("preferences.save_project_settings")
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: size::COMPACT_FONT,
                                        }
                                        ~{PropagateOver::<TextFont>::default()}
                                        ThemedText
                                        Pickable::IGNORE
                                    },
                                    @variant: PetalsButtonVariant::Primary,
                                }
                                on(on_settings_save_clicked)
                            ]
                        ]
                    ]
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn consume_open_project_settings_requests(
    view_mode: Res<AppViewMode>,
    mut project_requests: MessageReader<OpenProjectSettingsRequest>,
    mut pref_requests: MessageReader<OpenPreferencesRequest>,
    hub: Option<Res<HubState>>,
    lang: Option<Res<LanguageState>>,
    theme: Option<Res<ThemeManager>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut requested_section: Option<PreferencesSection> = None;
    for req in pref_requests.read() {
        requested_section = Some(req.section);
    }
    if project_requests.read().count() > 0 {
        requested_section = Some(PreferencesSection::Project);
    }

    if let Some(sec) = requested_section {
        let effective_sec = if *view_mode == AppViewMode::Workbench {
            sec
        } else {
            PreferencesSection::Editor
        };
        let section_changed = state.section != effective_sec;
        state.section = effective_sec;
        project.show_project_settings = true;
        if !state.open {
            state.open = true;
            if *view_mode == AppViewMode::Workbench {
                state.load_from_project(&project);
            }
            state.dirty = true;
            redraw.write(RequestRedraw);
        } else if section_changed {
            state.dirty = true;
            state.pending_scroll_top = true;
            redraw.write(RequestRedraw);
        }
    }

    if *view_mode != AppViewMode::Workbench && state.open && state.section == PreferencesSection::Project {
        state.section = PreferencesSection::Editor;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }

    if project.show_project_settings && !state.open {
        state.open = true;
        if *view_mode == AppViewMode::Workbench {
            state.load_from_project(&project);
        } else {
            state.section = PreferencesSection::Editor;
        }
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if !project.show_project_settings && state.open {
        state.open = false;
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if state.open {
        if project.settings_icon_revision != state.last_synced_icon_revision {
            state.last_synced_icon_revision = project.settings_icon_revision;
            if let Some(icon) = project.settings_icon.clone() {
                state.doc.icon = Some(icon);
                state.dirty = true;
                redraw.write(RequestRedraw);
            }
        }
        // Editor preference cards (`ui::preferences`) re-sync themselves from `HubState`, so a
        // hub revision only needs tracking here, not a full body rebuild.
        if let Some(hub) = hub.as_deref() {
            state.last_hub_revision = hub.revision;
        }
        if let Some(lang) = lang.as_deref()
            && lang.revision != state.last_lang_revision
        {
            state.last_lang_revision = lang.revision;
            state.dirty = true;
            redraw.write(RequestRedraw);
        }
        if let Some(theme) = theme.as_deref()
            && theme.revision != state.last_theme_revision
        {
            state.last_theme_revision = theme.revision;
            state.dirty = true;
            redraw.write(RequestRedraw);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_project_settings_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
    mut preview_requests: Option<ResMut<Messages<crate::ui::toolbar::PreviewLaunchRequest>>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
        return;
    }
    let modifier = keys.pressed(KeyCode::SuperLeft)
        || keys.pressed(KeyCode::SuperRight)
        || keys.pressed(KeyCode::ControlLeft)
        || keys.pressed(KeyCode::ControlRight);
    if modifier && keys.just_pressed(KeyCode::KeyS) {
        if save_settings_to_project(&mut state, &mut project) {
            if let Some(bs) = blend_space.as_mut() {
                bs.set_if_neq(state.doc.blend_space);
            }
            if let Some(rs) = rendering.as_mut() {
                rs.set_if_neq(state.doc.rendering);
            }
            if let Some(msgs) = preview_requests.as_deref_mut() {
                msgs.write(crate::ui::toolbar::PreviewLaunchRequest {
                    origin_project_root: project.root.clone(),
                    origin_project_epoch: project.session_id,
                    script_path: None,
                    target_line: None,
                    preserve_pause: true,
                });
            }
        }
        redraw.write(RequestRedraw);
    }
}

/// Mirrors `ProjectSettingsPanelState::open` into the backdrop's `DialogShell` before
/// `sync_dialog_shells` resolves its display for this frame.
pub(super) fn sync_preferences_dialog_shell(
    state: Res<ProjectSettingsPanelState>,
    mut shells: Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    for mut shell in &mut shells {
        if shell.open != state.open {
            shell.open = state.open;
        }
    }
}

pub(super) fn active_palette(theme: Option<&ThemeManager>) -> EditorPalette {
    theme
        .map(|t| t.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_project_settings_ui(
    view_mode: Res<AppViewMode>,
    project: Res<EditorProject>,
    theme: Option<Res<ThemeManager>>,
    mut state: ResMut<ProjectSettingsPanelState>,
    q_sidebar: Query<Entity, With<PreferencesSidebar>>,
    mut q_tabs: Query<
        (Entity, &mut Node),
        (
            With<ProjectSettingsTabsBar>,
            Without<ProjectSettingsFooter>,
        ),
    >,
    mut q_footer: Query<
        &mut Node,
        (
            With<ProjectSettingsFooter>,
            Without<ProjectSettingsTabsBar>,
        ),
    >,
    q_body: Query<Entity, With<ProjectSettingsBody>>,
    mut q_status: Query<(&mut Text, &mut TextColor), With<ProjectSettingsStatusText>>,
    mut q_scroll: Query<&mut ScrollPosition, With<ProjectSettingsScrollArea>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.dirty {
        return;
    }
    state.dirty = false;
    redraw.write(RequestRedraw);

    if !state.open {
        return;
    }

    let palette = active_palette(theme.as_deref());
    let in_workbench = *view_mode == AppViewMode::Workbench;
    let is_project_section = state.section == PreferencesSection::Project;

    // 1. Rebuild left sidebar (`Editor` / `Project`)
    if let Ok(sidebar_ent) = q_sidebar.single() {
        commands.entity(sidebar_ent).despawn_children();
        let sections: &[(PreferencesSection, Icon, String)] = if in_workbench {
            &[
                (
                    PreferencesSection::Editor,
                    Icon::SlidersHorizontal,
                    tr("preferences.editor_tab"),
                ),
                (
                    PreferencesSection::Project,
                    Icon::FolderCog,
                    tr("preferences.project_tab"),
                ),
            ]
        } else {
            &[(
                PreferencesSection::Editor,
                Icon::SlidersHorizontal,
                tr("preferences.editor_tab"),
            )]
        };
        for (sec, icon, label) in sections {
            let active = state.section == *sec;
            let bg = if active {
                palette.tab_active_bg
            } else {
                Color::NONE
            };
            let border = if active {
                palette.tab_active_border
            } else {
                Color::NONE
            };
            let fg = if active {
                palette.text_primary
            } else {
                palette.text_muted
            };
            let label = label.clone();
            let item = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        height: px(36),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        padding: UiRect::horizontal(px(12)),
                        column_gap: px(9),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(6)),
                    }
                    BackgroundColor({bg})
                    BorderColor::all(border)
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Children [
                        @{icons::icon(*icon, 15.0, fg)}
                        --
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({fg})
                        Pickable::IGNORE
                    ]
                })
                .insert(PreferencesSectionBtn(*sec))
                .observe(on_preferences_section_clicked)
                .id();
            commands.entity(sidebar_ent).add_child(item);
        }
    }

    // 2. Toggle Project sub-tabs bar & footer visibility
    if let Ok((tabs_entity, mut tabs_node)) = q_tabs.single_mut() {
        tabs_node.display = if is_project_section && in_workbench {
            Display::Flex
        } else {
            Display::None
        };
        commands.entity(tabs_entity).despawn_children();
        if is_project_section && in_workbench {
            spawn_choice_chips(
                &mut commands,
                tabs_entity,
                state.active_tab.id(),
                SettingsTab::ALL
                    .map(|tab| (tab.id().to_string(), tab.label()))
                    .to_vec(),
                select_settings_tab,
            );
        }
    }

    if let Ok(mut footer_node) = q_footer.single_mut() {
        footer_node.display = if is_project_section && in_workbench {
            Display::Flex
        } else {
            Display::None
        };
    }

    if is_project_section
        && let Ok((mut status_text, mut status_color)) = q_status.single_mut()
    {
        if let Some(msg) = &state.status_message {
            status_text.0 = msg.clone();
            status_color.0 = if state.status_is_error {
                colors::ERROR_RED
            } else {
                colors::PLAY_GREEN
            };
        } else {
            status_text.0 = format!("Editing {}", project.root.join("settings.hson").display());
            status_color.0 = palette.text_muted;
        }
    }

    // 3. Rebuild active section/tab body
    let Ok(body_entity) = q_body.single() else {
        return;
    };
    commands.entity(body_entity).despawn_children();

    match state.section {
        PreferencesSection::Editor => {
            let heading = tr("settings.title");
            let text_primary = palette.text_primary;
            let border_col = palette.hub_row_border;
            let header = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        max_width: px(720),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        padding: UiRect::bottom(px(8)),
                        border: UiRect::bottom(px(1)),
                    }
                    BorderColor::all(border_col)
                    Children [
                        Text({heading})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(18.0),
                        }
                        TextColor({text_primary})
                    ]
                })
                .id();
            commands.entity(body_entity).add_child(header);
            // The Hub Settings view mounts these very same cards, so theme, language and
            // editor toggles live in exactly one place (`ui::preferences`).
            commands.queue(move |world: &mut World| mount_editor_preferences(world, body_entity));
        }
        PreferencesSection::Project => {
            if !in_workbench {
                let msg = tr("preferences.no_project_open");
                let text_muted = palette.text_muted;
                let empty = commands
                    .spawn_scene(bsn! {
                        Text({msg})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(13.0),
                        }
                        TextColor({text_muted})
                    })
                    .id();
                commands.entity(body_entity).add_child(empty);
            } else {
                match state.active_tab {
                    SettingsTab::General => {
                        build_general_tab(
                            &mut commands,
                            body_entity,
                            &project,
                            &state,
                            &palette,
                        );
                    }
                    SettingsTab::Directories => {
                        build_directories_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                        );
                    }
                    SettingsTab::InputPrinter => {
                        build_input_printer_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                        );
                    }
                    SettingsTab::Localization => {
                        build_localization_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                        );
                    }
                    SettingsTab::Preferences => {
                        build_preferences_tab(
                            &mut commands,
                            body_entity,
                            &project,
                            &state,
                            &palette,
                        );
                    }
                }
            }
        }
    }

    if state.pending_scroll_top
        && let Ok(mut scroll) = q_scroll.single_mut()
    {
        scroll.y = 0.0;
        state.pending_scroll_top = false;
    }
}

// ---------------------------------------------------------------------------
// Reusable UI Widget Helpers
// ---------------------------------------------------------------------------

/// Mounts the shared editor preference cards (theme thumbnails, language, editor toggles).
pub(super) fn mount_editor_preferences(world: &mut World, body: Entity) {
    if world.get_entity(body).is_err() {
        return;
    }
    let palette = active_palette(world.get_resource::<ThemeManager>());
    if world.contains_resource::<ThemeManager>() {
        spawn_theme_picker(world, body);
    }
    if world.contains_resource::<LanguageState>() {
        spawn_language_picker(world, body);
    }
    if world.contains_resource::<HubState>() {
        spawn_editor_settings(world, body);
    }
    paint_widget_styles_in_subtree(world, body, &palette);
}

fn paint_widget_styles_in_subtree(world: &mut World, root: Entity, palette: &EditorPalette) {
    hiraku_petals::paint_widget_styles(world, root, &palette.to_petals_palette());
}

/// Spawns a shared `SectionCard` under `parent` and returns a column that is reparented into the
/// card body, so tab builders can keep composing rows with `Commands`.
pub(super) fn spawn_section_card(commands: &mut Commands, parent: Entity, title: &str) -> Entity {
    let body = commands
        .spawn(Node {
            width: percent(100),
            flex_direction: FlexDirection::Column,
            row_gap: px(9),
            ..default()
        })
        .id();
    let title = title.to_string();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() || world.get_entity(body).is_err() {
            return;
        }
        let card = spawn_widget_section_card(
            world,
            parent,
            SectionCardSpec {
                title,
                ..default()
            },
        );
        world.entity_mut(card.root).insert(Node {
            width: percent(100),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(14)),
            row_gap: px(9),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(7)),
            ..default()
        });
        world.entity_mut(body).insert(ChildOf(card.body));
    });
    body
}

pub(super) fn spawn_field_label(
    commands: &mut Commands,
    label: &str,
    width_px: f32,
    palette: &EditorPalette,
) -> Entity {
    let label_text = label.to_string();
    let fg = palette.text_muted;
    commands
        .spawn_scene(bsn! {
            Node {
                width: px(width_px),
                flex_shrink: 0.0,
                overflow: Overflow::clip(),
            }
            Children [
                Text({label_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                    font_size: FontSize::Px(12.0),
                }
                TextColor({fg})
            ]
        })
        .id()
}

pub(super) fn spawn_muted_note(commands: &mut Commands, text: &str, palette: &EditorPalette) -> Entity {
    let note_text = text.to_string();
    let fg = palette.text_muted;
    commands
        .spawn_scene(bsn! {
            Text({note_text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(11.5),
            }
            TextColor({fg})
        })
        .id()
}

/// Row container (label + chip slot) used for segmented choices inside a section card.
pub(super) fn spawn_choice_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    palette: &EditorPalette,
) -> Entity {
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: px(6),
            row_gap: px(6),
            ..default()
        })
        .id();
    let lbl = spawn_field_label(commands, label, 160.0, palette);
    commands.entity(row).add_child(lbl);
    commands.entity(parent).add_child(row);
    row
}

/// Applies a segment/quick-pick id to the draft settings document.
pub(super) type ChoiceHandler = fn(&mut ProjectSettingsPanelState, &str);

/// Mounts shared `SegmentedChips` under `parent`; selecting a chip runs `on_select` and rebuilds.
pub(super) fn spawn_choice_chips(
    commands: &mut Commands,
    parent: Entity,
    selected: &str,
    options: Vec<(String, String)>,
    on_select: ChoiceHandler,
) {
    let selected = selected.to_string();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let options: Vec<SegmentOption> = options
            .into_iter()
            .map(|(id, label)| SegmentOption {
                id,
                label,
                ..default()
            })
            .collect();
        let group = spawn_segmented_chips(world, parent, &selected, &options);
        world.entity_mut(group).observe(
            move |ev: On<SegmentSelected>, mut state: ResMut<ProjectSettingsPanelState>| {
                on_select(&mut state, &ev.selected_id);
                state.dirty = true;
            },
        );
    });
}

/// Mounts shared quick-pick chips (one-shot actions, no persistent selection).
pub(super) fn spawn_action_chips(
    commands: &mut Commands,
    parent: Entity,
    items: Vec<(String, String)>,
    on_pick: ChoiceHandler,
) {
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let items: Vec<QuickPickItem> = items
            .into_iter()
            .map(|(value, label)| QuickPickItem {
                value,
                label,
                badge: None,
            })
            .collect();
        let group = spawn_quick_pick_chips(world, parent, &items);
        world.entity_mut(group).observe(
            move |ev: On<QuickPickActivated>, mut state: ResMut<ProjectSettingsPanelState>| {
                on_pick(&mut state, &ev.value);
                state.dirty = true;
            },
        );
    });
}

fn mount_settings_text_field(world: &mut World, parent: Entity, initial: &str, key: SettingsFieldKey) {
    let input = spawn_text_field(world, parent, initial, "", true);
    world
        .entity_mut(input)
        .insert(SettingsFieldInput(key))
        .observe(on_settings_field_committed);
}

/// Shared `TextField` seeded at spawn via `EditableText::new` + `FieldSync`, so seeding and caret
/// moves never echo back into the draft document. Returns a flexible slot for row layouts.
pub(super) fn spawn_text_input(
    commands: &mut Commands,
    initial_value: &str,
    key: SettingsFieldKey,
    _palette: &EditorPalette,
) -> Entity {
    let slot = commands
        .spawn(Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(70),
            ..default()
        })
        .id();
    let initial = initial_value.to_string();
    commands.queue(move |world: &mut World| {
        if world.get_entity(slot).is_ok() {
            mount_settings_text_field(world, slot, &initial, key);
        }
    });
    slot
}

/// Shared `FormRow` (label + `TextField`).
pub(super) fn spawn_labeled_text_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    initial_value: &str,
    key: SettingsFieldKey,
    _palette: &EditorPalette,
) {
    let label = label.to_string();
    let initial = initial_value.to_string();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let row = spawn_form_row(
            world,
            parent,
            &label,
            FormRowLayout::Horizontal,
            None,
            false,
            &ValidationState::Valid,
        );
        mount_settings_text_field(world, row.control, &initial, key);
    });
}

/// Shared `FormRow` with an `Off | Enabled` segmented switch.
pub(super) fn spawn_bool_toggle_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    enabled: bool,
    toggle: SettingsBoolToggle,
    _palette: &EditorPalette,
) {
    let label = label.to_string();
    commands.queue(move |world: &mut World| {
        if world.get_entity(parent).is_err() {
            return;
        }
        let row = spawn_form_row(
            world,
            parent,
            &label,
            FormRowLayout::Horizontal,
            None,
            false,
            &ValidationState::Valid,
        );
        let options = [
            SegmentOption {
                id: "off".into(),
                label: "Off".into(),
                ..default()
            },
            SegmentOption {
                id: "on".into(),
                label: "Enabled".into(),
                ..default()
            },
        ];
        let group =
            spawn_segmented_chips(world, row.control, if enabled { "on" } else { "off" }, &options);
        world.entity_mut(group).insert(toggle).observe(
            move |ev: On<SegmentSelected>, mut state: ResMut<ProjectSettingsPanelState>| {
                if (ev.selected_id == "on") != enabled {
                    apply_bool_toggle(&mut state, toggle);
                    state.dirty = true;
                }
            },
        );
    });
}
