use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
use bevy::window::RequestRedraw;
use crate::icons::Icon;
use crate::model::{EditorProject, GraphScope};
use crate::ui::quick_jump::{
    CreateModalState, RenameModalState, suggest_next_folder_path, suggest_next_script_path,
};
use crate::ui::toolbar::PreviewLaunchRequest;
use crate::ui::viewport::ViewportPlaybackState;
use crate::ui::widgets::{
    ContextMenuActionSelected, ContextMenuItem, OverlayDismissReason, OverlayDismissed,
    dismiss_overlay, spawn_context_menu,
};
use super::MIN_ZOOM;
use super::components::{
    GraphContextAction, GraphContextMenuOverlay, GraphContextMenuRoot, GraphViewport,
};
use super::rebuild::active_display_graph;
use super::selection::NodeGraphVisibility;
use super::state::{ContextMenuTarget, GraphCanvasView, GraphContextMenuState};

/// Converts the viewport-local menu anchor into window-logical coordinates for the shared
/// overlay layer (which clamps against the OS window hosting the graph, primary or detached).
pub(super) fn viewport_to_window_logical(
    vp: Option<(&ComputedNode, &UiGlobalTransform)>,
    local: Vec2,
) -> Vec2 {
    vp.map(|(computed, tf)| {
        let inv = computed.inverse_scale_factor();
        (tf.to_scale_angle_translation().2 - computed.size() * 0.5) * inv
    })
    .unwrap_or(Vec2::ZERO)
        + local
}

/// Mirrors [`GraphContextMenuState`] into one shared `ui::widgets::context_menu` overlay.
/// The overlay registers in `OverlayStack` (topmost Escape / outside-click dismissal), resolves
/// its OS window through `PanelWindowQuery` from the in-viewport [`GraphContextMenuOverlay`]
/// anchor, and blocks picking beneath it so wheel input never zooms the graph behind it.
pub(super) fn rebuild_context_menu_on_change(
    graph_vis: NodeGraphVisibility,
    project: Res<EditorProject>,
    mut menu: ResMut<GraphContextMenuState>,
    q_vp: Query<(&ComputedNode, &UiGlobalTransform), With<GraphViewport>>,
    q_anchor: Query<Entity, With<GraphContextMenuOverlay>>,
    q_open: Query<Entity, With<GraphContextMenuRoot>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if menu.last_built_revision == menu.revision {
        return;
    }
    let Ok(anchor) = q_anchor.single() else {
        return;
    };
    let panel_active = graph_vis.is_active();
    menu.last_built_revision = menu.revision;
    if panel_active {
        redraw.write(RequestRedraw);
    }

    for root in &q_open {
        commands.queue(move |world: &mut World| {
            dismiss_overlay(world, root, OverlayDismissReason::Programmatic)
        });
    }
    if !menu.open || !panel_active {
        menu.open = false;
        return;
    }

    let (items, actions) = build_graph_menu_items(&menu.target, &project);
    let position = viewport_to_window_logical(q_vp.single().ok(), menu.screen_pos);
    let revision = menu.revision;
    commands.queue(move |world: &mut World| {
        let overlay = spawn_context_menu(world, anchor, position, items);
        world
            .entity_mut(overlay.root)
            .insert(GraphContextMenuRoot { revision, actions })
            .observe(on_graph_menu_action_selected)
            .observe(on_graph_menu_dismissed);
    });
}

