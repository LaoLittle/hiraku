use super::*;
use super::new_project_modal::create_new_project_from_hub;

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

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct ProjectSwitchCleanupParams<'w> {
    script_editor: Option<ResMut<'w, crate::ui::script_editor::ScriptEditorState>>,
    preview_requests: Option<ResMut<'w, Messages<crate::ui::toolbar::PreviewLaunchRequest>>>,
    gizmo: Option<ResMut<'w, crate::ui::viewport_gizmo::ViewportGizmoState>>,
    freeze: Option<ResMut<'w, crate::ui::viewport::ViewportSeekFreezeState>>,
    status: Option<ResMut<'w, hiraku_engine::runtime_control::RuntimeControlStatus>>,
    stage_inspect: Option<ResMut<'w, hiraku_engine::StageInspectSnapshot>>,
    images: Option<ResMut<'w, Assets<Image>>>,
    leave_guard: Option<ResMut<'w, crate::layout::UnsavedLeaveGuard>>,
}

/// Defense-in-depth (P0-C): while the Workbench holds unsaved `.hks` / `.hson` edits, ANY direct
/// project replacement is diverted into the Save / Discard / Cancel prompt (retaining the requested
/// destination) instead of silently replacing `EditorProject`. Returns `true` when diverted.
fn divert_unsaved_workbench_leave(
    view_mode: AppViewMode,
    project: &mut EditorProject,
    cleanup: &mut ProjectSwitchCleanupParams<'_>,
    destination: crate::layout::PendingLeaveDestination,
) -> bool {
    if view_mode != AppViewMode::Workbench {
        return false;
    }
    let Some(guard) = cleanup.leave_guard.as_deref_mut() else {
        return false;
    };
    if !crate::layout::flush_and_detect_unsaved_changes(project, cleanup.script_editor.as_deref_mut())
    {
        return false;
    }
    guard.open_for(destination);
    project.log_warn(
        "Unsaved changes must be saved or discarded before leaving the current project",
    );
    project.bump();
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_open_project_requests(
    mut requests: MessageReader<OpenProjectRequest>,
    mut view_mode: ResMut<AppViewMode>,
    mut project: ResMut<EditorProject>,
    mut layout: ResMut<EditorLayoutState>,
    mut hub: ResMut<HubState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut cleanup: ProjectSwitchCleanupParams,
    mut control: MessageWriter<RuntimeControl>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    let Some(req) = requests.read().last().cloned() else {
        return;
    };
    if divert_unsaved_workbench_leave(
        *view_mode,
        &mut project,
        &mut cleanup,
        crate::layout::PendingLeaveDestination::OpenProject(req.clone()),
    ) {
        redraw.write(RequestRedraw);
        return;
    }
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
    if let Some(se) = cleanup.script_editor.as_deref_mut() {
        se.rebind_to_project(&project);
    }
    if let Some(q) = cleanup.preview_requests.as_deref_mut() {
        q.clear();
    }

    hub.config.register_project(&workspace_root);
    let _ = hub.config.save();
    hub.status_message = None;
    hub.new_modal_open = false;
    hub.bump();

    // Start newly opened projects in Pre-Play / Paused Edit mode so the initial frame renders
    // silently for immediate Viewport Gizmo editing before the user clicks Play.
    playback.paused = true;
    if let Some(g) = cleanup.gizmo.as_deref_mut() {
        g.reset_for_project_switch(project.root.clone(), project.content_revision, true);
    }
    if let (Some(f), Some(imgs)) = (cleanup.freeze.as_deref_mut(), cleanup.images.as_deref_mut()) {
        f.clear(&mut commands, imgs);
    }
    if let Some(st) = cleanup.status.as_deref_mut() {
        st.current_script = None;
        st.current_line = None;
        st.restart = hiraku_engine::runtime_control::RestartState::Compiling;
        st.seeking = false;
        st.settling = true;
        st.seek_outcome = None;
        st.settle_wait_reason = None;
        st.switch_failed = false;
        st.last_error = None;
        st.diagnostics.clear();
    }
    if let Some(snap) = cleanup.stage_inspect.as_deref_mut() {
        snap.elements.clear();
        snap.camera_3d = None;
        snap.active_modal_ui = false;
        snap.has_interactive_screen = false;
        snap.has_editable_stage_elements = false;
        snap.revision = 0;
    }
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

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_return_to_hub_requests(
    mut requests: MessageReader<ReturnToHubRequest>,
    mut view_mode: ResMut<AppViewMode>,
    mut project: ResMut<EditorProject>,
    layout: Res<EditorLayoutState>,
    mut hub: ResMut<HubState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut cleanup: ProjectSwitchCleanupParams,
    mut control: MessageWriter<RuntimeControl>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if requests.read().count() == 0 {
        return;
    }
    if divert_unsaved_workbench_leave(
        *view_mode,
        &mut project,
        &mut cleanup,
        crate::layout::PendingLeaveDestination::ReturnToHub,
    ) {
        redraw.write(RequestRedraw);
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
    if let Some(se) = cleanup.script_editor.as_deref_mut() {
        se.rebind_to_project(&project);
    }
    if let Some(q) = cleanup.preview_requests.as_deref_mut() {
        q.clear();
    }
    playback.paused = true;
    if let Some(g) = cleanup.gizmo.as_deref_mut() {
        g.reset_for_project_switch(project.root.clone(), project.content_revision, true);
    }
    if let (Some(f), Some(imgs)) = (cleanup.freeze.as_deref_mut(), cleanup.images.as_deref_mut()) {
        f.clear(&mut commands, imgs);
    }
    if let Some(st) = cleanup.status.as_deref_mut() {
        st.current_script = None;
        st.current_line = None;
        st.seeking = false;
        st.seek_outcome = None;
        st.settle_wait_reason = None;
        st.switch_failed = false;
        st.last_error = None;
        st.diagnostics.clear();
    }
    if let Some(snap) = cleanup.stage_inspect.as_deref_mut() {
        snap.elements.clear();
        snap.camera_3d = None;
        snap.active_modal_ui = false;
        snap.has_interactive_screen = false;
        snap.has_editable_stage_elements = false;
        snap.revision = 0;
    }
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

/// Enter confirms the New Project modal. Escape and wheel scrolling are handled by the
/// shared `DialogShell` and native `ScrollArea` widgets respectively.
pub(super) fn handle_hub_keys(
    view_mode: Res<AppViewMode>,
    keys: Res<ButtonInput<KeyCode>>,
    file_dialog: Res<FileDialogState>,
    mut hub: ResMut<HubState>,
    mut open_writer: MessageWriter<OpenProjectRequest>,
) {
    if *view_mode != AppViewMode::Hub || file_dialog.open || !hub.new_modal_open {
        return;
    }
    if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
        create_new_project_from_hub(&mut hub, &mut open_writer);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::layout::{PendingLeaveDestination, UnsavedLeaveGuard};

    #[test]
    fn direct_open_and_return_requests_divert_dirty_workbench_into_leave_prompt() {
        let base = std::env::temp_dir().join(format!(
            "hiraku-divert-leave-{}",
            bevy::asset::uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(base.join("project")).unwrap();
        std::fs::write(base.join("project/startup.hks"), "// original\n").unwrap();
        let other = base.join("other");
        let mut project = EditorProject::load_directory(&base);
        project.open_script("startup.hks");
        project.replace_active_source("// dirty edit\n".to_string());
        assert!(project.has_unsaved_changes());
        let root_a = project.root.clone();
        let session_a = project.session_id;

        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(project)
            .insert_resource(EditorLayoutState::default())
            .insert_resource(HubState::load())
            .init_resource::<ViewportPlaybackState>()
            .init_resource::<UnsavedLeaveGuard>()
            .add_message::<OpenProjectRequest>()
            .add_message::<ReturnToHubRequest>()
            .add_message::<RuntimeControl>()
            .add_message::<RequestRedraw>()
            .add_systems(
                Update,
                (handle_open_project_requests, handle_return_to_hub_requests).chain(),
            );

        // Direct OpenProjectRequest while dirty: diverted into the prompt, project NOT replaced.
        app.world_mut().write_message(OpenProjectRequest {
            dir: other.clone(),
            initial_script: None,
        });
        app.update();
        {
            let project = app.world().resource::<EditorProject>();
            assert_eq!(project.root, root_a);
            assert_eq!(project.session_id, session_a);
            assert!(project.has_unsaved_changes(), "dirty edits must be preserved");
        }
        assert!(matches!(
            app.world().resource::<UnsavedLeaveGuard>().pending,
            Some(PendingLeaveDestination::OpenProject(ref req)) if req.dir == other
        ));
        assert!(
            app.world_mut()
                .resource_mut::<Messages<RuntimeControl>>()
                .drain()
                .next()
                .is_none(),
            "diverted open must never switch the runtime project"
        );

        // Direct ReturnToHubRequest while dirty: likewise diverted.
        app.world_mut().resource_mut::<UnsavedLeaveGuard>().cancel();
        app.world_mut().write_message(ReturnToHubRequest);
        app.update();
        assert_eq!(*app.world().resource::<AppViewMode>(), AppViewMode::Workbench);
        assert_eq!(app.world().resource::<EditorProject>().root, root_a);
        assert!(matches!(
            app.world().resource::<UnsavedLeaveGuard>().pending,
            Some(PendingLeaveDestination::ReturnToHub)
        ));

        let _ = std::fs::remove_dir_all(&base);
    }
}
