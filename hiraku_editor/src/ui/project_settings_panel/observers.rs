use hiraku_schema::PropertyLiteral;

use super::persistence::save_settings_to_project;
use super::state::{PreferencesSectionBtn, SettingsTab};
use super::tabs_general_dirs::SETTINGS_DOC_PATH;
use super::*;

// ---------------------------------------------------------------------------
// Observers & Event Handlers
// ---------------------------------------------------------------------------

pub(super) fn on_settings_close_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut shells: Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    close_preferences(&mut state, &mut project, &mut shells);
}

/// `DialogShell` close intent (Escape after `OverlayStack`, or programmatic).
pub(super) fn on_preferences_dialog_close_requested(
    _: On<DialogCloseRequested>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut shells: Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    close_preferences(&mut state, &mut project, &mut shells);
}

pub(super) fn close_preferences(
    state: &mut ProjectSettingsPanelState,
    project: &mut EditorProject,
    shells: &mut Query<&mut DialogShell, With<ProjectSettingsBackdrop>>,
) {
    state.active_scrub_owner = None;
    let _ = state.session.cancel_scrub(project);
    state.open = false;
    project.show_project_settings = false;
    state.dirty = true;
    for mut shell in shells {
        shell.open = false;
    }
}

pub(super) fn on_settings_reload_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
) {
    state.active_scrub_owner = None;
    let _ = state.session.cancel_scrub(&mut project);

    let disk_path = project.root.join(SETTINGS_DOC_PATH);
    let is_virtual_in_memory_project = cfg!(target_arch = "wasm32")
        || project.root.as_os_str().is_empty()
        || project.workspace_root == std::path::Path::new("/web_demo");

    let disk_text = if is_virtual_in_memory_project {
        project
            .hson_document(SETTINGS_DOC_PATH)
            .map(|d| d.disk_source.clone())
    } else if !project.root.is_dir() {
        // §4.2 P2-A / §4.3 P2: entire project directory was deleted, moved, or unmounted on disk —
        // never fall back to cached `disk_source`, never mark the working copy saved, and preserve
        // any unsaved in-memory edits!
        state.status_message = Some(format!(
            "Cannot reload settings.hson: project directory `{}` does not exist or is inaccessible",
            project.root.display()
        ));
        state.status_is_error = true;
        state.needs_inspector_reconcile = true;
        return;
    } else if !disk_path.is_file() {
        // P2-A: `settings.hson` was deleted/moved externally on an on-disk project — never fall
        // back to cached `disk_source`, never mark the working copy saved, and keep in-memory
        // working copy edits intact!
        state.status_message = Some(format!(
            "Cannot reload settings.hson: `{}` does not exist on disk",
            disk_path.display()
        ));
        state.status_is_error = true;
        state.needs_inspector_reconcile = true;
        return;
    } else {
        match std::fs::read_to_string(&disk_path) {
            Ok(text) => Some(text),
            Err(err) => {
                state.status_message =
                    Some(format!("Failed reading settings.hson from disk: {err}"));
                state.status_is_error = true;
                state.needs_inspector_reconcile = true;
                return;
            }
        }
    };

    if let Some(disk_src) = disk_text {
        let cur_differs = project
            .read_hson_text(SETTINGS_DOC_PATH)
            .is_ok_and(|cur| cur != disk_src);
        if cur_differs {
            if project
                .apply_hson_edit(SETTINGS_DOC_PATH, None, disk_src.clone())
                .is_err()
            {
                let _ = project.sync_hson_working_copy(SETTINGS_DOC_PATH, &disk_src);
            }
        } else if project.hson_document(SETTINGS_DOC_PATH).is_none() {
            let _ = project.sync_hson_working_copy(SETTINGS_DOC_PATH, &disk_src);
        }
        // Always refresh `disk_source` and `dirty = false` against the newly reloaded disk text.
        project.mark_hson_saved(SETTINGS_DOC_PATH, &disk_src);
        if let Some(se) = script_editor.as_deref_mut() {
            se.sync_single_hson_from_project(&project, SETTINGS_DOC_PATH);
        }
    }

    state.load_from_project(&project);
    if let Some(bs) = blend_space.as_mut() {
        bs.set_if_neq(project.blend_space);
    }
    if let Some(rs) = rendering.as_mut() {
        rs.set_if_neq(project.rendering_settings);
    }
    state.status_message = Some("Reloaded settings.hson from disk".to_string());
    state.status_is_error = false;
    state.needs_inspector_reconcile = true;
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_settings_save_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
    mut preview_requests: Option<ResMut<Messages<crate::ui::toolbar::PreviewLaunchRequest>>>,
) {
    if save_settings_to_project(&mut state, &mut project, script_editor.as_deref_mut()) {
        if let Some(bs) = blend_space.as_mut() {
            bs.set_if_neq(project.blend_space);
        }
        if let Some(rs) = rendering.as_mut() {
            rs.set_if_neq(project.rendering_settings);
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
}

pub(super) fn on_settings_tab_selected(
    ev: On<SegmentSelected>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if let Some(tab) = SettingsTab::from_id(&ev.selected_id)
        && state.active_tab != tab
    {
        state.active_scrub_owner = None;
        let _ = project.commit_any_active_edit_transaction();
        state.active_tab = tab;
        state.pending_scroll_top = true;
        state.needs_inspector_reconcile = true;
    }
}

pub(super) fn on_browse_icon_clicked(
    _: On<Activate>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Project Icon (.png, .ico, .icns)".to_string(),
        mode: FileDialogMode::OpenFile,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Icon Images",
            &["png", "ico", "icns", "webp", "jpg", "jpeg"],
        )],
        purpose: FileDialogPurpose::AssetImportIcon,
    });
}

