use super::*;

// ---------------------------------------------------------------------------
// Observers
// ---------------------------------------------------------------------------

pub(super) fn on_absorb_press(mut press: On<PointerPress>) {
    press.propagate(false);
}

pub(super) fn on_lightbox_backdrop_press(
    mut press: On<PointerPress>,
    mut state: ResMut<CharacterPreviewState>,
) {
    press.propagate(false);
    if press.button == PointerButton::Primary {
        state.texture_lightbox_open = false;
        state.lightbox_dirty = true;
    }
}

pub(super) fn on_close_lightbox(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.texture_lightbox_open = false;
    state.lightbox_dirty = true;
}

pub(super) fn on_stage_pan_press(
    mut press: On<PointerPress>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    let shift_held = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    if state.active_actor_kind == ActorKind::Gltf
        && (press.button == PointerButton::Secondary
            || (press.button == PointerButton::Primary && shift_held))
    {
        state.orbiting = true;
        state.orbit_button = Some(press.button);
        state.panning = false;
        press.propagate(false);
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    state.panning = true;
    state.orbiting = false;
    state.orbit_button = None;
    press.propagate(false);
}

pub(super) fn on_toggle_preview_paused(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.paused = !state.paused;
    state.ui_dirty = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_replay_preview_motion(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    state.request_replay();
    redraw.write(RequestRedraw);
}

pub(super) fn on_cycle_backdrop(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.backdrop = state.backdrop.next();
    state.ui_dirty = true;
    state.render_dirty = true;
    if state.texture_lightbox_open {
        state.lightbox_dirty = true;
    }
}

pub(super) fn on_reload_catalog(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.invalidate_catalog();
}

pub(super) fn clamp_preview_pan(pan: Vec2, zoom: f32) -> Vec2 {
    let limit = 1200.0 * zoom.max(1.0);
    pan.clamp(Vec2::splat(-limit), Vec2::splat(limit))
}

pub(super) fn apply_cursor_anchored_zoom(
    target_zoom: f32,
    target_pan: Vec2,
    anchor: Vec2,
    factor: f32,
) -> (f32, Vec2) {
    let old_z = target_zoom.clamp(CHAR_MIN_ZOOM, CHAR_MAX_ZOOM);
    let new_z = (old_z * factor).clamp(CHAR_MIN_ZOOM, CHAR_MAX_ZOOM);
    let ratio = new_z / old_z;
    let new_pan = clamp_preview_pan(anchor - (anchor - target_pan) * ratio, new_z);
    (new_z, new_pan)
}

pub(super) fn step_coupled_preview_zoom(
    zoom: f32,
    target_zoom: f32,
    pan: Vec2,
    target_pan: Vec2,
    dt: f32,
) -> (f32, Vec2, bool) {
    let t = 1.0 - (-18.0 * dt.clamp(0.0, 0.1)).exp();
    let old_z = zoom.max(CHAR_MIN_ZOOM);
    let dz_rem = target_zoom - old_z;
    let dp_rem = target_pan - pan;
    if dz_rem.abs() < 0.0005 && dp_rem.length() < 0.2 {
        return (target_zoom, target_pan, false);
    }
    let next_z = if dz_rem.abs() < 0.0005 {
        target_zoom
    } else {
        old_z + dz_rem * t
    };
    let next_pan = if dz_rem.abs() > 1e-4 {
        // Couple pan progress strictly to zoom progress so the image point under the
        // cursor stays locked with zero drift across every intermediate frame.
        let alpha = ((next_z - old_z) / dz_rem).clamp(0.0, 1.0);
        pan.lerp(target_pan, alpha)
    } else if dp_rem.length() < 0.2 {
        target_pan
    } else {
        pan + dp_rem * t
    };
    (next_z, next_pan, true)
}

pub(super) fn on_zoom_out(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.pending_fit_on_settle = false;
    let (nz, np) = apply_cursor_anchored_zoom(state.target_zoom, state.target_pan, Vec2::ZERO, 1.0 / 1.25);
    state.target_zoom = nz;
    state.target_pan = np;
    state.canvas_transform_dirty = true;
}

pub(super) fn on_zoom_in(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.pending_fit_on_settle = false;
    let (nz, np) = apply_cursor_anchored_zoom(state.target_zoom, state.target_pan, Vec2::ZERO, 1.25);
    state.target_zoom = nz;
    state.target_pan = np;
    state.canvas_transform_dirty = true;
}

pub(super) fn on_zoom_fit(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.fit_to_stage = false;
    state.pending_fit_on_settle = true;
    state.target_zoom = 1.0;
    state.target_pan = Vec2::ZERO;
    state.orbit_yaw = 0.0;
    state.orbit_pitch = 0.0;
    state.orbiting = false;
    state.orbit_button = None;
    state.canvas_transform_dirty = true;
}

pub(super) fn on_reset_poses(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    if !state.selected_poses.is_empty() {
        state.selected_poses.clear();
        state.ui_dirty = true;
        state.render_dirty = true;
    }
}

pub(super) fn on_save_stack_as_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut composer: ResMut<crate::ui::character_composer::CharacterComposerState>,
) {
    composer.save_pose_stack_as_expression(&mut project, &mut state);
}

pub(super) fn on_roster_search_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q: Query<&EditableText, With<CharRosterSearchInput>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(ed) = q.get(change.event_target()) {
        let next = ed.value().to_string();
        if state.roster_search != next {
            state.roster_search = next;
            state.roster_scroll_y = 0.0;
            state.ui_dirty = true;
        }
    }
}

