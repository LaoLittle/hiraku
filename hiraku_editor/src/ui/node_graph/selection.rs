use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::RequestRedraw;
use crate::layout::{EditorLayoutState, WorkbenchWorkspaceTab};
use crate::model::{EditorProject, GraphScope};
use crate::theme::{color_to_linear_vec4, colors};
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager, PanelWindowQuery};
use crate::ui::start_screen::AppViewMode;
use crate::ui::viewport::ViewportPlaybackState;
use hiraku_engine::runtime_control::RuntimeControlStatus;
use super::reroute_dot_offset_from_anchor_center_x;
use super::components::{
    FolderScriptItem, GraphGroupFrameView, GraphNodeCard, GraphRerouteDot, GraphViewport,
    GraphWireView, MinimapNodeRect, NodeGraphPanelRoot,
};
use super::state::{GraphCanvasView, GraphSyncState};

/// Resolves whether the Story Flow Node Graph panel itself is currently visible and active
/// (neither hidden by Hub mode, another workspace tab, a maximized viewport, a collapsed slot,
/// nor an explicit `Display::None` / `Visibility::Hidden` on its root, viewport, or ancestors).
#[derive(SystemParam)]
pub(super) struct NodeGraphVisibility<'w, 's> {
    pub(super) view_mode: Option<Res<'w, AppViewMode>>,
    pub(super) workspace_tab: Option<Res<'w, WorkbenchWorkspaceTab>>,
    pub(super) layout: Option<Res<'w, EditorLayoutState>>,
    pub(super) multi_window: Option<Res<'w, MultiWindowManager>>,
    pub(super) parents: Query<'w, 's, &'static ChildOf>,
    pub(super) ancestor_vis: Query<
        'w,
        's,
        &'static Visibility,
        (
            Without<GraphNodeCard>,
            Without<GraphWireView>,
            Without<GraphGroupFrameView>,
        ),
    >,
    pub(super) panel_roots: Query<
        'w,
        's,
        (Entity, Option<&'static Node>, Option<&'static Visibility>),
        With<NodeGraphPanelRoot>,
    >,
    pub(super) viewports: Query<
        'w,
        's,
        (Entity, Option<&'static Node>, Option<&'static Visibility>),
        With<GraphViewport>,
    >,
}

impl<'w, 's> NodeGraphVisibility<'w, 's> {
    pub(super) fn is_active(&self) -> bool {
        if self.view_mode.as_deref() == Some(&AppViewMode::Hub) {
            return false;
        }
        let graph_detached = self
            .multi_window
            .as_deref()
            .is_some_and(|mw| mw.is_detached(DetachablePanel::NodeGraph));
        if !graph_detached {
            if self
                .workspace_tab
                .as_deref()
                .is_some_and(|tab| *tab != WorkbenchWorkspaceTab::Story)
            {
                return false;
            }
            let vp_detached = self
                .multi_window
                .as_deref()
                .is_some_and(|mw| mw.is_detached(DetachablePanel::GameViewport));
            if self
                .layout
                .as_deref()
                .is_some_and(|l| (!vp_detached && l.viewport_maximized) || l.viewport_ratio >= 0.999)
            {
                return false;
            }
        }
        let has_hidden_ancestor = |entity: Entity| {
            self.parents.iter_ancestors(entity).any(|anc| {
                self.ancestor_vis
                    .get(anc)
                    .is_ok_and(|v| *v == Visibility::Hidden)
            })
        };
        for (entity, node, vis) in &self.panel_roots {
            if node.is_some_and(|n| {
                n.display == Display::None
                    || matches!(n.width, Val::Px(w) if w <= 1.0)
                    || matches!(n.height, Val::Px(h) if h <= 1.0)
            }) || vis == Some(&Visibility::Hidden)
                || has_hidden_ancestor(entity)
            {
                return false;
            }
        }
        for (entity, node, vis) in &self.viewports {
            if node.is_some_and(|n| {
                n.display == Display::None
                    || matches!(n.width, Val::Px(w) if w <= 1.0)
                    || matches!(n.height, Val::Px(h) if h <= 1.0)
            }) || vis == Some(&Visibility::Hidden)
                || has_hidden_ancestor(entity)
            {
                return false;
            }
        }
        true
    }
}

