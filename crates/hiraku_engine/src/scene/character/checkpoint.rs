//! Restore a partially visible actor with both clocks at the original sample.
//! Request tokens are process-local; the restored VM reconnects its own waits.
use super::{ActorPlacement, CharacterPlacementTween, install_placement};
use crate::{scene::{StageState, character_composite::CharacterGroup}, state::{
    ActorExitSnapshot, ActorPlacementSegment, ActorPlacementSnapshot, ActorPoseSnapshot,
}};
use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct LoadingExit;

impl From<Transform> for ActorPoseSnapshot {
    fn from(pose: Transform) -> Self {
        Self { position: pose.translation.truncate().to_array(), scale: pose.scale.x,
            rotation: pose.rotation.to_array() }
    }
}

impl From<ActorPoseSnapshot> for Transform {
    fn from(pose: ActorPoseSnapshot) -> Self {
        Transform::from_translation(Vec2::from_array(pose.position).extend(0.0))
            .with_scale(Vec3::splat(pose.scale)).with_rotation(Quat::from_array(pose.rotation))
    }
}

impl ActorPlacement {
    pub(in crate::scene) fn snapshot(&self) -> ActorPlacementSnapshot {
        ActorPlacementSnapshot {
            current: self.current.into(),
            trajectory: self.trajectory.as_ref().map(|t| ActorPlacementSegment {
                from: t.from.into(), to: t.to.into(), elapsed: t.timer.elapsed(),
                duration: t.timer.duration(), animation: t.animation,
            }),
        }
    }
}

pub(super) fn install_exit(world: &mut World, root: Entity, exit: ActorExitSnapshot) {
    let Some(mut group) = world.get_mut::<CharacterGroup>(root) else { return };
    let previous = group.restore_exit(&exit);
    super::complete_missing_animation(&mut world.resource_mut::<super::AnimationState>(), previous);
    let placement = exit.placement;
    let current = placement.current.into();
    let trajectory = placement.trajectory.map(|segment| {
        let mut timer = Timer::new(segment.duration, TimerMode::Once);
        timer.set_elapsed(segment.elapsed);
        timer.pause();
        CharacterPlacementTween { timer, animation: segment.animation, animation_ids: Vec::new(),
            from: segment.from.into(), to: segment.to.into() }
    });
    install_placement(world, root, current, trajectory, current);
    world.entity_mut(root).insert(LoadingExit);
}

pub(in crate::scene) fn resume_exit(world: &mut World, root: Entity) {
    if world.get::<LoadingExit>(root).is_none() { return; }
    world.entity_mut(root).remove::<LoadingExit>();
    if let Some(mut group) = world.get_mut::<CharacterGroup>(root) { group.resume_exit(); }
    if let Some(mut placement) = world.get_mut::<ActorPlacement>(root)
        && let Some(t) = placement.trajectory.as_mut() { t.timer.unpause(); }
    // Borrow children one at a time: no temporary hierarchy allocation.
    let count = world.get::<Children>(root).map_or(0, |children| children.len());
    for i in 0..count {
        let child = world.get::<Children>(root).unwrap()[i];
        if let Some(mut t) = world.get_mut::<CharacterPlacementTween>(child) { t.timer.unpause(); }
    }
}

pub(in crate::scene) fn reconnect_placement(
    world: &mut World, actor: &str, target: Transform, id: crate::script::story::AnimationId,
) {
    if let Some(root) = world.resource::<StageState>().character_roots.get(actor).copied()
        && let Some(mut placement) = world.get_mut::<ActorPlacement>(root)
        && let Some(t) = placement.trajectory.as_mut()
        && t.to.translation.abs_diff_eq(target.translation, 0.0001)
        && t.to.scale.abs_diff_eq(target.scale, 0.0001)
        && t.to.rotation.abs_diff_eq(target.rotation, 0.0001) {
        t.animation_ids.push(id);
    } else {
        world.resource_mut::<crate::scene::AnimationState>().completed.insert(id);
    }
}

