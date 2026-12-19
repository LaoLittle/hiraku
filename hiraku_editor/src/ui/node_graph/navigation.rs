use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::ui_widgets::Activate;
use bevy::window::RequestRedraw;
use crate::model::{EditorProject, GraphScope};
use crate::model::graph::nested_story_folder;
use crate::theme::colors;
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use crate::ui::quick_jump::{CreateModalState, suggest_next_folder_path, suggest_next_script_path};
use hiraku_engine::runtime_control::RuntimeControlStatus;
use super::{MAX_ZOOM, MIN_ZOOM};
use super::components::{
    BlockTaskChipButton, BreadcrumbFolderButton, FolderScriptItem, GraphNodeAnim, GraphNodeCard,
    GraphPortalBadge, GraphRerouteDot, GraphViewport, GraphWirePortalPill,
};
use super::rebuild::active_display_graph;
use super::state::{ContextMenuTarget, GraphCanvasView, GraphContextMenuState};

pub(super) fn on_new_script_node(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let target_folder = match &project.graph_scope {
        GraphScope::Folder(folder) => Some(folder.clone()),
        GraphScope::Script(path) => nested_story_folder(path),
        GraphScope::Root => None,
    };
    let suggested = suggest_next_script_path(&project, target_folder.as_deref());
    create_modal.open_for_script(suggested, None);
}

pub(super) fn on_new_folder_node(
    _: On<Activate>,
    project: Res<EditorProject>,
    mut create_modal: ResMut<CreateModalState>,
) {
    let parent_folder = match &project.graph_scope {
        GraphScope::Folder(folder) => Some(folder.clone()),
        _ => None,
    };
    let suggested = suggest_next_folder_path(&project, parent_folder.as_deref());
    create_modal.open_for_folder(suggested, None);
}

pub(super) fn on_auto_layout_clicked(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.auto_layout_graph();
}

pub(super) fn on_toggle_call_wires(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.show_call_wires = !project.show_call_wires;
    project.session_dirty = true;
    let state = if project.show_call_wires { "shown" } else { "hidden" };
    project.log_info(format!("Graph call wires {state}"));
    project.bump_graph();
}

pub(super) fn on_toggle_expand_ifs(_: On<Activate>, mut project: ResMut<EditorProject>) {
    project.expand_all_if_blocks = !project.expand_all_if_blocks;
    project.session_dirty = true;
    let state = if project.expand_all_if_blocks {
        "expanded (all ifs)"
    } else {
        "compact (micro ifs folded)"
    };
    project.log_info(format!("Script CFG mode: {state}"));
    project.bump_graph();
}

pub(super) fn on_zoom_in(
    _: On<Activate>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    let old_zoom = view.target_zoom;
    let new_zoom = (old_zoom * 1.20).clamp(MIN_ZOOM, MAX_ZOOM);
    zoom_around_anchor(&mut view, &q_vp, None, old_zoom, new_zoom);
}

pub(super) fn on_zoom_out(
    _: On<Activate>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    let old_zoom = view.target_zoom;
    let new_zoom = (old_zoom / 1.20).clamp(MIN_ZOOM, MAX_ZOOM);
    zoom_around_anchor(&mut view, &q_vp, None, old_zoom, new_zoom);
}

pub(super) fn zoom_around_anchor(
    view: &mut GraphCanvasView,
    q_vp: &Query<&ComputedNode, With<GraphViewport>>,
    anchor_override: Option<Vec2>,
    old_zoom: f32,
    new_zoom: f32,
) {
    if (new_zoom - old_zoom).abs() <= f32::EPSILON {
        return;
    }
    let vp_logical = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));
    let anchor = anchor_override.unwrap_or(vp_logical * 0.5);
    let world_anchor = (anchor - view.target_offset) / old_zoom.max(MIN_ZOOM);
    view.target_zoom = new_zoom;
    view.target_offset = anchor - world_anchor * new_zoom;
}

