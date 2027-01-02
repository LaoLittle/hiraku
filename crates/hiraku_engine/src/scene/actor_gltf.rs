//! 3D glTF Actor runtime (`bevy_gltf` + offscreen `Camera3d` RGBA composite +
//! `stage.place(actor, anchor)` 3D mounting + multi-slot `MorphWeights` / node
//! visibility interpolation + data-driven skeletal `AnimationPlayer` state machine).
//!
//! By default, each active 3D glTF actor renders on an isolated [`RenderLayers`]
//! layer into an offscreen RGBA [`Image`] target framed per `.hson` camera settings,
//! feeding directly into the actor's [`super::character_composite::CharacterGroup`]
//! so `.at()`, `.scale()`, `.rotation()`, `.offset()`, `.jitter()`, `.depth()`,
//! `.focus()`, `.tint()`, `.colorGrade()`, `.blur()`, `.dissolve()`, and `.clip()`
//! work identically to 2D sprites. When placed onto a 3D [`crate::stage`] via
//! `stage.place(actor, anchor)`, the 3D scene mounts directly at the stage anchor
//! on `stage::views::spatial_layer()`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use bevy::{
    animation::graph::AnimationNodeIndex,
    camera::{ClearColorConfig, RenderTarget, visibility::RenderLayers},
    ecs::system::SystemParam,
    gltf::Gltf,
    mesh::morph::{MeshMorphWeights, MorphWeights},
    prelude::*,
    world_serialization::{WorldAssetRoot, WorldInstance, WorldInstanceSpawner},
};

use crate::{
    character::{CharacterBlendMode, CharacterPartDefinition},
    render::{
        camera::{WorldCamera3d, focus_layer, new_canvas_target_image, scene_layer},
        character_part::CharacterPartVisual,
        world_sprite::WorldSprite,
    },
    scene::{
        AnimationState, FocusedActorPart, SceneSharedState, SpriteActor, StageState,
        actor_video::OffscreenLayerPool,
        character_composite::{CharacterGroup, LogicalCharacterPart},
        complete_missing_animation,
    },
    script::{animation::Easing, story::AnimationId},
};

pub(crate) const DEFAULT_GLTF_ENTRY_FADE: Duration = Duration::from_millis(120);
#[cfg(test)]
pub(crate) const DEFAULT_GLTF_FALLBACK_FADE: Duration = Duration::from_millis(180);

/// Camera and lighting framing settings for a 3D glTF actor's offscreen target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GltfCameraSpec {
    pub(crate) distance: f32,
    pub(crate) fov_deg: f32,
    pub(crate) look_at: [f32; 3],
    pub(crate) offset: [f32; 2],
    pub(crate) resolution: [u32; 2],
    pub(crate) light_intensity: f32,
}

impl Default for GltfCameraSpec {
    fn default() -> Self {
        Self {
            distance: 2.4,
            fov_deg: 35.0,
            look_at: [0.0, 1.0, 0.0],
            offset: [0.0, 0.0],
            resolution: [1024, 1024],
            light_intensity: 1.0,
        }
    }
}

impl GltfCameraSpec {
    pub(crate) fn clamped_resolution(&self) -> UVec2 {
        UVec2::new(
            self.resolution[0].clamp(64, 4096),
            self.resolution[1].clamp(64, 4096),
        )
    }

    pub(crate) fn camera_transform(&self) -> Transform {
        let look_at = Vec3::from_array(self.look_at);
        let dist = if self.distance.is_finite() && self.distance > 0.05 {
            self.distance
        } else {
            2.4
        };
        Transform::from_translation(look_at + Vec3::new(0.0, 0.0, dist))
            .looking_at(look_at, Vec3::Y)
    }

    pub(crate) fn camera_projection(&self) -> Projection {
        let fov = if self.fov_deg.is_finite() {
            self.fov_deg.clamp(5.0, 150.0)
        } else {
            35.0
        };
        let dist = self.distance.max(0.5);
        Projection::Perspective(PerspectiveProjection {
            fov: fov.to_radians(),
            near: 0.05,
            far: (dist * 25.0).max(50.0),
            ..default()
        })
    }

    pub(crate) fn effective_light_intensity(&self) -> f32 {
        if self.light_intensity.is_finite() && self.light_intensity >= 0.0 {
            self.light_intensity
        } else {
            1.0
        }
    }
}

/// Normalized pose definition for a 3D glTF actor (BlendShape weights + node toggles).
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GltfPoseSpec {
    pub(crate) slot: Option<usize>,
    pub(crate) morphs: BTreeMap<String, f32>,
    pub(crate) show_nodes: Vec<String>,
    pub(crate) hide_nodes: Vec<String>,
}

/// Composed morph weights and node visibility toggles across multiple active pose slots.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ComposedGltfPose {
    pub(crate) morphs: BTreeMap<String, f32>,
    pub(crate) node_visibility: BTreeMap<String, bool>,
}

/// Composes `selected_names` (preceded by `basis`) using slot replacement semantics:
/// a later pose in `Some(slot)` replaces any earlier pose in that same `Some(slot)`,
/// while poses in other slots and unslotted poses (`slot: None`) compose together.
#[cfg(test)]
pub(crate) fn compose_gltf_poses(
    poses: &BTreeMap<String, GltfPoseSpec>,
    basis: &[String],
    selected_names: &[String],
) -> Result<ComposedGltfPose, String> {
    let mut slotted = BTreeMap::<usize, String>::new();
    let mut unslotted = Vec::<String>::new();

    for name in basis.iter().chain(selected_names.iter()) {
        let Some(spec) = poses.get(name) else {
            return Err(format!("unknown 3D actor pose `{name}`"));
        };
        if let Some(slot) = spec.slot {
            slotted.insert(slot, name.clone());
        } else {
            unslotted.retain(|existing| existing != name);
            unslotted.push(name.clone());
        }
    }

    let mut composed = ComposedGltfPose::default();
    // Baseline: every declared morph target across all poses starts at 0.0 so switching
    // away from a slotted pose smoothly returns its previous morph targets to 0.0!
    for spec in poses.values() {
        for morph_name in spec.morphs.keys() {
            composed.morphs.entry(morph_name.clone()).or_insert(0.0);
        }
    }

    for pose_name in slotted.values().chain(unslotted.iter()) {
        if let Some(spec) = poses.get(pose_name) {
            for (morph_name, &weight) in &spec.morphs {
                composed
                    .morphs
                    .insert(morph_name.clone(), weight.clamp(0.0, 1.0));
            }
            for node in &spec.show_nodes {
                composed.node_visibility.insert(node.clone(), true);
            }
            for node in &spec.hide_nodes {
                composed.node_visibility.insert(node.clone(), false);
            }
        }
    }

    Ok(composed)
}

#[derive(Clone, Debug)]
struct MorphTween {
    from: BTreeMap<String, f32>,
    to: BTreeMap<String, f32>,
    elapsed: f32,
    duration: f32,
    easing: Easing,
    animation_id: Option<AnimationId>,
}

/// Live morph & node-visibility state for one 3D glTF actor.
#[derive(Clone, Debug, Default)]
pub(crate) struct GltfPoseState {
    pub(crate) current_morphs: BTreeMap<String, f32>,
    pub(crate) node_visibility: BTreeMap<String, bool>,
    tween: Option<MorphTween>,
}

impl GltfPoseState {
    pub(crate) fn apply_target(
        &mut self,
        target: ComposedGltfPose,
        duration: Duration,
        easing: Easing,
        immediate: bool,
        animation_id: Option<AnimationId>,
        completed: &mut Vec<AnimationId>,
    ) {
        if let Some(mut old) = self.tween.take()
            && let Some(id) = old.animation_id.take()
        {
            completed.push(id);
        }

        self.node_visibility = target.node_visibility;

        let secs = duration.as_secs_f32();
        if immediate || secs <= 0.0 || self.current_morphs == target.morphs {
            self.current_morphs = target.morphs;
            if let Some(id) = animation_id {
                completed.push(id);
            }
            return;
        }

        let mut from = self.current_morphs.clone();
        for key in target.morphs.keys() {
            from.entry(key.clone()).or_insert(0.0);
        }
        let mut to = target.morphs;
        for key in from.keys() {
            to.entry(key.clone()).or_insert(0.0);
        }

        self.tween = Some(MorphTween {
            from,
            to,
            elapsed: 0.0,
            duration: secs,
            easing,
            animation_id,
        });
    }

