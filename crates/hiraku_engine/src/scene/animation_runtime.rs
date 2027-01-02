use crate::scene::{AlphaMaskMaterial, AudioFade, BackgroundLayer, CameraShakeState, CharacterJumpEffect, CharacterPartVisual, CharacterShakeEffect, CharacterTimelineEffect, CustomScreenEffectMaterial, CustomScreenEffectPlayer, DialogueState, HashSet, HideAfterTween, MultiplyMaterial, PendingCharacterShows, RuleTransitionMaterial, RuleTransitionPlayer, STAGE_Z_BACKGROUND, SceneSharedState, ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, SpriteActor, StageState, VoiceState, WorldCamera, WorldSprite, WorldSpriteMaterial, complete_dialogue_wait, finish_active_voice, world_sprite_render_components};
use bevy::prelude::*;

#[cfg(test)]
mod redraw_tests {
    use super::*;

    #[test]
    fn one_nanosecond_tween_does_not_complete_before_its_tick() {
        let mut timer = Timer::new(std::time::Duration::from_nanos(1), TimerMode::Once);
        assert_eq!(tween_fraction(&timer), 0.0);
        timer.tick(std::time::Duration::from_nanos(1));
        assert_eq!(tween_fraction(&timer), 1.0);
    }

    #[test]
    fn advance_only_removes_the_matching_interruptible_wait_once() {
        let make_wait = |request, interruptible| PendingWait {
            timer: Timer::new(std::time::Duration::from_secs(1), TimerMode::Once),
            animation_id: None,
            done: ScriptRequestId(request),
            interruptible,
            unscaled: false,
        };
        let mut waits = PendingWaits {
            items: vec![make_wait(1, false), make_wait(2, true), make_wait(3, true)],
        };
        assert!(waits.interrupt(ScriptRequestId(1)).is_none());
        assert!(waits.interrupt(ScriptRequestId(4)).is_none());
        assert_eq!(
            waits
                .interrupt(ScriptRequestId(2))
                .expect("matching wait")
                .done,
            ScriptRequestId(2)
        );
        assert!(waits.interrupt(ScriptRequestId(2)).is_none());
        assert_eq!(
            waits.items.iter().map(|wait| wait.done).collect::<Vec<_>>(),
            vec![ScriptRequestId(1), ScriptRequestId(3)]
        );
    }

    #[test]
    fn timed_wait_requests_its_completion_frame_then_becomes_idle() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Time<Real>>()
            .init_resource::<PendingWaits>()
            .init_resource::<AnimationState>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, tick_pending_waits);
        app.world_mut()
            .resource_mut::<PendingWaits>()
            .items
            .push(PendingWait {
                timer: Timer::new(std::time::Duration::from_millis(200), TimerMode::Once),
                animation_id: None,
                interruptible: false,
                unscaled: false,
                done: ScriptRequestId(1),
            });
        let mut redraws =
            bevy::ecs::message::MessageCursor::<bevy::window::RequestRedraw>::default();
        let mut responses = bevy::ecs::message::MessageCursor::<ScriptResponseMessage>::default();
        for (redraw_count, response_count) in [(1, 0), (1, 1), (0, 0)] {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(100));
            app.update();
            assert_eq!(
                redraws
                    .read(
                        app.world()
                            .resource::<Messages<bevy::window::RequestRedraw>>()
                    )
                    .count(),
                redraw_count
            );
            assert_eq!(
                responses
                    .read(app.world().resource::<Messages<ScriptResponseMessage>>())
                    .count(),
                response_count
            );
        }
    }

    #[test]
    fn unscaled_wait_uses_active_wall_time_even_at_instant_story_speed() {
        use crate::scene::clock::SceneClock;
        use std::time::Duration;

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Time<Real>>()
            .init_resource::<Time<SceneClock>>()
            .init_resource::<AnimationState>()
            .init_resource::<PendingWaits>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, tick_pending_waits);
        let frame = Duration::from_millis(100);
        app.world_mut().resource_mut::<Time<Real>>().advance_by(frame);
        for (id, unscaled) in [(1, false), (2, true)] {
            app.world_mut().resource_mut::<PendingWaits>().items.push(PendingWait {
                timer: Timer::new(frame * 2, TimerMode::Once),
                animation_id: None,
                done: ScriptRequestId(id),
                interruptible: false,
                unscaled,
            });
        }
        // A modal pause advances the host clock but neither story wait.
        app.update();
        assert!(app.world().resource::<PendingWaits>().items.iter().all(|w| w.timer.elapsed().is_zero()));
        let mut clock = app.world_mut().resource_mut::<Time<SceneClock>>();
        clock.context_mut().instant = true;
        clock.advance_by(frame);
        app.update();
        let waits = &app.world().resource::<PendingWaits>().items;
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].done, ScriptRequestId(2));
        assert_eq!(waits[0].timer.elapsed(), frame);
        app.update();
        assert!(app.world().resource::<PendingWaits>().items.is_empty());
    }
}

