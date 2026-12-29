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
        );
        if let Some(shake) = &view.shake {
            pose.translation += pose.rotation * shake.offset();
        }
        if let Some(entities) = rendered.views.get_mut(name) {
            if refresh_targets {
                let image = images.add(crate::render::camera::new_canvas_target_image(
                    canvas.size.x,
                    canvas.size.y,
                ));
                commands
                    .entity(entities.camera)
                    .try_insert(RenderTarget::Image(image.clone().into()));
                entities._image = image;
                redraw.request();
            }
            if let Ok((
                mut camera,
                mut current_pose,
                mut lens,
                mut current_exposure,
                current_ambient,
                mut current_tonemapping,
                mut current_dither,
                has_hdr,
            )) = cameras.get_mut(entities.camera)
            {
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
                if super::runtime::projection_kind_values(&lens)
                    != super::runtime::projection_kind_values(&next)
                {
                    *lens = next;
                    redraw.request();
                }
            }
            if let Ok(mut surface) = surfaces.get_mut(entities.surface) {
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
            canvas.size.x,
            canvas.size.y,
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

// Compose story camera effects with the authored stage lens, never with the
// previous frame. Canvas pictures and UI retain their presentation coordinates.
fn view_camera(
    preset: &super::StageCamera,
    state: Option<&crate::render::camera::CameraView>,
) -> (Transform, Projection) {
    let mut pose = preset.pose.transform();
    let mut projection = preset.projection.projection();
    if let Some(state) = state {
        let zoom = state.zoom.max(0.01);
        match &mut projection {
            Projection::Orthographic(lens) => lens.scale /= zoom,
            Projection::Perspective(lens) => {
                lens.fov = (lens.fov / zoom).clamp(5_f32.to_radians(), 170_f32.to_radians());
            }
            _ => {}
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
        for _ in 0..3 {
            let (_, Projection::Perspective(lens)) = view_camera(&preset, Some(&state)) else {
                panic!("perspective");
            };
            assert!((lens.fov.to_degrees() - 24.0).abs() < 0.0001);
        }
        preset.projection = crate::stage::definition::StageProjection::Orthographic {
            height: 12.0,
            near: 0.1,
            far: 1000.0,
        };
        let (_, Projection::Orthographic(lens)) = view_camera(&preset, Some(&state)) else {
            panic!("orthographic");
        };
        assert_eq!(lens.scale, 0.5);
    }
}
