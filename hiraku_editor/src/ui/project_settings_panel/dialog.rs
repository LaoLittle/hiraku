use super::observers::{
    on_bool_toggle_clicked, on_preferences_section_clicked, on_settings_close_clicked,
    on_settings_field_changed, on_settings_reload_clicked, on_settings_save_clicked,
    on_settings_tab_clicked,
};
use super::persistence::save_settings_to_project;
use super::state::{
    InitialSettingsFieldValue, PreferencesSectionBtn, PreferencesSidebar, ProjectSettingsBody,
    ProjectSettingsFooter, ProjectSettingsScrollArea, ProjectSettingsStatusText,
    ProjectSettingsTabsBar, SettingsBoolToggle, SettingsFieldInput, SettingsFieldKey, SettingsTab,
    SettingsTabBtn,
};
use super::tabs_general_dirs::{build_directories_tab, build_general_tab, build_preferences_tab};
use super::tabs_input_i18n::{build_input_printer_tab, build_localization_tab};
use super::*;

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
                    @FeathersToolButton {
                        @caption: bsn! { @{icons::button_icon(Icon::X, 14.0)} },
                        @variant: ButtonVariant::Plain,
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
                        ScrollPosition::default()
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
                                @FeathersButton {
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
                                    @variant: ButtonVariant::Plain,
                                }
                                on(on_settings_reload_clicked)
                                --
                                @FeathersButton {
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
                                    @variant: ButtonVariant::Normal,
                                }
                                on(on_settings_close_clicked)
                                --
                                @FeathersButton {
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
                                    @variant: ButtonVariant::Primary,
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
        if let Some(hub) = hub.as_deref()
            && hub.revision != state.last_hub_revision
        {
            state.last_hub_revision = hub.revision;
            if state.section == PreferencesSection::Editor {
                state.dirty = true;
                redraw.write(RequestRedraw);
            }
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

pub(super) fn handle_project_settings_keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.open = false;
        project.show_project_settings = false;
        state.dirty = true;
        redraw.write(RequestRedraw);
        return;
    }
    let modifier = keys.pressed(KeyCode::SuperLeft)
        || keys.pressed(KeyCode::SuperRight)
        || keys.pressed(KeyCode::ControlLeft)
        || keys.pressed(KeyCode::ControlRight);
    if modifier && keys.just_pressed(KeyCode::KeyS) {
        save_settings_to_project(&mut state, &mut project);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn handle_project_settings_scroll(
    state: Res<ProjectSettingsPanelState>,
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<ProjectSettingsScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<ProjectSettingsBody>, Without<ProjectSettingsScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open {
        return;
    }
    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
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
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_entity || parents.iter_ancestors(ent).any(|anc| anc == scroll_entity)
        })
    });
    if hovered {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 40.0).max(1.0);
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