#[derive(Resource, Default)]
pub(crate) struct PendingWaits {
    pub(crate) items: Vec<PendingWait>,
}

impl PendingWaits {
    pub(crate) fn interrupt(&mut self, request: ScriptRequestId) -> Option<PendingWait> {
        let index = self
            .items
            .iter()
            .position(|wait| wait.done == request && wait.interruptible)?;
        Some(self.items.remove(index))
    }
}

#[derive(Resource, Default)]
pub(crate) struct AnimationState {
    pub(crate) completed: HashSet<crate::script::story::AnimationId>,
    pub(crate) waits: Vec<PendingAnimationWait>,
}

#[derive(Resource, Default)]
pub(crate) struct PendingAnimationCancels {
    pub(crate) ids: Vec<crate::script::story::AnimationId>,
}

pub(crate) struct PendingWait {
    pub(crate) timer: Timer,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
    pub(crate) done: ScriptRequestId,
    pub(crate) interruptible: bool,
    pub(crate) unscaled: bool,
}

pub(crate) struct PendingAnimationWait {
    pub(crate) ids: Vec<crate::script::story::AnimationId>,
    pub(crate) done: ScriptRequestId,
}

#[derive(Component)]
#[component(on_discard = finish_discarded_tween)]
pub(crate) struct VisualTween {
    pub(crate) from_alpha: Option<f32>,
    pub(crate) to_alpha: Option<f32>,
    pub(crate) from_translation: Option<Vec3>,
    pub(crate) to_translation: Option<Vec3>,
    pub(crate) from_scale: Option<Vec3>,
    pub(crate) to_scale: Option<Vec3>,
    pub(crate) timer: Timer,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
    pub(crate) despawn_on_finish: bool,
}

// Deferred inserts can replace a tween queued earlier in the same frame.
// At discard time we see its actual owner, even on removal or despawn.
fn finish_discarded_tween(
    mut world: bevy::ecs::world::DeferredWorld,
    context: bevy::ecs::lifecycle::HookContext,
) {
    if let Some(id) = world.get::<VisualTween>(context.entity).and_then(|t| t.animation_id) {
        world.resource_mut::<AnimationState>().completed.insert(id);
    }
}

