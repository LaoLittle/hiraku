//! Cancellation uses dispatch tokens, never payload equality or asset paths.
use crate::scene::command_runtime::{AnimationState, CameraTweenState, PendingAnimationCancels, PendingMovieWaits, PendingWaits, SceneSharedState, StageState, VisualTween, audio_commands, ui_commands};
use bevy::prelude::*;
use crate::script::capabilities::StoryEffect;
use crate::scene::effect_wait::{SceneEffect, SceneEffectOwners, SceneEffectWait};
use crate::script::story::ScriptRequestId;

pub(super) fn cancel(world: &mut World, request: ScriptRequestId, effect: StoryEffect) {
    if matches!(effect, StoryEffect::WaitPictureReady(_)) {
        crate::scene::picture_ready::cancel(world, request);
        return;
    }
    if matches!(effect, StoryEffect::Composition(_)) {
        world.resource_mut::<crate::scene::ScriptRuntimeState>().composition.cancel(request);
        return;
    }
    if matches!(effect, StoryEffect::WaitForReveal { .. }) {
        world.resource_mut::<crate::scene::DialogueState>().reveal_waits.retain(|&(id, _)| id != request);
        return;
    }
    world.resource_mut::<PendingWaits>().items.retain(|wait| wait.done != request);
    world.resource_mut::<AnimationState>().waits.retain(|wait| wait.done != request);
    let waits = world.query::<(Entity, &SceneEffectWait)>().iter(world)
        .filter_map(|(entity, wait)| (wait.done == request).then_some(entity)).collect::<Vec<_>>();
    for entity in waits { world.despawn(entity); }
    if audio_commands::cancel_audio(world, request, &effect) { return; }
    if ui_commands::cancel_ui_overlay(world, request, &effect) { return; }
    if matches!(effect, StoryEffect::MovieBackground { .. } | StoryEffect::StopMovie { .. }) {
        world.resource_scope(|world, mut waits: Mut<PendingMovieWaits>| {
            waits.cancel_request(request, &mut world.resource_mut::<hiraku_video::VideoPlayer>());
        });
        return;
    }
    let id = crate::script::story::AnimationId::new(request);
    world.resource_mut::<PendingAnimationCancels>().ids.push(id);
    if matches!(&effect, StoryEffect::ShowCharacter { placement_animation: Some(_), .. }) {
        world.resource_mut::<PendingAnimationCancels>().ids.push(id.placement());
    }
    match effect {
        StoryEffect::SetCamera { scope, .. } => {
            if let Some(tween) = world.resource_mut::<CameraTweenState>().views.get_mut(&scope)
                .and_then(|timeline| timeline.active.as_mut()) {
                let mut cancelled = (false, false, false, false);
                tween.completions.retain(|completion| {
                    if completion.animation_id.as_ref() != Some(&id) { return true; }
                    cancelled = (completion.blur, completion.zoom, completion.offset, completion.rotation);
                    false
                });
                if cancelled.0 { tween.blur = None; }
                if cancelled.1 { tween.zoom = None; }
                if cancelled.2 { tween.offset = None; }
                if cancelled.3 { tween.rotation = None; }
            }
        }
        StoryEffect::ActorBlur { actor_id, .. } => {
            if let Some(blur) = world.resource_mut::<SceneSharedState>().0.actor_blurs.get_mut(&actor_id)
                && blur.animation_id.as_ref() == Some(&id) {
                blur.animation = crate::script::animation::AnimationSpec::Linear(f64::from(blur.elapsed), false);
                blur.animation_id = None;
            }
        }
        StoryEffect::ActorTint { actor_id, .. } => {
            if let Some(tint) = world.resource_mut::<SceneSharedState>().0.actor_tints.get_mut(&actor_id)
                && tint.animation_id.as_ref() == Some(&id) {
                tint.animation = crate::script::animation::AnimationSpec::Linear(f64::from(tint.elapsed), false);
                tint.animation_id = None;
            }
        }
        StoryEffect::ActorColorGrade { actor_id, .. } => {
            if let Some(grade) = world.resource_mut::<SceneSharedState>().0.actor_color_grades.get_mut(&actor_id)
                && grade.animation_id.as_ref() == Some(&id) {
                grade.animation = crate::script::animation::AnimationSpec::Linear(f64::from(grade.elapsed), false);
                grade.animation_id = None;
            }
        }
        StoryEffect::ActorClipMotion { actor_id, .. } => {
            if let Some(clip) = world.resource_mut::<SceneSharedState>().0.actor_clip_motions.get_mut(&actor_id)
                && clip.animation_id.as_ref() == Some(&id)
            {
                clip.finish_transition_or_one_shot();
                clip.animation_id = None;
            }
        }
        StoryEffect::ShowCharacter { .. } => {
            for mut group in world.query::<&mut crate::scene::character_composite::CharacterGroup>().iter_mut(world) {
                group.cancel_animation(&id);
            }
        }
        StoryEffect::SetCurtain { .. } => {
            if world.resource::<SceneEffectOwners>().0.get("curtain") == Some(&request)
                && let Some(overlay) = world.resource::<StageState>().overlay {
                world.entity_mut(overlay).remove::<(crate::scene::curtain::PendingCurtain, VisualTween)>();
            }
        }
        StoryEffect::HideCharacter { actor_id, .. } => {
            let key = SceneEffect::HideCharacter(actor_id.clone()).key();
            if world.resource::<SceneEffectOwners>().0.get(&key) != Some(&request) { return; }
            let roots = world.resource::<StageState>().character_roots.iter()
                .filter_map(|(actor, entity)| (actor_id.as_ref().is_none_or(|id| id == actor)
                    && world.resource::<SceneEffectOwners>().owns_hide(actor, request)).then_some(*entity))
                .collect::<Vec<_>>();
            for root in roots {
                if let Some(mut group) = world.get_mut::<crate::scene::character_composite::CharacterGroup>(root) {
                    group.cancel_exit();
                }
            }
        }
        StoryEffect::Picture(command) => {
            let key = SceneEffect::Picture(command.clone()).key();
            if world.resource::<SceneEffectOwners>().0.get(&key) != Some(&request) { return; }
            use crate::scene::pictures::PictureCommand as P;
            let owns_motion = match &command {
                P::Show { id, .. } => world.resource::<SceneEffectOwners>().0.get(&format!("picture-motion:{id}")) == Some(&request),
                _ => false,
            };
            if let P::Show { id, .. } = &command {
                world.resource_scope(|world, shared: Mut<SceneSharedState>| {
                    if let Some(picture) = shared.0.pictures.get(id) {
                        crate::scene::video_pictures::cancel_picture(world, id, picture);
                    }
                });
            }
            let mut shared = world.resource_mut::<SceneSharedState>();
            match command {
                P::Show { id, .. } => if let Some(picture) = shared.0.pictures.get_mut(&id) {
                    picture.fade = None;
                    if owns_motion { picture.motion = None; }
                    picture.previous.clear();
                },
                P::Hide { id, .. } => if let Some(picture) = shared.0.pictures.get_mut(&id) { picture.fade = None; },
                P::Exit { id, .. } | P::Transform { id, .. } | P::AnimateX { id, .. }
                    | P::Oscillate { id, .. } => if let Some(picture) = shared.0.pictures.get_mut(&id) { picture.motion = None; },
                P::Tint { id, .. } => if let Some(picture) = shared.0.pictures.get_mut(&id) { picture.tint_tween = None; },
                P::Blur { id, .. } => if let Some(picture) = shared.0.pictures.get_mut(&id) { picture.blur_tween = None; },
                P::Clear | P::StopMotion { .. } | P::StartJitter { .. } | P::Noise { .. } | P::Pivot { .. } | P::PostProcess { .. } | P::Blend { .. } | P::Shader { .. } => (),
            }
        }
        StoryEffect::Spatial(command) => {
            let key = SceneEffect::Spatial(command.clone()).key();
            if world.resource::<SceneEffectOwners>().0.get(&key) != Some(&request) { return; }
            use crate::stage::runtime::StageRuntimeCommand as S;
            let mut shared = world.resource_mut::<SceneSharedState>();
            if let S::Open { id, .. } = command {
                if shared.0.spatial_stage.as_ref().is_some_and(|stage| stage.id == id) {
                    shared.0.spatial_stage = None;
                }
                return;
            }
            let Some(stage) = shared.0.spatial_stage.as_mut() else { return; };
            match command {
                S::Play { id, playback, .. } if stage.id == id => {
                    if let Some(animation) = &mut stage.animation && animation.id == playback {
                        animation.looping = false;
                        animation.completed = true;
                    }
                }
                S::Camera { id, view, .. } if stage.id == id => if let Some(view) = stage.views.get_mut(&view) {
                    view.request = None;
                    view.tween = None;
                },
                S::Shake { id, view, motion, .. } if stage.id == id => if let Some(view) = stage.views.get_mut(&view)
                    && view.shake.as_ref().is_some_and(|shake| shake.motion == motion) { view.shake = None; },
                S::View { id, view, .. } if stage.id == id => if let Some(view) = stage.views.get_mut(&view) { view.fade = None; },
                _ => (),
            }
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use crate::script::story::ScriptRequestId;

    #[test]
    fn cancellation_removes_only_the_matching_exact_nanosecond_timer() {
        let mut world = World::new();
        world.init_resource::<PendingWaits>();
        world.init_resource::<AnimationState>();
        world.init_resource::<PendingAnimationCancels>();
        for request in [ScriptRequestId(1), ScriptRequestId(2)] {
            world.resource_mut::<PendingWaits>().items.push(crate::scene::animation_runtime::PendingWait {
                timer: Timer::new(Duration::from_nanos(1), TimerMode::Once),
                animation_id: None,
                done: request,
                interruptible: false,
                unscaled: false,
            });
        }
        cancel(&mut world, ScriptRequestId(1), StoryEffect::Delay { duration: Duration::from_nanos(1), interruptible: false, unscaled: false });
        let waits = &mut world.resource_mut::<PendingWaits>().items;
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].done, ScriptRequestId(2));
        assert!(!waits[0].timer.is_finished());
        waits[0].timer.tick(Duration::from_nanos(1));
        assert!(waits[0].timer.is_finished());
    }

    #[test]
    fn cancel_hide_all_freezes_only_still_owned_exits() {
        use crate::{
            scene::character_composite::{CharacterGroup, fade_group},
            script::animation::Easing,
        };
        let mut world = World::new();
        world.init_resource::<PendingWaits>();
        world.init_resource::<AnimationState>();
        world.init_resource::<PendingAnimationCancels>();
        world.init_resource::<SceneEffectOwners>();
        world.init_resource::<StageState>();
        let original = ScriptRequestId(1);
        let replacement = ScriptRequestId(2);
        let alice = world.spawn(CharacterGroup::default()).id();
        let bob = world.spawn(CharacterGroup::default()).id();
        world.resource_mut::<StageState>().character_roots.extend([
            ("alice".into(), alice), ("bob".into(), bob),
        ]);
        world.resource_mut::<SceneEffectOwners>().0.insert(SceneEffect::HideCharacter(None).key(), original);
        world.resource_mut::<SceneEffectOwners>().1.extend([
            (String::new(), original), ("bob".into(), replacement),
        ]);
        let duration = Duration::from_secs(1);
        fade_group(&mut world.commands(), alice, 0.0, duration, Easing::EaseInQuad, None);
        fade_group(&mut world.commands(), bob, 1.0, duration, Easing::Linear,
            Some(crate::script::story::AnimationId::new(replacement)));
        world.flush();
        cancel(&mut world, original, StoryEffect::HideCharacter {
            actor_id: None, duration, easing: Easing::EaseInQuad,
        });
        assert!(!world.get::<CharacterGroup>(alice).unwrap().is_animating());
        assert_eq!(world.get::<CharacterGroup>(alice).unwrap().exit_progress().unwrap().2, Duration::ZERO);
        assert!(world.get::<CharacterGroup>(bob).unwrap().is_animating());
    }

    #[test]
    fn cancellation_does_not_freeze_a_replacement_picture_motion() {
        use crate::scene::pictures::{PictureCommand as P, PictureView};
        let mut world = World::new();
        world.init_resource::<PendingWaits>();
        world.init_resource::<AnimationState>();
        world.init_resource::<PendingAnimationCancels>();
        world.init_resource::<SceneEffectOwners>();
        world.init_resource::<SceneSharedState>();
        let effect = P::Transform {
            id: "panel".into(), position: [Some(1.0), Some(2.0)], scale: Some([-2.0, 0.0]),
            rotation: None, seconds: 1.0, ease: crate::script::animation::Easing::Linear,
        };
        crate::scene::pictures::apply_picture_command(&mut world.resource_mut::<SceneSharedState>().0.pictures,
            P::Show { view: PictureView::Scene, dissolve: None, post_process: None, blend_mode: Default::default(), shader: None, video: None,
                ease: Default::default(),
                replace: false, screen_space: false, size: None, slice: None, color: None,
                id: "panel".into(), path: "panel.png".into(), rect: None,
                position: [0.0, 0.0], scale: [1.0; 2], rotation: 0.0, layer: 0.0, seconds: 0.0 }).unwrap();
        crate::scene::pictures::apply_picture_command(&mut world.resource_mut::<SceneSharedState>().0.pictures, effect.clone()).unwrap();
        world.resource_mut::<SceneEffectOwners>().0.insert(SceneEffect::Picture(effect.clone()).key(), ScriptRequestId(2));
        cancel(&mut world, ScriptRequestId(1), StoryEffect::Picture(effect.clone()));
        assert!(world.resource::<SceneSharedState>().0.pictures["panel"].motion.is_some());
        cancel(&mut world, ScriptRequestId(2), StoryEffect::Picture(effect));
        assert!(world.resource::<SceneSharedState>().0.pictures["panel"].motion.is_none());
    }
}
