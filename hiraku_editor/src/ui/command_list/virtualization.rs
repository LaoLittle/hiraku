use super::*;

pub(super) fn compute_max_scroll_y(total_rows: usize, pitch: f32, viewport_h: f32, extra_h: f32) -> f32 {
    let content_h = (total_rows as f32) * pitch + extra_h;
    (content_h - viewport_h).max(0.0)
}

pub(super) fn compute_virtual_window(
    total_rows: usize,
    scroll_y: f32,
    viewport_h: f32,
    pitch: f32,
) -> (usize, usize, usize) {
    if total_rows <= VIRTUALIZE_THRESHOLD {
        return (0, total_rows, 0);
    }
    let clamped_scroll = scroll_y.max(0.0);
    let bucket = ((clamped_scroll / pitch).floor() as usize) / VIRTUAL_BUCKET_ROWS;
    let anchor_row = bucket * VIRTUAL_BUCKET_ROWS;
    let visible_count = ((viewport_h / pitch).ceil() as usize) + VIRTUAL_BUCKET_ROWS + 4;
    let first = anchor_row
        .saturating_sub(VIRTUAL_OVERSCAN_ROWS)
        .min(total_rows);
    let last = (anchor_row + visible_count + VIRTUAL_OVERSCAN_ROWS).min(total_rows);
    (first, last, bucket)
}

fn active_list_metrics(
    project: &EditorProject,
    blocks: &[ScriptBlockSpan],
    declarations_expanded: bool,
    collapsed_blocks: &BTreeSet<usize>,
) -> (usize, f32, f32) {
    if !project.search_query.trim().is_empty() {
        return (26, CMD_ROW_PITCH, 48.0);
    }
    let Some(doc) = project.active_doc() else {
        return (0, CMD_ROW_PITCH, 0.0);
    };
    let analysis = &doc.task_analysis;
    let visible_count = count_visible_rows(
        &doc.commands,
        analysis,
        blocks,
        declarations_expanded,
        collapsed_blocks,
        project.selected_command,
    );
    // Bottom `+` bar: 26px height + 6px top margin + 8px bottom margin = 40px.
    (visible_count, CMD_ROW_PITCH, 40.0)
}

pub(super) fn effective_declarations_expanded(project: &EditorProject, declarations_expanded: bool) -> bool {
    declarations_expanded
        || project.active_doc().is_some_and(|doc| {
            leading_declaration_range(&doc.commands).is_some_and(|(s, e, _)| {
                project
                    .selected_command
                    .is_some_and(|sel| sel >= s && sel < e)
            })
        })
}

pub(super) fn cached_active_list_metrics(
    project: &EditorProject,
    sync: &mut CommandListSyncState,
) -> (usize, f32, f32) {
    let eff_decl = effective_declarations_expanded(project, sync.declarations_expanded);
    if sync.cached_metrics_valid
        && sync.cached_metrics_revision == project.content_revision
        && sync.cached_metrics_decl_expanded == eff_decl
        && sync.cached_metrics_fold_revision == sync.fold_revision
        && sync.cached_metrics_expand_ifs == project.expand_all_if_blocks
    {
        return sync.cached_metrics;
    }
    let blocks = ensure_cached_blocks(project, sync).to_vec();
    let metrics = active_list_metrics(
        project,
        &blocks,
        sync.declarations_expanded,
        &sync.collapsed_blocks,
    );
    sync.cached_metrics_valid = true;
    sync.cached_metrics_revision = project.content_revision;
    sync.cached_metrics_decl_expanded = eff_decl;
    sync.cached_metrics_fold_revision = sync.fold_revision;
    sync.cached_metrics_expand_ifs = project.expand_all_if_blocks;
    sync.cached_metrics = metrics;
    metrics
}