pub(crate) fn tick_pending_waits(
    mut redraw: crate::redraw::Redraw,
    time: crate::scene::playback::StoryTime,
    real: Res<Time<Real>>,
    runtime: Option<Res<ScriptRuntimeState>>,
    mut waits: ResMut<PendingWaits>,
    mut animations: ResMut<AnimationState>,
    mut responses: MessageWriter<ScriptResponseMessage>,
) {
    if waits.items.is_empty() {
        return;
    }
    redraw.request();
    let story_delta = time.delta();
    // A zero scene delta also covers the first frame after regaining focus:
    // never charge a suspended frame to the wall-clock wait.
    let wall_delta = if time.scene_delta().is_zero() { std::time::Duration::ZERO } else { real.delta() };
    for wait in &mut waits.items {
        if runtime.as_deref().and_then(ScriptRuntimeState::story)
            .is_some_and(|story| story.click_finish_requested(wait.done)) {
            wait.timer.finish();
        } else {
            wait.timer.tick(if wait.unscaled { wall_delta } else { story_delta });
        }
    }
    waits.items.retain(|wait| {
        if wait.timer.is_finished() {
            complete_missing_animation(&mut animations, wait.animation_id);
            responses.write(ScriptResponseMessage {
                request: wait.done,
                response: ScriptResponse::Continue,
            });
            false
        } else {
            true
        }
    });
}

pub(crate) fn animate_visual_tweens(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    mut animations: ResMut<AnimationState>,
    mut alpha_mask_materials: ResMut<Assets<AlphaMaskMaterial>>,
    mut multiply_materials: ResMut<Assets<MultiplyMaterial>>,
    mut visuals: Query<(
        Entity,
        Option<&mut WorldSprite>,
        Option<&MeshMaterial3d<AlphaMaskMaterial>>,
        Option<&MeshMaterial3d<MultiplyMaterial>>,
        Option<&CharacterPartVisual>,
        Has<super::character_composite::ReplacementFadeIn>,
        &mut Transform,
        &mut VisualTween,
        Option<&HideAfterTween>,
        Option<&mut Visibility>,
    )>,
) {
    if !visuals.is_empty() {
        redraw.request();
    }
    for (
        entity,
        mut sprite,
        alpha_mask,
        multiply,
        part_visual,
        replacement_fade,
        mut transform,
        mut tween,
        hide_after,
        visibility,
    ) in &mut visuals
    {
        tween.timer.tick(time.transition_delta());
        let fraction = tween_fraction(&tween.timer);
        // Replacement progress is consumed by the compositor as a linear mix,
        // not as an additional easing curve or an alpha-over operation.
        let alpha_fraction = fraction;
        if let (Some(from), Some(to)) = (tween.from_alpha, tween.to_alpha) {
            set_visual_alpha(
                sprite.as_deref_mut(),
                alpha_mask,
                multiply,
                part_visual,
                &mut alpha_mask_materials,
                &mut multiply_materials,
                from + (to - from) * alpha_fraction,
            );
        }
        if let (Some(from), Some(to)) = (tween.from_translation, tween.to_translation) {
            transform.translation = from.lerp(to, fraction);
        }
        if let (Some(from), Some(to)) = (tween.from_scale, tween.to_scale) {
            transform.scale = from.lerp(to, fraction);
        }
        if tween.timer.is_finished() {
            if let Some(to) = tween.to_alpha {
                set_visual_alpha(
                    sprite.as_deref_mut(),
                    alpha_mask,
                    multiply,
                    part_visual,
                    &mut alpha_mask_materials,
                    &mut multiply_materials,
                    to,
                );
            }
            if let Some(to) = tween.to_translation {
                transform.translation = to;
            }
            if let Some(to) = tween.to_scale {
                transform.scale = to;
            }
            complete_missing_animation(&mut animations, tween.animation_id.take());
            if tween.despawn_on_finish {
                commands.entity(entity).try_despawn();
            } else {
                if hide_after.is_some() {
                    if let Some(mut visibility) = visibility {
                        *visibility = Visibility::Hidden;
                    }
                    commands.entity(entity).try_remove::<HideAfterTween>();
                }
                commands.entity(entity).try_remove::<VisualTween>();
                if replacement_fade {
                    commands
                        .entity(entity)
                        .try_remove::<super::character_composite::ReplacementFadeIn>();
                }
            }
        }
    }
}

