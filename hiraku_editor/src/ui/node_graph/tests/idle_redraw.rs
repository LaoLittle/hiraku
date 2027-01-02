use std::time::Duration;

use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy::ui::UiSystems;
use bevy::window::{PrimaryWindow, RequestRedraw};
use hiraku_engine::runtime_control::RuntimeControlStatus;

use crate::layout::{EditorLayoutState, WorkbenchWorkspaceTab};
use crate::model::graph::{CrossBlockTaskLink, GraphPortData};
use crate::model::{EditorProject, GraphEdge, GraphNodeData, GraphNodeKind, GraphScope, StoryGraph};
use crate::theme::{color_to_linear_vec4, colors};
use crate::ui::multi_window::MultiWindowManager;
use crate::ui::start_screen::AppViewMode;
use crate::ui::viewport::ViewportPlaybackState;

use super::super::{MINIMAP_H, MINIMAP_W};
use super::super::components::{
    GraphBreadcrumbBar, GraphContextMenuOverlay, GraphGridSurface, GraphGroupLayer,
    GraphMinimapSurface, GraphNodeCard, GraphViewport, GraphWireLayer, GraphWirePortalLayer,
    GraphWireView, GraphWorldLayer, NodeGraphPanelRoot, WireRole,
};
use super::super::context_menu::rebuild_context_menu_on_change;
use super::super::gestures_camera::{
    animate_graph_camera_and_nodes, handle_graph_pan_zoom_and_node_drag,
};
use super::super::materials::{ConnectionMaterial, GraphGridMaterial, ensure_grid_material};
use super::super::minimap::apply_canvas_transform_and_grid;
use super::super::rebuild::rebuild_graph_ui_on_change;
use super::super::selection::{animate_playing_node_pulse, sync_graph_selection_and_playing_styles};
use super::super::shortcuts::handle_graph_shortcuts;
use super::super::state::{GraphCanvasView, GraphContextMenuState, GraphSyncState};
use super::super::wire_endpoints::update_wire_endpoints;

