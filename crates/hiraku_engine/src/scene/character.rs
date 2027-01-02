use crate::scene::{AlphaMaskMaterial, AnimationState, BTreeMap, CharacterCatalog, CharacterEase, CharacterJumpEffect, CharacterPartDefinition, CharacterPartVisual, CharacterRoot, CharacterShakeEffect, CharacterTimelineEffect, FocusedActorPart, HashSet, HideAfterTween, MultiplyMaterial, PendingCharacterShow, PendingCharacterShows, ResolvedCharacterKeyframe, STAGE_Z_SPRITE, SpriteActor, SpriteSnapshot, StageState, VisualTween, WorldCamera, WorldSprite, WorldSpriteMaterial, complete_missing_animation, focus_layer, scene_layer, tween_fraction, warn};
#[cfg(test)]
use crate::scene::{CharacterBlendMode, STAGE_Z_OVERLAY, animate_visual_tweens};
use bevy::prelude::*;
use std::time::Duration;

pub(super) mod checkpoint;
use super::CharacterReveal;

/// Hide logical actors while keeping their part entities available for reuse.
/// Cancel pending image readiness so it cannot resurrect a hidden actor later.
pub(super) fn hide_character_entities(
    commands: &mut Commands,
    stage: &mut StageState,
    pending: &mut PendingCharacterShows,
    animations: &mut AnimationState,
    actor: Option<&str>,
    duration: Duration,
    easing: crate::script::animation::Easing,
) {
    let selected = |name: &str| actor.is_none_or(|actor| actor == name);
    pending.items.retain_mut(|item| {
        if !selected(&item.actor_id) {
            return true;
        }
        if item.reveal == CharacterReveal::RestoreExit && !duration.is_zero() {
            // Its saved parts remain the source of this new fade once ready.
            return true;
        }
        if item.reveal == CharacterReveal::Initial {
            stage.character_active_parts.remove(&item.actor_id);
        }
        complete_missing_animation(animations, item.animation_id.take());
        false
    });
    for (name, &root) in &stage.character_roots {
        if !selected(name) {
            continue;
        }
        let immediate = duration.is_zero() || !stage.character_active_parts.contains_key(name);
        if immediate {
            if stage.character_exiting.contains(name) {
                commands.queue(move |world: &mut World| checkpoint::resume_exit(world, root));
            }
            stage.character_active_parts.remove(name);
            stage.character_positions.remove(name);
            stage.character_rotations.remove(name);
            stage.character_exiting.remove(name);
        } else {
            stage.character_exiting.insert(name.clone());
        }
        super::character_composite::fade_group(
            commands, root, 0.0, if immediate { Duration::ZERO } else { duration }, easing, None,
        );
    }
    stage.pending_character_restore.retain(|part| {
        actor.is_some_and(|name| restored_character_actor_id(&part.id) != Some(name))
    });
}

/// Hide once at the visual endpoint. The root owns the placement wait; the
/// projected child trajectories have no independent placement completions.
pub(super) fn finish_hidden_parts(world: &mut World, root: Entity) {
    let Ok(mut root_entity) = world.get_entity_mut(root) else { return };
    root_entity.remove::<ActorPlacement>();
    let count = root_entity.get::<Children>().map_or(0, |children| children.len());
    for i in 0..count {
        // Only components change here; the cached child list remains stable.
        let child = world.get::<Children>(root).unwrap()[i];
        let mut part = world.entity_mut(child);
        if !part.contains::<super::character_composite::LogicalCharacterPart>() {
            continue;
        }
        let owners = [
            part.take::<CharacterJumpEffect>().and_then(|t| t.animation_id),
            part.take::<CharacterShakeEffect>().and_then(|t| t.animation_id),
            part.take::<CharacterTimelineEffect>().and_then(|t| t.animation_id),
        ];
        part.remove::<(CharacterPlacementTween, PartFade)>()
            .insert(Visibility::Hidden);
        world.resource_mut::<AnimationState>().completed.extend(owners.into_iter().flatten());
    }
}

type PartFade = (VisualTween, HideAfterTween, super::character_composite::ReplacementFadeIn);

