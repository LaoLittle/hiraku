//! Optional extended-height presentation: the stage retains its authored lens and pixels,
//! while UI can place content in the extra space. The public canvas remains the final image.
use crate::{HirakuCanvas, UserSettings, render::camera::WorldCamera, ui::ScreenUiNode};
use bevy::{camera::{RenderTarget, ScalingMode, visibility::RenderLayers}, ecs::system::SystemParam, prelude::*};
#[cfg(test)]
use bevy::render::render_resource::TextureFormat;
use std::time::Duration;

/// Authoritative authored design canvas size (before any 4:3 vertical extension).
///
/// Maintained across `setup_stage_cameras`, `resize_stage_canvas`, and `update_aspect`
/// so runtime canvas resizes while 4:3 mode is active never revert to stale
/// `ExtendedCanvas.source` dimensions.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DesignCanvasSize(pub UVec2);

/// System set for display aspect and render-scale reconciliation.
/// Ordered in `First` before virtual-pointer bridging and picking.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DisplayAspectSync;

/// Computes the 4:3 extended vertical height for a logical wide canvas size without
/// intermediate `u32` overflow (`wide.x * 3 / 4`).
#[inline]
pub(crate) fn extended_height(wide: UVec2) -> u32 {
    let wide = wide.max(UVec2::ONE);
    let height = (u64::from(wide.x) * 3) / 4;
    height.min(u64::from(u32::MAX)) as u32
}

/// Region container for `.viewport(.design)` roots that tracks the 16:9 design
/// stage area when the output canvas is extended (e.g. 4:3 mode). Authored
/// `vw` / `vh` units on nodes are never rewritten.
#[derive(Component)]
pub(crate) struct DesignViewportRegion;

#[derive(Resource)]
pub(crate) struct ExtendedCanvas {
    pub(crate) source: HirakuCanvas,
    camera: Entity,
    sprite: Entity,
}

#[cfg(test)]
impl ExtendedCanvas {
    pub(crate) fn for_test(source: HirakuCanvas, camera: Entity, sprite: Entity) -> Self {
        Self {
            source,
            camera,
            sprite,
        }
    }
}

#[derive(Component, Clone, Copy, bevy::render::extract_component::ExtractComponent)]
#[extract_app(bevy::render::RenderApp)]
pub(crate) struct ExtendedStage;
#[derive(Component)]
pub(crate) struct CompositeCamera;

#[derive(SystemParam)]
pub(crate) struct SceneCanvas<'w> {
    output: Option<Res<'w, HirakuCanvas>>,
    extended: Option<Res<'w, ExtendedCanvas>>,
}
impl SceneCanvas<'_> {
    pub(crate) fn output_size(&self) -> Option<UVec2> {
        self.output.as_ref().map(|c| c.logical_size())
    }
    pub(crate) fn output(&self) -> &HirakuCanvas {
        self.output.as_deref().expect("initialized output canvas")
    }
    pub(crate) fn get(&self) -> Option<&HirakuCanvas> {
        self.extended
            .as_ref()
            .map(|ext| &ext.source)
            .or(self.output.as_deref())
    }
    /// Normalized `[u_min, v_min, u_max, v_max]` rect of the stage canvas inside the
    /// public output canvas. Top-aligned in 4:3 extended mode; `[0, 0, 1, 1]` otherwise.
    pub(crate) fn stage_uv_rect_in_output(&self) -> [f32; 4] {
        let Some(ext) = self.extended.as_deref() else {
            return [0.0, 0.0, 1.0, 1.0];
        };
        let output_h = self
            .output
            .as_deref()
            .map_or(ext.source.size.y, |c| c.size.y)
            .max(1) as f32;
        let stage_h = ext.source.size.y.max(1) as f32;
        [0.0, 0.0, 1.0, (stage_h / output_h).clamp(0.0, 1.0)]
    }
}

impl std::ops::Deref for SceneCanvas<'_> {
    type Target = HirakuCanvas;
    fn deref(&self) -> &HirakuCanvas {
        self.get().expect("initialized scene canvas")
    }
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(
        First,
        update_aspect
            .in_set(DisplayAspectSync)
            .run_if(resource_exists::<HirakuCanvas>)
            .run_if(resource_exists::<UserSettings>),
    )
    .add_systems(
        PostUpdate,
        sync_composite_effects.run_if(resource_exists::<ExtendedCanvas>),
    )
    .add_systems(
        PostUpdate,
        sync_design_viewport_regions.before(bevy::ui::UiSystems::Layout),
    );
}

