//! Logical part children retain animation/save state; only the composite draws.
use crate::scene::{AnimationState, CharacterBlendMode, CharacterMaskKind, CharacterPartDefinition, CharacterRoot, FocusedActorPart, HashSet, PendingCharacterShows, SceneSharedState, StageState, WorldSprite, complete_missing_animation, focus_layer, scene_layer, warn};
#[cfg(test)]
use crate::scene::{FrontendState, HideAfterTween};
use bevy::prelude::*;
use crate::script::animation::Easing;
use hiraku_sprite3d::{
    BlendMode, MaskMode, Sprite3d, Sprite3dPlugin, Sprite3dSync, SpriteDissolve, SpriteLayer,
};
use std::time::Duration;
mod atlas;
pub(crate) mod source;

#[derive(Component, Clone)]
pub(crate) struct LogicalCharacterPart(
    pub(crate) CharacterPartDefinition,
    pub(crate) Option<Handle<source::AtlasSource>>,
);
/// A replacement interpolates with its predecessor in the same slot.
#[derive(Component)]
pub(crate) struct ReplacementFadeIn;
#[derive(Component)]
pub(crate) struct CompositeDisplayMarker;
#[derive(Component, Default)]
pub(crate) struct CharacterGroup {
    alpha: f32,
    pub(super) dissolve: Option<SpriteDissolve>,
    tween: Option<GroupTween>,
    display: Option<Entity>,
    atlas: Option<Handle<TextureAtlasLayout>>,
    packed: atlas::PackedAtlas,
    error: Option<String>,
    last_active_revision: u64,
}
struct GroupTween {
    from: f32,
    to: f32,
    timer: Timer,
    easing: Easing,
    animation_id: Option<crate::script::story::AnimationId>,
}

impl GroupTween {
    fn is_frozen(&self) -> bool {
        self.timer.is_paused() && self.timer.duration().is_zero()
    }

    fn alpha(&self) -> f32 {
        if self.is_frozen() {
            return self.from;
        }
        let t = self.easing.sample(self.timer.fraction());
        (self.from + (self.to - self.from) * t).clamp(0.0, 1.0)
    }
}

impl CharacterGroup {
    pub(crate) fn display_entity(&self) -> Option<Entity> {
        self.display
    }

    pub(crate) fn opacity(&self) -> f32 {
        self.alpha
    }

    #[cfg(test)]
    pub(super) fn is_animating(&self) -> bool {
        self.tween.as_ref().is_some_and(|t| !t.is_frozen())
    }

    pub(super) fn is_hiding(&self) -> bool {
        self.tween.as_ref().is_some_and(|t| t.to == 0.0 && !t.is_frozen())
    }

    pub(super) fn cancel_animation(&mut self, animation_id: &crate::script::story::AnimationId) {
        if self.tween.as_ref().is_some_and(|t| t.animation_id.as_ref() == Some(animation_id)) {
            self.tween = None;
        }
    }

    pub(super) fn exit_progress(&self) -> Option<(f32, Duration, Duration, Easing)> {
        let tween = self.tween.as_ref().filter(|t| t.to == 0.0)?;
        Some((tween.from, tween.timer.elapsed(), tween.timer.duration(), tween.easing))
    }

    pub(super) fn restore_exit(
        &mut self, exit: &crate::state::ActorExitSnapshot,
    ) -> Option<crate::script::story::AnimationId> {
        let mut timer = Timer::new(exit.duration, TimerMode::Once);
        timer.set_elapsed(exit.elapsed);
        timer.pause();
        let tween = GroupTween {
            from: exit.from_alpha, to: 0.0, timer, easing: exit.easing, animation_id: None,
        };
        self.alpha = tween.alpha();
        self.tween.replace(tween).and_then(|previous| previous.animation_id)
    }

    pub(super) fn resume_exit(&mut self) {
        if let Some(t) = &mut self.tween && t.to == 0.0 && !t.timer.duration().is_zero() {
            t.timer.unpause();
        }
    }

