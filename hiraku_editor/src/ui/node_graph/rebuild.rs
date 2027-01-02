use bevy::ecs::system::SystemParam;
use bevy::feathers::constants::fonts;
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::ui::LayoutConfig;
use bevy::window::{RequestRedraw, SystemCursorIcon};
use crate::icons;
use crate::icons::Icon;
use crate::layout::Tooltip;
use crate::model::{EditorProject, GraphGroupKind, GraphNodeKind, GraphScope, StoryGraph};
use crate::model::graph::{
    build_folder_subgraph_cached, build_script_cfg_graph, display_script_name, nested_story_folder,
};
use crate::theme::colors;
use hiraku_engine::runtime_control::RuntimeControlStatus;
use super::{
    REROUTE_DOT_WORLD_BORDER, REROUTE_DOT_WORLD_SIZE, reroute_dot_local_scale,
    reroute_dot_offset_from_anchor_center_x,
};
use super::components::{
    BreadcrumbFolderButton, BreadcrumbHomeButton, ExpandIfsToggleIcon, GraphBreadcrumbBar,
    GraphGroupBadge, GraphGroupFrameView, GraphGroupLabel, GraphGroupLayer, GraphMinimapSurface,
    GraphMinimapViewportFrame, GraphRerouteDot, GraphViewport, GraphWireLayer,
    GraphWirePortalLayer, GraphWirePortalPill, GraphWireView, GraphWorldLayer, MinimapMaskStrip,
    MinimapNodeRect, NodeGraphPanelRoot, PORTAL_PALETTE, PortalPillDot, PortalPillText,
    ShowCallWiresIcon, WireRole, truncate_portal_label,
};
use super::materials::ConnectionMaterial;
use super::minimap::{on_minimap_frame_out, on_minimap_frame_over, on_minimap_frame_press};
use super::navigation::{
    on_breadcrumb_folder_press, on_breadcrumb_home_press, on_reroute_dot_out, on_reroute_dot_over,
    on_reroute_dot_press, on_wire_portal_out, on_wire_portal_over, on_wire_portal_press,
};
use super::node_card::spawn_graph_node_card;
use super::selection::{NodeGraphVisibility, wire_style_params};
use super::state::{GraphCanvasView, GraphSyncState};

pub(super) fn active_display_graph(project: &EditorProject) -> StoryGraph {
    let mut graph = match &project.graph_scope {
        GraphScope::Root => project.graph.clone(),
        GraphScope::Folder(folder) => build_folder_subgraph_cached(
            |p| project.documents.get(p).map(|d| d.source.as_str()),
            &project.graph_cache,
            folder,
            &project.startup_script,
            &project.script_may_return,
            project.positions_for_scope(&project.graph_scope),
        ),
        GraphScope::Script(path) => {
            let src = project
                .documents
                .get(path)
                .map(|d| d.source.as_str())
                .unwrap_or("");
            build_script_cfg_graph(
                path,
                src,
                project.expand_all_if_blocks,
                &project.script_may_return,
            )
        }
    };
    if project.graph_scope != GraphScope::Root
        && let Some(saved) = project.positions_for_scope(&project.graph_scope)
    {
        for node in &mut graph.nodes {
            if let Some(&pos) = saved.get(&node.id) {
                node.position = pos;
            }
        }
    }
    graph
}