pub(super) fn on_pose_search_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q: Query<&EditableText, With<CharPoseSearchInput>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    if let Ok(ed) = q.get(change.event_target()) {
        let next = ed.value().to_string();
        if state.pose_search != next {
            state.pose_search = next;
            state.ui_dirty = true;
        }
    }
}

pub(super) fn on_toggle_opt_show(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.chain_options.include_show = !state.chain_options.include_show;
    state.ui_dirty = true;
}

pub(super) fn on_cycle_opt_at(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.chain_options.placement = state.chain_options.placement.next();
    state.ui_dirty = true;
}

pub(super) fn on_cycle_opt_scale(_: On<Activate>, mut state: ResMut<CharacterPreviewState>) {
    state.chain_options.scale = state.chain_options.scale.next();
    state.ui_dirty = true;
}

pub(super) fn on_import_character_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut file_dialog: MessageWriter<OpenFileDialogRequest>,
) {
    composer.pending_dialog = None;
    file_dialog.write(OpenFileDialogRequest {
        title: "Import Character (.char.hson or .psd)".to_string(),
        mode: FileDialogMode::OpenFiles,
        initial_dir: None,
        filters: vec![FileDialogFilter::new(
            "Hiraku Character (.char.hson, .psd)",
            &["char.hson", "psd"],
        )],
        purpose: FileDialogPurpose::CharacterPreviewImport,
    });
}

pub(super) fn handle_character_preview_file_dialog_results(
    mut results: MessageReader<FileDialogResult>,
    mut project: ResMut<EditorProject>,
    mut state: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    for res in results.read() {
        if res.purpose != FileDialogPurpose::CharacterPreviewImport {
            continue;
        }
        let pending = composer.pending_dialog.take();
        if let Some(action) = pending {
            let char_slug = composer
                .doc
                .as_ref()
                .map(|d| d.name.clone())
                .or_else(|| state.selected_character.clone());
            for file in &res.paths {
                match action {
                    ComposerDialogAction::ImportGltfModel => {
                        match import_gltf_model(&project.root, file, None) {
                            Ok(report) => {
                                let rel = report
                                    .asset_ids
                                    .first()
                                    .cloned()
                                    .or_else(|| report.written_files.first().cloned());
                                refresh_project_after_import(&mut project, &report);
                                if let Some(rel_path) = rel {
                                    composer.apply_imported_gltf_model(
                                        &mut project,
                                        &mut state,
                                        rel_path,
                                    );
                                }
                            }
                            Err(err) => {
                                project.log_error(format!("3D glTF model import failed: {err}"));
                            }
                        }
                    }
                    ComposerDialogAction::ImportVideoMotionClip
                    | ComposerDialogAction::ImportTransitionVideoClip => {
                        match import_character_video_clip(
                            &project.root,
                            file,
                            char_slug.as_deref(),
                        ) {
                            Ok(report) => {
                                let rel = report
                                    .asset_ids
                                    .first()
                                    .cloned()
                                    .or_else(|| report.written_files.first().cloned());
                                refresh_project_after_import(&mut project, &report);
                                if let Some(rel_path) = rel {
                                    composer.apply_imported_video_clip(
                                        rel_path,
                                        action == ComposerDialogAction::ImportTransitionVideoClip,
                                    );
                                }
                            }
                            Err(err) => {
                                project.log_error(format!("Video clip import failed: {err}"));
                            }
                        }
                    }
                }
            }
            continue;
        }

        let mut imported_last: Option<String> = None;
        for file in &res.paths {
            let import_res = if file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("psd"))
            {
                crate::model::import_psd(&project.root, file, true)
            } else {
                import_character_bundle(&project.root, file)
            };
            match import_res {
                Ok(report) => {
                    if let Some(id) = report.asset_ids.first().cloned() {
                        imported_last = Some(id);
                    }
                    refresh_project_after_import(&mut project, &report);
                }
                Err(err) => {
                    project.log_error(format!("Character import failed: {err}"));
                }
            }
        }
        state.invalidate_catalog();
        if let Some(id) = imported_last {
            state.selected_character = Some(id);
            state.selected_poses.clear();
            state.selected_motion = None;
            state.auto_pose_checked_for = None;
            state.selected_pose_category = "All".to_string();
            state.reset_live_view_state();
        }
    }
}

