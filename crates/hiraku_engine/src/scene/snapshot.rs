use crate::scene::{AlphaMaskMaterial, AudioSnapshot, BackgroundLayer, BgmChannel, CharacterPartVisual, CharacterRoot, DialogueRoot, DialogueState, FocusedActorPart, HashMap, HashSet, HideAfterTween, HintText, ImageLayerSnapshot, LineText, MultiplyMaterial, OverlayMarker, PendingCharacterShows, PendingMovieWaits, STAGE_Z_BACKGROUND, STAGE_Z_SPRITE, SceneChoiceState, SceneSharedState, SceneSnapshot, SpeakerText, SpriteActor, SpriteSnapshot, StageState, UserSettings, VideoPlayer, VisualTween, WorldSprite, clear_dialogue_spans, dialogue_text_effect_from_snapshot, focus_layer, scene_layer, source_rect_from_corners, source_rect_to_corners, text_effect_snapshot};
use bevy::prelude::*;
use super::audio_runtime::AudioFade;
use super::dialogue::DialogueTextEffectMode;
use bevy::ecs::system::SystemParam;

#[derive(Default)]
struct SnapshotDirty {
    initialized: bool,
    sprites: bool,
    placements: bool,
    character_metadata: bool,
    sprite_entities: HashSet<Entity>,
    placement_entities: HashSet<Entity>,
    alpha_materials: HashMap<bevy::asset::AssetId<AlphaMaskMaterial>, Option<(f32, f32)>>,
    multiply_materials: HashMap<bevy::asset::AssetId<MultiplyMaterial>, Option<(f32, f32)>>,
}

/// Component removals must invalidate a revision even when no matching entity remains.
#[derive(SystemParam)]
pub(crate) struct SnapshotChanges<'w, 's> {
    sprites: Query<'w, 's, (), (With<SpriteActor>, Or<(
        Changed<SpriteActor>, Changed<WorldSprite>, Changed<Transform>,
        Changed<Visibility>, Changed<CharacterPartVisual>, Changed<FocusedActorPart>,
        Changed<MeshMaterial3d<AlphaMaskMaterial>>, Changed<MeshMaterial3d<MultiplyMaterial>>,
        Changed<HideAfterTween>,
    )>)>,
    placements: Query<'w, 's, (), Or<(Changed<CharacterRoot>, Changed<super::character::ActorPlacement>)>>,
    sprite_entities: Query<'w, 's, Entity, With<SpriteActor>>,
    placement_entities: Query<'w, 's, Entity, With<CharacterRoot>>,
    fading_parts: Query<'w, 's, (&'static SpriteActor, &'static Visibility), (With<CharacterPartVisual>, With<VisualTween>)>,
    main_gain: Query<'w, 's, (&'static AudioFade, &'static super::audio_runtime::MainBgmGain)>,
    removed_actor: RemovedComponents<'w, 's, SpriteActor>,
    removed_sprite: RemovedComponents<'w, 's, WorldSprite>,
    removed_transform: RemovedComponents<'w, 's, Transform>,
    removed_visibility: RemovedComponents<'w, 's, Visibility>,
    removed_visual: RemovedComponents<'w, 's, CharacterPartVisual>,
    removed_focus: RemovedComponents<'w, 's, FocusedActorPart>,
    removed_alpha: RemovedComponents<'w, 's, MeshMaterial3d<AlphaMaskMaterial>>,
    removed_multiply: RemovedComponents<'w, 's, MeshMaterial3d<MultiplyMaterial>>,
    removed_outgoing: RemovedComponents<'w, 's, HideAfterTween>,
    removed_root: RemovedComponents<'w, 's, CharacterRoot>,
    removed_placement: RemovedComponents<'w, 's, super::character::ActorPlacement>,
    dirty: Local<'s, SnapshotDirty>,
}

