//! Baked presentation tracks. Script runs once; ECS samples the track using the mount clock.
use crate::render::ui_quad::{UiQuadMaterial, UiShaderSource, projection, shader_parameters};
use crate::ui::UiKeyframe;
use bevy::prelude::*;
use bevy::ui_render::ui_material::MaterialNode;
impl UiKeyframe {
    fn values(self) -> [f64; 8] {
        match self {
            Self::Rect(t, x, y, w, h, a) => [t, x, y, w, 0., 0., h, a],
            Self::Quad(t, x, y, ux, uy, vx, vy, a)
            | Self::QuadStepAlpha(t, x, y, ux, uy, vx, vy, a) => [t, x, y, ux, uy, vx, vy, a],
        }
    }
}
pub(crate) fn validate(frames: &[UiKeyframe]) -> bool {
    !frames.is_empty()
        && frames.iter().all(|frame| {
            let [t, x, y, ux, uy, vx, vy, a] = frame.values();
            [t, x, y, ux, uy, vx, vy, a].iter().all(|v| v.is_finite())
                && t >= 0.0
                && !matches!(frame, UiKeyframe::Rect(_,_,_,w,h,_) if *w < 0. || *h < 0.)
                && (0.0..=1.0).contains(&a)
        })
        && frames
            .windows(2)
            .all(|pair| pair[0].values()[0] < pair[1].values()[0])
}

pub(crate) fn end_time(frames: &[UiKeyframe]) -> f64 {
    frames.last().map_or(0.0, |frame| frame.values()[0])
}
fn sample(frames: &[UiKeyframe], elapsed: f64) -> [f64; 8] {
    let index = frames.partition_point(|frame| frame.values()[0] <= elapsed);
    if index == 0 {
        return frames[0].values();
    }
    let a = frames[index - 1].values();
    if index == frames.len() {
        return a;
    }
    let b = frames[index].values();
    let fraction = ((elapsed - a[0]) / (b[0] - a[0])).clamp(0.0, 1.0);
    let mut result = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * fraction);
    if matches!(frames[index - 1], UiKeyframe::QuadStepAlpha(..)) {
        result[7] = a[7];
    }
    result
}
#[derive(Component)]
pub(crate) struct UiKeyframes {
    frames: Vec<UiKeyframe>,
    elapsed: f64,
    end: f64,
    repeat: bool,
    projected: bool,
}
#[derive(Component)]
pub(crate) struct Opacity(pub(crate) f32);

/// A one-shot keyframe track that already played to its end. Kept on the node
/// so a structural recomposition restores the settled pose instead of
/// replaying the entrance from `t = 0`.
#[derive(Component)]
pub(crate) struct UiKeyframesFinished {
    frames: Vec<UiKeyframe>,
    repeat: bool,
}

type AnimationKey = (
    crate::script::animation::AnimationSpec,
    Option<Vec<crate::script::animation::AnimationPhase>>,
    bool,
);

fn animation_key(player: &crate::ui::UiAnimationPlayer) -> AnimationKey {
    (player.spec, player.phases.clone(), player.continuous_rotation)
}

/// A one-shot UI animation player (`.animation(...)` or phase animation) that
/// already finished. The settled `UiTransform` stays on the node.
#[derive(Component)]
pub(crate) struct UiAnimationFinished(AnimationKey);

impl UiAnimationFinished {
    pub(crate) fn of(player: &crate::ui::UiAnimationPlayer) -> Self {
        Self(animation_key(player))
    }
}

impl UiKeyframes {
    #[cfg(test)]
    pub(crate) fn elapsed(&self) -> f64 {
        self.elapsed
    }

    #[cfg(test)]
    pub(crate) fn test_projected(frames: Vec<UiKeyframe>) -> Self {
        let end = end_time(&frames);
        Self {
            frames,
            elapsed: 0.0,
            end,
            repeat: false,
            projected: true,
        }
    }
}

struct KeyframeClock {
    entity: Entity,
    frames: Vec<UiKeyframe>,
    repeat: bool,
    /// `None` once a one-shot track finished.
    elapsed: Option<f64>,
}

struct AnimationClock {
    entity: Entity,
    key: AnimationKey,
    /// `None` once a one-shot animation finished.
    elapsed: Option<f32>,
}

