use bevy::input::mouse::MouseMotion;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::ui::{UiGlobalTransform, UiSystems};
use bevy::window::RequestRedraw;
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::{EditorProject, GraphNodeData, GraphNodeKind, GraphScope, StoryGraph};
use crate::ui::multi_window::MultiWindowManager;
use super::super::{MAX_ZOOM, MINIMAP_H, MINIMAP_W, MIN_ZOOM, REROUTE_WORLD_OFFSET_X};
use super::super::components::{
    GraphBreadcrumbBar, GraphContextMenuOverlay, GraphGridSurface, GraphGroupLayer,
    GraphInputPortAnchor, GraphMinimapSurface, GraphNodeCard, GraphRerouteDot, GraphViewport,
    GraphWireLayer, GraphWirePortalLayer, GraphWireView, GraphWorldLayer, WireRole,
};
use super::super::context_menu::rebuild_context_menu_on_change;
use super::super::gestures_camera::{
    animate_graph_camera_and_nodes, handle_graph_pan_zoom_and_node_drag,
};
use super::super::materials::{ConnectionMaterial, GraphGridMaterial, ensure_grid_material};
use super::super::minimap::apply_canvas_transform_and_grid;
use super::super::rebuild::rebuild_graph_ui_on_change;
use super::super::selection::sync_graph_selection_and_playing_styles;
use super::super::shortcuts::handle_graph_shortcuts;
use super::super::state::{GraphCanvasView, GraphContextMenuState, GraphSyncState};
use super::super::wire_endpoints::update_wire_endpoints;