pub(crate) fn reconcile_restored_characters(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    characters: Res<CharacterCatalog>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut alpha_mask_materials: ResMut<Assets<AlphaMaskMaterial>>,
    mut multiply_materials: ResMut<Assets<MultiplyMaterial>>,
    mut stage: ResMut<StageState>,
    shared: Res<super::SceneSharedState>,
    mut pending: ResMut<PendingCharacterShows>,
    mut animations: ResMut<AnimationState>,
) {
    if stage.pending_character_restore.is_empty() {
        return;
    }

    let snapshots = std::mem::take(&mut stage.pending_character_restore);
    let mut actors = BTreeMap::<String, Vec<SpriteSnapshot>>::new();
    for snapshot in snapshots {
        let Some(actor_id) = restored_character_actor_id(&snapshot.id) else {
            continue;
        };
        actors
            .entry(actor_id.to_string())
            .or_default()
            .push(snapshot);
    }

    for (actor_id, snapshots) in actors {
        let catalog_name = stage
            .character_catalog_names
            .get(&actor_id)
            .unwrap_or(&actor_id);
        let Some(character) = characters.characters.get(catalog_name) else {
            if shared.0.actor_exits.contains_key(&actor_id) {
                checkpoint::fail_restore(&mut commands, &actor_id, "character catalog entry is missing");
                continue;
            }
            warn!("restored character `{actor_id}` is not present in the character catalog");
            continue;
        };
        if character.kind != crate::character::CharacterKind::Layered2d {
            let scale = snapshots.first().map_or(1.0, |snapshot| snapshot.scale);
            let position = stage
                .character_positions
                .get(&actor_id)
                .copied()
                .unwrap_or_else(|| {
                    snapshots
                        .first()
                        .map_or(Vec2::ZERO, |s| Vec2::new(s.x, s.y))
                });
            let rotation = stage
                .character_rotations
                .get(&actor_id)
                .copied()
                .unwrap_or(0.0);
            let focused = snapshots.iter().any(|snapshot| snapshot.focused);
            let prefix = match character.kind {
                crate::character::CharacterKind::Gltf => "__gltf_poses:",
                crate::character::CharacterKind::Video => "__video_poses:",
                crate::character::CharacterKind::Layered2d => "",
            };
            let expressions = snapshots
                .iter()
                .find_map(|s| {
                    s.path
                        .starts_with(prefix)
                        .then(|| super::actor_dispatch::decode_pose_path(prefix, &s.path))
                })
                .unwrap_or_default();
            let restored_exit = shared.0.actor_exits.get(&actor_id).copied();
            let character_cloned = character.clone();
            let actor_for_exit = actor_id.clone();
            super::actor_dispatch::show_multi_mode_character(
                &mut commands,
                &mut stage,
                character_cloned,
                actor_id,
                expressions,
                position,
                scale,
                rotation,
                focused,
                Some(std::time::Duration::ZERO),
                None,
                None,
                None,
                None,
                false,
                true,
            );
            if let Some(exit) = restored_exit {
                commands.queue(move |world: &mut World| {
                    if let Some(root) = world
                        .resource::<StageState>()
                        .character_roots
                        .get(&actor_for_exit)
                        .copied()
                    {
                        checkpoint::install_exit(world, root, exit);
                    }
                });
            }
            continue;
        }
        let parts = character
            .parts
            .iter()
            .filter(|part| {
                let id = character_part_id(&actor_id, part);
                snapshots.iter().any(|snapshot| snapshot.id == id)
            })
            .cloned()
            .collect::<Vec<_>>();
        if shared.0.actor_exits.contains_key(&actor_id) && parts.len() != snapshots.len() {
            checkpoint::fail_restore(&mut commands, &actor_id, "saved character parts no longer exist");
            continue;
        }
        if parts.is_empty() {
            warn!("restored character `{actor_id}` contains no recognized parts");
            continue;
        }

        let scale = snapshots.first().map_or(1.0, |snapshot| snapshot.scale);
        let position = stage
            .character_positions
            .get(&actor_id)
            .copied()
            .unwrap_or_else(|| {
                let snapshot = &snapshots[0];
                let part = parts
                    .iter()
                    .find(|part| character_part_id(&actor_id, part) == snapshot.id)
                    .expect("a restored snapshot must have a matching character part");
                Vec2::new(
                    snapshot.x - part.offset.x * scale,
                    snapshot.y - part.offset.y * scale,
                )
            });
        let focused = snapshots.iter().any(|snapshot| snapshot.focused);

        let restored_exit = shared.0.actor_exits.get(&actor_id).copied();
        let restored_clip = shared
            .0
            .actor_clip_motions
            .get(&actor_id)
            .and_then(|m| m.active_motion().map(|name| (m.character_name.clone(), name.to_owned())));
        let actor_for_motion = actor_id.clone();
        let root = queue_character_show(
            &mut commands,
            &asset_server,
            &mut meshes,
            &mut alpha_mask_materials,
            &mut multiply_materials,
            &mut stage,
            &mut pending,
            &mut animations,
            actor_id,
            parts,
            position,
            scale,
            focused,
            Some(std::time::Duration::ZERO),
            None,
            None,
            None,
            None,
            false,
        );
        if let Some((char_name, motion_name)) = restored_clip {
            commands.queue(move |world: &mut World| {
                super::actor_dispatch::apply_clip_motion_world(
                    world,
                    actor_for_motion,
                    char_name,
                    0,
                    Some(motion_name),
                    crate::script::actor_motion::ActorClipMotionKind::Loop,
                    Some(Duration::ZERO),
                    crate::script::animation::Easing::Linear,
                    None,
                    false,
                );
            });
        }
        if let Some(exit) = restored_exit {
            commands.queue(move |world: &mut World| checkpoint::install_exit(world, root, exit));
        }
    }
}

pub(super) fn restored_character_actor_id(id: &str) -> Option<&str> {
    id.strip_prefix("character::")?
        .split_once("::")
        .map(|(actor, _)| actor)
}

