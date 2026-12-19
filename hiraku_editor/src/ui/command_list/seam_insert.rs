use super::*;

pub(super) fn on_command_row_over(
    over: On<PointerOver>,
    time: Res<Time>,
    drag: Res<CommandDragState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut rows: Query<(&CommandRowButton, &mut BackgroundColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if drag.active.as_ref().is_some_and(|d| d.is_dragging) {
        return;
    }
    let entity = over.event_target();
    if let Ok((row, mut bg)) = rows.get_mut(entity) {
        if !row.selected && !row.playing {
            bg.0 = colors::ROW_HOVER;
        }
        seam.hovered_row = Some((entity, row.command_index, time.elapsed_secs_f64()));
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_command_row_out(
    out: On<PointerOut>,
    drag: Res<CommandDragState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut rows: Query<(&CommandRowButton, &mut BackgroundColor)>,
) {
    if drag.active.as_ref().is_some_and(|d| d.is_dragging) {
        return;
    }
    if let Ok((row, mut bg)) = rows.get_mut(out.event_target()) {
        if !row.selected && !row.playing {
            bg.0 = Color::NONE;
        }
        if seam
            .hovered_row
            .is_some_and(|(_, cmd_id, _)| cmd_id == row.command_index)
        {
            seam.hovered_row = None;
        }
    }
}

pub(super) fn on_seam_add_over(
    _: On<PointerOver>,
    mut seam: ResMut<CommandSeamAddState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    seam.seam_hovered = true;
    redraw.write(RequestRedraw);
}

pub(super) fn on_seam_add_out(
    _: On<PointerOut>,
    mut seam: ResMut<CommandSeamAddState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    seam.seam_hovered = false;
    redraw.write(RequestRedraw);
}

pub(super) fn on_seam_add_press(
    mut press: On<PointerPress>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_panel: Query<(&ComputedNode, &UiGlobalTransform), With<CommandListPanelRoot>>,
    mut seam: ResMut<CommandSeamAddState>,
    mut ctx_menu: ResMut<CommandContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some((_, cmd_id)) = seam.active_target {
        let anchor_local = windows
            .single()
            .ok()
            .and_then(Window::cursor_position)
            .and_then(|cursor| {
                q_panel.single().ok().map(|(comp, tf)| {
                    let inv = comp.inverse_scale_factor();
                    let size = comp.size() * inv;
                    let top_left = tf.translation * inv - size * 0.5;
                    Vec2::new((cursor.x - top_left.x - 100.0).max(8.0), cursor.y - top_left.y + 8.0)
                })
            })
            .unwrap_or(Vec2::new(24.0, 120.0));
        ctx_menu.open = Some(OpenCommandContextMenu::new(
            cmd_id,
            anchor_local,
            CommandMenuMode::InsertAfter,
        ));
        ctx_menu.last_bottom_append_click = None;
        seam.seam_hovered = false;
        seam.hovered_row = None;
        seam.alpha = 0.0;
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn update_command_seam_add_overlay(
    time: Res<Time>,
    project: Res<EditorProject>,
    drag: Res<CommandDragState>,
    ctx_menu: Res<CommandContextMenuState>,
    mut seam: ResMut<CommandSeamAddState>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_vp: Query<
        (&ComputedNode, &UiGlobalTransform),
        (With<CommandListScrollViewport>, Without<CommandRowButton>),
    >,
    q_rows: Query<
        (Entity, &CommandRowButton, &ComputedNode, &UiGlobalTransform),
        Without<CommandListScrollViewport>,
    >,
    mut q_overlay: Query<&mut Node, With<CommandSeamAddOverlay>>,
    mut q_line: Query<
        &mut BackgroundColor,
        (With<CommandSeamAddLine>, Without<CommandSeamAddButton>),
    >,
    mut q_btn: Query<
        (&mut BackgroundColor, &mut BorderColor),
        (With<CommandSeamAddButton>, Without<CommandSeamAddLine>),
    >,
    mut q_icon: Query<&mut TextColor, With<CommandSeamAddIcon>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(mut overlay_node) = q_overlay.single_mut() else {
        return;
    };
    let can_show = project.search_query.trim().is_empty()
        && drag.active.is_none()
        && ctx_menu.open.is_none();

    let last_cmd_id = project.active_doc().and_then(|doc| {
        doc.commands
            .iter()
            .rev()
            .find(|c| !doc.task_analysis.folded_consumer_cmds.contains_key(&c.id))
            .map(|c| c.id)
    });

    let Ok((vp_comp, vp_tf)) = q_vp.single() else {
        overlay_node.display = Display::None;
        return;
    };
    let vp_inv = vp_comp.inverse_scale_factor();
    let vp_size = vp_comp.size() * vp_inv;
    let vp_top_left_y = vp_tf.translation.y * vp_inv - vp_size.y * 0.5;
    let vp_h = vp_size.y;

    let resolve_row_bottom = |ent: Entity, cmd_id: usize| -> Option<(Entity, f32)> {
        let hit = q_rows
            .get(ent)
            .ok()
            .filter(|(_, r, _, _)| r.command_index == cmd_id)
            .or_else(|| q_rows.iter().find(|(_, r, _, _)| r.command_index == cmd_id));
        hit.and_then(|(found_ent, _, r_comp, r_tf)| {
            let r_inv = r_comp.inverse_scale_factor();
            let r_size = r_comp.size() * r_inv;
            if r_size.y <= 0.5 {
                return None;
            }
            let r_bottom_screen_y = r_tf.translation.y * r_inv + r_size.y * 0.5;
            Some((found_ent, r_bottom_screen_y - vp_top_left_y))
        })
    };

    let now = time.elapsed_secs_f64();
    let cursor_local_y = windows
        .single()
        .ok()
        .and_then(Window::cursor_position)
        .map(|cursor| cursor.y - vp_top_left_y);

    let mut target_alpha = 0.0f32;
    if can_show {
        if seam.seam_hovered && seam.active_target.is_some() {
            target_alpha = 1.0;
        } else if let Some((row_ent, cmd_id, enter_t)) = seam.hovered_row {
            // Never trigger on the very last visible command (keeps bottom always-on `+` bar).
            let is_last = last_cmd_id == Some(cmd_id);
            if !is_last {
                let dwell = now - enter_t;
                let resolved = resolve_row_bottom(row_ent, cmd_id);
                let near_bottom_seam = resolved
                    .zip(cursor_local_y)
                    .is_some_and(|((_, row_bottom_y), cy)| (row_bottom_y - cy).abs() <= 7.0);
                if dwell >= 0.35 || near_bottom_seam {
                    let target_ent = resolved.map(|(e, _)| e).unwrap_or(row_ent);
                    seam.active_target = Some((target_ent, cmd_id));
                    target_alpha = 1.0;
                } else {
                    // Keep waking gently until the 350ms dwell threshold completes.
                    redraw.write(RequestRedraw);
                }
            }
        }
    } else {
        seam.hovered_row = None;
        seam.seam_hovered = false;
    }

    let dt = time.delta_secs().clamp(0.001, 0.05);
    let rate = if target_alpha > seam.alpha { 9.5 } else { 12.0 };
    let next_alpha = if (target_alpha - seam.alpha).abs() < 0.015 {
        target_alpha
    } else {
        seam.alpha + (target_alpha - seam.alpha) * (1.0 - (-rate * dt).exp())
    };
    let alpha_changed = (next_alpha - seam.alpha).abs() > 0.001;
    seam.alpha = next_alpha;

    if seam.alpha <= 0.01 {
        if overlay_node.display != Display::None {
            overlay_node.display = Display::None;
            seam.active_target = None;
        }
        return;
    }

    let Some((target_ent, target_cmd_id)) = seam.active_target else {
        overlay_node.display = Display::None;
        return;
    };
    let Some((found_ent, row_bottom_local_y)) = resolve_row_bottom(target_ent, target_cmd_id) else {
        overlay_node.display = Display::None;
        return;
    };
    if found_ent != target_ent {
        seam.active_target = Some((found_ent, target_cmd_id));
    }
    // Center the 16px overlay squarely on the 2px gap directly below the row's true computed bottom.
    let seam_y = row_bottom_local_y + CMD_ROW_GAP * 0.5 - 8.0;
    if seam_y < -4.0 || seam_y > vp_h - 12.0 {
        overlay_node.display = Display::None;
        return;
    }

    overlay_node.display = Display::Flex;
    overlay_node.top = px(seam_y);
    let a = seam.alpha;
    let boost = if seam.seam_hovered { 1.0 } else { 0.85 };
    if let Ok(mut line_bg) = q_line.single_mut() {
        line_bg.0 = colors::ROW_SELECTED_BORDER.with_alpha(0.55 * a * boost);
    }
    if let Ok((mut btn_bg, mut btn_border)) = q_btn.single_mut() {
        btn_bg.0 = if seam.seam_hovered {
            Color::srgba(0.20, 0.28, 0.42, 0.98 * a)
        } else {
            Color::srgba(0.14, 0.16, 0.21, 0.94 * a)
        };
        *btn_border = BorderColor::all(colors::ROW_SELECTED_BORDER.with_alpha(0.85 * a * boost));
    }
    if let Ok(mut icon_col) = q_icon.single_mut() {
        icon_col.0 = colors::TEXT_PRIMARY.with_alpha(0.95 * a);
    }
    if alpha_changed {
        redraw.write(RequestRedraw);
    }
}