    /// A canceled hide freezes opacity but never retires this actor's other tracks.
    pub(super) fn cancel_exit(&mut self) {
        if let Some(t) = &mut self.tween && t.to == 0.0 {
            t.from = self.alpha;
            t.timer = Timer::new(Duration::ZERO, TimerMode::Once);
            t.timer.pause();
            t.easing = Easing::Linear;
        }
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_asset::<source::AtlasSource>()
        .init_asset_loader::<source::AtlasSourceLoader>()
        .init_resource::<super::actor_video::OffscreenLayerPool>()
        .init_resource::<super::actor_video::VideoActorRuntime>()
        .init_resource::<super::actor_gltf::GltfActorRuntime>()
        .init_resource::<super::actor_layered_motion::LayeredMotionRuntime>();
    if !app.is_plugin_added::<Sprite3dPlugin>() {
        app.add_plugins(Sprite3dPlugin);
    }
    install_runtime_systems(app);
    app.add_systems(
        Update,
        (
            super::actor_video::sync_video_actors
                .before(hiraku_video::VideoPlaybackSystems)
                .run_if(resource_exists::<hiraku_video::VideoPlayer>)
                .run_if(resource_exists::<AssetServer>),
            (
                super::actor_layered_motion::animate_layered_actor_motions,
                super::actor_dispatch::apply_layered_expression_steps
                    .run_if(resource_exists::<AssetServer>)
                    .run_if(resource_exists::<crate::character::CharacterCatalog>),
            )
                .chain()
                .after(super::actor_motion::animate),
        )
            .in_set(crate::RuntimePhase::Animate)
            .run_if(crate::runtime_initialized)
            .run_if(super::clock::foreground),
    );
    app.add_systems(
        PostUpdate,
        super::actor_gltf::sync_gltf_actors
            .in_set(crate::RuntimePhase::Reconcile)
            .before(bevy::app::AnimationSystems)
            .before(crate::toon::ToonSystems::Convert)
            .before(compose_groups)
            .run_if(resource_exists::<AssetServer>)
            .run_if(resource_exists::<Assets<Mesh>>)
            .run_if(crate::runtime_initialized)
            .run_if(super::clock::foreground),
    );
}

fn install_runtime_systems(app: &mut App) {
    app.add_systems(
        PostUpdate,
        (
            advance_actor_appearance,
            advance_group_fades,
            compose_groups,
            retire_hidden_groups,
        )
            .chain()
            .in_set(crate::RuntimePhase::Reconcile)
            .after(crate::dependencies::update_resource_window)
            // Stage resources are created only after runtime content has loaded.
            .run_if(crate::runtime_initialized)
            .before(Sprite3dSync),
    );
}

fn actor_color(tint: [f32; 4], opacity: f32, dissolve: bool) -> Color {
    Color::srgba(
        tint[0],
        tint[1],
        tint[2],
        tint[3] * if dissolve { 1.0 } else { opacity },
    )
}

fn advance_actor_appearance(
    time: crate::scene::playback::StoryTime,
    mut shared: ResMut<SceneSharedState>,
    mut animations: ResMut<AnimationState>,
    stage: Res<StageState>,
    loading: Query<(), With<super::character::checkpoint::LoadingExit>>,
    mut redraw: crate::redraw::Redraw,
) {
    let delta = time.transition_delta().as_secs_f32();
    if delta <= 0.0 || (!shared.0.actor_blurs.values().any(|blur| blur.elapsed < blur.animation.duration())
        && !shared.0.actor_tints.values().any(|tint| tint.elapsed < tint.animation.duration())
        && !shared.0.actor_color_grades.values().any(|grade| grade.elapsed < grade.animation.duration())) {
        return;
    }
    let waiting = |id: &str| stage.character_roots.get(id).is_some_and(|root| loading.contains(*root));
    for (id, blur) in &mut shared.0.actor_blurs {
        if !waiting(id) && blur.elapsed < blur.animation.duration() {
            redraw.request();
            if blur.advance(delta) {
                complete_missing_animation(&mut animations, blur.animation_id.take());
            }
        }
    }
    for (id, tint) in &mut shared.0.actor_tints {
        if !waiting(id) && tint.elapsed < tint.animation.duration() {
            redraw.request();
            if tint.advance(delta) {
                complete_missing_animation(&mut animations, tint.animation_id.take());
            }
        }
    }
    for (id, grade) in &mut shared.0.actor_color_grades {
        if !waiting(id) && grade.elapsed < grade.animation.duration() {
            redraw.request();
            if grade.advance(delta) {
                complete_missing_animation(&mut animations, grade.animation_id.take());
            }
        }
    }
}

/// Execution-based reuse window for hide/show cuts; persistent actor state lives in the
/// story model, not these rendering entities. Retire the entire hierarchy so
/// both logical sprites and GPU materials release their atlas handles.
fn retire_hidden_groups(
    mut commands: Commands,
    window: Option<Res<crate::dependencies::ScriptDependencies>>,
    mut stage: ResMut<StageState>,
    pending: Res<PendingCharacterShows>,
    children: Query<&Children>,
    parts: Query<&LogicalCharacterPart>,
    mut roots: Query<(Entity, &CharacterRoot, &mut CharacterGroup)>,
) {
    let Some(window) = window else {
        return;
    };
    for (entity, identity, mut group) in &mut roots {
        let name = &identity.actor_id;
        let prefix = format!("character::{name}::");
        let reusable = stage.character_active_parts.contains_key(name)
            || pending.items.iter().any(|show| &show.actor_id == name)
            || stage
                .pending_character_restore
                .iter()
                .any(|part| part.id.starts_with(&prefix))
            || group.tween.is_some()
            || group.alpha != 0.0;
        if reusable {
            group.last_active_revision = window.revision;
            continue;
        }
        if (!window.closed
            && window.revision.saturating_sub(group.last_active_revision)
                <= window.retain_steps as u64)
            || children.get(entity).is_ok_and(|children| {
                children.iter().any(|child| {
                    parts
                        .get(child)
                        .is_ok_and(|part| window.protects(&part.0.path))
                })
            })
        {
            continue;
        }
        if stage.character_roots.get(name) == Some(&entity) {
            stage.character_roots.remove(name);
            stage.sprites.retain(|id, _| !id.starts_with(&prefix));
            stage.character_order.retain(|id| id != name);
        }
        commands.entity(entity).try_despawn();
    }
}
fn composite_transform(center: Vec2, placement: Option<Transform>) -> Transform {
    let (center, rotation) = placement
        .map(|p| {
            let pivot = p.translation.truncate().extend(0.0);
            (
                (pivot + p.rotation * (center.extend(0.0) - pivot)).truncate(),
                p.rotation,
            )
        })
        .unwrap_or((center, Quat::IDENTITY));
    Transform::from_xyz(center.x, center.y, super::STAGE_Z_SPRITE).with_rotation(rotation)
}

#[test]
fn composite_rotates_about_actor_origin_not_bounds_center() {
    let pose = Transform::from_xyz(100.0, 50.0, 0.0)
        .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
    let result = composite_transform(Vec2::new(120.0, 50.0), Some(pose));
    assert!(
        result
            .translation
            .truncate()
            .abs_diff_eq(Vec2::new(100.0, 70.0), 0.001)
    );
    assert!(result.rotation.abs_diff_eq(pose.rotation, 0.001));
    assert_eq!(result.scale, Vec3::ONE);
}

pub(super) fn fade_group(
    commands: &mut Commands,
    root: Entity,
    target: f32,
    duration: Duration,
    easing: Easing,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    commands.queue(move |world: &mut World| {
        // A video frame or model can become ready after hide was dispatched.
        // Its initial reveal must not replace a running or restored exit.
        if target == 1.0 && world.get::<CharacterRoot>(root).is_some_and(|actor|
            world.get_resource::<StageState>().is_some_and(|stage|
                stage.character_exiting.contains(&actor.actor_id)))
        {
            super::character::checkpoint::resume_exit(world, root);
            complete_missing_animation(&mut world.resource_mut::<AnimationState>(), animation_id);
            return;
        }
        let loading_exit = target == 0.0 && world.get::<super::character::checkpoint::LoadingExit>(root).is_some();
        let Some(mut group) = world.get_mut::<CharacterGroup>(root) else {
            complete_missing_animation(&mut world.resource_mut::<AnimationState>(), animation_id);
            return;
        };
        let previous = group.tween.take().and_then(|t| t.animation_id);
        let instant_hide = target == 0.0 && duration.is_zero();
        if target == 0.0 {
            group.dissolve = None;
        }
        if instant_hide {
            group.alpha = 0.0;
        } else {
            let mut timer = Timer::new(duration, TimerMode::Once);
            if loading_exit {
                timer.pause();
            }
            group.tween = Some(GroupTween {
                from: group.alpha, to: target, timer,
                easing, animation_id,
            });
        }
        complete_missing_animation(&mut world.resource_mut::<AnimationState>(), previous);
        if instant_hide {
            super::character::finish_hidden_parts(world, root);
            complete_missing_animation(&mut world.resource_mut::<AnimationState>(), animation_id);
        }
    });
}
pub(super) fn advance_group_fades(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    images: Res<Assets<Image>>,
    mut animations: ResMut<AnimationState>,
    mut groups: Query<(Entity, &CharacterRoot, &mut CharacterGroup)>,
    mut stage: ResMut<StageState>,
    mut shared: ResMut<SceneSharedState>,
) {
    for (root, identity, mut group) in &mut groups {
        if group
            .dissolve
            .as_ref()
            .is_some_and(|mask| !images.contains(&mask.image))
        {
            redraw.request();
            continue;
        }
        let Some(tween) = group.tween.as_mut().filter(|t| !t.timer.is_paused()) else {
            continue;
        };
        redraw.request();
        tween.timer.tick(time.transition_delta());
        let alpha = tween.alpha();
        let complete = tween.timer.is_finished();
        group.alpha = alpha;
        if complete {
            let tween = group.tween.take().expect("active group tween");
            group.alpha = tween.to;
            if tween.to == 1.0 {
                group.dissolve = None;
            }
            complete_missing_animation(&mut animations, tween.animation_id);
            if tween.to == 0.0 {
                let actor = &identity.actor_id;
                stage.character_exiting.remove(actor);
                stage.character_active_parts.remove(actor);
                stage.character_positions.remove(actor);
                stage.character_rotations.remove(actor);
                shared.0.actor_exits.remove(actor);
                if let Some(tint) = shared.0.actor_tints.get_mut(actor) {
                    tint.advance(tint.animation.duration());
                    complete_missing_animation(&mut animations, tint.animation_id.take());
                }
                if let Some(grade) = shared.0.actor_color_grades.get_mut(actor) {
                    grade.advance(grade.animation.duration());
                    complete_missing_animation(&mut animations, grade.animation_id.take());
                }
                if let Some(blur) = shared.0.actor_blurs.get_mut(actor) {
                    blur.advance(blur.animation.duration());
                    complete_missing_animation(&mut animations, blur.animation_id.take());
                }
                if let Some(motion) = shared.0.actor_motions.get_mut(actor) {
                    super::actor_motion::finish(motion, &mut animations);
                }
                if let Some(clip_motion) = shared.0.actor_clip_motions.get_mut(actor) {
                    clip_motion.stop();
                    complete_missing_animation(&mut animations, clip_motion.animation_id.take());
                }
                commands.queue(move |world: &mut World| super::character::finish_hidden_parts(world, root));
            }
        }
    }
}
pub(crate) fn compose_groups(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    canvas: crate::display::SceneCanvas,
    shared: Res<super::SceneSharedState>,
    stage: Res<StageState>,
    spatial: Option<Res<crate::stage::runtime::StageRuntime>>,
    layered_motions: Option<Res<super::actor_layered_motion::LayeredMotionRuntime>>,
    mut images: ResMut<Assets<Image>>,
    assets: Option<Res<AssetServer>>,
    mut cpu: source::AtlasSources,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
    mut image_events: MessageReader<AssetEvent<Image>>,
    mut atlases: ResMut<Assets<TextureAtlasLayout>>,
    mut roots: Query<(
        Entity,
        &Children,
        &mut CharacterGroup,
        &super::CharacterRoot,
        Option<&super::character::ActorPlacement>,
        &mut Transform,
    )>,
    parts: Query<
        (
            &LogicalCharacterPart,
            &WorldSprite,
            &Transform,
            &Visibility,
            Has<FocusedActorPart>,
        ),
        Without<super::CharacterRoot>,
    >,
    mut displays: Query<
        (&mut Sprite3d, &mut Transform, &mut Visibility),
        (
            With<CompositeDisplayMarker>,
            Without<LogicalCharacterPart>,
            Without<super::CharacterRoot>,
        ),
    >,
) {
    let changed = image_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } | AssetEvent::Removed { id } => {
                Some(*id)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let limit = device
        .as_ref()
        .map_or(8192, |device| device.limits().max_texture_dimension_2d);
    let changed_sources = cpu.changed();
    for (root, children, mut group, identity, placement, mut root_transform) in &mut roots {
        // Automatic ADV ordering is a fallback, not an offset to an explicit
        // world depth. Otherwise restoring actors in another order shifts
        // them across authored picture/actor planes.
        let explicit_depth = shared.0.actor_depths.get(&identity.actor_id).copied();
        let spatial_actor = shared
            .0
            .spatial_stage
            .as_ref()
            .is_some_and(|s| s.actors.contains_key(&identity.actor_id));
        root_transform.translation.z = character_root_depth(
            spatial_actor || explicit_depth.is_some(),
            &stage.character_order,
            &identity.actor_id,
        );
        group.packed.invalidate(&changed);
        group.packed.invalidate_sources(&changed_sources);
        let selected = children
            .iter()
            .filter_map(|e| parts.get(e).ok())
            .filter(|(_, _, _, v, _)| **v != Visibility::Hidden)
            .collect::<Vec<_>>();
        let active = stage.character_active_parts.get(&identity.actor_id);
        let active_slots = selected
            .iter()
            .filter(|part| {
                active.is_some_and(|ids| {
                    ids.contains(&super::character::character_part_id(
                        &identity.actor_id,
                        &part.0.0,
                    ))
                })
            })
            .filter_map(|part| part.0.0.slot.map(|slot| (slot, part.0.0.layer)))
            .collect::<std::collections::HashMap<_, _>>();
        let mut keyed = selected
            .into_iter()
            .map(|part| {
                (
                    replacement_order(&part.0.0, &identity.actor_id, active, &active_slots),
                    part,
                )
            })
            .collect::<Vec<_>>();
        keyed.sort_by(|(a_key, a), (b_key, b)| {
            a_key
                .0
                .total_cmp(&b_key.0)
                .then_with(|| a_key.1.cmp(&b_key.1))
                .then_with(|| a.0.0.id.cmp(&b.0.0.id))
        });
        let selected = keyed.into_iter().map(|(_, part)| part).collect::<Vec<_>>();
        if selected.is_empty() || group.alpha == 0.0 {
            if let Some(e) = group.display {
                commands.entity(e).try_insert(Visibility::Hidden);
            }
            continue;
        }
        if group
            .dissolve
            .as_ref()
            .is_some_and(|mask| !images.contains(&mask.image))
        {
            redraw.request();
            if let Some(e) = group.display {
                commands.entity(e).try_insert(Visibility::Hidden);
            }
            continue;
        }
        // AssetServer gates initial reveal; expression changes keep the old
        // composite while their new CPU sources are still arriving.
        if selected.iter().any(|p| {
            p.0.1
                .as_ref()
                .is_some_and(|h| cpu.assets.as_ref().is_none_or(|a| !a.contains(h)))
        }) {
            redraw.request();
            continue;
        }
        let (image, rects, mut layers, size, center, _depth) = match build_layers(
            &selected,
            &mut images,
            &mut group.packed,
            limit,
            cpu.assets.as_deref(),
        ) {
            Ok(value) => value,
            Err(error) => {
                if group.error.as_ref() != Some(&error) {
                    warn!("character composition failed: {error}");
                    group.error = Some(error);
                }
                if let Some(e) = group.display {
                    commands.entity(e).try_insert(Visibility::Hidden);
                }
                continue;
            }
        };
        group.error = None;
        let atlas_size = images
            .get(&image)
            .expect("build_layers checked image readiness")
            .size();
        let atlas = match group.atlas.as_ref().filter(|h| atlases.contains(*h)) {
            Some(handle) => {
                let handle = handle.clone();
                let previous = atlases.get(&handle).expect("atlas exists");
                if previous.size != atlas_size || previous.textures != rects {
                    *atlases.get_mut(&handle).expect("atlas exists") = TextureAtlasLayout {
                        size: atlas_size,
                        textures: rects,
                    };
                }
                handle
            }
            None => {
                let handle = atlases.add(TextureAtlasLayout {
                    size: atlas_size,
                    textures: rects,
                });
                group.atlas = Some(handle.clone());
                handle
            }
        };
        for (index, layer) in layers.iter_mut().enumerate() {
            if index > 0 {
                let previous = selected[index - 1].0;
                let current = selected[index].0;
                if current.0.slot.is_some() && current.0.slot == previous.0.slot {
                    let intrinsic =
                        crate::render::character_part::rgba8_color(current.0.color).alpha();
                    layer.crossfade = Some(if intrinsic > 0.0 {
                        (layer.color.alpha() / intrinsic).clamp(0.0, 1.0)
                    } else {
                        1.0
                    });
                    layer.color.set_alpha(intrinsic);
                }
            }
            layer.texture_atlas = Some(TextureAtlas {
                layout: atlas.clone(),
                index,
            });
        }
        let blur = shared
            .0
            .actor_blurs
            .get(&identity.actor_id)
            .map_or(0.0, |blur| blur.radius);
        let padded_size = size + Vec2::splat(blur * 2.0);
        if blur > 0.0 {
            for layer in &mut layers {
                layer.bounds.min = (layer.bounds.min * size + Vec2::splat(blur)) / padded_size;
                layer.bounds.max = (layer.bounds.max * size + Vec2::splat(blur)) / padded_size;
            }
        }
        let tint = shared
            .0
            .actor_tints
            .get(&identity.actor_id)
            .map_or([1.0; 4], |tint| tint.color);
        let color_grade = shared
            .0
            .actor_color_grades
            .get(&identity.actor_id)
            .map_or_else(Default::default, |grade| grade.grade.to_sprite_color_grade());
        let live_render_size = canvas.get().map(|c| c.render_size().as_vec2());
        if let Some(render_size) = live_render_size
            && group
                .dissolve
                .as_ref()
                .is_some_and(|mask| mask.canvas_size != render_size)
            && let Some(mask) = group.dissolve.as_mut()
        {
            mask.canvas_size = render_size;
        }
        let sprite = Sprite3d {
            blur,
            color_grade,
            clip: shared.0.clips.actor(&identity.actor_id),
            clip_mask: assets.as_deref().and_then(|assets| {
                shared
                    .0
                    .clips
                    .actor_mask(&identity.actor_id)
                    .map(|path| crate::texture::load_static_image(assets, path))
            }),
            dissolve: group.dissolve.as_ref().map(|mask| SpriteDissolve {
                progress: group.alpha,
                canvas_size: live_render_size.unwrap_or(mask.canvas_size),
                ..mask.clone()
            }),
            image: Some(image),
            layers,
            custom_size: Some(padded_size),
            color: actor_color(tint, group.alpha, group.dissolve.is_some()),
            ..default()
        };
        // Per-part layers order composition only. Actor ordering belongs to
        // the root and must not change when a high-layer expression is swapped.
        // Rotate the composed surface, not each part: mask coordinates and
        // premultiplied composition remain in their shared unrotated plane.
        let mut transform = composite_transform(center, placement.map(|p| p.current));
        if let Some(sample) = layered_motions.as_deref().map(|r| r.sample(&identity.actor_id)) {
            if sample.offset != Vec2::ZERO || (sample.scale_factor - 1.0).abs() > 1e-5 {
                let rot_offset = transform.rotation * sample.offset.extend(0.0);
                transform.translation += rot_offset;
                transform.scale *= Vec3::splat(sample.scale_factor);
            }
        }
        if let Some(anchor) = shared
            .0
            .spatial_stage
            .as_ref()
            .and_then(|stage| stage.actors.get(&identity.actor_id))
        {
            let anchor = spatial
                .as_ref()
                .and_then(|runtime| runtime.definition.as_ref())
                .and_then(|definition| definition.anchor(anchor).ok());
            let Some(anchor) = anchor else {
                if let Some(entity) = group.display {
                    commands.entity(entity).try_insert(Visibility::Hidden);
                }
                continue;
            };
            // Pixel-space composition (including intrinsic alpha/masks) remains
            // unchanged. Only the final plane enters the anchor's local space.
            transform.translation.z = 0.0;
            transform = anchor.mul_transform(transform);
        } else if let Some(depth) = explicit_depth {
            transform.translation.z = depth;
        }
        let render_layers = if shared
            .0
            .spatial_stage
            .as_ref()
            .is_some_and(|s| s.actors.contains_key(&identity.actor_id))
        {
            crate::stage::views::spatial_layer()
        } else if selected.iter().any(|p| p.4) {
            focus_layer()
        } else {
            scene_layer()
        };
        if let Some((entity, (mut current, mut position, mut visibility))) = group
            .display
            .and_then(|e| displays.get_mut(e).ok().map(|data| (e, data)))
        {
            if *current != sprite {
                *current = sprite;
                redraw.request();
            }
            if *position != transform {
                *position = transform;
            }
            if *visibility != Visibility::Visible {
                *visibility = Visibility::Visible;
            }
            commands.entity(entity).try_insert(render_layers);
        } else {
            redraw.request();
            group.display = Some(
                commands
                    .spawn((
                        sprite,
                        transform,
                        Visibility::Visible,
                        render_layers,
                        CompositeDisplayMarker,
                        ChildOf(root),
                    ))
                    .id(),
            );
        }
    }
}

fn character_root_depth(fixed: bool, order: &[String], actor_id: &str) -> f32 {
    if fixed {
        0.0
    } else {
        order.iter().position(|id| id == actor_id).unwrap_or(0) as f32 / order.len().max(1) as f32
    }
}

fn replacement_order(
    part: &CharacterPartDefinition,
    actor_id: &str,
    active: Option<&HashSet<String>>,
    active_slots: &std::collections::HashMap<usize, f32>,
) -> (f32, bool) {
    let outgoing = part.slot.is_some_and(|slot| {
        active_slots.contains_key(&slot)
            && active.is_some_and(|ids| {
                !ids.contains(&super::character::character_part_id(actor_id, part))
            })
    });
    let layer = if outgoing {
        active_slots[&part.slot.expect("outgoing replacement has a slot")]
    } else {
        part.layer
    };
    (layer, !outgoing)
}

type PartView<'a> = (
    &'a LogicalCharacterPart,
    &'a WorldSprite,
    &'a Transform,
    &'a Visibility,
    bool,
);
type CompositeLayers = (Handle<Image>, Vec<URect>, Vec<SpriteLayer>, Vec2, Vec2, f32);
fn build_layers(
    parts: &[PartView<'_>],
    images: &mut Assets<Image>,
    packed: &mut atlas::PackedAtlas,
    limit: u32,
    sources: Option<&Assets<source::AtlasSource>>,
) -> Result<CompositeLayers, String> {
    if parts.len() > hiraku_sprite3d::MAX_LAYERS {
        return Err(format!(
            "{} visible layers exceed the {} layer limit",
            parts.len(),
            hiraku_sprite3d::MAX_LAYERS
        ));
    }
    let image = parts.first().and_then(|p| p.1.image.clone());
    let single_image =
        image.is_some() && parts.iter().all(|p| p.0.1.is_none() && p.1.image == image);
    let mut requested = Vec::new();
    let mut source = Vec::new();
    let mut regions = Vec::new();
    let mut layers = Vec::new();
    let mut minimum = Vec2::splat(f32::INFINITY);
    let mut maximum = Vec2::splat(f32::NEG_INFINITY);
    for (part, sprite, transform, _, _) in parts {
        let part_image = if let Some(handle) = &part.1 {
            atlas::SourceId::Cpu(handle.id())
        } else {
            atlas::SourceId::Render(
                sprite
                    .image
                    .as_ref()
                    .ok_or("character part has no image")?
                    .id(),
            )
        };
        let image_size = part_image
            .get(images, sources)
            .ok_or("character part image is still loading")?
            .size();
        let r = part
            .0
            .rect
            .unwrap_or([0.0, 0.0, image_size.x as f32, image_size.y as f32]);
        const ATLAS_BOUND_EPS: f32 = 1e-3;
        if r.iter().any(|v| !v.is_finite() || *v < 0.0)
            || image_size.x == 0
            || image_size.y == 0
            || r[2] <= r[0]
            || r[3] <= r[1]
            || r[2] > image_size.x as f32 + ATLAS_BOUND_EPS
            || r[3] > image_size.y as f32 + ATLAS_BOUND_EPS
        {
            return Err(format!(
                "part `{}` has an invalid atlas rectangle",
                part.0.id
            ));
        }
        let scale = transform.scale.truncate();
        if !scale.is_finite()
            || scale.min_element() <= 0.0
            || !transform.rotation.abs_diff_eq(Quat::IDENTITY, 1e-5)
        {
            return Err("composed parts require positive scale and no independent rotation".into());
        }
        let half = Vec2::new(r[2] - r[0], r[3] - r[1]) * scale * 0.5;
        let center = transform.translation.truncate();
        minimum = minimum.min(center - half);
        maximum = maximum.max(center + half);
        regions.push((center - half, center + half));
        let x0 = (r[0].floor() as u32).min(image_size.x - 1);
        let y0 = (r[1].floor() as u32).min(image_size.y - 1);
        let x1 = ((r[2] - ATLAS_BOUND_EPS).max(0.0).ceil() as u32).clamp(x0 + 1, image_size.x);
        let y1 = ((r[3] - ATLAS_BOUND_EPS).max(0.0).ceil() as u32).clamp(y0 + 1, image_size.y);
        source.push(URect::new(x0, y0, x1, y1));
        requested.push(atlas::Region {
            image: part_image,
            rect: *source.last().expect("part rectangle"),
        });
        let mask = match part.0.mask {
            None => MaskMode::None,
            Some(mask) => {
                let reference = u8::try_from(mask.reference)
                    .map_err(|_| "mask reference exceeds supported range")?;
                if reference == 0 || reference > hiraku_sprite3d::MAX_MASKS {
                    return Err("mask reference outside 1..=8".into());
                }
                match mask.kind {
                    CharacterMaskKind::Read => MaskMode::Read(reference),
                    CharacterMaskKind::Write
                        if mask.coverage == crate::character::CharacterMaskCoverage::Alpha =>
                    {
                        MaskMode::Write {
                            reference,
                            cutoff: 0.0,
                            visible: mask.visible,
                        }
                    }
                    CharacterMaskKind::Write => MaskMode::StencilWrite {
                        reference,
                        cutoff: 1.0 / 255.0,
                        visible: mask.visible,
                    },
                }
            }
        };
        layers.push(SpriteLayer {
            color: sprite.color,
            mask,
            blend: if part.0.blend == CharacterBlendMode::Multiply {
                BlendMode::Multiply
            } else {
                BlendMode::Normal
            },
            ..default()
        });
    }
    let size = maximum - minimum;
    if !size.is_finite() || size.min_element() <= 0.0 {
        return Err("invalid composite bounds".into());
    }
    for (layer, (min, max)) in layers.iter_mut().zip(regions) {
        layer.bounds = Rect::from_corners(
            Vec2::new(min.x - minimum.x, maximum.y - max.y) / size,
            Vec2::new(max.x - minimum.x, maximum.y - min.y) / size,
        );
    }
    let (image, source) = if single_image {
        (image.expect("single atlas image"), source)
    } else {
        packed.resolve_with_sources(&requested, images, limit, sources)?
    };
    Ok((
        image,
        source,
        layers,
        size,
        (minimum + maximum) * 0.5,
        parts[0].2.translation.z,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_tint_modulates_group_opacity_without_double_applying_dissolve() {
        let tint = [1.0, 0.25, 0.5, 0.5];
        let faded = actor_color(tint, 0.4, false).to_srgba();
        assert_eq!(faded.green, 0.25);
        assert_eq!(faded.alpha, 0.2);
        let dissolved = actor_color(tint, 0.4, true).to_srgba();
        assert_eq!(dissolved.alpha, 0.5);
    }

    #[test]
    fn composition_waits_for_runtime_initialization() {
        let mut app = App::new();
        install_runtime_systems(&mut app);
        // No stage resources exist while asynchronous content loading proceeds.
        app.update();
        app.update();
        app.init_resource::<Time>()
            .init_resource::<StageState>()
            .init_resource::<PendingCharacterShows>()
            .init_resource::<crate::SceneSharedState>()
            .init_resource::<AnimationState>()
            .init_resource::<Assets<Image>>()
            .add_message::<AssetEvent<Image>>()
            .init_resource::<Assets<TextureAtlasLayout>>()
            .insert_resource(FrontendState {
                startup_script: "startup.hks".into(),
                notice: None,
                runtime_started: false,
            });
        let child = app.world_mut().spawn_empty().id();
        let root = app
            .world_mut()
            .spawn((CharacterGroup {
                alpha: 1.0,
                tween: Some(GroupTween {
                    from: 1.0,
                    to: 0.0,
                    timer: Timer::new(Duration::from_secs(1), TimerMode::Once),
                    easing: Easing::Linear,
                    animation_id: None,
                }),
                ..default()
            }, CharacterRoot { actor_id: "alice".into() }))
            .add_child(child)
            .id();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(500));
        app.update();
        assert_eq!(
            app.world()
                .get::<CharacterGroup>(root)
                .expect("group")
                .alpha,
            0.5
        );
    }

    fn part(id: &str, rect: [f32; 4]) -> LogicalCharacterPart {
        LogicalCharacterPart(
            CharacterPartDefinition {
                id: id.into(),
                slot: None,
                path: "atlas.png".into(),
                pack_source: false,
                offset: Vec2::ZERO,
                layer: 0.0,
                rect: Some(rect),
                mask: None,
                blend: CharacterBlendMode::Normal,
                color: [255; 4],
            },
            None,
        )
    }

    #[test]
    fn atlas_cells_preserve_bounds_tint_and_mask_modes() {
        let mut images = Assets::<Image>::default();
        let mut image = Image::default();
        image.resize(bevy::render::render_resource::Extent3d {
            width: 32,
            height: 16,
            depth_or_array_layers: 1,
        });
        let handle = images.add(image);
        let mut writer = part("alice/eyes", [0.0, 0.0, 16.0, 16.0]);
        writer.0.mask = Some(crate::character::CharacterMaskDefinition {
            kind: CharacterMaskKind::Write,
            reference: 1,
            ..Default::default()
        });
        let mut reader = part("alice/shadow", [16.0, 0.0, 32.0, 16.0]);
        reader.0.mask = Some(crate::character::CharacterMaskDefinition {
            kind: CharacterMaskKind::Read,
            reference: 1,
            ..Default::default()
        });
        reader.0.blend = CharacterBlendMode::Multiply;
        let mut sprite = WorldSprite::from_image(handle);
        sprite.color = Color::linear_rgba(1.0, 1.0, 1.0, 0.4);
        let a = Transform::default();
        let b = Transform::from_xyz(16.0, 0.0, 0.0);
        let visible = Visibility::Visible;
        let (_, rects, layers, size, center, _) = build_layers(
            &[
                (&writer, &sprite, &a, &visible, false),
                (&reader, &sprite, &b, &visible, false),
            ],
            &mut images,
            &mut atlas::PackedAtlas::default(),
            8192,
            None,
        )
        .expect("valid synthetic atlas");
        assert_eq!(rects[1], URect::new(16, 0, 32, 16));
        assert_eq!(size, Vec2::new(32.0, 16.0));
        assert_eq!(center, Vec2::new(8.0, 0.0));
        assert_eq!(layers[0].bounds, Rect::new(0.0, 0.0, 0.5, 1.0));
        assert_eq!(layers[1].color.alpha(), 0.4);
        assert_eq!(layers[1].blend, BlendMode::Multiply);
        assert_eq!(layers[1].mask, MaskMode::Read(1));
        assert!(matches!(
            layers[0].mask,
            MaskMode::StencilWrite { visible: true, .. }
        ));
        writer.0.mask = Some(
            hiraku_script::hson::from_str(
                r#".{ kind: "write", ref: 1, visible: false, coverage: "alpha" }"#,
            )
            .expect("alpha-only mask descriptor"),
        );
        let (_, _, layers, _, _, _) = build_layers(
            &[
                (&writer, &sprite, &a, &visible, false),
                (&reader, &sprite, &b, &visible, false),
            ],
            &mut images,
            &mut atlas::PackedAtlas::default(),
            8192,
            None,
        )
        .expect("invisible alpha writer composition");
        assert_eq!(
            layers[0].mask,
            MaskMode::Write {
                reference: 1,
                cutoff: 0.0,
                visible: false,
            }
        );
        assert_eq!(layers[1].mask, MaskMode::Read(1));
    }

    #[test]
    fn eased_hide_keeps_moving_composite_visible_until_endpoint() {
        use crate::script::{
            actor_motion::ActorOffset, animation::AnimationSpec, story::{AnimationId, ScriptRequestId},
        };
        let track = AnimationSpec::Linear(2.0, false);
        let owner = |i| AnimationId::new(ScriptRequestId(i));
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<crate::SceneSharedState>()
            .init_resource::<StageState>()
            .init_resource::<AnimationState>()
            .init_resource::<Assets<Image>>()
            .add_message::<AssetEvent<Image>>()
            .init_resource::<Assets<TextureAtlasLayout>>()
            .add_systems(Update, (
                super::super::character::animate_character_motion_effects,
                super::super::actor_motion::animate, advance_actor_appearance,
                advance_group_fades, compose_groups,
            ).chain());
        let image = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let mut sprite = WorldSprite::from_image(image);
        sprite.color = Color::linear_rgba(1.0, 1.0, 1.0, 0.4);
        let root = app
            .world_mut()
            .spawn(CharacterGroup {
                alpha: 1.0,
                ..default()
            })
            .id();
        let child = app
            .world_mut()
            .spawn((
                part("bob/body", [0.0, 0.0, 1.0, 1.0]),
                sprite,
                Transform::default(),
                Visibility::Visible,
                ChildOf(root),
            ))
            .id();
        app.world_mut()
            .entity_mut(root)
            .insert(crate::scene::CharacterRoot {
                actor_id: "bob".into(),
            });
        let world = app.world_mut();
        super::super::character::update_actor_placement_with_animation(
            world, root, Some(child), Vec2::new(100.0, 0.0), 1.0,
            Quat::IDENTITY, Some(track), Some(owner(1)),
        );
        let region = crate::scene::clipping::ClipRegion {
            mask: None,
            center: [10.0, 20.0],
            size: [40.0, 80.0],
            rotation: 30.0,
        };
        let expected_clip = region.rect().expect("valid rectangle");
        {
            use crate::scene::clipping::ClipCommand;
            let mut shared = world.resource_mut::<crate::SceneSharedState>();
            shared.0.actor_depths.insert("bob".into(), 14.0);
            super::super::actor_motion::start(
                &mut shared.0.actor_motions, &mut AnimationState::default(), "bob".into(), 1,
                ActorOffset { oscillation: None, target: [0.0, 40.0], animation: track },
                Some(owner(2)),
            );
            shared.0.actor_tints.insert("bob".into(), crate::script::actor_tint::ActorTint::new(
                [1.0; 4], [0.0, 1.0, 1.0, 1.0], track, Some(owner(3)),
            ));
            shared.0.actor_blurs.insert("bob".into(), crate::script::actor_blur::ActorBlur::new(
                0.0, 4.0, track, Some(owner(4)),
            ));
            shared
                .0
                .clips
                .apply(ClipCommand::Define {
                    name: "window".into(),
                    region,
                })
                .expect("define clip");
            shared
                .0
                .clips
                .apply(ClipCommand::Actor {
                    id: "bob".into(),
                    region: Some("window".into()),
                })
                .expect("attach clip");
        }
        world.resource_scope(|world, mut stage: Mut<StageState>| {
            stage.character_roots.insert("bob".into(), root);
            stage.character_active_parts.entry("bob".into()).or_default().insert("character::bob::body".into());
            stage.character_positions.insert("bob".into(), Vec2::new(100.0, 0.0));
            super::super::character::hide_character_entities(
                &mut world.commands(), &mut stage, &mut PendingCharacterShows::default(),
                &mut AnimationState::default(), Some("bob"), Duration::from_secs(1), Easing::EaseInQuad,
            );
        });
        world.flush();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(500));
        app.update();
        let display = app
            .world()
            .get::<CharacterGroup>(root)
            .expect("root")
            .display
            .expect("composite display");
        let composed = app
            .world()
            .get::<Sprite3d>(display)
            .expect("one composed sprite");
        assert_eq!(composed.color.alpha(), 0.75);
        assert_eq!(composed.color.to_srgba().red, 0.75);
        assert_eq!(composed.blur, 1.0);
        assert_eq!(app.world().get::<Transform>(display).unwrap().translation.truncate(), Vec2::new(25.0, 10.0));
        assert_eq!(app.world().get::<Visibility>(child), Some(&Visibility::Visible));
        assert!(app.world().resource::<AnimationState>().completed.is_empty());
        assert_eq!(composed.clip, Some(expected_clip));
        assert_eq!(
            app.world()
                .get::<Transform>(display)
                .expect("display transform")
                .translation
                .z,
            14.0
        );
        assert_eq!(composed.layers[0].color.alpha(), 0.4);
        assert_eq!(
            app.world().get::<CharacterGroup>(root).expect("root").alpha,
            0.75
        );
        assert_eq!(
            app.world()
                .get::<WorldSprite>(child)
                .expect("part")
                .color
                .alpha(),
            0.4
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(500));
        app.update();
        assert_eq!(
            *app.world()
                .get::<Visibility>(child)
                .expect("part visibility"),
            Visibility::Hidden
        );
        assert!(app.world().get::<HideAfterTween>(child).is_none());
        assert_eq!(app.world().get::<Visibility>(display), Some(&Visibility::Hidden));
        assert!(app.world().get::<super::super::character::ActorPlacement>(root).is_none());
        let stage = app.world().resource::<StageState>();
        assert!(!stage.character_active_parts.contains_key("bob"));
        assert!(!stage.character_positions.contains_key("bob"));
        assert!(!stage.character_exiting.contains("bob"));
        let shared = app.world().resource::<SceneSharedState>();
        assert!(shared.0.actor_motions["bob"].finished);
        assert_eq!(shared.0.actor_blurs["bob"].radius, 4.0);
        assert_eq!(shared.0.actor_tints["bob"].color[0], 0.0);
        assert_eq!(app.world().resource::<AnimationState>().completed, (1..=4).map(owner).collect::<HashSet<_>>());
    }
}