#[derive(SystemParam)]
pub(super) struct GraphLayerEntities<'w, 's> {
    pub(super) world: Query<'w, 's, Entity, With<GraphWorldLayer>>,
    pub(super) groups: Query<'w, 's, Entity, With<GraphGroupLayer>>,
    pub(super) wires: Query<'w, 's, Entity, With<GraphWireLayer>>,
    pub(super) portals: Query<'w, 's, Entity, With<GraphWirePortalLayer>>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn rebuild_graph_ui_on_change(
    graph_vis: NodeGraphVisibility,
    project: Res<EditorProject>,
    runtime_status: Option<Res<RuntimeControlStatus>>,
    mut sync: ResMut<GraphSyncState>,
    mut view: ResMut<GraphCanvasView>,
    layers: GraphLayerEntities,
    mut q_breadcrumbs: Query<
        (Entity, &mut Node),
        (
            With<GraphBreadcrumbBar>,
            Without<NodeGraphPanelRoot>,
            Without<GraphViewport>,
        ),
    >,
    q_minimap: Query<Entity, With<GraphMinimapSurface>>,
    mut q_call_toggle_icon: Query<
        &mut TextColor,
        (With<ShowCallWiresIcon>, Without<ExpandIfsToggleIcon>),
    >,
    mut q_ifs_toggle_icon: Query<
        &mut TextColor,
        (With<ExpandIfsToggleIcon>, Without<ShowCallWiresIcon>),
    >,
    mut wire_materials: ResMut<Assets<ConnectionMaterial>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !graph_vis.is_active() {
        return;
    }
    if sync.last_graph_revision == project.graph_revision {
        return;
    }
    let Ok(world_entity) = layers.world.single() else {
        return;
    };
    let Ok(group_layer_entity) = layers.groups.single() else {
        return;
    };
    let Ok(wire_layer_entity) = layers.wires.single() else {
        return;
    };
    let Ok(portal_layer_entity) = layers.portals.single() else {
        return;
    };
    let runtime_script = runtime_status
        .as_deref()
        .and_then(|s| s.current_script.clone());
    let runtime_line = runtime_status.as_deref().and_then(|s| s.current_line);
    let in_script_scope = matches!(project.graph_scope, GraphScope::Script(_));

    sync.last_graph_revision = project.graph_revision;
    sync.last_selected_node = project.selected_graph_node.clone();
    sync.last_multi_selected_nodes = view.multi_selected_nodes.clone();
    sync.last_selected_cmd = project.selected_command;
    sync.last_active_tab = project.active_tab.clone();
    sync.last_runtime_script = runtime_script.clone();
    sync.last_runtime_line = runtime_line;
    // Run camera/cull sync for 3 frames so it executes both after Commands flush AND after layout.
    sync.pending_camera_sync = 3;
    redraw.write(RequestRedraw);

    if let Ok(mut icon_color) = q_call_toggle_icon.single_mut() {
        icon_color.0 = if project.show_call_wires {
            colors::CALL_CYAN
        } else {
            colors::TEXT_MUTED
        };
    }
    if let Ok(mut icon_color) = q_ifs_toggle_icon.single_mut() {
        icon_color.0 = if project.expand_all_if_blocks {
            colors::PAUSE_AMBER
        } else {
            colors::TEXT_MUTED
        };
    }

    let display_graph = active_display_graph(&project);

    // 0. Update floating 3-level Breadcrumbs bar (`Home > Folder > Script`).
    if let Ok((bc_entity, mut bc_node)) = q_breadcrumbs.single_mut() {
        commands.entity(bc_entity).despawn_children();
        match &project.graph_scope {
            GraphScope::Root => {
                bc_node.display = Display::None;
            }
            GraphScope::Folder(folder) => {
                bc_node.display = Display::Flex;
                let home_btn = spawn_breadcrumb_home(&mut commands);
                let sep = spawn_breadcrumb_sep(&mut commands);
                let folder_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        Children [
                            @{icons::icon(Icon::FolderOpen, 11.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                            --
                            Text({folder.clone()})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::GRAPH_NODE_SELECTED_BORDER})
                        ]
                    })
                    .id();
                commands
                    .entity(bc_entity)
                    .add_children(&[home_btn, sep, folder_lbl]);
            }
            GraphScope::Script(path) => {
                bc_node.display = Display::Flex;
                let home_btn = spawn_breadcrumb_home(&mut commands);
                commands.entity(bc_entity).add_child(home_btn);

                if let Some(folder) = nested_story_folder(path) {
                    let sep1 = spawn_breadcrumb_sep(&mut commands);
                    let folder_btn = commands
                        .spawn_scene(bsn! {
                            Node {
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                                padding: UiRect::axes(px(5), px(2)),
                                border_radius: BorderRadius::all(px(3)),
                            }
                            BackgroundColor({colors::GRAPH_PORT_BG})
                            BreadcrumbFolderButton({folder.clone()})
                            Tooltip("Up to Folder Graph (Esc)")
                            EntityCursor::System(SystemCursorIcon::Pointer)
                            on(on_breadcrumb_folder_press)
                            Children [
                                @{icons::icon(Icon::Folder, 11.0, colors::PAUSE_AMBER)}
                                --
                                Text({folder})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(11.0),
                                }
                                TextColor({colors::TEXT_PRIMARY})
                            ]
                        })
                        .id();
                    commands.entity(bc_entity).add_children(&[sep1, folder_btn]);
                }

                let sep2 = spawn_breadcrumb_sep(&mut commands);
                let script_name = display_script_name(path);
                let script_lbl = commands
                    .spawn_scene(bsn! {
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        Children [
                            @{icons::icon(Icon::Layers, 11.5, colors::GRAPH_NODE_SELECTED_BORDER)}
                            --
                            Text({script_name})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::GRAPH_NODE_SELECTED_BORDER})
                        ]
                    })
                    .id();
                commands.entity(bc_entity).add_children(&[sep2, script_lbl]);
            }
        }
    }

    commands.entity(world_entity).despawn_children();
    commands.entity(group_layer_entity).despawn_children();
    commands.entity(wire_layer_entity).despawn_children();
    commands.entity(portal_layer_entity).despawn_children();
    view.hovered_portal_edge = None;
    view.hovered_portal_channel = None;
    view.expanded_portal_target = None;

    // 0. Spawn non-blocking translucent loop/group backdrop frames (outermost first).
    for (g_idx, group) in display_graph.groups.iter().enumerate() {
        let mut max_nested_depth = group.depth;
        for (other_idx, other) in display_graph.groups.iter().enumerate() {
            if other_idx != g_idx
                && other.depth > group.depth
                && other
                    .member_node_ids
                    .iter()
                    .all(|id| group.member_node_ids.contains(id))
            {
                max_nested_depth = max_nested_depth.max(other.depth);
            }
        }
        let extra_nesting_levels = max_nested_depth.saturating_sub(group.depth);
        let accent = match group.kind {
            GraphGroupKind::Loop => colors::CALL_CYAN,
        };
        let fill_alpha = (0.055 + group.depth as f32 * 0.03).min(0.16);
        let border_alpha = (0.36 + group.depth as f32 * 0.12).min(0.72);
        let title_text = group.title.clone();
        let frame = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: px(10),
                    height: px(10),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::FlexStart,
                    padding: UiRect::all(px(6)),
                    border: UiRect::all(px(1.5)),
                    border_radius: BorderRadius::all(px(10)),
                }
                Visibility::Hidden
                BackgroundColor({accent.with_alpha(fill_alpha)})
                BorderColor::all(accent.with_alpha(border_alpha))
                Pickable::IGNORE
                GraphGroupFrameView {
                    extra_nesting_levels: {extra_nesting_levels},
                    member_node_ids: {group.member_node_ids.clone()},
                }
                Children [
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::axes(px(7), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(5)),
                    }
                    BackgroundColor({Color::srgba(0.09, 0.115, 0.14, 0.86)})
                    BorderColor::all(accent.with_alpha(0.45))
                    GraphGroupBadge
                    Pickable::IGNORE
                    Children [
                        Text({String::from(Icon::Repeat.unicode())})
                        TextFont {
                            font: FontSourceTemplate::Handle(icons::LUCIDE_FONT),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({accent})
                        icons::LucideIconGlyph
                        GraphGroupLabel { base_size: 11.0 }
                        Pickable::IGNORE
                        --
                        Text({title_text})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({accent})
                        GraphGroupLabel { base_size: 10.5 }
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(group_layer_entity).add_child(frame);
    }

    let active_cmd_line = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && project.active_tab.as_deref() == Some(scope_path.as_str())
    {
        project.selected_command_item().map(|c| c.line)
    } else {
        None
    };
    let selected_block_from_cmd = active_cmd_line.and_then(|l| display_graph.block_for_line(l));
    let playing_block_from_rt = if let GraphScope::Script(ref scope_path) = project.graph_scope
        && runtime_script.as_deref() == Some(scope_path.as_str())
    {
        runtime_line.and_then(|l| display_graph.block_for_line(l))
    } else {
        None
    };

    // 1. Spawn Script, Folder, or Level-3 Basic Block node cards inside GraphWorldLayer.
    let explicit_sel_in_scope = project
        .selected_graph_node
        .as_deref()
        .is_some_and(|sel| display_graph.node(sel).is_some());
    let scope_doc = match &project.graph_scope {
        GraphScope::Script(path) => project.documents.get(path),
        _ => None,
    };
    let scope_playing_line = match &project.graph_scope {
        GraphScope::Script(path) if runtime_script.as_deref() == Some(path.as_str()) => {
            runtime_line
        }
        _ => None,
    };
    let mut input_anchors: std::collections::BTreeMap<(String, Option<String>), (Entity, bool, f32)> =
        std::collections::BTreeMap::new();
    for node in &display_graph.nodes {
        let primary_selected = if in_script_scope {
            if explicit_sel_in_scope {
                project.selected_graph_node.as_deref() == Some(node.id.as_str())
            } else {
                selected_block_from_cmd == Some(node.id.as_str())
            }
        } else {
            project.selected_graph_node.as_deref() == Some(node.id.as_str())
        };
        let is_selected = primary_selected || view.multi_selected_nodes.contains(&node.id);
        let is_playing = match &node.kind {
            GraphNodeKind::Script { path } => runtime_script.as_deref() == Some(path.as_str()),
            GraphNodeKind::Folder { scripts, .. } => runtime_script
                .as_deref()
                .is_some_and(|rs| scripts.iter().any(|s| s == rs)),
            GraphNodeKind::Block { .. } => playing_block_from_rt == Some(node.id.as_str()),
        };
        let start_pos = sync
            .last_rendered_positions
            .get(&node.id)
            .copied()
            .unwrap_or(node.position);
        sync.last_rendered_positions
            .insert(node.id.clone(), start_pos);
        let card = spawn_graph_node_card(
            &mut commands,
            node,
            start_pos,
            project.active_tab.as_deref(),
            is_selected,
            is_playing,
            project.show_call_wires || in_script_scope,
            scope_doc,
            project.selected_command,
            scope_playing_line,
            &mut input_anchors,
        );
        commands.entity(world_entity).add_child(card);
    }

    // 2. Spawn GPU cubic Bezier wire nodes inside GraphWireLayer + paired portal stubs/pills.
    let node_titles: std::collections::HashMap<&str, &str> = display_graph
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.title.as_str()))
        .collect();

    let mut incoming_target_counts: std::collections::BTreeMap<(String, String), usize> =
        std::collections::BTreeMap::new();

    for (edge_key, edge) in display_graph.edges.iter().enumerate() {
        if !in_script_scope && edge.is_call && !edge.is_sequence_chain && !project.show_call_wires {
            continue;
        }
        *incoming_target_counts
            .entry((edge.target_node_id.clone(), edge.target_script.clone()))
            .or_default() += 1;
        let highlighted = project.selected_graph_node.as_deref().is_some_and(|sel| {
            sel == edge.source_node_id || sel == edge.target_node_id
        }) || view.multi_selected_nodes.contains(&edge.source_node_id)
            || view.multi_selected_nodes.contains(&edge.target_node_id);
        let (color, width, dash_count, dash_ratio) =
            wire_style_params(edge.is_call, edge.conditional, highlighted, 220.0, 1.0, 1.0);
        let mat_handle = wire_materials.add(ConnectionMaterial {
            color,
            width,
            dash_count,
            dash_ratio,
            ..default()
        });
        let wire = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                Visibility::Hidden,
                MaterialNode(mat_handle),
                Pickable::IGNORE,
                GraphWireView {
                    edge_key,
                    role: WireRole::Full,
                    source_node_id: edge.source_node_id.clone(),
                    source_port_index: edge.source_port_index,
                    target_node_id: edge.target_node_id.clone(),
                    target_script: edge.target_script.clone(),
                    conditional: edge.conditional,
                    is_call: edge.is_call,
                    was_truncated: false,
                },
            ))
            .id();
        commands.entity(wire_layer_entity).add_child(wire);

        // Paired source & target fading stubs used when this wire is auto-truncated.
        for (role, fade_end) in [
            (WireRole::PortalSourceStub, 1.0_f32),
            (WireRole::PortalTargetStub, -1.0_f32),
        ] {
            let stub_mat = wire_materials.add(ConnectionMaterial {
                color,
                width,
                dash_count: 0.0,
                dash_ratio,
                fade_end,
                ..default()
            });
            let stub = commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        top: px(0),
                        width: percent(100),
                        height: percent(100),
                        ..default()
                    },
                    Visibility::Hidden,
                    MaterialNode(stub_mat),
                    Pickable::IGNORE,
                    GraphWireView {
                        edge_key,
                        role,
                        source_node_id: edge.source_node_id.clone(),
                        source_port_index: edge.source_port_index,
                        target_node_id: edge.target_node_id.clone(),
                        target_script: edge.target_script.clone(),
                        conditional: edge.conditional,
                        is_call: edge.is_call,
                        was_truncated: false,
                    },
                ))
                .id();
            commands.entity(wire_layer_entity).add_child(stub);
        }

        // Paired interactive Portal pills (hidden via Display::None unless this wire is truncated).
        let src_title = node_titles
            .get(edge.source_node_id.as_str())
            .copied()
            .unwrap_or(edge.source_node_id.as_str());
        let dst_title = node_titles
            .get(edge.target_node_id.as_str())
            .copied()
            .unwrap_or(edge.target_node_id.as_str());
        let src_partner_label = truncate_portal_label(dst_title, 11);
        let dst_partner_label = truncate_portal_label(src_title, 11);
        let default_accent = PORTAL_PALETTE[edge_key % PORTAL_PALETTE.len()];

        // Source-end pill: [ ●  1 → target ]
        let src_pill = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    height: px(20),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    padding: UiRect::axes(px(6), px(0)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({Color::srgba(0.11, 0.125, 0.148, 0.94)})
                BorderColor::all(default_accent.with_alpha(0.68))
                GraphWirePortalPill {
                    edge_key: {edge_key},
                    is_source_end: true,
                    jump_target_node_id: {edge.target_node_id.clone()},
                    target_channel_key: {(edge.target_node_id.clone(), edge.target_script.clone())},
                    is_merged_collapsed: false,
                }
                Tooltip("Jump to Target Node")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_wire_portal_over)
                on(on_wire_portal_out)
                on(on_wire_portal_press)
                Children [
                    Node {
                        width: px(8),
                        height: px(8),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({default_accent})
                    PortalPillDot { edge_key: {edge_key} }
                    Pickable::IGNORE
                    --
                    Text({format!("→ {src_partner_label}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY.with_alpha(0.92)})
                    PortalPillText {
                        edge_key: {edge_key},
                        is_source_end: true,
                        is_call: {edge.is_call},
                        partner_label: {src_partner_label},
                    }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(portal_layer_entity).add_child(src_pill);

        // Target-end pill: [ source ← 1  ● ]
        let dst_pill = commands
            .spawn_scene(bsn! {
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    height: px(20),
                    display: Display::None,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                    padding: UiRect::axes(px(6), px(0)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(10)),
                }
                BackgroundColor({Color::srgba(0.11, 0.125, 0.148, 0.94)})
                BorderColor::all(default_accent.with_alpha(0.68))
                GraphWirePortalPill {
                    edge_key: {edge_key},
                    is_source_end: false,
                    jump_target_node_id: {edge.source_node_id.clone()},
                    target_channel_key: {(edge.target_node_id.clone(), edge.target_script.clone())},
                    is_merged_collapsed: false,
                }
                Tooltip("Jump to Source Node")
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_wire_portal_over)
                on(on_wire_portal_out)
                on(on_wire_portal_press)
                Children [
                    Text({format!("{dst_partner_label} ←")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY.with_alpha(0.92)})
                    PortalPillText {
                        edge_key: {edge_key},
                        is_source_end: false,
                        is_call: {edge.is_call},
                        partner_label: {dst_partner_label},
                    }
                    Pickable::IGNORE
                    --
                    Node {
                        width: px(8),
                        height: px(8),
                        flex_shrink: 0.0,
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({default_accent})
                    PortalPillDot { edge_key: {edge_key} }
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(portal_layer_entity).add_child(dst_pill);
    }

    // 2a. Spawn a merge-junction Reroute Node (circular dot + single trunk wire) for every
    //     target input anchor receiving >= 2 incoming edges.
    //     Parenting `GraphRerouteDot` directly under the target `GraphInputPortAnchor` inside
    //     `GraphWorldLayer` positions it strictly in graph world coordinates (linear zoom scaling
    //     across MIN_ZOOM..=MAX_ZOOM) and lets `UiSystems::Layout` compute its exact `UiGlobalTransform`
    //     on the same frame as `GraphWorldLayer` pan/zoom, card drags, and `ConnectionMaterial` wires.
    let initial_dot_scale = reroute_dot_local_scale(view.zoom);
    for (ch_idx, (channel_key, count)) in incoming_target_counts.into_iter().enumerate() {
        if count < 2 {
            continue;
        }
        let Some(&(anchor_entity, is_folder_row, card_border_px)) = input_anchors
            .get(&(channel_key.0.clone(), Some(channel_key.1.clone())))
            .or_else(|| input_anchors.get(&(channel_key.0.clone(), None)))
        else {
            continue;
        };
        let trunk_mat = wire_materials.add(ConnectionMaterial::default());
        let trunk = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                Visibility::Hidden,
                MaterialNode(trunk_mat),
                Pickable::IGNORE,
                GraphWireView {
                    edge_key: usize::MAX / 4 + ch_idx,
                    role: WireRole::RerouteTrunk,
                    source_node_id: String::new(),
                    source_port_index: 0,
                    target_node_id: channel_key.0.clone(),
                    target_script: channel_key.1.clone(),
                    conditional: false,
                    is_call: false,
                    was_truncated: false,
                },
            ))
            .id();
        commands.entity(wire_layer_entity).add_child(trunk);

        let target_node_id = channel_key.0.clone();
        let reroute_dot = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    width: px(REROUTE_DOT_WORLD_SIZE),
                    height: px(REROUTE_DOT_WORLD_SIZE),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(REROUTE_DOT_WORLD_BORDER)),
                    border_radius: BorderRadius::all(px(REROUTE_DOT_WORLD_SIZE * 0.5)),
                    ..default()
                },
                LayoutConfig {
                    use_rounding: false,
                },
                UiTransform {
                    translation: Val2::px(
                        reroute_dot_offset_from_anchor_center_x(is_folder_row, card_border_px),
                        0.0,
                    ),
                    scale: Vec2::splat(initial_dot_scale),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.14, 0.155, 0.18, 0.96)),
                BorderColor::all(colors::WIRE_DIRECT),
                GraphRerouteDot {
                    target_channel_key: channel_key,
                    target_node_id,
                    is_folder_row,
                    portal_count: 0,
                    single_portal_source_id: None,
                },
                EntityCursor::System(SystemCursorIcon::Default),
            ))
            .observe(on_reroute_dot_over)
            .observe(on_reroute_dot_out)
            .observe(on_reroute_dot_press)
            .id();
        commands.entity(anchor_entity).add_child(reroute_dot);
    }

    // 2c. Always spawn one reusable live GPU preview wire for interactive drag-to-connect authoring.
    let preview_mat = wire_materials.add(ConnectionMaterial::default());
    let preview_wire = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
                ..default()
            },
            Visibility::Hidden,
            MaterialNode(preview_mat),
            Pickable::IGNORE,
            GraphWireView {
                edge_key: usize::MAX - 1,
                role: WireRole::DragPreview,
                source_node_id: String::new(),
                source_port_index: 0,
                target_node_id: String::new(),
                target_script: String::new(),
                conditional: false,
                is_call: false,
                was_truncated: false,
            },
        ))
        .id();
    commands.entity(wire_layer_entity).add_child(preview_wire);

    // 2a-bis. In Level-3 Script CFG, spawn hover/select-only dashed Bezier overlay wires for
    //         strictly cross-block deferred async task links (`let t = ...` -> `t.await()`).
    view.selected_task_handle = project.selected_command.and_then(|sel_cmd| {
        display_graph
            .cross_block_tasks
            .iter()
            .find(|l| l.producer_cmd_idx == sel_cmd || l.consumer_cmd_idx == sel_cmd)
            .map(|l| l.handle.clone())
    });
    for (link_idx, link) in display_graph.cross_block_tasks.iter().enumerate() {
        let task_mat = wire_materials.add(ConnectionMaterial::default());
        let task_wire = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(0),
                    width: percent(100),
                    height: percent(100),
                    ..default()
                },
                Visibility::Hidden,
                MaterialNode(task_mat),
                Pickable::IGNORE,
                GraphWireView {
                    edge_key: link_idx,
                    role: WireRole::AsyncTaskLink,
                    source_node_id: link.producer_block_id.clone(),
                    source_port_index: link.color_index,
                    target_node_id: link.consumer_block_id.clone(),
                    target_script: link.handle.clone(),
                    conditional: true,
                    is_call: true,
                    was_truncated: false,
                },
            ))
            .id();
        commands.entity(wire_layer_entity).add_child(task_wire);
    }

    // 2b. In Level-3 Script CFG, spawn fading outward exit rays for blocks that jump/call external scripts.
    if in_script_scope {
        let mut exit_key = usize::MAX / 2;
        for node in &display_graph.nodes {
            for port in &node.outgoing_ports {
                if !port.is_entry_target {
                    continue;
                }
                exit_key += 1;
                let highlighted = project.selected_graph_node.as_deref() == Some(node.id.as_str());
                let (color, width, dash_count, dash_ratio) =
                    wire_style_params(port.is_call, port.conditional, highlighted, 140.0, 1.0, 1.0);
                let mat_handle = wire_materials.add(ConnectionMaterial {
                    color,
                    width,
                    dash_count,
                    dash_ratio,
                    fade_end: 1.0,
                    ..default()
                });
                let wire = commands
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: percent(100),
                            height: percent(100),
                            ..default()
                        },
                        Visibility::Hidden,
                        MaterialNode(mat_handle),
                        Pickable::IGNORE,
                        GraphWireView {
                            edge_key: exit_key,
                            role: WireRole::ExternalExit,
                            source_node_id: node.id.clone(),
                            source_port_index: port.port_index,
                            target_node_id: port.target_node_id.clone(),
                            target_script: port.target_script.clone(),
                            conditional: port.conditional,
                            is_call: port.is_call,
                            was_truncated: false,
                        },
                    ))
                    .id();
                commands.entity(wire_layer_entity).add_child(wire);
            }
        }
    }

    // 3. Rebuild bottom-right interactive Minimap silhouettes + inverted dark mask + viewport frame.
    if let Ok(minimap_entity) = q_minimap.single() {
        view.minimap_frame_hovered = false;
        commands.entity(minimap_entity).despawn_children();
        if !display_graph.nodes.is_empty() {
            for node in &display_graph.nodes {
                let is_selected = (if in_script_scope {
                    selected_block_from_cmd == Some(node.id.as_str())
                        || project.selected_graph_node.as_deref() == Some(node.id.as_str())
                } else {
                    project.selected_graph_node.as_deref() == Some(node.id.as_str())
                }) || view.multi_selected_nodes.contains(&node.id);
                let is_playing = match &node.kind {
                    GraphNodeKind::Script { path } => runtime_script.as_deref() == Some(path.as_str()),
                    GraphNodeKind::Folder { scripts, .. } => runtime_script
                        .as_deref()
                        .is_some_and(|rs| scripts.iter().any(|s| s == rs)),
                    GraphNodeKind::Block { .. } => playing_block_from_rt == Some(node.id.as_str()),
                };
                let fill = if is_playing {
                    colors::GRAPH_NODE_ACTIVE_BORDER.with_alpha(0.88)
                } else if is_selected {
                    colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.88)
                } else {
                    Color::srgba(0.62, 0.66, 0.74, 0.78)
                };
                let rect = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: px(16),
                            height: px(10),
                            border_radius: BorderRadius::all(px(2)),
                        }
                        BackgroundColor({fill})
                        MinimapNodeRect {
                            node_id: {node.id.clone()},
                            fallback_pos: {node.position},
                        }
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(minimap_entity).add_child(rect);
            }

            // Inverted dark mask strips dimming everything outside the active viewport cutout.
            let mask_color = Color::srgba(0.035, 0.04, 0.05, 0.64);
            for strip in [
                MinimapMaskStrip::Top,
                MinimapMaskStrip::Bottom,
                MinimapMaskStrip::Left,
                MinimapMaskStrip::Right,
            ] {
                let mask_ent = commands
                    .spawn_scene(bsn! {
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(0),
                            top: px(0),
                            width: px(0),
                            height: px(0),
                        }
                        BackgroundColor({mask_color})
                        strip
                        Pickable::IGNORE
                    })
                    .id();
                commands.entity(minimap_entity).add_child(mask_ent);
            }

            // Draggable viewport cutout frame sitting cleanly over the bright clear region.
            let vp_frame = commands
                .spawn_scene(bsn! {
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(8),
                        top: px(8),
                        width: px(60),
                        height: px(36),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(2)),
                    }
                    BackgroundColor({Color::NONE})
                    BorderColor::all(Color::srgba(0.78, 0.84, 0.94, 0.35))
                    GraphMinimapViewportFrame
                    Pickable::default()
                    EntityCursor::System(SystemCursorIcon::Grab)
                    on(on_minimap_frame_press)
                    on(on_minimap_frame_over)
                    on(on_minimap_frame_out)
                })
                .id();
            commands.entity(minimap_entity).add_child(vp_frame);
        }
    }
}

pub(super) fn spawn_breadcrumb_home(commands: &mut Commands) -> Entity {
    commands
        .spawn_scene(bsn! {
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::axes(px(5), px(3)),
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor({colors::GRAPH_PORT_BG})
            BreadcrumbHomeButton
            Tooltip("Back to Graph Root (Esc)")
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_breadcrumb_home_press)
            Children [
                @{icons::icon(Icon::House, 12.5, colors::TEXT_PRIMARY)}
            ]
        })
        .id()
}

pub(super) fn spawn_breadcrumb_sep(commands: &mut Commands) -> Entity {
    commands
        .spawn_scene(bsn! {
            @{icons::icon(Icon::ChevronRight, 11.5, colors::TEXT_MUTED)}
        })
        .id()
}