fn setup_full_node_graph_redraw_app() -> (App, Entity) {
    let mut project = EditorProject::load_embedded_demo();
    project.graph_scope = GraphScope::Root;
    project.selected_graph_node = None;
    project.graph = StoryGraph {
        nodes: vec![
            GraphNodeData {
                id: "script:startup.hks".to_string(),
                title: "startup".to_string(),
                description: "entry".to_string(),
                kind: GraphNodeKind::Script {
                    path: "scripts/startup.hks".to_string(),
                },
                position: Vec2::new(60.0, 80.0),
                outgoing_ports: vec![GraphPortData {
                    port_index: 0,
                    source_script: "scripts/startup.hks".to_string(),
                    source_line: 1,
                    target_script: "scripts/route_a.hks".to_string(),
                    target_node_id: "script:route_a.hks".to_string(),
                    target_label: "route_a".to_string(),
                    condition_summary: Some("flag == 1".to_string()),
                    via_calls: Vec::new(),
                    is_call: false,
                    is_unconnected: false,
                    is_sequence_chain: false,
                    conditional: true,
                    is_entry_target: false,
                }],
                task_chips: Vec::new(),
            },
            GraphNodeData {
                id: "script:route_a.hks".to_string(),
                title: "route_a".to_string(),
                description: "branch".to_string(),
                kind: GraphNodeKind::Script {
                    path: "scripts/route_a.hks".to_string(),
                },
                position: Vec2::new(420.0, 80.0),
                outgoing_ports: Vec::new(),
                task_chips: Vec::new(),
            },
        ],
        edges: vec![GraphEdge {
            id: 0,
            source_node_id: "script:startup.hks".to_string(),
            source_port_index: 0,
            target_node_id: "script:route_a.hks".to_string(),
            target_script: "scripts/route_a.hks".to_string(),
            conditional: true,
            is_call: false,
            is_sequence_chain: false,
        }],
        groups: Vec::new(),
        cross_block_tasks: vec![CrossBlockTaskLink {
            handle: "bg_fade".to_string(),
            tag: "T1".to_string(),
            color_index: 0,
            producer_block_id: "script:startup.hks".to_string(),
            consumer_block_id: "script:route_a.hks".to_string(),
            producer_line: 1,
            consumer_line: 2,
            producer_cmd_idx: 0,
            consumer_cmd_idx: 1,
        }],
        ..default()
    };
    project.graph_revision = project.graph_revision.wrapping_add(1).max(1);

    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        bevy::time::TimePlugin,
        bevy::asset::AssetPlugin::default(),
        ImagePlugin::default(),
        bevy::scene::ScenePlugin,
        bevy::text::TextPlugin,
        bevy::picking::PickingPlugin,
        bevy::picking::InteractionPlugin,
        bevy::ui::UiPlugin,
        bevy::input::InputPlugin,
    ))
    .init_asset::<TextureAtlasLayout>()
    .init_asset::<ConnectionMaterial>()
    .init_asset::<GraphGridMaterial>()
    .init_resource::<InputFocus>()
    .init_resource::<MultiWindowManager>()
    .init_resource::<EditorLayoutState>()
    .insert_resource(AppViewMode::Workbench)
    .insert_resource(WorkbenchWorkspaceTab::Story)
    .insert_resource(ViewportPlaybackState {
        paused: true,
        focused: false,
        hovered: false,
    })
    .insert_resource(RuntimeControlStatus::default())
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(40)))
    .insert_resource(project)
    .insert_resource(GraphCanvasView {
        offset: Vec2::new(100.0, 80.0),
        zoom: 1.0,
        target_offset: Vec2::new(100.0, 80.0),
        target_zoom: 1.0,
        ..default()
    })
    .init_resource::<GraphSyncState>()
    .init_resource::<GraphContextMenuState>()
    .add_message::<RequestRedraw>()
    .add_systems(
        Update,
        (
            ensure_grid_material,
            rebuild_graph_ui_on_change,
            sync_graph_selection_and_playing_styles,
            handle_graph_shortcuts,
            handle_graph_pan_zoom_and_node_drag,
            rebuild_context_menu_on_change,
            animate_graph_camera_and_nodes,
            apply_canvas_transform_and_grid,
            animate_playing_node_pulse,
        )
            .chain(),
    )
    .add_systems(PostUpdate, update_wire_endpoints.after(UiSystems::Layout));

    let mut primary_win = Window {
        focused: true,
        ..default()
    };
    primary_win.resolution.set_physical_resolution(1280, 800);
    primary_win.resolution.set_scale_factor(1.0);
    app.world_mut().spawn((primary_win, PrimaryWindow));

    let cam_ent = app
        .world_mut()
        .spawn((
            Camera2d,
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(1280, 800),
                        scale_factor: 1.0,
                    }),
                    ..default()
                },
                ..default()
            },
        ))
        .id();

    let panel_root = app
        .world_mut()
        .spawn((
            Node {
                width: px(1280),
                height: px(800),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                ..default()
            },
            NodeGraphPanelRoot,
            UiTargetCamera(cam_ent),
        ))
        .id();

    let vp = app
        .world_mut()
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                position_type: PositionType::Relative,
                overflow: Overflow::clip(),
                ..default()
            },
            GraphViewport,
        ))
        .id();
    app.world_mut().entity_mut(panel_root).add_child(vp);

    let grid = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GraphGridSurface,
        ))
        .id();
    let groups = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GraphGroupLayer,
        ))
        .id();
    let wires = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GraphWireLayer,
        ))
        .id();
    let world_layer = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                ..default()
            },
            UiTransform::IDENTITY,
            GraphWorldLayer,
        ))
        .id();
    let portals = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..default()
            },
            GraphWirePortalLayer,
        ))
        .id();
    let breadcrumbs = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                ..default()
            },
            GraphBreadcrumbBar,
        ))
        .id();
    let minimap = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: px(10),
                bottom: px(10),
                width: px(MINIMAP_W),
                height: px(MINIMAP_H),
                ..default()
            },
            GraphMinimapSurface,
        ))
        .id();
    let ctx_menu = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                ..default()
            },
            GraphContextMenuOverlay,
        ))
        .id();

    app.world_mut().entity_mut(vp).add_children(&[
        grid,
        groups,
        wires,
        world_layer,
        portals,
        breadcrumbs,
        minimap,
        ctx_menu,
    ]);

    // Settle initial graph spawn & 3-frame `pending_camera_sync`.
    for _ in 0..4 {
        app.update();
    }
    (app, panel_root)
}