/// Returns `true` only when the embedded/IPC runtime is actively executing (not paused and not
/// quarantined by a pending or failed project switch).
#[inline]
pub(super) fn is_runtime_actively_playing(
    playback: Option<&ViewportPlaybackState>,
    runtime_status: Option<&RuntimeControlStatus>,
) -> bool {
    playback.is_none_or(|p| !p.paused)
        && !runtime_status.is_some_and(RuntimeControlStatus::is_switch_quarantined)
}

/// Subtle breathing border pulse on the currently executing Story Graph node
/// and smooth wire dash animation ticking at ~30 Hz ONLY while a live non-paused runtime
/// is actively executing a visible node and the hosting window is focused.
pub(super) fn animate_playing_node_pulse(
    graph_vis: NodeGraphVisibility,
    playback: Option<Res<ViewportPlaybackState>>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    time: Res<Time>,
    panel_win: PanelWindowQuery,
    mut q_cards: Query<(&GraphNodeCard, Option<&Visibility>, &mut BorderColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut last_tick: Local<Option<f32>>,
) {
    if !graph_vis.is_active() {
        return;
    }
    if panel_win
        .window(DetachablePanel::NodeGraph)
        .is_some_and(|w| !w.visible)
    {
        return;
    }
    let actively_playing =
        is_runtime_actively_playing(playback.as_deref(), runtime_status.as_deref());
    if !actively_playing {
        let static_active = BorderColor::all(colors::GRAPH_NODE_ACTIVE_BORDER);
        for (card, _, mut border) in &mut q_cards {
            if card.is_playing && *border != static_active {
                *border = static_active;
            }
        }
        return;
    }
    let focused = panel_win
        .window(DetachablePanel::NodeGraph)
        .is_some_and(|w| w.focused)
        || panel_win.primary_window().is_some_and(|w| w.focused);
    if !focused {
        return;
    }
    let now = time.elapsed_secs();
    // Pace active playback breathing pulse & flowing wire dash animation to ~30 Hz.
    if last_tick.is_some_and(|prev| now >= prev && (now - prev) < (1.0 / 30.0)) {
        return;
    }
    let pulse = 0.72 + 0.28 * (now * 3.0).sin();
    let mut needs_animation_tick = false;
    for (card, vis, mut border) in &mut q_cards {
        if vis == Some(&Visibility::Hidden) {
            continue;
        }
        if card.is_playing {
            needs_animation_tick = true;
            let c = colors::GRAPH_NODE_ACTIVE_BORDER.to_srgba();
            *border = BorderColor::all(Color::srgba(
                (c.red * (0.85 + 0.20 * pulse)).min(1.0),
                (c.green * (0.85 + 0.20 * pulse)).min(1.0),
                (c.blue * (0.85 + 0.20 * pulse)).min(1.0),
                0.78 + 0.22 * pulse,
            ));
        }
    }
    if needs_animation_tick {
        *last_tick = Some(now);
        redraw.write(RequestRedraw);
    }
}

/// Fast in-place highlight sync when only selection, active tab, or currently playing script/line changes.
/// Avoids despawning & respawning graph cards and wires on every click, AND provides live
/// Command List <-> Basic Block and Runtime Line -> Basic Block sync in Level-3 Script CFG!
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn sync_graph_selection_and_playing_styles(
    graph_vis: NodeGraphVisibility,
    project: Res<EditorProject>,
    view: Res<GraphCanvasView>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut sync: ResMut<GraphSyncState>,
    mut q_cards: Query<
        (&mut GraphNodeCard, &mut Node, &mut BorderColor),
        (
            Without<GraphRerouteDot>,
            Without<NodeGraphPanelRoot>,
            Without<GraphViewport>,
        ),
    >,
    mut q_reroutes: Query<(&GraphRerouteDot, &mut UiTransform)>,
    mut q_folder_items: Query<
        (&FolderScriptItem, &mut BackgroundColor, &mut BorderColor),
        (Without<GraphNodeCard>, Without<GraphRerouteDot>),
    >,
    mut q_minimap_nodes: Query<
        (&MinimapNodeRect, &mut BackgroundColor),
        (Without<GraphNodeCard>, Without<FolderScriptItem>),
    >,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if runtime_status.as_deref().is_some_and(|s| s.seeking) {
        return;
    }
    let runtime_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.as_deref());
    let in_script_scope = matches!(project.graph_scope, GraphScope::Script(_));
    let effective_rt_line = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && runtime_script == Some(scope_path.as_str())
    {
        runtime_status.as_deref().and_then(|s| s.current_line)
    } else {
        None
    };

    let node_changed = sync.last_selected_node != project.selected_graph_node;
    let multi_sel_changed = sync.last_multi_selected_nodes != view.multi_selected_nodes;
    let cmd_changed = sync.last_selected_cmd != project.selected_command;
    if !node_changed
        && !multi_sel_changed
        && !cmd_changed
        && sync.last_active_tab == project.active_tab
        && sync.last_runtime_script.as_deref() == runtime_script
        && sync.last_runtime_line == effective_rt_line
    {
        return;
    }
    sync.last_selected_node = project.selected_graph_node.clone();
    sync.last_multi_selected_nodes = view.multi_selected_nodes.clone();
    sync.last_selected_cmd = project.selected_command;
    sync.last_active_tab = project.active_tab.clone();
    sync.last_runtime_script = runtime_script.map(ToString::to_string);
    sync.last_runtime_line = effective_rt_line;

    // In Level-3 Script CFG, resolve the narrowest Basic Block covering the selected command line
    // and the currently executing runtime line (O(blocks), zero re-parsing!).
    let selected_cmd_line = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && project.active_tab.as_deref() == Some(scope_path.as_str())
    {
        project.selected_command_item().map(|c| c.line)
    } else {
        None
    };

    let mut narrowest_sel_block: Option<(usize, String)> = None;
    let mut narrowest_rt_block: Option<(usize, String)> = None;
    let mut explicit_node_exists = false;
    if in_script_scope {
        for (card, _, _) in &q_cards {
            if project.selected_graph_node.as_deref() == Some(card.node_id.as_str()) {
                explicit_node_exists = true;
            }
            if let Some((start_line, end_line)) = card.block_line_range {
                let span_len = end_line.saturating_sub(start_line);
                if let Some(sel_line) = selected_cmd_line
                    && sel_line >= start_line
                    && sel_line <= end_line
                    && narrowest_sel_block
                        .as_ref()
                        .is_none_or(|(best, _)| span_len < *best)
                {
                    narrowest_sel_block = Some((span_len, card.node_id.clone()));
                }
                if let Some(rt_line) = effective_rt_line
                    && rt_line >= start_line
                    && rt_line <= end_line
                    && narrowest_rt_block
                        .as_ref()
                        .is_none_or(|(best, _)| span_len < *best)
                {
                    narrowest_rt_block = Some((span_len, card.node_id.clone()));
                }
            }
        }
    }
    let active_sel_block_id = narrowest_sel_block.map(|(_, id)| id);
    let active_rt_block_id = narrowest_rt_block.map(|(_, id)| id);

    let effective_script_sel_id: Option<&str> = if in_script_scope {
        if node_changed && explicit_node_exists {
            // User explicitly clicked a block card or jumped via a portal.
            project.selected_graph_node.as_deref()
        } else if cmd_changed {
            // User clicked a command row in the Command List -> sync to enclosing Basic Block.
            active_sel_block_id
                .as_deref()
                .or_else(|| explicit_node_exists.then(|| project.selected_graph_node.as_deref()).flatten())
        } else if explicit_node_exists {
            project.selected_graph_node.as_deref()
        } else {
            active_sel_block_id.as_deref()
        }
    } else {
        project.selected_graph_node.as_deref()
    };

    let mut playing_node_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut selected_node_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (mut card, mut style, mut border) in &mut q_cards {
        let is_selected = effective_script_sel_id == Some(card.node_id.as_str())
            || view.multi_selected_nodes.contains(&card.node_id);
        let is_playing = if in_script_scope {
            active_rt_block_id.as_deref() == Some(card.node_id.as_str())
        } else {
            runtime_script.is_some_and(|rs| card.member_scripts.iter().any(|s| s == rs))
        };
        if is_playing {
            playing_node_ids.insert(card.node_id.clone());
        }
        if is_selected {
            selected_node_ids.insert(card.node_id.clone());
        }
        if card.is_selected != is_selected || card.is_playing != is_playing {
            card.is_selected = is_selected;
            card.is_playing = is_playing;
            let desired_border_px = UiRect::all(px(if is_playing || is_selected { 2 } else { 1 }));
            if style.border != desired_border_px {
                style.border = desired_border_px;
            }
            let desired_border_col = BorderColor::all(if is_playing {
                colors::GRAPH_NODE_ACTIVE_BORDER
            } else if is_selected {
                colors::GRAPH_NODE_SELECTED_BORDER
            } else {
                colors::GRAPH_NODE_BORDER
            });
            if *border != desired_border_col {
                *border = desired_border_col;
            }
        }
    }

    for (dot, mut dot_tf) in &mut q_reroutes {
        let card_border_px = if playing_node_ids.contains(&dot.target_node_id)
            || selected_node_ids.contains(&dot.target_node_id)
        {
            2.0
        } else {
            1.0
        };
        let desired_trans = Val2::px(
            reroute_dot_offset_from_anchor_center_x(dot.is_folder_row, card_border_px),
            0.0,
        );
        if dot_tf.translation != desired_trans {
            dot_tf.translation = desired_trans;
        }
    }

    for (item, mut bg, mut border) in &mut q_folder_items {
        let is_active = project.active_tab.as_deref() == Some(item.script_path.as_str());
        let desired_bg = if is_active {
            colors::ROW_SELECTED_BG
        } else {
            colors::GRAPH_PORT_BG
        };
        let desired_border = BorderColor::all(if is_active {
            colors::ROW_SELECTED_BORDER
        } else {
            colors::PANEL_BORDER
        });
        if bg.0 != desired_bg {
            bg.0 = desired_bg;
        }
        if *border != desired_border {
            *border = desired_border;
        }
    }

    for (mm_rect, mut bg) in &mut q_minimap_nodes {
        let is_playing = playing_node_ids.contains(&mm_rect.node_id);
        let is_selected = selected_node_ids.contains(&mm_rect.node_id);
        let desired_fill = if is_playing {
            colors::GRAPH_NODE_ACTIVE_BORDER.with_alpha(0.88)
        } else if is_selected {
            colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.88)
        } else {
            Color::srgba(0.62, 0.66, 0.74, 0.78)
        };
        if bg.0 != desired_fill {
            bg.0 = desired_fill;
        }
    }

    if graph_vis.is_active() {
        redraw.write(RequestRedraw);
    }
}

