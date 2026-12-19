use super::*;
use super::new_project_modal::create_new_project_from_hub;
use super::state::{HubProjectsScrollArea, HubProjectsListContainer};

pub(super) fn handle_hub_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    for res in results.read() {
        let Some(dir) = res.paths.first().cloned() else {
            continue;
        };
        match res.purpose {
            FileDialogPurpose::HubImportProject => {
                let Some(structure) = ProjectStructure::detect(&dir) else {
                    hub.set_error(format!(
                        "Selected folder is not a Hiraku Editor project (missing project.hson or project/settings.hson): {}",
                        dir.display()
                    ));
                    continue;
                };
                let root = structure.display_root().to_path_buf();
                hub.config.register_project(&root);
                let _ = hub.config.save();
                hub.status_message = None;
                hub.bump();
                open_writer.write(OpenProjectRequest {
                    dir: root,
                    initial_script: None,
                });
            }
            FileDialogPurpose::HubNewProjectParent => {
                hub.new_location = dir;
                hub.pending_location_seed = true;
                hub.status_message = None;
                hub.bump();
            }
            FileDialogPurpose::HubDefaultProjectsDir => {
                hub.config.default_projects_dir = dir;
                let _ = hub.config.save();
                hub.bump();
            }
            _ => {}
        }
    }
}

// === Systems ===