fn setup_headless_reroute_graph_app(scale_factor: f32) -> App {
    use crate::model::GraphEdge;
    use crate::model::graph::GraphPortData;
    use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
    use bevy::window::PrimaryWindow;

    let mut project = EditorProject::load_embedded_demo();
    project.graph_scope = GraphScope::Root;
    project.selected_graph_node = None;
    project.graph = StoryGraph {
        nodes: vec![
            GraphNodeData {
                id: "script:branch_a.hks".to_string(),
                title: "branch_a".to_string(),
                description: "first branch".to_string(),
                kind: GraphNodeKind::Script {
                    path: "scripts/branch_a.hks".to_string(),
                },
                position: Vec2::new(60.0, 40.0),
                outgoing_ports: vec![GraphPortData {
                    port_index: 0,
                    source_script: "scripts/branch_a.hks".to_string(),
                    source_line: 1,
                    target_script: "scripts/converge.hks".to_string(),
                    target_node_id: "script:converge.hks".to_string(),
                    target_label: "converge".to_string(),
                    condition_summary: None,
                    via_calls: Vec::new(),
                    is_call: false,
                    is_unconnected: false,
                    is_sequence_chain: false,
                    conditional: false,
                    is_entry_target: false,
                }],
                task_chips: Vec::new(),
            },
            GraphNodeData {
                id: "script:branch_b.hks".to_string(),
                title: "branch_b".to_string(),
                description: "second branch".to_string(),
                kind: GraphNodeKind::Script {
                    path: "scripts/branch_b.hks".to_string(),
                },
                position: Vec2::new(60.0, 220.0),
                outgoing_ports: vec![GraphPortData {
                    port_index: 0,
                    source_script: "scripts/branch_b.hks".to_string(),
                    source_line: 1,
                    target_script: "scripts/converge.hks".to_string(),
                    target_node_id: "script:converge.hks".to_string(),
                    target_label: "converge".to_string(),
                    condition_summary: None,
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
                id: "script:converge.hks".to_string(),
                title: "converge".to_string(),
                description: "merged target".to_string(),
                kind: GraphNodeKind::Script {
                    path: "scripts/converge.hks".to_string(),
                },
                position: Vec2::new(460.0, 120.0),
                outgoing_ports: Vec::new(),
                task_chips: Vec::new(),
            },
        ],
        edges: vec![
            GraphEdge {
                id: 0,
                source_node_id: "script:branch_a.hks".to_string(),
                source_port_index: 0,
                target_node_id: "script:converge.hks".to_string(),
                target_script: "scripts/converge.hks".to_string(),
                conditional: false,
                is_call: false,
                is_sequence_chain: false,
            },
            GraphEdge {
                id: 1,
                source_node_id: "script:branch_b.hks".to_string(),
                source_port_index: 0,
                target_node_id: "script:converge.hks".to_string(),
                target_script: "scripts/converge.hks".to_string(),
                conditional: true,
                is_call: false,
                is_sequence_chain: false,
            },
        ],
        groups: Vec::new(),
        cross_block_tasks: Vec::new(),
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
    .insert_resource(WorkbenchWorkspaceTab::Story)
    .insert_resource(project)
    .insert_resource(GraphCanvasView {
        offset: Vec2::new(120.0, 80.0),
        zoom: 1.0,
        target_offset: Vec2::new(120.0, 80.0),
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
            rebuild_context_menu_on_change,
            sync_graph_selection_and_playing_styles,
            handle_graph_shortcuts,
            handle_graph_pan_zoom_and_node_drag,
            animate_graph_camera_and_nodes,
            apply_canvas_transform_and_grid,
        )
            .chain(),
    )
    .add_systems(PostUpdate, update_wire_endpoints.after(UiSystems::Layout));

    let phys_w = (1600.0 * scale_factor).round() as u32;
    let phys_h = (960.0 * scale_factor).round() as u32;
    let mut primary_win = Window::default();
    primary_win
        .resolution
        .set_physical_resolution(phys_w, phys_h);
    primary_win.resolution.set_scale_factor(scale_factor);
    app.world_mut().spawn((primary_win, PrimaryWindow));

    let cam_ent = app
        .world_mut()
        .spawn((
            Camera2d,
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(phys_w, phys_h),
                        scale_factor,
                    }),
                    ..default()
                },
                ..default()
            },
        ))
        .id();

    let vp = app
        .world_mut()
        .spawn((
            Node {
                width: px(1600),
                height: px(960),
                position_type: PositionType::Relative,
                overflow: Overflow::clip(),
                ..default()
            },
            GraphViewport,
            UiTargetCamera(cam_ent),
        ))
        .id();

    let grid = app
        .world_mut()
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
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
                left: px(0),
                top: px(0),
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
                left: px(0),
                top: px(0),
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
                left: px(0),
                top: px(0),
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
                left: px(0),
                top: px(0),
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

    // Initial spawn + layout frame.
    app.update();
    app
}

#[derive(Clone, Debug)]
struct RerouteFrameSnapshot {
    dot_center_phys: Vec2,
    dot_visual_diam_logical: f32,
    card_left_phys: f32,
    dst_port_center_phys: Vec2,
    trunk_p0_phys: Vec2,
    trunk_p3_phys: Vec2,
    trunk_quad_min_phys: Vec2,
    trunk_quad_max_phys: Vec2,
    full_wire_p3_phys: Vec<Vec2>,
}

