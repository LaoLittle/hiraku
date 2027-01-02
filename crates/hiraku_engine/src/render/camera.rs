use crate::{
    HirakuCanvas, RuntimeLaunchConfig,
    effect::post_process::PostProcessSettings,
    scene::{AnimationState, apply_character_ease, complete_missing_animation, tween_fraction},
    script::{story::{CameraEffectScope, CameraProjectionMode}},
};
use crate::{effect::{custom::CustomScreenEffectPlayer, transition::RuleTransitionPlayer}, scene::{BackgroundLayer, ChoiceUi, DialogueRoot, FocusedActorPart, OverlayMarker, PauseMenuRoot, SpriteActor}, script::story::CharacterEase, ui::ScreenUiRoot};
use bevy::{
    camera::{RenderTarget, ScalingMode, visibility::RenderLayers},
    prelude::*,
    render::render_resource::TextureFormat,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const CAMERA_SCOPES: [CameraEffectScope; 4] = [
    CameraEffectScope::Background,
    CameraEffectScope::World,
    CameraEffectScope::Ui,
    CameraEffectScope::Canvas,
];

#[cfg(test)]
mod virtual_camera_tests;

/// Static background artwork and background-only effects such as rain or fog.
pub const BACKGROUND_LAYER: usize = 0;
/// Normal scene actors and props.
pub const SCENE_LAYER: usize = 1;
/// Isolated actors/props that must remain separable for focus effects.
pub const FOCUS_LAYER: usize = 2;
/// Engine UI. This layer is intentionally unaffected by world post-processing.
pub const UI_LAYER: usize = 3;

pub fn background_layer() -> RenderLayers {
    RenderLayers::layer(BACKGROUND_LAYER)
}

pub fn scene_layer() -> RenderLayers {
    RenderLayers::layer(SCENE_LAYER)
}

pub fn focus_layer() -> RenderLayers {
    RenderLayers::layer(FOCUS_LAYER)
}

pub fn ui_layer() -> RenderLayers {
    RenderLayers::layer(UI_LAYER)
}

/// Cameras transformed together by story-level zoom, pan and shake.
#[derive(Component, Clone, Copy, bevy::render::extract_component::ExtractComponent)]
#[extract_app(bevy::render::RenderApp)]
pub struct WorldCamera;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum World3dLayer {
    Background,
    Scene,
    Focus,
}

/// Marks a 3D mesh for one of Hiraku's semantic render phases.
#[derive(Component, Clone, Copy, Debug)]
pub struct World3dObject {
    pub layer: World3dLayer,
}

/// Perspective projection locked to an explicit authored design aspect ratio so
/// rounded physical offscreen render targets (e.g. non-integer fractional `render_scale`)
/// never distort camera framing when Bevy runs `CameraProjection::update`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FixedAspectPerspective {
    pub fov: f32,
    pub aspect_ratio: f32,
    pub near: f32,
    pub far: f32,
}

impl FixedAspectPerspective {
    #[inline]
    pub(crate) fn new(fov: f32, aspect_ratio: f32, near: f32, far: f32) -> Self {
        let aspect_ratio = if aspect_ratio.is_finite() && aspect_ratio > 0.0 {
            aspect_ratio
        } else {
            16.0 / 9.0
        };
        Self {
            fov,
            aspect_ratio,
            near,
            far,
        }
    }

    #[inline]
    fn as_perspective(&self) -> PerspectiveProjection {
        PerspectiveProjection {
            fov: self.fov,
            aspect_ratio: self.aspect_ratio,
            near: self.near,
            far: self.far,
            ..default()
        }
    }
}

impl bevy::camera::CameraProjection for FixedAspectPerspective {
    fn get_clip_from_view(&self) -> Mat4 {
        self.as_perspective().get_clip_from_view()
    }

    fn get_clip_from_view_for_sub(&self, sub_view: &bevy::camera::SubCameraView) -> Mat4 {
        self.as_perspective().get_clip_from_view_for_sub(sub_view)
    }

    fn update(&mut self, _width: f32, _height: f32) {
        // Intentionally preserve authored `self.aspect_ratio` regardless of rounded
        // physical render-target dimensions.
    }

    fn far(&self) -> f32 {
        self.far
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [bevy::math::Vec3A; 8] {
        self.as_perspective().get_frustum_corners(z_near, z_far)
    }
}

/// The single primary 3D camera owned by Hiraku.
#[derive(Component)]
pub struct WorldCamera3d {
    orthographic_size: Vec2,
}

impl WorldCamera3d {
    pub(crate) fn from_logical_size(size: UVec2) -> Self {
        Self {
            orthographic_size: size.max(UVec2::ONE).as_vec2(),
        }
    }