pub(super) fn on_zoom_reset(_: On<Activate>, mut view: ResMut<GraphCanvasView>) {
    view.target_zoom = 1.0;
    view.target_offset = Vec2::new(24.0, 20.0);
}

pub(super) fn on_fit_graph(
    _: On<Activate>,
    project: Res<EditorProject>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
) {
    let graph = active_display_graph(&project);
    if graph.nodes.is_empty() {
        return;
    }
    let mut min_pt = Vec2::splat(f32::MAX);
    let mut max_pt = Vec2::splat(f32::MIN);
    for node in &graph.nodes {
        min_pt = min_pt.min(node.position);
        max_pt = max_pt.max(node.position + Vec2::new(240.0, 160.0));
    }
    let bounds = (max_pt - min_pt).max(Vec2::splat(100.0));
    let vp_size = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));
    let scale_x = (vp_size.x - 48.0) / bounds.x;
    let scale_y = (vp_size.y - 48.0) / bounds.y;
    view.target_zoom = scale_x.min(scale_y).clamp(MIN_ZOOM, 1.25);
    let center_world = (min_pt + max_pt) * 0.5;
    view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
}

pub(super) fn on_locate_playing(
    _: On<Activate>,
    time: Res<Time>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let now = time.elapsed_secs_f64();
    let is_double_click = view
        .last_locate_click
        .is_some_and(|prev_t| (now - prev_t) < 0.42);
    view.last_locate_click = if is_double_click { None } else { Some(now) };

    let vp_size = q_vp
        .single()
        .map(|c| c.size() * c.inverse_scale_factor())
        .unwrap_or(Vec2::new(720.0, 340.0));

    let rt_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.clone());
    let rt_line = runtime_status.as_deref().and_then(|s| s.current_line);

    if is_double_click {
        let Some(target_script) = rt_script.or_else(|| project.active_tab.clone()) else {
            return;
        };
        let target_line = if runtime_status
            .as_deref()
            .and_then(|s| s.current_script.as_deref())
            == Some(target_script.as_str())
        {
            rt_line
        } else {
            project.selected_command_item().map(|c| c.line)
        };
        project.enter_script_scope(target_script.clone());
        if let Some(line) = target_line {
            project.jump_to_playing_line(&target_script, line);
        }
        let graph = active_display_graph(&project);
        let target_node = target_line
            .and_then(|l| graph.block_for_line(l).and_then(|id| graph.node(id)))
            .or_else(|| graph.nodes.first());
        if let Some(node) = target_node {
            let node_id = node.id.clone();
            let center_world = node.position + Vec2::new(118.0, 64.0);
            view.target_zoom = 1.05;
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            project.select_graph_node(Some(node_id));
            redraw.write(RequestRedraw);
        }
        return;
    }

    // Single-click: same-level smart locate of the currently executing unit:
    // - Script(cur): if playing script differs, switch directly to playing script's Script CFG & focus its playing block.
    // - Folder(cur): if playing script lives in a different folder, switch directly to that folder & focus the script
    //   (or step out to Root if the playing script is a top-level script).
    // - Root: focus the top-level Folder or Script containing the playing script.
    let current_scope = project.graph_scope.clone();
    match current_scope {
        GraphScope::Script(scope_script) => {
            let target_script = if let Some(playing) = rt_script.as_ref()
                && playing != &scope_script
                && project.documents.contains_key(playing)
                && !project.is_ui_script(playing)
            {
                project.enter_script_scope(playing.clone());
                playing.clone()
            } else {
                scope_script
            };
            let is_playing_script = rt_script.as_deref() == Some(target_script.as_str());
            if is_playing_script && let Some(line) = rt_line {
                project.jump_to_playing_line(&target_script, line);
            }
            let graph = active_display_graph(&project);
            let target_node = if is_playing_script
                && let Some(line) = rt_line
                && let Some(block_id) = graph.block_for_line(line)
            {
                graph.node(block_id)
            } else if project.active_tab.as_deref() == Some(target_script.as_str())
                && let Some(sel_line) = project.selected_command_item().map(|c| c.line)
                && let Some(block_id) = graph.block_for_line(sel_line)
            {
                graph.node(block_id)
            } else {
                graph.nodes.first()
            };
            if let Some(node) = target_node {
                let node_id = node.id.clone();
                let center_world = node.position + Vec2::new(118.0, 80.0);
                view.target_zoom = view.target_zoom.clamp(0.85, 1.15);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                project.select_graph_node(Some(node_id));
                redraw.write(RequestRedraw);
            }
        }
        GraphScope::Folder(cur_folder) => {
            if let Some(playing) = rt_script.as_ref() {
                match nested_story_folder(playing) {
                    Some(playing_folder) if playing_folder != cur_folder => {
                        project.enter_folder_scope(playing_folder);
                    }
                    None => {
                        project.graph_scope = GraphScope::Root;
                        project.log_info("Graph scope: Home");
                        project.session_dirty = true;
                        project.bump_graph();
                    }
                    _ => {}
                }
            }
            let graph = active_display_graph(&project);
            let lookup_script = rt_script.as_deref().or(project.active_tab.as_deref());
            let target_node = lookup_script
                .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                .or_else(|| {
                    project
                        .active_tab
                        .as_deref()
                        .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                });
            if let Some(node) = target_node {
                let node_id = node.id.clone();
                let center_world = node.position + Vec2::new(118.0, 72.0);
                view.target_zoom = view.target_zoom.clamp(0.85, 1.15);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                project.select_graph_node(Some(node_id));
                redraw.write(RequestRedraw);
            }
        }
        GraphScope::Root => {
            let graph = active_display_graph(&project);
            let lookup_script = rt_script.as_deref().or(project.active_tab.as_deref());
            let target_node = lookup_script
                .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                .or_else(|| {
                    project
                        .active_tab
                        .as_deref()
                        .and_then(|s| graph.node_for_script(s).and_then(|id| graph.node(id)))
                });
            if let Some(node) = target_node {
                let node_id = node.id.clone();
                let center_world = node.position + Vec2::new(118.0, 72.0);
                view.target_zoom = view.target_zoom.clamp(0.85, 1.15);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                project.select_graph_node(Some(node_id));
                redraw.write(RequestRedraw);
            }
        }
    }
}