fn sample_reroute_snapshot(app: &mut App, scale_factor: f32) -> RerouteFrameSnapshot {
    let inv = 1.0 / scale_factor;
    let (dot_center_phys, dot_visual_diam_logical) = {
        let mut q = app
            .world_mut()
            .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<GraphRerouteDot>>();
        let (comp, tf) = q.single(app.world()).expect("expected one GraphRerouteDot");
        let (scale, _, center) = tf.to_scale_angle_translation();
        (center, comp.size().x * scale.x.abs() * inv)
    };

    let card_left_phys = {
        let mut q = app
            .world_mut()
            .query::<(&GraphNodeCard, &ComputedNode, &UiGlobalTransform)>();
        let (_, comp, tf) = q
            .iter(app.world())
            .find(|(c, _, _)| c.node_id == "script:converge.hks")
            .expect("expected target converge card");
        let (scale, _, center) = tf.to_scale_angle_translation();
        center.x - comp.size().x * scale.x.abs() * 0.5
    };

    let dst_port_center_phys = {
        let mut q = app
            .world_mut()
            .query::<(&GraphInputPortAnchor, &UiGlobalTransform)>();
        let (_, tf) = q
            .iter(app.world())
            .find(|(a, _)| a.node_id == "script:converge.hks")
            .expect("expected converge GraphInputPortAnchor");
        tf.to_scale_angle_translation().2
    };

    let mut trunk_p0_phys = Vec2::ZERO;
    let mut trunk_p3_phys = Vec2::ZERO;
    let mut trunk_quad_min_phys = Vec2::ZERO;
    let mut trunk_quad_max_phys = Vec2::ZERO;
    let mut full_wire_p3_phys = Vec::new();
    {
        let mut q = app.world_mut().query::<(
            &GraphWireView,
            &MaterialNode<ConnectionMaterial>,
            &ComputedNode,
            &UiGlobalTransform,
            &Visibility,
        )>();
        let mats = app.world().resource::<Assets<ConnectionMaterial>>();
        for (wire, mat_node, comp, tf, vis) in q.iter(app.world()) {
            let mat = mats.get(&mat_node.0).expect("wire material must exist");
            let quad_tl = tf.to_scale_angle_translation().2 - comp.size() * 0.5;
            match wire.role {
                WireRole::RerouteTrunk => {
                    assert_eq!(*vis, Visibility::Inherited, "RerouteTrunk must be visible");
                    trunk_p0_phys = quad_tl + mat.p0;
                    trunk_p3_phys = quad_tl + mat.p3;
                    trunk_quad_min_phys = quad_tl;
                    trunk_quad_max_phys = quad_tl + comp.size();
                }
                WireRole::Full => {
                    assert_eq!(*vis, Visibility::Inherited, "Full wire must be visible");
                    full_wire_p3_phys.push(quad_tl + mat.p3);
                }
                _ => {}
            }
        }
    }
    assert_eq!(full_wire_p3_phys.len(), 2, "expected 2 incoming Full wires");

    RerouteFrameSnapshot {
        dot_center_phys,
        dot_visual_diam_logical,
        card_left_phys,
        dst_port_center_phys,
        trunk_p0_phys,
        trunk_p3_phys,
        trunk_quad_min_phys,
        trunk_quad_max_phys,
        full_wire_p3_phys,
    }
}