pub(crate) fn sync_scene_snapshot(
    mut shared_state: ResMut<SceneSharedState>,
    stage: Res<StageState>,
    gltf_actors: Option<Res<super::actor_gltf::GltfActorRuntime>>,
    movie_waits: Res<PendingMovieWaits>,
    video_player: Res<VideoPlayer>,
    placements: Query<(&CharacterRoot, &super::character::ActorPlacement, Option<&super::character_composite::CharacterGroup>)>,
    pending_characters: Res<PendingCharacterShows>,
    alpha_mask_materials: Res<Assets<AlphaMaskMaterial>>,
    multiply_materials: Res<Assets<MultiplyMaterial>>,
    dialogue_state: Res<DialogueState>,
    background_layers: Query<&BackgroundLayer>,
    bgms: Query<&BgmChannel>,
    overlay: Query<
        (
            &WorldSprite,
            Option<&VisualTween>,
            Option<&super::curtain::PendingCurtain>,
        ),
        With<OverlayMarker>,
    >,
    // Outgoing crossfade parts are transient presentation, not the committed
    // actor state. Restoring them would resurrect removed slots/hidden actors.
    sprites: Query<
        (
            &SpriteActor,
            Option<&WorldSprite>,
            Option<&MeshMaterial3d<AlphaMaskMaterial>>,
            Option<&MeshMaterial3d<MultiplyMaterial>>,
            Option<&CharacterPartVisual>,
            Option<&FocusedActorPart>,
            &Transform,
            &Visibility,
        ),
        Without<HideAfterTween>,
    >,
    mut changes: SnapshotChanges,
) {
    // Taking a mutable resource handle is not a scene revision. Mark it changed
    // only after a domain actually publishes new saved values.
    let snapshot = &mut shared_state.bypass_change_detection().0;
    let mut wrote = false;
    let initial = !changes.dirty.initialized;
    changes.dirty.sprites |= initial || !changes.sprites.is_empty();
    changes.dirty.placements |= initial || !changes.placements.is_empty();
    changes.dirty.character_metadata |= initial || stage.is_changed();
    changes.dirty.initialized = true;
    let known = &changes.dirty.sprite_entities;
    let removed_sprites = changes.removed_actor.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_sprite.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_transform.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_visibility.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_visual.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_focus.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_alpha.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_multiply.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_outgoing.read().filter(|entity| known.contains(entity)).count();
    let known = &changes.dirty.placement_entities;
    let removed_placements = changes.removed_root.read().filter(|entity| known.contains(entity)).count()
        + changes.removed_placement.read().filter(|entity| known.contains(entity)).count();
    changes.dirty.sprites |= removed_sprites != 0;
    changes.dirty.placements |= removed_placements != 0;
    // Asset events can be flushed after Snapshot. Compare the referenced scalar
    // material inputs when Assets changes so captures see same-tick opacity.
    if alpha_mask_materials.is_changed() {
        let changed = changes.dirty.alpha_materials.iter().any(|(id, saved)|
            *saved != alpha_mask_materials.get(*id).map(|material| (material.tint.w, material.opacity)));
        changes.dirty.sprites |= changed;
    }
    if multiply_materials.is_changed() {
        let changed = changes.dirty.multiply_materials.iter().any(|(id, saved)|
            *saved != multiply_materials.get(*id).map(|material| (material.tint.w, material.opacity)));
        changes.dirty.sprites |= changed;
    }
    if !movie_waits.snapshots_match(&video_player, &snapshot.movies) {
        snapshot.movies = movie_waits.snapshots(&video_player);
        wrote = true;
    }
    let background = stage.background.and_then(|entity| background_layers.get(entity).ok());
    if snapshot.background.as_ref().map(|layer| layer.path.as_str())
        != background.map(|layer| layer.path.as_str())
    {
        snapshot.background = background.map(|layer| ImageLayerSnapshot { path: layer.path.clone() });
        wrote = true;
    }

    // A different actor's asset load must not freeze an exit's clock. Pending
    // restored parts, however, still belong to the saved frame until reconciled.
    let crossfade_pending = !stage.character_exiting.is_empty() && changes.fading_parts.iter()
        .any(|(sprite, visibility)| *visibility != Visibility::Hidden
            && super::character::restored_character_actor_id(&sprite.id)
                .is_some_and(|actor| stage.character_exiting.contains(actor)));
    if snapshot.exit_crossfade_pending != crossfade_pending {
        snapshot.exit_crossfade_pending = crossfade_pending;
        wrote = true;
    }
    if stage.pending_character_restore.is_empty() {
        if snapshot.actor_exits.keys().any(|actor| !stage.character_exiting.contains(actor)) {
            snapshot.actor_exits.retain(|actor, _| stage.character_exiting.contains(actor));
            wrote = true;
        }
        for actor in &stage.character_exiting {
            let Some((_, placement, Some(group))) = stage.character_roots.get(actor)
                .and_then(|root| placements.get(*root).ok()) else { continue };
            let Some((from_alpha, elapsed, duration, easing)) = group.exit_progress() else { continue };
            let exit = crate::state::ActorExitSnapshot {
                from_alpha, elapsed, duration, easing, placement: placement.snapshot(),
            };
            if snapshot.actor_exits.get(actor) != Some(&exit) {
                snapshot.actor_exits.insert(actor.clone(), exit);
                wrote = true;
            }
            if let Some(catalog) = stage.character_catalog_names.get(actor)
                && snapshot.character_catalog_names.get(actor) != Some(catalog) {
                snapshot.character_catalog_names.insert(actor.clone(), catalog.clone());
                wrote = true;
            }
        }
        if changes.dirty.sprites {
        let loading = |id: &str| !pending_characters.items.is_empty()
            && super::character::restored_character_actor_id(id).is_some_and(|actor|
                pending_characters.items.iter().any(|show| show.actor_id == actor));
        let mut sprite_snapshots = sprites
            .iter()
            .filter(|(actor, _, _, _, _, _, _, visibility)| **visibility != Visibility::Hidden && !loading(&actor.id))
            .map(
                |(actor, sprite, alpha_mask, multiply, visual, focused, transform, _)| {
                    SpriteSnapshot {
                        id: actor.id.clone(),
                        path: actor.path.clone(),
                        x: transform.translation.x,
                        y: transform.translation.y,
                        layer: transform.translation.z - STAGE_Z_SPRITE,
                        scale: transform.scale.x,
                        alpha: sprite
                            .map(|sprite| sprite.color.alpha())
                            .unwrap_or_else(|| {
                                alpha_mask
                                    .and_then(|material| alpha_mask_materials.get(&material.0))
                                    .map(|material| material.tint.w * material.opacity)
                                    .or_else(|| {
                                        multiply
                                            .and_then(|material| {
                                                multiply_materials.get(&material.0)
                                            })
                                            .map(|material| material.tint.w * material.opacity)
                                    })
                                    .unwrap_or(1.0)
                            }),
                        rect: sprite
                            .and_then(|sprite| sprite.rect.map(source_rect_to_corners))
                            .or_else(|| visual.and_then(|visual| visual.rect)),
                        focused: focused.is_some(),
                    }
                },
            )
            .collect::<Vec<_>>();
        if !pending_characters.items.is_empty() {
            // Keep *only* each loading actor's committed appearance. Freezing
            // the whole stage here resurrects another actor that finished hiding.
            sprite_snapshots.extend(snapshot.sprites.extract_if(.., |sprite| loading(&sprite.id)));
        }
        sprite_snapshots.sort_by(|left, right| left.id.cmp(&right.id));
        snapshot.sprites = sprite_snapshots;
        changes.dirty.sprites = false;
        changes.dirty.sprite_entities = changes.sprite_entities.iter().collect();
        changes.dirty.alpha_materials = sprites.iter().filter_map(|(_, _, material, _, _, _, _, _)|
            material.map(|material| (material.0.id(), alpha_mask_materials.get(&material.0)
                .map(|material| (material.tint.w, material.opacity))))).collect();
        changes.dirty.multiply_materials = sprites.iter().filter_map(|(_, _, _, material, _, _, _, _)|
            material.map(|material| (material.0.id(), multiply_materials.get(&material.0)
                .map(|material| (material.tint.w, material.opacity))))).collect();
        wrote = true;
        }
    }
    if stage.pending_character_restore.is_empty() && pending_characters.items.is_empty() {
        if changes.dirty.character_metadata && snapshot.character_catalog_names != stage.character_catalog_names {
            snapshot.character_catalog_names = stage.character_catalog_names.clone();
            wrote = true;
        }
        if changes.dirty.placements {
        snapshot.character_rotations = placements
            .iter()
            .map(|(root, p, _)| {
                (
                    root.actor_id.clone(),
                    p.current.rotation.to_euler(EulerRot::XYZ).2.to_degrees(),
                )
            })
            .collect();
        changes.dirty.placements = false;
        changes.dirty.placement_entities = changes.placement_entities.iter().collect();
        wrote = true;
        }
        if changes.dirty.character_metadata
            && (snapshot.character_positions.len() != stage.character_positions.len()
                || stage.character_positions.iter().any(|(id, position)|
                    snapshot.character_positions.get(id) != Some(&[position.x, position.y])))
        {
        snapshot.character_positions = stage
            .character_positions
            .iter()
            .map(|(actor_id, position)| (actor_id.clone(), [position.x, position.y]))
            .collect();
        wrote = true;
        }
        changes.dirty.character_metadata = false;
    }
    if let Some(gltf_rt) = gltf_actors.as_deref() {
        for (actor_id, entry) in &gltf_rt.actors {
            let elapsed = entry.skeletal.primary_elapsed();
            let current_motion = entry.skeletal.current_motion().map(str::to_owned);
            if let Some(saved) = snapshot.actor_clip_motions.get_mut(actor_id) {
                if (saved.elapsed - elapsed).abs() > 0.05 {
                    saved.elapsed = elapsed;
                    wrote = true;
                }
                if current_motion.is_some() && saved.motion != current_motion && saved.one_shot.is_none() {
                    saved.motion = current_motion;
                    wrote = true;
                }
            }
        }
    }

    // Restoring an intro + loop track is a two-phase operation: the snapshot is
    // accepted first and the audio entity is spawned by `reconcile_restored_bgm`
    // on the next runtime tick. Keep the saved track intact during that gap.
    if stage.pending_bgm_restore.is_none() {
        let bgm = stage.bgm.and_then(|entity| bgms.get(entity).ok());
        let gain = stage.bgm.and_then(|entity| changes.main_gain.get(entity).ok())
            .map(|(fade, owner)| crate::state::AudioGainRamp::capture(fade, owner.0));
        if snapshot.bgm_gain != gain {
            snapshot.bgm_gain = gain;
            wrote = true;
        }
        let saved = snapshot.bgm.as_ref().map(|bgm| (bgm.path.as_str(), bgm.volume, bgm.looped));
        if saved != bgm.map(|bgm| (bgm.path.as_str(), bgm.volume, bgm.looped)) {
            snapshot.bgm = bgm.map(|bgm| AudioSnapshot {
                path: bgm.path.clone(), volume: bgm.volume, looped: bgm.looped,
            });
            wrote = true;
        }
    }
    // Pending channels and live channels are disjoint during reconciliation;
    // when both exist the live channel is authoritative, as in the old capture.
    let channel_count = stage.pending_music_restore.keys()
        .filter(|name| !stage.music_channels.get(*name).is_some_and(|entity| bgms.get(*entity).is_ok()))
        .count() + stage.music_channels.values().filter(|entity| bgms.get(**entity).is_ok()).count();
    let music_changed = snapshot.music_channels.len() != channel_count
        || stage.pending_music_restore.iter().any(|(name, pending)|
            !stage.music_channels.get(name).is_some_and(|entity| bgms.get(*entity).is_ok())
                && snapshot.music_channels.get(name) != Some(pending))
        || stage.music_channels.iter().any(|(name, entity)| bgms.get(*entity).is_ok_and(|bgm|
            snapshot.music_channels.get(name).map(|saved| (saved.path.as_str(), saved.volume, saved.looped))
                != Some((bgm.path.as_str(), bgm.volume, bgm.looped))));
    if music_changed {
        let mut channels = stage.pending_music_restore.clone();
        for (name, entity) in &stage.music_channels {
            if let Ok(bgm) = bgms.get(*entity) {
                channels.insert(name.clone(), AudioSnapshot {
                    path: bgm.path.clone(), volume: bgm.volume, looped: bgm.looped,
                });
            }
        }
        snapshot.music_channels = channels;
        wrote = true;
    }
    if let Ok((overlay_sprite, tween, pending)) = overlay.single() {
        let alpha = overlay_sprite.color.alpha();
        let mask = pending
            .map(|pending| pending.mask.as_ref())
            .unwrap_or(overlay_sprite.dissolve.as_ref());
        let [r, g, b, _] = overlay_sprite.color.to_srgba().to_u8_array();
        let color = [r, g, b];
        let target_color = pending.map_or(color, |pending| pending.color);
        let target = pending.map(|pending| pending.opacity)
            .or_else(|| tween.and_then(|tween| tween.to_alpha)).unwrap_or(alpha);
        let remaining = pending.map(|pending| pending.duration.unwrap_or_default())
            .or_else(|| tween.map(|tween| tween.timer.remaining())).unwrap_or_default();
        let changed = snapshot.overlay_alpha != alpha || snapshot.curtain.as_ref().is_none_or(|saved|
            saved.color != color || saved.target_color != target_color
                || saved.mask.as_deref() != mask.map(|mask| mask.path.as_str())
                || saved.softness != mask.map_or(0.0, |mask| mask.softness)
                || saved.target != target || saved.remaining != remaining);
        if changed {
            snapshot.overlay_alpha = alpha;
            snapshot.curtain = Some(crate::state::CurtainSnapshot {
                color,
                target_color,
                mask: mask.map(|mask| mask.path.clone()),
                softness: mask.map_or(0.0, |mask| mask.softness),
                target,
                remaining,
            });
            wrote = true;
        }
    } else if snapshot.curtain.is_some() || snapshot.overlay_alpha != 0.0 {
        snapshot.curtain = None;
        snapshot.overlay_alpha = 0.0;
        wrote = true;
    }

    let mode = match dialogue_state.effect.mode {
        DialogueTextEffectMode::Instant => "instant",
        DialogueTextEffectMode::TypewriterFade => "typewriter_fade",
        DialogueTextEffectMode::Wipe => "wipe",
    };
    if snapshot.text_effect.mode != mode || snapshot.text_effect.cps != dialogue_state.effect.cps
        || snapshot.text_effect.fade_seconds != dialogue_state.effect.fade_seconds
    {
        snapshot.text_effect = text_effect_snapshot(&dialogue_state.effect);
        wrote = true;
    }
    if wrote {
        shared_state.set_changed();
    }
}