fn set_visual_alpha(
    sprite: Option<&mut WorldSprite>,
    alpha_mask: Option<&MeshMaterial3d<AlphaMaskMaterial>>,
    multiply: Option<&MeshMaterial3d<MultiplyMaterial>>,
    part_visual: Option<&CharacterPartVisual>,
    alpha_mask_materials: &mut Assets<AlphaMaskMaterial>,
    multiply_materials: &mut Assets<MultiplyMaterial>,
    alpha: f32,
) {
    if let Some(sprite) = sprite {
        sprite.color.set_alpha(
            part_visual
                .map(|visual| visual.base_alpha * alpha)
                .unwrap_or(alpha),
        );
    }
    if let Some(material) = alpha_mask
        && let Some(mut material) = alpha_mask_materials.get_mut(&material.0)
    {
        material.opacity = alpha;
    }
    if let Some(material) = multiply
        && let Some(mut material) = multiply_materials.get_mut(&material.0)
    {
        material.opacity = alpha;
    }
}

pub(crate) fn animate_rule_transitions(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    mut stage: ResMut<StageState>,
    mut animations: ResMut<AnimationState>,
    mut rule_materials: ResMut<Assets<RuleTransitionMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut world_sprite_materials: ResMut<Assets<WorldSpriteMaterial>>,
    mut transitions: Query<(Entity, &mut RuleTransitionPlayer)>,
) {
    if !transitions.is_empty() {
        redraw.request();
    }
    for (entity, mut transition) in &mut transitions {
        transition.timer.tick(time.transition_delta());
        if let Some(mut material) = rule_materials.get_mut(&transition.material) {
            material.progress = tween_fraction(&transition.timer);
        }
        if transition.timer.is_finished() {
            let sprite = WorldSprite::from_image(transition.target_image.clone());
            let render =
                world_sprite_render_components(&sprite, &mut meshes, &mut world_sprite_materials);
            let new_background = commands
                .spawn((
                    BackgroundLayer {
                        path: transition.target_path.clone(),
                    },
                    sprite,
                    render,
                    Transform::from_xyz(0.0, 0.0, STAGE_Z_BACKGROUND),
                ))
                .id();
            stage.background = Some(new_background);
            if stage.transition == Some(entity) {
                stage.transition = None;
            }
            commands
                .entity(transition.previous_background)
                .try_despawn();
            commands.entity(entity).try_despawn();
            complete_missing_animation(&mut animations, transition.animation_id.take());
        }
    }
}

pub(crate) fn animate_custom_effects(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    mut stage: ResMut<StageState>,
    mut animations: ResMut<AnimationState>,
    mut materials: ResMut<Assets<CustomScreenEffectMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut world_sprite_materials: ResMut<Assets<WorldSpriteMaterial>>,
    mut effects: Query<(Entity, &mut CustomScreenEffectPlayer)>,
) {
    if !effects.is_empty() {
        redraw.request();
    }
    for (entity, mut effect) in &mut effects {
        effect.timer.tick(time.transition_delta());
        if let Some(mut material) = materials.get_mut(&effect.material) {
            material.progress = tween_fraction(&effect.timer);
            material.time = effect.timer.elapsed_secs();
        }
        if effect.timer.is_finished() {
            if let Some(target_path) = effect.target_path.take()
                && let Some(target_image) = effect.target_image.take()
            {
                let sprite = WorldSprite::from_image(target_image);
                let render = world_sprite_render_components(
                    &sprite,
                    &mut meshes,
                    &mut world_sprite_materials,
                );
                let new_background = commands
                    .spawn((
                        BackgroundLayer { path: target_path },
                        sprite,
                        render,
                        Transform::from_xyz(0.0, 0.0, STAGE_Z_BACKGROUND),
                    ))
                    .id();
                stage.background = Some(new_background);
            }
            if let Some(previous_background) = effect.previous_background.take()
                && stage.background != Some(previous_background)
            {
                commands.entity(previous_background).try_despawn();
            }
            if stage.screen_effect == Some(entity) {
                stage.screen_effect = None;
            }
            commands.entity(entity).try_despawn();
            complete_missing_animation(&mut animations, effect.animation_id.take());
        }
    }
}