#[test]
fn reroute_dot_distance_scales_linearly_across_min_normal_and_max_zoom() {
    for scale_factor in [1.0_f32, 2.0_f32] {
        let mut app = setup_headless_reroute_graph_app(scale_factor);
        let inv = 1.0 / scale_factor;

        let measure_at_zoom = |app: &mut App, zoom: f32| -> RerouteFrameSnapshot {
            {
                let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
                view.zoom = zoom;
                view.target_zoom = zoom;
                view.offset = Vec2::new(260.0, 140.0);
                view.target_offset = Vec2::new(260.0, 140.0);
            }
            app.update();
            sample_reroute_snapshot(app, scale_factor)
        };

        let snap_ref = measure_at_zoom(&mut app, 1.0);
        let ref_card_dist = (snap_ref.card_left_phys - snap_ref.dot_center_phys.x) * inv;
        let ref_port_dist = (snap_ref.dst_port_center_phys.x - snap_ref.dot_center_phys.x) * inv;
        assert!(
            (ref_card_dist - REROUTE_WORLD_OFFSET_X).abs() < 1e-3,
            "zoom=1.0 card distance must equal REROUTE_WORLD_OFFSET_X ({}), got {}",
            REROUTE_WORLD_OFFSET_X,
            ref_card_dist
        );

        let mut prev_diam = 0.0_f32;
        for zoom in [MIN_ZOOM, 0.4, 1.0, 1.8, MAX_ZOOM] {
            let snap = measure_at_zoom(&mut app, zoom);
            let card_dist_logical = (snap.card_left_phys - snap.dot_center_phys.x) * inv;
            let port_dist_logical =
                (snap.dst_port_center_phys.x - snap.dot_center_phys.x) * inv;
            let expected_card_dist = REROUTE_WORLD_OFFSET_X * zoom;
            let expected_port_dist = ref_port_dist * zoom;

            assert!(
                (card_dist_logical - expected_card_dist).abs() < 1e-2,
                "reroute-to-card distance clamped or drifted at zoom={zoom} (sf={scale_factor}): got {card_dist_logical}, expected {expected_card_dist}"
            );
            assert!(
                (port_dist_logical - expected_port_dist).abs() < 1e-2,
                "reroute-to-port distance not linear at zoom={zoom} (sf={scale_factor}): got {port_dist_logical}, expected {expected_port_dist}"
            );
            assert!(
                (snap.dot_center_phys.y - snap.dst_port_center_phys.y).abs() < 1e-2,
                "reroute dot Y drifted from target port Y at zoom={zoom}: {} vs {}",
                snap.dot_center_phys.y,
                snap.dst_port_center_phys.y
            );
            assert!(
                snap.dot_visual_diam_logical > prev_diam,
                "reroute dot visual diameter must grow monotonically across zoom ({zoom}): {} vs {prev_diam}",
                snap.dot_visual_diam_logical
            );
            prev_diam = snap.dot_visual_diam_logical;
        }
    }
}