    pub(crate) fn tick(&mut self, delta_secs: f32, completed: &mut Vec<AnimationId>) -> bool {
        let Some(tween) = &mut self.tween else {
            return false;
        };
        tween.elapsed = (tween.elapsed + delta_secs.max(0.0)).min(tween.duration);
        let raw_t = if tween.duration > 0.0 {
            (tween.elapsed / tween.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let t = tween.easing.sample(raw_t);
        for (name, &to_val) in &tween.to {
            let from_val = tween.from.get(name).copied().unwrap_or(0.0);
            let value = (from_val + (to_val - from_val) * t).clamp(0.0, 1.0);
            self.current_morphs.insert(name.clone(), value);
        }
        if tween.elapsed >= tween.duration {
            if let Some(mut done) = self.tween.take() {
                self.current_morphs = done.to;
                if let Some(id) = done.animation_id.take() {
                    completed.push(id);
                }
            }
        }
        true
    }
}

/// Normalized skeletal motion specification for a 3D glTF actor.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GltfMotionSpec {
    pub(crate) id: String,
    pub(crate) clip_name: String,
    pub(crate) looped: bool,
    pub(crate) speed: f32,
}

/// Matched skeletal transition specification (`A -> T -> B`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GltfTransitionSpec {
    pub(crate) clip_name: String,
    pub(crate) entry_fade: Duration,
    pub(crate) exit_fade: Duration,
}

/// One weighted clip sample evaluated on Bevy's [`AnimationPlayer`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SkeletalTrackSample {
    pub(crate) clip_name: String,
    pub(crate) elapsed: f32,
    pub(crate) weight: f32,
}

#[derive(Clone, Debug)]
struct WeightedTrack {
    clip_name: String,
    elapsed: f32,
    speed: f32,
    looped: bool,
    base_weight: f32,
    weight: f32,
}

#[derive(Clone, Debug)]
struct SkeletalWeightBlend {
    elapsed: f32,
    duration: f32,
}

#[derive(Clone, Debug)]
struct QueuedAfterBridge {
    target: GltfMotionSpec,
    exit_fade: Duration,
    one_shot: bool,
    animation_id: Option<AnimationId>,
}

/// Pure, deterministic skeletal animation state machine driven on `StoryTime`.
#[derive(Clone, Debug, Default)]
pub(crate) struct GltfSkeletalMachine {
    current_motion: Option<String>,
    in_bridge_clip: bool,
    outgoing_tracks: Vec<WeightedTrack>,
    primary: Option<WeightedTrack>,
    blend: Option<SkeletalWeightBlend>,
    after_bridge: Option<QueuedAfterBridge>,
    completion_on_blend: Option<AnimationId>,
    completion_on_clip_end: Option<AnimationId>,
}

impl GltfSkeletalMachine {
    pub(crate) fn current_motion(&self) -> Option<&str> {
        if let Some(after) = &self.after_bridge {
            Some(after.target.id.as_str())
        } else {
            self.current_motion.as_deref()
        }
    }

    pub(crate) fn primary_elapsed(&self) -> f32 {
        self.primary.as_ref().map_or(0.0, |t| t.elapsed)
    }

    pub(crate) fn is_animating(&self) -> bool {
        self.blend.is_some()
            || self.after_bridge.is_some()
            || self.completion_on_clip_end.is_some()
            || self.primary.as_ref().is_some_and(|p| p.looped)
    }

    /// Restore a saved steady motion at `saved_elapsed` with weight `1.0` (zero T-pose flash).
    pub(crate) fn restore_immediate(&mut self, motion: GltfMotionSpec, saved_elapsed: f32) {
        self.outgoing_tracks.clear();
        self.blend = None;
        self.after_bridge = None;
        self.in_bridge_clip = false;
        self.completion_on_blend = None;
        self.completion_on_clip_end = None;
        self.current_motion = Some(motion.id);
        self.primary = Some(WeightedTrack {
            clip_name: motion.clip_name,
            elapsed: saved_elapsed.max(0.0),
            speed: if motion.speed.is_finite() && motion.speed > 0.0 {
                motion.speed
            } else {
                1.0
            },
            looped: motion.looped,
            base_weight: 1.0,
            weight: 1.0,
        });
    }

