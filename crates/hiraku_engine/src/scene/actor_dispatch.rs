//! Unified multi-mode actor dispatch (`Layered2d`, `Video`, `Gltf`) for `.show()`,
//! `.pose()`, `.motion()`, `.play()`, `.clearMotion()`, `.stopMotion()`, and
//! `SceneSnapshot` restoration.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use hiraku_video::{AlphaLayout, VideoPlayer};

use crate::{
    character::{CharacterCatalog, CharacterDefinition, CharacterKind, CharacterMotionDefinition},
    movie::MovieCatalog,
    render::camera::WorldCamera3d,
    scene::{
        AnimationState, CharacterRoot, PendingCharacterShows, SceneSharedState, SpriteActor,
        StageState,
        actor_gltf::{
            ComposedGltfPose, DEFAULT_GLTF_ENTRY_FADE, GltfActorRuntime, GltfCameraSpec,
            GltfMotionSpec, GltfTransitionSpec,
        },
        actor_layered_motion::{
            LayeredMotionKind, LayeredMotionRuntime, LayeredMotionSpec,
        },
        actor_video::{
            DEFAULT_VIDEO_ENTRY_FADE, OffscreenLayerPool, VideoActorRuntime, VideoMotionSpec,
            VideoTransitionSpec,
        },
        character::{
            ActorPlacement, checkpoint, queue_character_show, update_actor_placement_with_animation,
        },
        character_composite::CharacterGroup,
        complete_missing_animation,
    },
    script::{
        actor_motion::ActorClipMotionKind,
        animation::{AnimationSpec, Easing},
        story::AnimationId,
    },
};

const GLTF_POSE_PATH_PREFIX: &str = "__gltf_poses:";
const VIDEO_POSE_PATH_PREFIX: &str = "__video_poses:";
const POSE_SEP: char = '\x1f';

pub(crate) fn encode_pose_path(prefix: &str, expressions: &[String]) -> String {
    let mut out = String::from(prefix);
    for (idx, expr) in expressions.iter().enumerate() {
        if idx > 0 {
            out.push(POSE_SEP);
        }
        out.push_str(expr);
    }
    out
}