    #[inline]
    pub(crate) fn logical_size(&self) -> Vec2 {
        self.orthographic_size
    }

    #[inline]
    pub(crate) fn set_logical_size(&mut self, size: UVec2) {
        self.orthographic_size = size.max(UVec2::ONE).as_vec2();
    }
}

#[cfg(test)]
impl WorldCamera3d {
    pub(crate) fn test_marker() -> Self {
        Self {
            orthographic_size: Vec2::new(1920.0, 1080.0),
        }
    }
}

mod shake;
pub use shake::{CameraShakeSpec, CameraShakeState};
pub(crate) use shake::{CameraShake, animate_camera_shake};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraView {
    pub blur_intensity: f32,
    pub zoom: f32,
    pub offset: Vec3,
    pub rotation: Vec3,
    pub projection: CameraProjectionMode,
}

impl Default for CameraView {
    fn default() -> Self {
        Self {
            blur_intensity: 0.0,
            zoom: 1.0,
            offset: Vec3::ZERO,
            rotation: Vec3::ZERO,
            projection: CameraProjectionMode::Orthographic,
        }
    }
}

impl CameraView {
    pub(crate) fn transform_picture(&self, mut transform: Transform) -> Transform {
        let depth = transform.translation.z;
        let rotation = Quat::from_rotation_z(-self.rotation.z.to_radians());
        transform.translation = rotation * (transform.translation - self.offset) * self.zoom;
        transform.translation.z = depth;
        transform.rotation = rotation * transform.rotation;
        transform.scale.x *= self.zoom;
        transform.scale.y *= self.zoom;
        transform
    }
    /// Inverse presentation transform, shared with virtual-pointer picking.
    fn source_uv(&self, uv: Vec2, size: Vec2) -> Vec2 {
        let p = (uv - Vec2::splat(0.5)) * size / self.zoom.max(0.01);
        let (s, c) = self.rotation.z.to_radians().sin_cos();
        (Vec2::new(c * p.x + s * p.y, -s * p.x + c * p.y)
            + Vec2::new(self.offset.x, -self.offset.y))
            / size
            + Vec2::splat(0.5)
    }
}

/// Bottom-left percentage point to centered camera-local canvas coordinates.
pub(crate) fn resolve_camera_anchor(point: Vec2, canvas: Vec2) -> Vec3 {
    ((point / 100.0 - Vec2::splat(0.5)) * canvas).extend(0.0)
}

/// Independent virtual views sharing one physical presentation camera.
#[derive(Resource, Clone, Debug, Serialize, Deserialize)]
pub struct CameraState {
    #[serde(with = "view_entries")]
    views: BTreeMap<CameraEffectScope, CameraView>,
}

impl Default for CameraState {
    fn default() -> Self {
        Self {
            views: CAMERA_SCOPES
                .into_iter()
                .map(|scope| (scope, CameraView::default()))
                .collect(),
        }
    }
}

impl CameraState {
    pub(crate) fn ui_source_uv(&self, uv: Vec2, size: Vec2) -> Vec2 {
        let scene_uv = self.view(CameraEffectScope::Canvas).source_uv(uv, size);
        if scene_uv.min_element() < 0.0 || scene_uv.max_element() > 1.0 {
            return Vec2::splat(-1.0);
        }
        self.view(CameraEffectScope::Ui).source_uv(scene_uv, size)
    }
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if CAMERA_SCOPES
            .iter()
            .any(|scope| !self.views.contains_key(scope))
        {
            return Err("virtual camera snapshot is missing a view");
        }
        if self.views.values().any(|view| {
            !view.zoom.is_finite()
                || view.zoom <= 0.0
                || !view.blur_intensity.is_finite()
                || view.blur_intensity < 0.0
                || !view.offset.is_finite()
                || !view.rotation.is_finite()
        }) {
            return Err("invalid virtual camera pose");
        }
        Ok(())
    }
    pub fn view(&self, scope: CameraEffectScope) -> &CameraView {
        self.views
            .get(&scope)
            .expect("every camera scope has a view")
    }

    fn view_mut(&mut self, scope: CameraEffectScope) -> &mut CameraView {
        self.views
            .get_mut(&scope)
            .expect("every camera scope has a view")
    }
}

mod camera_timer {
    use bevy::prelude::{Timer, TimerMode};
    use serde::{Deserialize, Serialize};
    