/// Builds shared context-menu rows plus the index-addressed [`GraphContextAction`] table.
pub(super) fn build_graph_menu_items(
    target: &ContextMenuTarget,
    project: &EditorProject,
) -> (Vec<ContextMenuItem>, Vec<GraphContextAction>) {
    enum MenuItemSpec {
        Action {
            icon: Icon,
            label: String,
            action: GraphContextAction,
            danger: bool,
        },
        Divider,
    }

    let mut items: Vec<MenuItemSpec> = Vec::new();
    match target {
        ContextMenuTarget::Canvas => match &project.graph_scope {
            GraphScope::Root => {
                items.push(MenuItemSpec::Action {
                    icon: Icon::FilePlus,
                    label: "New Script".to_string(),
                    action: GraphContextAction::NewScriptHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::FolderPlus,
                    label: "New Folder".to_string(),
                    action: GraphContextAction::NewFolderHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::LayoutGrid,
                    label: "Auto-Arrange Layout".to_string(),
                    action: GraphContextAction::AutoArrange,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::Maximize,
                    label: "Fit Graph to View".to_string(),
                    action: GraphContextAction::FitGraph,
                    danger: false,
                });
            }
            GraphScope::Folder(_folder) => {
                items.push(MenuItemSpec::Action {
                    icon: Icon::FilePlus,
                    label: "New Script".to_string(),
                    action: GraphContextAction::NewScriptHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::FolderPlus,
                    label: "New Subfolder".to_string(),
                    action: GraphContextAction::NewFolderHere,
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::LayoutGrid,
                    label: "Auto-Arrange Layout".to_string(),
                    action: GraphContextAction::AutoArrange,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::Maximize,
                    label: "Fit Graph to View".to_string(),
                    action: GraphContextAction::FitGraph,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::ArrowLeft,
                    label: "Back to Home".to_string(),
                    action: GraphContextAction::StepUpScope,
                    danger: false,
                });
            }
            GraphScope::Script(_) => {
                items.push(MenuItemSpec::Action {
                    icon: Icon::LayoutGrid,
                    label: "Auto-Arrange Blocks".to_string(),
                    action: GraphContextAction::AutoArrange,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::Maximize,
                    label: "Fit Graph to View".to_string(),
                    action: GraphContextAction::FitGraph,
                    danger: false,
                });
                items.push(MenuItemSpec::Action {
                    icon: Icon::ArrowLeft,
                    label: "Up to Parent Graph".to_string(),
                    action: GraphContextAction::StepUpScope,
                    danger: false,
                });
            }
        },
        ContextMenuTarget::ScriptNode { path } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::FileText,
                label: "Open Script".to_string(),
                action: GraphContextAction::OpenScript(path.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::Layers,
                label: "Inspect Script CFG".to_string(),
                action: GraphContextAction::InspectScriptCfg(path.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::FilePlay,
                label: "Run Script".to_string(),
                action: GraphContextAction::RunScript(path.clone()),
                danger: false,
            });
            if path != &project.startup_script {
                items.push(MenuItemSpec::Action {
                    icon: Icon::Pencil,
                    label: "Rename Script".to_string(),
                    action: GraphContextAction::RenameScript(path.clone()),
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::Trash2,
                    label: "Delete Script".to_string(),
                    action: GraphContextAction::DeleteScript(path.clone()),
                    danger: true,
                });
            }
        }
        ContextMenuTarget::BlockNode { path, start_line } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::Play,
                label: format!("Play from Block (L{start_line})"),
                action: GraphContextAction::RunScriptAtLine {
                    path: path.clone(),
                    line: *start_line,
                },
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::Crosshair,
                label: format!("Jump Command List to L{start_line}"),
                action: GraphContextAction::JumpToBlockLine {
                    path: path.clone(),
                    line: *start_line,
                },
                danger: false,
            });
        }
        ContextMenuTarget::FolderNode { folder } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::FolderOpen,
                label: format!("Open {folder}"),
                action: GraphContextAction::OpenFolder(folder.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::FilePlus,
                label: "New Script in Folder".to_string(),
                action: GraphContextAction::NewScriptInFolder(folder.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::Pencil,
                label: "Rename Folder".to_string(),
                action: GraphContextAction::RenameFolder(folder.clone()),
                danger: false,
            });
            items.push(MenuItemSpec::Divider);
            items.push(MenuItemSpec::Action {
                icon: Icon::Trash2,
                label: "Delete Folder Scripts".to_string(),
                action: GraphContextAction::DeleteFolder(folder.clone()),
                danger: true,
            });
        }
        ContextMenuTarget::ConnectNewScript {
            source_script,
            source_line,
            is_call,
        } => {
            items.push(MenuItemSpec::Action {
                icon: if *is_call {
                    Icon::CornerDownRight
                } else {
                    Icon::FilePlus
                },
                label: if *is_call {
                    "New Script & Connect (Call)".to_string()
                } else {
                    "New Script & Connect (Goto)".to_string()
                },
                action: GraphContextAction::CreateAndBindPort {
                    source: source_script.clone(),
                    source_line: *source_line,
                },
                danger: false,
            });
        }
        ContextMenuTarget::PortEdge {
            source_script,
            source_line,
            target_script,
            target_node_id,
            is_call,
            is_unconnected,
        } => {
            items.push(MenuItemSpec::Action {
                icon: Icon::Repeat,
                label: if *is_call {
                    "Switch to Goto".to_string()
                } else {
                    "Switch to Call".to_string()
                },
                action: GraphContextAction::SwitchWireKind {
                    source: source_script.clone(),
                    source_line: *source_line,
                    target: target_script.clone(),
                    from_is_call: *is_call,
                },
                danger: false,
            });
            items.push(MenuItemSpec::Action {
                icon: Icon::FileCode,
                label: "Jump to Source Line".to_string(),
                action: GraphContextAction::JumpToWireSource {
                    source: source_script.clone(),
                    source_line: *source_line,
                    target: target_script.clone(),
                    is_call: *is_call,
                },
                danger: false,
            });
            if !*is_unconnected && !target_node_id.is_empty() {
                items.push(MenuItemSpec::Action {
                    icon: Icon::Crosshair,
                    label: "Focus Target Node".to_string(),
                    action: GraphContextAction::FocusTargetNode(target_node_id.clone()),
                    danger: false,
                });
                items.push(MenuItemSpec::Divider);
                items.push(MenuItemSpec::Action {
                    icon: Icon::Unlink,
                    label: "Unlink Target (Keep Command)".to_string(),
                    action: GraphContextAction::UnlinkWire {
                        source: source_script.clone(),
                        source_line: *source_line,
                    },
                    danger: false,
                });
            } else {
                items.push(MenuItemSpec::Divider);
            }
            items.push(MenuItemSpec::Action {
                icon: Icon::Trash2,
                label: "Delete Statement".to_string(),
                action: GraphContextAction::DeleteWireStatement {
                    source: source_script.clone(),
                    source_line: *source_line,
                    target: target_script.clone(),
                    is_call: *is_call,
                },
                danger: true,
            });
        }
    }

    let mut actions = Vec::new();
    let rows = items
        .into_iter()
        .map(|item| match item {
            MenuItemSpec::Divider => ContextMenuItem::Separator,
            MenuItemSpec::Action {
                icon,
                label,
                action,
                danger,
            } => {
                actions.push(action);
                ContextMenuItem::Action {
                    id: (actions.len() - 1).to_string(),
                    label,
                    shortcut: None,
                    icon: Some(icon),
                    disabled: false,
                    danger,
                }
            }
        })
        .collect();
    (rows, actions)
}