/// A group fade-out may be interrupted by show. Its completion callback is then
/// replaced, so obsolete children must be retired before reversing group alpha.
fn reconcile_group_reveal(world: &mut World, root: Entity, desired: &HashSet<Entity>) {
    use super::character_composite::LogicalCharacterPart;
    let children = world
        .get::<Children>(root)
        .map(|children| children.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    for child in children {
        if world.get::<LogicalCharacterPart>(child).is_none() {
            continue;
        }
        if let Ok(mut part) = world.get_entity_mut(child) {
            part.remove::<PartFade>();
            if !desired.contains(&child) {
                part.insert(Visibility::Hidden);
            }
        }
    }
}

/// Placement interpolation is independent from per-part opacity transitions.
#[derive(Component, Clone)]
pub(crate) struct CharacterPlacementTween {
    animation: Option<crate::script::animation::AnimationSpec>,
    animation_ids: Vec<crate::script::story::AnimationId>,
    from: Transform,
    to: Transform,
    timer: Timer,
}

/// Authoritative placement survives replacement of every expression part.
#[derive(Component, Clone)]
#[component(on_discard = finish_discarded_placement)]
pub(crate) struct ActorPlacement {
    pub(crate) current: Transform,
    trajectory: Option<CharacterPlacementTween>,
}

fn finish_discarded_placement(
    mut world: bevy::ecs::world::DeferredWorld,
    context: bevy::ecs::lifecycle::HookContext,
) {
    if let Some(tween) = world.get_mut::<ActorPlacement>(context.entity)
        .and_then(|mut placement| placement.trajectory.take())
    {
        world.resource_mut::<AnimationState>().completed.extend(tween.animation_ids);
    }
}

impl ActorPlacement {
    #[cfg(test)]
    pub(super) fn is_animating(&self) -> bool {
        self.trajectory.is_some()
    }
}

// Derive one actor-space trajectory, then project it onto every part, including
// newly appearing and outgoing expression layers. Part identity must not decide
// whether placement animates or teleports.
#[cfg(test)]
fn update_actor_placement(
    world: &mut World,
    root: Entity,
    reference: Option<Entity>,
    position: Vec2,
    scale: f32,
) {
    let rotation = world
        .get::<ActorPlacement>(root)
        .map(|p| {
            p.trajectory
                .as_ref()
                .map_or(p.current.rotation, |t| t.to.rotation)
        })
        .unwrap_or(Quat::IDENTITY);
    update_actor_placement_with_animation(
        world, root, reference, position, scale, rotation, None, None,
    );
}

pub(super) fn update_actor_placement_with_animation(
    world: &mut World,
    root: Entity,
    reference: Option<Entity>,
    position: Vec2,
    scale: f32,
    rotation: Quat,
    animation: Option<crate::script::animation::AnimationSpec>,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    use super::character_composite::LogicalCharacterPart;
    let anchor = |transform: Transform, offset: Vec2| Transform {
        translation: (transform.translation.truncate() - offset * transform.scale.x).extend(0.0),
        scale: transform.scale,
        ..default()
    };
    let target = Transform::from_translation(position.extend(0.0))
        .with_scale(Vec3::splat(scale))
        .with_rotation(rotation);
    // Transfer ownership before reinserting the placement. A repeated target
    // keeps the original trajectory and all its waiters until the endpoint.
    let source = world
        .get_mut::<ActorPlacement>(root)
        .map(|mut placement| (placement.current, placement.trajectory.take()))
        .or_else(|| {
            reference.and_then(|entity| {
                let offset = world.get::<LogicalCharacterPart>(entity)?.0.offset;
                let current = anchor(*world.get::<Transform>(entity)?, offset);
                let tween = world.get::<CharacterPlacementTween>(entity).map(|tween| {
                    CharacterPlacementTween {
                        animation: tween.animation,
                        animation_ids: tween.animation_ids.clone(),
                        from: anchor(tween.from, offset),
                        to: anchor(tween.to, offset),
                        timer: tween.timer.clone(),
                    }
                });
                Some((current, tween))
            })
        });
    let (current, mut previous) = source.unwrap_or((target, None));
    let at_target = |value: Transform| {
        value.translation.abs_diff_eq(target.translation, 0.0001)
            && value.scale.abs_diff_eq(target.scale, 0.0001)
            && value.rotation.abs_diff_eq(target.rotation, 0.0001)
    };
    let trajectory = if previous.as_ref().is_some_and(|tween| at_target(tween.to)) {
        let mut tween = previous.take().expect("matching trajectory exists");
        if let Some(id) = animation_id {
            tween.animation_ids.push(id);
        }
        Some(tween)
    } else {
        if let Some(old) = previous {
            for id in old.animation_ids {
                complete_missing_animation(&mut world.resource_mut::<AnimationState>(), Some(id));
            }
        }
        let duration = animation
            .map(|a| Duration::from_secs_f32(a.duration()))
            .unwrap_or(Duration::from_millis(300));
        if !at_target(current) && !duration.is_zero() {
            Some(CharacterPlacementTween {
                animation,
                animation_ids: animation_id.into_iter().collect(),
                from: current,
                to: target,
                timer: Timer::new(duration, TimerMode::Once),
            })
        } else {
            complete_missing_animation(&mut world.resource_mut::<AnimationState>(), animation_id);
            None
        }
    };
    let effective_current = if trajectory.is_some() { current } else { target };
    install_placement(world, root, effective_current, trajectory, target);
}

fn install_placement(
    world: &mut World, root: Entity, current: Transform,
    trajectory: Option<CharacterPlacementTween>, target: Transform,
) {
    use super::character_composite::LogicalCharacterPart;
    let count = world.get::<Children>(root).map_or(0, |children| children.len());
    for i in 0..count {
        let child = world.get::<Children>(root).unwrap()[i];
        let Some(part) = world.get::<LogicalCharacterPart>(child) else {
            continue;
        };
        let offset = part.0.offset;
        let depth = character_depth(part.0.layer);
        let project = |actor: Transform| Transform {
            translation: (actor.translation.truncate() + offset * actor.scale.x).extend(depth),
            scale: actor.scale,
            ..default()
        };
        let Ok(mut entity) = world.get_entity_mut(child) else {
            continue;
        };
        if let Some(tween) = &trajectory {
            entity.insert((
                project(current),
                CharacterPlacementTween {
                    animation: tween.animation,
                    animation_ids: Vec::new(),
                    from: project(tween.from),
                    to: project(tween.to),
                    timer: tween.timer.clone(),
                },
            ));
        } else {
            entity.remove::<CharacterPlacementTween>();
            entity.insert(project(target));
        }
    }
    world.entity_mut(root).insert(ActorPlacement { current, trajectory });
}

pub(crate) fn animate_character_motion_effects(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    mut animations: ResMut<AnimationState>,
    mut stage: ResMut<StageState>,
    mut placements: Query<&mut ActorPlacement>,
    mut movers: Query<
        (
            Entity,
            &'static mut Transform,
            Option<&'static mut CharacterJumpEffect>,
            Option<&'static mut CharacterShakeEffect>,
            Option<&'static mut CharacterTimelineEffect>,
            Option<&'static mut CharacterPlacementTween>,
        ),
        (
            Without<WorldCamera>,
            Or<(
                With<CharacterJumpEffect>,
                With<CharacterShakeEffect>,
                With<CharacterTimelineEffect>,
                With<CharacterPlacementTween>,
            )>,
        ),
    >,
) {
    if !movers.is_empty() {
        redraw.request();
    }
    for mut placement in &mut placements {
        if let Some(tween) = placement.trajectory.as_mut() {
            redraw.request();
            tween.timer.tick(time.transition_delta());
            let t = tween
                .animation
                .map(|a| a.sample(tween.timer.fraction()))
                .unwrap_or_else(|| 1.0 - (1.0 - tween.timer.fraction()).powi(3));
            let current = Transform {
                translation: tween.from.translation.lerp(tween.to.translation, t),
                scale: tween.from.scale.lerp(tween.to.scale, t),
                rotation: tween.from.rotation.slerp(tween.to.rotation, t),
                ..default()
            };
            let finished = tween.timer.is_finished();
            placement.current = current;
            if finished {
                let completed = placement
                    .trajectory
                    .take()
                    .expect("finished trajectory remains attached");
                for id in completed.animation_ids {
                    complete_missing_animation(&mut animations, Some(id));
                }
            }
        }
    }
    for (entity, mut transform, mut jump, mut shake, timeline, placement) in &mut movers {
        let mut placement_origin = None;
        if let Some(mut placement) = placement {
            placement.timer.tick(time.transition_delta());
            let t = placement
                .animation
                .map(|a| a.sample(placement.timer.fraction()))
                .unwrap_or_else(|| 1.0 - (1.0 - placement.timer.fraction()).powi(3));
            let origin = placement.from.translation.lerp(placement.to.translation, t);
            transform.scale = placement.from.scale.lerp(placement.to.scale, t);
            transform.rotation = placement.from.rotation.slerp(placement.to.rotation, t);
            placement_origin = Some(origin);
            if let Some(effect) = jump.as_mut() {
                effect.origin = origin;
            }
            if let Some(effect) = shake.as_mut() {
                effect.origin = origin;
            }
            if placement.timer.is_finished() {
                commands
                    .entity(entity)
                    .try_remove::<CharacterPlacementTween>();
            }
        }
        let base_origin = timeline
            .as_ref()
            .map(|effect| effect.origin)
            .or_else(|| jump.as_ref().map(|effect| effect.origin))
            .or_else(|| shake.as_ref().map(|effect| effect.origin))
            .or(placement_origin)
            .unwrap_or(transform.translation);

        let mut translation = base_origin;

        if let Some(mut effect) = timeline {
            effect.elapsed = (effect.elapsed + time.transition_delta().as_secs_f32()).min(effect.duration);
            let actor_position =
                character_timeline_position(effect.actor_origin, &effect.keyframes, effect.elapsed);
            translation += (actor_position - effect.actor_origin).extend(0.0);
            stage
                .character_positions
                .insert(effect.actor_id.clone(), actor_position);

            if effect.elapsed >= effect.duration {
                complete_missing_animation(&mut animations, effect.animation_id.take());
                commands
                    .entity(entity)
                    .try_remove::<CharacterTimelineEffect>();
            }
        }

        if let Some(mut effect) = jump {
            effect.timer.tick(time.transition_delta());
            let progress = tween_fraction(&effect.timer);
            translation.y += (std::f32::consts::PI * progress).sin().max(0.0) * effect.height;
            if effect.timer.is_finished() {
                complete_missing_animation(&mut animations, effect.animation_id.take());
                commands.entity(entity).try_remove::<CharacterJumpEffect>();
            }
        }

        if let Some(mut effect) = shake {
            effect.timer.tick(time.transition_delta());
            let decay = 1.0 - tween_fraction(&effect.timer);
            let elapsed = effect.timer.elapsed_secs();
            translation += Vec3::new(
                (elapsed * 52.0).sin() * effect.amplitude * decay,
                (elapsed * 39.0).cos() * effect.amplitude * 0.35 * decay,
                0.0,
            );
            if effect.timer.is_finished() {
                complete_missing_animation(&mut animations, effect.animation_id.take());
                commands.entity(entity).try_remove::<CharacterShakeEffect>();
            }
        }

        transform.translation = translation;
    }
}

pub(crate) fn poll_pending_character_shows(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut alpha_mask_materials: ResMut<Assets<AlphaMaskMaterial>>,
    mut multiply_materials: ResMut<Assets<MultiplyMaterial>>,
    mut stage: ResMut<StageState>,
    mut animations: ResMut<AnimationState>,
    mut pending: ResMut<PendingCharacterShows>,
    loading_exits: Query<(), With<checkpoint::LoadingExit>>,
    part_definitions: Query<&super::character_composite::LogicalCharacterPart>,
    mut visual_queries: ParamSet<(
        Query<
            (
                Option<&WorldSprite>,
                Option<&Mesh3d>,
                Option<&MeshMaterial3d<WorldSpriteMaterial>>,
                Has<super::character_composite::LogicalCharacterPart>,
            ),
            (With<CharacterPartVisual>, With<Visibility>),
        >,
        Query<(
            &CharacterPartVisual,
            Option<&mut WorldSprite>,
            Option<&MeshMaterial3d<AlphaMaskMaterial>>,
            Option<&MeshMaterial3d<MultiplyMaterial>>,
            &mut Visibility,
        )>,
    )>,
) {
    let mut completed = Vec::new();
    {
        let visual_entities = visual_queries.p0();
        pending.items.retain_mut(|item| {
            let has_failed = item.handles.iter().any(|handle| {
                matches!(
                    asset_server.load_state(handle.id()),
                    bevy::asset::LoadState::Failed(_)
                )
            });
            if has_failed {
                if stage.character_roots.get(&item.actor_id).is_some_and(|root| loading_exits.contains(*root)) {
                    checkpoint::fail_restore(&mut commands, &item.actor_id, "could not load the saved character parts");
                }
                warn!(
                    "failed to load one or more parts for character `{}`",
                    item.actor_id
                );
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
                return false;
            }

            if !item
                .handles
                .iter()
                .all(|handle| asset_server.is_loaded_with_dependencies(handle.id()))
            {
                return true;
            }

            if !item.entities.iter().all(|entity| {
                visual_entities
                    .get(*entity)
                    .is_ok_and(|(sprite, mesh, material, logical)| {
                        logical || sprite.is_none() || (mesh.is_some() && material.is_some())
                    })
            }) {
                return true;
            }

            completed.push((
                item.actor_id.clone(),
                item.reveal,
                item.entities.clone(),
                std::mem::take(&mut item.outgoing),
                item.fade,
                item.animation_id.take(),
            ));
            false
        });
    }

    let mut visuals = visual_queries.p1();
    for (actor_id, reveal, entities, outgoing, fade, animation_id) in completed {
        let effective_fade = fade.filter(|duration| !duration.is_zero());
        let whole_actor = reveal != CharacterReveal::Parts;
        if reveal == CharacterReveal::Initial {
            // Another batch for this actor can still be loading, but the
            // first visible layers now give a subsequent hide a source.
            for remaining in &mut pending.items {
                if remaining.actor_id == actor_id && remaining.reveal == CharacterReveal::Initial {
                    remaining.reveal = CharacterReveal::ReverseExit;
                }
            }
        }
        let replacement_slots = entities
            .iter()
            .filter_map(|entity| part_definitions.get(*entity).ok()?.0.slot)
            .collect::<HashSet<_>>();
        let mut pending_animation = animation_id;
        if whole_actor {
            if let Some(root) = stage.character_roots.get(&actor_id).copied() {
                let desired = stage
                    .character_active_parts
                    .get(&actor_id)
                    .into_iter()
                    .flatten()
                    .filter_map(|id| stage.sprites.get(id).copied())
                    .collect();
                commands
                    .queue(move |world: &mut World| reconcile_group_reveal(world, root, &desired));
                if loading_exits.contains(root) {
                    // Resume both clocks on the frame the restored parts become visible.
                    commands.queue(move |world: &mut World| checkpoint::resume_exit(world, root));
                    complete_missing_animation(&mut animations, pending_animation.take());
                } else {
                    super::character_composite::fade_group(
                        &mut commands, root, 1.0, fade.unwrap_or(Duration::ZERO),
                        crate::script::animation::Easing::Linear, pending_animation.take(),
                    );
                }
            }
        }
        for (index, entity) in entities.into_iter().enumerate() {
            if let Ok((visual, sprite, alpha_mask, multiply, mut visibility)) =
                visuals.get_mut(entity)
            {
                *visibility = Visibility::Visible;
                if !whole_actor {
                    commands.entity(entity).try_remove::<PartFade>();
                }
                if whole_actor {
                    set_character_part_alpha(
                        visual,
                        sprite,
                        alpha_mask,
                        multiply,
                        &mut alpha_mask_materials,
                        &mut multiply_materials,
                        1.0,
                    );
                } else if let Some(fade) = effective_fade {
                    set_character_part_alpha(
                        visual,
                        sprite,
                        alpha_mask,
                        multiply,
                        &mut alpha_mask_materials,
                        &mut multiply_materials,
                        0.0,
                    );
                    commands.entity(entity).try_insert(VisualTween {
                        from_alpha: Some(0.0),
                        to_alpha: Some(1.0),
                        from_translation: None,
                        to_translation: None,
                        from_scale: None,
                        to_scale: None,
                        timer: Timer::new(fade, TimerMode::Once),
                        animation_id: (index == 0).then(|| pending_animation.take()).flatten(),
                        despawn_on_finish: false,
                    });
                    if part_definitions
                        .get(entity)
                        .ok()
                        .and_then(|part| part.0.slot)
                        .is_some_and(|slot| {
                            outgoing.iter().any(|(_, old)| {
                                part_definitions
                                    .get(*old)
                                    .is_ok_and(|part| part.0.slot == Some(slot))
                            })
                        })
                    {
                        commands
                            .entity(entity)
                            .try_insert(super::character_composite::ReplacementFadeIn);
                    }
                } else {
                    set_character_part_alpha(
                        visual,
                        sprite,
                        alpha_mask,
                        multiply,
                        &mut alpha_mask_materials,
                        &mut multiply_materials,
                        1.0,
                    );
                }
            }
        }

        for (id, entity) in outgoing {
            // A later commit may have selected this part again while loading.
            if stage
                .character_active_parts
                .get(&actor_id)
                .is_some_and(|ids| ids.contains(&id))
            {
                continue;
            }
            if let Some(fade) = effective_fade {
                commands.entity(entity).try_remove::<super::character_composite::ReplacementFadeIn>();
                let replaced = part_definitions
                    .get(entity)
                    .ok()
                    .and_then(|part| part.0.slot)
                    .is_some_and(|slot| replacement_slots.contains(&slot));
                if replaced
                    && let Ok((visual, sprite, alpha_mask, multiply, mut visibility)) =
                        visuals.get_mut(entity)
                {
                    *visibility = Visibility::Visible;
                    set_character_part_alpha(
                        visual,
                        sprite,
                        alpha_mask,
                        multiply,
                        &mut alpha_mask_materials,
                        &mut multiply_materials,
                        1.0,
                    );
                }
                commands.entity(entity).try_insert((
                    HideAfterTween,
                    VisualTween {
                        // Keep intrinsic opacity: the compositor mixes the
                        // pair once, using the incoming part's progress.
                        from_alpha: (!replaced).then_some(1.0),
                        to_alpha: (!replaced).then_some(0.0),
                        from_translation: None,
                        to_translation: None,
                        from_scale: None,
                        to_scale: None,
                        timer: Timer::new(fade, TimerMode::Once),
                        animation_id: None,
                        despawn_on_finish: false,
                    },
                ));
            } else {
                commands
                    .entity(entity)
                    .try_insert(Visibility::Hidden)
                    .try_remove::<PartFade>();
            }
        }

        // A missing root or part may have left the request without a tween.
        complete_missing_animation(&mut animations, pending_animation);
    }
}

fn set_character_part_alpha(
    visual: &CharacterPartVisual,
    sprite: Option<Mut<WorldSprite>>,
    alpha_mask: Option<&MeshMaterial3d<AlphaMaskMaterial>>,
    multiply: Option<&MeshMaterial3d<MultiplyMaterial>>,
    alpha_mask_materials: &mut Assets<AlphaMaskMaterial>,
    multiply_materials: &mut Assets<MultiplyMaterial>,
    alpha: f32,
) {
    if let Some(mut sprite) = sprite {
        sprite.color.set_alpha(visual.base_alpha * alpha);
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

/// Register the root synchronously so a hide in the same command batch
/// can target it before deferred part or media setup runs.
pub(super) fn character_root(commands: &mut Commands, stage: &mut StageState, actor: &str) -> Entity {
    if let Some(&root) = stage.character_roots.get(actor) {
        return root;
    }
    let root = commands.spawn((
        CharacterRoot { actor_id: actor.to_owned() },
        super::character_composite::CharacterGroup::default(),
        Transform::default(),
        Visibility::Inherited,
    )).id();
    stage.character_roots.insert(actor.to_owned(), root);
    root
}

pub(super) fn queue_character_show(
    commands: &mut Commands,
    asset_server: &AssetServer,
    _meshes: &mut Assets<Mesh>,
    _alpha_mask_materials: &mut Assets<AlphaMaskMaterial>,
    _multiply_materials: &mut Assets<MultiplyMaterial>,
    stage: &mut StageState,
    pending: &mut PendingCharacterShows,
    animations: &mut AnimationState,
    actor_id: String,
    parts: Vec<CharacterPartDefinition>,
    position: Vec2,
    scale: f32,
    focused: bool,
    fade: Option<std::time::Duration>,
    animation_id: Option<crate::script::story::AnimationId>,
    placement_animation: Option<crate::script::animation::AnimationSpec>,
    placement_animation_id: Option<crate::script::story::AnimationId>,
    dissolve: Option<(String, f32, Vec2)>,
    reveal_from_exit: bool,
) -> Entity {
    const DEFAULT_CHARACTER_FADE: std::time::Duration = std::time::Duration::from_millis(120);

    // Re-entry resets placement below, but opacity still transitions normally.
    let fade = fade.or(Some(DEFAULT_CHARACTER_FADE));
    let root = character_root(commands, stage, &actor_id);
    let dissolve = dissolve.map(
        |(path, softness, canvas_size)| hiraku_sprite3d::SpriteDissolve {
            image: asset_server
                .load_builder()
                .with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
                    settings.is_srgb = false;
                    settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
                })
                .load(path),
            softness,
            canvas_size,
            progress: 0.0,
        },
    );
    commands.queue(move |world: &mut World| {
        if reveal_from_exit {
            checkpoint::resume_exit(world, root);
        }
        if let Some(mut group) = world.get_mut::<super::character_composite::CharacterGroup>(root) {
            if reveal_from_exit {
                group.cancel_exit();
            }
            group.dissolve = dissolve;
        }
    });
    let desired_ids = parts
        .iter()
        .map(|part| character_part_id(&actor_id, part))
        .collect::<HashSet<_>>();
    let active_ids = stage
        .character_active_parts
        .get(&actor_id)
        .cloned()
        .unwrap_or_default();
    if active_ids.is_empty() {
        stage.character_order.retain(|name| name != &actor_id);
        stage.character_order.push(actor_id.clone());
        let count = stage.character_order.len().max(1) as f32;
        for (index, id) in stage.character_order.iter().enumerate() {
            if let Some(entity) = stage.character_roots.get(id).copied() {
                let depth = index as f32 / count;
                commands.queue(move |world: &mut World| {
                    if let Some(mut transform) = world.get_mut::<Transform>(entity) {
                        transform.translation.z = depth;
                    }
                });
            }
        }
        // A re-entry has no visible source pose to interpolate from.
        commands.entity(root).try_remove::<ActorPlacement>();
        let retained = stage
            .sprites
            .iter()
            .filter(|(id, _)| id.starts_with(&format!("character::{actor_id}::")))
            .map(|(_, entity)| *entity)
            .collect::<Vec<_>>();
        for entity in retained {
            commands.entity(entity).try_remove::<CharacterPlacementTween>();
        }
    }
    // A newer statement may replace the initial show before its atlas loads.
    // Preserve the group fade-in even if that pending show loses every part.
    let reveal = if reveal_from_exit {
        CharacterReveal::ReverseExit
    } else if active_ids.is_empty() {
        if stage.character_exiting.contains(&actor_id) {
            CharacterReveal::RestoreExit
        } else {
            CharacterReveal::Initial
        }
    } else {
        pending.items.iter()
            .find(|item| item.actor_id == actor_id && item.reveal != CharacterReveal::Parts)
            .map_or(CharacterReveal::Parts, |item| item.reveal)
    };
    let reference = active_ids
        .iter()
        .filter_map(|id| stage.sprites.get(id).map(|entity| (id, *entity)))
        .min_by_key(|(id, _)| *id)
        .map(|(_, entity)| entity);

    // A previous statement can still be waiting for its images. Retain only
    // parts that are also present in the newly committed actor state.
    let mut superseded_outgoing = Vec::new();
    pending.items.retain_mut(|item| {
        if item.actor_id != actor_id {
            return true;
        }
        for index in (0..item.entity_ids.len()).rev() {
            if desired_ids.contains(&item.entity_ids[index]) {
                continue;
            }
            let id = item.entity_ids.remove(index);
            let entity = item.entities.remove(index);
            item.handles.remove(index);
            let newly_spawned = item.newly_spawned.remove(index);
            if newly_spawned {
                if stage.sprites.get(&id) == Some(&entity) {
                    stage.sprites.remove(&id);
                }
                commands.entity(entity).try_despawn();
            } else {
                commands.entity(entity).try_insert(Visibility::Hidden);
            }
        }
        if item.entities.is_empty() {
            superseded_outgoing.append(&mut item.outgoing);
            complete_missing_animation(animations, item.animation_id.take());
            false
        } else {
            if fade.is_some_and(|d| d.is_zero()) {
                item.fade = Some(Duration::ZERO);
            }
            true
        }
    });

    // A whole-actor reveal retires obsolete parts atomically on readiness.
    // A second part fade here would resurrect a replaced slot and steal the
    // completion that belongs to the new group fade.
    let existing_ids = if reveal == CharacterReveal::Parts {
        active_ids.iter().cloned()
            .chain(superseded_outgoing.into_iter().map(|(id, _)| id))
            .collect::<HashSet<_>>()
    } else {
        HashSet::new()
    };
    let has_new_parts = !existing_ids.is_empty() && !desired_ids.is_subset(&active_ids);
    let mut pending_animation = animation_id;
    let mut outgoing = Vec::new();

    // Slots absent from the committed state fade out. Stable part IDs remain
    // alive, retaining texture/visibility/tween state across expression changes.
    for id in existing_ids {
        if desired_ids.contains(&id) {
            continue;
        }
        let Some(entity) = stage.sprites.get(&id).copied() else {
            continue;
        };
        if has_new_parts {
            outgoing.push((id, entity));
            continue;
        }
        let outgoing_fade = fade.expect("character fade is always set");
        if outgoing_fade.is_zero() {
            commands
                .entity(entity)
                .try_remove::<PartFade>()
                .try_insert(Visibility::Hidden);
            complete_missing_animation(animations, pending_animation.take());
        } else {
            let mut part = commands.entity(entity);
            part.try_remove::<super::character_composite::ReplacementFadeIn>();
            part.try_insert((
                HideAfterTween,
                VisualTween {
                    from_alpha: Some(1.0),
                    to_alpha: Some(0.0),
                    from_translation: None,
                    to_translation: None,
                    from_scale: None,
                    to_scale: None,
                    timer: Timer::new(outgoing_fade, TimerMode::Once),
                    animation_id: pending_animation.take(),
                    despawn_on_finish: false,
                },
            ));
        }
    }

    let mut entities = Vec::new();
    let mut entity_ids = Vec::new();
    let mut handles = Vec::new();
    let mut newly_spawned = Vec::new();

    for part in &parts {
        let sprite_id = character_part_id(&actor_id, part);
        if let Some(entity) = stage.sprites.get(&sprite_id).copied() {
            commands.entity(root).add_child(entity);
            let mut entity_commands = commands.entity(entity);
            if focused {
                entity_commands.try_insert((FocusedActorPart, focus_layer()));
            } else {
                entity_commands.try_remove::<FocusedActorPart>();
                entity_commands.try_insert(scene_layer());
            }
            if !reveal_from_exit && active_ids.contains(&sprite_id) {
                continue;
            }
            // Stop the old fade-out while the cached part waits for readiness.
            entity_commands.try_remove::<PartFade>();
            entities.push(entity);
            entity_ids.push(sprite_id);
            handles.push(load_part_source(asset_server, part));
            newly_spawned.push(false);
            continue;
        }
        let transform = Transform {
            translation: Vec3::new(
                position.x + part.offset.x * scale,
                position.y + part.offset.y * scale,
                character_depth(part.layer),
            ),
            scale: Vec3::splat(scale),
            ..default()
        };
        let color = crate::render::character_part::rgba8_color(part.color);
        let base_alpha = color.alpha();
        let visual = CharacterPartVisual {
            base_alpha,
            rect: part.rect,
        };

        let handle = load_part_source(asset_server, part);
        let cpu = part.pack_source.then(|| {
            handle
                .clone()
                .typed::<super::character_composite::source::AtlasSource>()
        });
        let mut sprite = if part.pack_source {
            WorldSprite::from_color(Color::WHITE, Vec2::ZERO)
                .with_rect(part.rect.map(source_rect_from_corners))
        } else {
            character_part_sprite(handle.clone().typed::<Image>(), part)
        };
        sprite.color = color;
        let entity = commands
            .spawn((
                SpriteActor {
                    id: sprite_id.clone(),
                    path: part.path.clone(),
                },
                sprite,
                visual,
                super::character_composite::LogicalCharacterPart(part.clone(), cpu),
                Visibility::Hidden,
                transform,
            ))
            .id();

        stage.sprites.insert(sprite_id.clone(), entity);
        commands.entity(root).add_child(entity);
        if focused {
            commands
                .entity(entity)
                .try_insert((FocusedActorPart, focus_layer()));
        } else {
            commands.entity(entity).try_insert(scene_layer());
        }
        entities.push(entity);
        entity_ids.push(sprite_id);
        handles.push(handle);
        newly_spawned.push(true);
    }

    let rotation = Quat::from_rotation_z(
        stage
            .character_rotations
            .get(&actor_id)
            .copied()
            .unwrap_or(0.0)
            .to_radians(),
    );
    commands.queue(move |world: &mut World| {
        update_actor_placement_with_animation(
            world,
            root,
            reference,
            position,
            scale,
            rotation,
            placement_animation,
            placement_animation_id,
        )
    });
    if entities.is_empty() {
        stage.character_active_parts.insert(actor_id, desired_ids);
        complete_missing_animation(animations, pending_animation);
        return root;
    }

    stage
        .character_active_parts
        .insert(actor_id.clone(), desired_ids);
    pending.items.push(PendingCharacterShow {
        reveal,
        actor_id,
        entity_ids,
        entities,
        handles,
        newly_spawned,
        outgoing,
        fade,
        animation_id: pending_animation,
    });
    root
}


fn character_timeline_position(
    actor_origin: Vec2,
    keyframes: &[ResolvedCharacterKeyframe],
    elapsed: f32,
) -> Vec2 {
    let Some(first) = keyframes.first() else {
        return actor_origin;
    };

    if elapsed <= first.time {
        return interpolate_character_position(actor_origin, 0.0, first.clone(), elapsed);
    }

    let mut previous = ResolvedCharacterKeyframe {
        time: 0.0,
        position: actor_origin,
        ease: CharacterEase::Linear,
    };
    for keyframe in keyframes {
        if elapsed <= keyframe.time {
            return interpolate_character_position(
                previous.position,
                previous.time,
                keyframe.clone(),
                elapsed,
            );
        }
        previous = keyframe.clone();
    }

    keyframes
        .last()
        .map(|frame| frame.position)
        .unwrap_or(actor_origin)
}

fn interpolate_character_position(
    start: Vec2,
    start_time: f32,
    end: ResolvedCharacterKeyframe,
    elapsed: f32,
) -> Vec2 {
    let duration = (end.time - start_time).max(f32::EPSILON);
    let fraction = ((elapsed - start_time) / duration).clamp(0.0, 1.0);
    let fraction = apply_character_ease(end.ease, fraction);
    start.lerp(end.position, fraction)
}

pub(crate) fn apply_character_ease(ease: CharacterEase, t: f32) -> f32 {
    ease.sample(t)
}

pub(super) fn character_part_prefix(actor_id: &str) -> String {
    format!("character::{actor_id}::")
}

pub(crate) fn character_part_id(actor_id: &str, part: &CharacterPartDefinition) -> String {
    match part.slot {
        Some(slot) => format!(
            "{}slot-{slot:03}-{}",
            character_part_prefix(actor_id),
            part.id
        ),
        None => format!("{}{}", character_part_prefix(actor_id), part.id),
    }
}

// Descriptor layers are local sorting units, not world-space distances.
// Keep ordinary part orders within the character band below the scene curtain.
fn character_depth(layer: f32) -> f32 {
    STAGE_Z_SPRITE + layer * 0.001
}

fn load_part_source(server: &AssetServer, part: &CharacterPartDefinition) -> UntypedHandle {
    if part.pack_source {
        server
            .load::<super::character_composite::source::AtlasSource>(part.path.clone())
            .untyped()
    } else {
        crate::texture::load_static_image(server, part.path.clone()).untyped()
    }
}

fn character_part_sprite(image: Handle<Image>, part: &CharacterPartDefinition) -> WorldSprite {
    WorldSprite::from_image(image).with_rect(part.rect.map(source_rect_from_corners))
}

pub(super) fn source_rect_from_corners(rect: [f32; 4]) -> [f32; 4] {
    [rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]]
}