pub(crate) fn decode_pose_path(prefix: &str, path: &str) -> Vec<String> {
    let Some(rest) = path.strip_prefix(prefix) else {
        return Vec::new();
    };
    if rest.is_empty() {
        return Vec::new();
    }
    rest.split(POSE_SEP)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn resolve_video_clip(
    clip: &str,
    explicit_layout: Option<AlphaLayout>,
    movies: Option<&MovieCatalog>,
) -> (String, AlphaLayout) {
    if let Some(def) = movies.and_then(|cat| cat.resolve(clip)) {
        return (def.path.clone(), explicit_layout.unwrap_or(def.layout));
    }
    (clip.to_owned(), explicit_layout.unwrap_or_default())
}

fn video_motion_from_def(
    id: &str,
    def: &CharacterMotionDefinition,
    movies: Option<&MovieCatalog>,
) -> VideoMotionSpec {
    let (clip_path, layout) = resolve_video_clip(&def.clip, def.layout, movies);
    VideoMotionSpec {
        id: id.to_owned(),
        clip_path,
        layout,
        looped: def.looped,
    }
}

fn layered_motion_from_def(id: &str, def: &CharacterMotionDefinition) -> Option<LayeredMotionSpec> {
    if !def.frames.is_empty() {
        let fps = if def.fps.is_finite() && def.fps > 0.0 {
            def.fps
        } else {
            12.0
        };
        let speed = if def.speed.is_finite() && def.speed > 0.0 {
            def.speed
        } else {
            1.0
        };
        return Some(LayeredMotionSpec {
            id: id.to_owned(),
            kind: LayeredMotionKind::ExpressionSequence {
                frames: def.frames.clone(),
                frame_duration: (1.0 / (fps * speed)).max(0.02),
            },
            looped: def.looped,
            speed,
        });
    }
    LayeredMotionSpec::from_clip_str(id, &def.clip, def.looped, def.speed)
}

fn gltf_camera_spec(character: &CharacterDefinition) -> GltfCameraSpec {
    let Some(gltf) = &character.gltf else {
        return GltfCameraSpec::default();
    };
    let cam = &gltf.camera;
    GltfCameraSpec {
        distance: cam.distance,
        fov_deg: cam.fov_deg,
        look_at: cam.look_at,
        offset: [cam.offset[0] + gltf.offset.x, cam.offset[1] + gltf.offset.y],
        resolution: cam.resolution,
        light_intensity: cam.light_intensity,
    }
}

fn ensure_character_root(
    world: &mut World,
    actor_id: &str,
    was_active: bool,
    dissolve: Option<(String, f32, Vec2)>,
    reveal_from_exit: bool,
) -> Entity {
    let root = if let Some(existing) = world
        .resource::<StageState>()
        .character_roots
        .get(actor_id)
        .copied()
    {
        existing
    } else {
        let root = world
            .spawn((
                CharacterRoot {
                    actor_id: actor_id.to_owned(),
                },
                CharacterGroup::default(),
                Transform::default(),
                Visibility::Inherited,
            ))
            .id();
        world
            .resource_mut::<StageState>()
            .character_roots
            .insert(actor_id.to_owned(), root);
        root
    };

    let dissolve = dissolve.and_then(|(path, softness, canvas_size)| {
        let asset_server = world.get_resource::<AssetServer>()?;
        Some(hiraku_sprite3d::SpriteDissolve {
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
        })
    });

    if reveal_from_exit {
        checkpoint::resume_exit(world, root);
    }
    if let Some(mut group) = world.get_mut::<CharacterGroup>(root) {
        if reveal_from_exit {
            group.cancel_exit();
        }
        group.dissolve = dissolve;
    }

    if !was_active {
        let order_updates: Vec<(Entity, f32)> = {
            let mut stage = world.resource_mut::<StageState>();
            stage.character_order.retain(|name| name != actor_id);
            stage.character_order.push(actor_id.to_owned());
            let count = stage.character_order.len().max(1) as f32;
            stage
                .character_order
                .iter()
                .enumerate()
                .filter_map(|(index, id)| {
                    stage
                        .character_roots
                        .get(id)
                        .copied()
                        .map(|e| (e, index as f32 / count))
                })
                .collect()
        };
        for (entity, depth) in order_updates {
            if let Some(mut transform) = world.get_mut::<Transform>(entity) {
                transform.translation.z = depth;
            }
        }
        if let Ok(mut entity) = world.get_entity_mut(root) {
            entity.remove::<ActorPlacement>();
        }
    }

    root
}

/// Show or update a `Video` or `Gltf` character (or kick off `default_motion` on
/// an initially shown `Layered2d` character).
#[allow(clippy::too_many_arguments)]
pub(in crate::scene) fn show_multi_mode_character(
    commands: &mut Commands,
    stage: &mut StageState,
    character: CharacterDefinition,
    actor_id: String,
    expressions: Vec<String>,
    position: Vec2,
    scale: f32,
    rotation: f32,
    focused: bool,
    fade: Option<Duration>,
    animation_id: Option<AnimationId>,
    placement_animation: Option<AnimationSpec>,
    placement_animation_id: Option<AnimationId>,
    dissolve: Option<(String, f32, Vec2)>,
    reveal_from_exit: bool,
    is_restore: bool,
) {
    match character.kind {
        CharacterKind::Layered2d => {
            if let Some(default_motion) = character.default_motion.clone() {
                let actor = actor_id.clone();
                commands.queue(move |world: &mut World| {
                    let already_has_motion = world
                        .get_resource::<SceneSharedState>()
                        .and_then(|s| s.0.actor_clip_motions.get(&actor))
                        .is_some_and(|m| m.active_motion().is_some());
                    let runtime_has_motion = world
                        .get_resource::<LayeredMotionRuntime>()
                        .is_some_and(|r| r.actors.contains_key(&actor));
                    if !already_has_motion && !runtime_has_motion {
                        apply_clip_motion_world(
                            world,
                            actor,
                            character.name.clone(),
                            0,
                            Some(default_motion),
                            ActorClipMotionKind::Loop,
                            Some(if is_restore {
                                Duration::ZERO
                            } else {
                                character.default_fade
                            }),
                            Easing::Linear,
                            None,
                            false,
                        );
                    }
                });
            }
        }
        CharacterKind::Video => {
            let was_active = stage.character_active_parts.contains_key(&actor_id);
            let placeholder_id = format!("character::{actor_id}::slot-000-__video_in");
            stage
                .character_active_parts
                .entry(actor_id.clone())
                .or_insert_with(|| HashSet::from([placeholder_id]));

            commands.queue(move |world: &mut World| {
                show_video_character_world(
                    world,
                    character,
                    actor_id,
                    expressions,
                    position,
                    scale,
                    rotation,
                    focused,
                    fade,
                    animation_id,
                    placement_animation,
                    placement_animation_id,
                    dissolve,
                    reveal_from_exit,
                    was_active,
                    is_restore,
                );
            });
        }
        CharacterKind::Gltf => {
            let was_active = stage.character_active_parts.contains_key(&actor_id);
            let placeholder_id = format!("character::{actor_id}::slot-000-__gltf_surface");
            stage
                .character_active_parts
                .entry(actor_id.clone())
                .or_insert_with(|| HashSet::from([placeholder_id]));

            commands.queue(move |world: &mut World| {
                show_gltf_character_world(
                    world,
                    character,
                    actor_id,
                    expressions,
                    position,
                    scale,
                    rotation,
                    focused,
                    fade,
                    animation_id,
                    placement_animation,
                    placement_animation_id,
                    dissolve,
                    reveal_from_exit,
                    was_active,
                    is_restore,
                );
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_video_character_world(
    world: &mut World,
    character: CharacterDefinition,
    actor_id: String,
    expressions: Vec<String>,
    position: Vec2,
    scale: f32,
    rotation: f32,
    focused: bool,
    fade: Option<Duration>,
    animation_id: Option<AnimationId>,
    placement_animation: Option<AnimationSpec>,
    placement_animation_id: Option<AnimationId>,
    dissolve: Option<(String, f32, Vec2)>,
    reveal_from_exit: bool,
    was_active: bool,
    is_restore: bool,
) {
    let root = ensure_character_root(world, &actor_id, was_active, dissolve, reveal_from_exit);

    let video_cfg = character.video.as_ref();
    let effective_scale = scale * video_cfg.map_or(1.0, |v| v.scale);
    let offset = video_cfg.map_or(Vec2::ZERO, |v| v.offset);
    let explicit_size = video_cfg.and_then(|v| {
        v.size.map(|[w, h]| {
            UVec2::new(
                w.round().clamp(16.0, 4096.0) as u32,
                h.round().clamp(16.0, 4096.0) as u32,
            )
        })
    });

    let primary_order = world
        .query_filtered::<&Camera, With<WorldCamera3d>>()
        .iter(world)
        .next()
        .map_or(-1, |c| c.order);

    let saved_motion = world
        .get_resource::<SceneSharedState>()
        .and_then(|s| s.0.actor_clip_motions.get(&actor_id))
        .and_then(|m| m.active_motion().map(str::to_owned));

    // Resolve target video motion/clip (pose override -> saved clip motion -> default_motion -> first motion).
    let movies_clone = world.get_resource::<MovieCatalog>().cloned();
    let mut pose_override_motion: Option<String> = None;
    let mut pose_override_clip: Option<String> = None;
    if let Some(vcfg) = video_cfg {
        let mut slotted = BTreeMap::<usize, &crate::character::CharacterVideoPoseDefinition>::new();
        let mut unslotted = Vec::new();
        for name in character.basis.iter().chain(expressions.iter()) {
            if let Some(pdef) = vcfg.poses.get(name) {
                if let Some(slot) = pdef.slot {
                    slotted.insert(slot, pdef);
                } else {
                    unslotted.push(pdef);
                }
            }
        }
        for pdef in slotted.into_values().chain(unslotted.into_iter()) {
            if let Some(m) = &pdef.motion {
                pose_override_motion = Some(m.clone());
                pose_override_clip = None;
            }
            if let Some(c) = &pdef.clip {
                pose_override_clip = Some(c.clone());
            }
        }
    }

    let target_spec: Option<VideoMotionSpec> = if let Some(clip) = pose_override_clip {
        let (clip_path, layout) = resolve_video_clip(&clip, None, movies_clone.as_ref());
        Some(VideoMotionSpec {
            id: expressions
                .last()
                .cloned()
                .unwrap_or_else(|| "__pose_clip".into()),
            clip_path,
            layout,
            looped: true,
        })
    } else {
        let motion_name = pose_override_motion
            .or(saved_motion)
            .or_else(|| character.default_motion.clone())
            .or_else(|| character.motions.keys().next().cloned());
        motion_name.and_then(|name| {
            character
                .motions
                .get(&name)
                .map(|def| video_motion_from_def(&name, def, movies_clone.as_ref()))
        })
    };

    let paused_clock = world
        .get_resource::<Time<super::clock::SceneClock>>()
        .is_some_and(|c| c.context().paused);

    let (incoming_part, incoming_part_id, completed) = {
        let mut completed = Vec::new();
        let mut command_queue = bevy::ecs::world::CommandQueue::default();
        let mut incoming_part_entity = Entity::PLACEHOLDER;
        let mut incoming_id = String::new();

        world.resource_scope(|world, mut video_rt: Mut<VideoActorRuntime>| {
            world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
                world.resource_scope(|world, mut layer_pool: Mut<OffscreenLayerPool>| {
                    world.resource_scope(|world, mut stage: Mut<StageState>| {
                        world.resource_scope(|world, mut player: Mut<VideoPlayer>| {
                            let assets = world.get_resource::<AssetServer>().cloned();
                            let mut cmds = Commands::new(&mut command_queue, world);
                            let entry = video_rt.ensure_actor(
                                &mut cmds,
                                &mut images,
                                &mut layer_pool,
                                &mut stage,
                                &actor_id,
                                root,
                                explicit_size,
                                offset,
                                effective_scale,
                                position,
                                focused,
                                primary_order,
                            );
                            incoming_part_entity = entry.incoming_part;
                            incoming_id = entry.incoming_part_id.clone();

                            let is_initial_reveal = !was_active || reveal_from_exit || !entry.revealed;
                            let reveal_fade = fade.or(Some(character.default_fade));
                            if is_initial_reveal {
                                entry.revealed = false;
                                entry.pending_reveal_fade = if is_restore {
                                    Some(Duration::ZERO)
                                } else {
                                    reveal_fade
                                };
                                if let Some(prev) = entry.pending_reveal_animation.take() {
                                    completed.push(prev);
                                }
                                entry.pending_reveal_animation = animation_id;
                            }

                            if let Some(target) = target_spec {
                                let matched = entry
                                    .machine
                                    .current_motion()
                                    .and_then(|from| character.resolve_transition(from, &target.id))
                                    .map(|rule| {
                                        let (clip_path, layout) = resolve_video_clip(
                                            &rule.clip,
                                            None,
                                            movies_clone.as_ref(),
                                        );
                                        VideoTransitionSpec {
                                            clip_path,
                                            layout,
                                            entry_fade: rule
                                                .entry_fade
                                                .unwrap_or(DEFAULT_VIDEO_ENTRY_FADE),
                                            exit_fade: rule.exit_fade.unwrap_or(Duration::ZERO),
                                        }
                                    });
                                let mut ops = Vec::new();
                                let op_anim = if is_initial_reveal { None } else { animation_id };
                                entry.machine.request_motion(
                                    target,
                                    if is_restore {
                                        Some(Duration::ZERO)
                                    } else {
                                        fade
                                    },
                                    character.default_fade,
                                    matched,
                                    false,
                                    op_anim,
                                    &mut ops,
                                    &mut completed,
                                );
                                if let Some(assets) = assets.as_ref() {
                                    VideoActorRuntime::apply_media_ops(
                                        entry,
                                        ops,
                                        &mut cmds,
                                        assets,
                                        &mut player,
                                        paused_clock,
                                    );
                                }
                            } else if !is_initial_reveal && let Some(id) = animation_id {
                                completed.push(id);
                            }

                            stage
                                .character_active_parts
                                .insert(actor_id.clone(), HashSet::from([incoming_id.clone()]));
                        });
                    });
                });
            });
        });

        command_queue.apply(world);
        (incoming_part_entity, incoming_id, completed)
    };

    if let Some(mut sprite_actor) = world.get_mut::<SpriteActor>(incoming_part) {
        sprite_actor.path = encode_pose_path(VIDEO_POSE_PATH_PREFIX, &expressions);
    }

    let _ = incoming_part_id;
    let rot_quat = Quat::from_rotation_z(rotation.to_radians());
    update_actor_placement_with_animation(
        world,
        root,
        None,
        position,
        effective_scale,
        rot_quat,
        placement_animation,
        placement_animation_id,
    );

    if let Some(mut animations) = world.get_resource_mut::<AnimationState>() {
        for id in completed {
            complete_missing_animation(&mut animations, Some(id));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_gltf_character_world(
    world: &mut World,
    character: CharacterDefinition,
    actor_id: String,
    expressions: Vec<String>,
    position: Vec2,
    scale: f32,
    rotation: f32,
    focused: bool,
    fade: Option<Duration>,
    animation_id: Option<AnimationId>,
    placement_animation: Option<AnimationSpec>,
    placement_animation_id: Option<AnimationId>,
    dissolve: Option<(String, f32, Vec2)>,
    reveal_from_exit: bool,
    was_active: bool,
    is_restore: bool,
) {
    let Some(gltf_cfg) = character.gltf.clone() else {
        if let Some(mut animations) = world.get_resource_mut::<AnimationState>() {
            complete_missing_animation(&mut animations, animation_id);
            complete_missing_animation(&mut animations, placement_animation_id);
        }
        return;
    };

    let resolved_pose = match character.resolve_gltf_poses(&expressions) {
        Ok(pose) => pose,
        Err(err) => {
            bevy::log::warn!("3D glTF pose error for `{actor_id}`: {err}");
            Default::default()
        }
    };
    let mut node_visibility = BTreeMap::new();
    for node in &resolved_pose.show_nodes {
        node_visibility.insert(node.clone(), true);
    }
    for node in &resolved_pose.hide_nodes {
        node_visibility.insert(node.clone(), false);
    }
    let composed_pose = ComposedGltfPose {
        morphs: resolved_pose.morphs,
        node_visibility,
    };

    let root = ensure_character_root(world, &actor_id, was_active, dissolve, reveal_from_exit);
    let cam_spec = gltf_camera_spec(&character);
    let effective_scale = scale * gltf_cfg.scale;

    let primary_order = world
        .query_filtered::<&Camera, With<WorldCamera3d>>()
        .iter(world)
        .next()
        .map_or(-1, |c| c.order);

    let saved_clip_state = world
        .get_resource::<SceneSharedState>()
        .and_then(|s| s.0.actor_clip_motions.get(&actor_id))
        .cloned();

    let (surface_part, completed) = {
        let mut completed = Vec::new();
        let mut command_queue = bevy::ecs::world::CommandQueue::default();
        let mut surface_part_entity = Entity::PLACEHOLDER;

        world.resource_scope(|world, mut gltf_rt: Mut<GltfActorRuntime>| {
            world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
                world.resource_scope(|world, mut layer_pool: Mut<OffscreenLayerPool>| {
                    world.resource_scope(|world, mut stage: Mut<StageState>| {
                        let Some(asset_server) = world.get_resource::<AssetServer>().cloned() else {
                            if let Some(id) = animation_id {
                                completed.push(id);
                            }
                            return;
                        };
                        let mut cmds = Commands::new(&mut command_queue, world);
                        let entry = gltf_rt.ensure_actor(
                            &mut cmds,
                            &asset_server,
                            &mut images,
                            &mut layer_pool,
                            &mut stage,
                            &actor_id,
                            root,
                            &gltf_cfg.model,
                            cam_spec,
                            gltf_cfg.shading.clone(),
                            effective_scale,
                            position,
                            focused,
                            primary_order,
                        );
                        surface_part_entity = entry.surface_part;
                        let surface_id = entry.surface_part_id.clone();

                        let is_initial_reveal = !was_active || reveal_from_exit || !entry.revealed;
                        let reveal_fade = fade.or(Some(character.default_fade));
                        if is_initial_reveal {
                            entry.revealed = false;
                            entry.pending_reveal_fade = if is_restore {
                                Some(Duration::ZERO)
                            } else {
                                reveal_fade
                            };
                            if let Some(prev) = entry.pending_reveal_animation.take() {
                                completed.push(prev);
                            }
                            entry.pending_reveal_animation = animation_id;
                        }

                        // Apply multi-slot MorphWeights & show/hide node visibility.
                        let pose_anim = if is_initial_reveal { None } else { animation_id };
                        let morph_dur = if is_initial_reveal || is_restore {
                            Duration::ZERO
                        } else {
                            fade.unwrap_or(character.default_fade)
                        };
                        entry.pose_state.apply_target(
                            composed_pose,
                            morph_dur,
                            Easing::EaseOutQuad,
                            is_initial_reveal || is_restore,
                            pose_anim,
                            &mut completed,
                        );

                        // Ensure initial/restored skeletal motion is seeded before first skinning tick
                        // so the character NEVER flashes T-pose on load!
                        if entry.skeletal.current_motion().is_none() || is_restore {
                            let initial_motion_name = saved_clip_state
                                .as_ref()
                                .and_then(|s| s.active_motion().map(str::to_owned))
                                .or_else(|| character.default_motion.clone())
                                .or_else(|| character.motions.keys().next().cloned());
                            if let Some(motion_name) = initial_motion_name {
                                let (clip_name, looped, speed) =
                                    if let Some(def) = character.motions.get(&motion_name) {
                                        (def.clip.clone(), def.looped, def.speed)
                                    } else {
                                        (motion_name.clone(), true, 1.0)
                                    };
                                let saved_elapsed = saved_clip_state
                                    .as_ref()
                                    .filter(|s| s.active_motion() == Some(motion_name.as_str()))
                                    .map_or(0.0, |s| s.elapsed);
                                entry.skeletal.restore_immediate(
                                    GltfMotionSpec {
                                        id: motion_name,
                                        clip_name,
                                        looped,
                                        speed,
                                    },
                                    saved_elapsed,
                                );
                            }
                        }

                        stage
                            .character_active_parts
                            .insert(actor_id.clone(), HashSet::from([surface_id]));
                    });
                });
            });
        });

        command_queue.apply(world);
        (surface_part_entity, completed)
    };

    if surface_part != Entity::PLACEHOLDER
        && let Some(mut sprite_actor) = world.get_mut::<SpriteActor>(surface_part)
    {
        sprite_actor.path = encode_pose_path(GLTF_POSE_PATH_PREFIX, &expressions);
    }

    let rot_quat = Quat::from_rotation_z(rotation.to_radians());
    update_actor_placement_with_animation(
        world,
        root,
        None,
        position,
        effective_scale,
        rot_quat,
        placement_animation,
        placement_animation_id,
    );

    if let Some(mut animations) = world.get_resource_mut::<AnimationState>() {
        for id in completed {
            complete_missing_animation(&mut animations, Some(id));
        }
    }
}

/// Dispatch `CharacterCommand::ClipMotion` (`.motion()`, `.play()`, `.clearMotion()`).
#[allow(clippy::too_many_arguments)]
pub(in crate::scene) fn dispatch_clip_motion(
    commands: &mut Commands,
    shared_state: &mut SceneSharedState,
    animations: &mut AnimationState,
    actor_id: String,
    character_name: String,
    revision: u64,
    motion: Option<String>,
    kind: ActorClipMotionKind,
    duration: Option<Duration>,
    easing: Easing,
    animation_id: Option<AnimationId>,
) {
    let state = shared_state
        .0
        .actor_clip_motions
        .entry(actor_id.clone())
        .or_default();
    complete_missing_animation(animations, state.animation_id.take());
    state.apply_command(revision, character_name.clone(), motion.clone(), kind);
    state.animation_id = animation_id;

    commands.queue(move |world: &mut World| {
        apply_clip_motion_world(
            world,
            actor_id,
            character_name,
            revision,
            motion,
            kind,
            duration,
            easing,
            animation_id,
            true,
        );
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_clip_motion_world(
    world: &mut World,
    actor_id: String,
    character_name: String,
    _revision: u64,
    motion: Option<String>,
    kind: ActorClipMotionKind,
    duration: Option<Duration>,
    _easing: Easing,
    animation_id: Option<AnimationId>,
    _update_snapshot_owner: bool,
) {
    let catalog_name = if !character_name.is_empty() {
        character_name
    } else {
        world
            .resource::<StageState>()
            .character_catalog_names
            .get(&actor_id)
            .cloned()
            .unwrap_or_else(|| actor_id.clone())
    };
    let character = world
        .get_resource::<CharacterCatalog>()
        .and_then(|cat| cat.characters.get(&catalog_name))
        .cloned();

    let Some(character) = character else {
        // Fallback: if no catalog entry exists yet, check if `motion` is a built-in
        // Layered2d procedural preset; otherwise settle cleanly.
        let mut completed = Vec::new();
        if let Some(mut layered) = world.get_resource_mut::<LayeredMotionRuntime>() {
            match kind {
                ActorClipMotionKind::Clear => {
                    if let Some(m) = layered.actors.get_mut(&actor_id) {
                        m.stop(duration.unwrap_or(Duration::ZERO), animation_id, &mut completed);
                    } else if let Some(id) = animation_id {
                        completed.push(id);
                    }
                }
                ActorClipMotionKind::Loop | ActorClipMotionKind::OneShot => {
                    if let Some(name) = motion
                        && let Some(spec) = LayeredMotionSpec::from_clip_str(
                            &name,
                            &name,
                            kind == ActorClipMotionKind::Loop,
                            1.0,
                        )
                    {
                        layered
                            .actors
                            .entry(actor_id.clone())
                            .or_default()
                            .request_motion(
                                spec,
                                duration,
                                crate::scene::actor_layered_motion::DEFAULT_LAYERED_MOTION_FADE,
                                None,
                                kind == ActorClipMotionKind::OneShot,
                                animation_id,
                                &mut completed,
                            );
                    } else if let Some(id) = animation_id {
                        completed.push(id);
                    }
                }
            }
        } else if let Some(id) = animation_id {
            completed.push(id);
        }
        if let Some(mut animations) = world.get_resource_mut::<AnimationState>() {
            for id in completed {
                complete_missing_animation(&mut animations, Some(id));
            }
        }
        return;
    };

    let mut completed = Vec::new();
    match character.kind {
        CharacterKind::Layered2d => {
            if let Some(mut layered) = world.get_resource_mut::<LayeredMotionRuntime>() {
                match kind {
                    ActorClipMotionKind::Clear => {
                        if let Some(machine) = layered.actors.get_mut(&actor_id) {
                            machine.stop(
                                duration.unwrap_or(character.default_fade),
                                animation_id,
                                &mut completed,
                            );
                        } else if let Some(id) = animation_id {
                            completed.push(id);
                        }
                    }
                    ActorClipMotionKind::Loop | ActorClipMotionKind::OneShot => {
                        let one_shot = kind == ActorClipMotionKind::OneShot;
                        let target_spec = motion.as_deref().and_then(|name| {
                            character
                                .motions
                                .get(name)
                                .and_then(|def| layered_motion_from_def(name, def))
                                .or_else(|| {
                                    LayeredMotionSpec::from_clip_str(name, name, !one_shot, 1.0)
                                })
                        });
                        if let Some(spec) = target_spec {
                            let machine = layered.actors.entry(actor_id.clone()).or_default();
                            let bridge = machine
                                .current_motion()
                                .and_then(|from| character.resolve_transition(from, &spec.id))
                                .and_then(|rule| {
                                    let bspec = character
                                        .motions
                                        .get(&rule.clip)
                                        .and_then(|def| layered_motion_from_def(&rule.clip, def))
                                        .or_else(|| {
                                            LayeredMotionSpec::from_clip_str(
                                                &rule.clip,
                                                &rule.clip,
                                                false,
                                                1.0,
                                            )
                                        })?;
                                    Some((
                                        bspec,
                                        rule.entry_fade.unwrap_or(Duration::from_millis(80)),
                                        rule.exit_fade.unwrap_or(Duration::from_millis(80)),
                                    ))
                                });
                            machine.request_motion(
                                spec,
                                duration,
                                character.default_fade,
                                bridge,
                                one_shot,
                                animation_id,
                                &mut completed,
                            );
                        } else if let Some(id) = animation_id {
                            completed.push(id);
                        }
                    }
                }
            } else if let Some(id) = animation_id {
                completed.push(id);
            }
        }
        CharacterKind::Video => {
            let movies_clone = world.get_resource::<MovieCatalog>().cloned();
            let paused_clock = world
                .get_resource::<Time<super::clock::SceneClock>>()
                .is_some_and(|c| c.context().paused);
            let mut command_queue = bevy::ecs::world::CommandQueue::default();

            world.resource_scope(|world, mut video_rt: Mut<VideoActorRuntime>| {
                let Some(entry) = video_rt.actors.get_mut(&actor_id) else {
                    if let Some(id) = animation_id {
                        completed.push(id);
                    }
                    return;
                };
                match kind {
                    ActorClipMotionKind::Clear => {
                        if let Some(id) = animation_id {
                            completed.push(id);
                        }
                    }
                    ActorClipMotionKind::Loop | ActorClipMotionKind::OneShot => {
                        let one_shot = kind == ActorClipMotionKind::OneShot;
                        let target = motion.as_deref().and_then(|name| {
                            character
                                .motions
                                .get(name)
                                .map(|def| video_motion_from_def(name, def, movies_clone.as_ref()))
                                .or_else(|| {
                                    let (clip_path, layout) =
                                        resolve_video_clip(name, None, movies_clone.as_ref());
                                    Some(VideoMotionSpec {
                                        id: name.to_owned(),
                                        clip_path,
                                        layout,
                                        looped: !one_shot,
                                    })
                                })
                        });
                        if let Some(target) = target {
                            let matched = entry
                                .machine
                                .current_motion()
                                .and_then(|from| character.resolve_transition(from, &target.id))
                                .map(|rule| {
                                    let (clip_path, layout) = resolve_video_clip(
                                        &rule.clip,
                                        None,
                                        movies_clone.as_ref(),
                                    );
                                    VideoTransitionSpec {
                                        clip_path,
                                        layout,
                                        entry_fade: rule
                                            .entry_fade
                                            .unwrap_or(DEFAULT_VIDEO_ENTRY_FADE),
                                        exit_fade: rule.exit_fade.unwrap_or(Duration::ZERO),
                                    }
                                });
                            let mut ops = Vec::new();
                            entry.machine.request_motion(
                                target,
                                duration,
                                character.default_fade,
                                matched,
                                one_shot,
                                animation_id,
                                &mut ops,
                                &mut completed,
                            );
                            let assets = world.get_resource::<AssetServer>().cloned();
                            if let Some(assets) = assets.as_ref() {
                                world.resource_scope(|world, mut player: Mut<VideoPlayer>| {
                                    let mut cmds = Commands::new(&mut command_queue, world);
                                    VideoActorRuntime::apply_media_ops(
                                        entry,
                                        ops,
                                        &mut cmds,
                                        assets,
                                        &mut player,
                                        paused_clock,
                                    );
                                });
                            }
                        } else if let Some(id) = animation_id {
                            completed.push(id);
                        }
                    }
                }
            });
            command_queue.apply(world);
        }
        CharacterKind::Gltf => {
            if let Some(mut gltf_rt) = world.get_resource_mut::<GltfActorRuntime>() {
                if let Some(entry) = gltf_rt.actors.get_mut(&actor_id) {
                    match kind {
                        ActorClipMotionKind::Clear => {
                            entry.skeletal.stop_motion(&mut completed);
                            if let Some(id) = animation_id {
                                completed.push(id);
                            }
                        }
                        ActorClipMotionKind::Loop | ActorClipMotionKind::OneShot => {
                            let one_shot = kind == ActorClipMotionKind::OneShot;
                            let target = motion.as_deref().map(|name| {
                                if let Some(def) = character.motions.get(name) {
                                    GltfMotionSpec {
                                        id: name.to_owned(),
                                        clip_name: def.clip.clone(),
                                        looped: def.looped,
                                        speed: def.speed,
                                    }
                                } else {
                                    GltfMotionSpec {
                                        id: name.to_owned(),
                                        clip_name: name.to_owned(),
                                        looped: !one_shot,
                                        speed: 1.0,
                                    }
                                }
                            });
                            if let Some(target) = target {
                                let matched = entry
                                    .skeletal
                                    .current_motion()
                                    .and_then(|from| character.resolve_transition(from, &target.id))
                                    .map(|rule| GltfTransitionSpec {
                                        clip_name: rule.clip.clone(),
                                        entry_fade: rule
                                            .entry_fade
                                            .unwrap_or(DEFAULT_GLTF_ENTRY_FADE),
                                        exit_fade: rule
                                            .exit_fade
                                            .unwrap_or(DEFAULT_GLTF_ENTRY_FADE),
                                    });
                                entry.skeletal.request_motion(
                                    target,
                                    duration,
                                    character.default_fade,
                                    matched,
                                    one_shot,
                                    animation_id,
                                    &mut completed,
                                );
                            } else if let Some(id) = animation_id {
                                completed.push(id);
                            }
                        }
                    }
                } else if let Some(id) = animation_id {
                    completed.push(id);
                }
            } else if let Some(id) = animation_id {
                completed.push(id);
            }
        }
    }

    if let Some(mut animations) = world.get_resource_mut::<AnimationState>() {
        for id in completed {
            complete_missing_animation(&mut animations, Some(id));
        }
    }
}

pub(in crate::scene) fn stop_actor_clip_motion(commands: &mut Commands, actor_id: String) {
    commands.queue(move |world: &mut World| {
        let mut completed = Vec::new();
        if let Some(mut layered) = world.get_resource_mut::<LayeredMotionRuntime>()
            && let Some(machine) = layered.actors.get_mut(&actor_id)
        {
            machine.stop(Duration::ZERO, None, &mut completed);
        }
        if let Some(mut gltf_rt) = world.get_resource_mut::<GltfActorRuntime>()
            && let Some(entry) = gltf_rt.actors.get_mut(&actor_id)
        {
            entry.skeletal.stop_motion(&mut completed);
        }
        if let Some(mut animations) = world.get_resource_mut::<AnimationState>() {
            for id in completed {
                complete_missing_animation(&mut animations, Some(id));
            }
        }
    });
}

/// Clears all multi-mode actor offscreen resources when restoring a `SceneSnapshot`
/// or resetting a session.
pub(in crate::scene) fn clear_multi_mode_actors_world(world: &mut World) {
    let mut command_queue = bevy::ecs::world::CommandQueue::default();

    if world.contains_resource::<VideoActorRuntime>()
        && world.contains_resource::<VideoPlayer>()
        && world.contains_resource::<OffscreenLayerPool>()
        && world.contains_resource::<StageState>()
        && world.contains_resource::<AnimationState>()
    {
        world.resource_scope(|world, mut video_rt: Mut<VideoActorRuntime>| {
            world.resource_scope(|world, mut player: Mut<VideoPlayer>| {
                world.resource_scope(|world, mut pool: Mut<OffscreenLayerPool>| {
                    world.resource_scope(|world, mut stage: Mut<StageState>| {
                        world.resource_scope(|world, mut anims: Mut<AnimationState>| {
                            let mut cmds = Commands::new(&mut command_queue, world);
                            video_rt.clear_all(
                                &mut cmds,
                                &mut player,
                                &mut pool,
                                &mut stage,
                                &mut anims,
                            );
                        });
                    });
                });
            });
        });
    }

    if world.contains_resource::<GltfActorRuntime>()
        && world.contains_resource::<OffscreenLayerPool>()
        && world.contains_resource::<StageState>()
        && world.contains_resource::<AnimationState>()
    {
        world.resource_scope(|world, mut gltf_rt: Mut<GltfActorRuntime>| {
            world.resource_scope(|world, mut pool: Mut<OffscreenLayerPool>| {
                world.resource_scope(|world, mut stage: Mut<StageState>| {
                    world.resource_scope(|world, mut anims: Mut<AnimationState>| {
                        let mut cmds = Commands::new(&mut command_queue, world);
                        gltf_rt.clear_all(&mut cmds, &mut pool, &mut stage, &mut anims);
                    });
                });
            });
        });
    }

    if world.contains_resource::<LayeredMotionRuntime>()
        && world.contains_resource::<AnimationState>()
    {
        world.resource_scope(|world, mut layered_rt: Mut<LayeredMotionRuntime>| {
            world.resource_scope(|_world, mut anims: Mut<AnimationState>| {
                layered_rt.clear_all(&mut anims);
            });
        });
    }

    command_queue.apply(world);
}

/// Applies expression-frame sequence steps emitted by `LayeredMotionRuntime`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_layered_expression_steps(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    characters: Res<CharacterCatalog>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut alpha_mask_materials: ResMut<Assets<crate::render::character_part::AlphaMaskMaterial>>,
    mut multiply_materials: ResMut<Assets<crate::render::character_part::MultiplyMaterial>>,
    mut stage: ResMut<StageState>,
    mut pending: ResMut<PendingCharacterShows>,
    mut animations: ResMut<AnimationState>,
    mut layered_rt: ResMut<LayeredMotionRuntime>,
    placements: Query<&ActorPlacement>,
    focused_parts: Query<(), With<crate::scene::FocusedActorPart>>,
) {
    if layered_rt.pending_expression_steps.is_empty() {
        return;
    }
    let steps = std::mem::take(&mut layered_rt.pending_expression_steps);
    for (actor_id, expr_name, fade) in steps {
        if !stage.character_active_parts.contains_key(&actor_id) {
            continue;
        }
        let catalog_name = stage
            .character_catalog_names
            .get(&actor_id)
            .cloned()
            .unwrap_or_else(|| actor_id.clone());
        let Some(character) = characters.characters.get(&catalog_name) else {
            continue;
        };
        let Ok(parts) = character.parts_for_expressions(&[expr_name]) else {
            continue;
        };
        let root = stage.character_roots.get(&actor_id).copied();
        let (position, scale) = root
            .and_then(|r| placements.get(r).ok())
            .map(|p| (p.current.translation.truncate(), p.current.scale.x))
            .unwrap_or_else(|| {
                (
                    stage
                        .character_positions
                        .get(&actor_id)
                        .copied()
                        .unwrap_or(Vec2::ZERO),
                    1.0,
                )
            });
        let focused = stage
            .character_active_parts
            .get(&actor_id)
            .is_some_and(|ids| {
                ids.iter().any(|id| {
                    stage
                        .sprites
                        .get(id)
                        .is_some_and(|e| focused_parts.contains(*e))
                })
            });
        queue_character_show(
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
            Some(fade),
            None,
            None,
            None,
            None,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pose_path_encoding_round_trips_multi_slot_expressions() {
        let empty = encode_pose_path(GLTF_POSE_PATH_PREFIX, &[]);
        assert_eq!(decode_pose_path(GLTF_POSE_PATH_PREFIX, &empty), Vec::<String>::new());

        let poses = vec!["smile".to_string(), "blink".to_string(), "casual_outfit".to_string()];
        let encoded = encode_pose_path(GLTF_POSE_PATH_PREFIX, &poses);
        assert_eq!(decode_pose_path(GLTF_POSE_PATH_PREFIX, &encoded), poses);
        assert_eq!(decode_pose_path(VIDEO_POSE_PATH_PREFIX, &encoded), Vec::<String>::new());
    }
}