/// Keeps [`GraphContextMenuState`] in sync when the shared overlay layer dismisses the menu
/// (Escape, outside click). Stale roots from a superseded revision never close a newer menu.
fn on_graph_menu_dismissed(
    ev: On<OverlayDismissed>,
    roots: Query<&GraphContextMenuRoot>,
    mut menu: ResMut<GraphContextMenuState>,
) {
    if roots
        .get(ev.entity)
        .is_ok_and(|root| root.revision == menu.last_built_revision)
    {
        menu.close();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn on_graph_menu_action_selected(
    ev: On<ContextMenuActionSelected>,
    roots: Query<&GraphContextMenuRoot>,
    q_vp: Query<&ComputedNode, With<GraphViewport>>,
    mut project: ResMut<EditorProject>,
    mut view: ResMut<GraphCanvasView>,
    mut menu: ResMut<GraphContextMenuState>,
    mut rename_modal: ResMut<RenameModalState>,
    mut create_modal: ResMut<CreateModalState>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    let Some(action) = roots.get(ev.entity).ok().and_then(|root| {
        ev.action_id
            .parse::<usize>()
            .ok()
            .and_then(|index| root.actions.get(index).cloned())
    }) else {
        return;
    };
    let world_pos = menu.world_pos;
    menu.close();

    match action {
        GraphContextAction::NewScriptHere => {
            let folder = match &project.graph_scope {
                GraphScope::Folder(f) => Some(f.clone()),
                _ => None,
            };
            let suggested = suggest_next_script_path(&project, folder.as_deref());
            create_modal.open_for_script(suggested, Some(world_pos));
        }
        GraphContextAction::NewFolderHere => {
            let parent_folder = match &project.graph_scope {
                GraphScope::Folder(f) => Some(f.clone()),
                _ => None,
            };
            let suggested = suggest_next_folder_path(&project, parent_folder.as_deref());
            create_modal.open_for_folder(suggested, Some(world_pos));
        }
        GraphContextAction::AutoArrange => {
            project.auto_layout_graph();
        }
        GraphContextAction::FitGraph => {
            let graph = active_display_graph(&project);
            if !graph.nodes.is_empty() {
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
        }
        GraphContextAction::StepUpScope => {
            if project.step_up_graph_scope() {
                view.target_offset = Vec2::new(24.0, 48.0);
                view.target_zoom = 0.92;
            }
        }
        GraphContextAction::OpenScript(path) => {
            project.open_script(&path);
        }
        GraphContextAction::InspectScriptCfg(path) => {
            project.enter_script_scope(path);
            view.target_offset = Vec2::new(32.0, 58.0);
            view.target_zoom = 0.96;
        }
        GraphContextAction::RunScript(path) => {
            playback.paused = false;
            preview_req.write(PreviewLaunchRequest {
                origin_project_root: project.root.clone(),
                origin_project_epoch: project.session_id,
                script_path: Some(path),
                target_line: None,
                preserve_pause: false,
            });
        }
        GraphContextAction::RunScriptAtLine { path, line } => {
            playback.paused = false;
            project.jump_to_script_line(&path, line);
            preview_req.write(PreviewLaunchRequest {
                origin_project_root: project.root.clone(),
                origin_project_epoch: project.session_id,
                script_path: Some(path),
                target_line: Some(line),
                preserve_pause: false,
            });
        }
        GraphContextAction::JumpToBlockLine { path, line } => {
            project.jump_to_script_line(&path, line);
        }
        GraphContextAction::RenameScript(path) => {
            rename_modal.open_for_script(path);
        }
        GraphContextAction::DeleteScript(path) => {
            project.delete_script(&path);
        }
        GraphContextAction::OpenFolder(folder) => {
            project.enter_folder_scope(folder);
            view.target_offset = Vec2::new(32.0, 58.0);
            view.target_zoom = 0.96;
        }
        GraphContextAction::NewScriptInFolder(folder) => {
            let suggested = suggest_next_script_path(&project, Some(&folder));
            create_modal.open_for_script(suggested, None);
        }
        GraphContextAction::RenameFolder(folder) => {
            rename_modal.open_for_folder(folder);
        }
        GraphContextAction::DeleteFolder(folder) => {
            project.delete_folder(&folder);
        }
        GraphContextAction::CreateAndBindPort {
            source,
            source_line,
        } => {
            let folder = match &project.graph_scope {
                GraphScope::Folder(f) => Some(f.clone()),
                _ => None,
            };
            let created = project.create_new_script_at(folder.as_deref(), Some(world_pos));
            project.set_connection_target_at_line(&source, source_line, Some(&created));
        }
        GraphContextAction::SwitchWireKind {
            source,
            source_line,
            target,
            from_is_call,
        } => {
            if source_line > 0 {
                project.switch_connection_kind_at_line(&source, source_line);
            } else {
                project.switch_script_connection_kind(&source, &target, from_is_call);
            }
        }
        GraphContextAction::UnlinkWire {
            source,
            source_line,
        } => {
            if source_line > 0 {
                project.set_connection_target_at_line(&source, source_line, None);
            }
        }
        GraphContextAction::DeleteWireStatement {
            source,
            source_line,
            target,
            is_call,
        } => {
            if source_line > 0 {
                project.delete_connection_at_line(&source, source_line);
            } else {
                project.disconnect_scripts(&source, &target, is_call);
            }
        }
        GraphContextAction::JumpToWireSource {
            source,
            source_line,
            target,
            is_call,
        } => {
            if source_line > 0 {
                project.jump_to_script_line(&source, source_line);
            } else if let Some(line) = project.find_connection_line(&source, &target, is_call) {
                project.jump_to_script_line(&source, line);
            }
        }
        GraphContextAction::FocusTargetNode(target_node_id) => {
            let graph = active_display_graph(&project);
            if let Some(node) = graph.node(&target_node_id) {
                project.select_graph_node(Some(target_node_id));
                let vp_size = q_vp
                    .single()
                    .map(|c| c.size() * c.inverse_scale_factor())
                    .unwrap_or(Vec2::new(720.0, 340.0));
                view.target_zoom = view.target_zoom.clamp(0.75, 1.10);
                let center_world = node.position + Vec2::new(118.0, 64.0);
                view.target_offset = vp_size * 0.5 - center_world * view.target_zoom;
            }
        }
    }
}