pub(crate) fn clear_world(world: &mut World) {
    if let Some(ext) = world.remove_resource::<ExtendedCanvas>() {
        for entity in [ext.camera, ext.sprite] {
            if let Ok(entity_mut) = world.get_entity_mut(entity) {
                entity_mut.despawn();
            }
        }
    }
    let cameras: Vec<Entity> = world
        .query_filtered::<Entity, With<CompositeCamera>>()
        .iter(world)
        .collect();
    for entity in cameras {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
}

fn canvas_reconcile_needed(
    design_size: UVec2,
    four_three: bool,
    requested_render_scale: f32,
    max_dim: u32,
    output: &HirakuCanvas,
    extended: Option<&ExtendedCanvas>,
    images: &Assets<Image>,
    world_projection: Option<&Projection>,
    world_cam3d: Option<&crate::render::camera::WorldCamera3d>,
) -> bool {
    if !images.contains(&output.image) {
        return false;
    }
    let wide = design_size.max(UVec2::ONE);
    let height = extended_height(wide);
    let enabled = four_three && height > wide.y;
    let desired_output_logical = if enabled {
        UVec2::new(wide.x, height)
    } else {
        wide
    };
    let (desired_output_render, desired_output_scale) =
        HirakuCanvas::resolve_render_resolution_with_limit(
            desired_output_logical,
            requested_render_scale,
            max_dim,
        );
    let (desired_source_render, desired_source_scale) =
        HirakuCanvas::resolve_render_resolution_with_limit(wide, requested_render_scale, max_dim);

    let mode_changed = enabled != extended.is_some();
    let output_image_mismatch = images
        .get(&output.image)
        .is_some_and(|img| img.size() != desired_output_render);
    let output_changed = output.size != desired_output_logical
        || output.render_size != desired_output_render
        || (output.render_scale - desired_output_scale).abs() > 1e-6
        || output_image_mismatch;
    let source_changed = extended.is_some_and(|ext| {
        let src_mismatch = images
            .get(&ext.source.image)
            .is_some_and(|img| img.size() != desired_source_render);
        ext.source.size != wide
            || ext.source.render_size != desired_source_render
            || (ext.source.render_scale - desired_source_scale).abs() > 1e-6
            || src_mismatch
    });
    let wide_aspect = wide.x as f32 / wide.y as f32;
    let world_framing_changed = world_cam3d
        .is_some_and(|cam3d| cam3d.logical_size() != wide.as_vec2())
        || world_projection.is_some_and(|proj| match proj {
            Projection::Orthographic(ortho) => !matches!(
                ortho.scaling_mode,
                ScalingMode::Fixed { width, height }
                    if (width - wide.x as f32).abs() <= 1e-6
                        && (height - wide.y as f32).abs() <= 1e-6
            ),
            Projection::Custom(custom) => custom
                .get::<crate::render::camera::FixedAspectPerspective>()
                .is_some_and(|p| (p.aspect_ratio - wide_aspect).abs() > 1e-6),
            _ => false,
        });

    mode_changed || output_changed || source_changed || world_framing_changed
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_canvas_for_design_size(
    commands: &mut Commands,
    design_size: UVec2,
    four_three: bool,
    requested_render_scale: f32,
    max_dim: u32,
    output: &mut HirakuCanvas,
    extended: Option<&mut ExtendedCanvas>,
    images: &mut Assets<Image>,
    world_entity: Entity,
    world_target: &mut RenderTarget,
    world_camera: &mut Camera,
    world_projection: Option<Mut<'_, Projection>>,
    world_cam3d: Option<&mut crate::render::camera::WorldCamera3d>,
    composites: &mut Query<
        (&mut RenderTarget, &mut Projection),
        (With<CompositeCamera>, Without<WorldCamera>),
    >,
    sprites: &mut Query<
        (&mut Sprite, &mut Transform),
        (Without<WorldCamera>, Without<CompositeCamera>),
    >,
) -> bool {
    if !canvas_reconcile_needed(
        design_size,
        four_three,
        requested_render_scale,
        max_dim,
        output,
        extended.as_deref(),
        images,
        world_projection.as_deref(),
        world_cam3d.as_deref(),
    ) {
        return false;
    }

    let wide = design_size.max(UVec2::ONE);
    let height = extended_height(wide);
    let enabled = four_three && height > wide.y;
    let desired_output_logical = if enabled {
        UVec2::new(wide.x, height)
    } else {
        wide
    };
    let (desired_output_render, desired_output_scale) =
        HirakuCanvas::resolve_render_resolution_with_limit(
            desired_output_logical,
            requested_render_scale,
            max_dim,
        );
    let (desired_source_render, desired_source_scale) =
        HirakuCanvas::resolve_render_resolution_with_limit(wide, requested_render_scale, max_dim);

    let mode_changed = enabled != extended.is_some();

    // Always resize/update the public output HirakuCanvas first.
    {
        let Some(mut final_image) = images.get_mut(&output.image) else {
            return false;
        };
        if final_image.size() != desired_output_render {
            let mut extent = final_image.texture_descriptor.size;
            extent.width = desired_output_render.x;
            extent.height = desired_output_render.y;
            final_image.resize(extent);
        }
        output.size = desired_output_logical;
        output.render_size = desired_output_render;
        output.render_scale = desired_output_scale;
    }

    if let Some(cam3d) = world_cam3d {
        cam3d.set_logical_size(wide);
    }
    let wide_aspect = wide.x as f32 / wide.y as f32;
    let sync_world_projection = |world_projection: Option<Mut<'_, Projection>>| {
        if let Some(mut proj) = world_projection {
            match proj.as_mut() {
                Projection::Orthographic(ortho) => {
                    ortho.scaling_mode = ScalingMode::Fixed {
                        width: wide.x as f32,
                        height: wide.y as f32,
                    };
                }
                Projection::Custom(custom) => {
                    if let Some(persp) =
                        custom.get_mut::<crate::render::camera::FixedAspectPerspective>()
                    {
                        persp.aspect_ratio = wide_aspect;
                    }
                }
                _ => {}
            }
            proj.set_changed();
        }
    };

    if mode_changed {
        if let Some(ext) = extended {
            // Transition 4:3 -> 16:9
            commands.entity(ext.camera).try_despawn();
            commands.entity(ext.sprite).try_despawn();
            commands.remove_resource::<ExtendedCanvas>();
            commands
                .entity(world_entity)
                .try_remove::<ExtendedStage>()
                .try_insert(IsDefaultUiCamera);
            *world_target = RenderTarget::Image(output.image_render_target());
            sync_world_projection(world_projection);
            world_camera.order += 1;
        } else {
            // Transition 16:9 -> 4:3
            let source_image = images.add(crate::render::camera::new_canvas_target_image(
                desired_source_render.x,
                desired_source_render.y,
            ));
            let source_canvas = HirakuCanvas {
                image: source_image.clone(),
                size: wide,
                render_size: desired_source_render,
                render_scale: desired_source_scale,
            };
            *world_target = RenderTarget::Image(source_canvas.image_render_target());
            sync_world_projection(world_projection);
            commands
                .entity(world_entity)
                .try_remove::<IsDefaultUiCamera>()
                .try_insert(ExtendedStage);
            let layer = RenderLayers::layer(30);
            let scene_sprite = commands
                .spawn((
                    Sprite {
                        image: source_image,
                        custom_size: Some(wide.as_vec2()),
                        ..default()
                    },
                    layer.clone(),
                    Pickable::IGNORE,
                    Transform::from_xyz(0.0, (height - wide.y) as f32 * 0.5, 0.0),
                ))
                .id();
            let composite = commands
                .spawn((
                    Camera2d,
                    IsDefaultUiCamera,
                    CompositeCamera,
                    crate::PostProcessSettings::default(),
                    layer,
                    Projection::Orthographic(OrthographicProjection {
                        scaling_mode: ScalingMode::Fixed {
                            width: wide.x as f32,
                            height: height as f32,
                        },
                        ..OrthographicProjection::default_2d()
                    }),
                    RenderTarget::Image(output.image_render_target()),
                    Camera {
                        order: world_camera.order,
                        clear_color: ClearColorConfig::Custom(Color::BLACK),
                        ..default()
                    },
                ))
                .id();
            world_camera.order -= 1;
            commands.insert_resource(ExtendedCanvas {
                source: source_canvas,
                camera: composite,
                sprite: scene_sprite,
            });
        }
    } else if let Some(ext) = extended {
        // Staying in 4:3 mode while render_scale (or logical size) changed.
        if let Some(mut src_image) = images.get_mut(&ext.source.image)
            && src_image.size() != desired_source_render
        {
            let mut extent = src_image.texture_descriptor.size;
            extent.width = desired_source_render.x;
            extent.height = desired_source_render.y;
            src_image.resize(extent);
        }
        ext.source.size = wide;
        ext.source.render_size = desired_source_render;
        ext.source.render_scale = desired_source_scale;
        *world_target = RenderTarget::Image(ext.source.image_render_target());
        sync_world_projection(world_projection);
        if let Ok((mut comp_target, mut comp_proj)) = composites.get_mut(ext.camera) {
            *comp_target = RenderTarget::Image(output.image_render_target());
            if let Projection::Orthographic(ortho) = comp_proj.as_mut() {
                ortho.scaling_mode = ScalingMode::Fixed {
                    width: wide.x as f32,
                    height: height as f32,
                };
            }
            comp_proj.set_changed();
        }
        if let Ok((mut sprite, mut transform)) = sprites.get_mut(ext.sprite) {
            sprite.custom_size = Some(wide.as_vec2());
            transform.translation.y = (height - wide.y) as f32 * 0.5;
        }
    } else {
        // Staying in 16:9 mode while render_scale or design size changed.
        *world_target = RenderTarget::Image(output.image_render_target());
        sync_world_projection(world_projection);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn update_aspect(
    mut commands: Commands,
    settings: Res<UserSettings>,
    mut output: ResMut<HirakuCanvas>,
    mut extended: Option<ResMut<ExtendedCanvas>>,
    design_size: Option<Res<DesignCanvasSize>>,
    runtime: Option<Res<crate::script::story::ScriptRuntimeState>>,
    composition_gpu: Option<Res<crate::effect::stage_composition::CompositionGpu>>,
    mut images: ResMut<Assets<Image>>,
    render_device: Option<Res<bevy::render::renderer::RenderDevice>>,
    mut scene: Query<
        (
            Entity,
            &mut RenderTarget,
            &mut Camera,
            Option<&mut Projection>,
            Option<&mut crate::render::camera::WorldCamera3d>,
        ),
        (With<WorldCamera>, Without<CompositeCamera>),
    >,
    mut composites: Query<
        (&mut RenderTarget, &mut Projection),
        (With<CompositeCamera>, Without<WorldCamera>),
    >,
    mut sprites: Query<
        (&mut Sprite, &mut Transform),
        (Without<WorldCamera>, Without<CompositeCamera>),
    >,
    mut redraw: crate::redraw::Redraw,
) {
    // Defer physical resolution and aspect changes while a GPU frozen stage
    // composition is pending, held, or revealing so `FrozenStage::check_target`
    // never fails the runtime mid-transition. Once composition clears to Idle,
    // the next frame reconciles cleanly.
    let stage_frozen = runtime
        .as_deref()
        .is_some_and(|rt| rt.composition.uses_gpu_freeze())
        || composition_gpu
            .as_deref()
            .is_some_and(crate::effect::stage_composition::CompositionGpu::is_active);
    if stage_frozen {
        return;
    }

    let max_dim = render_device.as_deref().map_or(
        HirakuCanvas::MAX_RENDER_DIMENSION,
        |device| {
            device
                .limits()
                .max_texture_dimension_2d
                .min(HirakuCanvas::MAX_RENDER_DIMENSION)
        },
    );
    let wide = design_size
        .as_deref()
        .map(|d| d.0)
        .or_else(|| extended.as_deref().map(|e| e.source.logical_size()))
        .unwrap_or_else(|| output.logical_size())
        .max(UVec2::ONE);

    let Ok((world, mut target, mut camera, world_projection, mut world_cam3d)) =
        scene.single_mut()
    else {
        return;
    };

    // N1: Check whether any reconciliation is needed through immutable references BEFORE
    // dereferencing `ResMut<HirakuCanvas>` / `ResMut<ExtendedCanvas>` mutably, so idle ticks
    // never mark `HirakuCanvas` changed and defeat reactive rendering.
    if !canvas_reconcile_needed(
        wide,
        settings.four_three,
        settings.render_scale,
        max_dim,
        &output,
        extended.as_deref(),
        &images,
        world_projection.as_deref(),
        world_cam3d.as_deref(),
    ) {
        return;
    }

    if reconcile_canvas_for_design_size(
        &mut commands,
        wide,
        settings.four_three,
        settings.render_scale,
        max_dim,
        &mut output,
        extended.as_deref_mut(),
        &mut images,
        world,
        &mut target,
        &mut camera,
        world_projection,
        world_cam3d.as_deref_mut(),
        &mut composites,
        &mut sprites,
    ) {
        redraw.request();
    }
}

// World/background still run before the source's capture boundary. UI and canvas
// run once on the final output, so picking and visual transforms continue to agree.
fn sync_composite_effects(
    mut commands: Commands,
    world: Query<(&crate::PostProcessSettings, Option<Ref<crate::effect::program::LayerEffectShaders>>), With<WorldCamera>>,
    mut output: Query<(Entity, &mut crate::PostProcessSettings, Has<crate::effect::program::LayerEffectShaders>), (With<CompositeCamera>, Without<WorldCamera>)>,
) {
    use crate::effect::program::LayerEffectShaders;
    let (Ok((source, shaders)), Ok((entity, mut final_effects, had_shaders))) = (world.single(), output.single_mut()) else { return; };
    final_effects.set_if_neq(crate::PostProcessSettings { ui: source.ui, canvas: source.canvas, ..default() });
    if let Some(shaders) = shaders.filter(|p| p.ui.is_some() || p.canvas.is_some()) {
        if !had_shaders || shaders.is_changed() {
            commands.entity(entity).try_insert(LayerEffectShaders { ui: shaders.ui.clone(), canvas: shaders.canvas.clone(), ..default() });
        }
    } else if had_shaders { commands.entity(entity).try_remove::<LayerEffectShaders>(); }
}

pub(crate) fn sync_design_viewport_regions(
    extended: Option<Res<ExtendedCanvas>>,
    mut regions: Query<&mut Node, (With<ScreenUiNode>, With<DesignViewportRegion>)>,
) {
    let target_height = extended
        .as_ref()
        .map(|ext| vw(100.0 * ext.source.size.y as f32 / ext.source.size.x as f32))
        .unwrap_or(percent(100.0));
    for mut node in &mut regions {
        if node.width != percent(100.0) {
            node.width = percent(100.0);
        }
        if node.height != target_height {
            node.height = target_height;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_switch_preserves_stage_pixels_and_authored_viewport_units() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>().init_resource::<UserSettings>()
            .add_systems(Update, (update_aspect, sync_design_viewport_regions).chain());
        let size = UVec2::new(160, 90);
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(Image::new_target_texture(
            size.x, size.y, TextureFormat::Rgba8Unorm, Some(TextureFormat::Rgba8UnormSrgb)));
        app.insert_resource(HirakuCanvas::new(image.clone(), size));
        let world = app.world_mut().spawn((WorldCamera, IsDefaultUiCamera, Camera { order: 17, ..default() }, RenderTarget::Image(image.clone().into()))).id();
        let design_region = app.world_mut().spawn((
            ScreenUiNode,
            DesignViewportRegion,
            Node { width: percent(100.0), height: percent(100.0), ..default() },
        )).id();
        let authored = app.world_mut().spawn((
            ScreenUiNode,
            Node { top: vh(80.0), left: vw(25.0), height: vh(10.0), width: vw(50.0), ..default() },
        )).id();
        app.world_mut().resource_mut::<UserSettings>().four_three = true;
        app.update();
        let extended = app.world().resource::<ExtendedCanvas>();
        assert_eq!(extended.source.size, size);
        assert_ne!(extended.source.image, image);
        // Design viewport region tracks the 16:9 stage height (90/160 = 56.25vw).
        assert_eq!(app.world().get::<Node>(design_region).unwrap().height, vw(56.25));
        // Authored vw/vh units are NEVER mutated by display aspect switches.
        let authored_node = app.world().get::<Node>(authored).unwrap();
        assert_eq!(authored_node.top, vh(80.0));
        assert_eq!(authored_node.left, vw(25.0));
        assert_eq!(authored_node.height, vh(10.0));
        assert_eq!(authored_node.width, vw(50.0));
        assert_eq!(app.world().get::<Transform>(extended.sprite).unwrap().translation.y, 15.0);
        assert!(app.world().get::<IsDefaultUiCamera>(extended.camera).is_some());
        assert_eq!(app.world().resource::<HirakuCanvas>().size, UVec2::new(160, 120));
        assert_eq!(app.world().resource::<Assets<Image>>().get(&image).unwrap().size(), UVec2::new(160, 120));
        app.world_mut().resource_mut::<UserSettings>().four_three = false;
        app.update();
        assert_eq!(app.world().get::<Node>(design_region).unwrap().height, percent(100.0));
        let authored_node = app.world().get::<Node>(authored).unwrap();
        assert_eq!(authored_node.top, vh(80.0));
        assert_eq!(authored_node.left, vw(25.0));
        assert_eq!(authored_node.height, vh(10.0));
        assert_eq!(authored_node.width, vw(50.0));
        assert!(!app.world().contains_resource::<ExtendedCanvas>());
        assert!(app.world().get::<IsDefaultUiCamera>(world).is_some());
        assert_eq!(app.world().get::<Camera>(world).unwrap().order, 17);
        assert_eq!(app.world().resource::<HirakuCanvas>().image, image);
        assert_eq!(app.world().resource::<Assets<Image>>().get(&image).unwrap().size(), size);
    }

    #[test]
    fn render_scale_resizes_offscreen_image_while_keeping_logical_size_and_viewport_height_invariant() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<UserSettings>()
            .add_systems(Update, update_aspect);
        let logical = UVec2::new(1280, 720);
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                logical.x,
                logical.y,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ));
        app.insert_resource(HirakuCanvas::new(image.clone(), logical));
        let world_cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                IsDefaultUiCamera,
                Camera { order: -1, ..default() },
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::FixedVertical {
                        viewport_height: logical.y as f32,
                    },
                    ..OrthographicProjection::default_3d()
                }),
                RenderTarget::Image(image.clone().into()),
            ))
            .id();

        for (scale, expected_px) in [
            (0.5, UVec2::new(640, 360)),
            (1.0, UVec2::new(1280, 720)),
            (1.5, UVec2::new(1920, 1080)),
            (2.0, UVec2::new(2560, 1440)),
        ] {
            app.world_mut().resource_mut::<UserSettings>().render_scale = scale;
            app.update();

            let canvas = app.world().resource::<HirakuCanvas>();
            assert_eq!(canvas.logical_size(), logical, "logical size must stay invariant at {scale}x");
            assert_eq!(canvas.render_size(), expected_px, "render_size mismatch at {scale}x");
            assert!((canvas.render_scale() - scale).abs() < 1e-6);
            assert_eq!(
                app.world().resource::<Assets<Image>>().get(&image).unwrap().size(),
                expected_px,
                "GPU image extent mismatch at {scale}x"
            );

            let Projection::Orthographic(ortho) = app.world().get::<Projection>(world_cam).unwrap() else {
                panic!("expected orthographic projection");
            };
            assert!(
                matches!(
                    ortho.scaling_mode,
                    ScalingMode::Fixed { width, height }
                        if (width - logical.x as f32).abs() < 1e-6
                            && (height - logical.y as f32).abs() < 1e-6
                ),
                "camera fixed viewport must remain invariant at {scale}x, got {:?}",
                ortho.scaling_mode
            );
            let RenderTarget::Image(rt) = app.world().get::<RenderTarget>(world_cam).unwrap() else {
                panic!("expected image render target");
            };
            assert_eq!(rt.handle, image);
            assert!((rt.scale_factor - scale).abs() < 1e-6);
        }
    }

    #[test]
    fn runtime_dynamic_render_scale_in_normal_and_extended_four_three_modes() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<UserSettings>()
            .add_systems(Update, (update_aspect, sync_design_viewport_regions).chain());
        let wide = UVec2::new(1280, 720);
        let extended_logical = UVec2::new(1280, 960);
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                wide.x,
                wide.y,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ));
        app.insert_resource(HirakuCanvas::new(image.clone(), wide));
        let world_cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                IsDefaultUiCamera,
                Camera { order: -1, ..default() },
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::FixedVertical {
                        viewport_height: wide.y as f32,
                    },
                    ..OrthographicProjection::default_3d()
                }),
                RenderTarget::Image(image.clone().into()),
            ))
            .id();

        // 1. Enable 4:3 while at 2.0x render scale.
        {
            let mut settings = app.world_mut().resource_mut::<UserSettings>();
            settings.render_scale = 2.0;
            settings.four_three = true;
        }
        app.update();

        let ext = app.world().resource::<ExtendedCanvas>();
        assert_eq!(ext.source.logical_size(), wide);
        assert_eq!(ext.source.render_size(), UVec2::new(2560, 1440));
        assert!((ext.source.render_scale() - 2.0).abs() < 1e-6);
        let source_img = ext.source.image.clone();
        let composite_cam = ext.camera;
        let scene_sprite = ext.sprite;
        assert_eq!(
            app.world().resource::<Assets<Image>>().get(&source_img).unwrap().size(),
            UVec2::new(2560, 1440)
        );
        assert_eq!(
            app.world().get::<Sprite>(scene_sprite).unwrap().custom_size,
            Some(wide.as_vec2()),
            "ExtendedCanvas scene sprite must preserve logical world dimensions at 2.0x"
        );
        assert_eq!(app.world().resource::<HirakuCanvas>().logical_size(), extended_logical);
        assert_eq!(app.world().resource::<HirakuCanvas>().render_size(), UVec2::new(2560, 1920));
        assert_eq!(
            app.world().resource::<Assets<Image>>().get(&image).unwrap().size(),
            UVec2::new(2560, 1920)
        );
        let RenderTarget::Image(comp_rt) = app.world().get::<RenderTarget>(composite_cam).unwrap() else {
            panic!("expected composite image target");
        };
        assert_eq!(comp_rt.handle, image);
        assert!((comp_rt.scale_factor - 2.0).abs() < 1e-6);

        // 2. Dynamically switch render_scale 2.0x -> 0.5x while staying in 4:3 mode.
        app.world_mut().resource_mut::<UserSettings>().render_scale = 0.5;
        app.update();
        let ext = app.world().resource::<ExtendedCanvas>();
        assert_eq!(ext.source.logical_size(), wide);
        assert_eq!(ext.source.render_size(), UVec2::new(640, 360));
        assert!((ext.source.render_scale() - 0.5).abs() < 1e-6);
        assert_eq!(
            app.world().resource::<Assets<Image>>().get(&source_img).unwrap().size(),
            UVec2::new(640, 360)
        );
        assert_eq!(app.world().resource::<HirakuCanvas>().logical_size(), extended_logical);
        assert_eq!(app.world().resource::<HirakuCanvas>().render_size(), UVec2::new(640, 480));
        assert_eq!(
            app.world().resource::<Assets<Image>>().get(&image).unwrap().size(),
            UVec2::new(640, 480)
        );
        let RenderTarget::Image(world_rt) = app.world().get::<RenderTarget>(world_cam).unwrap() else {
            panic!("expected world image target");
        };
        assert!((world_rt.scale_factor - 0.5).abs() < 1e-6);
        let RenderTarget::Image(comp_rt) = app.world().get::<RenderTarget>(composite_cam).unwrap() else {
            panic!("expected composite image target");
        };
        assert!((comp_rt.scale_factor - 0.5).abs() < 1e-6);

        // 3. Disable 4:3 while at 1.5x -> restores 16:9 directly at 1.5x!
        {
            let mut settings = app.world_mut().resource_mut::<UserSettings>();
            settings.render_scale = 1.5;
            settings.four_three = false;
        }
        app.update();
        assert!(!app.world().contains_resource::<ExtendedCanvas>());
        assert!(app.world().get::<IsDefaultUiCamera>(world_cam).is_some());
        assert_eq!(app.world().resource::<HirakuCanvas>().logical_size(), wide);
        assert_eq!(app.world().resource::<HirakuCanvas>().render_size(), UVec2::new(1920, 1080));
        assert_eq!(
            app.world().resource::<Assets<Image>>().get(&image).unwrap().size(),
            UVec2::new(1920, 1080)
        );
        let RenderTarget::Image(world_rt) = app.world().get::<RenderTarget>(world_cam).unwrap() else {
            panic!("expected world image target");
        };
        assert_eq!(world_rt.handle, image);
        assert!((world_rt.scale_factor - 1.5).abs() < 1e-6);
    }

    #[test]
    fn invalid_and_excessive_render_scales_clamp_safely() {
        let logical = UVec2::new(1280, 720);
        for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (render_size, scale) = HirakuCanvas::resolve_render_resolution(logical, invalid);
            assert_eq!(render_size, logical, "invalid scale {invalid} must fall back to 1.0x");
            assert_eq!(scale, 1.0);
        }
        let (min_size, min_scale) = HirakuCanvas::resolve_render_resolution(logical, 0.05);
        assert_eq!(min_scale, HirakuCanvas::MIN_RENDER_SCALE);
        assert_eq!(min_size, UVec2::new(320, 180));

        let (max_size, max_scale) = HirakuCanvas::resolve_render_resolution(logical, 12.0);
        assert_eq!(max_scale, HirakuCanvas::MAX_RENDER_SCALE);
        assert_eq!(max_size, UVec2::new(5120, 2880));

        // Excessive dimensions (4096x2304 @ 4.0x = 16384x9216) clamp uniformly to <= 8192 preserving 16:9.
        let (clamped_size, clamped_scale) =
            HirakuCanvas::resolve_render_resolution(UVec2::new(4096, 2304), 4.0);
        assert_eq!(clamped_size, UVec2::new(8192, 4608));
        assert!((clamped_scale - 2.0).abs() < 1e-6);

        // Device-specific lower limit (e.g. 4096 WebGL2 GPU) clamps uniformly as well.
        let (gpu_clamped, gpu_scale) =
            HirakuCanvas::resolve_render_resolution_with_limit(UVec2::new(2560, 1440), 2.0, 4096);
        assert_eq!(gpu_clamped, UVec2::new(4096, 2304));
        assert!((gpu_scale - 1.6).abs() < 1e-6);
    }

    #[test]
    fn canvas_screenshot_matches_camera_normalized_render_target_across_scales() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(
            Image::new_target_texture(
                1280,
                720,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ),
        );

        for (logical, requested_scale, max_dim) in [
            (UVec2::new(1280, 720), 0.5, HirakuCanvas::MAX_RENDER_DIMENSION),
            (UVec2::new(1280, 720), 1.5, HirakuCanvas::MAX_RENDER_DIMENSION),
            (UVec2::new(1280, 720), 2.0, HirakuCanvas::MAX_RENDER_DIMENSION),
            (UVec2::new(2560, 1440), 2.0, 4096), // GPU-clamped -> 1.6x
        ] {
            let (render_size, render_scale) =
                HirakuCanvas::resolve_render_resolution_with_limit(logical, requested_scale, max_dim);
            let canvas = HirakuCanvas {
                image: image.clone(),
                size: logical,
                render_size,
                render_scale,
            };
            let camera_rt = RenderTarget::Image(canvas.image_render_target()).normalize(None);
            let screenshot = canvas.screenshot();
            let screenshot_rt = screenshot.0.normalize(None);
            assert_eq!(
                screenshot_rt, camera_rt,
                "Screenshot normalized target must match camera target at scale {render_scale}"
            );
        }
    }

    #[test]
    fn aspect_and_resolution_changes_defer_while_frozen_stage_is_active_then_apply() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<UserSettings>()
            .init_resource::<crate::script::story::ScriptRuntimeState>()
            .init_resource::<crate::effect::stage_composition::CompositionGpu>()
            .add_systems(Update, update_aspect);
        let logical = UVec2::new(1280, 720);
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                logical.x,
                logical.y,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ));
        app.insert_resource(HirakuCanvas::new(image.clone(), logical));
        app.insert_resource(DesignCanvasSize(logical));
        app.world_mut().spawn((
            WorldCamera,
            IsDefaultUiCamera,
            Camera { order: -1, ..default() },
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::Fixed {
                    width: logical.x as f32,
                    height: logical.y as f32,
                },
                ..OrthographicProjection::default_3d()
            }),
            RenderTarget::Image(image.clone().into()),
        ));

        // Hold a frozen stage composition and request a render_scale + 4:3 change.
        app.world_mut()
            .resource_mut::<crate::script::story::ScriptRuntimeState>()
            .composition =
            crate::scene::composition::CompositionState::Held(crate::script::story::ScriptRequestId(1));
        app.world_mut()
            .resource_mut::<crate::effect::stage_composition::CompositionGpu>()
            .capture();
        {
            let mut settings = app.world_mut().resource_mut::<UserSettings>();
            settings.render_scale = 2.0;
            settings.four_three = true;
        }
        app.update();

        // Must be deferred: neither logical size, physical render_size, nor GPU image changed.
        let canvas = app.world().resource::<HirakuCanvas>();
        assert_eq!(canvas.logical_size(), logical);
        assert_eq!(canvas.render_size(), logical);
        assert!((canvas.render_scale() - 1.0).abs() < 1e-6);
        assert_eq!(
            app.world().resource::<Assets<Image>>().get(&image).unwrap().size(),
            logical
        );
        assert!(!app.world().contains_resource::<ExtendedCanvas>());

        // Complete the frozen composition -> first frame after completion applies cleanly.
        app.world_mut()
            .resource_mut::<crate::script::story::ScriptRuntimeState>()
            .composition = crate::scene::composition::CompositionState::Idle;
        app.world_mut()
            .resource_mut::<crate::effect::stage_composition::CompositionGpu>()
            .clear();
        app.update();

        let canvas = app.world().resource::<HirakuCanvas>();
        assert_eq!(canvas.logical_size(), UVec2::new(1280, 960));
        assert_eq!(canvas.render_size(), UVec2::new(2560, 1920));
        assert!((canvas.render_scale() - 2.0).abs() < 1e-6);
        assert!(app.world().contains_resource::<ExtendedCanvas>());
    }

    #[test]
    fn runtime_canvas_resize_while_four_three_is_active_does_not_revert() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<UserSettings>()
            .init_resource::<crate::RuntimeLaunchConfig>()
            .add_systems(Update, update_aspect);
        let initial = UVec2::new(1280, 720);
        let resized = UVec2::new(1920, 1080);
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                initial.x,
                initial.y,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ));
        app.insert_resource(HirakuCanvas::new(image.clone(), initial));
        app.insert_resource(DesignCanvasSize(initial));
        let world_cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                crate::render::camera::WorldCamera3d::from_logical_size(initial),
                IsDefaultUiCamera,
                Camera { order: -1, ..default() },
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::Fixed {
                        width: initial.x as f32,
                        height: initial.y as f32,
                    },
                    ..OrthographicProjection::default_3d()
                }),
                RenderTarget::Image(image.clone().into()),
            ))
            .id();

        app.world_mut().resource_mut::<UserSettings>().four_three = true;
        app.update();
        assert_eq!(app.world().resource::<HirakuCanvas>().logical_size(), UVec2::new(1280, 960));

        // Resize design canvas to 1920x1080 while 4:3 mode is active.
        let mut system_state = bevy::ecs::system::SystemState::<(
            Commands,
            ResMut<HirakuCanvas>,
            Option<ResMut<ExtendedCanvas>>,
            Option<ResMut<DesignCanvasSize>>,
            ResMut<crate::RuntimeLaunchConfig>,
            ResMut<Assets<Image>>,
            Query<
                (
                    Entity,
                    &mut Projection,
                    &mut crate::render::camera::WorldCamera3d,
                    &mut RenderTarget,
                    &mut Camera,
                ),
                (With<WorldCamera>, Without<CompositeCamera>),
            >,
            Query<(&mut RenderTarget, &mut Projection), (With<CompositeCamera>, Without<WorldCamera>)>,
            Query<(&mut Sprite, &mut Transform), (Without<WorldCamera>, Without<CompositeCamera>)>,
        )>::new(app.world_mut());
        {
            let (
                mut commands,
                mut canvas,
                mut extended,
                mut design_size,
                mut config,
                mut images,
                mut world_cameras,
                mut composites,
                mut sprites,
            ) = system_state.get_mut(app.world_mut()).unwrap();
            crate::render::camera::resize_stage_canvas(
                &mut commands,
                resized,
                true,
                1.0,
                HirakuCanvas::MAX_RENDER_DIMENSION,
                &mut canvas,
                extended.as_deref_mut(),
                design_size.as_deref_mut(),
                &mut config,
                &mut images,
                &mut world_cameras,
                &mut composites,
                &mut sprites,
            );
        }
        system_state.apply(app.world_mut());

        // Subsequent update_aspect ticks must keep 1920x1080 source and 1920x1440 output!
        app.update();
        app.update();

        assert_eq!(app.world().resource::<DesignCanvasSize>().0, resized);
        let ext = app.world().resource::<ExtendedCanvas>();
        assert_eq!(ext.source.logical_size(), resized);
        assert_eq!(
            app.world().resource::<HirakuCanvas>().logical_size(),
            UVec2::new(1920, 1440)
        );
        assert_eq!(
            app.world().get::<Sprite>(ext.sprite).unwrap().custom_size,
            Some(resized.as_vec2())
        );
        assert_eq!(
            app.world().get::<Transform>(ext.sprite).unwrap().translation.y,
            180.0
        );
        let Projection::Orthographic(ortho) = app.world().get::<Projection>(world_cam).unwrap()
        else {
            panic!("expected orthographic projection");
        };
        assert!(matches!(
            ortho.scaling_mode,
            ScalingMode::Fixed { width, height }
                if (width - 1920.0).abs() < 1e-6 && (height - 1080.0).abs() < 1e-6
        ));
    }

    #[test]
    fn non_integer_scaled_and_thin_canvases_preserve_exact_fixed_world_framing_and_u64_extended_height() {
        // R16: extended_height must not saturate u32 before division.
        assert_eq!(
            extended_height(UVec2::new(2_000_000_000, 1_000_000_000)),
            1_500_000_000
        );

        // R8: thin/non-integer canvas uses exact ScalingMode::Fixed { width, height }.
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<UserSettings>()
            .add_systems(Update, update_aspect);
        let thin = UVec2::new(8192, 3);
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::new_target_texture(
                thin.x,
                thin.y,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ));
        app.insert_resource(HirakuCanvas::new(image.clone(), thin));
        app.insert_resource(DesignCanvasSize(thin));
        let cam = app
            .world_mut()
            .spawn((
                WorldCamera,
                IsDefaultUiCamera,
                Camera { order: -1, ..default() },
                Projection::Orthographic(OrthographicProjection {
                    scaling_mode: ScalingMode::FixedVertical { viewport_height: 3.0 },
                    ..OrthographicProjection::default_3d()
                }),
                RenderTarget::Image(image.clone().into()),
            ))
            .id();
        app.world_mut().resource_mut::<UserSettings>().render_scale = 0.5;
        app.update();
        let Projection::Orthographic(ortho) = app.world().get::<Projection>(cam).unwrap() else {
            panic!("expected orthographic projection");
        };
        assert!(matches!(
            ortho.scaling_mode,
            ScalingMode::Fixed { width, height }
                if (width - 8192.0).abs() < 1e-6 && (height - 3.0).abs() < 1e-6
        ));
    }

    #[test]
    fn noop_update_aspect_does_not_mark_canvas_changed_or_request_redraw() {
        use bevy::window::RequestRedraw;

        #[derive(Resource, Default)]
        struct ChangeCounter {
            canvas_changed: usize,
            extended_changed: usize,
            redraws: usize,
        }

        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<UserSettings>()
            .init_resource::<ChangeCounter>()
            .add_message::<RequestRedraw>()
            .add_systems(
                Update,
                (
                    update_aspect,
                    |canvas: Res<HirakuCanvas>,
                     extended: Option<Res<ExtendedCanvas>>,
                     mut redraws: MessageReader<RequestRedraw>,
                     mut counter: ResMut<ChangeCounter>| {
                        if canvas.is_changed() {
                            counter.canvas_changed += 1;
                        }
                        if extended.is_some_and(|e| e.is_changed()) {
                            counter.extended_changed += 1;
                        }
                        counter.redraws += redraws.read().count();
                    },
                )
                    .chain(),
            );
        let size = UVec2::new(1280, 720);
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(
            Image::new_target_texture(
                size.x,
                size.y,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            ),
        );
        app.insert_resource(HirakuCanvas::new(image.clone(), size));
        app.insert_resource(DesignCanvasSize(size));
        app.world_mut().spawn((
            WorldCamera,
            IsDefaultUiCamera,
            crate::render::camera::WorldCamera3d::from_logical_size(size),
            Camera {
                order: -1,
                ..default()
            },
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::Fixed {
                    width: size.x as f32,
                    height: size.y as f32,
                },
                ..OrthographicProjection::default_3d()
            }),
            RenderTarget::Image(image.clone().into()),
        ));

        // Initial tick settles newly inserted resource.
        app.update();
        *app.world_mut().resource_mut::<ChangeCounter>() = ChangeCounter::default();

        // Idle 16:9 ticks must NOT mark HirakuCanvas changed or request redraws.
        app.update();
        app.update();
        let c = app.world().resource::<ChangeCounter>();
        assert_eq!(c.canvas_changed, 0, "idle 16:9 tick must not mark HirakuCanvas changed");
        assert_eq!(c.redraws, 0, "idle 16:9 tick must not request redraw");

        // Switch to 4:3 (1 tick mutates canvas + spawns ExtendedCanvas).
        app.world_mut().resource_mut::<UserSettings>().four_three = true;
        app.update();
        assert_eq!(app.world().resource::<ChangeCounter>().canvas_changed, 1);

        // Idle 4:3 ticks must NOT mark HirakuCanvas or ExtendedCanvas changed or request redraws.
        *app.world_mut().resource_mut::<ChangeCounter>() = ChangeCounter::default();
        app.update();
        app.update();
        let c = app.world().resource::<ChangeCounter>();
        assert_eq!(c.canvas_changed, 0, "idle 4:3 tick must not mark HirakuCanvas changed");
        assert_eq!(c.extended_changed, 0, "idle 4:3 tick must not mark ExtendedCanvas changed");
        assert_eq!(c.redraws, 0, "idle 4:3 tick must not request redraw");
    }
}

