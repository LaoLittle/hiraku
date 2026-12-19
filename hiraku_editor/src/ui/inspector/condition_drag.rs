use super::conditions::{active_condition_tree, commit_condition_tree_edit};
use super::state::{
    ActiveConditionDrag, ConditionDragGhost, ConditionDragGhostText, ConditionDragHandle,
    ConditionDragState, ConditionDropGroupHighlight, ConditionDropKind, ConditionDropLine,
    ConditionDropNode, InspectorState,
};
use crate::model::{CommandFields, EditorProject};
use crate::ui::widgets::{OverlayDismissReason, OverlayStack, dismiss_overlay};
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, RequestRedraw};

pub(super) fn on_condition_drag_handle_press(
    mut press: On<PointerPress>,
    q_handles: Query<&ConditionDragHandle>,
    windows: Query<&Window, With<PrimaryWindow>>,
    stack: Option<Res<OverlayStack>>,
    mut drag: ResMut<ConditionDragState>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(handle) = q_handles.get(press.event_target()) else {
        return;
    };
    if handle.path.is_empty() {
        return;
    }
    let press_pos = windows
        .single()
        .ok()
        .and_then(Window::cursor_position)
        .unwrap_or(Vec2::ZERO);
    if let Some(top) = stack.and_then(|s| s.top()) {
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, top, OverlayDismissReason::Programmatic);
        });
    }
    drag.active = Some(ActiveConditionDrag {
        src_path: handle.path.clone(),
        label: handle.label.clone(),
        is_group: handle.is_group,
        in_popout: handle.in_popout,
        press_pos,
        dragging: false,
        drop_target: None,
    });
    redraw.write(RequestRedraw);
    press.propagate(false);
}