pub(super) fn seed_project_settings_inputs(
    mut state: ResMut<ProjectSettingsPanelState>,
    mut q_inputs: Query<(Entity, &InitialSettingsFieldValue, &mut EditableText)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.open || !state.pending_seed {
        return;
    }
    let mut seeded_any = false;
    for (ent, init, mut editable) in &mut q_inputs {
        editable.queue_edit(TextEdit::SelectAll);
        editable.queue_edit(TextEdit::Insert(init.0.clone().into()));
        editable.queue_edit(TextEdit::LineStart(false));
        commands.entity(ent).remove::<InitialSettingsFieldValue>();
        seeded_any = true;
    }
    if seeded_any {
        state.pending_seed = false;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn active_palette(theme: Option<&ThemeManager>) -> EditorPalette {
    theme
        .map(|t| t.active.clone())
        .unwrap_or_else(EditorPalette::dark)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_project_settings_ui(
    multi: Option<Res<MultiWindowManager>>,
    headless: Option<Res<crate::automation::HeadlessRenderTarget>>,
    view_mode: Res<AppViewMode>,
    project: Res<EditorProject>,
    hub: Option<Res<HubState>>,
    theme: Option<Res<ThemeManager>>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut q_backdrop: Query<
        &mut Node,
        (
            With<ProjectSettingsBackdrop>,
            Without<ProjectSettingsTabsBar>,
            Without<ProjectSettingsFooter>,
        ),
    >,
    q_sidebar: Query<Entity, With<PreferencesSidebar>>,
    mut q_tabs: Query<
        (Entity, &mut Node),
        (
            With<ProjectSettingsTabsBar>,
            Without<ProjectSettingsBackdrop>,
            Without<ProjectSettingsFooter>,
        ),
    >,
    mut q_footer: Query<
        &mut Node,
        (
            With<ProjectSettingsFooter>,
            Without<ProjectSettingsBackdrop>,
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

    if let Ok(mut node) = q_backdrop.single_mut() {
        node.display = dialog_backdrop_display(
            state.open,
            DetachablePanel::Preferences,
            multi.as_deref(),
            headless.is_some(),
        );
    }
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
            for tab in SettingsTab::ALL {
                let active = state.active_tab == tab;
                let bg = if active {
                    palette.tab_active_bg
                } else {
                    palette.tab_inactive_bg
                };
                let border = if active {
                    palette.tab_active_border
                } else {
                    palette.panel_border
                };
                let fg = if active {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                let tab_label = tab.label();
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(12), px(5)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BackgroundColor({bg})
                        BorderColor::all(border)
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Children [
                            Text({tab_label})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(12.0),
                            }
                            TextColor({fg})
                            Pickable::IGNORE
                        ]
                    })
                    .insert(SettingsTabBtn(tab))
                    .observe(on_settings_tab_clicked)
                    .id();
                commands.entity(tabs_entity).add_child(chip);
            }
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
    let mut spawned_inputs = false;

    match state.section {
        PreferencesSection::Editor => {
            if let Some(hub) = hub.as_deref() {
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
                spawn_editor_settings_cards(&mut commands, body_entity, &hub.config, &palette);
            }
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
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::Directories => {
                        build_directories_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::InputPrinter => {
                        build_input_printer_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::Localization => {
                        build_localization_tab(
                            &mut commands,
                            body_entity,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                    SettingsTab::Preferences => {
                        build_preferences_tab(
                            &mut commands,
                            body_entity,
                            &project,
                            &state,
                            &palette,
                            &mut spawned_inputs,
                        );
                    }
                }
            }
        }
    }

    state.pending_seed = spawned_inputs;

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

pub(super) fn spawn_section_card(commands: &mut Commands, title: &str, palette: &EditorPalette) -> Entity {
    let title_text = title.to_string();
    let bg = palette.toolbar_bg;
    let border = palette.panel_border;
    let fg = palette.text_primary;
    commands
        .spawn_scene(bsn! {
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(14)),
                row_gap: px(9),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(7)),
            }
            BackgroundColor({bg})
            BorderColor::all(border)
            Children [
                Text({title_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(13.5),
                }
                TextColor({fg})
            ]
        })
        .id()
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

pub(super) fn spawn_text_input(
    commands: &mut Commands,
    initial_value: &str,
    key: SettingsFieldKey,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) -> Entity {
    *spawned_inputs = true;
    let border = palette.panel_border;
    let container = commands
        .spawn_scene(bsn! {
            @FeathersTextInputContainer
            Node {
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(70),
                min_height: px(28),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(5)),
            }
            BorderColor::all(border)
        })
        .id();
    let input = commands
        .spawn_scene(bsn! {
            @FeathersTextInput
            InheritableFont {
                font: fonts::MONO,
                font_size: FontSize::Px(12.0),
            }
            on(on_settings_field_changed)
        })
        .insert((
            SettingsFieldInput(key),
            InitialSettingsFieldValue(initial_value.to_string()),
        ))
        .id();
    commands.entity(container).add_child(input);
    container
}

pub(super) fn spawn_labeled_text_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    initial_value: &str,
    key: SettingsFieldKey,
    palette: &EditorPalette,
    spawned_inputs: &mut bool,
) {
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(8),
            ..default()
        })
        .id();
    let lbl = spawn_field_label(commands, label, 195.0, palette);
    let inp = spawn_text_input(commands, initial_value, key, palette, spawned_inputs);
    commands.entity(row).add_children(&[lbl, inp]);
    commands.entity(parent).add_child(row);
}

pub(super) fn spawn_bool_toggle_row(
    commands: &mut Commands,
    parent: Entity,
    label: &str,
    enabled: bool,
    toggle: SettingsBoolToggle,
    palette: &EditorPalette,
) {
    let label_text = label.to_string();
    let state_text = if enabled { "Enabled" } else { "Off" };
    let text_primary = palette.text_primary;
    let text_muted = palette.text_muted;
    let pill_bg = if enabled {
        palette.tab_active_bg
    } else {
        palette.graph_port_bg
    };
    let pill_border = if enabled {
        palette.tab_active_border
    } else {
        palette.panel_border
    };
    let pill_fg = if enabled { text_primary } else { text_muted };
    let row = commands
        .spawn(Node {
            width: percent(100),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(8),
            ..default()
        })
        .id();
    let lbl = commands
        .spawn_scene(bsn! {
            Text({label_text})
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(12.0),
            }
            TextColor({text_primary})
        })
        .id();
    let pill = commands
        .spawn_scene(bsn! {
            Node {
                min_width: px(72),
                padding: UiRect::axes(px(10), px(4)),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor({pill_bg})
            BorderColor::all(pill_border)
            EntityCursor::System(SystemCursorIcon::Pointer)
            Children [
                Text({state_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(11.5),
                }
                TextColor({pill_fg})
                Pickable::IGNORE
            ]
        })
        .insert(toggle)
        .observe(on_bool_toggle_clicked)
        .id();
    commands.entity(row).add_children(&[lbl, pill]);
    commands.entity(parent).add_child(row);
}
