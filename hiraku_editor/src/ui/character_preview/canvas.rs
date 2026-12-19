use super::*;

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

pub(super) fn consume_preview_requests(
    mut requests: MessageReader<PreviewRequest>,
    mut workspace_tab: ResMut<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    mut state: ResMut<CharacterPreviewState>,
) {
    for req in requests.read() {
        match req {
            PreviewRequest::Toggle => {
                *workspace_tab = match *workspace_tab {
                    WorkbenchWorkspaceTab::Characters => WorkbenchWorkspaceTab::Story,
                    WorkbenchWorkspaceTab::Story
                    | WorkbenchWorkspaceTab::Ui
                    | WorkbenchWorkspaceTab::Script => WorkbenchWorkspaceTab::Characters,
                };
                if *workspace_tab == WorkbenchWorkspaceTab::Characters {
                    state.ui_dirty = true;
                    state.render_dirty = true;
                }
            }
            PreviewRequest::Character {
                character_id,
                poses,
            } => {
                if !multi_window.is_detached(DetachablePanel::Characters) {
                    *workspace_tab = WorkbenchWorkspaceTab::Characters;
                }
                state.texture_lightbox_open = false;
                state.selected_character = Some(character_id.clone());
                state.selected_poses = poses.clone();
                state.selected_motion = None;
                state.auto_pose_checked_for = Some(character_id.clone());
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
            PreviewRequest::Texture { texture_id } => {
                state.selected_texture = Some(texture_id.clone());
                state.texture_lightbox_open = true;
                state.lightbox_dirty = true;
            }
        }
    }
}

pub(super) fn handle_preview_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<crate::ui::script_editor::CodeEditorSurface>)>>,
    mut state: ResMut<CharacterPreviewState>,
) {
    if !state.texture_lightbox_open {
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        state.texture_lightbox_open = false;
        state.lightbox_dirty = true;
    }
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub(super) struct CharPreviewScrollQueries<'w, 's> {
    roster_scroll: Query<
        'w,
        's,
        (Entity, &'static ComputedNode, &'static mut ScrollPosition),
        (
            With<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    roster_body: Query<
        'w,
        's,
        &'static ComputedNode,
        (
            With<CharRosterBody>,
            Without<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    left_scroll: Query<
        'w,
        's,
        (Entity, &'static ComputedNode, &'static mut ScrollPosition),
        (
            With<CharLeftScrollArea>,
            Without<CharRosterScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    left_body: Query<
        'w,
        's,
        &'static ComputedNode,
        (
            With<CharLeftBody>,
            Without<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
            Without<CharLayersScrollArea>,
        ),
    >,
    layers_scroll: Query<
        'w,
        's,
        (Entity, &'static ComputedNode, &'static mut ScrollPosition),
        (
            With<CharLayersScrollArea>,
            Without<CharRosterScrollArea>,
            Without<CharLeftScrollArea>,
        ),
    >,
    layers_body: Query<
        'w,
        's,
        &'static ComputedNode,
        (
            With<CharLayersBody>,
            Without<CharRosterScrollArea>,
            Without<CharLayersScrollArea>,
            Without<CharLeftScrollArea>,
        ),
    >,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn handle_preview_pan_zoom_and_scroll(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    panel_win: PanelWindowQuery,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mut motion: MessageReader<MouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut state: ResMut<CharacterPreviewState>,
    mut q_stage: Query<(Entity, &ComputedNode, &UiGlobalTransform, &mut EntityCursor), With<CharStageViewport>>,
    mut scrolls: CharPreviewScrollQueries,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let mut mouse_delta = Vec2::ZERO;
    for ev in motion.read() {
        mouse_delta += ev.delta;
    }

    let chars_active = is_characters_preview_active(&view_mode, &workspace_tab, &multi_window);
    let orbit_button_held = match state.orbit_button {
        Some(PointerButton::Secondary) => mouse_buttons.pressed(MouseButton::Right),
        Some(PointerButton::Primary) => mouse_buttons.pressed(MouseButton::Left),
        _ => false,
    };
    if !chars_active || state.active_actor_kind != ActorKind::Gltf || !orbit_button_held {
        if state.orbiting {
            state.orbiting = false;
            state.orbit_button = None;
            if let Ok((_, _, _, mut cursor)) = q_stage.single_mut() {
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
            }
        }
    } else if state.orbiting {
        if let Ok((_, _, _, mut cursor)) = q_stage.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Move);
        }
        if mouse_delta != Vec2::ZERO {
            let mut yaw = state.orbit_yaw - mouse_delta.x * ORBIT_SENSITIVITY;
            while yaw > std::f32::consts::PI {
                yaw -= std::f32::consts::TAU;
            }
            while yaw < -std::f32::consts::PI {
                yaw += std::f32::consts::TAU;
            }
            state.orbit_yaw = yaw;
            state.orbit_pitch = (state.orbit_pitch + mouse_delta.y * ORBIT_SENSITIVITY)
                .clamp(-MAX_ORBIT_PITCH, MAX_ORBIT_PITCH);
            state.canvas_transform_dirty = true;
            redraw.write(RequestRedraw);
        }
    }

    if !chars_active || state.orbiting || !mouse_buttons.pressed(MouseButton::Left) {
        if state.panning {
            state.panning = false;
            if !state.orbiting
                && let Ok((_, _, _, mut cursor)) = q_stage.single_mut()
            {
                *cursor = EntityCursor::System(SystemCursorIcon::Grab);
            }
        }
    } else if state.panning {
        if let Ok((_, _, _, mut cursor)) = q_stage.single_mut() {
            *cursor = EntityCursor::System(SystemCursorIcon::Grabbing);
        }
        if mouse_delta != Vec2::ZERO {
            state.fit_to_stage = false;
            state.pending_fit_on_settle = false;
            state.pan = clamp_preview_pan(state.pan + mouse_delta, state.zoom);
            state.target_pan = state.pan;
            state.canvas_transform_dirty = true;
            redraw.write(RequestRedraw);
        }
    }

    if !chars_active {
        wheel.clear();
        return;
    }

    let mut delta_y = 0.0f32;
    let mut zoom_factor = 1.0f32;
    let mut has_wheel = false;
    for ev in wheel.read() {
        has_wheel = true;
        match ev.unit {
            MouseScrollUnit::Line => {
                delta_y += ev.y * 28.0;
                zoom_factor *= 1.14_f32.powf(ev.y);
            }
            MouseScrollUnit::Pixel => {
                delta_y += ev.y;
                zoom_factor *= (ev.y * 0.0055).clamp(-0.6, 0.6).exp();
            }
        }
    }
    if !has_wheel || delta_y.abs() < f32::EPSILON {
        return;
    }

    let is_hovered = |target: Entity| {
        hover_map.values().any(|map| {
            map.keys()
                .any(|&ent| ent == target || parents.iter_ancestors(ent).any(|a| a == target))
        })
    };

    // Smooth cursor-anchored wheel zoom when hovering the center standing-art stage
    if let Ok((stage_entity, stage_computed, stage_tf, _)) = q_stage.single()
        && is_hovered(stage_entity)
    {
        let inv = stage_computed.inverse_scale_factor();
        let stage_center_logical = stage_tf.to_scale_angle_translation().2 * inv;
        let anchor = panel_win
            .cursor(DetachablePanel::Characters)
            .map(|c| c - stage_center_logical)
            .unwrap_or(Vec2::ZERO);
        if state.fit_to_stage {
            state.fit_to_stage = false;
            state.zoom = 1.0;
            state.target_zoom = 1.0;
        }
        state.pending_fit_on_settle = false;
        let (nz, np) =
            apply_cursor_anchored_zoom(state.target_zoom, state.target_pan, anchor, zoom_factor);
        state.target_zoom = nz;
        state.target_pan = np;
        state.canvas_transform_dirty = true;
        redraw.write(RequestRedraw);
        return;
    }

    // Scroll compact character roster box first when hovered
    if let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scrolls.roster_scroll.single_mut()
        && is_hovered(scroll_entity)
    {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 8.0).max(1.0);
        let content_h = scrolls
            .roster_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - viewport_h).max(0.0);
        if max_scroll > 0.5 {
            let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
            if (next_y - scroll_pos.y).abs() > 0.01 {
                scroll_pos.y = next_y;
                state.roster_scroll_y = next_y;
                redraw.write(RequestRedraw);
            }
            return;
        }
    }

    // Scroll left roster/pose pane
    if let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scrolls.left_scroll.single_mut()
        && is_hovered(scroll_entity)
    {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 20.0).max(1.0);
        let content_h = scrolls
            .left_body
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
        return;
    }

    // Scroll right resolved layers pane
    if let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scrolls.layers_scroll.single_mut()
        && is_hovered(scroll_entity)
    {
        let viewport_h =
            (scroll_computed.size().y * scroll_computed.inverse_scale_factor() - 16.0).max(1.0);
        let content_h = scrolls
            .layers_body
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

#[derive(SystemParam)]
pub(super) struct CharWorkspaceLabels<'w, 's> {
    meta: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharMetaLabel>,
            Without<CharEmptyLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    backdrop: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharBackdropLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    zoom: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharZoomLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    layers_hdr: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharLayersHeaderLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    snippet: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharSnippetLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    copy_lbl: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharCopyBtnLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    opt_show: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharOptShowLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    opt_at: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharOptAtLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    opt_scale: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<CharOptScaleLabel>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
        ),
    >,
}

fn is_characters_preview_active(
    view_mode: &AppViewMode,
    workspace_tab: &WorkbenchWorkspaceTab,
    multi_window: &MultiWindowManager,
) -> bool {
    *view_mode == AppViewMode::Workbench
        && (*workspace_tab == WorkbenchWorkspaceTab::Characters
            || multi_window.is_detached(DetachablePanel::Characters))
}

const CHAR_STAGE_HORIZONTAL_CHROME: f32 = 696.0;
const CHAR_STAGE_MIN_OUTER_W: f32 = 298.0;
const CHAR_STAGE_DOCKED_VERTICAL_CHROME: f32 = 112.0;
const CHAR_STAGE_DETACHED_VERTICAL_CHROME: f32 = 86.0;
const CHAR_STAGE_MIN_OUTER_H: f32 = 188.0;
const CHAR_STAGE_PADDING_BOTH: f32 = 28.0;
const CHAR_STAGE_MIN_INNER: f32 = 160.0;
const CHAR_STAGE_DEFAULT_FALLBACK: Vec2 = Vec2::new(648.0, 648.0);

pub(super) fn resolve_stage_viewport_dimensions(
    measured_outer: Option<Vec2>,
    fallback_window_size: Option<Vec2>,
    detached: bool,
) -> (Vec2, Vec2) {
    let stage_outer = measured_outer
        .filter(|sz| sz.x.is_finite() && sz.y.is_finite() && sz.x > 32.0 && sz.y > 32.0)
        .or_else(|| {
            let win = fallback_window_size?;
            if !win.x.is_finite() || !win.y.is_finite() || win.x <= 32.0 || win.y <= 32.0 {
                return None;
            }
            let vertical_chrome = if detached {
                CHAR_STAGE_DETACHED_VERTICAL_CHROME
            } else {
                CHAR_STAGE_DOCKED_VERTICAL_CHROME
            };
            Some(Vec2::new(
                (win.x - CHAR_STAGE_HORIZONTAL_CHROME).max(CHAR_STAGE_MIN_OUTER_W),
                (win.y - vertical_chrome).max(CHAR_STAGE_MIN_OUTER_H),
            ))
        })
        .unwrap_or(CHAR_STAGE_DEFAULT_FALLBACK);
    let stage_size = (stage_outer - Vec2::splat(CHAR_STAGE_PADDING_BOTH))
        .max(Vec2::splat(CHAR_STAGE_MIN_INNER));
    (stage_outer, stage_size)
}

fn measure_stage_viewport(
    q_stage_computed: &Query<&ComputedNode, With<CharStageViewport>>,
    panel_win: &PanelWindowQuery,
) -> (Vec2, Vec2) {
    let measured_outer = q_stage_computed.single().ok().map(|c| {
        let inv = c.inverse_scale_factor();
        c.size() * if inv.is_finite() && inv > 0.0 { inv } else { 1.0 }
    });
    let fallback_win = panel_win
        .window(DetachablePanel::Characters)
        .map(|w| Vec2::new(w.width(), w.height()));
    let detached = panel_win.multi.is_detached(DetachablePanel::Characters);
    resolve_stage_viewport_dimensions(measured_outer, fallback_win, detached)
}

fn apply_canvas_image_relative_layout(
    img_style: &mut Node,
    disp_w: f32,
    disp_h: f32,
    pan: Vec2,
) {
    let disp_w = if disp_w.is_finite() { disp_w.max(1.0) } else { 1.0 };
    let disp_h = if disp_h.is_finite() { disp_h.max(1.0) } else { 1.0 };
    let pan_x = if pan.x.is_finite() { pan.x.round() } else { 0.0 };
    let pan_y = if pan.y.is_finite() { pan.y.round() } else { 0.0 };
    img_style.position_type = PositionType::Relative;
    img_style.flex_shrink = 0.0;
    img_style.width = px(disp_w);
    img_style.height = px(disp_h);
    img_style.left = px(pan_x);
    img_style.top = px(pan_y);
}

fn format_zoom_reset_label(state: &CharacterPreviewState) -> String {
    let has_orbit = state.active_actor_kind == ActorKind::Gltf
        && (state.orbit_yaw.abs() > 0.01 || state.orbit_pitch.abs() > 0.01);
    if state.fit_to_stage && state.pan.length() < 0.5 {
        if has_orbit {
            "Reset".to_string()
        } else {
            "Fit".to_string()
        }
    } else {
        format!("{}%", (state.zoom * 100.0).round() as i32)
    }
}

fn resolve_live_preview_doc(
    state: &CharacterPreviewState,
    composer: &CharacterComposerState,
) -> Option<CharacterDocument> {
    let char_id = state.selected_character.as_deref()?;
    let mut doc = if composer.loaded_char_id.as_deref() == Some(char_id) {
        composer
            .doc
            .clone()
            .or_else(|| state.active_actor_doc.clone())
    } else {
        state.active_actor_doc.clone()
    }?;

    // Overlay live unsaved 3D camera edits while typing in the Composer before clicking Apply.
    if doc.kind == ActorKind::Gltf
        && composer.loaded_char_id.as_deref() == Some(char_id)
        && composer.right_mode == CharRightMode::Composer
    {
        if let Ok(v) = composer.gltf_cam_dist.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.distance = v.clamp(0.1, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_fov.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.fov_deg = v.clamp(5.0, 120.0);
        }
        if let Ok(v) = composer.gltf_cam_look_x.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.look_at[0] = v.clamp(-100.0, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_look_y.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.look_at[1] = v.clamp(-100.0, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_look_z.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.look_at[2] = v.clamp(-100.0, 100.0);
        }
        if let Ok(v) = composer.gltf_cam_off_x.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.offset[0] = v.clamp(-2000.0, 2000.0);
        }
        if let Ok(v) = composer.gltf_cam_off_y.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.offset[1] = v.clamp(-2000.0, 2000.0);
        }
        if let Ok(v) = composer.gltf_cam_light.trim().parse::<f32>()
            && v.is_finite()
        {
            doc.gltf.camera.light_intensity = v.clamp(0.0, 20.0);
        }
    }
    Some(doc)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn sync_characters_workspace_ui(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    panel_win: PanelWindowQuery,
    project: Res<EditorProject>,
    composer: Res<CharacterComposerState>,
    mut state: ResMut<CharacterPreviewState>,
    mut images: ResMut<Assets<Image>>,
    q_stage_computed: Query<&ComputedNode, With<CharStageViewport>>,
    mut q_img: Query<(&mut ImageNode, &mut Node), With<CharCanvasImage>>,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<CharEmptyLabel>,
            Without<CharCanvasImage>,
            Without<CharMetaLabel>,
            Without<CharBackdropLabel>,
            Without<CharZoomLabel>,
            Without<CharLayersHeaderLabel>,
            Without<CharSnippetLabel>,
            Without<CharCopyBtnLabel>,
            Without<CharOptShowLabel>,
            Without<CharOptAtLabel>,
            Without<CharOptScaleLabel>,
        ),
    >,
    mut labels: CharWorkspaceLabels,
    q_left_body: Query<Entity, (With<CharLeftBody>, Without<CharLayersBody>)>,
    q_layers_body: Query<Entity, (With<CharLayersBody>, Without<CharLeftBody>)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if state.copied_feedback_frames > 0 {
        state.copied_feedback_frames -= 1;
        if state.copied_feedback_frames == 0 {
            state.ui_dirty = true;
        }
    }

    let root_changed = state.last_target_root.as_deref() != Some(project.root.as_path());
    if root_changed {
        state.last_target_root = Some(project.root.clone());
        state.last_project_revision = project.revision;
        state.invalidate_catalog();
        state.selected_character = None;
        state.selected_poses.clear();
        state.selected_motion = None;
        state.selected_texture = None;
        state.texture_lightbox_open = false;
        state.active_actor_doc = None;
        state.active_actor_kind = ActorKind::Layered2d;
        state.active_display_name = None;
        state.reset_live_view_state();
        if let Some(old) = state.composite_handle.take() {
            images.remove(&old);
        }
        state.composite_size = UVec2::ZERO;
        state.composite_source_size = UVec2::ZERO;
        state.composite_layer_count = 0;
        state.canvas_size = UVec2::ZERO;
        state.canvas_has_image = false;
    } else if state.last_project_revision != project.revision {
        state.last_project_revision = project.revision;
        state.catalog = None;
        state.ui_dirty = true;
        state.render_dirty = true;
    }

    let chars_active =
        is_characters_preview_active(&view_mode, &workspace_tab, &panel_win.multi);
    if (view_mode.is_changed() || workspace_tab.is_changed() || panel_win.multi.is_changed())
        && chars_active
    {
        state.ui_dirty = true;
        if state.active_actor_kind == ActorKind::Layered2d && state.composite_handle.is_none() {
            state.render_dirty = true;
        }
    }

    if !chars_active {
        return;
    }

    // Track stage viewport resizes so Fit mode always scales crisply to fill the window.
    let (_, stage_size) = measure_stage_viewport(&q_stage_computed, &panel_win);
    if (stage_size - state.last_stage_size).length_squared() > 4.0 {
        state.last_stage_size = stage_size;
        state.ui_dirty = true;
        state.canvas_transform_dirty = true;
    }

    if !state.ui_dirty && !state.render_dirty {
        return;
    }
    redraw.write(RequestRedraw);

    // Ensure a default character is selected when project has characters.
    if state.selected_character.is_none()
        && let Some(first) = project.assets.engine_catalog.characters.first()
    {
        state.selected_character = Some(first.id.clone());
        state.reset_live_view_state();
        state.render_dirty = true;
    }

    let mut active_pose_groups: Vec<CharacterPoseGroup> = Vec::new();
    let mut active_layers: Vec<CharacterPreviewLayer> = Vec::new();
    let mut active_display_name: Option<String> = None;
    let mut active_actor_kind = ActorKind::Layered2d;
    let mut active_actor_doc: Option<CharacterDocument> = None;
    let mut active_video_info: Option<hiraku_video::VideoStreamInfo> = None;
    let mut active_gltf_summary: Option<hiraku_engine::authoring::GltfAssetSummary> = None;
    let mut active_meta_override: Option<String> = None;

    if let Some(char_id) = state.selected_character.clone() {
        let poses = state.selected_poses.clone();
        let backdrop = state.backdrop;
        let catalog_res = state
            .ensure_catalog(&project.root, &project.psd_overlay)
            .cloned();
        match catalog_res {
            Ok(catalog) => {
                active_actor_kind = catalog
                    .character_kind(&char_id)
                    .map(ActorKind::from_hson_str)
                    .unwrap_or(ActorKind::Layered2d);

                if active_actor_kind != ActorKind::Layered2d {
                    // Release any previous Layered2d CPU composite image; live Video/Gltf render
                    // targets are owned exclusively by their respective preview plugins.
                    if let Some(old) = state.composite_handle.take() {
                        images.remove(&old);
                    }
                    state.composite_size = UVec2::ZERO;
                    state.composite_source_size = UVec2::ZERO;
                    state.composite_layer_count = 0;

                    active_display_name = project
                        .assets
                        .engine_catalog
                        .characters
                        .iter()
                        .find(|c| c.id == char_id)
                        .map(|c| c.display_name.clone())
                        .or_else(|| Some(char_id.clone()));

                    let loaded_doc = if composer.loaded_char_id.as_deref() == Some(char_id.as_str())
                        && composer.doc.is_some()
                    {
                        composer.doc.clone()
                    } else {
                        CharacterDocument::find_character_file(&project.root, &char_id)
                            .and_then(|rel| std::fs::read_to_string(project.root.join(&rel)).ok())
                            .and_then(|text| CharacterDocument::parse(&text).ok())
                    };

                    if let Some(doc) = loaded_doc {
                        active_actor_kind = doc.kind;
                        let pose_names = doc.public_pose_names();
                        if !pose_names.is_empty() {
                            active_pose_groups.push(CharacterPoseGroup {
                                category: match doc.kind {
                                    ActorKind::Video => "Video Poses".to_string(),
                                    ActorKind::Gltf => "3D Poses".to_string(),
                                    ActorKind::Layered2d => "Poses".to_string(),
                                },
                                poses: pose_names,
                            });
                        }
                        if doc.kind == ActorKind::Video {
                            let active_clip = resolve_active_video_clip_for_preview(
                                &doc,
                                state.selected_motion.as_deref(),
                                &poses,
                            );
                            if let Some(ref clip_rel) = active_clip {
                                let clip_path = project.root.join(clip_rel);
                                if let Ok(bytes) = std::fs::read(&clip_path) {
                                    let ext = clip_path
                                        .extension()
                                        .and_then(|e| e.to_str())
                                        .unwrap_or("webm");
                                    active_video_info = hiraku_video::inspect_video_stream(
                                        std::sync::Arc::new(bytes),
                                        ext,
                                    )
                                    .ok();
                                }
                            }
                            let name = active_display_name.as_deref().unwrap_or(&char_id);
                            active_meta_override = Some(if let Some(ref info) = active_video_info {
                                format!(
                                    "{name} · Video · {}×{} {} · {} motions",
                                    info.width,
                                    info.height,
                                    info.video_codec,
                                    doc.motions.len()
                                )
                            } else {
                                format!(
                                    "{name} · Video · {} motions · {} transitions",
                                    doc.motions.len(),
                                    doc.transitions.len()
                                )
                            });
                            state.status_message = None;
                        } else if doc.kind == ActorKind::Gltf {
                            if !doc.gltf.model.trim().is_empty() {
                                let model_path = project.root.join(doc.gltf.model.trim());
                                if let Ok(bytes) = std::fs::read(&model_path) {
                                    active_gltf_summary =
                                        hiraku_engine::authoring::inspect_gltf_asset(&bytes).ok();
                                }
                            }
                            let name = active_display_name.as_deref().unwrap_or(&char_id);
                            active_meta_override = Some(format!(
                                "{name} · 3D glTF · dist={:.2} fov={:.0}° · {}×{}",
                                doc.gltf.camera.distance,
                                doc.gltf.camera.fov_deg,
                                doc.gltf.camera.resolution[0],
                                doc.gltf.camera.resolution[1]
                            ));
                            state.status_message = None;
                        }
                        active_actor_doc = Some(doc);
                    } else {
                        state.status_message = Some(format!(
                            "Could not read `.char.hson` descriptor for `{char_id}`."
                        ));
                    }
                } else {
                    match catalog.compose_character(&char_id, &poses) {
                        Ok(mut spec) => {
                            // When opening a character with empty `basis` (causing all parts across
                            // shared slots to stack simultaneously), automatically select its first
                            // real preset pose once so multi-layer characters render cleanly on click.
                            if state.selected_poses.is_empty()
                                && state.auto_pose_checked_for.as_deref() != Some(char_id.as_str())
                            {
                                state.auto_pose_checked_for = Some(char_id.clone());
                                let unique_slots: std::collections::HashSet<&str> = spec
                                    .layers
                                    .iter()
                                    .filter_map(|l| l.slot_name.as_deref())
                                    .collect();
                                let has_slot_collision =
                                    !unique_slots.is_empty() && spec.layers.len() > unique_slots.len();
                                if has_slot_collision || spec.layers.len() > 24 {
                                    let default_pose = spec
                                        .pose_groups
                                        .iter()
                                        .flat_map(|g| g.poses.iter())
                                        .find(|p| p.eq_ignore_ascii_case("default"))
                                        .or_else(|| {
                                            spec.pose_groups
                                                .iter()
                                                .filter(|g| !g.category.eq_ignore_ascii_case("clear"))
                                                .flat_map(|g| g.poses.iter())
                                                .find(|p| !p.starts_with("clear/"))
                                        })
                                        .cloned();
                                    if let Some(pose_name) = default_pose
                                        && let Ok(composed) =
                                            catalog.compose_character(&char_id, std::slice::from_ref(&pose_name))
                                    {
                                        state.selected_poses = vec![pose_name];
                                        spec = composed;
                                    }
                                }
                            }
                            active_pose_groups = spec.pose_groups.clone();
                            active_layers = spec.layers.clone();
                            active_display_name = Some(spec.display_name.clone());
                            if state.render_dirty {
                                match render_character_preview_image(
                                    &spec,
                                    backdrop,
                                    &mut state.image_cache,
                                ) {
                                    Ok((img, src_size)) => {
                                        let out_size = img.size();
                                        let handle = images.add(img);
                                        if let Some(old) = state.composite_handle.replace(handle) {
                                            images.remove(&old);
                                        }
                                        state.composite_size = out_size;
                                        state.composite_source_size = src_size;
                                        state.composite_layer_count = spec.layers.len();
                                        state.status_message = None;
                                    }
                                    Err(err) => {
                                        state.status_message = Some(err);
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            state.status_message = Some(err);
                        }
                    }
                }
            }
            Err(err) => {
                state.status_message = Some(err);
            }
        }
    } else {
        state.status_message =
            Some("No characters found in project. Click + New to compose a character or + Import to add a .char.hson bundle.".into());
        if let Some(old) = state.composite_handle.take() {
            images.remove(&old);
        }
        state.composite_size = UVec2::ZERO;
        state.composite_source_size = UVec2::ZERO;
        state.composite_layer_count = 0;
        state.canvas_size = UVec2::ZERO;
        state.canvas_has_image = false;
    }
    state.active_actor_kind = active_actor_kind;
    state.active_actor_doc = active_actor_doc.clone();
    state.active_display_name = active_display_name.clone();
    state.render_dirty = false;

    // Generate live HKS fluent chain
    state.current_snippet = match state.selected_character.as_deref() {
        Some(char_id) => {
            let bound_var = find_bound_actor_var_in_project(&project, char_id);
            format_character_hks_chain_with_motion(
                char_id,
                bound_var.as_deref(),
                &state.selected_poses,
                state.selected_motion.as_deref(),
                state.chain_options,
            )
        }
        None => "// No character selected".to_string(),
    };

    // Update Canvas ImageNode (Layered2d CPU composite path; live Video/Gltf binding happens in
    // `sync_live_character_preview_canvas` after `CharacterPreviewSet::BackendRender`).
    if active_actor_kind == ActorKind::Layered2d || state.selected_character.is_none() {
        state.live_bound_character = None;
        state.live_auto_fitted = false;
        let show_canvas_image = if let Some(handle) = state.composite_handle.clone()
            && state.composite_size.x > 0
            && state.composite_size.y > 0
            && state.status_message.is_none()
        {
            if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
                let (disp_w, disp_h) = compute_display_dimensions(
                    state.composite_size,
                    stage_size,
                    state.fit_to_stage,
                    state.zoom,
                );
                apply_canvas_image_relative_layout(&mut img_style, disp_w, disp_h, state.pan);
                img_node.image = handle;
                img_style.display = Display::Flex;
            }
            state.canvas_size = state.composite_size;
            state.canvas_has_image = true;
            true
        } else {
            if let Ok((_, mut img_style)) = q_img.single_mut() {
                img_style.display = Display::None;
            }
            state.canvas_size = UVec2::ZERO;
            state.canvas_has_image = false;
            false
        };

        if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
            if show_canvas_image {
                empty_style.display = Display::None;
            } else {
                empty_txt.0 = state
                    .status_message
                    .clone()
                    .unwrap_or_else(|| "Select a character from the roster to preview.".to_string());
                empty_style.display = Display::Flex;
            }
        }
    } else if state.live_bound_character != state.selected_character {
        // Switching to a different Video/Gltf character: immediately hide any previous texture
        // so we never flash a stale frame before the backend publishes the new character's target.
        if let Ok((_, mut img_style)) = q_img.single_mut() {
            img_style.display = Display::None;
        }
        state.canvas_has_image = false;
        state.canvas_size = UVec2::ZERO;
        state.live_auto_fitted = false;
    }

    if let Ok(mut meta_txt) = labels.meta.single_mut() {
        meta_txt.0 = if let Some(msg) = state.status_message.as_ref() {
            format!("Error: {}", truncate_chars(msg, 48))
        } else if let Some(override_meta) = active_meta_override {
            override_meta
        } else if state.composite_source_size.x > 0 {
            let name = active_display_name
                .as_deref()
                .or(state.selected_character.as_deref())
                .unwrap_or("character");
            format!(
                "{name} · {}×{} · {} layers",
                state.composite_source_size.x,
                state.composite_source_size.y,
                state.composite_layer_count
            )
        } else {
            "Standing-Art Canvas".to_string()
        };
    }

    if let Ok(mut backdrop_txt) = labels.backdrop.single_mut() {
        backdrop_txt.0 = state.backdrop.label().to_string();
    }

    if let Ok(mut zoom_txt) = labels.zoom.single_mut() {
        zoom_txt.0 = format_zoom_reset_label(&state);
    }

    if let Ok(mut hdr) = labels.layers_hdr.single_mut() {
        hdr.0 = match active_actor_kind {
            ActorKind::Layered2d => format!("Resolved Active Layers ({})", active_layers.len()),
            ActorKind::Video => "Video Actor Summary".to_string(),
            ActorKind::Gltf => "3D glTF Actor Summary".to_string(),
        };
    }

    if let Ok(mut snippet_txt) = labels.snippet.single_mut() {
        snippet_txt.0 = state.current_snippet.clone();
    }

    if let Ok(mut copy_txt) = labels.copy_lbl.single_mut() {
        copy_txt.0 = if state.copied_feedback_frames > 0 {
            "Copied!".to_string()
        } else {
            "Copy HKS".to_string()
        };
    }

    if let Ok(mut txt) = labels.opt_show.single_mut() {
        txt.0 = if state.chain_options.include_show {
            ".show(): On".to_string()
        } else {
            ".show(): Off".to_string()
        };
    }
    if let Ok(mut txt) = labels.opt_at.single_mut() {
        txt.0 = state.chain_options.placement.label().to_string();
    }
    if let Ok(mut txt) = labels.opt_scale.single_mut() {
        txt.0 = state.chain_options.scale.label().to_string();
    }

    // Rebuild left pane (Character Roster + Pose Stack + Categories + Grid)
    if let Ok(left_entity) = q_left_body.single() {
        commands.entity(left_entity).despawn_children();
        rebuild_character_selector_ui(
            &mut commands,
            left_entity,
            &project,
            &state,
            &active_pose_groups,
        );
    }

    // Rebuild right pane (Resolved Active Layers / Video / 3D glTF Summary Inspector)
    if let Ok(layers_entity) = q_layers_body.single() {
        commands.entity(layers_entity).despawn_children();
        match active_actor_kind {
            ActorKind::Layered2d => {
                rebuild_resolved_layers_ui(&mut commands, layers_entity, &active_layers);
            }
            ActorKind::Video => {
                if let Some(ref doc) = active_actor_doc {
                    rebuild_video_actor_summary_ui(
                        &mut commands,
                        layers_entity,
                        doc,
                        state.selected_motion.as_deref(),
                        &state.selected_poses,
                        active_video_info.as_ref(),
                    );
                }
            }
            ActorKind::Gltf => {
                if let Some(ref doc) = active_actor_doc {
                    rebuild_gltf_actor_summary_ui(
                        &mut commands,
                        layers_entity,
                        doc,
                        &state.selected_poses,
                        state.selected_motion.as_deref(),
                        active_gltf_summary.as_ref(),
                    );
                }
            }
        }
    }

    state.ui_dirty = false;
    if active_actor_kind == ActorKind::Layered2d {
        state.canvas_transform_dirty = false;
    }
}

/// Publishes the live [`CharacterPreviewTarget`] snapshot every frame so Video and 3D glTF
/// preview backends react immediately to tab visibility, project switches, selection, playback
/// controls, 3D orbit drags, and live Composer edits.
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_character_preview_target(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    composer: Res<CharacterComposerState>,
    state: Res<CharacterPreviewState>,
    mut target: ResMut<CharacterPreviewTarget>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let active = is_characters_preview_active(&view_mode, &workspace_tab, &multi_window);
    let doc = if active {
        resolve_live_preview_doc(&state, &composer)
    } else {
        None
    };
    let kind = doc
        .as_ref()
        .map(|d| d.kind)
        .unwrap_or(state.active_actor_kind);

    let next = CharacterPreviewTarget {
        active,
        project_root: project.root.clone(),
        project_revision: state.target_project_revision,
        character_id: if active {
            state.selected_character.clone()
        } else {
            None
        },
        kind: if active { kind } else { ActorKind::Layered2d },
        doc,
        selected_poses: if active {
            state.selected_poses.clone()
        } else {
            Vec::new()
        },
        selected_motion: if active {
            state.selected_motion.clone()
        } else {
            None
        },
        backdrop: state.backdrop,
        paused: state.paused,
        replay_nonce: state.replay_nonce,
        orbit_yaw: state.orbit_yaw,
        orbit_pitch: state.orbit_pitch,
    };

    if *target != next {
        *target = next;
        if active {
            redraw.write(RequestRedraw);
        }
    }
}

/// Binds live [`VideoCharacterPreviewOutput`] / [`GltfCharacterPreviewOutput`] GPU render-target
/// handles onto `CharCanvasImage` and updates toolbar playback controls without ever removing
/// backend-owned textures from `Assets<Image>`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn sync_live_character_preview_canvas(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    panel_win: PanelWindowQuery,
    target: Res<CharacterPreviewTarget>,
    video_output: Res<VideoCharacterPreviewOutput>,
    gltf_output: Res<GltfCharacterPreviewOutput>,
    mut state: ResMut<CharacterPreviewState>,
    q_stage_computed: Query<&ComputedNode, With<CharStageViewport>>,
    mut q_img: Query<
        (&mut ImageNode, &mut Node),
        (
            With<CharCanvasImage>,
            Without<CharEmptyLabel>,
            Without<CharAnimControlsRow>,
        ),
    >,
    mut q_empty: Query<
        (&mut Text, &mut Node),
        (
            With<CharEmptyLabel>,
            Without<CharCanvasImage>,
            Without<CharAnimControlsRow>,
            Without<CharMetaLabel>,
            Without<CharPlayPauseIcon>,
        ),
    >,
    mut q_meta: Query<
        &mut Text,
        (
            With<CharMetaLabel>,
            Without<CharEmptyLabel>,
            Without<CharPlayPauseIcon>,
        ),
    >,
    mut q_anim_row: Query<
        &mut Node,
        (
            With<CharAnimControlsRow>,
            Without<CharCanvasImage>,
            Without<CharEmptyLabel>,
        ),
    >,
    mut q_play_icon: Query<
        &mut Text,
        (
            With<CharPlayPauseIcon>,
            Without<CharEmptyLabel>,
            Without<CharMetaLabel>,
        ),
    >,
) {
    let chars_active =
        is_characters_preview_active(&view_mode, &workspace_tab, &panel_win.multi);
    if !chars_active {
        return;
    }

    let is_animated = target.character_id.is_some()
        && matches!(target.kind, ActorKind::Video | ActorKind::Gltf);
    if let Ok(mut row_style) = q_anim_row.single_mut() {
        let desired = if is_animated {
            Display::Flex
        } else {
            Display::None
        };
        if row_style.display != desired {
            row_style.display = desired;
        }
    }
    if is_animated && let Ok(mut icon_txt) = q_play_icon.single_mut() {
        let desired = String::from(if state.paused {
            Icon::Play.unicode()
        } else {
            Icon::Pause.unicode()
        });
        if icon_txt.0 != desired {
            icon_txt.0 = desired;
        }
    }

    if !is_animated {
        return;
    }

    let name = state
        .active_display_name
        .as_deref()
        .or(target.character_id.as_deref())
        .unwrap_or("character");

    let (live_handle, live_size, meta_label, fallback_text) = match target.kind {
        ActorKind::Video => {
            let ready_handle = if video_output.size.x > 0 && video_output.size.y > 0 {
                video_output.handle.clone()
            } else {
                None
            };
            let disp = if video_output.source_size.x > 0 && video_output.source_size.y > 0 {
                video_output.source_size
            } else {
                video_output.size
            };
            let meta = if let Some(ref st) = video_output.status {
                format!("{name} · Video · {}", truncate_chars(st, 42))
            } else if disp.x > 0 && disp.y > 0 {
                let play_state = if target.paused {
                    "Paused"
                } else if video_output.playing {
                    "Playing"
                } else {
                    "Stopped"
                };
                if let Some(ref motion) = target.selected_motion {
                    format!(
                        "{name} · Video · {}×{} · {motion} · {play_state}",
                        disp.x, disp.y
                    )
                } else {
                    format!("{name} · Video · {}×{} · {play_state}", disp.x, disp.y)
                }
            } else {
                format!("{name} · Video")
            };
            let fallback = video_output
                .status
                .clone()
                .or_else(|| state.status_message.clone())
                .unwrap_or_else(|| "Loading video preview...".to_string());
            (ready_handle, video_output.size, meta, fallback)
        }
        ActorKind::Gltf => {
            let ready_handle =
                if !gltf_output.loading && gltf_output.size.x > 0 && gltf_output.size.y > 0 {
                    gltf_output.handle.clone()
                } else {
                    None
                };
            let disp = if gltf_output.source_size.x > 0 && gltf_output.source_size.y > 0 {
                gltf_output.source_size
            } else {
                gltf_output.size
            };
            let meta = if let Some(ref st) = gltf_output.status {
                format!("{name} · 3D glTF · {}", truncate_chars(st, 42))
            } else if let Some(ref doc) = target.doc {
                let cam = &doc.gltf.camera;
                let pause_suffix = if target.paused { " · Paused" } else { "" };
                if disp.x > 0 && disp.y > 0 {
                    format!(
                        "{name} · 3D glTF · {}×{} · dist={:.2} fov={:.0}°{pause_suffix}",
                        disp.x, disp.y, cam.distance, cam.fov_deg
                    )
                } else {
                    format!(
                        "{name} · 3D glTF · dist={:.2} fov={:.0}°{pause_suffix}",
                        cam.distance, cam.fov_deg
                    )
                }
            } else {
                format!("{name} · 3D glTF")
            };
            let fallback = gltf_output
                .status
                .clone()
                .or_else(|| {
                    gltf_output
                        .loading
                        .then(|| "Loading 3D glTF model...".to_string())
                })
                .or_else(|| state.status_message.clone())
                .unwrap_or_else(|| "Loading 3D glTF preview...".to_string());
            (ready_handle, gltf_output.size, meta, fallback)
        }
        ActorKind::Layered2d => return,
    };

    if let Some(handle) = live_handle {
        let char_changed = state.live_bound_character != target.character_id;
        let size_changed = state.canvas_size != live_size;
        let needs_layout = !state.live_auto_fitted
            || char_changed
            || (size_changed && state.fit_to_stage)
            || state.canvas_transform_dirty;

        state.canvas_size = live_size;
        state.canvas_has_image = true;
        state.live_bound_character = target.character_id.clone();

        if let Ok((mut img_node, mut img_style)) = q_img.single_mut() {
            if img_node.image != handle {
                img_node.image = handle;
            }
            if img_style.display != Display::Flex {
                img_style.display = Display::Flex;
            }
            if needs_layout {
                let (_, stage_size) = measure_stage_viewport(&q_stage_computed, &panel_win);
                let (disp_w, disp_h) = compute_display_dimensions(
                    live_size,
                    stage_size,
                    state.fit_to_stage,
                    state.zoom,
                );
                apply_canvas_image_relative_layout(&mut img_style, disp_w, disp_h, state.pan);
                state.live_auto_fitted = true;
            }
        }
        if let Ok((_, mut empty_style)) = q_empty.single_mut()
            && empty_style.display != Display::None
        {
            empty_style.display = Display::None;
        }
    } else {
        state.canvas_has_image = false;
        state.canvas_size = UVec2::ZERO;
        state.live_auto_fitted = false;
        if let Ok((_, mut img_style)) = q_img.single_mut()
            && img_style.display != Display::None
        {
            img_style.display = Display::None;
        }
        if let Ok((mut empty_txt, mut empty_style)) = q_empty.single_mut() {
            if empty_txt.0 != fallback_text {
                empty_txt.0 = fallback_text;
            }
            if empty_style.display != Display::Flex {
                empty_style.display = Display::Flex;
            }
        }
    }

    if let Ok(mut meta_txt) = q_meta.single_mut()
        && meta_txt.0 != meta_label
    {
        meta_txt.0 = meta_label;
    }
}