pub(super) fn handle_open_project_requests(
    mut requests: MessageReader<OpenProjectRequest>,
    mut view_mode: ResMut<AppViewMode>,
    mut project: ResMut<EditorProject>,
    mut layout: ResMut<EditorLayoutState>,
    mut hub: ResMut<HubState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut control: MessageWriter<RuntimeControl>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(req) = requests.read().last().cloned() else {
        return;
    };
    let coming_from_hub = *view_mode == AppViewMode::Hub;

    if *view_mode == AppViewMode::Workbench {
        project.flush_metadata_and_session(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
    }

    let Some(structure) = ProjectStructure::detect(&req.dir) else {
        let msg = format!(
            "Selected folder is not a Hiraku Editor project (missing project.hson or project/settings.hson): {}",
            req.dir.display()
        );
        if *view_mode == AppViewMode::Hub {
            hub.set_error(msg);
        } else {
            project.log_warn(msg);
            project.bump();
        }
        return;
    };

    let prev_rev = project.revision.wrapping_add(1);
    let prev_content_rev = project.content_revision.wrapping_add(1);
    let prev_assets_rev = project.assets_revision.wrapping_add(1);
    let prev_graph_rev = project.graph_revision.wrapping_add(1);
    let mut loaded = EditorProject::load_directory(structure.display_root());
    // Apply Hub default editor toggles for brand-new projects without a workspace session yet.
    if !loaded.structure.workspace_session_path().is_file() {
        loaded.show_line_numbers = hub.config.show_line_numbers;
        loaded.show_call_wires = hub.config.show_call_wires;
        loaded.expand_all_if_blocks = hub.config.expand_all_if_blocks;
    }
    if let Some(script) = req.initial_script.as_deref() {
        loaded.open_script(script);
    }
    loaded.revision = prev_rev;
    loaded.content_revision = prev_content_rev;
    loaded.assets_revision = prev_assets_rev;
    loaded.graph_revision = prev_graph_rev;

    layout.left_width = loaded.initial_session.left_width;
    layout.right_width = loaded.initial_session.right_width;
    layout.viewport_ratio = loaded.initial_session.viewport_ratio;
    layout.viewport_maximized = false;

    let runtime_assets_dir = loaded.root.clone();
    let workspace_root = loaded.workspace_root.clone();

    *project = loaded;
    project.bump_graph();

    hub.config.register_project(&workspace_root);
    let _ = hub.config.save();
    hub.status_message = None;
    hub.new_modal_open = false;
    hub.bump();

    playback.paused = false;
    *view_mode = AppViewMode::Workbench;
    if coming_from_hub && let Ok(mut window) = windows.single_mut() {
        let (w, h) = crate::WORKBENCH_WINDOW_SIZE;
        window.resolution.set(w as f32, h as f32);
    }
    let runtime_storage_dir = project.structure.temp_dir.clone();
    control.write(RuntimeControl::SwitchProjectWithStorage {
        root: runtime_assets_dir,
        storage_root: Some(runtime_storage_dir),
    });
    redraw.write(RequestRedraw);
}

pub(super) fn handle_return_to_hub_requests(
    mut requests: MessageReader<ReturnToHubRequest>,
    mut view_mode: ResMut<AppViewMode>,
    mut project: ResMut<EditorProject>,
    layout: Res<EditorLayoutState>,
    mut hub: ResMut<HubState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut control: MessageWriter<RuntimeControl>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if requests.read().count() == 0 {
        return;
    }
    let was_workbench = *view_mode == AppViewMode::Workbench;
    if was_workbench {
        project.flush_metadata_and_session(
            layout.left_width,
            layout.right_width,
            layout.viewport_ratio,
        );
        project.set_log_window_open(false);
        hub.config.register_project(&project.workspace_root);
        let _ = hub.config.save();

        // Tear down the active project runtime (audio/stage/scripts) and park on silent standby.
        let standby = ensure_silent_standby_project();
        let standby_assets = standby.join("project");
        let prev_rev = project.revision.wrapping_add(1);
        let prev_content_rev = project.content_revision.wrapping_add(1);
        let prev_assets_rev = project.assets_revision.wrapping_add(1);
        let prev_graph_rev = project.graph_revision.wrapping_add(1);
        let mut idle = EditorProject::load_directory(&standby);
        idle.revision = prev_rev;
        idle.content_revision = prev_content_rev;
        idle.assets_revision = prev_assets_rev;
        idle.graph_revision = prev_graph_rev;
        let standby_storage = idle.structure.temp_dir.clone();
        *project = idle;
        control.write(RuntimeControl::SwitchProjectWithStorage {
            root: standby_assets,
            storage_root: Some(standby_storage),
        });
    }
    playback.paused = true;
    *view_mode = AppViewMode::Hub;
    hub.tab = HubTab::Projects;
    hub.status_message = None;
    hub.bump();
    if was_workbench && let Ok(mut window) = windows.single_mut() {
        let (w, h) = crate::HUB_WINDOW_SIZE;
        window.resolution.set(w as f32, h as f32);
    }
    redraw.write(RequestRedraw);
}

pub(super) fn handle_hub_scroll_and_keys(
    view_mode: Res<AppViewMode>,
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    file_dialog: Res<FileDialogState>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
    mut q_scroll: Query<(Entity, &mut ScrollPosition, &ComputedNode), With<HubProjectsScrollArea>>,
    q_list: Query<&ComputedNode, With<HubProjectsListContainer>>,
) {
    if *view_mode != AppViewMode::Hub || file_dialog.open {
        wheel.clear();
        return;
    }
    if hub.new_modal_open {
        if keys.just_pressed(KeyCode::Escape) {
            hub.new_modal_open = false;
            hub.status_message = None;
            hub.bump();
            return;
        }
        if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
            create_new_project_from_hub(&mut hub, &mut open_writer);
            return;
        }
    }

    let mut dy = 0.0f32;
    for ev in wheel.read() {
        dy += match ev.unit {
            MouseScrollUnit::Line => ev.y * 36.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if dy.abs() < f32::EPSILON {
        return;
    }
    let Ok((scroll_ent, mut scroll_pos, scroll_comp)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&ent| {
            ent == scroll_ent || parents.iter_ancestors(ent).any(|a| a == scroll_ent)
        })
    });
    if !hovered {
        return;
    }
    let vp_h = scroll_comp.size().y * scroll_comp.inverse_scale_factor();
    let content_h = q_list
        .single()
        .map(|c| c.size().y * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll = (content_h - vp_h).max(0.0);
    scroll_pos.y = (scroll_pos.y - dy).clamp(0.0, max_scroll);
}