pub(super) fn restore_scene_snapshot(
    commands: &mut Commands,
    asset_server: &AssetServer,
    stage: &mut StageState,
    dialogue_state: &mut DialogueState,
    choice_state: &mut SceneChoiceState,
    dialogue_root: &mut Query<&mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
    speaker_text: &mut Query<&mut Text, (With<SpeakerText>, Without<LineText>)>,
    line_text: &mut Query<&mut Text, (With<LineText>, Without<SpeakerText>)>,
    _user_settings: &UserSettings,
    snapshot: SceneSnapshot,
) {
    let snapshot = snapshot.into_data();
    let text_effect = snapshot.text_effect.clone();
    commands.insert_resource(snapshot.camera.views.clone());
    commands.insert_resource(snapshot.camera.timelines.clone());
    commands.insert_resource(crate::render::camera::CameraShakeState::restored(snapshot.camera.shake.is_some()));
    super::video_runtime::restore_movies(commands, snapshot.movies);
    super::story_loops::restore(commands, snapshot.story_loops);
    // Decoder instances are presentation state, never reusable across restores.
    commands.queue(|world: &mut World| {
        if let Some(mut hold) = world.get_resource_mut::<crate::input::touch_hold::TouchHold>() {
            hold.reset_playback();
        }
        let mut query = world.query_filtered::<Entity, With<super::video_pictures::VideoPicture>>();
        let entities: Vec<_> = query.iter(world).collect();
        for entity in entities {
            world.despawn(entity);
        }
        super::actor_dispatch::clear_multi_mode_actors_world(world);
    });
    let mut input_mode = snapshot.input_mode;
    input_mode.clamp_playback();
    dialogue_state.apply_input_mode(&input_mode);
    // A saved playback selection is retained; physical holds and timers are not.
    dialogue_state.fast_forward_held = false;
    dialogue_state.fast_forward_elapsed = 0.0;
    dialogue_state.auto_elapsed = 0.0;
    // Effective pacing is recomputed against restored modal/movie/focus state.
    commands.insert_resource(super::playback::FastForward::default());

    if let Some(background) = stage.background.take() {
        commands.entity(background).try_despawn();
    }
    if let Some(effect) = stage.screen_effect.take() {
        commands.entity(effect).try_despawn();
    }
    if let Some(transition) = stage.transition.take() {
        commands.entity(transition).try_despawn();
    }
    for (_, root) in stage.character_roots.drain() {
        commands.entity(root).try_despawn();
    }
    for (_, entity) in stage.sprites.drain() {
        commands.entity(entity).try_despawn();
    }
    stage.character_positions.clear();
    stage.character_rotations.clear();
    stage.character_catalog_names.clear();
    stage.character_active_parts.clear();
    stage.character_exiting = snapshot.actor_exits.keys().cloned().collect();
    stage.pending_character_restore = snapshot
        .sprites
        .iter()
        .filter(|sprite| sprite.id.starts_with("character::"))
        .cloned()
        .collect();
    if let Some(bgm) = stage.bgm.take() {
        commands.entity(bgm).try_despawn();
    }
    stage.pending_bgm_restore = snapshot.bgm.clone();
    stage.pending_bgm_gain = snapshot.bgm_gain.map(|gain| (gain, None));
    if let Some(entity) = stage.held_bgm.take() { commands.entity(entity).try_despawn(); }
    for (_, entity) in std::mem::take(&mut stage.held_music) { commands.entity(entity).try_despawn(); }
    for (_, entity) in std::mem::take(&mut stage.music_channels) {
        commands.entity(entity).try_despawn();
    }
    stage.pending_music_restore = snapshot.music_channels.clone();

    if let Some(background) = snapshot.background.as_ref() {
        stage.background = Some(
            commands
                .spawn((
                    BackgroundLayer {
                        path: background.path.clone(),
                    },
                    WorldSprite::from_image(crate::texture::load_static_image(
                        asset_server,
                        background.path.clone(),
                    )),
                    Transform::from_xyz(0.0, 0.0, STAGE_Z_BACKGROUND),
                ))
                .id(),
        );
    }

    for sprite in &snapshot.sprites {
        // Character parts are logical scene state, not plain sprites. A
        // dedicated reconciliation system rebuilds their child hierarchy and
        // mask/blend materials from the catalog on the next update.
        if sprite.id.starts_with("character::") {
            continue;
        }
        let mut entity_sprite = WorldSprite::from_image(crate::texture::load_static_image(
            asset_server,
            sprite.path.clone(),
        ));
        entity_sprite.color.set_alpha(sprite.alpha);
        entity_sprite.rect = sprite.rect.map(source_rect_from_corners);
        let entity = commands
            .spawn((
                SpriteActor {
                    id: sprite.id.clone(),
                    path: sprite.path.clone(),
                },
                entity_sprite,
                Visibility::Visible,
                Transform {
                    translation: Vec3::new(sprite.x, sprite.y, STAGE_Z_SPRITE + sprite.layer),
                    scale: Vec3::splat(sprite.scale),
                    ..default()
                },
            ))
            .id();
        if sprite.focused {
            commands
                .entity(entity)
                .try_insert((FocusedActorPart, focus_layer()));
        } else {
            commands.entity(entity).try_insert(scene_layer());
        }
        stage.sprites.insert(sprite.id.clone(), entity);
    }

    stage.character_rotations = snapshot
        .character_rotations
        .iter()
        .map(|(id, angle)| (id.clone(), *angle))
        .collect();
    stage.character_positions = snapshot
        .character_positions
        .iter()
        .map(|(actor_id, position)| (actor_id.clone(), Vec2::new(position[0], position[1])))
        .collect();
    stage.character_catalog_names = snapshot.character_catalog_names.clone();

    if let Some(overlay) = stage.overlay {
        commands.entity(overlay).remove::<(
            VisualTween,
            super::curtain::PendingCurtain,
            super::curtain::CurtainFailed,
        )>();
        commands.entity(overlay).insert(WorldSprite::from_color(
            snapshot
                .curtain
                .as_ref()
                .map_or(Color::BLACK, |curtain| {
                    Color::srgb_u8(curtain.color[0], curtain.color[1], curtain.color[2])
                })
                .with_alpha(snapshot.overlay_alpha),
            Vec2::new(6000.0, 6000.0),
        ));
        if let Some(curtain) = snapshot.curtain {
            let mask = curtain
                .mask
                .map(|path| crate::render::world_sprite::DissolveMask {
                    image: asset_server
                        .load_builder()
                        .with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
                            settings.is_srgb = false;
                            settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
                        })
                        .load(path.clone()),
                    path,
                    softness: curtain.softness,
                    canvas_size: Vec2::ONE,
                    reversed: false,
                });
            commands
                .entity(overlay)
                .insert(super::curtain::PendingCurtain {
                    color: curtain.target_color,
                    opacity: curtain.target,
                    duration: (!curtain.remaining.is_zero()).then_some(curtain.remaining),
                    mask,
                });
        }
    }

    match snapshot.dialogue {
        Some(dialogue) => {
            clear_dialogue_spans(commands, dialogue_state);
            if let Ok(mut visibility) = dialogue_root.single_mut() {
                *visibility = Visibility::Visible;
            }
            if let Ok(mut speaker) = speaker_text.single_mut() {
                **speaker = dialogue.speaker;
            }
            if let Ok(mut line) = line_text.single_mut() {
                **line = dialogue.text;
            }
        }
        None => {
            clear_dialogue_spans(commands, dialogue_state);
            if let Ok(mut visibility) = dialogue_root.single_mut() {
                *visibility = Visibility::Hidden;
            }
            if let Ok(mut speaker) = speaker_text.single_mut() {
                **speaker = String::new();
            }
            if let Ok(mut line) = line_text.single_mut() {
                **line = String::new();
            }
        }
    }

    dialogue_state.effect = dialogue_text_effect_from_snapshot(&text_effect);
    dialogue_state.speech.stop();
    dialogue_state.waiting = None;
    choice_state.waiting = None;
    choice_state.options.clear();
}