/// Computes wire color, physical-pixel stroke width, dash count, and dash fill ratio.
///
/// - Direct `story.goto` -> solid silver-grey curve (`dash_count = 0.0`)
/// - Conditional `story.goto` (`choice`/`option`/`if`/`else`/`when`) -> dashed green curve
/// - `story.call` (subroutine call, direct or conditional) -> dashed cyan curve
/// - Connected to selected node -> highlighted in crisp blue
pub(super) fn wire_style_params(
    is_call: bool,
    conditional: bool,
    highlighted: bool,
    approx_len_px: f32,
    scale_factor: f32,
    zoom: f32,
) -> (Vec4, f32, f32, f32) {
    let logical_width = if highlighted {
        (2.7 * zoom).clamp(1.4, 4.6)
    } else {
        (2.1 * zoom).clamp(1.1, 3.8)
    };
    let base_width = logical_width * scale_factor;
    let dash_scale = (zoom * scale_factor).max(0.35 * scale_factor);
    if is_call {
        let dash_period = (11.0 * dash_scale).max(4.5 * scale_factor);
        let dashes = (approx_len_px / dash_period).clamp(4.0, 80.0);
        let col = if highlighted {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::WIRE_CALL
        };
        (color_to_linear_vec4(col), base_width, dashes, 0.48)
    } else if conditional {
        let dash_period = (14.0 * dash_scale).max(5.5 * scale_factor);
        let dashes = (approx_len_px / dash_period).clamp(4.0, 64.0);
        let col = if highlighted {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::WIRE_CONDITIONAL
        };
        (color_to_linear_vec4(col), base_width, dashes, 0.58)
    } else {
        let col = if highlighted {
            colors::GRAPH_NODE_SELECTED_BORDER
        } else {
            colors::WIRE_DIRECT
        };
        (color_to_linear_vec4(col), base_width, 0.0, 1.0)
    }
}