fn sample_full_wire_material(app: &mut App) -> ConnectionMaterial {
    let mut q = app
        .world_mut()
        .query::<(&GraphWireView, &MaterialNode<ConnectionMaterial>)>();
    let mats = app.world().resource::<Assets<ConnectionMaterial>>();
    let (_, handle) = q
        .iter(app.world())
        .find(|(w, _)| w.role == WireRole::Full)
        .expect("expected Full GraphWireView");
    mats.get(&handle.0)
        .expect("expected ConnectionMaterial")
        .clone()
}

fn find_card_border(app: &mut App, node_id: &str) -> (GraphNodeCard, BorderColor) {
    let mut q = app.world_mut().query::<(&GraphNodeCard, &BorderColor)>();
    let (card, border) = q
        .iter(app.world())
        .find(|(c, _)| c.node_id == node_id)
        .expect("expected GraphNodeCard");
    (card.clone(), *border)
}

#[test]
fn static_selected_node_renders_highlighted_wire_without_idle_redraw_loop() {
    let (mut app, _panel_root) = setup_full_node_graph_redraw_app();

    // Select `script:startup.hks` (`is_selected: true, is_playing: false`).
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.world_mut()
        .resource_mut::<EditorProject>()
        .select_graph_node(Some("script:startup.hks".to_string()));
    app.update();

    // Selection change itself triggers an immediate redraw and applies static highlight styles.
    assert!(
        !app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "selection change must emit an immediate one-shot RequestRedraw"
    );
    let (card, border) = find_card_border(&mut app, "script:startup.hks");
    assert!(card.is_selected && !card.is_playing);
    assert_eq!(border, BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER));

    let wire_mat = sample_full_wire_material(&mut app);
    let expected_col = color_to_linear_vec4(colors::GRAPH_NODE_SELECTED_BORDER);
    assert!(
        wire_mat.color.distance(expected_col) < 1e-4,
        "selected node wire must immediately render highlighted color: got {:?}, expected {:?}",
        wire_mat.color,
        expected_col
    );
    assert_eq!(
        wire_mat.dash_offset, 0.0,
        "static selected dashed wire must keep static dash_offset=0.0"
    );

    // Subsequent idle frames (40ms > 1/30s each) must emit ZERO RequestRedraw, whether
    // `playback.paused` is true OR false, and even if a static task handle or portal hover rests!
    {
        let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
        view.selected_task_handle = Some("bg_fade".to_string());
        view.hovered_portal_edge = Some(0);
    }
    // Let one frame observe our test mutation on `GraphCanvasView`, then verify steady idle frames.
    app.update();

    for paused in [true, false] {
        app.world_mut().resource_mut::<ViewportPlaybackState>().paused = paused;
        for step in 0..5 {
            app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
            app.update();
            assert!(
                app.world().resource::<Messages<RequestRedraw>>().is_empty(),
                "static selected GraphNodeCard emitted idle RequestRedraw on step {step} (paused={paused})"
            );
            assert_eq!(
                sample_full_wire_material(&mut app).dash_offset,
                0.0,
                "static selected wire dash_offset drifted while idle"
            );
        }
    }
}

