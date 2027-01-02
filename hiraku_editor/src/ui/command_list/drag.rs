use super::*;
use bevy::ecs::system::SystemParam;

#[derive(SystemParam)]
pub(super) struct PausedJumpParams<'w> {
    playback: Option<Res<'w, ViewportPlaybackState>>,
    preview_req: MessageWriter<'w, PreviewLaunchRequest>,
}

pub(super) fn on_block_divider_press(
    mut press: On<PointerPress>,
    q_div: Query<&BlockDividerRow>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(div) = q_div.get(press.event_target()) {
        let active_path = project.active_tab.clone();
        let playing_line = active_path.as_deref().and_then(|script_path| {
            runtime_status.as_deref().and_then(|s| {
                (s.current_script.as_deref() == Some(script_path))
                    .then_some(s.current_line)
                    .flatten()
                    .filter(|&l| l >= div.start_line && l <= div.end_line)
            })
        });
        if let (Some(script_path), Some(line)) = (active_path.as_deref(), playing_line) {
            project.jump_to_playing_line(script_path, line);
        } else {
            project.select_command(Some(div.first_cmd_idx));
        }
        project.select_graph_node(Some(div.block_id.clone()));
        press.propagate(false);
    }
}

pub(super) fn on_command_block_fold_press(
    mut press: On<PointerPress>,
    q_toggle: Query<&CommandBlockFoldToggle>,
    mut sync: ResMut<CommandListSyncState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(toggle) = q_toggle.get(press.event_target()) {
        if !sync.collapsed_blocks.remove(&toggle.command_id) {
            sync.collapsed_blocks.insert(toggle.command_id);
        }
        sync.fold_revision = sync.fold_revision.wrapping_add(1);
        sync.cached_metrics_valid = false;
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

pub(super) fn on_declarations_drawer_toggle(
    mut press: On<PointerPress>,
    mut sync: ResMut<CommandListSyncState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    sync.declarations_expanded = !sync.declarations_expanded;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

pub(super) fn on_task_badge_jump_press(
    mut press: On<PointerPress>,
    badges: Query<&TaskBadgeJumpButton>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(badge) = badges.get(press.event_target()) {
        project.select_command(Some(badge.target_cmd_id));
        project.pending_scroll_to_command = Some(badge.target_cmd_id);
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_command_row_press(
    mut press: On<PointerPress>,
    rows: Query<&CommandRowButton>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_panel: Query<(&ComputedNode, &UiGlobalTransform), With<CommandListPanelRoot>>,
    time: Res<Time>,
    mut jump: PausedJumpParams,
    mut sync: ResMut<CommandListSyncState>,
    mut drag: ResMut<CommandDragState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut project: ResMut<EditorProject>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(row) = rows.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Secondary {
        drag.active = None;
        drag.pending_paused_jump = None;
        seam.hovered_row = None;
        seam.seam_hovered = false;
        seam.alpha = 0.0;
        project.select_command(Some(row.command_index));
        let anchor_local = windows
            .single()
            .ok()
            .and_then(Window::cursor_position)
            .and_then(|cursor| {
                q_panel.single().ok().map(|(comp, tf)| {
                    let inv = comp.inverse_scale_factor();
                    let size = comp.size() * inv;
                    let top_left = tf.translation * inv - size * 0.5;
                    cursor - top_left
                })
            })
            .unwrap_or(Vec2::new(24.0, 80.0));
        ctx_menu.open = Some(OpenCommandContextMenu::new(
            row.command_index,
            anchor_local,
            CommandMenuMode::Actions,
        ));
        redraw.write(RequestRedraw);
        press.propagate(false);
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    ctx_menu.open = None;
    {
        let now = time.elapsed_secs_f64();
        let is_double_click = sync
            .last_row_click
            .is_some_and(|(prev_idx, prev_t)| prev_idx == row.command_index && (now - prev_t) < 0.36);

        let is_paused = jump.playback.as_deref().is_some_and(|p| p.paused);
        let playable_jump_target = project.active_tab.clone().and_then(|path| {
            let doc = project.documents.get(&path)?;
            if doc.is_ui_script || crate::model::graph::is_library_module(&doc.source) {
                return None;
            }
            let target_line = doc.commands.get(row.command_index).map(|c| c.line);
            Some((path, target_line))
        });

        project.select_command(Some(row.command_index));
        if is_double_click {
            sync.last_row_click = None;
            drag.active = None;
            drag.pending_paused_jump = None;
            if let Some((path, target_line)) = playable_jump_target {
                jump.preview_req.write(PreviewLaunchRequest {
                    origin_project_root: project.root.clone(),
                    origin_project_epoch: project.session_id,
                    script_path: Some(path),
                    target_line,
                    preserve_pause: is_paused,
                });
            }
        } else {
            sync.last_row_click = Some((row.command_index, now));
            drag.pending_paused_jump = if is_paused {
                playable_jump_target
            } else {
                None
            };
            if project.search_query.trim().is_empty()
                && let Some(cursor_pos) = windows.single().ok().and_then(Window::cursor_position)
                && let Some(doc) = project.active_doc()
                && doc.parse_error.is_none()
                && let Some((siblings, from_pos)) =
                    movable_sibling_indices(&doc.source, &doc.commands, row.command_index)
            {
                let blocks = ensure_cached_blocks(&project, &mut sync).to_vec();
                let doc = project.active_doc().unwrap();
                let analysis = &doc.task_analysis;
                let visible_rows = build_visible_rows(
                    &doc.commands,
                    analysis,
                    &blocks,
                    sync.declarations_expanded,
                    &sync.collapsed_blocks,
                    project.selected_command,
                );
                // Single O(N) two-pointer sweep: both `siblings` and `visible_rows` are monotonic.
                let mut slot_boundaries = Vec::with_capacity(siblings.len() + 1);
                let mut vis_cursor = 0usize;
                let mut advance_to = |cmd_idx: usize| -> usize {
                    while vis_cursor < visible_rows.len() {
                        if let VisibleRow::Command(c) = visible_rows[vis_cursor]
                            && c >= cmd_idx
                        {
                            return vis_cursor;
                        }
                        vis_cursor += 1;
                    }
                    visible_rows.len()
                };
                for &s in &siblings {
                    slot_boundaries.push(advance_to(s));
                }
                if let Some(&last_sib) = siblings.last() {
                    let end_cmd = command_subtree_end(&doc.commands, last_sib);
                    slot_boundaries.push(advance_to(end_cmd));
                }
                let item = &doc.commands[row.command_index];
                drag.active = Some(ActiveCommandDrag {
                    source_tab: project.active_tab.clone().unwrap_or_default(),
                    source_cmd_id: row.command_index,
                    source_subtree_end: command_subtree_end(&doc.commands, row.command_index),
                    source_indent: item.indent,
                    from_sibling_pos: from_pos,
                    slot_boundaries,
                    press_cursor_logical: cursor_pos,
                    is_dragging: false,
                    target_slot: None,
                    summary: item.summary.clone(),
                    accent: command_accent(item.kind),
                });
            } else {
                drag.active = None;
            }
        }
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn update_command_list_drag(
    time: Res<Time>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut jump: PausedJumpParams,
    mut project: ResMut<EditorProject>,
    mut sync: ResMut<CommandListSyncState>,
    mut drag: ResMut<CommandDragState>,
    q_viewport: Query<(&UiGlobalTransform, &ComputedNode), With<CommandListScrollViewport>>,
    mut q_scroll: Query<&mut ScrollPosition, With<CommandListScrollArea>>,
    mut q_indicator: Query<
        &mut Node,
        (
            With<CommandDropIndicator>,
            Without<CommandDragGhost>,
            Without<CommandRowButton>,
        ),
    >,
    mut q_ghost: Query<
        (&mut Node, &mut BorderColor),
        (
            With<CommandDragGhost>,
            Without<CommandDropIndicator>,
            Without<CommandRowButton>,
        ),
    >,
    mut q_ghost_dot: Query<
        &mut BackgroundColor,
        (
            With<CommandDragGhostDot>,
            Without<CommandRowButton>,
            Without<CommandDragGhost>,
        ),
    >,
    mut q_ghost_text: Query<&mut Text, With<CommandDragGhostText>>,
    mut q_rows: Query<
        (&CommandRowButton, &mut BackgroundColor, &mut BorderColor),
        (Without<CommandDragGhost>, Without<CommandDragGhostDot>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let restore_rows =
        |q_rows: &mut Query<
            (&CommandRowButton, &mut BackgroundColor, &mut BorderColor),
            (Without<CommandDragGhost>, Without<CommandDragGhostDot>),
        >| {
            for (row, mut bg, mut border) in q_rows.iter_mut() {
                bg.0 = if row.selected {
                    colors::ROW_SELECTED_BG
                } else if row.playing {
                    colors::ROW_PLAYING_BG
                } else {
                    Color::NONE
                };
                *border = BorderColor::all(if row.playing {
                    colors::ROW_PLAYING_BORDER
                } else if row.selected {
                    colors::ROW_SELECTED_BORDER
                } else {
                    Color::NONE
                });
            }
        };

    let hide_overlays =
        |q_indicator: &mut Query<
            &mut Node,
            (
                With<CommandDropIndicator>,
                Without<CommandDragGhost>,
                Without<CommandRowButton>,
            ),
        >,
         q_ghost: &mut Query<
            (&mut Node, &mut BorderColor),
            (
                With<CommandDragGhost>,
                Without<CommandDropIndicator>,
                Without<CommandRowButton>,
            ),
        >| {
            if let Ok(mut ind) = q_indicator.single_mut()
                && ind.display != Display::None
            {
                ind.display = Display::None;
            }
            if let Ok((mut ghost, _)) = q_ghost.single_mut()
                && ghost.display != Display::None
            {
                ghost.display = Display::None;
            }
        };

    if drag.active.is_none() {
        hide_overlays(&mut q_indicator, &mut q_ghost);
        // Consume a pending paused jump on release regardless of the current pause state
        // (so a stale request can never fire later), then dispatch only if still paused.
        // The `is_some()` guard keeps idle frames from mutably dereferencing `drag`.
        if !mouse.pressed(MouseButton::Left)
            && drag.pending_paused_jump.is_some()
            && let Some((path, target_line)) = drag.pending_paused_jump.take()
            && jump.playback.as_deref().is_some_and(|p| p.paused)
        {
            jump.preview_req.write(PreviewLaunchRequest {
                origin_project_root: project.root.clone(),
                origin_project_epoch: project.session_id,
                script_path: Some(path),
                target_line,
                preserve_pause: true,
            });
            redraw.write(RequestRedraw);
        }
        return;
    }

    let CommandDragState {
        active: drag_active,
        pending_paused_jump,
    } = &mut *drag;
    let Some(active) = drag_active.as_mut() else {
        return;
    };

    let cancelled = keys.just_pressed(KeyCode::Escape)
        || mouse.just_pressed(MouseButton::Right)
        || !project.search_query.trim().is_empty()
        || project.active_tab.as_deref() != Some(active.source_tab.as_str());
    if cancelled {
        let was_dragging = active.is_dragging;
        *drag_active = None;
        *pending_paused_jump = None;
        hide_overlays(&mut q_indicator, &mut q_ghost);
        if was_dragging {
            restore_rows(&mut q_rows);
            redraw.write(RequestRedraw);
        }
        return;
    }

    let cursor_pos = windows.single().ok().and_then(Window::cursor_position);

    if !active.is_dragging {
        if !mouse.pressed(MouseButton::Left) {
            *drag_active = None;
            if let Some((path, target_line)) = pending_paused_jump.take()
                && jump.playback.as_deref().is_some_and(|p| p.paused)
            {
                jump.preview_req.write(PreviewLaunchRequest {
                    origin_project_root: project.root.clone(),
                    origin_project_epoch: project.session_id,
                    script_path: Some(path),
                    target_line,
                    preserve_pause: true,
                });
                redraw.write(RequestRedraw);
            }
            return;
        }
        let Some(cursor) = cursor_pos else {
            return;
        };
        if (cursor - active.press_cursor_logical).length() < 5.0 {
            return;
        }
        active.is_dragging = true;
        *pending_paused_jump = None;
        sync.last_row_click = None;
        if let Ok(mut text) = q_ghost_text.single_mut() {
            text.0 = truncate_display(&active.summary, 42);
        }
        if let Ok(mut dot_bg) = q_ghost_dot.single_mut() {
            dot_bg.0 = active.accent;
        }
        if let Ok((_, mut ghost_border)) = q_ghost.single_mut() {
            *ghost_border = BorderColor::all(active.accent.with_alpha(0.75));
        }
        for (row, mut bg, mut border) in &mut q_rows {
            if row.command_index >= active.source_cmd_id
                && row.command_index < active.source_subtree_end
            {
                bg.0 = Color::srgba(0.18, 0.22, 0.28, 0.35);
                *border = BorderColor::all(colors::PANEL_BORDER.with_alpha(0.6));
            }
        }
    }

    if let (Some(cursor), Ok((vp_tf, vp_computed)), Ok(mut scroll_pos)) =
        (cursor_pos, q_viewport.single(), q_scroll.single_mut())
    {
        let inv = vp_computed.inverse_scale_factor();
        let vp_size = vp_computed.size() * inv;
        let vp_top_left = vp_tf.translation * inv - vp_size * 0.5;
        let cursor_local_y = cursor.y - vp_top_left.y;

        // Smooth edge auto-scroll when dragging near the top or bottom of the list viewport.
        let edge_zone = 28.0f32;
        let (total_rows, pitch, extra_h) = cached_active_list_metrics(&project, &mut sync);
        let max_scroll = compute_max_scroll_y(total_rows, pitch, (vp_size.y - 12.0).max(120.0), extra_h);
        if cursor_local_y < edge_zone && scroll_pos.y > 0.0 {
            let factor = ((edge_zone - cursor_local_y.max(0.0)) / edge_zone).clamp(0.15, 1.0);
            scroll_pos.y = (scroll_pos.y - factor * 340.0 * time.delta_secs()).max(0.0);
        } else if cursor_local_y > vp_size.y - edge_zone && scroll_pos.y < max_scroll {
            let factor = ((cursor_local_y.min(vp_size.y) - (vp_size.y - edge_zone)) / edge_zone)
                .clamp(0.15, 1.0);
            scroll_pos.y = (scroll_pos.y + factor * 340.0 * time.delta_secs()).min(max_scroll);
        }

        if let Ok((mut ghost_node, _)) = q_ghost.single_mut() {
            ghost_node.display = Display::Flex;
            let max_top = (vp_size.y - CMD_ROW_HEIGHT - 2.0).max(2.0);
            ghost_node.top = px((cursor_local_y - CMD_ROW_HEIGHT * 0.5).clamp(2.0, max_top));
        }

        let content_y = (cursor_local_y - 6.0) + scroll_pos.y;
        let cursor_row_f = content_y / CMD_ROW_PITCH;
        if let Some((best_slot, &boundary_row)) =
            active.slot_boundaries.iter().enumerate().min_by(|(_, a), (_, b)| {
                let da = (**a as f32 - cursor_row_f).abs();
                let db = (**b as f32 - cursor_row_f).abs();
                da.total_cmp(&db)
            })
        {
            let is_noop =
                best_slot == active.from_sibling_pos || best_slot == active.from_sibling_pos + 1;
            active.target_slot = (!is_noop).then_some(best_slot);

            if let Ok(mut ind) = q_indicator.single_mut() {
                if !is_noop {
                    let line_y = 6.0 + (boundary_row as f32) * CMD_ROW_PITCH - scroll_pos.y - 2.0;
                    if line_y >= -4.0 && line_y <= vp_size.y + 4.0 {
                        ind.display = Display::Flex;
                        ind.left = px(6.0 + (active.source_indent as f32) * 16.0);
                        ind.top = px(line_y);
                    } else {
                        ind.display = Display::None;
                    }
                } else {
                    ind.display = Display::None;
                }
            }
        }
    }

    redraw.write(RequestRedraw);

    if !mouse.pressed(MouseButton::Left) {
        let finished = drag.active.take();
        hide_overlays(&mut q_indicator, &mut q_ghost);
        let committed = finished.and_then(|d| {
            d.target_slot
                .map(|slot| project.reorder_command_to_slot(d.source_cmd_id, slot))
        });
        if !committed.unwrap_or(false) {
            restore_rows(&mut q_rows);
        }
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_bottom_append_over(
    over: On<PointerOver>,
    mut q: Query<(&mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((mut bg, mut border)) = q.get_mut(over.event_target()) {
        bg.0 = colors::ROW_HOVER;
        *border = BorderColor::all(colors::ROW_SELECTED_BORDER);
    }
}

pub(super) fn on_bottom_append_out(
    out: On<PointerOut>,
    mut q: Query<(&mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((mut bg, mut border)) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
        *border = BorderColor::all(colors::PANEL_BORDER);
    }
}

/// Gently pulses the warm amber outline on the currently playing Command List row
/// at ~30 Hz ONLY while runtime playback is actively running and the panel & window are visible/focused.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn animate_playing_command_pulse(
    view_mode: Option<Res<crate::ui::start_screen::AppViewMode>>,
    workspace_tab: Option<Res<WorkbenchWorkspaceTab>>,
    layout: Option<Res<crate::layout::EditorLayoutState>>,
    multi_window: Option<Res<crate::ui::multi_window::MultiWindowManager>>,
    playback: Option<Res<ViewportPlaybackState>>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    time: Res<Time>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_panel: Query<(Option<&Node>, Option<&Visibility>), With<CommandListPanelRoot>>,
    mut rows: Query<(&CommandRowButton, Option<&Visibility>, &mut BorderColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut last_tick: Local<Option<f32>>,
) {
    if view_mode.as_deref() == Some(&crate::ui::start_screen::AppViewMode::Hub) {
        return;
    }
    if workspace_tab
        .as_deref()
        .is_some_and(|tab| *tab != WorkbenchWorkspaceTab::Story)
    {
        return;
    }
    let vp_detached = multi_window
        .as_deref()
        .is_some_and(|mw| mw.is_detached(crate::ui::multi_window::DetachablePanel::GameViewport));
    if layout
        .as_deref()
        .is_some_and(|l| !vp_detached && l.viewport_maximized)
    {
        return;
    }
    for (node, vis) in &q_panel {
        if node.is_some_and(|n| n.display == Display::None) || vis == Some(&Visibility::Hidden) {
            return;
        }
    }
    let actively_playing = playback.as_deref().is_none_or(|p| !p.paused)
        && !runtime_status
            .as_deref()
            .is_some_and(RuntimeControlStatus::is_switch_quarantined);
    if !actively_playing {
        let static_playing = BorderColor::all(colors::ROW_PLAYING_BORDER);
        for (row, _, mut border) in &mut rows {
            if row.playing && *border != static_playing {
                *border = static_playing;
            }
        }
        return;
    }
    let focused = windows.single().is_ok_and(|w| w.visible && w.focused);
    if !focused {
        return;
    }
    let now = time.elapsed_secs();
    if last_tick.is_some_and(|prev| now >= prev && (now - prev) < (1.0 / 30.0)) {
        return;
    }
    let pulse = 0.72 + 0.28 * (now * 3.0).sin();
    let mut has_playing = false;
    for (row, vis, mut border) in &mut rows {
        if vis == Some(&Visibility::Hidden) {
            continue;
        }
        if row.playing {
            has_playing = true;
            let c = colors::ROW_PLAYING_BORDER.to_srgba();
            *border = BorderColor::all(Color::srgba(
                (c.red * (0.85 + 0.20 * pulse)).min(1.0),
                (c.green * (0.85 + 0.20 * pulse)).min(1.0),
                (c.blue * (0.85 + 0.20 * pulse)).min(1.0),
                0.76 + 0.24 * pulse,
            ));
        }
    }
    if has_playing {
        *last_tick = Some(now);
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_search_hit_press(
    mut press: On<PointerPress>,
    hits: Query<&SearchResultRow>,
    playback: Option<Res<ViewportPlaybackState>>,
    mut project: ResMut<EditorProject>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(hit) = hits.get(press.event_target()) {
        if let Some(idx) = hit.command_index {
            project.open_script(&hit.path);
            project.select_command(Some(idx));
            if playback.as_deref().is_some_and(|p| p.paused)
                && let Some(doc) = project.documents.get(&hit.path)
                && !doc.is_ui_script
                && !crate::model::graph::is_library_module(&doc.source)
            {
                let target_line = doc.commands.get(idx).map(|c| c.line).or(hit.line);
                preview_req.write(PreviewLaunchRequest {
                    origin_project_root: project.root.clone(),
                    origin_project_epoch: project.session_id,
                    script_path: Some(hit.path.clone()),
                    target_line,
                    preserve_pause: true,
                });
            }
        } else {
            project.focus_playing(&hit.path, hit.line);
        }
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_bottom_append_press(
    mut press: On<PointerPress>,
    time: Res<Time>,
    q_panel: Query<(&ComputedNode, &UiGlobalTransform), (With<CommandListPanelRoot>, Without<BottomAppendBar>)>,
    q_bar: Query<(&ComputedNode, &UiGlobalTransform), (With<BottomAppendBar>, Without<CommandListPanelRoot>)>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut project: ResMut<EditorProject>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    const DOUBLE_CLICK_SECS: f64 = 0.38;
    let now = time.elapsed_secs_f64();

    if ctx_menu
        .last_bottom_append_click
        .is_some_and(|prev| now - prev <= DOUBLE_CLICK_SECS)
    {
        ctx_menu.last_bottom_append_click = None;
        ctx_menu.open = None;
        project.append_command(NewCommandPreset::Dialogue);
        redraw.write(RequestRedraw);
        return;
    }

    if ctx_menu
        .open
        .as_ref()
        .is_some_and(|m| m.mode == CommandMenuMode::Append)
    {
        ctx_menu.open = None;
        ctx_menu.last_bottom_append_click = None;
        redraw.write(RequestRedraw);
        return;
    }
    ctx_menu.last_bottom_append_click = Some(now);

    let est_w = 304.0;
    let est_h = 340.0;
    let anchor_local = q_panel
        .single()
        .ok()
        .and_then(|(p_comp, p_tf)| {
            let p_inv = p_comp.inverse_scale_factor();
            let p_size = p_comp.size() * p_inv;
            let p_tl = p_tf.translation * p_inv - p_size * 0.5;
            q_bar.get(press.event_target()).ok().map(|(b_comp, b_tf)| {
                let b_inv = b_comp.inverse_scale_factor();
                let b_size = b_comp.size() * b_inv;
                let b_center = b_tf.translation * b_inv;
                let bar_top_local = (b_center.y - b_size.y * 0.5) - p_tl.y;
                let bar_bot_local = (b_center.y + b_size.y * 0.5) - p_tl.y;
                let x = ((b_center.x - p_tl.x) - est_w * 0.5)
                    .clamp(6.0, (p_size.x - est_w - 6.0).max(6.0));
                // Place cleanly above the bottom `+` bar when room allows, or below it on short
                // scripts, so the `+` bar itself stays uncovered for a quick double-click.
                let y = if bar_top_local >= est_h + 12.0 {
                    bar_top_local - est_h - 6.0
                } else {
                    bar_bot_local + 6.0
                };
                Vec2::new(x, y)
            })
        })
        .unwrap_or(Vec2::new(16.0, 80.0));

    ctx_menu.open = Some(OpenCommandContextMenu::new(
        0,
        anchor_local,
        CommandMenuMode::Append,
    ));
    redraw.write(RequestRedraw);
}