    pub(super) fn serialize<S: serde::Serializer>(
        timer: &Timer,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        (timer.duration(), timer.elapsed()).serialize(serializer)
    }
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Timer, D::Error> {
        let (duration, elapsed) =
            <(std::time::Duration, std::time::Duration)>::deserialize(deserializer)?;
        if elapsed > duration {
            return Err(serde::de::Error::custom(
                "camera elapsed time exceeds its duration",
            ));
        }
        let mut timer = Timer::new(duration, TimerMode::Once);
        timer.tick(elapsed);
        Ok(timer)
    }
}

#[derive(Resource, Default, Clone, Debug, Serialize, Deserialize)]
pub struct CameraTweenState {
    #[serde(with = "view_entries")]
    pub views: BTreeMap<CameraEffectScope, CameraTimeline>,
}

impl CameraTweenState {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        for timeline in self.views.values() {
            let Some(tween) = &timeline.active else {
                continue;
            };
            for scalar in [tween.blur.as_ref(), tween.zoom.as_ref()]
                .into_iter()
                .flatten()
            {
                if !scalar.from.is_finite() || !scalar.to.is_finite() || !valid_ease(scalar.ease) {
                    return Err("invalid virtual camera scalar tween");
                }
            }
            if tween
                .zoom
                .as_ref()
                .is_some_and(|v| v.from <= 0.0 || v.to <= 0.0)
                || tween
                    .blur
                    .as_ref()
                    .is_some_and(|v| v.from < 0.0 || v.to < 0.0)
            {
                return Err("invalid virtual camera zoom or blur range");
            }
            for vector in [tween.offset.as_ref(), tween.rotation.as_ref()]
                .into_iter()
                .flatten()
            {
                if !vector.from.is_finite() || !vector.to.is_finite() || !valid_ease(vector.ease) {
                    return Err("invalid virtual camera vector tween");
                }
            }
        }
        Ok(())
    }
}

fn valid_ease(ease: CharacterEase) -> bool {
    match ease {
        CharacterEase::CubicBezier(x1, y1, x2, y2) => {
            [x1, y1, x2, y2].into_iter().all(f64::is_finite)
                && (0.0..=1.0).contains(&x1)
                && (0.0..=1.0).contains(&x2)
        }
        _ => true,
    }
}