pub(super) fn on_preferences_section_clicked(
    mut press: On<PointerPress>,
    q_btns: Query<&PreferencesSectionBtn>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(&PreferencesSectionBtn(sec)) = q_btns.get(press.event_target()) {
        if state.section != sec {
            state.active_scrub_owner = None;
            let _ = project.commit_any_active_edit_transaction();
            state.section = sec;
            if sec == PreferencesSection::Project {
                let _ = state.sync_from_project_working_copy(&project);
                state.needs_inspector_reconcile = true;
            }
            state.dirty = true;
            state.pending_scroll_top = true;
        }
        press.propagate(false);
    }
}

/// Routes every [`UniversalPropertyEdited`] event from [`ProjectSettingsInspectorRoot`] straight
/// into `state.session` (`HsonSourceBackend` over `"settings.hson"`), enforcing Astra §7.7 P0
/// Commit-vs-Save separation:
/// - `committed == false` -> `scrub_preview` (0 Undo entries, live derived-state preview, no disk I/O);
/// - `committed == true` -> `commit` / `revert_to_default` (1 `Cmd+Z` Undo entry, marks
///   `"settings.hson"` dirty in memory, refreshes derived `canvas_size` / `blend_space` /
///   `rendering_settings`, **does NOT write to disk**);
/// - `CancelScrub` -> `cancel_scrub` (restores baseline source & dirty state with 0 Undo eviction).
#[allow(clippy::too_many_arguments)]
pub(super) fn on_universal_settings_property_edited(
    ev: On<UniversalPropertyEdited>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<ProjectSettingsPanelState>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut blend_space: Option<ResMut<hiraku_engine::BlendSpace>>,
    mut rendering: Option<ResMut<hiraku_engine::RenderingSettings>>,
    mut redraw: Option<MessageWriter<RequestRedraw>>,
) {
    // Synchronize any pending unsynced code-editor typing (`!project_synced`) on `settings.hson`
    // before starting a new edit (never during an active scrub transaction, and never normalizing
    // untouched CRLF working copies via `CodeBuffer`!).
    if !project.has_active_transaction_for_doc(SETTINGS_DOC_PATH)
        && let Some(se) = script_editor.as_deref_mut()
    {
        se.flush_pending_edits(&mut project);
    }

    match &ev.action {
        UniversalPropertyAction::CancelScrub => {
            // Validate `InteractionToken` and active-scrub ownership so a stale token from a prior
            // form generation or another row can never cancel a newer active scrub (`P1-04`).
            if state.session.validate_interaction_token(&ev.token).is_err() {
                return;
            }
            if let Some((ref active_addr, active_interaction_id)) = state.active_scrub_owner
                && (*active_addr != ev.address || active_interaction_id != ev.token.interaction_id)
            {
                return;
            }
            if state.active_scrub_owner.is_none()
                && !project.has_active_transaction_for_doc(SETTINGS_DOC_PATH)
            {
                return;
            }
            state.active_scrub_owner = None;
            let _ = state.session.cancel_scrub(&mut project);
            let _ = state.sync_from_project_working_copy(&project);
            sync_live_host_resources(&project, &mut blend_space, &mut rendering);
            if let Some(se) = script_editor.as_deref_mut() {
                se.sync_single_hson_from_project(&project, SETTINGS_DOC_PATH);
            }
            state.needs_inspector_reconcile = true;
            if let Some(rd) = redraw.as_mut() {
                rd.write(RequestRedraw);
            }
        }
        UniversalPropertyAction::RevertToDefault => {
            state.active_scrub_owner = None;
            let res = state.session.revert_to_default(
                &mut project,
                &ev.address,
                &ev.schema,
                ev.anchor.as_ref(),
                Some(ev.token),
            );
            finalize_session_edit_result(
                res,
                true,
                &project,
                &mut state,
                script_editor.as_deref_mut(),
                &mut blend_space,
                &mut rendering,
                redraw.as_mut(),
            );
        }
        UniversalPropertyAction::Write(write) => {
            // Sparse HSON contract (Astra §5.6): setting an `Optional` HSON field to `Null` omits
            // the key cleanly via `revert_to_default` rather than writing `: null`.
            if ev.committed && matches!(write, LeafWrite::SetLiteral(PropertyLiteral::Null)) {
                state.active_scrub_owner = None;
                let res = state.session.revert_to_default(
                    &mut project,
                    &ev.address,
                    &ev.schema,
                    ev.anchor.as_ref(),
                    Some(ev.token),
                );
                finalize_session_edit_result(
                    res,
                    true,
                    &project,
                    &mut state,
                    script_editor.as_deref_mut(),
                    &mut blend_space,
                    &mut rendering,
                    redraw.as_mut(),
                );
                return;
            }

            let res = if ev.committed {
                state.active_scrub_owner = None;
                state.session.commit(
                    &mut project,
                    &ev.address,
                    &ev.schema,
                    write.clone(),
                    ev.anchor.as_ref(),
                    Some(ev.token),
                )
            } else {
                let r = state.session.scrub_preview(
                    &mut project,
                    &ev.address,
                    &ev.schema,
                    write.clone(),
                    ev.anchor.as_ref(),
                    Some(ev.token),
                );
                if r.is_ok() {
                    state.active_scrub_owner = Some((ev.address.clone(), ev.token.interaction_id));
                }
                r
            };
            finalize_session_edit_result(
                res,
                ev.committed,
                &project,
                &mut state,
                script_editor.as_deref_mut(),
                &mut blend_space,
                &mut rendering,
                redraw.as_mut(),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finalize_session_edit_result(
    res: Result<
        crate::model::universal_inspector::SessionEditReport,
        crate::model::universal_inspector::SessionError,
    >,
    committed: bool,
    project: &EditorProject,
    state: &mut ProjectSettingsPanelState,
    script_editor: Option<&mut ScriptEditorState>,
    blend_space: &mut Option<ResMut<hiraku_engine::BlendSpace>>,
    rendering: &mut Option<ResMut<hiraku_engine::RenderingSettings>>,
    redraw: Option<&mut MessageWriter<RequestRedraw>>,
) {
    match res {
        Ok(_report) => {
            let _ = state.sync_from_project_working_copy(project);
            sync_live_host_resources(project, blend_space, rendering);
            if let Some(se) = script_editor {
                se.sync_single_hson_from_project(project, SETTINGS_DOC_PATH);
            }
            if project
                .hson_document(SETTINGS_DOC_PATH)
                .is_some_and(|d| d.dirty)
            {
                state.status_message = Some(
                    "Modified settings.hson (unsaved — Cmd+Z to Undo, Save Settings to write to disk)"
                        .to_string(),
                );
            } else {
                state.status_message = None;
            }
            state.status_is_error = false;
            // Reconcile ECS form chrome on committed edits (keeping active 60Hz drag gestures
            // zero-overhead and preserving their gesture-start InteractionToken/EditAnchor!).
            if committed {
                state.needs_inspector_reconcile = true;
            }
        }
        Err(err) => {
            let _ = state.sync_from_project_working_copy(project);
            state.status_message = Some(err.to_string());
            state.status_is_error = true;
            if committed {
                state.needs_inspector_reconcile = true;
            }
        }
    }
    if let Some(rd) = redraw {
        rd.write(RequestRedraw);
    }
}

pub(super) fn sync_live_host_resources(
    project: &EditorProject,
    blend_space: &mut Option<ResMut<hiraku_engine::BlendSpace>>,
    rendering: &mut Option<ResMut<hiraku_engine::RenderingSettings>>,
) {
    if let Some(bs) = blend_space.as_mut() {
        bs.set_if_neq(project.blend_space);
    }
    if let Some(rs) = rendering.as_mut() {
        rs.set_if_neq(project.rendering_settings);
    }
}
