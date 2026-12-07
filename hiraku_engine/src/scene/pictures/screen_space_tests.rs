use super::screen_picture_transform;
use bevy::camera::{CameraProjection, ScalingMode};
use bevy::prelude::*;

fn ortho_2d(canvas: Vec2, zoom: f32) -> Projection {
    let mut ortho = OrthographicProjection::default_3d();
    ortho.scaling_mode = ScalingMode::FixedVertical {
        viewport_height: canvas.y,
    };
    ortho.near = -2000.0;
    ortho.far = 2000.0;
    ortho.scale = 1.0 / zoom;
    ortho.update(canvas.x, canvas.y);
    Projection::Orthographic(ortho)
}

#[test]
fn screen_space_on_2d_orthographic_stage_preserves_authored_world_depth_and_pins_viewport() {
    let canvas = Vec2::new(1920.0, 1080.0);
    let camera = Transform::from_xyz(120.0, -40.0, 0.0);
    let projection = ortho_2d(canvas, 2.0);

    let window_layer = 10.00246_f32;
    let frame_layer = 10.00247_f32;
    let world = screen_picture_transform(
        Transform::from_xyz(200.0, -100.0, window_layer),
        canvas,
        &camera,
        &projection,
        false,
    );

    // Pinned to the zoomed/panned viewport in XY and scale.
    assert!((world.translation.x - (120.0 + 100.0)).abs() < 1e-3);
    assert!((world.translation.y - (-40.0 - 50.0)).abs() < 1e-3);
    assert!((world.scale.x - 0.5).abs() < 1e-4);
    assert!((world.scale.y - 0.5).abs() < 1e-4);
    // Preserves bit-exact world Z so higher-layer world pictures/actors sort in front.
    assert_eq!(world.translation.z, window_layer);
    assert!(world.translation.z < frame_layer);
    assert!(world.translation.z < crate::scene::STAGE_Z_OVERLAY);
}

#[test]
fn screen_space_on_spatial_stage_stays_in_front_of_stage_geometry_and_keeps_layer_order() {
    let canvas = Vec2::new(2560.0, 1440.0);
    let camera = Transform::from_xyz(0.0, 1.5, 5.0);
    let mut persp = PerspectiveProjection::default();
    persp.update(canvas.x, canvas.y);
    let projection = Projection::Perspective(persp);

    let back = screen_picture_transform(
        Transform::from_xyz(0.0, 0.0, 20.0),
        canvas,
        &camera,
        &projection,
        true,
    );
    let front = screen_picture_transform(
        Transform::from_xyz(0.0, 0.0, 25.0),
        canvas,
        &camera,
        &projection,
        true,
    );
    assert!(front.translation.z > back.translation.z);
    assert!(back.translation.z < camera.translation.z);
}
