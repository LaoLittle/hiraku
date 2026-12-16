use super::*;

#[test]
fn camera_anchor_uses_active_canvas_and_bottom_left_origin() {
    for size in [Vec2::new(1920.0, 1080.0), Vec2::new(2560.0, 1440.0)] {
        assert_eq!(resolve_camera_anchor(Vec2::splat(50.0), size), Vec3::ZERO);
        assert_eq!(
            resolve_camera_anchor(Vec2::new(25.0, 50.0), size),
            Vec3::new(-size.x / 4.0, 0.0, 0.0)
        );
        assert_eq!(
            resolve_camera_anchor(Vec2::splat(100.0), size),
            (size / 2.0).extend(0.0)
        );
        let view = CameraView {
            offset: resolve_camera_anchor(Vec2::new(75.0, 50.0), size),
            zoom: 2.0,
            ..Default::default()
        };
        // The selected point appears at center, independent of magnification.
        assert_eq!(
            view.transform_picture(Transform::from_translation(view.offset))
                .translation,
            Vec3::ZERO
        );
    }
}

#[test]
fn background_camera_moves_both_crossfade_images_without_changing_depth() {
    let mut states = CameraState::default();
    let view = states.view_mut(CameraEffectScope::Background);
    view.offset = Vec3::new(10.0, 20.0, 0.0);
    view.zoom = 2.0;
    view.rotation.z = 90.0;
    for depth in [1.0, 2.0] {
        let local = Transform::from_xyz(30.0, 50.0, depth);
        let transformed = view.transform_picture(local);
        assert!((transformed.translation - Vec3::new(60.0, -40.0, depth)).length() < 0.0001);
        assert_eq!(transformed.scale, Vec3::new(2.0, 2.0, 1.0));
    }
    assert_eq!(states.view(CameraEffectScope::World).zoom, 1.0);
}

#[test]
fn virtual_camera_picking_inverts_canvas_then_ui_with_canvas_aspect() {
    let mut states = CameraState::default();
    let size = Vec2::new(1920.0, 1080.0);
    states.view_mut(CameraEffectScope::Canvas).zoom = 2.0;
    states.view_mut(CameraEffectScope::Ui).offset = Vec3::new(192.0, 108.0, 0.0);
    let source = states.ui_source_uv(Vec2::new(0.75, 0.5), size);
    assert!((source - Vec2::new(0.725, 0.4)).length() < 0.00001);
    states.view_mut(CameraEffectScope::Ui).rotation.z = 90.0;
    let source = states.ui_source_uv(Vec2::new(0.75, 0.5), size);
    assert!((source - Vec2::new(0.6, 0.4 - 240.0 / 1080.0)).length() < 0.00001);
    assert_eq!(states.view(CameraEffectScope::World).offset, Vec3::ZERO);
}

fn zoom_view(
    states: &mut CameraState,
    timelines: &mut CameraTweenState,
    animations: &mut AnimationState,
    scope: CameraEffectScope,
    zoom: f32,
    seconds: f32,
    id: crate::script::story::AnimationId,
) {
    start_camera_tween(
        states,
        timelines,
        None,
        Some(zoom),
        false,
        None,
        None,
        None,
        scope,
        std::time::Duration::from_secs_f32(seconds),
        CharacterEase::Linear,
        Some(id),
        animations,
    );
}

#[test]
fn virtual_camera_timelines_do_not_cancel_or_overwrite_other_views() {
    let mut states = CameraState::default();
    let mut timelines = CameraTweenState::default();
    let mut animations = AnimationState::default();
    zoom_view(
        &mut states,
        &mut timelines,
        &mut animations,
        CameraEffectScope::World,
        3.0,
        2.0,
        crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1)),
    );
    zoom_view(
        &mut states,
        &mut timelines,
        &mut animations,
        CameraEffectScope::Ui,
        2.0,
        1.0,
        crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(2)),
    );
    zoom_view(
        &mut states,
        &mut timelines,
        &mut animations,
        CameraEffectScope::Canvas,
        0.5,
        0.0,
        crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(3)),
    );
    for scope in [CameraEffectScope::World, CameraEffectScope::Ui] {
        tick_camera_view(
            states.view_mut(scope),
            timelines.views.get_mut(&scope).expect("timeline"),
            std::time::Duration::from_secs(1),
            &mut animations,
        );
    }
    assert_eq!(states.view(CameraEffectScope::World).zoom, 2.0);
    assert_eq!(states.view(CameraEffectScope::Ui).zoom, 2.0);
    assert_eq!(states.view(CameraEffectScope::Canvas).zoom, 0.5);
    assert!(animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(2))));
    assert!(animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(3))));
    assert!(!animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))));
    zoom_view(
        &mut states,
        &mut timelines,
        &mut animations,
        CameraEffectScope::Ui,
        1.0,
        0.0,
        crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(4)),
    );
    assert!(!animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))));
}