pub(super) fn fail_restore(commands: &mut Commands, actor: &str, why: &str) {
    let diagnostic = format!("cannot restore exit for actor `{actor}`: {why}");
    commands.queue(move |world: &mut World| {
        world.resource_mut::<crate::scene::ScriptRuntimeState>().fail(diagnostic);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{animation::{AnimationSpec, Easing}, story::{AnimationId, ScriptRequestId}};
    use std::time::Duration;

    #[test]
    fn a_scene_without_exit_fields_decodes_as_a_settled_legacy_checkpoint() {
        let bytes = hiraku_script::bhson::to_vec(&crate::state::SceneSnapshot::default()).unwrap();
        let hiraku_script::hson::HsonValue::Map(fields) = hiraku_script::bhson::parse(&bytes).unwrap()
            else { panic!("scene is a record") };
        assert!(!fields.contains_key("actor_exits"));
        assert!(!fields.contains_key("exit_crossfade_pending"));
        let restored: crate::state::SceneSnapshot = hiraku_script::bhson::from_slice(&bytes).unwrap();
        assert!(restored.actor_exits.is_empty());
        assert!(!restored.exit_crossfade_pending);
    }

    #[test]
    fn loaded_exit_holds_the_saved_clocks_then_rejoins_the_original_placement_curve() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<crate::scene::AnimationState>()
            .init_resource::<StageState>()
            .add_systems(Update, super::super::animate_character_motion_effects);
        let root = app.world_mut().spawn(CharacterGroup::default()).id();
        app.world_mut().resource_mut::<StageState>().character_roots.insert("actor".into(), root);
        let ms = Duration::from_millis;
        let pose = |x| ActorPoseSnapshot {
            position: [x, 0.0], scale: 1.0, rotation: Quat::IDENTITY.to_array(),
        };
        let exit = ActorExitSnapshot {
            from_alpha: 0.8, duration: ms(1000), elapsed: ms(125), easing: Easing::EaseOutCubic,
            placement: ActorPlacementSnapshot {
                current: pose(6.25),
                trajectory: Some(ActorPlacementSegment {
                    from: pose(0.0), to: pose(100.0), duration: ms(1000), elapsed: ms(250),
                    animation: Some(AnimationSpec::new(1.0, Easing::EaseInQuad, false)),
                }),
            },
        };
        let bytes = hiraku_script::bhson::to_vec(&exit).unwrap();
        install_exit(app.world_mut(), root, hiraku_script::bhson::from_slice(&bytes).unwrap());
        let wait = AnimationId::new(ScriptRequestId(41)).placement();
        reconnect_placement(app.world_mut(), "actor", pose(100.0).into(), wait);
        app.world_mut().resource_mut::<Time>().advance_by(ms(500));
        app.update();
        assert_eq!(app.world().get::<ActorPlacement>(root).unwrap().snapshot(), exit.placement);
        assert_eq!(app.world().get::<CharacterGroup>(root).unwrap().exit_progress(),
            Some((0.8, ms(125), ms(1000), Easing::EaseOutCubic)));
        resume_exit(app.world_mut(), root);
        app.world_mut().resource_mut::<Time>().advance_by(ms(250));
        app.update();
        let placement = app.world().get::<ActorPlacement>(root).unwrap();
        assert_eq!(placement.current.translation.x, 25.0);
        assert!(!app.world().resource::<crate::scene::AnimationState>().completed.contains(&wait));
        app.world_mut().resource_mut::<Time>().advance_by(ms(500));
        app.update();
        assert!(app.world().resource::<crate::scene::AnimationState>().completed.contains(&wait));

        // Explicit cancellation persists the *sampled* group opacity rather
        // than removing the group record and restoring the actor fully opaque.
        let mut group = app.world_mut().get_mut::<CharacterGroup>(root).unwrap();
        group.cancel_exit();
        let frozen = group.exit_progress().unwrap();
        assert!((frozen.0 - 0.8 * (1.0 - Easing::EaseOutCubic.sample(0.125))).abs() < 1e-6);
        assert_eq!((frozen.1, frozen.2), (Duration::ZERO, Duration::ZERO));
        let saved = ActorExitSnapshot { from_alpha: frozen.0, elapsed: frozen.1, duration: frozen.2,
            easing: frozen.3, placement: app.world().get::<ActorPlacement>(root).unwrap().snapshot() };
        let bytes = hiraku_script::bhson::to_vec(&saved).unwrap();
        install_exit(app.world_mut(), root, hiraku_script::bhson::from_slice(&bytes).unwrap());
        resume_exit(app.world_mut(), root);
        let group = app.world().get::<CharacterGroup>(root).unwrap();
        assert_eq!(group.exit_progress(), Some(frozen));
        assert!(!group.is_hiding());
    }
}