fn collect_clocks(
    world: &World,
    roots: &[Entity],
    keyframes: &mut Vec<KeyframeClock>,
    animations: &mut Vec<AnimationClock>,
) {
    let mut pending: Vec<Entity> = roots.iter().rev().copied().collect();
    while let Some(entity) = pending.pop() {
        if world.get::<super::screen_ui::UiRetiredContent>(entity).is_some() {
            continue;
        }
        if let Some(track) = world.get::<UiKeyframes>(entity) {
            keyframes.push(KeyframeClock {
                entity,
                frames: track.frames.clone(),
                repeat: track.repeat,
                elapsed: Some(track.elapsed),
            });
        } else if let Some(done) = world.get::<UiKeyframesFinished>(entity) {
            keyframes.push(KeyframeClock {
                entity,
                frames: done.frames.clone(),
                repeat: done.repeat,
                elapsed: None,
            });
        }
        if let Some(player) = world.get::<crate::ui::UiAnimationPlayer>(entity) {
            animations.push(AnimationClock {
                entity,
                key: animation_key(player),
                elapsed: Some(player.elapsed),
            });
        } else if let Some(done) = world.get::<UiAnimationFinished>(entity) {
            animations.push(AnimationClock { entity, key: done.0.clone(), elapsed: None });
        }
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter().rev());
        }
    }
}

/// Structural recomposition rebuilds the node tree. Unrelated siblings (a
/// title logo, a looping background) must keep their animation clocks and
/// completed one-shot entrances instead of restarting at `t = 0`. Freshly
/// spawned nodes match previous ones by identical animation definition, in
/// tree order; anything without a match still starts from the beginning.
pub(crate) fn preserve_ui_animations(world: &mut World, root: Entity, next: &[Entity]) {
    let previous_roots = world
        .get::<Children>(root)
        .map(|children| children.iter().filter(|child| !next.contains(child)).collect::<Vec<_>>())
        .unwrap_or_default();
    let (mut old_keyframes, mut old_animations) = (Vec::new(), Vec::new());
    collect_clocks(world, &previous_roots, &mut old_keyframes, &mut old_animations);
    if old_keyframes.is_empty() && old_animations.is_empty() {
        return;
    }
    let (mut new_keyframes, mut new_animations) = (Vec::new(), Vec::new());
    collect_clocks(world, next, &mut new_keyframes, &mut new_animations);

    let mut used = vec![false; old_keyframes.len()];
    for fresh in new_keyframes.iter().filter(|clock| clock.elapsed.is_some()) {
        let Some(index) = (0..old_keyframes.len()).find(|&index| {
            let old = &old_keyframes[index];
            !used[index] && old.repeat == fresh.repeat && old.frames == fresh.frames
        }) else {
            continue;
        };
        used[index] = true;
        let old = &old_keyframes[index];
        if let Some(mut track) = world.get_mut::<UiKeyframes>(fresh.entity) {
            // A finished one-shot resumes at its end: the next tick samples the
            // settled frame (including projected/shader quads) and marks it
            // finished again without replaying the entrance.
            track.elapsed = old.elapsed.unwrap_or(track.end);
        }
        // Keep the current pose for the frame(s) before the next tick.
        if let Some(source) = world.get::<Node>(old.entity).cloned()
            && let Some(mut node) = world.get_mut::<Node>(fresh.entity)
        {
            node.left = source.left;
            node.top = source.top;
            node.width = source.width;
            node.height = source.height;
        }
        if let Some(alpha) = world.get::<Opacity>(old.entity).map(|opacity| opacity.0)
            && let Some(mut opacity) = world.get_mut::<Opacity>(fresh.entity)
        {
            opacity.0 = alpha;
        }
    }

    let mut used = vec![false; old_animations.len()];
    for fresh in new_animations.iter().filter(|clock| clock.elapsed.is_some()) {
        let Some(index) = (0..old_animations.len())
            .find(|&index| !used[index] && old_animations[index].key == fresh.key)
        else {
            continue;
        };
        used[index] = true;
        let old = &old_animations[index];
        let old_state = world.get::<crate::ui::UiTransformState>(old.entity).copied();
        let old_transform = world.get::<UiTransform>(old.entity).cloned();
        let Ok(mut entity) = world.get_entity_mut(fresh.entity) else { continue };
        // P2-5: Preserve animation channels inside the fresh `UiTransformState`
        // (while keeping newly authored offset/rotation/hover channels) so
        // `compose_ui_transforms` never erases a completed non-repeating pose.
        if let Some(old_state) = old_state
            && let Some(mut fresh_state) = entity.get_mut::<crate::ui::UiTransformState>()
        {
            fresh_state.anim_offset = old_state.anim_offset;
            fresh_state.anim_rotation = old_state.anim_rotation;
            fresh_state.anim_scale = old_state.anim_scale;
            let composed = fresh_state.compose();
            entity.insert(composed);
        } else if let Some(transform) = old_transform {
            entity.insert(transform);
        }
        match old.elapsed {
            Some(elapsed) => {
                if let Some(mut player) = entity.get_mut::<crate::ui::UiAnimationPlayer>() {
                    player.elapsed = elapsed;
                }
            }
            None => {
                if let Some(player) = entity.take::<crate::ui::UiAnimationPlayer>() {
                    entity.insert(UiAnimationFinished::of(&player));
                }
            }
        }
    }
}