mod view_entries {
    use std::collections::BTreeMap;
    use crate::script::story::CameraEffectScope;
    use serde::{Deserialize, Serialize};
    pub(super) fn serialize<T: Serialize, S: serde::Serializer>(
        values: &BTreeMap<CameraEffectScope, T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        values.iter().collect::<Vec<_>>().serialize(serializer)
    }
    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<CameraEffectScope, T>, D::Error> {
        let entries = Vec::<(CameraEffectScope, T)>::deserialize(deserializer)?;
        let mut result = BTreeMap::new();
        for (scope, value) in entries {
            if result.insert(scope, value).is_some() {
                return Err(serde::de::Error::custom("duplicate virtual camera scope"));
            }
        }
        Ok(result)
    }
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct CameraTimeline {
    pub active: Option<CameraTween>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CameraTween {
    pub zoom_view_space: bool,
    pub blur: Option<CameraScalarTween>,
    pub zoom: Option<CameraScalarTween>,
    pub offset: Option<CameraVectorTween>,
    pub rotation: Option<CameraVectorTween>,
    pub completions: Vec<CameraTweenCompletion>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CameraTweenCompletion {
    pub blur: bool,
    pub zoom: bool,
    pub offset: bool,
    pub rotation: bool,
    #[serde(skip)]
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CameraScalarTween {
    pub from: f32,
    pub to: f32,
    #[serde(with = "camera_timer")]
    pub timer: Timer,
    pub ease: CharacterEase,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CameraVectorTween {
    pub from: Vec3,
    pub to: Vec3,
    #[serde(with = "camera_timer")]
    pub timer: Timer,
    pub ease: CharacterEase,
}


pub(crate) fn new_canvas_target_image(width: u32, height: u32) -> Image {
    std::cfg_select! {
        target_arch = "wasm32" => {
            // WebGL2 lacks `DownlevelFlags::VIEW_FORMATS`, so target textures must not
            // request an alternate `view_formats` slice.
            Image::new_target_texture(width, height, TextureFormat::Rgba8UnormSrgb, None)
        }
        _ => {
            let mut image = Image::new_target_texture(
                width,
                height,
                TextureFormat::Rgba8Unorm,
                Some(TextureFormat::Rgba8UnormSrgb),
            );
            // Allow zero-copy GPU blits from HirakuCanvas into cross-process shared surfaces.
            image.texture_descriptor.usage |= bevy::render::render_resource::TextureUsages::COPY_SRC;
            image
        }
    }
}

pub fn setup_stage_cameras(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    config: &RuntimeLaunchConfig,
) {
    setup_stage_cameras_with_render_scale(
        commands,
        images,
        config,
        1.0,
        HirakuCanvas::MAX_RENDER_DIMENSION,
    );
}

pub(crate) fn setup_stage_cameras_with_render_scale(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    config: &RuntimeLaunchConfig,
    requested_render_scale: f32,
    max_dimension: u32,
) {
    let logical_size = config.canvas_size.max(UVec2::ONE);
    let (render_size, render_scale) = HirakuCanvas::resolve_render_resolution_with_limit(
        logical_size,
        requested_render_scale,
        max_dimension,
    );
    let canvas_image = images.add(new_canvas_target_image(render_size.x, render_size.y));
    let canvas = HirakuCanvas {
        image: canvas_image.clone(),
        size: logical_size,
        render_size,
        render_scale,
    };
    let render_target = RenderTarget::Image(canvas.image_render_target());
    commands.insert_resource(canvas);
    commands.insert_resource(crate::display::DesignCanvasSize(logical_size));
    commands.insert_resource(crate::HirakuInputTarget(canvas_image));

    let mut projection = OrthographicProjection::default_3d();
    projection.scaling_mode = ScalingMode::Fixed {
        width: logical_size.x as f32,
        height: logical_size.y as f32,
    };
    projection.near = -2000.0;
    projection.far = 2000.0;
    commands.spawn((
        Camera3d::default(),
        IsDefaultUiCamera,
        Projection::Orthographic(projection),
        // Keep the 2D orthographic camera at z=0 (centered inside near=-2000..far=2000)
        // so ViewRangefinder3d::distance evaluates world_z without f32 cancellation
        // against a large camera offset (e.g. z=1000 collapses 1e-5 layer steps).
        Transform::from_xyz(0.0, 0.0, 0.0),
        PostProcessSettings::default(),
        // A frozen stage is restored with a GPU copy, even while the reveal
        // shader or its mask is still loading. No extra neutral-frame texture.
        bevy::camera::CameraMainTextureUsages::default()
            .with(bevy::render::render_resource::TextureUsages::COPY_DST),
        Camera {
            order: config.camera_order,
            clear_color: config.camera_clear_color.clone(),
            ..default()
        },
        render_target,
        RenderLayers::from_layers(&[BACKGROUND_LAYER, SCENE_LAYER, FOCUS_LAYER]),
        WorldCamera,
        WorldCamera3d::from_logical_size(logical_size),
    ));
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resize_stage_canvas(
    commands: &mut Commands,
    new_size: UVec2,
    four_three: bool,
    requested_render_scale: f32,
    max_dimension: u32,
    canvas: &mut HirakuCanvas,
    extended: Option<&mut crate::display::ExtendedCanvas>,
    design_size: Option<&mut crate::display::DesignCanvasSize>,
    config: &mut RuntimeLaunchConfig,
    images: &mut Assets<Image>,
    world_cameras: &mut Query<
        (
            Entity,
            &mut Projection,
            &mut WorldCamera3d,
            &mut RenderTarget,
            &mut Camera,
        ),
        (With<WorldCamera>, Without<crate::display::CompositeCamera>),
    >,
    composites: &mut Query<
        (&mut RenderTarget, &mut Projection),
        (With<crate::display::CompositeCamera>, Without<WorldCamera>),
    >,
    sprites: &mut Query<
        (&mut Sprite, &mut Transform),
        (Without<WorldCamera>, Without<crate::display::CompositeCamera>),
    >,
) {
    let target_logical = new_size.max(UVec2::ONE);
    config.canvas_size = target_logical;
    if let Some(design) = design_size {
        design.0 = target_logical;
    } else {
        commands.insert_resource(crate::display::DesignCanvasSize(target_logical));
    }

    if let Ok((world_entity, projection, mut cam3d, mut render_target, mut camera)) =
        world_cameras.single_mut()
    {
        crate::display::reconcile_canvas_for_design_size(
            commands,
            target_logical,
            four_three,
            requested_render_scale,
            max_dimension,
            canvas,
            extended,
            images,
            world_entity,
            &mut render_target,
            &mut camera,
            Some(projection),
            Some(&mut cam3d),
            composites,
            sprites,
        );
        return;
    }

    // Fallback when no WorldCamera exists yet (e.g. headless tests without a camera).
    let height = crate::display::extended_height(target_logical);
    let enabled = four_three && height > target_logical.y;
    let output_logical = if enabled {
        UVec2::new(target_logical.x, height)
    } else {
        target_logical
    };
    let (target_render, effective_scale) = HirakuCanvas::resolve_render_resolution_with_limit(
        output_logical,
        requested_render_scale,
        max_dimension,
    );
    if let Some(mut image) = images.get_mut(&canvas.image)
        && image.size() != target_render
    {
        let mut extent = image.texture_descriptor.size;
        extent.width = target_render.x;
        extent.height = target_render.y;
        image.resize(extent);
    }
    canvas.size = output_logical;
    canvas.render_size = target_render;
    canvas.render_scale = effective_scale;
}
/// Assigns engine visual entities to their semantic render layer.
///
/// Centralizing this rule keeps command handlers and snapshot restoration from
/// having to remember camera implementation details on every spawn path.
pub(crate) fn assign_render_layers(
    mut commands: Commands,
    backgrounds: Query<
        Entity,
        Or<(
            Added<BackgroundLayer>,
            Added<RuleTransitionPlayer>,
            Added<CustomScreenEffectPlayer>,
        )>,
    >,
    actors: Query<(Entity, Option<&FocusedActorPart>), Added<SpriteActor>>,
    world_3d_objects: Query<(Entity, &World3dObject), Added<World3dObject>>,
    overlays: Query<Entity, Added<OverlayMarker>>,
    ui_roots: Query<
        Entity,
        Or<(
            Added<DialogueRoot>,
            Added<ChoiceUi>,
            Added<PauseMenuRoot>,
            Added<ScreenUiRoot>,
        )>,
    >,
) {
    for entity in &backgrounds {
        commands.entity(entity).try_insert(background_layer());
    }
    for (entity, focused) in &actors {
        commands.entity(entity).try_insert(if focused.is_some() {
            focus_layer()
        } else {
            scene_layer()
        });
    }
    for (entity, object) in &world_3d_objects {
        let layer = match object.layer {
            World3dLayer::Background => background_layer(),
            World3dLayer::Scene => scene_layer(),
            World3dLayer::Focus => focus_layer(),
        };
        commands.entity(entity).try_insert(layer);
    }
    for entity in &overlays {
        commands.entity(entity).try_insert(focus_layer());
    }
    for entity in &ui_roots {
        commands.entity(entity).try_insert(ui_layer());
    }
}


#[allow(clippy::too_many_arguments)]
pub(crate) fn start_camera_tween(
    camera: &mut CameraState,
    tweens: &mut CameraTweenState,
    blur_intensity: Option<f32>,
    zoom: Option<f32>,
    zoom_view_space: bool,
    offset: Option<Vec3>,
    rotation: Option<Vec3>,
    projection: Option<CameraProjectionMode>,
    scope: CameraEffectScope,
    duration: std::time::Duration,
    ease: CharacterEase,
    animation_id: Option<crate::script::story::AnimationId>,
    animations: &mut AnimationState,
) {
    let camera = camera.view_mut(scope);
    let tweens = tweens.views.entry(scope).or_default();
    if let Some(projection) = projection {
        camera.projection = projection;
    }
    if duration.is_zero() {
        if let Some(tween) = tweens.active.as_mut() {
            cancel_camera_completions(
                tween,
                blur_intensity.is_some(),
                zoom.is_some(),
                offset.is_some(),
                rotation.is_some(),
                animations,
            );
            if blur_intensity.is_some() {
                tween.blur = None;
            }
            if zoom.is_some() {
                tween.zoom = None;
            }
            if offset.is_some() {
                tween.offset = None;
            }
            if rotation.is_some() {
                tween.rotation = None;
            }
        }
        if let Some(blur_intensity) = blur_intensity {
            camera.blur_intensity = blur_intensity;
        }
        if let Some(zoom) = zoom {
            camera.zoom = zoom;
        }
        if let Some(offset) = offset {
            camera.offset = offset;
        }
        if let Some(rotation) = rotation {
            camera.rotation = rotation;
        }
        complete_missing_animation(animations, animation_id);
        return;
    }

    let tween = tweens.active.get_or_insert_with(|| CameraTween {
        zoom_view_space: false,
        blur: None,
        zoom: None,
        offset: None,
        rotation: None,
        completions: Vec::new(),
    });
    // Restored tracks retain their elapsed timers, but not transport handles.
    // Rebind the matching orphaned completion instead of restarting its motion.
    let scalar_matches = |track: &Option<CameraScalarTween>, target: Option<f32>| {
        target.is_none_or(|target| track.as_ref().is_some_and(|track|
            track.to == target && track.timer.duration() == duration && track.ease == ease))
    };
    let vector_matches = |track: &Option<CameraVectorTween>, target: Option<Vec3>| {
        target.is_none_or(|target| track.as_ref().is_some_and(|track|
            track.to == target && track.timer.duration() == duration && track.ease == ease))
    };
    if animation_id.is_some()
        && scalar_matches(&tween.blur, blur_intensity)
        && scalar_matches(&tween.zoom, zoom)
        && vector_matches(&tween.offset, offset)
        && vector_matches(&tween.rotation, rotation)
        && (zoom.is_none() || tween.zoom_view_space == zoom_view_space)
        && let Some(completion) = tween.completions.iter_mut().find(|completion|
            completion.animation_id.is_none()
                && completion.blur == blur_intensity.is_some()
                && completion.zoom == zoom.is_some()
                && completion.offset == offset.is_some()
                && completion.rotation == rotation.is_some())
    {
        completion.animation_id = animation_id;
        return;
    }
    cancel_camera_completions(
        tween,
        blur_intensity.is_some(),
        zoom.is_some(),
        offset.is_some(),
        rotation.is_some(),
        animations,
    );
    if let Some(to) = blur_intensity {
        tween.blur = Some(CameraScalarTween {
            from: camera.blur_intensity,
            to,
            timer: Timer::new(duration, TimerMode::Once),
            ease,
        });
    }
    if let Some(to) = zoom {
        tween.zoom_view_space = zoom_view_space;
        tween.zoom = Some(CameraScalarTween {
            from: camera.zoom,
            to,
            timer: Timer::new(duration, TimerMode::Once),
            ease,
        });
    }
    if let Some(to) = offset {
        tween.offset = Some(CameraVectorTween {
            from: camera.offset,
            to,
            timer: Timer::new(duration, TimerMode::Once),
            ease,
        });
    }
    if let Some(to) = rotation {
        tween.rotation = Some(CameraVectorTween {
            from: camera.rotation,
            to,
            timer: Timer::new(duration, TimerMode::Once),
            ease,
        });
    }
    tween.completions.push(CameraTweenCompletion {
        blur: blur_intensity.is_some(),
        zoom: zoom.is_some(),
        offset: offset.is_some(),
        rotation: rotation.is_some(),
        animation_id,
    });
}

fn cancel_camera_completions(
    tween: &mut CameraTween,
    blur: bool,
    zoom: bool,
    offset: bool,
    rotation: bool,
    animations: &mut AnimationState,
) {
    let mut retained = Vec::new();
    for completion in tween.completions.drain(..) {
        if (blur && completion.blur)
            || (zoom && completion.zoom)
            || (offset && completion.offset)
            || (rotation && completion.rotation)
        {
            complete_missing_animation(animations, completion.animation_id);
        } else {
            retained.push(completion);
        }
    }
    tween.completions = retained;
}

fn interpolate_zoom(from: f32, to: f32, progress: f32, view_space: bool) -> f32 {
    if view_space {
        from.recip().lerp(to.recip(), progress).recip()
    } else {
        from.lerp(to, progress)
    }
}

pub(crate) fn animate_camera_transition(
    mut shared: Option<ResMut<crate::state::SceneSharedState>>,
    canvas: crate::display::SceneCanvas,
    mut redraw: crate::redraw::Redraw,
    time: crate::scene::playback::StoryTime,
    mut animations: ResMut<AnimationState>,
    mut camera_state: ResMut<CameraState>,
    mut tweens: ResMut<CameraTweenState>,
    mut applied_state: Local<Option<CameraView>>,
    mut world_cameras: Query<
        (
            &WorldCamera3d,
            &mut Projection,
            &mut Transform,
            &mut PostProcessSettings,
        ),
        With<WorldCamera>,
    >,
) {
    let mut changed = camera_state.is_changed() || tweens.is_changed();
    for scope in CAMERA_SCOPES {
        if !tweens
            .views
            .get(&scope)
            .is_some_and(|timeline| timeline.active.is_some())
        {
            continue;
        }
        changed = true;
        let timeline = tweens
            .views
            .get_mut(&scope)
            .expect("active timeline exists");
        redraw.request();
        tick_camera_view(
            camera_state.view_mut(scope),
            timeline,
            time.transition_delta(),
            &mut animations,
        );
    }

    if changed && let Some(shared) = shared.as_mut() {
        shared.0.camera.views = camera_state.clone();
        shared.0.camera.timelines = tweens.clone();
    }

    // Each view contributes only to its own composition boundary. Changing a
    // UI/canvas view must never switch off an ongoing scene lens animation.
    for (_, _, _, mut effects) in &mut world_cameras {
        let mut settings = shared
            .as_ref()
            .map_or_else(PostProcessSettings::default, |s| s.0.post_process);
        for scope in CAMERA_SCOPES {
            let view = camera_state.view(scope);
            let layer = settings.layer_mut(scope);
            layer.blur_radius += 2.0 * view.blur_intensity.max(0.0);
            if matches!(scope, CameraEffectScope::Ui | CameraEffectScope::Canvas) {
                layer.zoom *= view.zoom.max(0.01);
                let size = canvas
                    .output_size()
                    .map_or(Vec2::new(1920.0, 1080.0), |size| size.as_vec2())
                    .max(Vec2::ONE);
                if view.offset != Vec3::ZERO || view.rotation != Vec3::ZERO || view.zoom != 1.0 {
                    layer.view_transform = Vec4::new(
                        view.offset.x / size.x,
                        -view.offset.y / size.y,
                        view.rotation.z.to_radians(),
                        size.x / size.y,
                    );
                }
            }
        }
        effects.set_if_neq(settings);
    }
    let camera_state = camera_state.view(CameraEffectScope::World);
    apply_scene_camera(
        camera_state,
        shared.as_deref(),
        &mut applied_state,
        &mut world_cameras,
    );
}

fn tick_camera_view(
    camera_state: &mut CameraView,
    tweens: &mut CameraTimeline,
    delta: std::time::Duration,
    animations: &mut AnimationState,
) {
    let mut completed = Vec::new();
    if let Some(tween) = tweens.active.as_mut() {
        if let Some(blur_tween) = tween.blur.as_mut() {
            blur_tween.timer.tick(delta);
            camera_state.blur_intensity = blur_tween.from.lerp(
                blur_tween.to,
                apply_character_ease(blur_tween.ease, tween_fraction(&blur_tween.timer)),
            );
        }
        if let Some(zoom_tween) = tween.zoom.as_mut() {
            zoom_tween.timer.tick(delta);
            camera_state.zoom = interpolate_zoom(
                zoom_tween.from,
                zoom_tween.to,
                apply_character_ease(zoom_tween.ease, tween_fraction(&zoom_tween.timer)),
                tween.zoom_view_space,
            );
        }
        if let Some(offset_tween) = tween.offset.as_mut() {
            offset_tween.timer.tick(delta);
            camera_state.offset = offset_tween.from.lerp(
                offset_tween.to,
                apply_character_ease(offset_tween.ease, tween_fraction(&offset_tween.timer)),
            );
        }
        if let Some(rotation_tween) = tween.rotation.as_mut() {
            rotation_tween.timer.tick(delta);
            camera_state.rotation = rotation_tween.from.lerp(
                rotation_tween.to,
                apply_character_ease(rotation_tween.ease, tween_fraction(&rotation_tween.timer)),
            );
        }

        let blur_finished = tween
            .blur
            .as_ref()
            .is_none_or(|tween| tween.timer.is_finished());
        let zoom_finished = tween
            .zoom
            .as_ref()
            .is_none_or(|tween| tween.timer.is_finished());
        let offset_finished = tween
            .offset
            .as_ref()
            .is_none_or(|tween| tween.timer.is_finished());
        let rotation_finished = tween
            .rotation
            .as_ref()
            .is_none_or(|tween| tween.timer.is_finished());
        let mut pending = Vec::new();
        for completion in tween.completions.drain(..) {
            if (!completion.blur || blur_finished)
                && (!completion.zoom || zoom_finished)
                && (!completion.offset || offset_finished)
                && (!completion.rotation || rotation_finished)
            {
                completed.push(completion);
            } else {
                pending.push(completion);
            }
        }
        tween.completions = pending;
    }
    for completion in completed {
        complete_missing_animation(animations, completion.animation_id);
    }
    if tweens
        .active
        .as_ref()
        .is_some_and(|tween| tween.completions.is_empty())
    {
        tweens.active = None;
    }
}

fn apply_scene_camera(
    camera_state: &CameraView,
    shared: Option<&crate::state::SceneSharedState>,
    applied_state: &mut Option<CameraView>,
    world_cameras: &mut Query<
        (
            &WorldCamera3d,
            &mut Projection,
            &mut Transform,
            &mut PostProcessSettings,
        ),
        With<WorldCamera>,
    >,
) {
    if shared
        .as_ref()
        .is_some_and(|shared| shared.0.spatial_stage.is_some())
    {
        *applied_state = None;
        return;
    }
    if applied_state.as_ref() == Some(&*camera_state) {
        return;
    }
    *applied_state = Some(camera_state.clone());

    for (camera, mut projection, mut transform, _) in world_cameras.iter_mut() {
        // Only the scene view drives the physical lens. UI/canvas views are
        // composed later and never mutate its transform or projection.
        let zoom = camera_state.zoom.max(0.01);
        match camera_state.projection {
            CameraProjectionMode::Orthographic => {
                if !matches!(*projection, Projection::Orthographic(_)) {
                    let mut orthographic = OrthographicProjection::default_3d();
                    orthographic.scaling_mode = ScalingMode::Fixed {
                        width: camera.orthographic_size.x,
                        height: camera.orthographic_size.y,
                    };
                    orthographic.near = -2000.0;
                    orthographic.far = 2000.0;
                    *projection = Projection::Orthographic(orthographic);
                }
                if let Projection::Orthographic(orthographic) = projection.as_mut() {
                    orthographic.scale = 1.0 / zoom;
                }
            }
            CameraProjectionMode::Perspective => {
                let fov = (60.0_f32.to_radians() / zoom)
                    .clamp(5.0_f32.to_radians(), 170.0_f32.to_radians());
                let aspect = camera.orthographic_size.x.max(1.0)
                    / camera.orthographic_size.y.max(1.0);
                let mut updated = false;
                if let Projection::Custom(custom) = projection.as_mut()
                    && let Some(persp) = custom.get_mut::<FixedAspectPerspective>()
                {
                    persp.fov = fov;
                    persp.aspect_ratio = aspect;
                    updated = true;
                }
                if !updated {
                    let defaults = PerspectiveProjection::default();
                    *projection = Projection::custom(FixedAspectPerspective::new(
                        fov,
                        aspect,
                        defaults.near,
                        defaults.far,
                    ));
                }
            }
        }
        let base_z = match camera_state.projection {
            CameraProjectionMode::Orthographic => 0.0,
            CameraProjectionMode::Perspective => 1000.0,
        };
        transform.translation = Vec3::new(
            camera_state.offset.x,
            camera_state.offset.y,
            base_z + camera_state.offset.z,
        );
        let rotation = camera_state.rotation;
        transform.rotation = Quat::from_euler(
            EulerRot::XYZ,
            rotation.x.to_radians(),
            rotation.y.to_radians(),
            rotation.z.to_radians(),
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn view_scale_interpolates_visible_extent_not_magnification() {
        assert!((super::interpolate_zoom(1.0, 2.5, 0.5, true) - 1.0 / 0.7).abs() < 0.00001);
        assert_eq!(super::interpolate_zoom(1.0, 2.5, 0.5, false), 1.75);
        assert!((super::interpolate_zoom(1.0, 2.5, 1.0, true) - 2.5).abs() < 0.00001);
    }

    use super::*;

    #[test]
    fn render_layer_ids_follow_composition_order() {
        assert_eq!(
            [BACKGROUND_LAYER, SCENE_LAYER, FOCUS_LAYER, UI_LAYER],
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn semantic_entities_receive_their_render_layers() {
        let mut app = App::new();
        app.add_systems(Update, assign_render_layers);
        let background = app
            .world_mut()
            .spawn(BackgroundLayer {
                path: "background.webp".to_string(),
            })
            .id();
        let actor = app
            .world_mut()
            .spawn(SpriteActor {
                id: "alice".to_string(),
                path: "alice.webp".to_string(),
            })
            .id();
        let focused_actor = app
            .world_mut()
            .spawn((
                SpriteActor {
                    id: "bob".to_string(),
                    path: "bob.webp".to_string(),
                },
                FocusedActorPart,
            ))
            .id();
        let overlay = app.world_mut().spawn(OverlayMarker).id();

        app.update();

        let world = app.world();
        assert!(
            world
                .get::<RenderLayers>(background)
                .is_some_and(|layers| layers.intersects(&background_layer()))
        );
        assert!(
            world
                .get::<RenderLayers>(focused_actor)
                .is_some_and(|layers| layers.intersects(&focus_layer()))
        );
        assert!(
            world
                .get::<RenderLayers>(actor)
                .is_some_and(|layers| layers.intersects(&scene_layer()))
        );
        assert!(
            world
                .get::<RenderLayers>(overlay)
                .is_some_and(|layers| layers.intersects(&focus_layer()))
        );
    }

    #[test]
    fn render_layer_assignment_tolerates_same_frame_despawn() {
        fn despawn_added_actors(mut commands: Commands, actors: Query<Entity, Added<SpriteActor>>) {
            for entity in &actors {
                commands.entity(entity).try_despawn();
            }
        }

        let mut app = App::new();
        app.add_systems(
            Update,
            (despawn_added_actors, assign_render_layers).chain_ignore_deferred(),
        );
        let actor = app
            .world_mut()
            .spawn(SpriteActor {
                id: "alice".to_string(),
                path: "alice.webp".to_string(),
            })
            .id();

        app.update();

        assert!(app.world().get_entity(actor).is_err());
    }
}