pub(super) fn source_rect_to_corners(rect: [f32; 4]) -> [f32; 4] {
    [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_an_actor_keeps_cached_children_but_cancels_pending_reveal() {
        let mut app = App::new();
        app.init_resource::<StageState>()
            .init_resource::<PendingCharacterShows>()
            .init_resource::<AnimationState>();
        let alice_root = app.world_mut().spawn(super::super::character_composite::CharacterGroup::default()).id();
        let alice = spawn_placement_part(app.world_mut(), alice_root, "alice/body", Vec2::ZERO, 0.0);
        app.world_mut().entity_mut(alice).insert(Visibility::Hidden);
        let bob = app.world_mut().spawn(Visibility::Visible).id();
        let bob_root = app.world_mut().spawn_empty().id();
        {
            let mut stage = app.world_mut().resource_mut::<StageState>();
            stage
                .character_roots
                .extend([("alice".into(), alice_root), ("bob".into(), bob_root)]);
            stage.character_active_parts.insert("alice".into(), HashSet::from(["character::alice::body".into()]));
            stage.sprites.extend([
                ("character::alice::body".into(), alice),
                ("character::bob::body".into(), bob),
            ]);
        }
        app.world_mut()
            .resource_mut::<PendingCharacterShows>()
            .items
            .push(PendingCharacterShow {
                reveal: CharacterReveal::Initial,
                actor_id: "alice".into(),
                entity_ids: vec!["character::alice::body".into()],
                entities: vec![alice],
                handles: vec![],
                newly_spawned: vec![false],
                outgoing: vec![],
                fade: None,
                animation_id: Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1))),
            });
        app.add_systems(
            Update,
            |mut commands: Commands,
             mut stage: ResMut<StageState>,
             mut pending: ResMut<PendingCharacterShows>,
             mut animations: ResMut<AnimationState>| {
                hide_character_entities(
                    &mut commands,
                    &mut stage,
                    &mut pending,
                    &mut animations,
                    Some("alice"),
                    Duration::from_secs(1),
                    crate::script::animation::Easing::Linear,
                );
            },
        );
        app.update();
        assert!(!app.world().resource::<StageState>().character_exiting.contains("alice"));
        assert!(!app.world().resource::<StageState>().character_active_parts.contains_key("alice"));
        assert_eq!(
            app.world().get::<Visibility>(alice),
            Some(&Visibility::Hidden)
        );
        assert_eq!(
            app.world().get::<Visibility>(bob),
            Some(&Visibility::Visible)
        );
        assert!(
            app.world()
                .resource::<PendingCharacterShows>()
                .items
                .is_empty()
        );
        assert!(
            app.world()
                .resource::<AnimationState>()
                .completed
                .contains(&crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(1)))
        );
        assert!(character_depth(131.0) < STAGE_Z_OVERLAY);
    }

    #[test]
    fn explicit_placement_animation_interpolates_position_and_scale_together() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<AnimationState>()
            .init_resource::<StageState>()
            .add_systems(Update, animate_character_motion_effects);
        let root = app.world_mut().spawn_empty().id();
        let part = spawn_placement_part(app.world_mut(), root, "alice/body", Vec2::ZERO, 0.0);
        update_actor_placement_with_animation(
            app.world_mut(),
            root,
            Some(part),
            Vec2::new(100.0, 200.0),
            2.0,
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Some(crate::script::animation::AnimationSpec::Linear(1.2, false)),
            None,
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(600));
        app.update();
        let pose = app.world().get::<ActorPlacement>(root).expect("placement");
        assert!(
            pose.current
                .rotation
                .abs_diff_eq(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4), 0.001)
        );
        assert!((pose.current.translation.x - 50.0).abs() < 0.001);
        assert!((pose.current.translation.y - 100.0).abs() < 0.001);
        assert!((pose.current.scale.x - 1.5).abs() < 0.001);
        assert!(pose.is_animating());
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(601));
        app.update();
        assert!(
            !app.world()
                .get::<ActorPlacement>(root)
                .expect("placement")
                .is_animating()
        );
    }

    #[test]
    fn placement_reentry_releases_all_shared_waiters_only_on_removal() {
        use crate::script::story::{AnimationId, ScriptRequestId};
        let mut world = World::new();
        world.init_resource::<AnimationState>();
        let root = world.spawn_empty().id();
        update_actor_placement(&mut world, root, None, Vec2::ZERO, 1.0);
        let ids = [1, 2].map(|n| AnimationId::new(ScriptRequestId(n)).placement());
        for id in ids {
            update_actor_placement_with_animation(
                &mut world, root, None, Vec2::X, 1.0, Quat::IDENTITY, None, Some(id),
            );
        }
        assert!(world.resource::<AnimationState>().completed.is_empty());
        world.commands().entity(root).try_remove::<ActorPlacement>();
        world.flush();
        assert_eq!(world.resource::<AnimationState>().completed, HashSet::from(ids));
    }

    #[test]
    fn placement_uses_ease_out_and_repeated_commits_do_not_restart_it() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<AnimationState>()
            .init_resource::<StageState>()
            .add_systems(Update, animate_character_motion_effects);
        let root = app.world_mut().spawn_empty().id();
        let entity = spawn_placement_part(app.world_mut(), root, "alice/body", Vec2::ZERO, 0.0);
        let target = Transform::from_xyz(100.0, 0.0, 0.0);
        update_actor_placement(
            app.world_mut(),
            root,
            Some(entity),
            target.translation.truncate(),
            1.0,
        );
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(150));
        app.update();
        let position = app
            .world()
            .get::<Transform>(entity)
            .expect("transform")
            .translation
            .x;
        assert!((position - 87.5).abs() < 0.01);
        // An incoming expression and its fading predecessor must both inherit
        // the same elapsed trajectory rather than appearing at the destination.
        let incoming = spawn_placement_part(
            app.world_mut(),
            root,
            "alice/eyes",
            Vec2::new(10.0, 20.0),
            100.0,
        );
        app.world_mut().entity_mut(entity).insert(HideAfterTween);
        update_actor_placement(
            app.world_mut(),
            root,
            Some(entity),
            target.translation.truncate(),
            1.0,
        );
        let incoming_position = app
            .world()
            .get::<Transform>(incoming)
            .expect("incoming part")
            .translation;
        assert!((incoming_position.x - 97.5).abs() < 0.01);
        assert_eq!(incoming_position.y, 20.0);
        assert_eq!(
            app.world()
                .get::<CharacterPlacementTween>(incoming)
                .expect("inherited tween")
                .timer
                .elapsed(),
            Duration::from_millis(150)
        );
        assert!(
            app.world().get::<VisualTween>(incoming).is_none(),
            "placement must not create alpha fades"
        );
        assert_eq!(
            app.world()
                .get::<CharacterPlacementTween>(entity)
                .expect("same tween")
                .timer
                .elapsed(),
            std::time::Duration::from_millis(150)
        );
        app.update();
        assert_eq!(
            app.world()
                .get::<Transform>(entity)
                .expect("target transform")
                .translation,
            Vec3::new(100.0, 0.0, character_depth(0.0))
        );
        assert_eq!(
            app.world()
                .get::<Transform>(incoming)
                .expect("incoming target")
                .translation,
            Vec3::new(110.0, 20.0, character_depth(0.0))
        );
        assert!(app.world().get::<CharacterPlacementTween>(entity).is_none());
    }

    fn spawn_placement_part(
        world: &mut World,
        root: Entity,
        id: &str,
        offset: Vec2,
        actor_x: f32,
    ) -> Entity {
        world
            .spawn((
                crate::scene::character_composite::LogicalCharacterPart(
                    CharacterPartDefinition {
                        id: id.into(),
                        slot: None,
                        path: "atlas.png".into(),
                        pack_source: false,
                        offset,
                        layer: 0.0,
                        rect: None,
                        mask: None,
                        blend: CharacterBlendMode::Normal,
                        color: [255; 4],
                    },
                    None,
                ),
                Transform::from_xyz(actor_x + offset.x, offset.y, character_depth(0.0)),
                ChildOf(root),
            ))
            .id()
    }

    #[test]
    fn replacing_pending_expression_retains_retirement_and_actor_trajectory() {
        use crate::scene::character_composite::LogicalCharacterPart;
        use bevy::ecs::world::CommandQueue;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<AnimationState>();
        let root = app.world_mut().spawn_empty().id();
        let first = spawn_placement_part(app.world_mut(), root, "alice/eyes_a", Vec2::ZERO, 0.0);
        let first_part = app
            .world()
            .get::<LogicalCharacterPart>(first)
            .expect("part")
            .0
            .clone();
        let first_id = character_part_id("alice", &first_part);
        let mut stage = StageState::default();
        stage.character_roots.insert("alice".into(), root);
        stage.sprites.insert(first_id.clone(), first);
        stage
            .character_active_parts
            .insert("alice".into(), HashSet::from([first_id.clone()]));
        let server = app.world().resource::<AssetServer>().clone();
        let mut pending = PendingCharacterShows::default();
        let mut animations = AnimationState::default();
        let mut meshes = Assets::<Mesh>::default();
        let mut masks = Assets::<AlphaMaskMaterial>::default();
        let mut blends = Assets::<MultiplyMaterial>::default();
        for name in ["alice/eyes_b", "alice/eyes_c"] {
            let mut part = first_part.clone();
            part.id = name.into();
            let mut queue = CommandQueue::default();
            let mut commands = Commands::new(&mut queue, app.world());
            queue_character_show(
                &mut commands,
                &server,
                &mut meshes,
                &mut masks,
                &mut blends,
                &mut stage,
                &mut pending,
                &mut animations,
                "alice".into(),
                vec![part],
                Vec2::new(100.0, 0.0),
                1.0,
                false,
                None,
                None,
                None,
                None,
                None,
                false,
            );
            queue.apply(app.world_mut());
        }
        assert_eq!(pending.items.len(), 1);
        assert_eq!(pending.items[0].outgoing, vec![(first_id, first)]);
        let placement = app
            .world()
            .get::<ActorPlacement>(root)
            .expect("actor owns motion");
        assert_eq!(placement.current.translation.x, 0.0);
        assert_eq!(
            placement
                .trajectory
                .as_ref()
                .expect("still moving")
                .to
                .translation
                .x,
            100.0
        );
        let incoming = pending.items[0].entities[0];
        assert_eq!(
            app.world()
                .get::<Transform>(incoming)
                .expect("incoming")
                .translation
                .x,
            0.0
        );
        assert!(
            app.world()
                .get::<CharacterPlacementTween>(incoming)
                .is_some()
        );
    }

    #[test]
    fn faded_character_parts_are_hidden_and_retained_for_reuse() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default())
            .init_resource::<AnimationState>()
            .init_resource::<Assets<AlphaMaskMaterial>>()
            .init_resource::<Assets<MultiplyMaterial>>()
            .add_systems(Update, animate_visual_tweens);
        let entity = app
            .world_mut()
            .spawn((
                Transform::default(),
                Visibility::Visible,
                HideAfterTween,
                VisualTween {
                    from_alpha: None,
                    to_alpha: None,
                    from_translation: None,
                    to_translation: None,
                    from_scale: None,
                    to_scale: None,
                    timer: Timer::from_seconds(0.0, TimerMode::Once),
                    animation_id: None,
                    despawn_on_finish: false,
                },
            ))
            .id();

        app.update();

        assert!(app.world().get_entity(entity).is_ok());
        assert_eq!(
            app.world().get::<Visibility>(entity),
            Some(&Visibility::Hidden)
        );
        assert!(app.world().get::<VisualTween>(entity).is_none());
        assert!(app.world().get::<HideAfterTween>(entity).is_none());
    }
}