#[cfg(test)]
pub(super) use tests::restore_for_test;

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[derive(Resource, Default)]
    struct SceneNotifications(usize);

    fn observe_scene(scene: Res<SceneSharedState>, mut notifications: ResMut<SceneNotifications>) {
        if scene.is_changed() {
            notifications.0 += 1;
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<hiraku_video::VideoAsset>()
            .init_resource::<Assets<AlphaMaskMaterial>>()
            .init_resource::<Assets<MultiplyMaterial>>()
            .init_resource::<SceneSharedState>()
            .init_resource::<StageState>()
            .init_resource::<PendingMovieWaits>()
            .init_resource::<VideoPlayer>()
            .init_resource::<PendingCharacterShows>()
            .init_resource::<DialogueState>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<SceneNotifications>()
            .add_systems(Update, (sync_scene_snapshot, observe_scene).chain());
        app
    }

    fn sprite(app: &mut App, id: &str) -> Entity {
        let entity = app.world_mut().spawn((
            SpriteActor { id: id.into(), path: "fixture.png".into() },
            WorldSprite::from_color(Color::WHITE, Vec2::ONE),
            Transform::from_xyz(12.0, 34.0, STAGE_Z_SPRITE),
            Visibility::Visible,
        )).id();
        app.world_mut().resource_mut::<StageState>().sprites.insert(id.into(), entity);
        entity
    }

    #[derive(Resource)]
    struct RestoreScene(SceneSnapshot);

    pub(crate) fn restore_for_test(app: &mut App, snapshot: SceneSnapshot) {
        app.insert_resource(RestoreScene(snapshot));
        app.world_mut().run_system_once(restore).unwrap();
    }

    fn restore(
        mut commands: Commands,
        assets: Res<AssetServer>,
        mut stage: ResMut<StageState>,
        mut dialogue: ResMut<DialogueState>,
        mut choices: ResMut<SceneChoiceState>,
        mut roots: Query<&mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
        mut speakers: Query<&mut Text, (With<SpeakerText>, Without<LineText>)>,
        mut lines: Query<&mut Text, (With<LineText>, Without<SpeakerText>)>,
        restore: Res<RestoreScene>,
        mut shared: ResMut<SceneSharedState>,
    ) {
        shared.0 = restore.0.clone();
        restore_scene_snapshot(
            &mut commands, &assets, &mut stage, &mut dialogue, &mut choices,
            &mut roots, &mut speakers, &mut lines, &UserSettings::default(), restore.0.clone(),
        );
    }

    #[test]
    fn held_checkpoint_survives_live_changes_and_restores_independently() {
        let mut app = app();
        let entity = sprite(&mut app, "portrait");
        app.update();
        let checkpoint = crate::state::SaveGameData {
            scene: app.world().resource::<SceneSharedState>().0.clone(),
            ..default()
        };
        app.world_mut().get_mut::<Transform>(entity).unwrap().translation.x = 99.0;
        app.world_mut().get_mut::<WorldSprite>(entity).unwrap().color.set_alpha(0.25);
        app.update();
        assert_eq!(checkpoint.scene.sprites[0].x, 12.0);
        assert_eq!(checkpoint.scene.sprites[0].alpha, 1.0);
        assert_eq!(app.world().resource::<SceneSharedState>().0.sprites[0].x, 99.0);
        let encoded = hiraku_script::hson::to_string(&checkpoint.scene).unwrap();
        let restored: SceneSnapshot = hiraku_script::hson::from_str(&encoded).unwrap();
        restore_for_test(&mut app, restored);
        app.update();
        let live = &app.world().resource::<SceneSharedState>().0;
        assert_eq!(live.sprites[0].x, 12.0);
        assert_eq!(live.sprites[0].alpha, 1.0);
        let restored_entity = app.world().resource::<StageState>().sprites["portrait"];
        app.world_mut().get_mut::<Transform>(restored_entity).unwrap().translation.x = -7.0;
        app.update();
        assert_eq!(app.world().resource::<SceneSharedState>().0.sprites[0].x, -7.0);
        assert_eq!(checkpoint.scene.sprites[0].x, 12.0);
    }

    #[test]
    fn unchanged_sources_do_not_publish_scene_changes() {
        let mut app = app();
        sprite(&mut app, "portrait");
        app.update();
        let count = app.world().resource::<SceneNotifications>().0;
        for _ in 0..3 {
            // Even a resource deliberately marked changed must not fabricate
            // a saved scene change when its relevant values are unchanged.
            app.world_mut().resource_mut::<StageState>().set_changed();
            app.world_mut().resource_mut::<DialogueState>().set_changed();
            app.world_mut().resource_mut::<VideoPlayer>().set_changed();
            app.world_mut().spawn(Transform::default());
            app.update();
        }
        let unrelated = app.world_mut().spawn(Transform::default()).id();
        app.world_mut().despawn(unrelated);
        app.update();
        assert_eq!(app.world().resource::<SceneNotifications>().0, count);
    }

    #[test]
    fn material_focus_visibility_removals_and_restore_guards_reach_saved_scene() {
        let mut app = app();
        let material = app.world_mut().resource_mut::<Assets<MultiplyMaterial>>().add(MultiplyMaterial {
            sampling: UVec4::ZERO, texture: Handle::default(), tint: Vec4::ONE,
            rect: Vec4::ONE, opacity: 0.8,
        });
        let entity = app.world_mut().spawn((
            SpriteActor { id: "character::alice::body".into(), path: "body.png".into() },
            MeshMaterial3d(material.clone()), Transform::default(), Visibility::Visible,
        )).id();
        app.update();
        let held = app.world().resource::<SceneSharedState>().0.clone();
        app.world_mut().resource_mut::<Assets<MultiplyMaterial>>().get_mut(&material).unwrap().opacity = 0.3;
        app.world_mut().entity_mut(entity).insert(FocusedActorPart);
        app.world_mut().resource_mut::<StageState>().character_positions.insert("alice".into(), Vec2::new(5.0, 8.0));
        app.update();
        let live = &app.world().resource::<SceneSharedState>().0;
        assert_eq!(live.sprites[0].alpha, 0.3);
        assert!(live.sprites[0].focused);
        assert_eq!(live.character_positions["alice"], [5.0, 8.0]);
        assert_eq!(held.sprites[0].alpha, 0.8);
        assert!(!held.sprites[0].focused);
        app.world_mut().entity_mut(entity).remove::<FocusedActorPart>();
        app.update();
        assert!(!app.world().resource::<SceneSharedState>().0.sprites[0].focused);

        let saved = app.world().resource::<SceneSharedState>().0.sprites[0].clone();
        {
            let mut stage = app.world_mut().resource_mut::<StageState>();
            stage.pending_character_restore.push(saved);
            stage.pending_bgm_restore = Some(AudioSnapshot { path: "intro".into(), volume: 0.7, looped: true });
        }
        app.world_mut().resource_mut::<SceneSharedState>().0.bgm = Some(AudioSnapshot {
            path: "intro".into(), volume: 0.7, looped: true,
        });
        app.world_mut().despawn(entity);
        app.update();
        let live = &app.world().resource::<SceneSharedState>().0;
        assert_eq!(live.sprites.len(), 1);
        assert_eq!(live.bgm.as_ref().unwrap().path, "intro");
        app.world_mut().resource_mut::<StageState>().pending_character_restore.clear();
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.sprites.is_empty());

        let visible = sprite(&mut app, "portrait");
        app.update();
        app.world_mut().entity_mut(visible).insert(HideAfterTween);
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.sprites.is_empty());
        app.world_mut().entity_mut(visible).remove::<HideAfterTween>();
        app.update();
        assert_eq!(app.world().resource::<SceneSharedState>().0.sprites.len(), 1);
        *app.world_mut().get_mut::<Visibility>(visible).unwrap() = Visibility::Hidden;
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.sprites.is_empty());
        *app.world_mut().get_mut::<Visibility>(visible).unwrap() = Visibility::Visible;
        app.update();
        assert_eq!(app.world().resource::<SceneSharedState>().0.sprites.len(), 1);
        app.world_mut().despawn(visible);
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.sprites.is_empty());
        app.world_mut().resource_mut::<StageState>().character_positions.clear();
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.character_positions.is_empty());
        assert_eq!(held.sprites.len(), 1);

        let remaining = std::time::Duration::from_nanos(540_000_001);
        let overlay = app.world_mut().spawn((
            OverlayMarker,
            WorldSprite::from_color(Color::BLACK.with_alpha(0.4), Vec2::ONE),
            crate::scene::curtain::PendingCurtain {
                color: [255, 0, 0], opacity: 1.0, duration: Some(remaining), mask: None,
            },
        )).id();
        app.update();
        let curtain_checkpoint = app.world().resource::<SceneSharedState>().0.clone();
        assert_eq!(curtain_checkpoint.curtain.as_ref().unwrap().remaining, remaining);
        app.world_mut().get_mut::<crate::scene::curtain::PendingCurtain>(overlay).unwrap().duration =
            Some(std::time::Duration::from_nanos(123_000_001));
        app.update();
        assert_eq!(app.world().resource::<SceneSharedState>().0.curtain.as_ref().unwrap().remaining,
            std::time::Duration::from_nanos(123_000_001));
        assert_eq!(curtain_checkpoint.curtain.as_ref().unwrap().remaining, remaining);
        app.world_mut().despawn(overlay);
        app.update();
        assert!(app.world().resource::<SceneSharedState>().0.curtain.is_none());
    }
}