#[test]
fn actively_playing_node_pulses_at_30hz_and_stops_when_paused_or_hidden() {
    let (mut app, panel_root) = setup_full_node_graph_redraw_app();

    // 1. Runtime pointing at `scripts/startup.hks` while PAUSED (`paused: true`):
    //    `card.is_playing` becomes `true`, border is static green, and idle frames emit 0 RequestRedraw!
    app.world_mut().resource_mut::<ViewportPlaybackState>().paused = true;
    app.world_mut()
        .resource_mut::<RuntimeControlStatus>()
        .current_script = Some("scripts/startup.hks".to_string());
    app.update(); // initial status sync frame

    let (paused_card, paused_border) = find_card_border(&mut app, "script:startup.hks");
    assert!(paused_card.is_playing);
    assert_eq!(
        paused_border,
        BorderColor::all(colors::GRAPH_NODE_ACTIVE_BORDER)
    );
    for _ in 0..4 {
        app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
        app.update();
        assert!(
            app.world().resource::<Messages<RequestRedraw>>().is_empty(),
            "paused runtime with is_playing=true must NOT emit 30 Hz RequestRedraw"
        );
    }

    // 2. Unpause runtime (`paused: false`): `is_playing: true` emits RequestRedraw at 30 Hz cadence!
    app.world_mut().resource_mut::<ViewportPlaybackState>().paused = false;
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert_eq!(
        app.world().resource::<Messages<RequestRedraw>>().len(),
        1,
        "actively playing node must emit RequestRedraw on active 30 Hz tick"
    );
    assert!(
        sample_full_wire_material(&mut app).dash_offset > 0.0,
        "wire connected to actively playing node must advance flowing dash_offset"
    );

    // Sub-33ms step (10ms < 1/30s) must NOT emit RequestRedraw.
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(10)));
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert!(
        app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "sub-33ms frame must be throttled by 30 Hz cadence"
    );

    // Advancing another 25ms (total 35ms >= 1/30s) emits the next 30 Hz RequestRedraw tick.
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(25)));
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert_eq!(
        app.world().resource::<Messages<RequestRedraw>>().len(),
        1,
        "reaching >= 33.3ms must emit the next 30 Hz RequestRedraw tick"
    );

    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(40)));

    // 3. Pausing runtime stops 30 Hz RequestRedraw immediately and restores static active border & wire.
    app.world_mut().resource_mut::<ViewportPlaybackState>().paused = true;
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert!(
        app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "pausing runtime must immediately stop 30 Hz RequestRedraw"
    );
    let (_, restored_border) = find_card_border(&mut app, "script:startup.hks");
    assert_eq!(
        restored_border,
        BorderColor::all(colors::GRAPH_NODE_ACTIVE_BORDER),
        "pausing runtime must restore static GRAPH_NODE_ACTIVE_BORDER"
    );
    assert_eq!(
        sample_full_wire_material(&mut app).dash_offset,
        0.0,
        "pausing runtime must reset wire dash_offset to static 0.0"
    );

    // 4. Resume playback (`paused: false`), then verify ALL hidden/collapsed/inactive panel states
    //    never emit RequestRedraw!
    app.world_mut().resource_mut::<ViewportPlaybackState>().paused = false;

    // 4a. Non-Story workspace tab (`Characters`).
    app.insert_resource(WorkbenchWorkspaceTab::Characters);
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert!(
        app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "hidden NodeGraph on Characters tab must never emit RequestRedraw"
    );
    app.insert_resource(WorkbenchWorkspaceTab::Story);

    // 4b. Maximized Game Viewport (`layout.viewport_maximized = true`).
    app.world_mut()
        .resource_mut::<EditorLayoutState>()
        .viewport_maximized = true;
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert!(
        app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "collapsed NodeGraph under maximized viewport must never emit RequestRedraw"
    );
    app.world_mut()
        .resource_mut::<EditorLayoutState>()
        .viewport_maximized = false;

    // 4c. Hub Start Screen (`AppViewMode::Hub`).
    app.insert_resource(AppViewMode::Hub);
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert!(
        app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "inactive NodeGraph on Hub Start Screen must never emit RequestRedraw"
    );
    app.insert_resource(AppViewMode::Workbench);

    // 4d. Explicit `Visibility::Hidden` on `NodeGraphPanelRoot` (and selection change while hidden!).
    *app.world_mut().get_mut::<Visibility>(panel_root).unwrap() = Visibility::Hidden;
    app.world_mut()
        .resource_mut::<EditorProject>()
        .select_graph_node(Some("script:route_a.hks".to_string()));
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert!(
        app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "Visibility::Hidden NodeGraphPanelRoot must never emit RequestRedraw even on selection change"
    );

    // 4e. Restoring `Visibility::Inherited` resumes active 30 Hz playback pulse!
    *app.world_mut().get_mut::<Visibility>(panel_root).unwrap() = Visibility::Inherited;
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();
    assert_eq!(
        app.world().resource::<Messages<RequestRedraw>>().len(),
        1,
        "re-showing NodeGraphPanelRoot during active playback must resume 30 Hz pulse"
    );
}