pub(super) fn count_visible_rows(
    commands: &[CommandItem],
    analysis: &TaskBindingAnalysis,
    blocks: &[ScriptBlockSpan],
    declarations_expanded: bool,
    collapsed_blocks: &BTreeSet<usize>,
    selected_command: Option<usize>,
) -> usize {
    let decl_range = leading_declaration_range(commands);
    let effective_expanded = declarations_expanded
        || decl_range.is_some_and(|(s, e, _)| {
            selected_command.is_some_and(|sel| sel >= s && sel < e)
        });
    let mut emitted_blocks = vec![false; blocks.len()];
    let mut count = 0usize;
    let mut idx = 0usize;
    while idx < commands.len() {
        if let Some((decl_start, decl_end, _)) = decl_range
            && idx == decl_start
        {
            count += 1;
            if !effective_expanded {
                idx = decl_end;
                continue;
            }
        }
        if !analysis.folded_consumer_cmds.contains_key(&idx) {
            if top_level_block_header_for_cmd(
                commands,
                idx,
                blocks,
                decl_range,
                &mut emitted_blocks,
            )
            .is_some()
            {
                count += 1;
            }
            count += 1;
            if let Some(end_cmd) =
                collapsed_structured_block_end(commands, idx, collapsed_blocks, selected_command)
            {
                idx = end_cmd;
                continue;
            }
        }
        idx += 1;
    }
    count
}

pub(super) fn handle_tab_bar_scroll(
    hover_map: Res<HoverMap>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    mut q_scroll: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<ScriptTabBarScrollArea>,
    >,
    q_container: Query<&ComputedNode, (With<ScriptTabBarContainer>, Without<ScriptTabBarScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let mut delta_x = 0.0f32;
    for ev in wheel.read() {
        let primary = if ev.x.abs() > f32::EPSILON {
            ev.x
        } else {
            ev.y
        };
        let step = match ev.unit {
            MouseScrollUnit::Line => primary * 36.0,
            MouseScrollUnit::Pixel => primary,
        };
        delta_x += step;
    }
    if delta_x.abs() < f32::EPSILON {
        return;
    }

    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&entity| {
            entity == scroll_entity
                || parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == scroll_entity)
        })
    });
    if !hovered {
        return;
    }

    let vp_w = scroll_computed.size().x * scroll_computed.inverse_scale_factor();
    let content_w = q_container
        .single()
        .ok()
        .map(|c| c.size().x * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll_x = (content_w - vp_w).max(0.0);
    let next_x = (scroll_pos.x - delta_x).clamp(0.0, max_scroll_x);
    if (next_x - scroll_pos.x).abs() > 0.01 {
        scroll_pos.x = next_x;
        redraw.write(RequestRedraw);
    }
}

