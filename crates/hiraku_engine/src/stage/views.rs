//! On-demand spatial view targets, composed beneath curtains and declarative UI.
//! Hidden views keep their simulation state but do not render GPU frames.
use crate::render::world_sprite::WorldSprite;
use bevy::{
    camera::{RenderTarget, visibility::RenderLayers},
    prelude::*,
};
use std::collections::BTreeMap;

pub(crate) fn spatial_layer() -> RenderLayers {
    RenderLayers::layer(4)
}

#[derive(Component)]
pub(crate) struct ViewCamera;

#[derive(Component)]
pub(super) struct ViewSurface;

struct ViewEntities {
    camera: Entity,
    surface: Entity,
    _image: Handle<Image>,
}

#[derive(Resource, Default)]
pub(crate) struct StageViews {
    owner: Option<(u64, String)>,
    root: Option<Entity>,
    views: BTreeMap<String, ViewEntities>,
    refresh_targets: bool,
    target_render_size: Option<UVec2>,
    handoff: Option<u64>,
}

impl StageViews {
    pub(super) fn presented(&self, state: &super::runtime::StageSnapshot) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|(id, path)| *id == state.id && *path == state.path)
            && !self.refresh_targets
            && self.handoff.is_none()
    }
}

pub(super) fn clear_world(world: &mut World) {
    let mut to_despawn = Vec::new();
    if let Some(mut rendered) = world.get_resource_mut::<StageViews>() {
        if let Some(root) = rendered.root.take() {
            to_despawn.push(root);
        }
        for (_, entities) in std::mem::take(&mut rendered.views) {
            to_despawn.push(entities.camera);
            to_despawn.push(entities.surface);
        }
        *rendered = StageViews::default();
    }
    to_despawn.extend(
        world
            .query_filtered::<Entity, Or<(With<ViewCamera>, With<ViewSurface>)>>()
            .iter(world),
    );
    for entity in to_despawn {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
}

pub(crate) fn sync(
    mut commands: Commands,
    shared: Res<crate::state::SceneSharedState>,
    stage: Res<super::runtime::StageRuntime>,
    canvas: crate::display::SceneCanvas,
    mut images: ResMut<Assets<Image>>,
    mut rendered: ResMut<StageViews>,
    primary: Query<
        &Camera,
        (
            With<crate::render::camera::WorldCamera3d>,
            Without<ViewCamera>,
        ),
    >,
    mut cameras: Query<
        (
            &mut Camera,
            &mut RenderTarget,
            &mut Transform,
            &mut Projection,
            &mut bevy::camera::Exposure,
            Option<&AmbientLight>,
            &mut bevy::core_pipeline::tonemapping::Tonemapping,
            &mut bevy::core_pipeline::tonemapping::DebandDither,
            Has<bevy::camera::Hdr>,
        ),
        With<ViewCamera>,
    >,
    mut surfaces: Query<&mut WorldSprite>,
    mut redraw: super::redraw::StageRedraw,
    camera_state: Option<Res<crate::render::camera::CameraState>>,
    rendering: Option<Res<crate::RenderingSettings>>,
) {
    let state = shared.0.spatial_stage.as_ref();
    let owner = state.map(|s| (s.id, s.path.clone()));
    if owner != rendered.owner {
        redraw.request();
        rendered.handoff = None;
        if owner.is_none() {
            if let Some(root) = rendered.root.take() {
                commands.entity(root).try_despawn();
            }
            rendered.views.clear();
        }
        rendered.refresh_targets = owner.is_some() && !rendered.views.is_empty();
        rendered.owner = owner;
    }
    let Some(state) = state else { return };
    if !stage.ready(state) {
        for entities in rendered.views.values() {
            if let Ok((mut camera, ..)) = cameras.get_mut(entities.camera) {
                camera.is_active = false;
            }
        }
        redraw.request();
        return;
    }
    rendered.views.retain(|name, entities| {
        if state.views.contains_key(name) {
            true
        } else {
            commands.entity(entities.camera).try_despawn();
            commands.entity(entities.surface).try_despawn();
            false
        }
    });
    let Ok(primary) = primary.single() else {
        return;
    };
    if rendered
        .handoff
        .is_some_and(|generation| redraw.completed(generation))
    {
        for entities in rendered.views.values() {
            if let Ok(mut surface) = surfaces.get_mut(entities.surface) {
                surface.image = Some(entities._image.clone());
            }
        }
        rendered.handoff = None;
        redraw.request();
    }
    let current_render_size = canvas.render_size();
    if rendered.target_render_size != Some(current_render_size) {
        if !rendered.views.is_empty() {
            rendered.refresh_targets = true;
            redraw.request();
        }
        rendered.target_render_size = Some(current_render_size);
    }
    let refresh_targets = rendered.refresh_targets;
    let mut new_targets = refresh_targets;
    let root = *rendered.root.get_or_insert_with(|| {
        commands
            .spawn((Transform::default(), Visibility::default()))
            .id()
    });
    let exposure = stage
        .definition
        .as_ref()
        .map(|d| d.camera_exposure())
        .unwrap_or_default();
    let ambient = stage.definition.as_ref().and_then(|d| d.ambient_brightness);
    let render_settings = rendering.as_deref().copied().unwrap_or_default();
    let target_tonemapping = render_settings.bevy_tonemapping();
    let target_dither = render_settings.bevy_deband_dither();
    for (name, view) in &state.views {
        let Some(preset) = &view.camera else { continue };
        let visible = view.alpha > 0.0 || view.fade.is_some();
        let (mut pose, next) = view_camera(
            preset,
            camera_state
                .as_ref()
                .map(|state| state.view(crate::script::story::CameraEffectScope::World)),
            canvas.logical_size(),
        );
        if let Some(shake) = &view.shake {
            pose.translation += pose.rotation * shake.offset();
        }
        if let Some(entities) = rendered.views.get_mut(name) {
            let mut target_replaced = false;
            let mut replaced_image = None;
            if refresh_targets {
                let image = images.add(crate::render::camera::new_canvas_target_image(
                    current_render_size.x,
                    current_render_size.y,
                ));
                entities._image = image.clone();
                replaced_image = Some(image);
                target_replaced = true;
                redraw.request();
            }
            if let Ok((
                mut camera,
                mut render_target,
                mut current_pose,
                mut lens,
                mut current_exposure,
                current_ambient,
                mut current_tonemapping,
                mut current_dither,
                has_hdr,
            )) = cameras.get_mut(entities.camera)
            {
                if let Some(image) = replaced_image {
                    *render_target = RenderTarget::Image(image.into());
                    // Bevy's `camera_system` does not watch `Changed<RenderTarget>`,
                    // so explicitly mark `Projection` changed to recompute physical
                    // target/viewport info for the new handle on this very frame.
                    lens.set_changed();
                }
                let desired_order = primary.order - 1 - view.order as isize;
                if camera.order != desired_order {
                    redraw.request();
                    camera.order = desired_order;
                }
                if *current_tonemapping != target_tonemapping {
                    redraw.request();
                    *current_tonemapping = target_tonemapping;
                }
                if *current_dither != target_dither {
                    redraw.request();
                    *current_dither = target_dither;
                }
                if has_hdr != render_settings.hdr {
                    redraw.request();
                    if render_settings.hdr {
                        commands.entity(entities.camera).try_insert(bevy::camera::Hdr);
                    } else {
                        commands.entity(entities.camera).try_remove::<bevy::camera::Hdr>();
                    }
                }
                if current_ambient.map(|light| light.brightness) != ambient {
                    redraw.request();
                    if let Some(brightness) = ambient {
                        commands.entity(entities.camera).try_insert(AmbientLight {
                            brightness,
                            ..default()
                        });
                    } else {
                        commands.entity(entities.camera).try_remove::<AmbientLight>();
                    }
                }
                if current_exposure.ev100 != exposure.ev100 {
                    redraw.request();
                    *current_exposure = exposure;
                }
                if camera.is_active != visible {
                    redraw.request();
                    camera.is_active = visible;
                }
                if current_pose.set_if_neq(pose) {
                    redraw.request();
                }
                if view_projection_kind_values(&lens) != view_projection_kind_values(&next) {
                    *lens = next;
                    redraw.request();
                } else if target_replaced {
                    lens.set_changed();
                }
            }
            if let Ok(mut surface) = surfaces.get_mut(entities.surface) {
                let desired_size = Some(canvas.size.as_vec2());
                if surface.custom_size != desired_size {
                    redraw.request();
                    surface.custom_size = desired_size;
                }
                let clip = view.clip.plane(canvas.size.as_vec2());
                if surface.clip_plane != clip {
                    redraw.request();
                    surface.clip_plane = clip;
                }
                let color = Color::linear_rgba(1.0, 1.0, 1.0, view.alpha);
                if surface.color != color {
                    redraw.request();
                    surface.color = color;
                }
            }
            continue;
        }
        redraw.request();
        new_targets = true;
        let image = images.add(crate::render::camera::new_canvas_target_image(
            current_render_size.x,
            current_render_size.y,
        ));
        let camera = commands
            .spawn((
                ViewCamera,
                Camera3d::default(),
                target_tonemapping,
                target_dither,
                exposure,
                Camera {
                    order: primary.order - 1 - view.order as isize,
                    is_active: visible,
                    clear_color: ClearColorConfig::Custom(Color::BLACK),
                    ..default()
                },
                RenderTarget::Image(image.clone().into()),
                pose,
                next,
                spatial_layer(),
                ChildOf(root),
            ))
            .id();
        if render_settings.hdr {
            commands.entity(camera).insert(bevy::camera::Hdr);
        }
        if stage
            .definition
            .as_ref()
            .is_some_and(|definition| !definition.effects.is_empty())
        {
            commands
                .entity(camera)
                .insert(bevy::core_pipeline::prepass::DepthPrepass);
        }
        if let Some(brightness) = ambient {
            commands.entity(camera).insert(AmbientLight {
                brightness,
                ..default()
            });
        }
        let mut sprite = WorldSprite::from_image(image.clone());
        sprite.clip_plane = view.clip.plane(canvas.size.as_vec2());
        sprite.custom_size = Some(canvas.size.as_vec2());
        sprite.color = Color::linear_rgba(1.0, 1.0, 1.0, view.alpha);
        let surface = commands
            .spawn((
                sprite,
                ViewSurface,
                Pickable::IGNORE,
                Transform::from_xyz(0.0, 0.0, view.order as f32),
                Visibility::default(),
                crate::render::camera::scene_layer(),
                ChildOf(root),
            ))
            .id();
        rendered.views.insert(
            name.clone(),
            ViewEntities {
                camera,
                surface,
                _image: image,
            },
        );
    }
    if new_targets {
        rendered.handoff = Some(redraw.generation());
        rendered.refresh_targets = false;
    }
}

fn view_projection_kind_values(p: &Projection) -> (u8, f32, f32, f32, f32, f32) {
    match p {
        Projection::Custom(custom) => {
            if let Some(p) = custom.get::<crate::render::camera::FixedAspectPerspective>() {
                (0, p.fov, p.aspect_ratio, p.near, p.far, 1.0)
            } else {
                (2, 0.0, 0.0, 0.0, 0.0, 1.0)
            }
        }
        Projection::Perspective(p) => (0, p.fov, p.aspect_ratio, p.near, p.far, 1.0),
        Projection::Orthographic(p) => {
            let (width, height) = match p.scaling_mode {
                bevy::camera::ScalingMode::Fixed { width, height } => (width, height),
                bevy::camera::ScalingMode::FixedVertical { viewport_height } => {
                    (0.0, viewport_height)
                }
                _ => (0.0, 0.0),
            };
            (1, height, width, p.near, p.far, p.scale)
        }
    }
}

// Compose story camera effects with the authored stage lens, never with the
// previous frame. Canvas pictures and UI retain their presentation coordinates.
fn view_camera(
    preset: &super::StageCamera,
    state: Option<&crate::render::camera::CameraView>,
    design_size: UVec2,
) -> (Transform, Projection) {
    let design = design_size.max(UVec2::ONE);
    let design_aspect = design.x as f32 / design.y as f32;
    let mut pose = preset.pose.transform();
    let mut projection = preset.projection.projection_for_aspect(design_aspect);
    if let Some(state) = state {
        let zoom = state.zoom.max(0.01);
        match &mut projection {
            Projection::Orthographic(lens) => lens.scale /= zoom,
            Projection::Perspective(lens) => {
                lens.fov = (lens.fov / zoom).clamp(5_f32.to_radians(), 170_f32.to_radians());
            }
            Projection::Custom(custom) => {
                if let Some(lens) = custom.get_mut::<crate::render::camera::FixedAspectPerspective>() {
                    lens.fov = (lens.fov / zoom).clamp(5_f32.to_radians(), 170_f32.to_radians());
                }
            }
        }
        pose.translation += pose.rotation * state.offset;
        pose.rotation *= Quat::from_euler(
            EulerRot::XYZ,
            state.rotation.x.to_radians(),
            state.rotation.y.to_radians(),
            state.rotation.z.to_radians(),
        );
    }
    (pose, projection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_zoom_uses_authored_lens_without_accumulation() {
        let mut preset = crate::stage::definition::StageCamera {
            pose: crate::stage::definition::StageCameraPose::Fixed(crate::stage::definition::StagePose {
                position: (0.0, 0.0, 10.0),
                rotation: (0.0, 0.0, 0.0),
                scale: (1.0, 1.0, 1.0),
            }),
            projection: crate::stage::definition::StageProjection::Perspective {
                fov: 48.0,
                near: 0.1,
                far: 1000.0,
            },
        };
        let state = crate::render::camera::CameraView {
            zoom: 2.0,
            ..default()
        };
        let design = UVec2::new(1920, 1080);
        for _ in 0..3 {
            let (_, Projection::Custom(custom)) = view_camera(&preset, Some(&state), design) else {
                panic!("fixed-aspect perspective");
            };
            let lens = custom
                .get::<crate::render::camera::FixedAspectPerspective>()
                .expect("FixedAspectPerspective");
            assert!((lens.fov.to_degrees() - 24.0).abs() < 0.0001);
            assert!((lens.aspect_ratio - (1920.0 / 1080.0)).abs() < 1e-6);
        }
        preset.projection = crate::stage::definition::StageProjection::Orthographic {
            height: 12.0,
            near: 0.1,
            far: 1000.0,
        };
        let (_, Projection::Orthographic(lens)) = view_camera(&preset, Some(&state), design) else {
            panic!("orthographic");
        };
        assert_eq!(lens.scale, 0.5);
        assert!(matches!(
            lens.scaling_mode,
            bevy::camera::ScalingMode::Fixed { width, height }
                if (width - 12.0 * (1920.0 / 1080.0)).abs() < 1e-4 && (height - 12.0).abs() < 1e-6
        ));
    }

    #[test]
    fn secondary_camera_preserves_authored_aspect_under_rounded_physical_targets() {
        for (design, scale) in [
            (UVec2::new(8192, 3), 0.5_f32),
            (UVec2::new(1281, 721), 0.5_f32),
        ] {
            let (render_size, effective_scale) =
                crate::HirakuCanvas::resolve_render_resolution(design, scale);
            let canvas = crate::HirakuCanvas {
                image: Handle::default(),
                size: design,
                render_size,
                render_scale: effective_scale,
            };
            // Picking / UI logical viewport stays tightly aligned with authored design dimensions.
            let picking_logical = canvas.picking_logical_size();
            assert!(
                (picking_logical.y - design.y as f32).abs() <= 1e-3,
                "UI logical height for {design:?} @ {scale}x must stay aligned with authored height, got {picking_logical:?}"
            );
            assert!(
                (picking_logical.x - design.x as f32).abs() <= 1.0,
                "UI logical width for {design:?} @ {scale}x must stay within 1px of authored width, got {picking_logical:?}"
            );

            let expected_aspect = design.x as f32 / design.y as f32;

            // Perspective secondary camera preserves authored aspect even when updated with
            // non-exact physical target dimensions (e.g. 4096x2).
            let persp_preset = crate::stage::definition::StageCamera {
                pose: crate::stage::definition::StageCameraPose::Fixed(
                    crate::stage::definition::StagePose::default(),
                ),
                projection: crate::stage::definition::StageProjection::Perspective {
                    fov: 50.0,
                    near: 0.1,
                    far: 500.0,
                },
            };
            let (_, mut persp_proj) = view_camera(&persp_preset, None, design);
            let clip_before = persp_proj.get_clip_from_view();
            persp_proj.update(4096.0, 2.0);
            let clip_after = persp_proj.get_clip_from_view();
            assert_eq!(
                clip_before, clip_after,
                "perspective secondary projection must not warp when target rounds to 4096x2"
            );
            let Projection::Custom(custom) = &persp_proj else {
                panic!("expected FixedAspectPerspective");
            };
            let fixed_persp = custom
                .get::<crate::render::camera::FixedAspectPerspective>()
                .expect("FixedAspectPerspective");
            assert!((fixed_persp.aspect_ratio - expected_aspect).abs() < 1e-5);

            // Orthographic secondary camera uses ScalingMode::Fixed preserving exact design aspect.
            let ortho_preset = crate::stage::definition::StageCamera {
                pose: crate::stage::definition::StageCameraPose::Fixed(
                    crate::stage::definition::StagePose::default(),
                ),
                projection: crate::stage::definition::StageProjection::Orthographic {
                    height: 10.0,
                    near: 0.1,
                    far: 500.0,
                },
            };
            let (_, mut ortho_proj) = view_camera(&ortho_preset, None, design);
            ortho_proj.update(4096.0, 2.0);
            let Projection::Orthographic(ortho) = ortho_proj else {
                panic!("expected orthographic projection");
            };
            assert!(
                (ortho.area.width() / ortho.area.height() - expected_aspect).abs() < 1e-3,
                "ortho secondary view aspect must match authored design aspect {expected_aspect}, got {}",
                ortho.area.width() / ortho.area.height()
            );
        }
    }

    #[test]
    fn secondary_camera_marks_projection_changed_recomputes_order_and_resizes_surface() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<StageViews>()
            .init_resource::<crate::state::SceneSharedState>()
            .init_resource::<super::super::runtime::StageRuntime>()
            .add_systems(Update, sync);

        let initial_logical = UVec2::new(1280, 720);
        app.insert_resource(crate::HirakuCanvas::with_render_scale(
            Handle::default(),
            initial_logical,
            1.0,
        ));
        let primary = app
            .world_mut()
            .spawn((
                crate::render::camera::WorldCamera3d::from_logical_size(initial_logical),
                Camera {
                    order: -1,
                    ..default()
                },
            ))
            .id();

        let preset = crate::stage::definition::StageCamera {
            pose: crate::stage::definition::StageCameraPose::Fixed(
                crate::stage::definition::StagePose {
                    position: (0.0, 0.0, 10.0),
                    rotation: (0.0, 0.0, 0.0),
                    scale: (1.0, 1.0, 1.0),
                },
            ),
            projection: crate::stage::definition::StageProjection::Perspective {
                fov: 48.0,
                near: 0.1,
                far: 1000.0,
            },
        };
        let mut views = BTreeMap::new();
        views.insert(
            "main".to_string(),
            super::super::runtime::StageViewSnapshot {
                camera: Some(preset),
                alpha: 1.0,
                order: 0,
                ..default()
            },
        );
        let stage_snap = super::super::runtime::StageSnapshot {
            id: 1,
            path: "stages/test.stage.hson".into(),
            views,
            actors: BTreeMap::new(),
            light_colors: BTreeMap::new(),
            effects: BTreeMap::new(),
            animation: None,
        };
        let stage_def = crate::stage::definition::StageDefinition {
            scene: None,
            effects: BTreeMap::new(),
            effect_shaders: Vec::new(),
            animations: BTreeMap::new(),
            animation_handles: Vec::new(),
            unlit: false,
            shading: Default::default(),
            toon: None,
            exposure: None,
            ambient_brightness: None,
            light_source_radius: None,
            materials: BTreeMap::new(),
            lights: BTreeMap::new(),
            default_camera: "main".into(),
            anchors: BTreeMap::new(),
            cameras: BTreeMap::new(),
            scene_handle: None,
        };
        app.world_mut()
            .resource_mut::<crate::state::SceneSharedState>()
            .0
            .spatial_stage = Some(stage_snap.clone());
        app.world_mut()
            .resource_mut::<super::super::runtime::StageRuntime>()
            .set_test_ready(stage_snap.id, &stage_snap.path, stage_def);

        // Initial spawn at 1.0x with primary.order = -1.
        app.update();
        let (view_cam, view_surface, initial_img) = {
            let sv = app.world().resource::<StageViews>();
            let ent = sv.views.get("main").expect("spawned main view");
            (ent.camera, ent.surface, ent._image.clone())
        };
        assert_eq!(app.world().get::<Camera>(view_cam).unwrap().order, -2);
        assert_eq!(
            app.world().get::<WorldSprite>(view_surface).unwrap().custom_size,
            Some(Vec2::new(1280.0, 720.0))
        );

        // Simulate entering 4:3 mode (primary.order decrements -1 -> -2) + render_scale 1x -> 2x
        // + design resize to 1920x1080!
        app.world_mut().get_mut::<Camera>(primary).unwrap().order = -2;
        *app.world_mut().resource_mut::<crate::HirakuCanvas>() =
            crate::HirakuCanvas::with_render_scale(
                Handle::default(),
                UVec2::new(1920, 1080),
                2.0,
            );
        let tick_before = app.world().read_change_tick();
        app.update();

        // R7: Secondary camera order recomputed to primary.order - 1 - 0 = -3 (strictly < -2).
        assert_eq!(app.world().get::<Camera>(view_cam).unwrap().order, -3);
        // R6: RenderTarget replaced directly AND Projection marked changed on the same frame!
        let RenderTarget::Image(rt) = app.world().get::<RenderTarget>(view_cam).unwrap() else {
            panic!("expected image target");
        };
        assert_ne!(rt.handle, initial_img);
        assert_eq!(
            app.world()
                .resource::<Assets<Image>>()
                .get(&rt.handle)
                .unwrap()
                .size(),
            UVec2::new(3840, 2160)
        );
        let proj_ref = app
            .world()
            .entity(view_cam)
            .get_ref::<Projection>()
            .unwrap();
        assert!(
            proj_ref.last_changed().is_newer_than(tick_before, app.world().read_change_tick()),
            "Projection must be marked changed when secondary camera target is replaced"
        );
        // R3: Existing stage-view surface custom_size updates to the new logical size!
        assert_eq!(
            app.world().get::<WorldSprite>(view_surface).unwrap().custom_size,
            Some(Vec2::new(1920.0, 1080.0))
        );
    }
}