#[test]
fn idle_frames_keep_material_and_graph_resource_change_ticks_stable() {
    let (mut app, _panel_root) = setup_full_node_graph_redraw_app();

    // Settle initial graph build, layout, and pending_camera_sync frames.
    for _ in 0..5 {
        app.update();
    }

    // Subsequent steady idle frames must NOT bump DerefMut change ticks on ConnectionMaterial,
    // GraphGridMaterial, GraphCanvasView, GraphSyncState, or GraphContextMenuState.
    for step in 0..4 {
        app.update();
        let w = app.world();
        assert!(
            !w.is_resource_changed::<Assets<ConnectionMaterial>>(),
            "Assets<ConnectionMaterial> bumped change tick on idle step {step}"
        );
        assert!(
            !w.is_resource_changed::<Assets<GraphGridMaterial>>(),
            "Assets<GraphGridMaterial> bumped change tick on idle step {step}"
        );
        assert!(
            !w.is_resource_changed::<GraphCanvasView>(),
            "GraphCanvasView bumped change tick on idle step {step}"
        );
        assert!(
            !w.is_resource_changed::<GraphSyncState>(),
            "GraphSyncState bumped change tick on idle step {step}"
        );
        assert!(
            !w.is_resource_changed::<GraphContextMenuState>(),
            "GraphContextMenuState bumped change tick on idle step {step}"
        );
    }
}

#[test]
fn graph_rebuild_preserves_multi_selection_card_highlights_and_wire_release_wakes_context_menu() {
    use super::super::components::GraphContextMenuRoot;
    use super::super::state::WireDragState;

    let (mut app, _panel_root) = setup_full_node_graph_redraw_app();

    // 1. Select primary `script:startup.hks` AND multi-select both `script:startup.hks` and `script:route_a.hks`.
    app.world_mut()
        .resource_mut::<EditorProject>()
        .select_graph_node(Some("script:startup.hks".to_string()));
    {
        let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
        view.multi_selected_nodes
            .insert("script:startup.hks".to_string());
        view.multi_selected_nodes
            .insert("script:route_a.hks".to_string());
    }
    app.update();

    let (route_card, route_border) = find_card_border(&mut app, "script:route_a.hks");
    assert!(route_card.is_selected);
    assert_eq!(
        route_border,
        BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER)
    );

    // Trigger a full graph rebuild (`graph_revision += 1`) while keeping `multi_selected_nodes`.
    {
        let mut proj = app.world_mut().resource_mut::<EditorProject>();
        proj.graph_revision = proj.graph_revision.wrapping_add(1);
    }
    app.update();

    let (rebuilt_route_card, rebuilt_route_border) =
        find_card_border(&mut app, "script:route_a.hks");
    assert!(
        rebuilt_route_card.is_selected,
        "secondary multi-selected card must stay selected across graph rebuild"
    );
    assert_eq!(
        rebuilt_route_border,
        BorderColor::all(colors::GRAPH_NODE_SELECTED_BORDER),
        "secondary multi-selected card must keep selected border highlight after rebuild"
    );
    let minimap_fill = {
        let mut q = app
            .world_mut()
            .query::<(&super::super::components::MinimapNodeRect, &BackgroundColor)>();
        q.iter(app.world())
            .find(|(r, _)| r.node_id == "script:route_a.hks")
            .map(|(_, bg)| bg.0)
    };
    if let Some(fill) = minimap_fill {
        assert_eq!(
            fill,
            colors::GRAPH_NODE_SELECTED_BORDER.with_alpha(0.88),
            "secondary multi-selected minimap rect must keep selected fill after rebuild"
        );
    }

    // 2. Releasing an active wire drag (>28px) onto empty canvas must immediately spawn
    // `GraphContextMenuRoot` AND emit `RequestRedraw` on that same frame!
    for _ in 0..4 {
        app.update();
    }
    app.world_mut().resource_mut::<GraphCanvasView>().wire_drag = Some(WireDragState {
        source_script: "scripts/startup.hks".to_string(),
        source_node_id: "script:startup.hks".to_string(),
        source_port_index: 0,
        source_line: 1,
        is_call: false,
        start_screen_logical: Vec2::new(120.0, 120.0),
        cursor_screen_logical: Vec2::new(260.0, 220.0),
        hovered_target: None,
    });
    // Mouse button Left is unpressed, so the next update releases the wire onto empty canvas.
    app.world_mut().resource_mut::<Messages<RequestRedraw>>().clear();
    app.update();

    assert!(
        !app.world().resource::<Messages<RequestRedraw>>().is_empty(),
        "releasing wire drag onto empty canvas must emit RequestRedraw to present context menu"
    );
    let menu_count = app
        .world_mut()
        .query::<&GraphContextMenuRoot>()
        .iter(app.world())
        .count();
    assert_eq!(
        menu_count, 1,
        "releasing wire drag onto empty canvas must build GraphContextMenuRoot in the same frame"
    );
}