pub(super) fn on_viewport_press(
    press: On<PointerPress>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    match press.button {
        PointerButton::Primary | PointerButton::Middle => {
            menu.close();
            view.expanded_portal_target = None;
            view.hovered_portal_channel = None;
            view.multi_selected_nodes.clear();
            view.panning = true;
        }
        PointerButton::Secondary => {
            view.panning = false;
            view.dragging_node = None;
            if let Some((local_pos, world_pos)) = cursor_graph_positions(&panel_win, &q_vp, &view) {
                menu.open_at(local_pos, world_pos, ContextMenuTarget::Canvas);
            }
        }
    }
}

pub(super) fn on_context_menu_backdrop_press(mut press: On<PointerPress>) {
    // Prevent clicks inside the context menu container from starting canvas pan.
    press.propagate(false);
}

pub(super) fn cursor_graph_positions(
    panel_win: &PanelWindowQuery,
    q_vp: &Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    view: &GraphCanvasView,
) -> Option<(Vec2, Vec2)> {
    let cursor_logical = panel_win.cursor(DetachablePanel::NodeGraph)?;
    let (vp_computed, vp_tf) = q_vp.single().ok()?;
    let inv = vp_computed.inverse_scale_factor();
    let vp_top_left = (vp_tf.to_scale_angle_translation().2 - vp_computed.size() * 0.5) * inv;
    let local_pos = cursor_logical - vp_top_left;
    let world_pos = (local_pos - view.offset) / view.zoom.max(MIN_ZOOM);
    Some((local_pos, world_pos))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_node_card_press(
    mut press: On<PointerPress>,
    cards: Query<(&GraphNodeCard, &GraphNodeAnim)>,
    keys: Res<ButtonInput<KeyCode>>,
    panel_win: PanelWindowQuery,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    time: Res<Time>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    if press.button == PointerButton::Secondary {
        if let Ok((card, _)) = cards.get(press.event_target()) {
            project.select_graph_node(Some(card.node_id.clone()));
            if let Some((local_pos, world_pos)) = cursor_graph_positions(&panel_win, &q_vp, &view) {
                if let Some(folder) = &card.folder_name {
                    menu.open_at(
                        local_pos,
                        world_pos,
                        ContextMenuTarget::FolderNode {
                            folder: folder.clone(),
                        },
                    );
                } else if let Some((start_line, _)) = card.block_line_range
                    && let Some(path) = &card.primary_script
                {
                    menu.open_at(
                        local_pos,
                        world_pos,
                        ContextMenuTarget::BlockNode {
                            path: path.clone(),
                            start_line,
                        },
                    );
                } else if card.block_line_range.is_none()
                    && let Some(path) = &card.primary_script
                {
                    menu.open_at(
                        local_pos,
                        world_pos,
                        ContextMenuTarget::ScriptNode { path: path.clone() },
                    );
                } else {
                    menu.open_at(local_pos, world_pos, ContextMenuTarget::Canvas);
                }
            }
            press.propagate(false);
        }
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    menu.close();
    view.expanded_portal_target = None;
    view.hovered_portal_channel = None;
    if let Ok((card, anim)) = cards.get(press.event_target()) {
        let now = time.elapsed_secs_f64();
        let is_double_click = view
            .last_click
            .as_ref()
            .is_some_and(|(prev_id, prev_t)| prev_id == &card.node_id && (now - *prev_t) < 0.36);

        if is_double_click {
            view.last_click = None;
            view.dragging_node = None;
            view.panning = false;

            if let Some(folder) = &card.folder_name {
                // Level 1 -> Level 2: drill into `Home > Folder`.
                project.enter_folder_scope(folder.clone());
                view.target_offset = Vec2::new(32.0, 58.0);
                view.target_zoom = 0.96;
            } else if let Some((start_line, end_line)) = card.block_line_range {
                // Level 3: double-click a Basic Block to focus camera & jump Command List.
                // If this block is currently executing, jump straight to the active runtime command.
                let vp_size = q_vp
                    .single()
                    .map(|(c, _)| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                view.target_zoom = 1.05;
                let center_world = anim.current + Vec2::new(118.0, 64.0);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
                if let Some(script_path) = &card.primary_script {
                    let playing_line = runtime_status.as_deref().and_then(|s| {
                        (s.current_script.as_deref() == Some(script_path.as_str()))
                            .then_some(s.current_line)
                            .flatten()
                            .filter(|&l| card.is_playing || (l >= start_line && l <= end_line))
                    });
                    if let Some(line) = playing_line {
                        project.jump_to_playing_line(script_path, line);
                    } else {
                        project.jump_to_script_line(script_path, start_line);
                    }
                }
            } else if let Some(script_path) = &card.primary_script {
                // Level 1/2 -> Level 3: drill into Script Semantic Basic Block CFG (`Home > ... > Script`).
                project.enter_script_scope(script_path.clone());
                view.target_offset = Vec2::new(32.0, 58.0);
                view.target_zoom = 0.96;
            }
            press.propagate(false);
            return;
        }

        view.last_click = Some((card.node_id.clone(), now));
        view.dragging_node = Some(card.node_id.clone());
        view.panning = false;
        let shift_held = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        if shift_held {
            if let Some(prev) = project.selected_graph_node.clone() {
                view.multi_selected_nodes.insert(prev);
            }
            if !view.multi_selected_nodes.insert(card.node_id.clone()) {
                view.multi_selected_nodes.remove(&card.node_id);
            }
        } else if !view.multi_selected_nodes.contains(&card.node_id) {
            view.multi_selected_nodes.clear();
        }
        if let Some((start_line, end_line)) = card.block_line_range {
            if let Some(script_path) = &card.primary_script {
                let playing_line = runtime_status.as_deref().and_then(|s| {
                    (s.current_script.as_deref() == Some(script_path.as_str()))
                        .then_some(s.current_line)
                        .flatten()
                        .filter(|&l| card.is_playing || (l >= start_line && l <= end_line))
                });
                if let Some(line) = playing_line {
                    project.jump_to_playing_line(script_path, line);
                } else {
                    project.jump_to_script_line(script_path, start_line);
                }
            }
        } else if let Some(script_path) = &card.primary_script {
            project.open_script(script_path);
        }
        // Apply explicit node selection AFTER open_script / jump_to_script_line so the clicked
        // node in Root, Folder, or Script CFG always stays highlighted.
        project.select_graph_node(Some(card.node_id.clone()));
        press.propagate(false);
    }
}

pub(super) fn on_node_card_over(
    over: On<PointerOver>,
    mut cards: Query<(&GraphNodeCard, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((card, mut bg, mut border)) = cards.get_mut(over.event_target()) {
        if !card.is_playing && !card.is_selected {
            *border = BorderColor::all(Color::srgb(0.42, 0.45, 0.50));
        }
        bg.0 = if card.is_folder {
            Color::srgb(0.165, 0.175, 0.192)
        } else {
            Color::srgb(0.18, 0.19, 0.208)
        };
    }
}

pub(super) fn on_node_card_out(
    out: On<PointerOut>,
    mut cards: Query<(&GraphNodeCard, &mut BackgroundColor, &mut BorderColor)>,
) {
    if let Ok((card, mut bg, mut border)) = cards.get_mut(out.event_target()) {
        let base_border = if card.is_playing {
            colors::GRAPH_NODE_ACTIVE_BORDER
        } else if card.is_selected {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::GRAPH_NODE_BORDER
        };
        *border = BorderColor::all(base_border);
        bg.0 = if card.is_folder {
            colors::GRAPH_FOLDER_BG
        } else {
            colors::GRAPH_NODE_BG
        };
    }
}

pub(super) fn on_folder_script_press(
    mut press: On<PointerPress>,
    items: Query<&FolderScriptItem>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(item) = items.get(press.event_target()) {
        project.open_script(&item.script_path);
        press.propagate(false);
    }
}

pub(super) fn on_portal_badge_press(
    mut press: On<PointerPress>,
    badges: Query<&GraphPortalBadge>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(badge) = badges.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let target_script = badge.target_script.clone();
    // Inside Level-3 Script CFG, clicking a cross-script `goto`/`call` portal opens that target script's CFG!
    if matches!(project.graph_scope, GraphScope::Script(_))
        && project.documents.contains_key(&target_script)
        && !project.is_ui_script(&target_script)
    {
        project.enter_script_scope(target_script);
        view.target_offset = Vec2::new(32.0, 58.0);
        view.target_zoom = 0.96;
        return;
    }

    let resolved_node_id = if project.graph.node(&badge.target_node_id).is_some() {
        Some(badge.target_node_id.clone())
    } else {
        project
            .graph
            .node_for_script(&target_script)
            .map(ToString::to_string)
    };

    // If the target node lives at top level, ensure we exit folder/script scope when needed.
    if let Some(target_node_id) = resolved_node_id {
        if project.graph_scope != GraphScope::Root
            && active_display_graph(&project)
                .node(&target_node_id)
                .is_none()
        {
            project.graph_scope = GraphScope::Root;
            project.bump_graph();
        }
        if let Some(node) = project.graph.node(&target_node_id) {
            let vp_size = q_vp
                .single()
                .map(|c| c.size() * c.inverse_scale_factor())
                .unwrap_or(Vec2::new(720.0, 340.0));
            view.target_zoom = 1.0;
            let center_world = node.position + Vec2::new(118.0, 64.0);
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
        }
        project.select_graph_node(Some(target_node_id));
    }
    if project.documents.contains_key(&target_script) {
        project.open_script(&target_script);
    }
}

pub(super) fn on_task_chip_over(
    over: On<PointerOver>,
    q_chips: Query<&BlockTaskChipButton>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(chip) = q_chips.get(over.event_target()) {
        if view.hovered_task_handle.as_deref() != Some(chip.handle.as_str()) {
            view.hovered_task_handle = Some(chip.handle.clone());
            redraw.write(RequestRedraw);
        }
    }
}

pub(super) fn on_task_chip_out(
    out: On<PointerOut>,
    q_chips: Query<&BlockTaskChipButton>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(chip) = q_chips.get(out.event_target())
        && view.hovered_task_handle.as_deref() == Some(chip.handle.as_str())
    {
        view.hovered_task_handle = None;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_task_chip_press(
    mut press: On<PointerPress>,
    q_chips: Query<&BlockTaskChipButton>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(chip) = q_chips.get(press.event_target()) {
        project.selected_graph_node = Some(chip.paired_block_id.clone());
        project.select_command(Some(chip.paired_cmd_idx));
        project.pending_scroll_to_command = Some(chip.paired_cmd_idx);
        project.bump();
        press.propagate(false);
    }
}

pub(super) fn on_wire_portal_over(
    over: On<PointerOver>,
    pills: Query<&GraphWirePortalPill>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(pill) = pills.get(over.event_target()) {
        if pill.is_merged_collapsed {
            view.hovered_portal_channel = Some(pill.target_channel_key.clone());
            view.hovered_portal_edge = None;
        } else {
            view.hovered_portal_edge = Some(pill.edge_key);
            view.hovered_portal_channel = None;
        }
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_wire_portal_out(
    out: On<PointerOut>,
    pills: Query<&GraphWirePortalPill>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(pill) = pills.get(out.event_target()) {
        let mut changed = false;
        if view.hovered_portal_edge == Some(pill.edge_key) {
            view.hovered_portal_edge = None;
            changed = true;
        }
        if view.hovered_portal_channel.as_ref() == Some(&pill.target_channel_key) {
            view.hovered_portal_channel = None;
            changed = true;
        }
        if changed {
            redraw.write(RequestRedraw);
        }
    }
}

pub(super) fn on_wire_portal_press(
    mut press: On<PointerPress>,
    pills: Query<&GraphWirePortalPill>,
    q_cards: Query<(&GraphNodeCard, &GraphNodeAnim)>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(pill) = pills.get(press.event_target()) else {
        return;
    };
    press.propagate(false);

    // Clicking a collapsed multi-source target pill splits it into individual fanned large pills.
    if pill.is_merged_collapsed {
        view.expanded_portal_target = Some(pill.target_channel_key.clone());
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        redraw.write(RequestRedraw);
        return;
    }

    view.hovered_portal_edge = None;
    view.hovered_portal_channel = None;
    view.expanded_portal_target = None;
    let target_id = pill.jump_target_node_id.clone();

    let target_pos = q_cards
        .iter()
        .find(|(c, _)| c.node_id == target_id)
        .map(|(_, anim)| anim.target)
        .or_else(|| {
            active_display_graph(&project)
                .node(&target_id)
                .map(|n| n.position)
        });

    if let Some(pos) = target_pos {
        let vp_size = q_vp
            .single()
            .map(|c| c.size() * c.inverse_scale_factor())
            .unwrap_or(Vec2::new(720.0, 340.0));
        view.target_zoom = view.target_zoom.clamp(0.75, 1.10);
        let center_world = pos + Vec2::new(118.0, 64.0);
        view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
    }
    project.select_graph_node(Some(target_id));
    redraw.write(RequestRedraw);
}

pub(super) fn on_reroute_dot_over(
    mut over: On<PointerOver>,
    dots: Query<&GraphRerouteDot>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(dot) = dots.get(over.event_target()) else {
        return;
    };
    // Reroute dots sit in empty world space left of the card; do not bubble hover onto the parent card.
    over.propagate(false);
    if dot.portal_count > 0 {
        view.hovered_portal_channel = Some(dot.target_channel_key.clone());
        view.hovered_portal_edge = None;
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_reroute_dot_out(
    mut out: On<PointerOut>,
    dots: Query<&GraphRerouteDot>,
    mut view: ResMut<GraphCanvasView>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(dot) = dots.get(out.event_target()) else {
        return;
    };
    out.propagate(false);
    if view.hovered_portal_channel.as_ref() == Some(&dot.target_channel_key) {
        view.hovered_portal_channel = None;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_reroute_dot_press(
    mut press: On<PointerPress>,
    dots: Query<&GraphRerouteDot>,
    panel_win: PanelWindowQuery,
    q_cards: Query<(&GraphNodeCard, &GraphNodeAnim)>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok(dot) = dots.get(press.event_target()) else {
        return;
    };
    if press.button == PointerButton::Secondary {
        press.propagate(false);
        view.panning = false;
        view.dragging_node = None;
        if let Some((local_pos, world_pos)) = cursor_graph_positions(&panel_win, &q_vp, &view) {
            menu.open_at(local_pos, world_pos, ContextMenuTarget::Canvas);
        }
        return;
    }
    if press.button != PointerButton::Primary {
        return;
    }
    press.propagate(false);
    if dot.portal_count == 0 {
        menu.close();
        view.expanded_portal_target = None;
        view.hovered_portal_channel = None;
        view.multi_selected_nodes.clear();
        view.panning = true;
        return;
    }
    if dot.portal_count >= 2 {
        // Toggle expanded/split large source pills fanning into this Reroute dot.
        if view.expanded_portal_target.as_ref() == Some(&dot.target_channel_key) {
            view.expanded_portal_target = None;
        } else {
            view.expanded_portal_target = Some(dot.target_channel_key.clone());
        }
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        redraw.write(RequestRedraw);
        return;
    }
    // Single portal attached to a multi-input Reroute dot: jump straight to its source.
    if let Some(target_id) = dot.single_portal_source_id.clone() {
        view.hovered_portal_channel = None;
        view.hovered_portal_edge = None;
        view.expanded_portal_target = None;
        let target_pos = q_cards
            .iter()
            .find(|(c, _)| c.node_id == target_id)
            .map(|(_, anim)| anim.target)
            .or_else(|| {
                active_display_graph(&project)
                    .node(&target_id)
                    .map(|n| n.position)
            });
        if let Some(pos) = target_pos {
            let vp_size = q_vp
                .single()
                .map(|(c, _)| c.size() * c.inverse_scale_factor())
                .unwrap_or(Vec2::new(720.0, 340.0));
            view.target_zoom = view.target_zoom.clamp(0.75, 1.10);
            let center_world = pos + Vec2::new(118.0, 64.0);
            view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
        }
        project.select_graph_node(Some(target_id));
        redraw.write(RequestRedraw);
    }
}

pub(super) fn on_breadcrumb_home_press(
    mut press: On<PointerPress>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    project.graph_scope = GraphScope::Root;
    project.log_info("Graph scope: Home");
    view.target_offset = Vec2::new(24.0, 20.0);
    view.target_zoom = 0.92;
    project.bump_graph();
    press.propagate(false);
}

pub(super) fn on_breadcrumb_folder_press(
    mut press: On<PointerPress>,
    q_btn: Query<&BreadcrumbFolderButton>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(folder_btn) = q_btn.get(press.event_target()) {
        project.enter_folder_scope(folder_btn.0.clone());
        view.target_offset = Vec2::new(32.0, 58.0);
        view.target_zoom = 0.96;
        press.propagate(false);
    }
}
