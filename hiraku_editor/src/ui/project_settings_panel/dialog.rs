use super::observers::{
    on_browse_icon_clicked, on_preferences_dialog_close_requested, on_preferences_section_clicked,
    on_settings_close_clicked, on_settings_reload_clicked, on_settings_save_clicked,
    on_settings_tab_selected, on_universal_settings_property_edited, sync_live_host_resources,
};
use super::persistence::save_settings_to_project;
use super::state::{
    PreferencesSectionBtn, PreferencesSidebar, ProjectSettingsActionToolbar, ProjectSettingsBody,
    ProjectSettingsFooter, ProjectSettingsInspectorRoot, ProjectSettingsScrollArea,
    ProjectSettingsStatusText, ProjectSettingsTabChipsGroup, ProjectSettingsTabsBar, SettingsTab,
};
use super::tabs_general_dirs::{
    SETTINGS_DOC_PATH, build_active_tab_inspector_spec, sync_project_settings_catalog_if_needed,
};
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
                        // Footer (shown on Project section: status/validation + Reload / Close / Save Settings)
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
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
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
                if let Some(se) = script_editor.as_deref_mut() {
                    se.flush_pending_edits(&mut project);
                }
                state.load_from_project(&project);
            }
            state.dirty = true;
            redraw.write(RequestRedraw);
        } else if section_changed {
            if effective_sec == PreferencesSection::Project {
                if let Some(se) = script_editor.as_deref_mut() {
                    se.flush_pending_edits(&mut project);
                }
                let _ = state.sync_from_project_working_copy(&project);
                state.needs_inspector_reconcile = true;
            }
            state.dirty = true;
            state.pending_scroll_top = true;
            redraw.write(RequestRedraw);
        }
    }

    if *view_mode != AppViewMode::Workbench
        && state.open
        && state.section == PreferencesSection::Project
    {
        state.section = PreferencesSection::Editor;
        state.dirty = true;
        redraw.write(RequestRedraw);
    }

    if project.show_project_settings && !state.open {
        state.open = true;
        if *view_mode == AppViewMode::Workbench {
            if let Some(se) = script_editor.as_deref_mut() {
                se.flush_pending_edits(&mut project);
            }
            state.load_from_project(&project);
        } else {
            state.section = PreferencesSection::Editor;
        }
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if !project.show_project_settings && state.open {
        state.active_scrub_owner = None;
        let _ = state.session.cancel_scrub(&mut project);
        state.open = false;
        state.dirty = true;
        redraw.write(RequestRedraw);
    } else if state.open {
        // Synchronize inspector state when `settings_icon_revision` advances (e.g. after live icon
        // import commits through `commit_imported_project_icon` or after Undo/Redo).
        if project.settings_icon_revision != state.last_synced_icon_revision {
            state.last_synced_icon_revision = project.settings_icon_revision;
            let _ = state.sync_from_project_working_copy(&project);
            state.needs_inspector_reconcile = true;
            redraw.write(RequestRedraw);
        }

        // Watch for external edits / Undo / Redo on `settings.hson` so Project Settings stays 100%
        // synchronized with `EditorProject` and `ScriptEditorState` without clobbering (Astra §7.7).
        if *view_mode == AppViewMode::Workbench
            && state.section == PreferencesSection::Project
            && state.sync_from_project_working_copy(&project)
        {
            sync_live_host_resources(&project, &mut blend_space, &mut rendering);
            state.needs_inspector_reconcile = true;
            redraw.write(RequestRedraw);
        }

        if let Some(hub) = hub.as_deref() {
            state.last_hub_revision = hub.revision;
        }
        if let Some(lang) = lang.as_deref()
            && lang.revision != state.last_lang_revision
        {
            state.last_lang_revision = lang.revision;
            state.refresh_schema_labels();
            state.dirty = true;
            redraw.write(RequestRedraw);
        }
        if let Some(theme) = theme.as_deref()
            && theme.revision != state.last_theme_revision
        {
            state.last_theme_revision = theme.revision;
            state.dirty = true;
            state.needs_inspector_reconcile = true;
            redraw.write(RequestRedraw);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_project_settings_keyboard(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    focus: Option<Res<InputFocus>>,
    editable: Query<(), With<EditableText>>,
    code_surface: Query<(), With<CodeEditorSurface>>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
    mut preview_requests: Option<ResMut<Messages<crate::ui::toolbar::PreviewLaunchRequest>>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !state.open || state.section != PreferencesSection::Project {
        return;
    }
    let modifier = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    if modifier && keys.just_pressed(KeyCode::KeyS) {
        keys.clear_just_pressed(KeyCode::KeyS);
        if save_settings_to_project(&mut state, &mut project, script_editor.as_deref_mut()) {
            sync_live_host_resources(&project, &mut blend_space, &mut rendering);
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
        return;
    }

    let in_text_editor = focus
        .as_deref()
        .and_then(InputFocus::get)
        .is_some_and(|e| editable.contains(e) || code_surface.contains(e));

    if !in_text_editor && modifier && keys.just_pressed(KeyCode::KeyZ) {
        keys.clear_just_pressed(KeyCode::KeyZ);
        if let Some(se) = script_editor.as_deref_mut() {
            se.flush_pending_edits(&mut project);
        }
        let target = if shift {
            project.redo_active_with_target()
        } else {
            project.undo_active_with_target()
        };
        if let Some(target) = target {
            if let Some(se) = script_editor.as_deref_mut() {
                se.sync_undo_target_from_project(&project, &target);
            }
            let _ = state.sync_from_project_working_copy(&project);
            sync_live_host_resources(&project, &mut blend_space, &mut rendering);
            state.status_message = Some(if shift {
                "Redid settings.hson edit".to_string()
            } else {
                "Undid settings.hson edit".to_string()
            });
            state.status_is_error = false;
            state.needs_inspector_reconcile = true;
            redraw.write(RequestRedraw);
        }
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
            Without<ProjectSettingsActionToolbar>,
        ),
    >,
    q_tab_chips: Query<Entity, With<ProjectSettingsTabChipsGroup>>,
    mut q_footer: Query<
        &mut Node,
        (
            With<ProjectSettingsFooter>,
            Without<ProjectSettingsTabsBar>,
            Without<ProjectSettingsActionToolbar>,
        ),
    >,
    q_body: Query<Entity, With<ProjectSettingsBody>>,
    mut q_action_bar: Query<
        &mut Node,
        (
            With<ProjectSettingsActionToolbar>,
            Without<ProjectSettingsTabsBar>,
            Without<ProjectSettingsFooter>,
        ),
    >,
    q_inspector_root: Query<Entity, With<ProjectSettingsInspectorRoot>>,
    mut q_status: Query<(&mut Text, &mut TextColor), With<ProjectSettingsStatusText>>,
    mut q_scroll: Query<&mut ScrollPosition, With<ProjectSettingsScrollArea>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !state.dirty && !state.needs_inspector_reconcile {
        return;
    }
    let shell_dirty = state.dirty;
    let inspector_dirty = state.needs_inspector_reconcile;
    state.dirty = false;
    state.needs_inspector_reconcile = false;
    redraw.write(RequestRedraw);

    if !state.open {
        return;
    }

    let palette = active_palette(theme.as_deref());
    let in_workbench = *view_mode == AppViewMode::Workbench;
    let is_project_section = state.section == PreferencesSection::Project;

    // 1. Rebuild left sidebar (`Editor` / `Project`) only when shell state changed.
    if shell_dirty && let Ok(sidebar_ent) = q_sidebar.single() {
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

    // 2. Toggle Project sub-tabs bar & footer visibility (updating tab chip selection in-place!).
    if let Ok((tabs_entity, mut tabs_node)) = q_tabs.single_mut() {
        tabs_node.display = if is_project_section && in_workbench {
            Display::Flex
        } else {
            Display::None
        };
        let active_tab_id = state.active_tab.id().to_string();
        if shell_dirty || q_tab_chips.is_empty() {
            commands.entity(tabs_entity).despawn_children();
            if is_project_section && in_workbench {
                let options: Vec<SegmentOption> = SettingsTab::ALL
                    .map(|tab| SegmentOption {
                        id: tab.id().to_string(),
                        label: tab.label(),
                        ..default()
                    })
                    .to_vec();
                commands.queue(move |world: &mut World| {
                    if world.get_entity(tabs_entity).is_err() {
                        return;
                    }
                    let group =
                        spawn_segmented_chips(world, tabs_entity, &active_tab_id, &options);
                    world
                        .entity_mut(group)
                        .insert(ProjectSettingsTabChipsGroup)
                        .observe(on_settings_tab_selected);
                });
            }
        } else if is_project_section
            && in_workbench
            && let Ok(chips_group) = q_tab_chips.single()
        {
            commands.queue(move |world: &mut World| {
                if world.get_entity(chips_group).is_ok() {
                    set_segment_selection(world, chips_group, &active_tab_id);
                }
            });
        }
    }

    if let Ok(mut footer_node) = q_footer.single_mut() {
        footer_node.display = if is_project_section && in_workbench {
            Display::Flex
        } else {
            Display::None
        };
    }

    if is_project_section && let Ok((mut status_text, mut status_color)) = q_status.single_mut() {
        if let Some(msg) = &state.status_message {
            status_text.0 = msg.clone();
            status_color.0 = if state.status_is_error {
                colors::ERROR_RED
            } else {
                colors::PLAY_GREEN
            };
        } else {
            let dirty_suffix = if project
                .hson_document(SETTINGS_DOC_PATH)
                .is_some_and(|d| d.dirty)
            {
                " (modified in memory)"
            } else {
                ""
            };
            status_text.0 = format!(
                "Editing {}{dirty_suffix}",
                project.root.join(SETTINGS_DOC_PATH).display()
            );
            status_color.0 = palette.text_muted;
        }
    }

    // 3. Reconcile active section/tab body (preserving `ProjectSettingsInspectorRoot` across edits!).
    let Ok(body_entity) = q_body.single() else {
        return;
    };

    match state.section {
        PreferencesSection::Editor => {
            if shell_dirty || state.mounted_body_section != Some(PreferencesSection::Editor) {
                state.mounted_body_section = Some(PreferencesSection::Editor);
                commands.entity(body_entity).despawn_children();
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
                commands
                    .queue(move |world: &mut World| mount_editor_preferences(world, body_entity));
            }
        }
        PreferencesSection::Project => {
            if !in_workbench {
                state.mounted_body_section = None;
                commands.entity(body_entity).despawn_children();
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
                let show_icon_import = state.active_tab == SettingsTab::General;
                let existing_inspector = (state.mounted_body_section
                    == Some(PreferencesSection::Project))
                .then(|| q_inspector_root.single().ok())
                .flatten();

                let inspector_root = if let Some(existing) = existing_inspector {
                    if let Ok(mut bar_node) = q_action_bar.single_mut() {
                        bar_node.display = if show_icon_import {
                            Display::Flex
                        } else {
                            Display::None
                        };
                    }
                    existing
                } else {
                    state.mounted_body_section = Some(PreferencesSection::Project);
                    commands.entity(body_entity).despawn_children();

                    let action_bar_display = if show_icon_import {
                        Display::Flex
                    } else {
                        Display::None
                    };
                    let action_bar = commands
                        .spawn_scene(bsn! {
                            Node {
                                width: percent(100),
                                display: {action_bar_display},
                                flex_direction: FlexDirection::Row,
                                justify_content: JustifyContent::FlexEnd,
                                align_items: AlignItems::Center,
                                column_gap: px(8),
                            }
                            ProjectSettingsActionToolbar
                            Children [
                                @PetalsButton {
                                    @caption: bsn! { @petals_caption("Import Icon...") },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                on(on_browse_icon_clicked)
                            ]
                        })
                        .id();

                    let insp = commands
                        .spawn((
                            Node {
                                width: percent(100),
                                flex_direction: FlexDirection::Column,
                                row_gap: px(12),
                                ..default()
                            },
                            ProjectSettingsInspectorRoot,
                        ))
                        .observe(on_universal_settings_property_edited)
                        .id();

                    commands
                        .entity(body_entity)
                        .add_children(&[action_bar, insp]);
                    insp
                };

                if shell_dirty || inspector_dirty || existing_inspector.is_none() {
                    commands.queue(move |world: &mut World| {
                        reconcile_project_settings_inspector_in_world(world, inspector_root);
                    });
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
    hiraku_petals::paint_widget_styles(world, body, &palette.to_petals_palette());
}

/// Incrementally reconciles the active Project Settings tab onto `inspector_root` via
/// [`mount_or_reconcile_struct_inspector`] (preserving focused inputs, IME state, active
/// `PetalsScalarInput` drag scrubs, open `Dropdown` overlays, and collapsible sections).
pub(super) fn reconcile_project_settings_inspector_in_world(
    world: &mut World,
    inspector_root: Entity,
) {
    if world.get_entity(inspector_root).is_err() {
        return;
    }
    let petals_palette = active_palette(world.get_resource::<ThemeManager>()).to_petals_palette();
    world.insert_resource(petals_palette);
    sync_project_settings_catalog_if_needed(world);

    let spec = world.resource_scope(
        |world, mut state: Mut<ProjectSettingsPanelState>| -> Option<
            crate::ui::universal_inspector::StructInspectorSpec,
        > {
            let project = world.get_resource::<EditorProject>()?;
            Some(build_active_tab_inspector_spec(project, &mut state))
        },
    );
    if let Some(spec) = spec {
        mount_or_reconcile_struct_inspector(world, inspector_root, spec);
    }
}