pub(crate) fn tick_animation_waits(
    mut animations: ResMut<AnimationState>,
    mut responses: MessageWriter<ScriptResponseMessage>,
) {
    let AnimationState { completed, waits } = &mut *animations;
    waits.retain(|wait| {
        if wait.ids.iter().all(|id| completed.contains(id)) {
            responses.write(ScriptResponseMessage {
                request: wait.done,
                response: ScriptResponse::Continue,
            });
            false
        } else {
            true
        }
    });
}

/// Run after animation consumers and story response delivery. Group children
/// share their parent's request and remain available until that owner retires.
pub(crate) fn prune_completed_animations(
    runtime: Res<ScriptRuntimeState>,
    mut animations: ResMut<AnimationState>,
) {
    animations.completed.retain(|id| runtime.owns_request(id.request()));
}

pub(crate) fn complete_missing_animation(
    animations: &mut AnimationState,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    if let Some(animation_id) = animation_id {
        animations.completed.insert(animation_id);
    }
}

pub(crate) fn tween_fraction(timer: &Timer) -> f32 {
    let duration = timer.duration();
    if duration.is_zero() {
        1.0
    } else {
        (timer.elapsed().as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_animation_cancellations(
    mut commands: Commands,
    mut shared: ResMut<SceneSharedState>,
    mut stage: ResMut<StageState>,
    mut waits: ResMut<PendingWaits>,
    mut dialogue_state: ResMut<DialogueState>,
    mut pending_cancels: ResMut<PendingAnimationCancels>,
    mut animations: ResMut<AnimationState>,
    mut shake_state: ResMut<CameraShakeState>,
    mut voice_state: ResMut<VoiceState>,
    mut pending_characters: ResMut<PendingCharacterShows>,
    mut tweens: Query<(Entity, Option<&SpriteActor>, &mut VisualTween)>,
    mut bgm_fades: Query<(Entity, &mut AudioFade)>,
    mut movers: Query<(
        Entity,
        &mut Transform,
        Option<&mut CharacterJumpEffect>,
        Option<&mut CharacterShakeEffect>,
        Option<&mut CharacterTimelineEffect>,
    ), Without<WorldCamera>>,
    mut transitions: Query<(Entity, &mut RuleTransitionPlayer)>,
    mut effects: Query<(Entity, &mut CustomScreenEffectPlayer)>,
) {
    if pending_cancels.ids.is_empty() {
        return;
    }

    let cancelled = pending_cancels.ids.drain(..).collect::<HashSet<_>>();
    if shared.0.actor_motions.values().any(|motion|
        motion.animation_id.is_some_and(|id| cancelled.contains(&id)))
    {
        for motion in shared.0.actor_motions.values_mut() {
            if motion.animation_id.is_some_and(|id| cancelled.contains(&id)) {
                motion.advance(f32::MAX);
                complete_missing_animation(&mut animations, motion.animation_id.take());
            }
        }
    }
    for id in &cancelled {
        animations.completed.insert(*id);
    }

    waits.items.retain(|wait| {
        if wait
            .animation_id
            .as_ref()
            .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            commands.write_message(ScriptResponseMessage {
                request: wait.done,
                response: ScriptResponse::Continue,
            });
            false
        } else {
            true
        }
    });

    if dialogue_state
        .waiting
        .as_ref()
        .and_then(|waiting| waiting.animation_id.as_ref())
        .is_some_and(|animation_id| cancelled.contains(animation_id))
    {
        if let Some(waiting) = dialogue_state.waiting.take() {
            complete_dialogue_wait(&mut commands, &mut animations, waiting);
        }
    }

    if shake_state.animation_id.is_some_and(|id| cancelled.contains(&id)) {
        shake_state.set_persistent(&mut shared.0.camera.shake, None, 0, &mut animations);
    }

    if voice_state
        .active
        .as_ref()
        .and_then(|voice| voice.animation_id.as_ref())
        .is_some_and(|animation_id| cancelled.contains(animation_id))
    {
        finish_active_voice(&mut commands, &mut animations, &mut voice_state);
    }

    pending_characters.items.retain_mut(|item| {
        if item
            .animation_id
            .as_ref()
            .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            for ((id, entity), newly_spawned) in item
                .entity_ids
                .drain(..)
                .zip(item.entities.drain(..))
                .zip(item.newly_spawned.drain(..))
            {
                if newly_spawned {
                    if stage.sprites.get(&id) == Some(&entity) {
                        stage.sprites.remove(&id);
                    }
                    commands.entity(entity).try_despawn();
                } else {
                    commands.entity(entity).try_insert(Visibility::Hidden);
                }
            }
            complete_missing_animation(&mut animations, item.animation_id.take());
            false
        } else {
            true
        }
    });

    for (entity, actor, mut tween) in &mut tweens {
        if tween
            .animation_id
            .as_ref()
            .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            if tween.despawn_on_finish
                && let Some(actor) = actor
            {
                stage.sprites.insert(actor.id.clone(), entity);
            }
            complete_missing_animation(&mut animations, tween.animation_id.take());
            commands.entity(entity).try_remove::<VisualTween>();
        }
    }

    for (entity, mut fade) in &mut bgm_fades {
        if fade
            .animation_id
            .as_ref()
            .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            complete_missing_animation(&mut animations, fade.animation_id.take());
            commands.entity(entity).try_remove::<AudioFade>();
        }
    }

    for (entity, mut transform, jump, shake, timeline) in &mut movers {
        let mut reset_translation = false;
        let origin = timeline
            .as_ref()
            .map(|effect| effect.origin)
            .or_else(|| jump.as_ref().map(|effect| effect.origin))
            .or_else(|| shake.as_ref().map(|effect| effect.origin));

        if let Some(mut effect) = jump
            && effect
                .animation_id
                .as_ref()
                .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            complete_missing_animation(&mut animations, effect.animation_id.take());
            commands.entity(entity).try_remove::<CharacterJumpEffect>();
            reset_translation = true;
        }

        if let Some(mut effect) = shake
            && effect
                .animation_id
                .as_ref()
                .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            complete_missing_animation(&mut animations, effect.animation_id.take());
            commands.entity(entity).try_remove::<CharacterShakeEffect>();
            reset_translation = true;
        }

        if let Some(mut effect) = timeline
            && effect
                .animation_id
                .as_ref()
                .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            if let Some(final_keyframe) = effect.keyframes.last() {
                stage
                    .character_positions
                    .insert(effect.actor_id.clone(), final_keyframe.position);
            }
            complete_missing_animation(&mut animations, effect.animation_id.take());
            commands
                .entity(entity)
                .try_remove::<CharacterTimelineEffect>();
            reset_translation = true;
        }

        if reset_translation {
            if let Some(origin) = origin {
                transform.translation = origin;
            }
        }
    }

    for (entity, mut transition) in &mut transitions {
        if transition
            .animation_id
            .as_ref()
            .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            if stage.transition == Some(entity) {
                stage.transition = None;
            }
            complete_missing_animation(&mut animations, transition.animation_id.take());
            commands.entity(entity).try_despawn();
        }
    }

    for (entity, mut effect) in &mut effects {
        if effect
            .animation_id
            .as_ref()
            .is_some_and(|animation_id| cancelled.contains(animation_id))
        {
            if stage.screen_effect == Some(entity) {
                stage.screen_effect = None;
            }
            complete_missing_animation(&mut animations, effect.animation_id.take());
            commands.entity(entity).try_despawn();
        }
    }
}