/// Computes the best drop target for a dragged condition node given all visible drop nodes' screen rects.
pub(super) fn compute_condition_drop_target(
    cursor: Vec2,
    src_path: &[usize],
    nodes: &[(Vec<usize>, bool, Rect)],
) -> Option<(ConditionDropKind, Rect)> {
    // Filter out self and descendants of src_path so cycles are impossible.
    let valid: Vec<&(Vec<usize>, bool, Rect)> = nodes
        .iter()
        .filter(|(path, _, _)| path.as_slice() != src_path && !path.starts_with(src_path))
        .collect();

    // 1. Find the deepest node whose rect contains cursor (with slight horizontal forgiveness).
    let mut best_hit: Option<&(Vec<usize>, bool, Rect)> = None;
    for candidate in &valid {
        let (_, _, rect) = *candidate;
        if cursor.x >= rect.min.x - 16.0
            && cursor.x <= rect.max.x + 16.0
            && cursor.y >= rect.min.y - 3.0
            && cursor.y <= rect.max.y + 3.0
        {
            match best_hit {
                None => best_hit = Some(*candidate),
                Some(prev) if candidate.0.len() >= prev.0.len() => best_hit = Some(*candidate),
                _ => {}
            }
        }
    }

    if let Some((path, is_group, rect)) = best_hit {
        if !*is_group && !path.is_empty() {
            let parent_path = path[..path.len() - 1].to_vec();
            let idx = *path.last().unwrap();
            if cursor.y < rect.center().y {
                return Some((
                    ConditionDropKind::BeforeSibling {
                        parent_path,
                        index: idx,
                    },
                    *rect,
                ));
            } else {
                return Some((
                    ConditionDropKind::AfterSibling {
                        parent_path,
                        index: idx + 1,
                    },
                    *rect,
                ));
            }
        }
        if *is_group {
            if !path.is_empty() {
                let edge_zone = (rect.height() * 0.22).clamp(10.0, 16.0);
                let parent_path = path[..path.len() - 1].to_vec();
                let idx = *path.last().unwrap();
                if cursor.y < rect.min.y + edge_zone {
                    return Some((
                        ConditionDropKind::BeforeSibling {
                            parent_path,
                            index: idx,
                        },
                        *rect,
                    ));
                }
                if cursor.y > rect.max.y - edge_zone {
                    return Some((
                        ConditionDropKind::AfterSibling {
                            parent_path,
                            index: idx + 1,
                        },
                        *rect,
                    ));
                }
            }
            return Some((
                ConditionDropKind::IntoGroup {
                    group_path: path.clone(),
                },
                *rect,
            ));
        }
    }

    // 2. Fallback: nearest non-root child node within 26px vertically.
    let mut nearest: Option<(&Vec<usize>, Rect, f32)> = None;
    for (path, _, rect) in &valid {
        if path.is_empty() {
            continue;
        }
        if cursor.x < rect.min.x - 36.0 || cursor.x > rect.max.x + 36.0 {
            continue;
        }
        let dy = if cursor.y < rect.min.y {
            rect.min.y - cursor.y
        } else if cursor.y > rect.max.y {
            cursor.y - rect.max.y
        } else {
            0.0
        };
        if dy <= 26.0 && nearest.as_ref().is_none_or(|n| dy < n.2) {
            nearest = Some((path, *rect, dy));
        }
    }
    if let Some((path, rect, _)) = nearest {
        let parent_path = path[..path.len() - 1].to_vec();
        let idx = *path.last().unwrap();
        if cursor.y < rect.center().y {
            return Some((
                ConditionDropKind::BeforeSibling {
                    parent_path,
                    index: idx,
                },
                rect,
            ));
        } else {
            return Some((
                ConditionDropKind::AfterSibling {
                    parent_path,
                    index: idx + 1,
                },
                rect,
            ));
        }
    }

    None
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn update_condition_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    q_drop_nodes: Query<(&ConditionDropNode, &ComputedNode, &UiGlobalTransform)>,
    mut q_ghost: Query<
        &mut Node,
        (
            With<ConditionDragGhost>,
            Without<ConditionDropLine>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
    mut q_ghost_text: Query<&mut Text, With<ConditionDragGhostText>>,
    mut q_line: Query<
        &mut Node,
        (
            With<ConditionDropLine>,
            Without<ConditionDragGhost>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
    mut q_group_hl: Query<
        &mut Node,
        (
            With<ConditionDropGroupHighlight>,
            Without<ConditionDragGhost>,
            Without<ConditionDropLine>,
        ),
    >,
    mut drag: ResMut<ConditionDragState>,
    mut state: ResMut<InspectorState>,
    mut project: ResMut<EditorProject>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let hide_overlays = |q_ghost: &mut Query<
        &mut Node,
        (
            With<ConditionDragGhost>,
            Without<ConditionDropLine>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
                         q_line: &mut Query<
        &mut Node,
        (
            With<ConditionDropLine>,
            Without<ConditionDragGhost>,
            Without<ConditionDropGroupHighlight>,
        ),
    >,
                         q_group_hl: &mut Query<
        &mut Node,
        (
            With<ConditionDropGroupHighlight>,
            Without<ConditionDragGhost>,
            Without<ConditionDropLine>,
        ),
    >| {
        if let Ok(mut n) = q_ghost.single_mut() {
            n.display = Display::None;
        }
        if let Ok(mut n) = q_line.single_mut() {
            n.display = Display::None;
        }
        if let Ok(mut n) = q_group_hl.single_mut() {
            n.display = Display::None;
        }
    };

    if drag.active.is_none() {
        return;
    }

    if keys.just_pressed(KeyCode::Escape) {
        drag.active = None;
        hide_overlays(&mut q_ghost, &mut q_line, &mut q_group_hl);
        redraw.write(RequestRedraw);
        return;
    }

    let cursor = windows.single().ok().and_then(Window::cursor_position);

    if mouse.just_released(MouseButton::Left) || !mouse.pressed(MouseButton::Left) {
        let finished = drag.active.take();
        hide_overlays(&mut q_ghost, &mut q_line, &mut q_group_hl);
        if let Some(active) = finished
            && active.dragging
            && let Some((drop_kind, _)) = active.drop_target
            && let Some(cond_snapshot) = state.draft.as_ref().and_then(|d| match d {
                CommandFields::If { condition, .. } | CommandFields::While { condition } => {
                    Some(condition.clone())
                }
                _ => None,
            })
        {
            let mut tree = active_condition_tree(&state, &project, &cond_snapshot);
            let moved = match drop_kind {
                ConditionDropKind::BeforeSibling { parent_path, index }
                | ConditionDropKind::AfterSibling { parent_path, index } => {
                    tree.move_node(&active.src_path, &parent_path, Some(index))
                }
                ConditionDropKind::IntoGroup { group_path } => {
                    tree.move_node(&active.src_path, &group_path, None)
                }
            };
            if moved {
                commit_condition_tree_edit(&mut state, &mut project, tree, true);
            }
        }
        redraw.write(RequestRedraw);
        return;
    }

    let Some(cursor) = cursor else {
        return;
    };
    let Some(active) = drag.active.as_mut() else {
        return;
    };

    if !active.dragging {
        if cursor.distance(active.press_pos) < 5.0 {
            return;
        }
        active.dragging = true;
    }

    // Collect logical screen rects of all eligible drop nodes in the same view (Inspector or Popout).
    let mut candidates: Vec<(Vec<usize>, bool, Rect)> = Vec::new();
    for (node_meta, comp, tf) in &q_drop_nodes {
        if node_meta.in_popout != active.in_popout {
            continue;
        }
        let inv = comp.inverse_scale_factor();
        let sz = comp.size() * inv;
        if sz.x <= 1.0 || sz.y <= 1.0 {
            continue;
        }
        let center = tf.translation * inv;
        let rect = Rect::from_center_size(center, sz);
        candidates.push((node_meta.path.clone(), node_meta.is_group, rect));
    }

    active.drop_target = compute_condition_drop_target(cursor, &active.src_path, &candidates);

    // Position drag ghost near cursor.
    if let Ok(mut ghost_node) = q_ghost.single_mut() {
        ghost_node.display = Display::Flex;
        ghost_node.left = px(cursor.x + 12.0);
        ghost_node.top = px(cursor.y - 12.0);
    }
    if let Ok(mut ghost_text) = q_ghost_text.single_mut() {
        let prefix = if active.is_group { "[Group] " } else { "" };
        let desired = format!("{prefix}{}", active.label);
        if ghost_text.0 != desired {
            ghost_text.0 = desired;
        }
    }

    // Position drop line or group highlight box.
    match &active.drop_target {
        Some((ConditionDropKind::BeforeSibling { .. }, rect)) => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::Flex;
                line.left = px(rect.min.x);
                line.top = px(rect.min.y - 1.5);
                line.width = px(rect.width().max(24.0));
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::None;
            }
        }
        Some((ConditionDropKind::AfterSibling { .. }, rect)) => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::Flex;
                line.left = px(rect.min.x);
                line.top = px(rect.max.y - 1.0);
                line.width = px(rect.width().max(24.0));
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::None;
            }
        }
        Some((ConditionDropKind::IntoGroup { .. }, rect)) => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::None;
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::Flex;
                hl.left = px(rect.min.x);
                hl.top = px(rect.min.y);
                hl.width = px(rect.width().max(24.0));
                hl.height = px(rect.height().max(20.0));
            }
        }
        None => {
            if let Ok(mut line) = q_line.single_mut() {
                line.display = Display::None;
            }
            if let Ok(mut hl) = q_group_hl.single_mut() {
                hl.display = Display::None;
            }
        }
    }
    redraw.write(RequestRedraw);
}