#[test]
fn reroute_dot_and_wire_endpoints_have_zero_one_frame_lag_on_pan_zoom_and_node_drag() {
    let scale_factor = 2.0_f32;
    let mut app = setup_headless_reroute_graph_app(scale_factor);
    // Settle initial tight wire quad boxes after Frame 0.
    app.update();

    let assert_exact_same_frame_junction = |snap: &RerouteFrameSnapshot, ctx: &str| {
        assert!(
            snap.dot_center_phys.distance(snap.trunk_p0_phys) < 1e-2,
            "{ctx}: reroute dot center {:?} lagged behind RerouteTrunk p0 {:?}",
            snap.dot_center_phys,
            snap.trunk_p0_phys
        );
        assert!(
            snap.dst_port_center_phys.distance(snap.trunk_p3_phys) < 1e-2,
            "{ctx}: target port center {:?} lagged behind RerouteTrunk p3 {:?}",
            snap.dst_port_center_phys,
            snap.trunk_p3_phys
        );
        for (idx, &full_p3) in snap.full_wire_p3_phys.iter().enumerate() {
            assert!(
                snap.dot_center_phys.distance(full_p3) < 1e-2,
                "{ctx}: reroute dot center {:?} lagged behind incoming Full wire[{idx}] p3 {:?}",
                snap.dot_center_phys,
                full_p3
            );
        }
        assert!(
            snap.trunk_p0_phys.x >= snap.trunk_quad_min_phys.x
                && snap.trunk_p0_phys.y >= snap.trunk_quad_min_phys.y
                && snap.trunk_p3_phys.x <= snap.trunk_quad_max_phys.x
                && snap.trunk_p3_phys.y <= snap.trunk_quad_max_phys.y,
            "{ctx}: RerouteTrunk endpoints ({:?}..{:?}) clipped outside rendered quad ({:?}..{:?})",
            snap.trunk_p0_phys,
            snap.trunk_p3_phys,
            snap.trunk_quad_min_phys,
            snap.trunk_quad_max_phys
        );
    };

    let before_pan = sample_reroute_snapshot(&mut app, scale_factor);
    assert_exact_same_frame_junction(&before_pan, "initial");

    // 1. Canvas pan press frame + single-frame mouse flick: verify ZERO 1-frame lag!
    {
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.world_mut().resource_mut::<GraphCanvasView>().panning = true;
    }
    app.update();

    let pan_delta_logical = Vec2::new(73.0, -41.0);
    app.world_mut()
        .write_message(MouseMotion { delta: pan_delta_logical });
    app.update(); // SINGLE frame — no second catch-up frame!

    let after_pan = sample_reroute_snapshot(&mut app, scale_factor);
    let expected_pan_phys = before_pan.dot_center_phys + pan_delta_logical * scale_factor;
    assert!(
        after_pan.dot_center_phys.distance(expected_pan_phys) < 1e-2,
        "reroute dot lagged by 1 frame on canvas pan: got {:?}, expected {:?}",
        after_pan.dot_center_phys,
        expected_pan_phys
    );
    assert_exact_same_frame_junction(&after_pan, "single-frame canvas pan");

    // 2. Target node card drag on a single frame: verify ZERO 1-frame lag!
    {
        let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
        view.panning = false;
        view.dragging_node = Some("script:converge.hks".to_string());
    }
    app.update();

    let before_drag = sample_reroute_snapshot(&mut app, scale_factor);
    let drag_delta_logical = Vec2::new(54.0, 38.0);
    app.world_mut()
        .write_message(MouseMotion { delta: drag_delta_logical });
    app.update(); // SINGLE frame — no second catch-up frame!

    let after_drag = sample_reroute_snapshot(&mut app, scale_factor);
    let expected_drag_phys = before_drag.dot_center_phys + drag_delta_logical * scale_factor;
    assert!(
        after_drag.dot_center_phys.distance(expected_drag_phys) < 1e-2,
        "reroute dot lagged by 1 frame on node drag: got {:?}, expected {:?}",
        after_drag.dot_center_phys,
        expected_drag_phys
    );
    assert_exact_same_frame_junction(&after_drag, "single-frame node drag");

    // 3. Coupled smooth zoom animation intermediate frame: verify ZERO 1-frame lag & exact linear offset!
    {
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(16),
        ));
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        let mut view = app.world_mut().resource_mut::<GraphCanvasView>();
        view.dragging_node = None;
        view.target_zoom = 1.85;
        view.target_offset = Vec2::new(-180.0, 40.0);
    }
    app.update(); // SINGLE intermediate zoom damping frame!

    let zoom_now = app.world().resource::<GraphCanvasView>().zoom;
    assert!(zoom_now > 1.05 && zoom_now < 1.85);
    let during_zoom = sample_reroute_snapshot(&mut app, scale_factor);
    assert_exact_same_frame_junction(&during_zoom, "single-frame smooth zoom");
    let zoom_card_dist_logical =
        (during_zoom.card_left_phys - during_zoom.dot_center_phys.x) / scale_factor;
    assert!(
        (zoom_card_dist_logical - REROUTE_WORLD_OFFSET_X * zoom_now).abs() < 1e-2,
        "intermediate zoom frame card distance drifted: got {zoom_card_dist_logical}, expected {}",
        REROUTE_WORLD_OFFSET_X * zoom_now
    );

    // 4. Selecting the target card (border 1px -> 2px) keeps exact REROUTE_WORLD_OFFSET_X on the same frame!
    app.world_mut()
        .resource_mut::<EditorProject>()
        .select_graph_node(Some("script:converge.hks".to_string()));
    app.update();
    let zoom_sel = app.world().resource::<GraphCanvasView>().zoom;
    let after_sel = sample_reroute_snapshot(&mut app, scale_factor);
    assert_exact_same_frame_junction(&after_sel, "single-frame selection border toggle");
    let sel_card_dist_logical =
        (after_sel.card_left_phys - after_sel.dot_center_phys.x) / scale_factor;
    assert!(
        (sel_card_dist_logical - REROUTE_WORLD_OFFSET_X * zoom_sel).abs() < 1e-2,
        "selected card reroute distance drifted: got {sel_card_dist_logical}, expected {}",
        REROUTE_WORLD_OFFSET_X * zoom_sel
    );
}