#[test]
fn virtual_camera_snapshot_resumes_at_elapsed_time_and_rebinds_wait_id() {
    let mut states = CameraState::default();
    let mut timelines = CameraTweenState::default();
    let mut animations = AnimationState::default();
    zoom_view(
        &mut states,
        &mut timelines,
        &mut animations,
        CameraEffectScope::World,
        3.0,
        2.0,
        crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1)),
    );
    tick_camera_view(
        states.view_mut(CameraEffectScope::World),
        timelines
            .views
            .get_mut(&CameraEffectScope::World)
            .expect("timeline"),
        std::time::Duration::from_millis(500),
        &mut animations,
    );
    let snapshot = crate::state::CameraSnapshot {
        views: states,
        timelines,
        ..Default::default()
    };
    let mut scene = crate::state::SceneSnapshot::default();
    scene.camera = snapshot;
    let mut restored = crate::storage::roundtrip_scene(&scene).expect("camera roundtrip").into_data().camera;
    assert_eq!(restored.views.view(CameraEffectScope::World).zoom, 1.5);
    zoom_view(
        &mut restored.views, &mut restored.timelines, &mut animations,
        CameraEffectScope::World, 3.0, 2.0,
        crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(5)),
    );
    tick_camera_view(
        restored.views.view_mut(CameraEffectScope::World),
        restored
            .timelines
            .views
            .get_mut(&CameraEffectScope::World)
            .expect("restored timeline"),
        std::time::Duration::from_millis(1500),
        &mut animations,
    );
    assert_eq!(restored.views.view(CameraEffectScope::World).zoom, 3.0);
    assert!(!animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))));
    assert!(animations.completed.contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(5))));
}

#[test]
fn orthographic_stage_camera_preserves_fine_transparent_sort_keys_across_stage_band() {
    use bevy::render::render_phase::ViewRangefinder3d;

    let mut world = World::new();
    let mut images = Assets::<Image>::default();
    let config = RuntimeLaunchConfig::default();
    {
        let mut commands = world.commands();
        setup_stage_cameras(&mut commands, &mut images, &config);
    }
    world.flush();

    let (camera_transform, projection) = world
        .query_filtered::<(&Transform, &Projection), With<WorldCamera3d>>()
        .single(&world)
        .expect("stage camera");
    assert_eq!(camera_transform.translation.z, 0.0);
    let Projection::Orthographic(ortho) = projection else {
        panic!("expected orthographic stage camera");
    };
    assert!(ortho.near < -30.0 && ortho.far > 30.0);

    let rangefinder =
        ViewRangefinder3d::from_world_from_view(&camera_transform.compute_affine());
    for (back, front) in [
        (2.00054_f32, 2.00055_f32),
        (10.00001_f32, 10.00002_f32),
        (29.00001_f32, 29.00002_f32),
    ] {
        let d_back = rangefinder.distance(&Vec3::new(0.0, 1500.0, back));
        let d_front = rangefinder.distance(&Vec3::new(0.0, 1500.0, front));
        assert!(
            d_back < d_front,
            "expected layer {back} ({d_back}) to sort strictly behind layer {front} ({d_front})"
        );
    }
}

#[test]
fn apply_scene_camera_uses_zero_base_z_for_orthographic_and_1000_for_perspective() {
    let mut world = World::new();
    let camera = world
        .spawn((
            WorldCamera,
            WorldCamera3d {
                orthographic_height: 1080.0,
            },
            Projection::Orthographic(OrthographicProjection::default_3d()),
            Transform::from_xyz(0.0, 0.0, 999.0),
            PostProcessSettings::default(),
        ))
        .id();
    let mut applied = None;
    let mut query = world.query_filtered::<(
        &WorldCamera3d,
        &mut Projection,
        &mut Transform,
        &mut PostProcessSettings,
    ), With<WorldCamera>>();

    let ortho_view = CameraView {
        projection: CameraProjectionMode::Orthographic,
        offset: Vec3::new(12.0, -8.0, 0.0),
        ..Default::default()
    };
    apply_scene_camera(&ortho_view, None, &mut applied, &mut query.query_mut(&mut world));
    assert_eq!(world.get::<Transform>(camera).unwrap().translation, Vec3::new(12.0, -8.0, 0.0));

    let persp_view = CameraView {
        projection: CameraProjectionMode::Perspective,
        offset: Vec3::new(12.0, -8.0, 5.0),
        ..Default::default()
    };
    apply_scene_camera(&persp_view, None, &mut applied, &mut query.query_mut(&mut world));
    assert_eq!(world.get::<Transform>(camera).unwrap().translation, Vec3::new(12.0, -8.0, 1005.0));
}