    pub(crate) fn stop_motion(&mut self, completed: &mut Vec<AnimationId>) {
        if let Some(after) = self.after_bridge.take()
            && let Some(id) = after.animation_id
        {
            completed.push(id);
        }
        if let Some(id) = self.completion_on_blend.take() {
            completed.push(id);
        }
        if let Some(id) = self.completion_on_clip_end.take() {
            completed.push(id);
        }
        self.blend = None;
        self.outgoing_tracks.clear();
        self.in_bridge_clip = false;
        if let Some(primary) = &mut self.primary {
            primary.looped = false;
            primary.speed = 0.0;
            primary.weight = 1.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_motion(
        &mut self,
        target: GltfMotionSpec,
        requested_fade: Option<Duration>,
        default_fade: Duration,
        matched_transition: Option<GltfTransitionSpec>,
        one_shot: bool,
        animation_id: Option<AnimationId>,
        completed: &mut Vec<AnimationId>,
    ) {
        let is_same_steady_loop = !one_shot
            && target.looped
            && self.current_motion.as_deref() == Some(target.id.as_str())
            && !self.in_bridge_clip
            && self.blend.is_none()
            && self.after_bridge.is_none()
            && self.completion_on_clip_end.is_none()
            && self.primary.is_some();
        if is_same_steady_loop {
            if let Some(id) = animation_id {
                completed.push(id);
            }
            return;
        }

        // Settle any superseded pending transition/play tokens.
        if let Some(mut after) = self.after_bridge.take()
            && let Some(id) = after.animation_id.take()
        {
            completed.push(id);
        }
        if let Some(id) = self.completion_on_blend.take() {
            completed.push(id);
        }
        if let Some(id) = self.completion_on_clip_end.take() {
            completed.push(id);
        }

        let explicit_instant_cut = requested_fade == Some(Duration::ZERO);
        let can_use_bridge = !explicit_instant_cut
            && self.primary.is_some()
            && !self.in_bridge_clip
            && self.blend.is_none();

        if can_use_bridge && let Some(bridge) = matched_transition {
            self.in_bridge_clip = true;
            self.start_blend_to_track(
                WeightedTrack {
                    clip_name: bridge.clip_name,
                    elapsed: 0.0,
                    speed: 1.0,
                    looped: false,
                    base_weight: 1.0,
                    weight: 1.0,
                },
                bridge.entry_fade,
            );
            self.after_bridge = Some(QueuedAfterBridge {
                target,
                exit_fade: bridge.exit_fade,
                one_shot,
                animation_id,
            });
            return;
        }

        let fade = if self.primary.is_none() || explicit_instant_cut {
            Duration::ZERO
        } else {
            requested_fade.unwrap_or(default_fade)
        };
        let speed = if target.speed.is_finite() && target.speed > 0.0 {
            target.speed
        } else {
            1.0
        };
        self.in_bridge_clip = false;
        self.current_motion = Some(target.id);
        self.start_blend_to_track(
            WeightedTrack {
                clip_name: target.clip_name,
                elapsed: 0.0,
                speed,
                looped: !one_shot && target.looped,
                base_weight: 1.0,
                weight: 1.0,
            },
            fade,
        );

        if one_shot {
            self.completion_on_clip_end = animation_id;
        } else if self.blend.is_none() {
            if let Some(id) = animation_id {
                completed.push(id);
            }
        } else {
            self.completion_on_blend = animation_id;
        }
    }

    fn start_blend_to_track(&mut self, mut next: WeightedTrack, fade: Duration) {
        let secs = fade.as_secs_f32();
        if secs <= 0.0 || self.primary.is_none() {
            self.outgoing_tracks.clear();
            self.blend = None;
            next.weight = 1.0;
            next.base_weight = 1.0;
            self.primary = Some(next);
            return;
        }

        // Snapshot current live weights as the outgoing base weights so mid-blend
        // interruptions preserve `sum(weights) == 1.0` with zero bone snapping!
        let mut active_outgoing = Vec::new();
        for mut track in self.outgoing_tracks.drain(..) {
            if track.weight > 1e-4 {
                track.base_weight = track.weight;
                active_outgoing.push(track);
            }
        }
        if let Some(mut prev) = self.primary.take()
            && prev.weight > 1e-4
        {
            prev.base_weight = prev.weight;
            active_outgoing.push(prev);
        }

        // Normalize outgoing base weights to sum to 1.0.
        let sum: f32 = active_outgoing.iter().map(|t| t.base_weight).sum();
        if sum > 1e-5 {
            for track in &mut active_outgoing {
                track.base_weight /= sum;
                track.weight = track.base_weight;
            }
            next.weight = 0.0;
            next.base_weight = 1.0;
            self.outgoing_tracks = active_outgoing;
            self.primary = Some(next);
            self.blend = Some(SkeletalWeightBlend {
                elapsed: 0.0,
                duration: secs,
            });
        } else {
            next.weight = 1.0;
            next.base_weight = 1.0;
            self.outgoing_tracks.clear();
            self.primary = Some(next);
            self.blend = None;
        }
    }

    /// Advance track clocks and blend weights using `clip_duration(clip_name)`.
    pub(crate) fn tick(
        &mut self,
        delta_secs: f32,
        mut clip_duration: impl FnMut(&str) -> Option<f32>,
        completed: &mut Vec<AnimationId>,
    ) {
        let dt = delta_secs.max(0.0);

        for track in &mut self.outgoing_tracks {
            advance_track(track, dt, clip_duration(&track.clip_name));
        }
        let mut primary_finished = false;
        let mut primary_remaining = None;
        if let Some(primary) = &mut self.primary {
            let dur = clip_duration(&primary.clip_name);
            primary_finished = advance_track(primary, dt, dur);
            if let Some(d) = dur {
                primary_remaining = Some((d - primary.elapsed).max(0.0));
            }
        }

        // Advance active weight crossfade.
        if let Some(blend) = &mut self.blend {
            blend.elapsed = (blend.elapsed + dt).min(blend.duration);
            let p = if blend.duration > 0.0 {
                (blend.elapsed / blend.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let out_scale = 1.0 - p;
            for track in &mut self.outgoing_tracks {
                track.weight = track.base_weight * out_scale;
            }
            if let Some(primary) = &mut self.primary {
                primary.weight = p;
            }
            if blend.elapsed >= blend.duration {
                self.blend = None;
                self.outgoing_tracks.clear();
                if let Some(primary) = &mut self.primary {
                    primary.weight = 1.0;
                }
                if let Some(id) = self.completion_on_blend.take() {
                    completed.push(id);
                }
            }
        }

        // Check bridge transition clip `T -> B` handoff (either when entering `exit_fade`
        // window at the tail of `T` or when `T` finishes).
        let trigger_after_bridge = if let Some(after) = &self.after_bridge {
            let exit_secs = after.exit_fade.as_secs_f32();
            primary_finished
                || (self.blend.is_none()
                    && exit_secs > 0.0
                    && primary_remaining.is_some_and(|rem| rem <= exit_secs))
        } else {
            false
        };

        if trigger_after_bridge
            && let Some(after) = self.after_bridge.take()
        {
            self.in_bridge_clip = false;
            let speed = if after.target.speed.is_finite() && after.target.speed > 0.0 {
                after.target.speed
            } else {
                1.0
            };
            self.current_motion = Some(after.target.id);
            self.start_blend_to_track(
                WeightedTrack {
                    clip_name: after.target.clip_name,
                    elapsed: 0.0,
                    speed,
                    looped: !after.one_shot && after.target.looped,
                    base_weight: 1.0,
                    weight: 1.0,
                },
                after.exit_fade,
            );
            if after.one_shot {
                self.completion_on_clip_end = after.animation_id;
            } else if self.blend.is_none() {
                if let Some(id) = after.animation_id {
                    completed.push(id);
                }
            } else {
                self.completion_on_blend = after.animation_id;
            }
        } else if primary_finished
            && self.blend.is_none()
            && let Some(id) = self.completion_on_clip_end.take()
        {
            completed.push(id);
        }
    }

    pub(crate) fn samples(&self) -> Vec<SkeletalTrackSample> {
        let mut combined = BTreeMap::<String, (f32, f32)>::new();
        for track in self.outgoing_tracks.iter().chain(self.primary.iter()) {
            if track.weight <= 1e-5 {
                continue;
            }
            // If two tracks reference the exact same AnimationNodeIndex, keep the
            // higher-weight sample's seek_time and sum their weights.
            match combined.get_mut(&track.clip_name) {
                Some((existing_elapsed, existing_weight)) => {
                    if track.weight >= *existing_weight {
                        *existing_elapsed = track.elapsed;
                    }
                    *existing_weight += track.weight;
                }
                None => {
                    combined.insert(track.clip_name.clone(), (track.elapsed, track.weight));
                }
            }
        }
        combined
            .into_iter()
            .map(|(clip_name, (elapsed, weight))| SkeletalTrackSample {
                clip_name,
                elapsed,
                weight,
            })
            .collect()
    }
}

fn advance_track(track: &mut WeightedTrack, dt: f32, duration: Option<f32>) -> bool {
    let Some(dur) = duration else {
        track.elapsed += dt * track.speed;
        return false;
    };
    if dur <= 0.0 {
        track.elapsed = 0.0;
        return !track.looped;
    }
    if track.looped {
        track.elapsed = (track.elapsed + dt * track.speed).rem_euclid(dur);
        false
    } else {
        track.elapsed = (track.elapsed + dt * track.speed).min(dur);
        track.elapsed >= dur
    }
}

#[derive(Component)]
pub(crate) struct GltfActorCamera;

#[derive(Component)]
pub(crate) struct GltfActorLight;

#[derive(Component)]
pub(crate) struct GltfDecoratedSurface {
    pub(crate) actor_id: String,
    pub(crate) on_spatial_stage: bool,
}

pub(crate) struct GltfActorEntry {
    pub(crate) model_path: String,
    pub(crate) gltf_handle: Handle<Gltf>,
    pub(crate) camera_spec: GltfCameraSpec,
    pub(crate) shading: crate::toon::GltfShadingConfig,
    pub(crate) layer_index: usize,
    pub(crate) render_layers: RenderLayers,
    pub(crate) target_image: Handle<Image>,
    pub(crate) offscreen_root: Entity,
    pub(crate) scene_holder: Entity,
    pub(crate) camera_entity: Entity,
    pub(crate) key_light: Entity,
    pub(crate) rim_light: Entity,
    pub(crate) surface_part: Entity,
    pub(crate) surface_part_id: String,
    pub(crate) spawned_scene: bool,
    pub(crate) instance_ready: bool,
    pub(crate) posed_once: bool,
    pub(crate) handoff_generation: Option<u64>,
    pub(crate) revealed: bool,
    pub(crate) mounted_on_stage: bool,
    pub(crate) pending_reveal_fade: Option<Duration>,
    pub(crate) pending_reveal_animation: Option<AnimationId>,
    pub(crate) graph_handle: Option<Handle<AnimationGraph>>,
    pub(crate) clip_nodes: HashMap<String, (AnimationNodeIndex, Handle<AnimationClip>)>,
    pub(crate) graph_installed_on: HashSet<Entity>,
    pub(crate) pose_state: GltfPoseState,
    pub(crate) skeletal: GltfSkeletalMachine,
}

#[derive(Resource, Default)]
pub(crate) struct GltfActorRuntime {
    pub(crate) actors: BTreeMap<String, GltfActorEntry>,
}

impl GltfActorRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_actor(
        &mut self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        images: &mut Assets<Image>,
        layer_pool: &mut OffscreenLayerPool,
        stage: &mut StageState,
        actor_id: &str,
        root: Entity,
        model_path: &str,
        completed: &mut Vec<AnimationId>,
        camera_spec: GltfCameraSpec,
        shading: crate::toon::GltfShadingConfig,
        scale: f32,
        position: Vec2,
        focused: bool,
        primary_camera_order: isize,
    ) -> &mut GltfActorEntry {
        let model_changed = self
            .actors
            .get(actor_id)
            .is_some_and(|existing| existing.model_path != model_path);
        if model_changed {
            self.remove_actor(actor_id, commands, layer_pool, stage, completed);
        }

        if !self.actors.contains_key(actor_id) {
            let (layer_index, render_layers) = layer_pool.acquire();
            let res = camera_spec.clamped_resolution();
            let target_image = images.add(new_canvas_target_image(res.x, res.y));

            let offscreen_root = commands
                .spawn((Transform::default(), Visibility::Visible))
                .id();
            let scene_holder = commands
                .spawn((
                    Transform::default(),
                    Visibility::Visible,
                    ChildOf(offscreen_root),
                ))
                .id();
            if let crate::toon::GltfShadingConfig::Toon(toon_cfg) = &shading {
                commands
                    .entity(scene_holder)
                    .insert(crate::toon::ToonSurfaceRoot(toon_cfg.clone()));
            }

            let intensity = camera_spec.effective_light_intensity();
            let (ambient_scale, key_scale, rim_scale) = if shading.is_toon() {
                (220.0, 2050.0, 500.0)
            } else {
                (280.0, 2300.0, 650.0)
            };
            let look_at = Vec3::from_array(camera_spec.look_at);

            let camera_entity = commands
                .spawn((
                    GltfActorCamera,
                    Camera3d::default(),
                    bevy::core_pipeline::tonemapping::Tonemapping::None,
                    bevy::core_pipeline::tonemapping::DebandDither::Disabled,
                    camera_spec.camera_projection(),
                    Camera {
                        order: primary_camera_order - 20 - (layer_index as isize),
                        is_active: true,
                        clear_color: ClearColorConfig::Custom(Color::NONE),
                        ..default()
                    },
                    AmbientLight {
                        color: Color::WHITE,
                        brightness: ambient_scale * intensity,
                        ..default()
                    },
                    RenderTarget::Image(target_image.clone().into()),
                    camera_spec.camera_transform(),
                    render_layers.clone(),
                    ChildOf(offscreen_root),
                ))
                .id();

            let key_light = commands
                .spawn((
                    GltfActorLight,
                    DirectionalLight {
                        color: Color::srgb(1.0, 0.99, 0.97),
                        illuminance: key_scale * intensity,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_xyz(1.6, 2.4, 3.0).looking_at(look_at, Vec3::Y),
                    render_layers.clone(),
                    ChildOf(offscreen_root),
                ))
                .id();

            let rim_light = commands
                .spawn((
                    GltfActorLight,
                    DirectionalLight {
                        color: Color::srgb(0.92, 0.95, 1.0),
                        illuminance: rim_scale * intensity,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_xyz(-2.0, 1.8, 1.4).looking_at(look_at, Vec3::Y),
                    render_layers.clone(),
                    ChildOf(offscreen_root),
                ))
                .id();

            let offset = Vec2::from_array(camera_spec.offset);
            let rect = [0.0, 0.0, res.x as f32, res.y as f32];
            let part_def = CharacterPartDefinition {
                id: "__gltf_surface".into(),
                slot: Some(0),
                path: "__gltf_target".into(),
                pack_source: false,
                offset,
                layer: 0.0,
                rect: Some(rect),
                mask: None,
                blend: CharacterBlendMode::Normal,
                color: [255, 255, 255, 255],
            };
            let surface_part_id = super::character::character_part_id(actor_id, &part_def);
            let mut sprite = WorldSprite::from_image(target_image.clone())
                .with_rect(Some(super::character::source_rect_from_corners(rect)));
            sprite.color = Color::WHITE;
            let surface_part = commands
                .spawn((
                    SpriteActor {
                        id: surface_part_id.clone(),
                        path: part_def.path.clone(),
                    },
                    sprite,
                    CharacterPartVisual {
                        base_alpha: 1.0,
                        rect: Some(rect),
                    },
                    LogicalCharacterPart(part_def, None),
                    Visibility::Hidden,
                    Transform {
                        translation: Vec3::new(
                            position.x + offset.x * scale,
                            position.y + offset.y * scale,
                            super::STAGE_Z_SPRITE,
                        ),
                        scale: Vec3::splat(scale),
                        ..default()
                    },
                ))
                .id();
            commands.entity(root).add_child(surface_part);
            if focused {
                commands
                    .entity(surface_part)
                    .try_insert((FocusedActorPart, focus_layer()));
            } else {
                commands.entity(surface_part).try_insert(scene_layer());
            }
            stage.sprites.insert(surface_part_id.clone(), surface_part);

            let gltf_handle: Handle<Gltf> = asset_server.load(model_path.to_owned());

            self.actors.insert(
                actor_id.to_owned(),
                GltfActorEntry {
                    model_path: model_path.to_owned(),
                    gltf_handle,
                    camera_spec,
                    shading,
                    layer_index,
                    render_layers,
                    target_image,
                    offscreen_root,
                    scene_holder,
                    camera_entity,
                    key_light,
                    rim_light,
                    surface_part,
                    surface_part_id,
                    spawned_scene: false,
                    instance_ready: false,
                    posed_once: false,
                    handoff_generation: None,
                    revealed: false,
                    mounted_on_stage: false,
                    pending_reveal_fade: None,
                    pending_reveal_animation: None,
                    graph_handle: None,
                    clip_nodes: HashMap::new(),
                    graph_installed_on: HashSet::new(),
                    pose_state: GltfPoseState::default(),
                    skeletal: GltfSkeletalMachine::default(),
                },
            );
        } else if let Some(entry) = self.actors.get_mut(actor_id) {
            entry.camera_spec = camera_spec;
            if entry.shading != shading {
                entry.shading = shading.clone();
                match &entry.shading {
                    crate::toon::GltfShadingConfig::Toon(toon_cfg) => {
                        commands
                            .entity(entry.scene_holder)
                            .try_insert(crate::toon::ToonSurfaceRoot(toon_cfg.clone()));
                    }
                    crate::toon::GltfShadingConfig::Pbr => {
                        commands
                            .entity(entry.scene_holder)
                            .try_remove::<crate::toon::ToonSurfaceRoot>();
                    }
                }
            }
            if focused {
                commands
                    .entity(entry.surface_part)
                    .try_insert((FocusedActorPart, focus_layer()));
            } else {
                commands
                    .entity(entry.surface_part)
                    .try_remove::<FocusedActorPart>()
                    .try_insert(scene_layer());
            }
        }

        match self.actors.get_mut(actor_id) {
            Some(entry) => entry,
            None => unreachable!("gltf actor entry was just ensured"),
        }
    }

    pub(crate) fn remove_actor(
        &mut self,
        actor_id: &str,
        commands: &mut Commands,
        layer_pool: &mut OffscreenLayerPool,
        stage: &mut StageState,
        owners: &mut impl Extend<AnimationId>,
    ) {
        let Some(mut entry) = self.actors.remove(actor_id) else {
            return;
        };
        let mut completed = Vec::new();
        entry.skeletal.stop_motion(&mut completed);
        entry.pose_state.apply_target(
            ComposedGltfPose::default(),
            Duration::ZERO,
            Easing::Linear,
            true,
            None,
            &mut completed,
        );
        owners.extend(completed);
        owners.extend(entry.pending_reveal_animation.take());
        commands.entity(entry.offscreen_root).try_despawn();
        if stage.sprites.get(&entry.surface_part_id) == Some(&entry.surface_part) {
            stage.sprites.remove(&entry.surface_part_id);
        }
        commands.entity(entry.surface_part).try_despawn();
        layer_pool.release(entry.layer_index);
    }

    pub(crate) fn clear_all(
        &mut self,
        commands: &mut Commands,
        layer_pool: &mut OffscreenLayerPool,
        stage: &mut StageState,
        animations: &mut AnimationState,
    ) {
        let ids: Vec<String> = self.actors.keys().cloned().collect();
        for id in ids {
            self.remove_actor(&id, commands, layer_pool, stage, &mut animations.completed);
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct GltfSyncAssets<'w> {
    asset_server: Res<'w, AssetServer>,
    gltfs: Option<Res<'w, Assets<Gltf>>>,
    clips: Option<Res<'w, Assets<AnimationClip>>>,
    graphs: Option<ResMut<'w, Assets<AnimationGraph>>>,
    meshes: Res<'w, Assets<Mesh>>,
    images: ResMut<'w, Assets<Image>>,
    device: Option<Res<'w, bevy::render::renderer::RenderDevice>>,
    spawner: Option<Res<'w, WorldInstanceSpawner>>,
}

#[derive(SystemParam)]
pub(crate) struct GltfSyncRigQueries<'w, 's> {
    instances: Query<'w, 's, (&'static WorldInstance, &'static ChildOf)>,
    parents: Query<'w, 's, &'static ChildOf>,
    groups: Query<
        'w,
        's,
        (
            &'static CharacterGroup,
            Option<&'static super::character::ActorPlacement>,
        ),
    >,
    cameras: Query<
        'w,
        's,
        (
            &'static mut Camera,
            &'static mut Transform,
            &'static mut Projection,
            &'static mut AmbientLight,
            &'static mut bevy::core_pipeline::tonemapping::Tonemapping,
            &'static mut bevy::core_pipeline::tonemapping::DebandDither,
            Has<bevy::camera::Hdr>,
        ),
        (
            With<GltfActorCamera>,
            Without<GltfActorLight>,
            Without<LogicalCharacterPart>,
        ),
    >,
    actor_lights: Query<
        'w,
        's,
        (
            &'static mut DirectionalLight,
            &'static mut Transform,
            &'static mut Visibility,
        ),
        (
            With<GltfActorLight>,
            Without<GltfActorCamera>,
            Without<LogicalCharacterPart>,
        ),
    >,
    primary_camera: Query<'w, 's, &'static Camera, (With<WorldCamera3d>, Without<GltfActorCamera>)>,
    surface_parts: Query<
        'w,
        's,
        (
            &'static mut LogicalCharacterPart,
            &'static mut WorldSprite,
            &'static mut Visibility,
        ),
        (Without<GltfActorCamera>, Without<GltfActorLight>),
    >,
    holder_transforms: Query<
        'w,
        's,
        (&'static mut Transform, &'static mut Visibility),
        (
            Without<GltfActorCamera>,
            Without<GltfActorLight>,
            Without<LogicalCharacterPart>,
        ),
    >,
}

#[derive(SystemParam)]
pub(crate) struct GltfSyncModelQueries<'w, 's> {
    renderables: Query<
        'w,
        's,
        (Entity, Option<&'static GltfDecoratedSurface>),
        Or<(
            With<Mesh3d>,
            With<PointLight>,
            With<SpotLight>,
            With<DirectionalLight>,
        )>,
    >,
    named_nodes: Query<'w, 's, (Entity, &'static Name)>,
    morph_nodes: Query<'w, 's, (Entity, &'static mut MorphWeights)>,
    mesh_morphs: Query<'w, 's, (Entity, &'static Mesh3d, &'static mut MeshMorphWeights)>,
    anim_players: Query<'w, 's, (Entity, &'static mut AnimationPlayer)>,
}

/// Runs in `PostUpdate` BEFORE `bevy::app::AnimationSystems` and BEFORE
/// `super::character_composite` (`compose_groups`) so newly spawned or restored
/// 3D glTF actors apply their exact skeletal frame and morph weights before the
/// very first skinning / transform propagation pass (eliminating T-pose flashes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_gltf_actors(
    mut commands: Commands,
    mut stage_redraw: crate::stage::redraw::StageRedraw,
    time: crate::scene::playback::StoryTime,
    mut assets: GltfSyncAssets,
    shared: Res<SceneSharedState>,
    spatial: Option<Res<crate::stage::runtime::StageRuntime>>,
    rendering: Option<Res<crate::RenderingSettings>>,
    mut runtime: ResMut<GltfActorRuntime>,
    mut layer_pool: ResMut<OffscreenLayerPool>,
    mut stage: ResMut<StageState>,
    mut animations: ResMut<AnimationState>,
    mut rig: GltfSyncRigQueries,
    mut model: GltfSyncModelQueries,
) {
    if runtime.actors.is_empty() {
        return;
    }

    let primary_order = rig.primary_camera.single().map_or(-1, |c| c.order);
    let has_gpu = assets.device.is_some();
    let render_settings = rendering.as_deref().copied().unwrap_or_default();
    let target_tonemapping = render_settings.bevy_tonemapping();
    let target_dither = render_settings.bevy_deband_dither();
    let anim_dt = time.delta_secs();
    let trans_dt = time.transition_delta().as_secs_f32();

    // Retire finished hidden actors.
    let retired: Vec<String> = runtime
        .actors
        .keys()
        .filter(|actor_id| {
            !stage.character_active_parts.contains_key(*actor_id)
                && !stage.character_exiting.contains(*actor_id)
        })
        .cloned()
        .collect();
    for actor_id in retired {
        runtime.remove_actor(
            &actor_id,
            &mut commands,
            &mut layer_pool,
            &mut stage,
            &mut animations.completed,
        );
    }

    for (actor_id, entry) in &mut runtime.actors {
        // 1. Check asset load failure while waiting to spawn the scene so an invalid
        //    `.glb` path never stalls `.await()`.
        if !entry.spawned_scene
            && matches!(
                assets.asset_server.load_state(entry.gltf_handle.id()),
                bevy::asset::LoadState::Failed(_)
            )
        {
            bevy::log::warn!(
                "failed to load 3D glTF model `{}` for actor `{}`",
                entry.model_path,
                actor_id
            );
            complete_missing_animation(&mut animations, entry.pending_reveal_animation.take());
            entry.revealed = true;
            continue;
        }

        // 2. Keep camera framing & target resolution synced (supports live Character Preview edits!).
        let desired_res = entry.camera_spec.clamped_resolution();
        if let Some(img) = assets.images.get(&entry.target_image)
            && img.size() != desired_res
            && let Some(mut img_mut) = assets.images.get_mut(&entry.target_image)
        {
            let mut extent = img_mut.texture_descriptor.size;
            extent.width = desired_res.x;
            extent.height = desired_res.y;
            img_mut.resize(extent);
            let rect = [0.0, 0.0, desired_res.x as f32, desired_res.y as f32];
            if let Ok((mut part, mut sprite, _)) = rig.surface_parts.get_mut(entry.surface_part) {
                part.0.rect = Some(rect);
                part.0.offset = Vec2::from_array(entry.camera_spec.offset);
                sprite.rect = Some(super::character::source_rect_from_corners(rect));
            }
            stage_redraw.request();
        }

        // Determine if `stage.place(actor, anchor)` mounts this 3D actor directly onto a 3D Stage!
        let stage_anchor_transform = shared
            .0
            .spatial_stage
            .as_ref()
            .and_then(|s| s.actors.get(actor_id))
            .and_then(|anchor_name| {
                let rt = spatial.as_ref()?;
                let state = shared.0.spatial_stage.as_ref()?;
                if !rt.ready(state) {
                    return None;
                }
                rt.definition.as_ref()?.anchor(anchor_name).ok()
            });
        let mount_in_3d_stage = stage_anchor_transform.is_some();
        if entry.mounted_on_stage != mount_in_3d_stage {
            entry.mounted_on_stage = mount_in_3d_stage;
            stage_redraw.request();
        }

        let intensity = entry.camera_spec.effective_light_intensity();
        let hdr_tonemapped = !matches!(
            render_settings.tonemapping,
            crate::TonemappingMode::None
        );
        let (ambient_scale, key_scale, rim_scale) = match (entry.shading.is_toon(), hdr_tonemapped) {
            (true, true) => (135.0, 3400.0, 900.0),
            (false, true) => (180.0, 3800.0, 1050.0),
            (true, false) => (220.0, 2050.0, 500.0),
            (false, false) => (280.0, 2300.0, 650.0),
        };
        let look_at = Vec3::from_array(entry.camera_spec.look_at);
        if let Ok((
            mut cam,
            mut cam_tf,
            mut proj,
            mut ambient,
            mut current_tonemapping,
            mut current_dither,
            has_hdr,
        )) = rig.cameras.get_mut(entry.camera_entity)
        {
            if *current_tonemapping != target_tonemapping {
                *current_tonemapping = target_tonemapping;
                stage_redraw.request();
            }
            if *current_dither != target_dither {
                *current_dither = target_dither;
                stage_redraw.request();
            }
            if has_hdr != render_settings.hdr {
                if render_settings.hdr {
                    commands
                        .entity(entry.camera_entity)
                        .insert(bevy::camera::Hdr);
                } else {
                    commands
                        .entity(entry.camera_entity)
                        .remove::<bevy::camera::Hdr>();
                }
                stage_redraw.request();
            }
            let desired_order = primary_order - 20 - (entry.layer_index as isize);
            if cam.order != desired_order {
                cam.order = desired_order;
            }
            let cam_active = !mount_in_3d_stage;
            if cam.is_active != cam_active {
                cam.is_active = cam_active;
                stage_redraw.request();
            }
            let next_tf = entry.camera_spec.camera_transform();
            if *cam_tf != next_tf {
                *cam_tf = next_tf;
                stage_redraw.request();
            }
            let next_proj = entry.camera_spec.camera_projection();
            *proj = next_proj;
            let desired_brightness = ambient_scale * intensity;
            if (ambient.brightness - desired_brightness).abs() > 0.1 {
                ambient.brightness = desired_brightness;
                stage_redraw.request();
            }
        }
        if let Ok((mut light, mut tf, mut vis)) = rig.actor_lights.get_mut(entry.key_light) {
            light.illuminance = key_scale * intensity;
            *tf = Transform::from_xyz(1.6, 2.4, 3.0).looking_at(look_at, Vec3::Y);
            *vis = if mount_in_3d_stage {
                Visibility::Hidden
            } else {
                Visibility::Visible
            };
        }
        if let Ok((mut light, mut tf, mut vis)) = rig.actor_lights.get_mut(entry.rim_light) {
            light.illuminance = rim_scale * intensity;
            *tf = Transform::from_xyz(-2.0, 1.8, 1.4).looking_at(look_at, Vec3::Y);
            *vis = if mount_in_3d_stage {
                Visibility::Hidden
            } else {
                Visibility::Visible
            };
        }

        // 3. Spawn WorldAssetRoot & build AnimationGraph once Gltf asset finishes loading.
        if !entry.spawned_scene {
            stage_redraw.request();
            if !assets
                .asset_server
                .is_loaded_with_dependencies(entry.gltf_handle.id())
            {
                continue;
            }
            let Some(gltf_assets) = assets.gltfs.as_ref() else {
                continue;
            };
            let Some(gltf) = gltf_assets.get(&entry.gltf_handle) else {
                continue;
            };
            let Some(scene_handle) = gltf
                .default_scene
                .clone()
                .or_else(|| gltf.scenes.first().cloned())
            else {
                bevy::log::warn!(
                    "3D glTF model `{}` for actor `{}` contains no scenes",
                    entry.model_path,
                    actor_id
                );
                complete_missing_animation(&mut animations, entry.pending_reveal_animation.take());
                entry.spawned_scene = true;
                entry.revealed = true;
                continue;
            };

            commands
                .entity(entry.scene_holder)
                .with_children(|children| {
                    children.spawn(WorldAssetRoot(scene_handle));
                });

            if let Some(graphs_mut) = assets.graphs.as_mut() {
                let mut graph = AnimationGraph::new();
                let mut clip_nodes = HashMap::new();
                for (name, clip_handle) in &gltf.named_animations {
                    let node = graph.add_clip(clip_handle.clone(), 1.0, graph.root);
                    clip_nodes.insert(name.as_ref().to_owned(), (node, clip_handle.clone()));
                }
                for (index, clip_handle) in gltf.animations.iter().enumerate() {
                    let fallback = format!("Animation{index}");
                    clip_nodes.entry(fallback).or_insert_with(|| {
                        let node = graph.add_clip(clip_handle.clone(), 1.0, graph.root);
                        (node, clip_handle.clone())
                    });
                }
                entry.graph_handle = Some(graphs_mut.add(graph));
                entry.clip_nodes = clip_nodes;
            }
            entry.spawned_scene = true;
        }

        // 4. Wait until WorldInstanceSpawner has instantiated the hierarchy.
        if !entry.instance_ready {
            stage_redraw.request();
            let ready = match assets.spawner.as_ref() {
                Some(spawner) => rig.instances.iter().any(|(instance, parent)| {
                    parent.parent() == entry.scene_holder && spawner.instance_is_ready(**instance)
                }),
                None => !has_gpu,
            };
            if !ready {
                continue;
            }
            entry.instance_ready = true;
        }

        // 5. Decorate all spawned mesh/light descendants with the active RenderLayers
        //    (either `entry.render_layers` for offscreen compositing or `spatial_layer()`
        //    when mounted on a 3D Stage via `stage.place(actor, anchor)`).
        let target_layer = if mount_in_3d_stage {
            crate::stage::views::spatial_layer()
        } else {
            entry.render_layers.clone()
        };
        for (entity, decorated) in &model.renderables {
            if entity == entry.key_light || entity == entry.rim_light {
                continue;
            }
            let needs_layer = match decorated {
                Some(dec) if dec.actor_id == *actor_id => dec.on_spatial_stage != mount_in_3d_stage,
                _ => rig
                    .parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == entry.scene_holder),
            };
            if needs_layer {
                commands.entity(entity).try_insert((
                    target_layer.clone(),
                    GltfDecoratedSurface {
                        actor_id: actor_id.clone(),
                        on_spatial_stage: mount_in_3d_stage,
                    },
                ));
                stage_redraw.request();
            }
        }

        // Update 3D scene holder transform & visibility for `stage.place(actor, anchor)`.
        if let Ok((mut holder_tf, mut holder_vis)) =
            rig.holder_transforms.get_mut(entry.scene_holder)
        {
            if let Some(anchor_tf) = stage_anchor_transform {
                let root_state = stage
                    .character_roots
                    .get(actor_id)
                    .and_then(|&r| rig.groups.get(r).ok());
                let actor_scale = root_state
                    .and_then(|(_, p)| p.map(|pl| pl.current.scale.x))
                    .unwrap_or(1.0);
                let desired_tf = anchor_tf.with_scale(anchor_tf.scale * actor_scale);
                if *holder_tf != desired_tf {
                    *holder_tf = desired_tf;
                    stage_redraw.request();
                }
                let hidden = stage.character_exiting.is_empty()
                    && !stage.character_active_parts.contains_key(actor_id);
                let desired_vis = if hidden {
                    Visibility::Hidden
                } else {
                    Visibility::Visible
                };
                if *holder_vis != desired_vis {
                    *holder_vis = desired_vis;
                    stage_redraw.request();
                }
            } else {
                if *holder_tf != Transform::IDENTITY {
                    *holder_tf = Transform::IDENTITY;
                    stage_redraw.request();
                }
                if *holder_vis != Visibility::Visible {
                    *holder_vis = Visibility::Visible;
                    stage_redraw.request();
                }
            }
        }

        // 6. Advance morph weights & node visibility toggles, and apply to scene descendants.
        let mut completed = Vec::new();
        let morph_animating = entry.pose_state.tick(trans_dt, &mut completed);
        if morph_animating {
            stage_redraw.request();
        }

        if !entry.pose_state.node_visibility.is_empty() {
            for (entity, name) in &model.named_nodes {
                if let Some(&visible) = entry.pose_state.node_visibility.get(name.as_str())
                    && rig
                        .parents
                        .iter_ancestors(entity)
                        .any(|anc| anc == entry.scene_holder)
                {
                    commands.entity(entity).try_insert(if visible {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
                    });
                }
            }
        }

        if !entry.pose_state.current_morphs.is_empty() {
            for (entity, mut morph_weights) in &mut model.morph_nodes {
                if !rig
                    .parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == entry.scene_holder)
                {
                    continue;
                }
                let Some(first_mesh) = morph_weights.first_mesh().cloned() else {
                    continue;
                };
                let Some(target_names) = assets
                    .meshes
                    .get(&first_mesh)
                    .and_then(Mesh::morph_target_names)
                else {
                    continue;
                };
                let weights = morph_weights.weights_mut();
                for (idx, target_name) in target_names.iter().enumerate() {
                    if let Some(&desired) = entry.pose_state.current_morphs.get(target_name)
                        && let Some(slot) = weights.get_mut(idx)
                        && (*slot - desired).abs() > 1e-5
                    {
                        *slot = desired;
                        stage_redraw.request();
                    }
                }
            }
            for (entity, mesh3d, mut mesh_morph) in &mut model.mesh_morphs {
                let MeshMorphWeights::Value { weights } = &mut *mesh_morph else {
                    continue;
                };
                if !rig
                    .parents
                    .iter_ancestors(entity)
                    .any(|anc| anc == entry.scene_holder)
                {
                    continue;
                }
                let Some(target_names) = assets
                    .meshes
                    .get(&mesh3d.0)
                    .and_then(Mesh::morph_target_names)
                else {
                    continue;
                };
                for (idx, target_name) in target_names.iter().enumerate() {
                    if let Some(&desired) = entry.pose_state.current_morphs.get(target_name)
                        && let Some(slot) = weights.get_mut(idx)
                        && (*slot - desired).abs() > 1e-5
                    {
                        *slot = desired;
                        stage_redraw.request();
                    }
                }
            }
        }

        // 7. Advance skeletal state machine & drive Bevy's AnimationPlayer at exact StoryTime.
        //    Do not consume animation delta on the deferred graph-installation tick.
        let mut graph_just_installed = false;
        if let Some(graph_handle) = &entry.graph_handle {
            for (player_entity, _) in &model.anim_players {
                if !entry.graph_installed_on.contains(&player_entity)
                    && rig
                        .parents
                        .iter_ancestors(player_entity)
                        .any(|anc| anc == entry.scene_holder)
                {
                    commands
                        .entity(player_entity)
                        .try_insert(AnimationGraphHandle(graph_handle.clone()));
                    entry.graph_installed_on.insert(player_entity);
                    graph_just_installed = true;
                }
            }
        }

        let step_dt = if entry.posed_once && !graph_just_installed {
            anim_dt
        } else {
            0.0
        };
        {
            let clip_nodes_ref = &entry.clip_nodes;
            let clips_ref = assets.clips.as_deref();
            entry.skeletal.tick(
                step_dt,
                |clip_name| {
                    let (_, handle) = clip_nodes_ref.get(clip_name)?;
                    clips_ref
                        .and_then(|assets| assets.get(handle))
                        .map(AnimationClip::duration)
                },
                &mut completed,
            );
        }
        if entry.skeletal.is_animating() || graph_just_installed {
            stage_redraw.request();
        }

        let samples = entry.skeletal.samples();
        for (player_entity, mut player) in &mut model.anim_players {
            if !rig
                .parents
                .iter_ancestors(player_entity)
                .any(|anc| anc == entry.scene_holder)
            {
                continue;
            }
            let mut active_nodes = HashSet::with_capacity(samples.len());
            for sample in &samples {
                if let Some(&(node_idx, _)) = entry.clip_nodes.get(&sample.clip_name) {
                    active_nodes.insert(node_idx);
                    player
                        .play(node_idx)
                        .pause()
                        .set_weight(sample.weight)
                        .set_seek_time(sample.elapsed);
                }
            }
            let stale: Vec<AnimationNodeIndex> = player
                .playing_animations()
                .map(|(&idx, _)| idx)
                .filter(|idx| !active_nodes.contains(idx))
                .collect();
            for stale_idx in stale {
                player.stop(stale_idx);
            }
        }

        for id in completed {
            complete_missing_animation(&mut animations, Some(id));
        }

        // 8. Gate initial reveal on one completed GPU render pass after first pose application
        //    so the offscreen target texture is guaranteed populated & non-T-pose!
        if !entry.posed_once && !graph_just_installed {
            entry.posed_once = true;
            if has_gpu {
                entry.handoff_generation = Some(stage_redraw.generation());
                stage_redraw.request();
            }
        }

        let gpu_ready = !has_gpu
            || entry
                .handoff_generation
                .is_some_and(|generation| stage_redraw.completed(generation));

        if entry.posed_once && gpu_ready && !entry.revealed {
            entry.revealed = true;
            entry.handoff_generation = None;
            if let Some(root) = stage.character_roots.get(actor_id).copied() {
                super::character_composite::fade_group(
                    &mut commands,
                    root,
                    1.0,
                    entry.pending_reveal_fade.take().unwrap_or(Duration::ZERO),
                    Easing::Linear,
                    entry.pending_reveal_animation.take(),
                );
            } else {
                complete_missing_animation(&mut animations, entry.pending_reveal_animation.take());
            }
        }

        // Keep 2D CompositeDisplay surface visible when composited in 2D, and hidden when
        // mounted directly as a 3D mesh on a 3D Stage!
        if let Ok((_, _, mut part_vis)) = rig.surface_parts.get_mut(entry.surface_part) {
            let desired_part_vis = if entry.revealed && !mount_in_3d_stage {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            if *part_vis != desired_part_vis {
                *part_vis = desired_part_vis;
                stage_redraw.request();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::story::ScriptRequestId;

    #[test]
    fn replacing_a_loading_model_returns_its_reveal_owner() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Gltf>();
        let root = app.world_mut().spawn_empty().id();
        let assets = app.world().resource::<AssetServer>().clone();
        let mut images = Assets::<Image>::default();
        let mut layers = OffscreenLayerPool::default();
        let mut stage = StageState::default();
        let mut runtime = GltfActorRuntime::default();
        let mut completed = Vec::new();
        let old = AnimationId::new(ScriptRequestId(42));
        for path in ["first.glb", "second.glb"] {
            let entry = runtime.ensure_actor(
                &mut app.world_mut().commands(), &assets, &mut images, &mut layers, &mut stage,
                "actor", root, path, &mut completed, GltfCameraSpec::default(),
                crate::toon::GltfShadingConfig::default(), 1.0, Vec2::ZERO, false, -1,
            );
            assert!(entry.pending_reveal_animation.is_none());
            if path == "first.glb" {
                entry.pending_reveal_animation = Some(old);
            }
            app.world_mut().flush();
        }
        assert_eq!(completed, [old]);
    }

    #[test]
    fn multi_slot_pose_composition_and_smooth_morph_interpolation() {
        let mut poses = BTreeMap::new();
        poses.insert(
            "neutral_eyes".into(),
            GltfPoseSpec {
                slot: Some(0),
                morphs: BTreeMap::from([("Eye_Blink".into(), 0.0)]),
                show_nodes: vec!["Glasses".into()],
                hide_nodes: vec![],
            },
        );
        poses.insert(
            "blink".into(),
            GltfPoseSpec {
                slot: Some(0),
                morphs: BTreeMap::from([("Eye_Blink".into(), 1.0)]),
                show_nodes: vec![],
                hide_nodes: vec![],
            },
        );
        poses.insert(
            "smile".into(),
            GltfPoseSpec {
                slot: Some(1),
                morphs: BTreeMap::from([("Mouth_Smile".into(), 0.8)]),
                show_nodes: vec![],
                hide_nodes: vec!["MaskProp".into()],
            },
        );
        poses.insert(
            "blush".into(),
            GltfPoseSpec {
                slot: None,
                morphs: BTreeMap::from([("Cheek_Blush".into(), 0.6)]),
                show_nodes: vec![],
                hide_nodes: vec![],
            },
        );

        let initial =
            compose_gltf_poses(&poses, &["neutral_eyes".into()], &["smile".into(), "blush".into()])
                .expect("compose initial");
        assert_eq!(initial.morphs["Eye_Blink"], 0.0);
        assert!((initial.morphs["Mouth_Smile"] - 0.8).abs() < 1e-5);
        assert!((initial.morphs["Cheek_Blush"] - 0.6).abs() < 1e-5);
        assert_eq!(initial.node_visibility.get("Glasses"), Some(&true));
        assert_eq!(initial.node_visibility.get("MaskProp"), Some(&false));

        let mut state = GltfPoseState::default();
        let mut completed = Vec::new();
        let init_id = AnimationId::new(ScriptRequestId(1));
        state.apply_target(
            initial,
            Duration::from_millis(200),
            Easing::Linear,
            true,
            Some(init_id),
            &mut completed,
        );
        assert_eq!(completed, vec![init_id]);
        completed.clear();
        assert!((state.current_morphs["Mouth_Smile"] - 0.8).abs() < 1e-5);

        // Replace slot 0 (`neutral_eyes` -> `blink`) while keeping slot 1 (`smile`), removing `blush`.
        let next = compose_gltf_poses(&poses, &["neutral_eyes".into()], &["blink".into(), "smile".into()])
            .expect("compose next");
        assert_eq!(next.morphs["Eye_Blink"], 1.0);
        assert!((next.morphs["Mouth_Smile"] - 0.8).abs() < 1e-5);
        assert_eq!(next.morphs["Cheek_Blush"], 0.0);

        let morph_id = AnimationId::new(ScriptRequestId(2));
        state.apply_target(
            next,
            Duration::from_millis(200),
            Easing::Linear,
            false,
            Some(morph_id),
            &mut completed,
        );
        assert!(completed.is_empty());

        state.tick(0.1, &mut completed);
        assert!((state.current_morphs["Eye_Blink"] - 0.5).abs() < 1e-4);
        assert!((state.current_morphs["Mouth_Smile"] - 0.8).abs() < 1e-4);
        assert!((state.current_morphs["Cheek_Blush"] - 0.3).abs() < 1e-4);
        assert!(completed.is_empty());

        state.tick(0.1, &mut completed);
        assert!((state.current_morphs["Eye_Blink"] - 1.0).abs() < 1e-4);
        assert_eq!(state.current_morphs["Cheek_Blush"], 0.0);
        assert_eq!(completed, vec![morph_id]);
    }

    #[test]
    fn skeletal_machine_handles_matched_bridge_fallback_blend_interrupt_and_restore() {
        let mut machine = GltfSkeletalMachine::default();
        let mut completed = Vec::new();
        let durations = BTreeMap::from([
            ("idle_front", 2.4_f32),
            ("idle_side", 2.4_f32),
            ("turn_front_to_side", 0.5_f32),
            ("wave", 1.0_f32),
        ]);
        let dur = |name: &str| durations.get(name).copied();

        // 1. Restore steady motion at saved timestamp 1.25s without T-pose gap.
        machine.restore_immediate(
            GltfMotionSpec {
                id: "idle_front".into(),
                clip_name: "idle_front".into(),
                looped: true,
                speed: 1.0,
            },
            1.25,
        );
        let s = machine.samples();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].clip_name, "idle_front");
        assert!((s[0].elapsed - 1.25).abs() < 1e-5);
        assert!((s[0].weight - 1.0).abs() < 1e-5);

        // 2. Matched transition `idle_front -> turn_front_to_side (0.5s) -> idle_side`.
        let op1 = AnimationId::new(ScriptRequestId(30));
        machine.request_motion(
            GltfMotionSpec {
                id: "idle_side".into(),
                clip_name: "idle_side".into(),
                looped: true,
                speed: 1.0,
            },
            None,
            DEFAULT_GLTF_FALLBACK_FADE,
            Some(GltfTransitionSpec {
                clip_name: "turn_front_to_side".into(),
                entry_fade: Duration::from_millis(100),
                exit_fade: Duration::from_millis(100),
            }),
            false,
            Some(op1),
            &mut completed,
        );

        // Halfway through entry_fade (50ms): weights sum to 1.0 across idle_front + turn_front_to_side.
        machine.tick(0.05, dur, &mut completed);
        let s = machine.samples();
        assert_eq!(s.len(), 2);
        let weight_sum: f32 = s.iter().map(|t| t.weight).sum();
        assert!((weight_sum - 1.0).abs() < 1e-4);
        assert!(completed.is_empty());

        // Complete entry_fade (+50ms) and advance to 0.42s of 0.5s bridge -> enters 100ms exit_fade into idle_side!
        machine.tick(0.05, dur, &mut completed);
        machine.tick(0.32, dur, &mut completed);
        assert!(completed.is_empty());
        // Finish exit_fade (+100ms) -> settled on idle_side, op1 completes!
        machine.tick(0.10, dur, &mut completed);
        assert_eq!(completed, vec![op1]);
        completed.clear();
        let s = machine.samples();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].clip_name, "idle_side");
        assert!((s[0].weight - 1.0).abs() < 1e-5);

        // 3. Explicit `.time(0s)` skips transition table and cuts immediately!
        let op_cut = AnimationId::new(ScriptRequestId(31));
        machine.request_motion(
            GltfMotionSpec {
                id: "idle_front".into(),
                clip_name: "idle_front".into(),
                looped: true,
                speed: 1.0,
            },
            Some(Duration::ZERO),
            DEFAULT_GLTF_FALLBACK_FADE,
            Some(GltfTransitionSpec {
                clip_name: "turn_front_to_side".into(),
                entry_fade: Duration::from_millis(100),
                exit_fade: Duration::from_millis(100),
            }),
            false,
            Some(op_cut),
            &mut completed,
        );
        assert_eq!(completed, vec![op_cut]);
        completed.clear();
        assert_eq!(machine.samples()[0].clip_name, "idle_front");

        // 4. One-shot `.play("wave")` blends in and completes only when 1.0s clip finishes!
        let op_wave = AnimationId::new(ScriptRequestId(32));
        machine.request_motion(
            GltfMotionSpec {
                id: "wave".into(),
                clip_name: "wave".into(),
                looped: false,
                speed: 1.0,
            },
            Some(Duration::from_millis(100)),
            DEFAULT_GLTF_FALLBACK_FADE,
            None,
            true,
            Some(op_wave),
            &mut completed,
        );
        machine.tick(0.2, dur, &mut completed);
        assert!(completed.is_empty(), "one-shot must wait for clip duration, not entry blend");
        machine.tick(0.8, dur, &mut completed);
        assert_eq!(completed, vec![op_wave]);
    }

    #[test]
    fn ecs_sync_drives_morph_weights_node_visibility_animation_and_stage_place_3d_mounting() {
        use bevy::mesh::PrimitiveTopology;
        use bevy::asset::RenderAssetUsages;
        use crate::stage::{StageDefinition, runtime::{StageRuntime, StageRuntimeCommand, StageSnapshot}};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<Gltf>()
            .init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>()
            .init_resource::<Time<crate::scene::clock::SceneClock>>()
            .init_resource::<SceneSharedState>()
            .init_resource::<StageRuntime>()
            .init_resource::<StageState>()
            .init_resource::<AnimationState>()
            .init_resource::<OffscreenLayerPool>()
            .init_resource::<GltfActorRuntime>()
            .add_systems(Update, sync_gltf_actors);

        // Build a synthetic mesh with named morph targets (`Eye_Blink`, `Mouth_Smile`).
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
        mesh.set_morph_target_names(vec!["Eye_Blink".into(), "Mouth_Smile".into()]);
        let mesh_handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);

        // Build two synthetic AnimationClips (`idle_a`, `idle_b`).
        let mut clip_a = AnimationClip::default();
        clip_a.set_duration(2.0);
        let mut clip_b = AnimationClip::default();
        clip_b.set_duration(2.0);
        let handle_a = app.world_mut().resource_mut::<Assets<AnimationClip>>().add(clip_a);
        let handle_b = app.world_mut().resource_mut::<Assets<AnimationClip>>().add(clip_b);
        let mut graph = AnimationGraph::new();
        let node_a = graph.add_clip(handle_a.clone(), 1.0, graph.root);
        let node_b = graph.add_clip(handle_b.clone(), 1.0, graph.root);
        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);

        let root = app
            .world_mut()
            .spawn((
                crate::scene::CharacterRoot { actor_id: "hero".into() },
                CharacterGroup::default(),
                Transform::default(),
                Visibility::Inherited,
            ))
            .id();
        app.world_mut()
            .resource_mut::<StageState>()
            .character_roots
            .insert("hero".into(), root);

        // Ensure GltfActorEntry through the public runtime API.
        let mut cmd_queue = bevy::ecs::world::CommandQueue::default();
        let (scene_holder, isolated_layer, cam_entity, surface_part, surface_part_id) = {
            let world = app.world_mut();
            let mut info = None;
            world.resource_scope(|world, mut gltf_rt: Mut<GltfActorRuntime>| {
                world.resource_scope(|world, mut images: Mut<Assets<Image>>| {
                    world.resource_scope(|world, mut pool: Mut<OffscreenLayerPool>| {
                        world.resource_scope(|world, mut stage: Mut<StageState>| {
                            let assets = world.resource::<AssetServer>().clone();
                            let mut cmds = Commands::new(&mut cmd_queue, world);
                            let entry = gltf_rt.ensure_actor(
                                &mut cmds,
                                &assets,
                                &mut images,
                                &mut pool,
                                &mut stage,
                                "hero",
                                root,
                                "models/synthetic_actor.glb",
                                &mut Vec::new(),
                                GltfCameraSpec::default(),
                                crate::toon::GltfShadingConfig::default(),
                                1.0,
                                Vec2::ZERO,
                                false,
                                -1,
                            );
                            entry.spawned_scene = true;
                            entry.instance_ready = true;
                            entry.graph_handle = Some(graph_handle.clone());
                            entry.clip_nodes.insert("idle_a".into(), (node_a, handle_a.clone()));
                            entry.clip_nodes.insert("idle_b".into(), (node_b, handle_b.clone()));
                            let mut done = Vec::new();
                            entry.pose_state.apply_target(
                                ComposedGltfPose {
                                    morphs: BTreeMap::from([
                                        ("Eye_Blink".into(), 0.75),
                                        ("Mouth_Smile".into(), 0.5),
                                    ]),
                                    node_visibility: BTreeMap::from([("Cape".into(), false)]),
                                },
                                Duration::ZERO,
                                Easing::Linear,
                                true,
                                None,
                                &mut done,
                            );
                            entry.skeletal.restore_immediate(
                                GltfMotionSpec {
                                    id: "idle_a".into(),
                                    clip_name: "idle_a".into(),
                                    looped: true,
                                    speed: 1.0,
                                },
                                0.5,
                            );
                            stage
                                .character_active_parts
                                .insert("hero".into(), HashSet::from([entry.surface_part_id.clone()]));
                            info = Some((
                                entry.scene_holder,
                                entry.render_layers.clone(),
                                entry.camera_entity,
                                entry.surface_part,
                                entry.surface_part_id.clone(),
                            ));
                        });
                    });
                });
            });
            cmd_queue.apply(world);
            info.expect("actor created")
        };
        let _ = surface_part_id;

        // Spawn synthetic mesh + MorphWeights + named accessory node + AnimationPlayer under `scene_holder`.
        let morph_entity = app
            .world_mut()
            .spawn((
                Mesh3d(mesh_handle.clone()),
                MorphWeights::new(vec![0.0, 0.0], Some(mesh_handle.clone())).unwrap(),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(scene_holder),
            ))
            .id();
        let cape_entity = app
            .world_mut()
            .spawn((
                Name::new("Cape"),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(scene_holder),
            ))
            .id();
        let anim_entity = app
            .world_mut()
            .spawn((AnimationPlayer::default(), ChildOf(scene_holder)))
            .id();

        app.update();
        app.update();

        // 1. Verify isolated RenderLayers, MorphWeights, node visibility, and AnimationPlayer seek_time!
        assert_eq!(app.world().get::<RenderLayers>(morph_entity), Some(&isolated_layer));
        assert_eq!(
            app.world().get::<MorphWeights>(morph_entity).unwrap().weights(),
            &[0.75, 0.5]
        );
        assert_eq!(app.world().get::<Visibility>(cape_entity), Some(&Visibility::Hidden));
        let player = app.world().get::<AnimationPlayer>(anim_entity).unwrap();
        let active_a = player.animation(node_a).expect("idle_a playing");
        assert!((active_a.seek_time() - 0.5).abs() < 1e-4);
        assert!((active_a.weight() - 1.0).abs() < 1e-4);
        assert!(app.world().get::<Camera>(cam_entity).unwrap().is_active);
        assert_eq!(app.world().get::<Visibility>(surface_part), Some(&Visibility::Visible));

        // 2. Mount onto a 3D Stage via `stage.place("hero", "podium")`!
        let stage_def: StageDefinition = hiraku_script::hson::from_str(
            r#".{
                defaultCamera: "wide",
                cameras: .{ wide: .{ pose: .{ position: (0, 1.5, 4) }, projection: .{ kind: "perspective", fov: 45, near: 0.1, far: 100 } } },
                anchors: .{ podium: .{ position: (2.0, 0.5, -1.0) } }
            }"#,
        )
        .expect("stage def");
        let mut stage_snap = None;
        StageSnapshot::apply(&mut stage_snap, StageRuntimeCommand::Open { id: 1, path: "court.stage.hson".into() }).unwrap();
        StageSnapshot::apply(&mut stage_snap, StageRuntimeCommand::Place { id: 1, actor: "hero".into(), anchor: "podium".into() }).unwrap();
        app.world_mut().resource_mut::<SceneSharedState>().0.spatial_stage = stage_snap;
        {
            let mut srt = app.world_mut().resource_mut::<StageRuntime>();
            srt.set_test_ready(1, "court.stage.hson", stage_def);
        }

        app.update();
        app.update();

        assert_eq!(
            app.world().get::<RenderLayers>(morph_entity),
            Some(&crate::stage::views::spatial_layer())
        );
        assert!(!app.world().get::<Camera>(cam_entity).unwrap().is_active);
        assert_eq!(app.world().get::<Visibility>(surface_part), Some(&Visibility::Hidden));
        let holder_tf = app.world().get::<Transform>(scene_holder).unwrap();
        assert!(holder_tf.translation.abs_diff_eq(Vec3::new(2.0, 0.5, -1.0), 1e-4));

        // 3. Close 3D Stage -> actor automatically returns to offscreen RenderLayers & 2D composite!
        app.world_mut().resource_mut::<SceneSharedState>().0.spatial_stage = None;
        app.update();
        app.update();
        assert_eq!(app.world().get::<RenderLayers>(morph_entity), Some(&isolated_layer));
        assert!(app.world().get::<Camera>(cam_entity).unwrap().is_active);
        assert_eq!(app.world().get::<Visibility>(surface_part), Some(&Visibility::Visible));
    }
}