/// Remove transition time, not the authored final composition or its completion receipts.
/// Explicit delays, dialogue, movies and sound keep their independent clocks.
pub(crate) fn suppress_transition(command: &mut crate::script::story::ScriptCommand) {
    use crate::{scene::{composition::CompositionCommand, pictures::PictureCommand as P},
        script::story::{CameraCommand as C, CharacterCommand as A, ScriptCommand as S, StageCommand as G, UiCommand}, stage::StageRuntimeCommand as V};
    match command {
        S::Camera(C::Set { duration, .. } | C::Shake { duration, .. })
        | S::Character(A::Hide { duration, .. })
        | S::Ui(UiCommand::SetPrinterVisible { duration, .. } | UiCommand::HideOverlay { duration, .. }) => *duration = Duration::ZERO,
        S::Camera(C::SetPersistentShake(shake)) => *shake = None,
        S::Stage(G::Composition { transition: CompositionCommand::Reveal { duration, mask, .. }, .. }) => { *duration = Duration::ZERO; *mask = None; }
        S::Stage(G::SetCurtain { fade, mask, .. }) => { *fade = None; *mask = None; }
        S::Stage(G::SetBackground { fade, .. }) => *fade = None,
        S::Stage(G::Spatial(V::Camera { animation, .. } | V::Shake { animation, .. } | V::View { animation, .. }))
        | S::Character(A::Tint { animation, .. } | A::Blur { animation, .. }) => animation.seconds = 0.0,
        S::Character(A::Motion { transition, .. }) => transition.animation.seconds = 0.0,
        S::Character(A::ClipMotion { duration, .. }) => *duration = Some(Duration::ZERO),
        S::Character(A::Show { fade, dissolve, placement_animation, .. }) => {
            *fade = None; *dissolve = None;
            if let Some(animation) = placement_animation { animation.seconds = 0.0; }
        }
        S::Stage(G::Picture(P::Show { seconds, dissolve, .. })) => { *seconds = 0.0; *dissolve = None; }
        S::Stage(G::Picture(P::Tint { seconds, .. } | P::Blur { seconds, .. } | P::Hide { seconds, .. }
            | P::Exit { seconds, .. } | P::Oscillate { seconds, .. } | P::Transform { seconds, .. })) => *seconds = 0.0,
        S::Stage(G::Picture(P::AnimateX { step_seconds, .. })) => *step_seconds = 0.0,
        _ => (),
    }
}