pub(super) fn on_select_character_press(
    mut press: On<PointerPress>,
    chips: Query<&SelectCharacterChip>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if state.selected_character.as_deref() != Some(chip.0.as_str()) {
            state.selected_character = Some(chip.0.clone());
            state.selected_poses.clear();
            state.selected_motion = None;
            state.auto_pose_checked_for = None;
            state.selected_pose_category = "All".to_string();
            state.pan = Vec2::ZERO;
            state.target_pan = Vec2::ZERO;
            state.fit_to_stage = true;
            state.pending_fit_on_settle = false;
            state.zoom = 1.0;
            state.target_zoom = 1.0;
            state.reset_live_view_state();
            state.canvas_transform_dirty = true;
            state.ui_dirty = true;
            state.render_dirty = true;
        }
        press.propagate(false);
    }
}

pub(super) fn on_select_motion_press(
    mut press: On<PointerPress>,
    chips: Query<&SelectMotionChip>,
    composer: Res<CharacterComposerState>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if state.selected_motion.as_deref() == Some(chip.0.as_str()) {
            let active_doc = if composer.loaded_char_id == state.selected_character {
                composer.doc.as_ref().or(state.active_actor_doc.as_ref())
            } else {
                state.active_actor_doc.as_ref()
            };
            let is_one_shot = active_doc
                .and_then(|d| d.motions.get(&chip.0))
                .is_some_and(|m| !m.looped);
            if is_one_shot {
                state.request_replay();
            } else {
                state.selected_motion = None;
            }
        } else {
            state.selected_motion = Some(chip.0.clone());
            state.paused = false;
        }
        state.ui_dirty = true;
        state.render_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_select_category_segment(
    ev: On<SegmentSelected>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if state.selected_pose_category != ev.selected_id {
        state.selected_pose_category = ev.selected_id.clone();
        state.ui_dirty = true;
    }
}

pub(super) fn on_toggle_pose_press(
    mut press: On<PointerPress>,
    chips: Query<&TogglePoseChip>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target()) {
        if let Some(pos) = state.selected_poses.iter().position(|p| p == &chip.0) {
            state.selected_poses.remove(pos);
        } else {
            state.selected_poses.push(chip.0.clone());
        }
        state.ui_dirty = true;
        state.render_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_remove_pose_chip_press(
    mut press: On<PointerPress>,
    chips: Query<&RemovePoseAtIndex>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = chips.get(press.event_target())
        && chip.0 < state.selected_poses.len()
    {
        state.selected_poses.remove(chip.0);
        state.ui_dirty = true;
        state.render_dirty = true;
        press.propagate(false);
    }
}

pub(super) fn on_toggle_char_snippet_drawer(
    mut press: On<PointerPress>,
    mut state: ResMut<CharacterPreviewState>,
    mut q_drawer: Query<(Entity, &mut CollapsibleSection), With<CharSnippetDrawer>>,
    mut q_box: Query<&mut Node, (With<CharSnippetCollapsibleBox>, With<CollapsibleSectionBody>)>,
    mut q_chev: Query<&mut Text, With<CharSnippetChevron>>,
    mut commands: Commands,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    let expanded = match q_drawer.single_mut() {
        Ok((drawer, mut section)) => {
            section.expanded = !section.expanded;
            commands.trigger(SectionToggled {
                entity: drawer,
                expanded: section.expanded,
            });
            section.expanded
        }
        Err(_) => !state.snippet_expanded,
    };
    state.snippet_expanded = expanded;
    if let Ok(mut style) = q_box.single_mut() {
        style.display = if expanded {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut chev) = q_chev.single_mut() {
        chev.0 = String::from(if expanded {
            Icon::ChevronDown.unicode()
        } else {
            Icon::ChevronRight.unicode()
        });
    }
    redraw.write(RequestRedraw);
}

pub(super) fn on_copy_char_snippet(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
    mut clipboard: Option<ResMut<Clipboard>>,
) {
    if copy_snippet_to_clipboard(&state.current_snippet, &mut project, clipboard.as_deref_mut()) {
        state.copied_feedback_frames = 90;
        state.ui_dirty = true;
    }
}

pub(super) fn on_insert_char_snippet(
    _: On<Activate>,
    state: Res<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
) {
    insert_snippet_into_active_script(&state.current_snippet, &mut project);
}

pub(super) fn on_copy_lightbox_snippet(
    _: On<Activate>,
    mut state: ResMut<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
    mut clipboard: Option<ResMut<Clipboard>>,
) {
    if copy_snippet_to_clipboard(&state.texture_snippet, &mut project, clipboard.as_deref_mut()) {
        state.lightbox_copied_frames = 90;
        state.lightbox_dirty = true;
    }
}

pub(super) fn on_insert_lightbox_snippet(
    _: On<Activate>,
    state: Res<CharacterPreviewState>,
    mut project: ResMut<EditorProject>,
) {
    insert_snippet_into_active_script(&state.texture_snippet, &mut project);
}
