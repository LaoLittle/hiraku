//! Optional extended-height presentation: the stage retains its authored lens and pixels,
//! while UI can place content in the extra space. The public canvas remains the final image.
use crate::{HirakuCanvas, UserSettings, render::camera::WorldCamera, ui::ScreenUiNode};
use bevy::{camera::{RenderTarget, ScalingMode, visibility::RenderLayers}, ecs::system::SystemParam, prelude::*};
#[cfg(test)]
use bevy::render::render_resource::TextureFormat;
use std::time::Duration;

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
    pub(crate) fn output_size(&self) -> Option<UVec2> { self.output.as_ref().map(|c| c.size) }
    pub(crate) fn output(&self) -> &HirakuCanvas { self.output.as_deref().expect("initialized output canvas") }
    pub(crate) fn get(&self) -> Option<&HirakuCanvas> {
        self.extended.as_ref().map(|ext| &ext.source).or(self.output.as_deref())
    }
}

impl std::ops::Deref for SceneCanvas<'_> {
    type Target = HirakuCanvas;
    fn deref(&self) -> &HirakuCanvas { self.get().expect("initialized scene canvas") }
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(PreUpdate, update_aspect.run_if(resource_exists::<HirakuCanvas>))
        .add_systems(PostUpdate, sync_composite_effects.run_if(resource_exists::<ExtendedCanvas>))
        .add_systems(PostUpdate, sync_design_viewport_regions.before(bevy::ui::UiSystems::Layout));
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

fn update_aspect(
    mut commands: Commands, settings: Res<UserSettings>, mut output: ResMut<HirakuCanvas>,
    extended: Option<Res<ExtendedCanvas>>, mut images: ResMut<Assets<Image>>,
    mut scene: Query<(Entity, &mut RenderTarget, &mut Camera), With<WorldCamera>>,
    mut redraw: crate::redraw::Redraw,
) {
    let wide = extended.as_ref().map_or(output.size, |e| e.source.size);
    let height = wide.x.saturating_mul(3) / 4;
    let enabled = settings.four_three && height > wide.y;
    if enabled == extended.is_some() { return; }
    let Ok((world, mut target, mut camera)) = scene.single_mut() else { return };
    {
        let Some(mut final_image) = images.get_mut(&output.image) else { return };
        let mut extent = final_image.texture_descriptor.size;
        extent.height = if enabled { height } else { wide.y };
        final_image.resize(extent);
        output.size.y = extent.height;
    }
    if let Some(ext) = extended {
        commands.entity(ext.camera).try_despawn();
        commands.entity(ext.sprite).try_despawn();
        commands.remove_resource::<ExtendedCanvas>();
        commands.entity(world).try_remove::<ExtendedStage>().try_insert(IsDefaultUiCamera);
        *target = RenderTarget::Image(output.image.clone().into());
        camera.order += 1;
    } else {
        let image = images.add(crate::render::camera::new_canvas_target_image(wide.x, wide.y));
        *target = RenderTarget::Image(image.clone().into());
        commands.entity(world).try_remove::<IsDefaultUiCamera>().try_insert(ExtendedStage);
        let layer = RenderLayers::layer(30);
        let scene_sprite = commands.spawn((Sprite::from_image(image.clone()), layer.clone(), Pickable::IGNORE,
            Transform::from_xyz(0.0, (height-wide.y) as f32 * 0.5, 0.0))).id();
        let composite = commands.spawn((Camera2d, IsDefaultUiCamera, CompositeCamera, crate::PostProcessSettings::default(), layer,
            Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::FixedVertical { viewport_height: height as f32 }, ..OrthographicProjection::default_2d() }),
            RenderTarget::Image(output.image.clone().into()),
            Camera { order: camera.order, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() },
        )).id();
        camera.order -= 1;
        commands.insert_resource(ExtendedCanvas { source: HirakuCanvas { image, size: wide }, camera: composite, sprite: scene_sprite });
    }
    redraw.request();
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
        app.insert_resource(HirakuCanvas { image: image.clone(), size });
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