/// Keeps the active script tab scrolled into view after tab-strip rebuilds and clamps stale scroll offsets.
pub(super) fn sync_active_tab_scroll(
    project: Res<EditorProject>,
    mut sync: ResMut<CommandListSyncState>,
    mut q_scroll: Query<
        (&UiGlobalTransform, &ComputedNode, &mut ScrollPosition),
        With<ScriptTabBarScrollArea>,
    >,
    q_container: Query<&ComputedNode, (With<ScriptTabBarContainer>, Without<ScriptTabBarScrollArea>)>,
    q_tabs: Query<
        (&ScriptTabButton, &UiGlobalTransform, &ComputedNode),
        (Without<ScriptTabBarScrollArea>, Without<ScriptTabBarContainer>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if sync.pending_tab_scroll_frames == 0 {
        return;
    }
    sync.pending_tab_scroll_frames -= 1;
    if sync.pending_tab_scroll_frames > 0 {
        redraw.write(RequestRedraw);
        return;
    }
    let Ok((vp_tf, vp_computed, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let inv = vp_computed.inverse_scale_factor();
    let vp_w = vp_computed.size().x * inv;
    let vp_left = vp_tf.translation.x * inv - vp_w * 0.5;
    let vp_right = vp_left + vp_w;
    let content_w = q_container
        .single()
        .ok()
        .map(|c| c.size().x * c.inverse_scale_factor())
        .unwrap_or(0.0);
    let max_scroll_x = (content_w - vp_w).max(0.0);
    let mut next_x = scroll_pos.x.clamp(0.0, max_scroll_x);

    if let Some(active) = project.active_tab.as_deref() {
        for (tab, tab_tf, tab_computed) in &q_tabs {
            if tab.path == active {
                let t_inv = tab_computed.inverse_scale_factor();
                let t_w = tab_computed.size().x * t_inv;
                let t_left = tab_tf.translation.x * t_inv - t_w * 0.5;
                let t_right = t_left + t_w;
                if t_left < vp_left {
                    next_x = (next_x - (vp_left - t_left) - 4.0).clamp(0.0, max_scroll_x);
                } else if t_right > vp_right {
                    next_x = (next_x + (t_right - vp_right) + 4.0).clamp(0.0, max_scroll_x);
                }
                break;
            }
        }
    }

    if (next_x - scroll_pos.x).abs() > 0.25 {
        scroll_pos.x = next_x;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn handle_command_list_scroll(
    hover_map: Res<HoverMap>,
    project: Res<EditorProject>,
    mut sync: ResMut<CommandListSyncState>,
    mut seam: ResMut<CommandSeamAddState>,
    mut wheel: MessageReader<MouseWheel>,
    parents: Query<&ChildOf>,
    q_viewport: Query<
        Entity,
        (
            With<CommandListScrollViewport>,
            Without<CommandListScrollArea>,
            Without<CommandListBody>,
        ),
    >,
    mut scroll_areas: Query<
        (Entity, &ComputedNode, &mut ScrollPosition),
        With<CommandListScrollArea>,
    >,
    q_body: Query<&ComputedNode, (With<CommandListBody>, Without<CommandListScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((scroll_entity, scroll_computed, mut scroll_pos)) = scroll_areas.single_mut() else {
        return;
    };
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        let step = match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
        delta_y += step;
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }

    let viewport_entity = q_viewport.single().ok();
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&entity| {
            entity == scroll_entity
                || viewport_entity == Some(entity)
                || parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == scroll_entity || viewport_entity == Some(anc))
        })
    });

    if hovered {
        let inv = scroll_computed.inverse_scale_factor();
        let viewport_h = (scroll_computed.size().y * inv - 12.0).max(120.0);
        let (total_rows, pitch, extra_h) = cached_active_list_metrics(&project, &mut sync);
        let computed_max = q_body
            .single()
            .ok()
            .filter(|b| b.size().y > 0.5)
            .map(|b| (b.size().y * b.inverse_scale_factor() - viewport_h).max(0.0));
        let estimated_max = compute_max_scroll_y(total_rows, pitch, viewport_h, extra_h);
        let max_scroll = if total_rows > VIRTUALIZE_THRESHOLD {
            estimated_max
        } else {
            computed_max.unwrap_or(estimated_max)
        };
        let next_y = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next_y - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next_y;
            seam.seam_hovered = false;
            seam.hovered_row = None;
            redraw.write(RequestRedraw);
        }
    }
}

/// Hides offscreen `CommandRowButton`s via `Visibility::Hidden` so scrolling normal scripts
/// never despawns/respawns entities while offscreen text glyphs skip `prepare_uinodes` / `clip_polygon`.
pub(super) fn cull_offscreen_command_rows(
    mut sync: ResMut<CommandListSyncState>,
    q_scroll: Query<(&ComputedNode, &ScrollPosition), With<CommandListScrollArea>>,
    mut q_rows: Query<(&CommandRowButton, &mut Visibility)>,
) {
    let Ok((computed, scroll_pos)) = q_scroll.single() else {
        return;
    };
    let viewport_h = computed.size().y * computed.inverse_scale_factor();
    if viewport_h <= 16.0 {
        return;
    }
    let row_count = q_rows.iter().len();
    if row_count == 0 {
        sync.last_cull_row_count = 0;
        return;
    }
    let scroll_y = scroll_pos.y.max(0.0);
    if (sync.last_cull_scroll_y - scroll_y).abs() < 4.0
        && (sync.last_cull_viewport_h - viewport_h).abs() < 4.0
        && sync.last_cull_row_count == row_count
    {
        return;
    }
    sync.last_cull_scroll_y = scroll_y;
    sync.last_cull_viewport_h = viewport_h;
    sync.last_cull_row_count = row_count;

    let margin = CMD_ROW_PITCH * 8.0;
    let vis_top = (scroll_y - margin).max(0.0);
    let vis_bot = scroll_y + viewport_h + margin;

    for (row, mut vis) in &mut q_rows {
        let row_top = (row.row_position as f32) * CMD_ROW_PITCH;
        let row_bot = row_top + CMD_ROW_HEIGHT;
        let desired = if row_bot >= vis_top && row_top <= vis_bot {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != desired {
            *vis = desired;
        }
    }
}