impl UiKeyframes {
    pub(crate) fn new(frames: &[UiKeyframe], repeat: bool) -> Self {
        Self {
            frames: frames.to_vec(),
            elapsed: 0.0,
            end: end_time(frames),
            repeat,
            projected: frames
                .iter()
                .any(|frame| matches!(frame, UiKeyframe::Quad(..) | UiKeyframe::QuadStepAlpha(..))),
        }
    }
}
pub(crate) fn tick(
    mut commands: Commands,
    clock: super::ui_timers::UiClock,
    mut tracks: Query<(
        Entity,
        &mut UiKeyframes,
        &mut Node,
        &mut Opacity,
        Option<&ImageNode>,
        Option<&MaterialNode<UiQuadMaterial>>,
        Option<&UiShaderSource>,
        Has<super::screen_ui::deferred_image::PendingImages>,
    )>,
    changed_sources: Query<
        (&MaterialNode<UiQuadMaterial>, &UiShaderSource),
        (
            Changed<UiShaderSource>,
            Without<super::screen_ui::deferred_image::PendingImages>,
        ),
    >,
    mut materials: Option<ResMut<Assets<UiQuadMaterial>>>,
    images: Option<Res<Assets<Image>>>,
    pointer_state: Option<Res<crate::input::CanvasPointerState>>,
    mut redraw: crate::redraw::Redraw,
) {
    for (entity, mut track, mut node, mut opacity, image, material, source, pending) in &mut tracks {
        let delta = clock.delta(entity).as_secs_f64();
        if delta == 0.0 && track.elapsed > 0.0 {
            continue;
        }
        track.elapsed += delta;
        let phase = if track.repeat && track.elapsed >= track.end {
            track.elapsed % track.end
        } else {
            track.elapsed
        };
        let [_, x, y, ux, uy, vx, vy, a] = sample(&track.frames, phase);
        let (bounds, u, v) = projection(
            Vec2::new(x as f32, y as f32),
            Vec2::new(ux as f32, uy as f32),
            Vec2::new(vx as f32, vy as f32),
        );
        node.left = px(bounds.min.x);
        node.top = px(bounds.min.y);
        node.width = px(bounds.width());
        node.height = px(bounds.height());
        if source.is_some() || track.projected {
            // Draw the placeholder with the built-in quad shader. An unprepared
            // authored shader or auxiliary image must not hide local loading art.
            let source = source.filter(|_| !pending);
            if let Some(materials) = materials.as_mut() {
                if let Some(mut material) = material.and_then(|m| materials.get_mut(&m.0)) {
                    material.uv_u = u;
                    material.uv_v = v;
                    material.clock = Vec4::new(phase as f32, track.elapsed as f32, 0., 0.);
                    if let Some(source) = source {
                        material.parameters = shader_parameters(&source.keys, phase);
                        if material.custom_uniform != source.custom_uniform {
                            material.custom_uniform = source.custom_uniform.clone();
                        }
                    }
                } else if let Some(image) = image {
                    let aux = |i| {
                        source
                            .and_then(|s| s.textures.get(i))
                            .cloned()
                            .unwrap_or_else(|| image.image.clone())
                    };
                    let handle = materials.add(UiQuadMaterial {
                        image_uv_rect: images
                            .as_ref()
                            .and_then(|images| images.get(&image.image))
                            .map_or(Vec4::ZERO, |asset| {
                                crate::render::ui_quad::image_uv_rect(image.rect, asset.size_f32())
                            }),
                        image_pixel_rect: image.rect,
                        sampling: UVec4::ZERO,
                        color: image.color.to_linear(),
                        uv_u: u,
                        uv_v: v,
                        image: image.image.clone(),
                        blend: source.map_or(crate::ui::UiShaderBlend::Alpha, |s| s.blend),
                        alpha_blend: source
                            .map_or(crate::ui::UiShaderAlphaBlend::Inherit, |s| s.alpha_blend),
                        parameters: source
                            .map_or(Vec4::ZERO, |s| shader_parameters(&s.keys, phase)),
                        clock: Vec4::new(phase as f32, track.elapsed as f32, 0., 0.),
                        texture1: aux(0),
                        texture2: aux(1),
                        texture3: aux(2),
                        pointer: if source.is_some() {
                            pointer_state.as_deref().map_or(
                                crate::render::ui_quad::DEFAULT_UI_POINTER,
                                crate::input::CanvasPointerState::shader_vec4,
                            )
                        } else {
                            crate::render::ui_quad::DEFAULT_UI_POINTER
                        },
                        custom_uniform: source.and_then(|s| s.custom_uniform.clone()),
                        shader: source.map(|s| s.shader.clone()),
                    });
                    commands
                        .entity(entity)
                        .try_remove::<ImageNode>()
                        .try_insert(MaterialNode(handle));
                }
            }
        }
        opacity.0 = a as f32;
        if delta > 0.0 {
            redraw.request();
        }
        if !track.repeat && track.elapsed >= track.end {
            commands.entity(entity).try_remove::<UiKeyframes>().try_insert(UiKeyframesFinished {
                frames: track.frames.clone(),
                repeat: track.repeat,
            });
        }
    }
    if let Some(materials) = materials.as_mut() {
        for (material_node, source) in &changed_sources {
            if let Some(material) = materials.get(&material_node.0) {
                if material.custom_uniform != source.custom_uniform {
                    if let Some(mut material) = materials.get_mut(&material_node.0) {
                        material.custom_uniform = source.custom_uniform.clone();
                    }
                    redraw.request();
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeating_tracks_keep_sampling_after_skipped_cycles_but_one_shots_stop() {
        let mut app = App::new();
        app.init_resource::<Time>().add_systems(Update, tick);
        let keys = [
            UiKeyframe::Rect(0., 0., 0., 10., 10., 0.),
            UiKeyframe::Rect(1., 100., 0., 10., 10., 1.),
        ];
        let repeating = app.world_mut().spawn((UiKeyframes::new(&keys, true), Node::default(), Opacity(0.))).id();
        let once = app.world_mut().spawn((UiKeyframes::new(&keys, false), Node::default(), Opacity(0.))).id();
        for (advance, left, opacity) in [(750, 75., 0.75), (1500, 25., 0.25), (750, 0., 0.)] {
            app.world_mut().resource_mut::<Time>().advance_by(std::time::Duration::from_millis(advance));
            app.update();
            assert_eq!(app.world().get::<Node>(repeating).unwrap().left, px(left));
            assert_eq!(app.world().get::<Opacity>(repeating).unwrap().0, opacity);
        }
        assert_eq!(app.world().get::<Node>(once).unwrap().left, px(100.));
        assert_eq!(app.world().get::<Opacity>(once).unwrap().0, 1.);
        assert!(app.world().get::<UiKeyframes>(once).is_none());
    }

    #[test]
    fn discrete_layer_handoff_never_exposes_the_background() {
        use UiKeyframe::QuadStepAlpha as Key;
        let outgoing = [
            Key(0., 0., 0., 10., 0., 0., 10., 1.),
            Key(1., 20., 0., 10., 0., 0., 10., 0.),
        ];
        let incoming = [
            Key(0., 0., 0., 10., 0., 0., 10., 0.),
            Key(1., 20., 0., 10., 0., 0., 10., 1.),
        ];
        assert!(validate(&outgoing));
        assert!(UiKeyframes::new(&outgoing, false).projected);
        for t in [0., 0.25, 0.5, 0.999999, 1., 1.000001, 2.] {
            let a = sample(&outgoing, t);
            let b = sample(&incoming, t);
            assert_eq!(a[7] + b[7] * (1. - a[7]), 1., "coverage at {t}");
        }
        assert_eq!(
            sample(&outgoing, 0.5)[1],
            10.,
            "geometry still interpolates"
        );
        assert_eq!(sample(&outgoing, 1.)[7], 0.);
        assert_eq!(sample(&incoming, 1.)[7], 1.);
    }

    #[test]
    fn validates_and_clamps_track_samples() {
        let frames = [
            UiKeyframe::Rect(0.0, 0.0, 0.0, 10.0, 20.0, 0.0),
            UiKeyframe::Rect(1.0, 100.0, 50.0, 20.0, 40.0, 1.0),
        ];
        assert!(validate(&frames));
        assert_eq!(
            sample(&frames, 0.5),
            [0.5, 50.0, 25.0, 15.0, 0.0, 0.0, 30.0, 0.5]
        );
        assert_eq!(sample(&frames, 20.0), frames[1].values());
        assert!(!validate(&[]));
        assert!(!validate(&[frames[1], frames[0]]));
    }

    #[test]
    fn keyframes_tick_initializes_and_preserves_custom_shader_pointer() {
        use crate::input::{
            CanvasPointerState, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase,
        };

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<UiQuadMaterial>>()
            .init_resource::<CanvasPointerState>()
            .add_systems(Update, tick);

        // Set an active pointer before the custom-shader UiQuadMaterial is created.
        app.world_mut()
            .resource_mut::<CanvasPointerState>()
            .apply_sample(HirakuPointerInput {
                pointer: HirakuPointerId::Pointer(0),
                uv: Vec2::new(0.4, 0.6),
                phase: HirakuPointerPhase::Press,
            });

        let keys = [
            UiKeyframe::Rect(0., 0., 0., 100., 50., 1.),
            UiKeyframe::Rect(1., 20., 10., 100., 50., 1.),
        ];
        let custom_entity = app
            .world_mut()
            .spawn((
                UiKeyframes::new(&keys, true),
                Node::default(),
                Opacity(1.),
                ImageNode::default(),
                UiShaderSource {
                    shader: Handle::default(),
                    textures: vec![],
                    keys: vec![crate::ui::UiShaderKeyframe::At(0., 1., 2., 3., 4.)],
                    blend: crate::ui::UiShaderBlend::Alpha,
                    alpha_blend: crate::ui::UiShaderAlphaBlend::Inherit,
                    custom_uniform: None,
                },
            ))
            .id();

        let builtin_entity = app
            .world_mut()
            .spawn((
                UiKeyframes::test_projected(vec![
                    UiKeyframe::Quad(0., 0., 0., 10., 0., 0., 10., 1.),
                    UiKeyframe::Quad(1., 10., 0., 10., 0., 0., 10., 1.),
                ]),
                Node::default(),
                Opacity(1.),
                ImageNode::default(),
            ))
            .id();

        // First tick promotes ImageNode -> MaterialNode<UiQuadMaterial>.
        app.update();
        let custom_mat_handle = app
            .world()
            .get::<MaterialNode<UiQuadMaterial>>(custom_entity)
            .expect("custom shader MaterialNode")
            .0
            .clone();
        let builtin_mat_handle = app
            .world()
            .get::<MaterialNode<UiQuadMaterial>>(builtin_entity)
            .expect("builtin projected MaterialNode")
            .0
            .clone();

        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&custom_mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(0.4, 0.6, 1.0, 1.0),
            "newly created custom-shader UiQuadMaterial must initialize pointer from CanvasPointerState"
        );
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&builtin_mat_handle)
                .unwrap()
                .pointer,
            crate::render::ui_quad::DEFAULT_UI_POINTER,
            "newly created built-in quad must initialize pointer to DEFAULT_UI_POINTER"
        );

        // Mutate material.pointer directly, then advance keyframes clock multiple times:
        // ui_keyframes::tick must NEVER overwrite material.pointer!
        let custom_pointer = Vec4::new(0.75, 0.25, 0.0, 1.0);
        app.world_mut()
            .resource_mut::<Assets<UiQuadMaterial>>()
            .get_mut(&custom_mat_handle)
            .unwrap()
            .pointer = custom_pointer;
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(250));
        app.update();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(250));
        app.update();

        let mat = app
            .world()
            .resource::<Assets<UiQuadMaterial>>()
            .get(&custom_mat_handle)
            .unwrap();
        assert_eq!(
            mat.pointer, custom_pointer,
            "ui_keyframes::tick must preserve material.pointer across animation frames"
        );
        assert!(
            mat.clock.x > 0.0,
            "keyframes clock should have advanced while preserving pointer"
        );
    }
}