/// Smoothly animates Character Preview `zoom` and `pan` toward their targets at 60/120fps
/// without rebuilding the roster/pose/layers DOM trees, keeping the point under the cursor locked.
#[allow(clippy::too_many_arguments)]
pub(super) fn animate_character_canvas_transform(
    time: Res<Time>,
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    panel_win: PanelWindowQuery,
    mut state: ResMut<CharacterPreviewState>,
    q_stage_computed: Query<&ComputedNode, With<CharStageViewport>>,
    mut q_img: Query<&mut Node, With<CharCanvasImage>>,
    mut q_zoom_lbl: Query<&mut Text, With<CharZoomLabel>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let chars_active =
        is_characters_preview_active(&view_mode, &workspace_tab, &panel_win.multi);
    if !chars_active {
        return;
    }

    let (next_z, next_pan, animating) = step_coupled_preview_zoom(
        state.zoom,
        state.target_zoom,
        state.pan,
        state.target_pan,
        time.delta_secs(),
    );
    let moved = animating
        || (next_z - state.zoom).abs() > f32::EPSILON
        || (next_pan - state.pan).length_squared() > f32::EPSILON;

    if !moved && !state.canvas_transform_dirty {
        return;
    }

    state.zoom = next_z;
    state.pan = next_pan;
    if !animating && state.pending_fit_on_settle {
        state.fit_to_stage = true;
        state.pending_fit_on_settle = false;
    }
    state.canvas_transform_dirty = false;

    let (_, stage_size) = measure_stage_viewport(&q_stage_computed, &panel_win);

    if let Ok(mut img_style) = q_img.single_mut()
        && state.canvas_has_image
        && state.canvas_size.x > 0
        && state.canvas_size.y > 0
    {
        let (disp_w, disp_h) = compute_display_dimensions(
            state.canvas_size,
            stage_size,
            state.fit_to_stage,
            state.zoom,
        );
        apply_canvas_image_relative_layout(&mut img_style, disp_w, disp_h, state.pan);
    }

    if let Ok(mut zoom_txt) = q_zoom_lbl.single_mut() {
        let next_label = format_zoom_reset_label(&state);
        if zoom_txt.0 != next_label {
            zoom_txt.0 = next_label;
        }
    }

    if animating || moved {
        redraw.write(RequestRedraw);
    }
}
