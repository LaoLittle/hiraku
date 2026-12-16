//! Live 3D glTF (`kind: "gltf"`) character preview backend for the Characters workspace tab.
//!
//! Reads [`crate::ui::character_preview::CharacterPreviewTarget`] during
//! [`crate::ui::character_preview::CharacterPreviewSet::BackendRender`], drives an isolated
//! offscreen 3D scene (`RenderLayers::layer(12)` + optional tiled checker backdrop on
//! `RenderLayers::layer(13)`), syncs skeletal animation & morph targets in
//! `PostUpdate.before(bevy::app::AnimationSystems)`, and publishes
//! [`crate::ui::character_preview::GltfCharacterPreviewOutput`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use bevy::{
    animation::graph::AnimationNodeIndex,
    asset::{LoadState, RenderAssetUsages},
    camera::{
        ClearColorConfig, RenderTarget, ScalingMode,
        visibility::{NoFrustumCulling, RenderLayers},
    },
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    ecs::system::SystemParam,
    gltf::Gltf,
    image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    math::Affine2,
    mesh::morph::{MeshMorphWeights, MorphWeights},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    window::RequestRedraw,
    world_serialization::{WorldAssetRoot, WorldInstance, WorldInstanceSpawner},
};
use hiraku_engine::toon::{
    GltfShadingConfig, HirakuToonCompanionOf, ToonSurfaceRoot, ToonSystems,
};

use crate::model::character_doc::{
    ActorKind, CharacterDocument, CharacterGltfCameraDoc, CharacterGltfPoseDoc,
    CharacterTransitionDoc,
};
use crate::ui::character_preview::{
    CharacterPreviewSet, CharacterPreviewTarget, GltfCharacterPreviewOutput, PreviewBackdrop,
};

/// Isolated render layer for the 3D glTF preview scene, camera, and directional lights.
const GLTF_PREVIEW_LAYER: usize = 12;
/// Isolated render layer for the unlit tiled checker backdrop pass.
const GLTF_BACKDROP_LAYER: usize = 13;
/// Renders the checker backdrop into the offscreen target before the 3D scene camera.
const GLTF_BACKDROP_CAMERA_ORDER: isize = -12;
/// Renders the 3D glTF character into the offscreen target before `EditorCamera` (`order: 10`).
const GLTF_PREVIEW_CAMERA_ORDER: isize = -11;
/// Shared MSAA setting for both `backdrop_camera` and `scene_camera`.
///
/// Bevy's `prepare_view_targets` keys shared main/MSAA attachments on `(target, usages, format, msaa)`.
/// Both cameras must match `Msaa` so `backdrop_camera` clears the exact MSAA attachment that
/// `scene_camera` loads under `ClearColorConfig::None` on `PreviewBackdrop::Checker`.
const GLTF_PREVIEW_MSAA: Msaa = Msaa::Sample4;

const MIN_PREVIEW_DIM: u32 = 128;
const MAX_PREVIEW_DIM: u32 = 2048;
const CHECKER_TILE_PX: f32 = 14.0;
const CHECKER_DARK_U8: u8 = 42;
const CHECKER_LIGHT_U8: u8 = 58;
const BACKDROP_DARK_COLOR: Color = Color::srgb_u8(22, 22, 22);
const BACKDROP_LIGHT_COLOR: Color = Color::srgb_u8(224, 224, 224);

const DEFAULT_CAMERA_DISTANCE: f32 = 2.4;
const DEFAULT_CAMERA_FOV_DEG: f32 = 35.0;
const DEFAULT_GLTF_FADE: Duration = Duration::from_millis(180);
const DEFAULT_GLTF_TRANSITION_FADE: Duration = Duration::from_millis(120);
const MAX_SAFE_ORBIT_PITCH: f32 = 1.45;
const MAX_PREVIEW_STEP_DT: f32 = 0.1;

/// Plugin driving live offscreen 3D glTF rendering for `ActorKind::Gltf` characters in the
/// Characters workspace preview canvas.
pub struct GltfCharacterPreviewPlugin;

impl Plugin for GltfCharacterPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GltfPreviewRuntime>()
            .add_systems(
                Update,
                sync_gltf_preview_target.in_set(CharacterPreviewSet::BackendRender),
            )
            .add_systems(
                PostUpdate,
                sync_gltf_preview_scene
                    .before(bevy::app::AnimationSystems)
                    .before(ToonSystems::Convert),
            );
    }
}

// ---------------------------------------------------------------------------
// Pure Framing, Pose Composition, and Skeletal State-Machine Helpers
// ---------------------------------------------------------------------------

fn clamp_preview_resolution(resolution: [u32; 2]) -> UVec2 {
    UVec2::new(
        resolution[0].clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM),
        resolution[1].clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM),
    )
}

fn effective_camera_distance(distance: f32) -> f32 {
    if distance.is_finite() && distance > 0.05 {
        distance
    } else {
        DEFAULT_CAMERA_DISTANCE
    }
}

fn effective_light_intensity(intensity: f32) -> f32 {
    if intensity.is_finite() && intensity >= 0.0 {
        intensity
    } else {
        1.0
    }
}

/// Offscreen rig lighting scales matching `hiraku_engine::scene::actor_gltf` 1:1.
///
/// Uses lower flat ambient + stronger key/rim illuminance when tonemapping is active
/// so highlights enter HDR headroom cleanly instead of compressing whites to gray.
fn rig_light_scales(shading: &GltfShadingConfig, tonemapped: bool) -> (f32, f32, f32) {
    match (shading.is_toon(), tonemapped) {
        (true, true) => (135.0, 3400.0, 900.0),
        (false, true) => (180.0, 3800.0, 1050.0),
        (true, false) => (220.0, 2050.0, 500.0),
        (false, false) => (280.0, 2300.0, 650.0),
    }
}

fn sanitized_look_at(look_at: [f32; 3]) -> Vec3 {
    Vec3::new(
        if look_at[0].is_finite() {
            look_at[0]
        } else {
            0.0
        },
        if look_at[1].is_finite() {
            look_at[1]
        } else {
            1.0
        },
        if look_at[2].is_finite() {
            look_at[2]
        } else {
            0.0
        },
    )
}

/// Computes the 3D preview camera transform orbiting around `camera.look_at`.
///
/// When `orbit_yaw == 0.0` and `orbit_pitch == 0.0`, this matches
/// `hiraku_engine::scene::actor_gltf::GltfCameraSpec::camera_transform` 1:1:
/// `Transform::from_translation(look_at + Vec3::new(0.0, 0.0, dist)).looking_at(look_at, Vec3::Y)`.
fn compute_orbit_camera_transform(
    camera: &CharacterGltfCameraDoc,
    orbit_yaw: f32,
    orbit_pitch: f32,
) -> Transform {
    let look_at = sanitized_look_at(camera.look_at);
    let dist = effective_camera_distance(camera.distance);
    let yaw = if orbit_yaw.is_finite() {
        orbit_yaw
    } else {
        0.0
    };
    let pitch = if orbit_pitch.is_finite() {
        orbit_pitch.clamp(-MAX_SAFE_ORBIT_PITCH, MAX_SAFE_ORBIT_PITCH)
    } else {
        0.0
    };
    let (sin_y, cos_y) = yaw.sin_cos();
    let (sin_p, cos_p) = pitch.sin_cos();
    let offset = Vec3::new(dist * cos_p * sin_y, dist * sin_p, dist * cos_p * cos_y);
    Transform::from_translation(look_at + offset).looking_at(look_at, Vec3::Y)
}

/// Computes the perspective camera projection matching `actor_gltf.rs` 1:1.
fn compute_camera_projection(camera: &CharacterGltfCameraDoc) -> Projection {
    let fov = if camera.fov_deg.is_finite() {
        camera.fov_deg.clamp(5.0, 150.0)
    } else {
        DEFAULT_CAMERA_FOV_DEG
    };
    let dist = effective_camera_distance(camera.distance).max(0.5);
    Projection::Perspective(PerspectiveProjection {
        fov: fov.to_radians(),
        near: 0.05,
        far: (dist * 25.0).max(50.0),
        ..default()
    })
}

fn compute_checker_uv_transform(size: UVec2) -> Affine2 {
    let tile_pair = (CHECKER_TILE_PX * 2.0).max(2.0);
    Affine2::from_scale(Vec2::new(
        (size.x as f32 / tile_pair).max(1.0),
        (size.y as f32 / tile_pair).max(1.0),
    ))
}

fn new_preview_target_image(width: u32, height: u32) -> Image {
    #[cfg(target_arch = "wasm32")]
    {
        Image::new_target_texture(width, height, TextureFormat::Rgba8UnormSrgb, None)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Image::new_target_texture(
            width,
            height,
            TextureFormat::Rgba8Unorm,
            Some(TextureFormat::Rgba8UnormSrgb),
        )
    }
}

fn new_checker_texture_image() -> Image {
    let data = vec![
        CHECKER_DARK_U8,
        CHECKER_DARK_U8,
        CHECKER_DARK_U8,
        255,
        CHECKER_LIGHT_U8,
        CHECKER_LIGHT_U8,
        CHECKER_LIGHT_U8,
        255,
        CHECKER_LIGHT_U8,
        CHECKER_LIGHT_U8,
        CHECKER_LIGHT_U8,
        255,
        CHECKER_DARK_U8,
        CHECKER_DARK_U8,
        CHECKER_DARK_U8,
        255,
    ];
    let mut image = Image::new(
        Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Nearest,
        min_filter: ImageFilterMode::Nearest,
        mipmap_filter: ImageFilterMode::Nearest,
        ..default()
    });
    image
}

/// Composed morph weights and node visibility toggles across active pose slots.
#[derive(Clone, Debug, Default, PartialEq)]
struct ComposedPreviewPose {
    morphs: BTreeMap<String, f32>,
    node_visibility: BTreeMap<String, bool>,
}

/// Composes `doc.basis` (or `default_expression` when `basis` is empty) followed by
/// `selected_poses` using slot-replacement semantics matching `actor_gltf.rs`.
///
/// Every morph target declared across all poses in `doc.gltf.poses` is baselined to `0.0`
/// so switching or deselecting poses cleanly resets prior expressions.
fn compose_preview_gltf_pose(
    doc: &CharacterDocument,
    selected_poses: &[String],
) -> ComposedPreviewPose {
    let mut slot_indices: HashMap<&str, usize> = HashMap::new();
    for (idx, slot_name) in doc.slots.iter().enumerate() {
        slot_indices.insert(slot_name.as_str(), idx);
    }

    let basis: Vec<&str> = if doc.basis.is_empty() {
        doc.default_expression
            .as_deref()
            .into_iter()
            .collect()
    } else {
        doc.basis.iter().map(String::as_str).collect()
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PoseSlotKey<'a> {
        Declared(usize),
        Named(&'a str),
    }

    let mut ordered: Vec<(Option<PoseSlotKey<'_>>, &CharacterGltfPoseDoc)> = Vec::new();
    for pose_name in basis
        .into_iter()
        .chain(selected_poses.iter().map(String::as_str))
    {
        let Some(pose) = doc.gltf.poses.get(pose_name) else {
            continue;
        };
        let slot_key = pose
            .slot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|slot_name| match slot_indices.get(slot_name) {
                Some(&idx) => PoseSlotKey::Declared(idx),
                None => PoseSlotKey::Named(slot_name),
            });
        if let Some(key) = slot_key {
            ordered.retain(|(existing, _)| *existing != Some(key));
        }
        ordered.push((slot_key, pose));
    }

    let mut composed = ComposedPreviewPose::default();
    for pose in doc.gltf.poses.values() {
        for morph_name in pose.morphs.keys() {
            composed.morphs.entry(morph_name.clone()).or_insert(0.0);
        }
    }

    for (_, pose) in ordered {
        for (morph_name, &weight) in &pose.morphs {
            let clamped = if weight.is_finite() {
                weight.clamp(0.0, 1.0)
            } else {
                0.0
            };
            composed.morphs.insert(morph_name.clone(), clamped);
        }
        for node in &pose.show_nodes {
            composed.node_visibility.insert(node.clone(), true);
        }
        for node in &pose.hide_nodes {
            composed.node_visibility.insert(node.clone(), false);
        }
    }

    composed
}

#[derive(Clone, Debug, PartialEq)]
struct PreviewMotionSpec {
    id: String,
    clip_name: String,
    looped: bool,
    speed: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewTransitionSpec {
    clip_name: String,
    entry_fade: Duration,
    exit_fade: Duration,
}

#[derive(Clone, Debug, PartialEq)]
struct PreviewTrackSample {
    clip_name: String,
    elapsed: f32,
    weight: f32,
}

fn sanitize_motion_speed(speed: f32) -> f32 {
    if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    }
}

fn resolve_preview_motion(
    doc: &CharacterDocument,
    selected_motion: Option<&str>,
) -> Option<PreviewMotionSpec> {
    let motion_id = selected_motion
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            doc.default_motion
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })?;

    if let Some(def) = doc.motions.get(motion_id) {
        let clip_name = if def.clip.trim().is_empty() {
            motion_id.to_owned()
        } else {
            def.clip.trim().to_owned()
        };
        Some(PreviewMotionSpec {
            id: motion_id.to_owned(),
            clip_name,
            looped: def.looped,
            speed: sanitize_motion_speed(def.speed),
        })
    } else {
        Some(PreviewMotionSpec {
            id: motion_id.to_owned(),
            clip_name: motion_id.to_owned(),
            looped: true,
            speed: 1.0,
        })
    }
}

/// Resolves a transition clip when switching from motion `from` to `to`, matching
/// `hiraku_engine::character::CharacterDefinition::resolve_transition` 1:1.
fn resolve_preview_transition(
    transitions: &[CharacterTransitionDoc],
    from: &str,
    to: &str,
) -> Option<PreviewTransitionSpec> {
    let matched = transitions
        .iter()
        .find(|rule| rule.from != "*" && rule.to != "*" && rule.from == from && rule.to == to)
        .or_else(|| {
            transitions.iter().find(|rule| {
                (rule.from != "*" && rule.from == from && rule.to == "*")
                    || (rule.from == "*" && rule.to != "*" && rule.to == to)
            })
        })?;

    let clip_name = matched.clip.trim();
    if clip_name.is_empty() {
        return None;
    }

    Some(PreviewTransitionSpec {
        clip_name: clip_name.to_owned(),
        entry_fade: matched
            .entry_fade_ms
            .map(|ms| Duration::from_millis(ms as u64))
            .unwrap_or(DEFAULT_GLTF_TRANSITION_FADE),
        exit_fade: matched
            .exit_fade_ms
            .map(|ms| Duration::from_millis(ms as u64))
            .unwrap_or(DEFAULT_GLTF_TRANSITION_FADE),
    })
}

fn default_fade_for_doc(doc: &CharacterDocument) -> Duration {
    doc.default_fade_ms
        .map(|ms| Duration::from_millis(ms as u64))
        .unwrap_or(DEFAULT_GLTF_FADE)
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
    target: PreviewMotionSpec,
    exit_fade: Duration,
}

/// Deterministic skeletal playback & transition state machine mirroring `actor_gltf.rs`,
/// extended to hold the last frame of `!looped` clips without burning redraws after completion.
#[derive(Clone, Debug, Default)]
struct PreviewSkeletalMachine {
    current_motion: Option<String>,
    in_bridge_clip: bool,
    primary_finished: bool,
    outgoing_tracks: Vec<WeightedTrack>,
    primary: Option<WeightedTrack>,
    blend: Option<SkeletalWeightBlend>,
    after_bridge: Option<QueuedAfterBridge>,
}

impl PreviewSkeletalMachine {
    fn current_motion(&self) -> Option<&str> {
        if let Some(after) = &self.after_bridge {
            Some(after.target.id.as_str())
        } else {
            self.current_motion.as_deref()
        }
    }

    fn is_animating(&self) -> bool {
        self.blend.is_some()
            || self.after_bridge.is_some()
            || self
                .primary
                .as_ref()
                .is_some_and(|p| p.looped || !self.primary_finished)
    }

    fn clear(&mut self) {
        self.current_motion = None;
        self.in_bridge_clip = false;
        self.primary_finished = false;
        self.outgoing_tracks.clear();
        self.primary = None;
        self.blend = None;
        self.after_bridge = None;
    }

    /// Starts (or replays) a motion immediately at `elapsed = 0.0` with weight `1.0`.
    fn start_immediate(&mut self, motion: PreviewMotionSpec) {
        self.outgoing_tracks.clear();
        self.blend = None;
        self.after_bridge = None;
        self.in_bridge_clip = false;
        self.primary_finished = false;
        self.current_motion = Some(motion.id);
        self.primary = Some(WeightedTrack {
            clip_name: motion.clip_name,
            elapsed: 0.0,
            speed: sanitize_motion_speed(motion.speed),
            looped: motion.looped,
            base_weight: 1.0,
            weight: 1.0,
        });
    }

    /// Transitions smoothly to `target` using an optional `A -> T -> B` bridge clip or crossfade.
    fn request_motion(
        &mut self,
        target: PreviewMotionSpec,
        default_fade: Duration,
        matched_transition: Option<PreviewTransitionSpec>,
    ) {
        self.after_bridge = None;

        let can_use_bridge =
            self.primary.is_some() && !self.in_bridge_clip && self.blend.is_none();

        if can_use_bridge
            && let Some(bridge) = matched_transition
        {
            self.in_bridge_clip = true;
            self.primary_finished = false;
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
            });
            return;
        }

        let fade = if self.primary.is_none() {
            Duration::ZERO
        } else {
            default_fade
        };
        self.in_bridge_clip = false;
        self.primary_finished = false;
        self.current_motion = Some(target.id);
        self.start_blend_to_track(
            WeightedTrack {
                clip_name: target.clip_name,
                elapsed: 0.0,
                speed: sanitize_motion_speed(target.speed),
                looped: target.looped,
                base_weight: 1.0,
                weight: 1.0,
            },
            fade,
        );
    }

    /// Live-updates `looped` / `speed` on the currently active steady motion (or queued target).
    fn update_active_motion_params(&mut self, looped: bool, speed: f32) -> bool {
        let speed = sanitize_motion_speed(speed);
        let mut changed = false;
        if let Some(after) = &mut self.after_bridge {
            if after.target.looped != looped || (after.target.speed - speed).abs() > 1e-4 {
                after.target.looped = looped;
                after.target.speed = speed;
                changed = true;
            }
        } else if !self.in_bridge_clip
            && let Some(primary) = &mut self.primary
        {
            if primary.looped != looped {
                primary.looped = looped;
                if looped {
                    self.primary_finished = false;
                }
                changed = true;
            }
            if (primary.speed - speed).abs() > 1e-4 {
                primary.speed = speed;
                changed = true;
            }
        }
        changed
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

    fn tick(&mut self, delta_secs: f32, mut clip_duration: impl FnMut(&str) -> Option<f32>) {
        let dt = delta_secs.max(0.0);

        for track in &mut self.outgoing_tracks {
            advance_track(track, dt, clip_duration(&track.clip_name));
        }

        let mut primary_finished_now = false;
        let mut primary_remaining = None;
        if let Some(primary) = &mut self.primary {
            let dur = clip_duration(&primary.clip_name);
            primary_finished_now = advance_track(primary, dt, dur);
            if let Some(d) = dur {
                primary_remaining = Some((d - primary.elapsed).max(0.0));
            }
        }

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
            }
        }

        let trigger_after_bridge = if let Some(after) = &self.after_bridge {
            let exit_secs = after.exit_fade.as_secs_f32();
            primary_finished_now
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
            self.primary_finished = false;
            self.current_motion = Some(after.target.id);
            self.start_blend_to_track(
                WeightedTrack {
                    clip_name: after.target.clip_name,
                    elapsed: 0.0,
                    speed: sanitize_motion_speed(after.target.speed),
                    looped: after.target.looped,
                    base_weight: 1.0,
                    weight: 1.0,
                },
                after.exit_fade,
            );
        } else if primary_finished_now && self.blend.is_none() {
            self.primary_finished = true;
        }
    }

    fn samples(&self) -> Vec<PreviewTrackSample> {
        let mut combined = BTreeMap::<String, (f32, f32)>::new();
        for track in self.outgoing_tracks.iter().chain(self.primary.iter()) {
            if track.weight <= 1e-5 {
                continue;
            }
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
            .map(|(clip_name, (elapsed, weight))| PreviewTrackSample {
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

// ---------------------------------------------------------------------------
// ECS Marker Components & Runtime Resource
// ---------------------------------------------------------------------------

#[derive(Component)]
struct GltfPreviewSceneCamera;

#[derive(Component)]
struct GltfPreviewBackdropCamera;

#[derive(Component)]
struct GltfPreviewKeyLight;

#[derive(Component)]
struct GltfPreviewRimLight;

#[derive(Component)]
struct GltfPreviewDecorated {
    holder: Entity,
}

#[derive(Clone, Debug, PartialEq)]
struct AppliedCameraState {
    camera: CharacterGltfCameraDoc,
    orbit_yaw: f32,
    orbit_pitch: f32,
    backdrop: PreviewBackdrop,
}

struct GltfPreviewRig {
    offscreen_root: Entity,
    scene_holder: Entity,
    scene_camera: Entity,
    backdrop_camera: Entity,
    backdrop_material: Handle<StandardMaterial>,
    key_light: Entity,
    rim_light: Entity,
    target_image: Handle<Image>,
    target_size: UVec2,
}

#[derive(Resource, Default)]
struct GltfPreviewRuntime {
    rig: Option<GltfPreviewRig>,
    active: bool,
    paused: bool,
    skip_next_step_dt: bool,
    loaded_project_root: Option<PathBuf>,
    loaded_project_revision: u64,
    loaded_character_id: Option<String>,
    loaded_model_path: Option<String>,
    gltf_handle: Option<Handle<Gltf>>,
    spawned_scene: bool,
    instance_ready: bool,
    posed_once: bool,
    load_failed: bool,
    graph_handle: Option<Handle<AnimationGraph>>,
    clip_nodes: HashMap<String, (AnimationNodeIndex, Handle<AnimationClip>)>,
    graph_installed_on: HashSet<Entity>,
    modified_node_originals: HashMap<Entity, Visibility>,
    known_morph_names: HashSet<String>,
    desired_pose: ComposedPreviewPose,
    skeletal: PreviewSkeletalMachine,
    last_motion_spec: Option<PreviewMotionSpec>,
    last_replay_nonce: u64,
    last_camera_state: Option<AppliedCameraState>,
    applied_shading: Option<GltfShadingConfig>,
}

impl GltfPreviewRuntime {
    fn reset_scene_entities(&mut self, commands: &mut Commands) {
        if let Some(rig) = &mut self.rig {
            commands.entity(rig.scene_holder).try_despawn();
            let new_holder = commands
                .spawn((
                    Transform::default(),
                    Visibility::Visible,
                    ChildOf(rig.offscreen_root),
                ))
                .id();
            rig.scene_holder = new_holder;
        }
        self.gltf_handle = None;
        self.spawned_scene = false;
        self.instance_ready = false;
        self.posed_once = false;
        self.load_failed = false;
        self.graph_handle = None;
        self.clip_nodes.clear();
        self.graph_installed_on.clear();
        self.modified_node_originals.clear();
        self.known_morph_names.clear();
        self.desired_pose = ComposedPreviewPose::default();
        self.skeletal.clear();
        self.last_motion_spec = None;
        self.applied_shading = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_rig(
        &mut self,
        commands: &mut Commands,
        images: &mut Assets<Image>,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<StandardMaterial>,
        camera_doc: &CharacterGltfCameraDoc,
        shading: &GltfShadingConfig,
        orbit_yaw: f32,
        orbit_pitch: f32,
        backdrop: PreviewBackdrop,
    ) -> &mut GltfPreviewRig {
        if self.rig.is_none() {
            let res = clamp_preview_resolution(camera_doc.resolution);
            let target_image = images.add(new_preview_target_image(res.x, res.y));
            let checker_texture = images.add(new_checker_texture_image());
            let backdrop_mesh = meshes.add(Rectangle::new(2.0, 2.0));
            let backdrop_material = materials.add(StandardMaterial {
                base_color: Color::WHITE,
                base_color_texture: Some(checker_texture),
                unlit: true,
                alpha_mode: AlphaMode::Opaque,
                uv_transform: compute_checker_uv_transform(res),
                ..default()
            });

            let preview_layer = RenderLayers::layer(GLTF_PREVIEW_LAYER);
            let backdrop_layer = RenderLayers::layer(GLTF_BACKDROP_LAYER);
            let intensity = effective_light_intensity(camera_doc.light_intensity);
            let (ambient_scale, key_scale, rim_scale) = rig_light_scales(shading, false);
            let look_at = sanitized_look_at(camera_doc.look_at);
            let is_checker = backdrop == PreviewBackdrop::Checker;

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
            if let GltfShadingConfig::Toon(toon_cfg) = shading {
                commands
                    .entity(scene_holder)
                    .insert(ToonSurfaceRoot(toon_cfg.clone()));
            }

            commands.spawn((
                Mesh3d(backdrop_mesh),
                MeshMaterial3d(backdrop_material.clone()),
                Transform::IDENTITY,
                NoFrustumCulling,
                backdrop_layer.clone(),
                ChildOf(offscreen_root),
            ));

            let mut backdrop_ortho = OrthographicProjection::default_3d();
            backdrop_ortho.scaling_mode = ScalingMode::Fixed {
                width: 2.0,
                height: 2.0,
            };
            backdrop_ortho.near = -10.0;
            backdrop_ortho.far = 10.0;

            let backdrop_camera = commands
                .spawn((
                    GltfPreviewBackdropCamera,
                    Camera3d::default(),
                    GLTF_PREVIEW_MSAA,
                    Tonemapping::None,
                    DebandDither::Disabled,
                    Projection::Orthographic(backdrop_ortho),
                    Camera {
                        order: GLTF_BACKDROP_CAMERA_ORDER,
                        is_active: is_checker,
                        clear_color: ClearColorConfig::Custom(Color::srgb_u8(
                            CHECKER_DARK_U8,
                            CHECKER_DARK_U8,
                            CHECKER_DARK_U8,
                        )),
                        ..default()
                    },
                    RenderTarget::Image(target_image.clone().into()),
                    Transform::from_xyz(0.0, 0.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
                    backdrop_layer,
                    ChildOf(offscreen_root),
                ))
                .id();

            let scene_clear_color = match backdrop {
                PreviewBackdrop::Checker => ClearColorConfig::None,
                PreviewBackdrop::Dark => ClearColorConfig::Custom(BACKDROP_DARK_COLOR),
                PreviewBackdrop::Light => ClearColorConfig::Custom(BACKDROP_LIGHT_COLOR),
            };

            let scene_camera = commands
                .spawn((
                    GltfPreviewSceneCamera,
                    Camera3d::default(),
                    GLTF_PREVIEW_MSAA,
                    Tonemapping::None,
                    DebandDither::Disabled,
                    compute_camera_projection(camera_doc),
                    Camera {
                        order: GLTF_PREVIEW_CAMERA_ORDER,
                        is_active: true,
                        clear_color: scene_clear_color,
                        ..default()
                    },
                    AmbientLight {
                        color: Color::WHITE,
                        brightness: ambient_scale * intensity,
                        ..default()
                    },
                    RenderTarget::Image(target_image.clone().into()),
                    compute_orbit_camera_transform(camera_doc, orbit_yaw, orbit_pitch),
                    preview_layer.clone(),
                    ChildOf(offscreen_root),
                ))
                .id();

            let key_light = commands
                .spawn((
                    GltfPreviewKeyLight,
                    DirectionalLight {
                        color: Color::srgb(1.0, 0.99, 0.97),
                        illuminance: key_scale * intensity,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_xyz(1.6, 2.4, 3.0).looking_at(look_at, Vec3::Y),
                    preview_layer.clone(),
                    ChildOf(offscreen_root),
                ))
                .id();

            let rim_light = commands
                .spawn((
                    GltfPreviewRimLight,
                    DirectionalLight {
                        color: Color::srgb(0.92, 0.95, 1.0),
                        illuminance: rim_scale * intensity,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_xyz(-2.0, 1.8, 1.4).looking_at(look_at, Vec3::Y),
                    preview_layer,
                    ChildOf(offscreen_root),
                ))
                .id();

            self.rig = Some(GltfPreviewRig {
                offscreen_root,
                scene_holder,
                scene_camera,
                backdrop_camera,
                backdrop_material,
                key_light,
                rim_light,
                target_image,
                target_size: res,
            });
            self.applied_shading = Some(shading.clone());
        }
        self.rig.as_mut().expect("gltf preview rig initialized")
    }
}

// ---------------------------------------------------------------------------
// System Parameters & Systems
// ---------------------------------------------------------------------------

#[derive(SystemParam)]
struct TargetSyncRigQueries<'w, 's> {
    scene_cam: Query<
        'w,
        's,
        (
            &'static mut Camera,
            &'static mut Transform,
            &'static mut Projection,
            &'static mut AmbientLight,
            &'static mut Tonemapping,
            &'static mut DebandDither,
            Has<bevy::camera::Hdr>,
        ),
        (
            With<GltfPreviewSceneCamera>,
            Without<GltfPreviewBackdropCamera>,
            Without<GltfPreviewKeyLight>,
            Without<GltfPreviewRimLight>,
        ),
    >,
    backdrop_cam: Query<
        'w,
        's,
        &'static mut Camera,
        (
            With<GltfPreviewBackdropCamera>,
            Without<GltfPreviewSceneCamera>,
            Without<GltfPreviewKeyLight>,
            Without<GltfPreviewRimLight>,
        ),
    >,
    key_light: Query<
        'w,
        's,
        (&'static mut DirectionalLight, &'static mut Transform),
        (
            With<GltfPreviewKeyLight>,
            Without<GltfPreviewSceneCamera>,
            Without<GltfPreviewBackdropCamera>,
            Without<GltfPreviewRimLight>,
        ),
    >,
    rim_light: Query<
        'w,
        's,
        (&'static mut DirectionalLight, &'static mut Transform),
        (
            With<GltfPreviewRimLight>,
            Without<GltfPreviewSceneCamera>,
            Without<GltfPreviewBackdropCamera>,
            Without<GltfPreviewKeyLight>,
        ),
    >,
}

fn deactivate_preview_cameras(rig: &Option<GltfPreviewRig>, queries: &mut TargetSyncRigQueries) {
    let Some(rig) = rig else {
        return;
    };
    if let Ok((mut cam, ..)) = queries.scene_cam.get_mut(rig.scene_camera)
        && cam.is_active
    {
        cam.is_active = false;
    }
    if let Ok(mut cam) = queries.backdrop_cam.get_mut(rig.backdrop_camera)
        && cam.is_active
    {
        cam.is_active = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_gltf_preview_target(
    mut commands: Commands,
    target: Res<CharacterPreviewTarget>,
    rendering: Option<Res<hiraku_engine::RenderingSettings>>,
    asset_server: Option<Res<AssetServer>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    mut materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut runtime: ResMut<GltfPreviewRuntime>,
    mut output: ResMut<GltfCharacterPreviewOutput>,
    mut rig_queries: TargetSyncRigQueries,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let project_changed = runtime.loaded_project_root.as_deref()
        != Some(target.project_root.as_path())
        || runtime.loaded_project_revision != target.project_revision;

    if !target.active || target.kind != ActorKind::Gltf {
        runtime.active = false;
        runtime.paused = target.paused;
        deactivate_preview_cameras(&runtime.rig, &mut rig_queries);
        if project_changed && runtime.loaded_model_path.is_some() {
            runtime.reset_scene_entities(&mut commands);
            runtime.loaded_project_root = None;
            runtime.loaded_character_id = None;
            runtime.loaded_model_path = None;
            runtime.last_camera_state = None;
            *output = GltfCharacterPreviewOutput::default();
        }
        return;
    }

    let was_active = runtime.active;
    let was_paused = runtime.paused;
    runtime.active = true;
    runtime.paused = target.paused;
    if !was_active || (was_paused && !target.paused) {
        runtime.skip_next_step_dt = true;
    }

    let Some(doc) = target.doc.as_ref() else {
        if runtime.loaded_model_path.is_some() || runtime.gltf_handle.is_some() {
            runtime.reset_scene_entities(&mut commands);
            runtime.loaded_character_id = None;
            runtime.loaded_model_path = None;
        }
        deactivate_preview_cameras(&runtime.rig, &mut rig_queries);
        output.handle = None;
        output.size = UVec2::ZERO;
        output.source_size = UVec2::ZERO;
        output.loading = true;
        output.status = Some("Waiting for 3D glTF character document...".to_string());
        return;
    };

    let model_path = doc.gltf.model.trim();
    if model_path.is_empty() {
        if runtime.loaded_model_path.is_some() || runtime.gltf_handle.is_some() {
            runtime.reset_scene_entities(&mut commands);
            runtime.loaded_character_id = target.character_id.clone();
            runtime.loaded_model_path = None;
        }
        deactivate_preview_cameras(&runtime.rig, &mut rig_queries);
        output.handle = None;
        output.size = UVec2::ZERO;
        output.source_size = UVec2::ZERO;
        output.loading = true;
        output.status = Some("No 3D glTF model configured.".to_string());
        return;
    }

    let (Some(meshes), Some(materials)) = (meshes.as_deref_mut(), materials.as_deref_mut()) else {
        return;
    };

    let mut needs_redraw = false;

    let desired_res = clamp_preview_resolution(doc.gltf.camera.resolution);
    let was_uninitialized = runtime.rig.is_none();
    let rig = runtime.ensure_rig(
        &mut commands,
        &mut images,
        meshes,
        materials,
        &doc.gltf.camera,
        &doc.gltf.shading,
        target.orbit_yaw,
        target.orbit_pitch,
        target.backdrop,
    );
    if was_uninitialized {
        needs_redraw = true;
    }

    // Recreate the offscreen target image cleanly only when resolution dimensions change.
    if rig.target_size != desired_res {
        let new_target = images.add(new_preview_target_image(desired_res.x, desired_res.y));
        rig.target_image = new_target.clone();
        rig.target_size = desired_res;
        commands
            .entity(rig.scene_camera)
            .try_insert(RenderTarget::Image(new_target.clone().into()));
        commands
            .entity(rig.backdrop_camera)
            .try_insert(RenderTarget::Image(new_target.clone().into()));
        if let Some(mut mat) = materials.get_mut(&rig.backdrop_material) {
            mat.uv_transform = compute_checker_uv_transform(desired_res);
        }
        if !output.loading && runtime.posed_once {
            output.handle = Some(new_target);
            output.size = desired_res;
            output.source_size = desired_res;
        }
        needs_redraw = true;
    }

    // Reload scene cleanly when project, character, or model path changes.
    let character_changed = runtime.loaded_character_id != target.character_id;
    let model_changed = runtime.loaded_model_path.as_deref() != Some(model_path);
    if project_changed || character_changed || model_changed {
        runtime.reset_scene_entities(&mut commands);
        runtime.loaded_project_root = Some(target.project_root.clone());
        runtime.loaded_project_revision = target.project_revision;
        runtime.loaded_character_id = target.character_id.clone();
        runtime.loaded_model_path = Some(model_path.to_owned());
        runtime.last_replay_nonce = target.replay_nonce;

        if let Some(asset_server) = asset_server.as_deref() {
            let handle: Handle<Gltf> = asset_server.load(model_path.to_owned());
            if project_changed {
                asset_server.reload(model_path.to_owned());
            }
            runtime.gltf_handle = Some(handle);
        }

        output.handle = None;
        output.size = UVec2::ZERO;
        output.source_size = UVec2::ZERO;
        output.loading = true;
        output.status = Some(format!("Loading `{model_path}`..."));
        needs_redraw = true;
    }

    // Attach, live-update, or remove `ToonSurfaceRoot` on `scene_holder` according to
    // `doc.gltf.shading`.
    if runtime.applied_shading.as_ref() != Some(&doc.gltf.shading)
        && let Some(rig) = runtime.rig.as_ref()
    {
        match &doc.gltf.shading {
            GltfShadingConfig::Toon(toon_cfg) => {
                commands
                    .entity(rig.scene_holder)
                    .try_insert(ToonSurfaceRoot(toon_cfg.clone()));
            }
            GltfShadingConfig::Pbr => {
                commands
                    .entity(rig.scene_holder)
                    .try_remove::<ToonSurfaceRoot>();
            }
        }
        runtime.applied_shading = Some(doc.gltf.shading.clone());
        needs_redraw = true;
    }

    // Live camera framing, orbit, backdrop, and lighting updates.
    let desired_cam_state = AppliedCameraState {
        camera: doc.gltf.camera.clone(),
        orbit_yaw: target.orbit_yaw,
        orbit_pitch: target.orbit_pitch,
        backdrop: target.backdrop,
    };
    let cam_state_changed = runtime.last_camera_state.as_ref() != Some(&desired_cam_state);
    if cam_state_changed {
        runtime.last_camera_state = Some(desired_cam_state);
        needs_redraw = true;
    }

    let cameras_should_render = !runtime.load_failed;
    let checker_active = cameras_should_render && target.backdrop == PreviewBackdrop::Checker;
    let scene_clear_color = match target.backdrop {
        PreviewBackdrop::Checker => ClearColorConfig::None,
        PreviewBackdrop::Dark => ClearColorConfig::Custom(BACKDROP_DARK_COLOR),
        PreviewBackdrop::Light => ClearColorConfig::Custom(BACKDROP_LIGHT_COLOR),
    };
    let render_settings = rendering.as_deref().copied().unwrap_or_default();
    let target_tonemapping = render_settings.bevy_tonemapping();
    let target_dither = render_settings.bevy_deband_dither();
    let tonemapped = !matches!(
        render_settings.tonemapping,
        hiraku_engine::TonemappingMode::None
    );
    let intensity = effective_light_intensity(doc.gltf.camera.light_intensity);
    let (ambient_scale, key_scale, rim_scale) = rig_light_scales(&doc.gltf.shading, tonemapped);
    let look_at = sanitized_look_at(doc.gltf.camera.look_at);
    // Checker backdrop shares `target_image` via a second SDR pass with `LoadOp::Load`,
    // so only attach `Hdr` when `scene_camera` clears directly (Dark/Light backdrops);
    // `Tonemapping` still applies in-shader in Checker mode.
    let target_hdr = render_settings.hdr && !checker_active;

    if let Some(rig) = runtime.rig.as_ref() {
        if let Ok((
            mut cam,
            mut cam_tf,
            mut proj,
            mut ambient,
            mut current_tonemapping,
            mut current_dither,
            has_hdr,
        )) = rig_queries.scene_cam.get_mut(rig.scene_camera)
        {
            if *current_tonemapping != target_tonemapping {
                *current_tonemapping = target_tonemapping;
                needs_redraw = true;
            }
            if *current_dither != target_dither {
                *current_dither = target_dither;
                needs_redraw = true;
            }
            if has_hdr != target_hdr {
                if target_hdr {
                    commands.entity(rig.scene_camera).insert(bevy::camera::Hdr);
                } else {
                    commands
                        .entity(rig.scene_camera)
                        .remove::<bevy::camera::Hdr>();
                }
                needs_redraw = true;
            }
            if cam.is_active != cameras_should_render {
                cam.is_active = cameras_should_render;
                needs_redraw = true;
            }
            if cam_state_changed {
                cam.clear_color = scene_clear_color;
                needs_redraw = true;
            }
            let next_tf = compute_orbit_camera_transform(
                &doc.gltf.camera,
                target.orbit_yaw,
                target.orbit_pitch,
            );
            if *cam_tf != next_tf {
                *cam_tf = next_tf;
                needs_redraw = true;
            }
            let next_proj = compute_camera_projection(&doc.gltf.camera);
            *proj = next_proj;
            let desired_brightness = ambient_scale * intensity;
            if (ambient.brightness - desired_brightness).abs() > 0.1 {
                ambient.brightness = desired_brightness;
                needs_redraw = true;
            }
        }
        if let Ok(mut cam) = rig_queries.backdrop_cam.get_mut(rig.backdrop_camera)
            && cam.is_active != checker_active
        {
            cam.is_active = checker_active;
            needs_redraw = true;
        }
        if let Ok((mut light, mut tf)) = rig_queries.key_light.get_mut(rig.key_light) {
            let desired_illum = key_scale * intensity;
            if (light.illuminance - desired_illum).abs() > 0.5 {
                light.illuminance = desired_illum;
                needs_redraw = true;
            }
            let next_tf = Transform::from_xyz(1.6, 2.4, 3.0).looking_at(look_at, Vec3::Y);
            if *tf != next_tf {
                *tf = next_tf;
                needs_redraw = true;
            }
        }
        if let Ok((mut light, mut tf)) = rig_queries.rim_light.get_mut(rig.rim_light) {
            let desired_illum = rim_scale * intensity;
            if (light.illuminance - desired_illum).abs() > 0.5 {
                light.illuminance = desired_illum;
                needs_redraw = true;
            }
            let next_tf = Transform::from_xyz(-2.0, 1.8, 1.4).looking_at(look_at, Vec3::Y);
            if *tf != next_tf {
                *tf = next_tf;
                needs_redraw = true;
            }
        }
    }

    // Compose pose (morph weights + node visibility), preserving 0.0 baseline for any
    // previously known morph target names so live Composer deletions also reset cleanly.
    let mut composed_pose = compose_preview_gltf_pose(doc, &target.selected_poses);
    for morph_name in composed_pose.morphs.keys() {
        runtime.known_morph_names.insert(morph_name.clone());
    }
    for known_name in &runtime.known_morph_names {
        composed_pose
            .morphs
            .entry(known_name.clone())
            .or_insert(0.0);
    }
    if runtime.desired_pose != composed_pose {
        runtime.desired_pose = composed_pose;
        needs_redraw = true;
    }

    // Drive active skeletal motion, transition clips, and replay nonce.
    let desired_motion = resolve_preview_motion(doc, target.selected_motion.as_deref());
    let replayed = target.replay_nonce != runtime.last_replay_nonce;
    runtime.last_replay_nonce = target.replay_nonce;

    match desired_motion {
        Some(next_spec) => {
            if replayed {
                runtime.skeletal.start_immediate(next_spec.clone());
                runtime.last_motion_spec = Some(next_spec);
                runtime.skip_next_step_dt = true;
                needs_redraw = true;
            } else {
                let prev_id = runtime.skeletal.current_motion().map(str::to_owned);
                match prev_id {
                    None => {
                        runtime.skeletal.start_immediate(next_spec.clone());
                        runtime.last_motion_spec = Some(next_spec);
                        runtime.skip_next_step_dt = true;
                        needs_redraw = true;
                    }
                    Some(from_id) if from_id != next_spec.id => {
                        let matched = resolve_preview_transition(
                            &doc.transitions,
                            &from_id,
                            &next_spec.id,
                        )
                        .filter(|spec| {
                            !runtime.spawned_scene
                                || runtime.clip_nodes.contains_key(&spec.clip_name)
                        });
                        let fade = default_fade_for_doc(doc);
                        runtime.skeletal.request_motion(next_spec.clone(), fade, matched);
                        runtime.last_motion_spec = Some(next_spec);
                        runtime.skip_next_step_dt = true;
                        needs_redraw = true;
                    }
                    Some(_) => {
                        let clip_changed = runtime
                            .last_motion_spec
                            .as_ref()
                            .is_some_and(|prev| prev.clip_name != next_spec.clip_name);
                        if clip_changed {
                            let fade = default_fade_for_doc(doc);
                            runtime.skeletal.request_motion(next_spec.clone(), fade, None);
                            runtime.last_motion_spec = Some(next_spec);
                            needs_redraw = true;
                        } else if runtime
                            .skeletal
                            .update_active_motion_params(next_spec.looped, next_spec.speed)
                        {
                            runtime.last_motion_spec = Some(next_spec);
                            needs_redraw = true;
                        }
                    }
                }
            }
        }
        None => {
            if runtime.last_motion_spec.is_some() || runtime.skeletal.current_motion().is_some() {
                runtime.skeletal.clear();
                runtime.last_motion_spec = None;
                needs_redraw = true;
            }
        }
    }

    if needs_redraw && !runtime.load_failed {
        redraw.write(RequestRedraw);
    }
}

#[derive(SystemParam)]
struct SceneSyncAssets<'w> {
    asset_server: Option<Res<'w, AssetServer>>,
    gltfs: Option<Res<'w, Assets<Gltf>>>,
    clips: Option<Res<'w, Assets<AnimationClip>>>,
    graphs: Option<ResMut<'w, Assets<AnimationGraph>>>,
    meshes: Option<Res<'w, Assets<Mesh>>>,
    device: Option<Res<'w, bevy::render::renderer::RenderDevice>>,
    spawner: Option<Res<'w, WorldInstanceSpawner>>,
}

#[derive(SystemParam)]
struct SceneSyncQueries<'w, 's> {
    instances: Query<'w, 's, (&'static WorldInstance, &'static ChildOf)>,
    parents: Query<'w, 's, &'static ChildOf>,
    renderables: Query<
        'w,
        's,
        (Entity, Option<&'static GltfPreviewDecorated>),
        (
            Or<(
                With<Mesh3d>,
                With<PointLight>,
                With<SpotLight>,
                With<DirectionalLight>,
            )>,
            Without<GltfPreviewKeyLight>,
            Without<GltfPreviewRimLight>,
            Without<HirakuToonCompanionOf>,
        ),
    >,
    named_nodes: Query<'w, 's, (Entity, &'static Name, Option<&'static Visibility>)>,
    morph_nodes: Query<'w, 's, (Entity, &'static mut MorphWeights)>,
    mesh_morphs: Query<
        'w,
        's,
        (Entity, &'static Mesh3d, &'static mut MeshMorphWeights),
        Without<HirakuToonCompanionOf>,
    >,
    anim_players: Query<'w, 's, (Entity, &'static mut AnimationPlayer)>,
    cameras: Query<
        'w,
        's,
        &'static mut Camera,
        Or<(With<GltfPreviewSceneCamera>, With<GltfPreviewBackdropCamera>)>,
    >,
}

/// Runs in `PostUpdate` BEFORE `bevy::app::AnimationSystems` so newly spawned scenes apply
/// their exact morph weights, node visibility, and skeletal frame before the first skinning pass.
fn sync_gltf_preview_scene(
    mut commands: Commands,
    time: Res<Time>,
    mut assets: SceneSyncAssets,
    mut runtime: ResMut<GltfPreviewRuntime>,
    mut output: ResMut<GltfCharacterPreviewOutput>,
    mut queries: SceneSyncQueries,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !runtime.active || runtime.load_failed {
        return;
    }

    let Some((scene_holder, scene_camera, backdrop_camera, target_image, target_size)) =
        runtime.rig.as_ref().map(|rig| {
            (
                rig.scene_holder,
                rig.scene_camera,
                rig.backdrop_camera,
                rig.target_image.clone(),
                rig.target_size,
            )
        })
    else {
        return;
    };

    let has_gpu = assets.device.is_some();

    // 1. Wait for glTF asset load and spawn `WorldAssetRoot` + build `AnimationGraph`.
    if !runtime.spawned_scene {
        let Some(gltf_handle) = runtime.gltf_handle.clone() else {
            return;
        };
        let Some(asset_server) = assets.asset_server.as_deref() else {
            return;
        };

        if matches!(asset_server.load_state(gltf_handle.id()), LoadState::Failed(_)) {
            let model_label = runtime
                .loaded_model_path
                .clone()
                .unwrap_or_else(|| "unknown model".to_string());
            runtime.load_failed = true;
            if let Ok(mut cam) = queries.cameras.get_mut(scene_camera) {
                cam.is_active = false;
            }
            if let Ok(mut cam) = queries.cameras.get_mut(backdrop_camera) {
                cam.is_active = false;
            }
            output.handle = None;
            output.size = UVec2::ZERO;
            output.source_size = UVec2::ZERO;
            output.loading = true;
            output.status = Some(format!("Failed to load glTF model `{model_label}`."));
            return;
        }

        redraw.write(RequestRedraw);
        if !asset_server.is_loaded_with_dependencies(gltf_handle.id()) {
            return;
        }
        let Some(gltf_assets) = assets.gltfs.as_deref() else {
            return;
        };
        let Some(gltf) = gltf_assets.get(&gltf_handle) else {
            return;
        };
        let Some(scene_handle) = gltf
            .default_scene
            .clone()
            .or_else(|| gltf.scenes.first().cloned())
        else {
            let model_label = runtime
                .loaded_model_path
                .clone()
                .unwrap_or_else(|| "unknown model".to_string());
            runtime.load_failed = true;
            if let Ok(mut cam) = queries.cameras.get_mut(scene_camera) {
                cam.is_active = false;
            }
            if let Ok(mut cam) = queries.cameras.get_mut(backdrop_camera) {
                cam.is_active = false;
            }
            output.handle = None;
            output.size = UVec2::ZERO;
            output.source_size = UVec2::ZERO;
            output.loading = true;
            output.status = Some(format!("glTF model `{model_label}` contains no scenes."));
            return;
        };

        commands.entity(scene_holder).with_children(|children| {
            children.spawn(WorldAssetRoot(scene_handle));
        });

        if let Some(graphs_mut) = assets.graphs.as_deref_mut() {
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
            runtime.graph_handle = Some(graphs_mut.add(graph));
            runtime.clip_nodes = clip_nodes;
        }

        runtime.spawned_scene = true;
        return;
    }

    // 2. Wait for `WorldInstanceSpawner` to instantiate the scene hierarchy.
    if !runtime.instance_ready {
        redraw.write(RequestRedraw);
        let ready = match assets.spawner.as_deref() {
            Some(spawner) => queries.instances.iter().any(|(instance, parent)| {
                parent.parent() == scene_holder && spawner.instance_is_ready(**instance)
            }),
            None => !has_gpu,
        };
        if !ready {
            return;
        }
        runtime.instance_ready = true;
    }

    // 3. Tag all descendant meshes and glTF-authored lights with `RenderLayers::layer(12)`.
    let preview_layer = RenderLayers::layer(GLTF_PREVIEW_LAYER);
    let mut decorated_any = false;
    for (entity, decorated) in &queries.renderables {
        let already_tagged = decorated.is_some_and(|dec| dec.holder == scene_holder);
        if already_tagged {
            continue;
        }
        if queries
            .parents
            .iter_ancestors(entity)
            .any(|anc| anc == scene_holder)
        {
            commands.entity(entity).try_insert((
                preview_layer.clone(),
                GltfPreviewDecorated {
                    holder: scene_holder,
                },
            ));
            decorated_any = true;
        }
    }
    if decorated_any {
        redraw.write(RequestRedraw);
    }

    // 4. Apply node visibility (`show_nodes` / `hide_nodes`) and restore previously hidden/shown
    //    nodes when poses are cleared or replaced.
    for (entity, name, current_vis) in &queries.named_nodes {
        if !queries
            .parents
            .iter_ancestors(entity)
            .any(|anc| anc == scene_holder)
        {
            continue;
        }
        if let Some(&visible) = runtime.desired_pose.node_visibility.get(name.as_str()) {
            runtime
                .modified_node_originals
                .entry(entity)
                .or_insert_with(|| current_vis.copied().unwrap_or(Visibility::Inherited));
            let desired_vis = if visible {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
            if current_vis != Some(&desired_vis) {
                commands.entity(entity).try_insert(desired_vis);
                redraw.write(RequestRedraw);
            }
        } else if let Some(original_vis) = runtime.modified_node_originals.remove(&entity)
            && current_vis != Some(&original_vis)
        {
            commands.entity(entity).try_insert(original_vis);
            redraw.write(RequestRedraw);
        }
    }

    // 5. Apply morph target weights to BOTH `MorphWeights` and `MeshMorphWeights`.
    if !runtime.desired_pose.morphs.is_empty()
        && let Some(meshes) = assets.meshes.as_deref()
    {
        for (entity, mut morph_weights) in &mut queries.morph_nodes {
            if !queries
                .parents
                .iter_ancestors(entity)
                .any(|anc| anc == scene_holder)
            {
                continue;
            }
            let Some(first_mesh) = morph_weights.first_mesh().cloned() else {
                continue;
            };
            let Some(target_names) = meshes
                .get(&first_mesh)
                .and_then(Mesh::morph_target_names)
            else {
                continue;
            };
            let weights = morph_weights.weights_mut();
            for (idx, target_name) in target_names.iter().enumerate() {
                if let Some(&desired) = runtime.desired_pose.morphs.get(target_name)
                    && let Some(slot) = weights.get_mut(idx)
                    && (*slot - desired).abs() > 1e-5
                {
                    *slot = desired;
                    redraw.write(RequestRedraw);
                }
            }
        }
        for (entity, mesh3d, mut mesh_morph) in &mut queries.mesh_morphs {
            let MeshMorphWeights::Value { weights } = &mut *mesh_morph else {
                continue;
            };
            if !queries
                .parents
                .iter_ancestors(entity)
                .any(|anc| anc == scene_holder)
            {
                continue;
            }
            let Some(target_names) = meshes
                .get(&mesh3d.0)
                .and_then(Mesh::morph_target_names)
            else {
                continue;
            };
            for (idx, target_name) in target_names.iter().enumerate() {
                if let Some(&desired) = runtime.desired_pose.morphs.get(target_name)
                    && let Some(slot) = weights.get_mut(idx)
                    && (*slot - desired).abs() > 1e-5
                {
                    *slot = desired;
                    redraw.write(RequestRedraw);
                }
            }
        }
    }

    // 6. Install `AnimationGraphHandle` on descendant `AnimationPlayer` entities.
    let mut graph_just_installed = false;
    if let Some(graph_handle) = runtime.graph_handle.clone() {
        for (player_entity, _) in &queries.anim_players {
            if !runtime.graph_installed_on.contains(&player_entity)
                && queries
                    .parents
                    .iter_ancestors(player_entity)
                    .any(|anc| anc == scene_holder)
            {
                commands
                    .entity(player_entity)
                    .try_insert(AnimationGraphHandle(graph_handle.clone()));
                runtime.graph_installed_on.insert(player_entity);
                graph_just_installed = true;
            }
        }
    }

    // 7. Advance skeletal state machine and apply clip seek times & blend weights.
    let skip_dt = std::mem::take(&mut runtime.skip_next_step_dt);
    let step_dt = if runtime.posed_once && !graph_just_installed && !runtime.paused && !skip_dt {
        time.delta_secs().clamp(0.0, MAX_PREVIEW_STEP_DT)
    } else {
        0.0
    };
    {
        let clips_ref = assets.clips.as_deref();
        let runtime_mut = &mut *runtime;
        let clip_nodes_ref = &runtime_mut.clip_nodes;
        runtime_mut.skeletal.tick(step_dt, |clip_name| {
            let (_, handle) = clip_nodes_ref.get(clip_name)?;
            clips_ref
                .and_then(|clips| clips.get(handle))
                .map(AnimationClip::duration)
        });
    }

    let samples = runtime.skeletal.samples();
    for (player_entity, mut player) in &mut queries.anim_players {
        if !queries
            .parents
            .iter_ancestors(player_entity)
            .any(|anc| anc == scene_holder)
        {
            continue;
        }
        let mut active_nodes = HashSet::with_capacity(samples.len());
        for sample in &samples {
            if let Some(&(node_idx, _)) = runtime.clip_nodes.get(&sample.clip_name) {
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

    let has_active_clip = samples
        .iter()
        .any(|sample| runtime.clip_nodes.contains_key(&sample.clip_name));
    if (!runtime.paused && runtime.skeletal.is_animating() && has_active_clip)
        || graph_just_installed
    {
        redraw.write(RequestRedraw);
    }

    // 8. Gate initial publish until RenderLayers & AnimationGraphHandle have flushed and
    //    the first posed/animated frame is ready for GPU rendering (zero T-pose flash).
    if !runtime.posed_once {
        redraw.write(RequestRedraw);
        if !graph_just_installed && !decorated_any {
            runtime.posed_once = true;
            output.handle = Some(target_image);
            output.size = target_size;
            output.source_size = target_size;
            output.loading = false;
            output.status = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::PrimitiveTopology;

    fn sample_shinano_doc() -> CharacterDocument {
        let mut doc = CharacterDocument::new_with_kind("shinano", ActorKind::Gltf);
        doc.slots = vec!["expression".into(), "outfit".into()];
        doc.basis = vec!["neutral".into()];
        doc.gltf.model = "models/shinano.glb".into();
        doc.gltf.camera = CharacterGltfCameraDoc {
            distance: 2.15,
            fov_deg: 32.0,
            look_at: [0.0, 0.78, 0.0],
            offset: [0.0, 0.0],
            resolution: [1024, 1536],
            light_intensity: 1.35,
        };
        doc.gltf.poses.insert(
            "neutral".into(),
            CharacterGltfPoseDoc {
                slot: None,
                morphs: BTreeMap::new(),
                show_nodes: vec!["Cloth_sweater".into()],
                hide_nodes: vec![],
            },
        );
        doc.gltf.poses.insert(
            "smile".into(),
            CharacterGltfPoseDoc {
                slot: Some("expression".into()),
                morphs: BTreeMap::from([("expr_smile".into(), 1.0)]),
                show_nodes: vec![],
                hide_nodes: vec![],
            },
        );
        doc.gltf.poses.insert(
            "joy".into(),
            CharacterGltfPoseDoc {
                slot: Some("expression".into()),
                morphs: BTreeMap::from([("expr_joy".into(), 0.85)]),
                show_nodes: vec![],
                hide_nodes: vec![],
            },
        );
        doc.gltf.poses.insert(
            "blush".into(),
            CharacterGltfPoseDoc {
                slot: None,
                morphs: BTreeMap::from([("expr_blush".into(), 0.5)]),
                show_nodes: vec![],
                hide_nodes: vec![],
            },
        );
        doc.gltf.poses.insert(
            "sweater_off".into(),
            CharacterGltfPoseDoc {
                slot: Some("outfit".into()),
                morphs: BTreeMap::new(),
                show_nodes: vec![],
                hide_nodes: vec!["Cloth_sweater".into()],
            },
        );
        doc.gltf.poses.insert(
            "sweater_on".into(),
            CharacterGltfPoseDoc {
                slot: Some("outfit".into()),
                morphs: BTreeMap::new(),
                show_nodes: vec!["Cloth_sweater".into()],
                hide_nodes: vec![],
            },
        );
        doc.transitions = vec![
            CharacterTransitionDoc {
                from: "idle_breathe".into(),
                to: "idle_side".into(),
                clip: "turn_front_to_side".into(),
                entry_fade_ms: Some(80),
                exit_fade_ms: None,
            },
            CharacterTransitionDoc {
                from: "idle_side".into(),
                to: "idle_breathe".into(),
                clip: "turn_side_to_front".into(),
                entry_fade_ms: Some(80),
                exit_fade_ms: Some(100),
            },
            CharacterTransitionDoc {
                from: "idle_breathe".into(),
                to: "*".into(),
                clip: "generic_exit_breathe".into(),
                entry_fade_ms: Some(90),
                exit_fade_ms: Some(90),
            },
            CharacterTransitionDoc {
                from: "*".into(),
                to: "wave".into(),
                clip: "generic_to_wave".into(),
                entry_fade_ms: Some(60),
                exit_fade_ms: Some(60),
            },
        ];
        doc.default_motion = Some("idle_breathe".into());
        doc.default_fade_ms = Some(180);
        doc
    }

    #[test]
    fn pose_slot_composition_and_morph_baseline_reset() {
        let doc = sample_shinano_doc();

        // Basis only: every declared morph starts at 0.0, Cloth_sweater is shown.
        let base = compose_preview_gltf_pose(&doc, &[]);
        assert_eq!(base.morphs.get("expr_smile"), Some(&0.0));
        assert_eq!(base.morphs.get("expr_joy"), Some(&0.0));
        assert_eq!(base.morphs.get("expr_blush"), Some(&0.0));
        assert_eq!(base.node_visibility.get("Cloth_sweater"), Some(&true));

        // Slot replacement: `smile` then `joy` share slot `"expression"` -> `joy` replaces `smile`
        // and `expr_smile` resets cleanly to 0.0; unslotted `blush` composes alongside `joy`.
        let composed = compose_preview_gltf_pose(
            &doc,
            &["smile".into(), "joy".into(), "blush".into()],
        );
        assert_eq!(composed.morphs.get("expr_smile"), Some(&0.0));
        assert!((composed.morphs["expr_joy"] - 0.85).abs() < 1e-5);
        assert!((composed.morphs["expr_blush"] - 0.5).abs() < 1e-5);

        // Deselecting all poses resets every expression morph back to 0.0.
        let cleared = compose_preview_gltf_pose(&doc, &[]);
        assert_eq!(cleared.morphs.get("expr_smile"), Some(&0.0));
        assert_eq!(cleared.morphs.get("expr_joy"), Some(&0.0));
        assert_eq!(cleared.morphs.get("expr_blush"), Some(&0.0));
    }

    #[test]
    fn node_visibility_resolution_for_outfit_slot_and_basis() {
        let doc = sample_shinano_doc();

        // `neutral` (basis) shows Cloth_sweater, `sweater_off` hides it.
        let off = compose_preview_gltf_pose(&doc, &["sweater_off".into()]);
        assert_eq!(off.node_visibility.get("Cloth_sweater"), Some(&false));

        // Selecting `sweater_on` after `sweater_off` replaces the `"outfit"` slot -> shown again.
        let back_on =
            compose_preview_gltf_pose(&doc, &["sweater_off".into(), "sweater_on".into()]);
        assert_eq!(back_on.node_visibility.get("Cloth_sweater"), Some(&true));

        // Returning to basis (`neutral`) restores Cloth_sweater visibility to true.
        let neutral = compose_preview_gltf_pose(&doc, &[]);
        assert_eq!(neutral.node_visibility.get("Cloth_sweater"), Some(&true));
    }

    #[test]
    fn orbit_camera_transform_matches_actor_gltf_at_zero_and_orbits_cleanly() {
        let cam = CharacterGltfCameraDoc {
            distance: 2.15,
            fov_deg: 32.0,
            look_at: [0.2, 0.78, -0.1],
            offset: [0.0, 0.0],
            resolution: [1024, 1536],
            light_intensity: 1.35,
        };

        // At (0, 0), must match `actor_gltf.rs`: `look_at + (0, 0, distance)` looking at `look_at`.
        let expected_zero =
            Transform::from_translation(Vec3::new(0.2, 0.78, -0.1 + 2.15))
                .looking_at(Vec3::new(0.2, 0.78, -0.1), Vec3::Y);
        let actual_zero = compute_orbit_camera_transform(&cam, 0.0, 0.0);
        assert!(
            actual_zero
                .translation
                .abs_diff_eq(expected_zero.translation, 1e-5)
        );
        assert!(actual_zero.rotation.abs_diff_eq(expected_zero.rotation, 1e-5));

        // Orbiting by yaw = +PI/2 places camera on +X at exact `distance` from `look_at`.
        let orbited_yaw = compute_orbit_camera_transform(&cam, std::f32::consts::FRAC_PI_2, 0.0);
        let look_at = Vec3::from_array(cam.look_at);
        assert!(((orbited_yaw.translation - look_at).length() - cam.distance).abs() < 1e-4);
        assert!(
            orbited_yaw
                .translation
                .abs_diff_eq(look_at + Vec3::new(cam.distance, 0.0, 0.0), 1e-4)
        );

        // Orbiting pitch is clamped away from gimbal poles and preserves radius.
        let orbited_pitch = compute_orbit_camera_transform(&cam, 0.35, 10.0);
        assert!(((orbited_pitch.translation - look_at).length() - cam.distance).abs() < 1e-4);
        assert!(orbited_pitch.translation.y > look_at.y);

        // Non-finite yaw/pitch fall back cleanly to (0, 0).
        let fallback = compute_orbit_camera_transform(&cam, f32::NAN, f32::INFINITY);
        assert!(fallback.translation.abs_diff_eq(expected_zero.translation, 1e-5));
    }

    #[test]
    fn transition_rule_matching_and_skeletal_playback_controls() {
        let doc = sample_shinano_doc();

        // Priority 1: exact match beats single-ended wildcard (`idle_breathe -> *`).
        let exact = resolve_preview_transition(&doc.transitions, "idle_breathe", "idle_side")
            .expect("exact transition matched");
        assert_eq!(exact.clip_name, "turn_front_to_side");
        assert_eq!(exact.entry_fade, Duration::from_millis(80));
        assert_eq!(exact.exit_fade, DEFAULT_GLTF_TRANSITION_FADE);

        // Priority 2: single-ended wildcard matches when no exact rule exists.
        let wild_from = resolve_preview_transition(&doc.transitions, "idle_breathe", "idle_calm")
            .expect("wildcard-to transition matched");
        assert_eq!(wild_from.clip_name, "generic_exit_breathe");

        let wild_to = resolve_preview_transition(&doc.transitions, "idle_calm", "wave")
            .expect("wildcard-from transition matched");
        assert_eq!(wild_to.clip_name, "generic_to_wave");

        // No match -> None (falls back to direct skeletal crossfade).
        assert!(resolve_preview_transition(&doc.transitions, "idle_calm", "idle_side").is_none());

        // Drive skeletal state machine through `idle_breathe -> turn_front_to_side -> idle_side`.
        let durations = BTreeMap::from([
            ("idle_breathe", 2.0_f32),
            ("idle_side", 2.0_f32),
            ("turn_front_to_side", 0.5_f32),
            ("wave", 1.0_f32),
        ]);
        let dur = |name: &str| durations.get(name).copied();

        let mut machine = PreviewSkeletalMachine::default();
        machine.start_immediate(PreviewMotionSpec {
            id: "idle_breathe".into(),
            clip_name: "idle_breathe".into(),
            looped: true,
            speed: 1.0,
        });
        assert!(machine.is_animating());

        machine.request_motion(
            PreviewMotionSpec {
                id: "idle_side".into(),
                clip_name: "idle_side".into(),
                looped: true,
                speed: 1.0,
            },
            Duration::from_millis(180),
            Some(exact),
        );
        // Mid entry_fade (40ms): weights across idle_breathe + turn_front_to_side sum to 1.0.
        machine.tick(0.04, dur);
        let mid = machine.samples();
        assert_eq!(mid.len(), 2);
        let sum: f32 = mid.iter().map(|s| s.weight).sum();
        assert!((sum - 1.0).abs() < 1e-4);

        // Advance through bridge + exit_fade -> settled cleanly on `idle_side`.
        machine.tick(0.04, dur);
        machine.tick(0.35, dur);
        machine.tick(0.15, dur);
        let settled = machine.samples();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].clip_name, "idle_side");
        assert!((settled[0].weight - 1.0).abs() < 1e-5);

        // One-shot `!looped` clip (`wave`): animates until duration, holds last frame, then idles.
        machine.start_immediate(PreviewMotionSpec {
            id: "wave".into(),
            clip_name: "wave".into(),
            looped: false,
            speed: 1.0,
        });
        assert!(machine.is_animating());
        machine.tick(0.4, dur);
        assert!(machine.is_animating());
        assert!((machine.samples()[0].elapsed - 0.4).abs() < 1e-5);

        machine.tick(0.8, dur);
        assert!(!machine.is_animating(), "completed one-shot should stop requesting redraws");
        assert!((machine.samples()[0].elapsed - 1.0).abs() < 1e-5, "must hold last frame");

        // Replay resets elapsed to 0.0 and resumes animation.
        machine.start_immediate(PreviewMotionSpec {
            id: "wave".into(),
            clip_name: "wave".into(),
            looped: false,
            speed: 1.0,
        });
        assert!(machine.is_animating());
        assert!((machine.samples()[0].elapsed - 0.0).abs() < 1e-5);
    }

    #[test]
    fn ecs_sync_applies_morphs_restores_node_visibility_and_deactivates_when_inactive() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .add_message::<RequestRedraw>()
            .init_resource::<CharacterPreviewTarget>()
            .init_resource::<GltfCharacterPreviewOutput>()
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_asset::<Gltf>()
            .init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>()
            .add_plugins(GltfCharacterPreviewPlugin);

        // Doc without `basis` showing `Accessory` so deselecting `hide_acc` exercises original
        // visibility restoration!
        let mut doc = CharacterDocument::new_with_kind("hero", ActorKind::Gltf);
        doc.gltf.model = "models/hero.glb".into();
        doc.gltf.poses.insert(
            "smile".into(),
            CharacterGltfPoseDoc {
                slot: Some("expression".into()),
                morphs: BTreeMap::from([("expr_smile".into(), 0.75)]),
                show_nodes: vec![],
                hide_nodes: vec![],
            },
        );
        doc.gltf.poses.insert(
            "hide_acc".into(),
            CharacterGltfPoseDoc {
                slot: Some("outfit".into()),
                morphs: BTreeMap::new(),
                show_nodes: vec![],
                hide_nodes: vec!["Accessory".into()],
            },
        );

        // Activate preview target to spawn the offscreen rig.
        *app.world_mut().resource_mut::<CharacterPreviewTarget>() = CharacterPreviewTarget {
            active: true,
            project_root: PathBuf::from("/tmp/test_project"),
            project_revision: 1,
            character_id: Some("hero".into()),
            kind: ActorKind::Gltf,
            doc: Some(doc.clone()),
            selected_poses: vec!["smile".into(), "hide_acc".into()],
            selected_motion: None,
            backdrop: PreviewBackdrop::Checker,
            paused: false,
            replay_nonce: 0,
            orbit_yaw: 0.0,
            orbit_pitch: 0.0,
        };
        app.update();

        // Populate synthetic scene descendants under the spawned `scene_holder`.
        let (scene_holder, scene_cam, backdrop_cam) = {
            let rt = app.world().resource::<GltfPreviewRuntime>();
            let rig = rt.rig.as_ref().expect("rig spawned");
            (rig.scene_holder, rig.scene_camera, rig.backdrop_camera)
        };

        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
        mesh.set_morph_target_names(vec!["expr_smile".into()]);
        let mesh_handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);

        let morph_parent = app
            .world_mut()
            .spawn((
                Mesh3d(mesh_handle.clone()),
                MorphWeights::new(vec![0.0], Some(mesh_handle.clone())).unwrap(),
                MeshMorphWeights::Value { weights: vec![0.0] },
                Transform::default(),
                Visibility::Inherited,
                ChildOf(scene_holder),
            ))
            .id();
        let acc_entity = app
            .world_mut()
            .spawn((
                Name::new("Accessory"),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(scene_holder),
            ))
            .id();

        {
            let mut rt = app.world_mut().resource_mut::<GltfPreviewRuntime>();
            rt.spawned_scene = true;
            rt.instance_ready = true;
        }

        // First update tags RenderLayers, applies morph weights + Hidden visibility.
        // Second update finishes the post-decoration reveal gate (`output.loading = false`).
        app.update();
        app.update();

        assert_eq!(
            app.world().get::<RenderLayers>(morph_parent),
            Some(&RenderLayers::layer(GLTF_PREVIEW_LAYER))
        );
        assert_eq!(
            app.world().get::<MorphWeights>(morph_parent).unwrap().weights(),
            &[0.75]
        );
        let MeshMorphWeights::Value { weights } =
            app.world().get::<MeshMorphWeights>(morph_parent).unwrap()
        else {
            panic!("expected MeshMorphWeights::Value");
        };
        assert_eq!(weights.as_slice(), &[0.75]);
        assert_eq!(
            app.world().get::<Visibility>(acc_entity),
            Some(&Visibility::Hidden)
        );
        assert!(app.world().get::<Camera>(scene_cam).unwrap().is_active);
        assert!(app.world().get::<Camera>(backdrop_cam).unwrap().is_active);
        let out = app.world().resource::<GltfCharacterPreviewOutput>();
        assert!(!out.loading);
        assert!(out.handle.is_some());

        // Deselect all poses -> morph resets to 0.0 and Accessory visibility restores to Inherited!
        app.world_mut()
            .resource_mut::<CharacterPreviewTarget>()
            .selected_poses
            .clear();
        app.update();

        assert_eq!(
            app.world().get::<MorphWeights>(morph_parent).unwrap().weights(),
            &[0.0]
        );
        assert_eq!(
            app.world().get::<Visibility>(acc_entity),
            Some(&Visibility::Inherited)
        );

        // Deactivate target -> both cameras become inactive and no RequestRedraw is emitted!
        app.world_mut()
            .resource_mut::<CharacterPreviewTarget>()
            .active = false;
        app.update();
        // Drain any RequestRedraw from prior ticks, then verify a steady inactive tick emits 0.
        app.world_mut()
            .resource_mut::<Messages<RequestRedraw>>()
            .clear();
        app.update();

        assert!(!app.world().get::<Camera>(scene_cam).unwrap().is_active);
        assert!(!app.world().get::<Camera>(backdrop_cam).unwrap().is_active);
        assert!(
            app.world()
                .resource::<Messages<RequestRedraw>>()
                .is_empty(),
            "inactive preview must not emit RequestRedraw"
        );
    }

    #[test]
    fn ecs_sync_attaches_toon_surface_root_and_balances_rig_lights() {
        use hiraku_engine::toon::{HirakuToonOutline, ToonConfig};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .add_message::<RequestRedraw>()
            .init_resource::<CharacterPreviewTarget>()
            .init_resource::<GltfCharacterPreviewOutput>()
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_asset::<Gltf>()
            .init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>()
            .add_plugins(GltfCharacterPreviewPlugin);

        let mut doc = sample_shinano_doc();
        doc.gltf.camera.light_intensity = 1.5;
        doc.gltf.shading = GltfShadingConfig::Pbr;

        *app.world_mut().resource_mut::<CharacterPreviewTarget>() = CharacterPreviewTarget {
            active: true,
            project_root: PathBuf::from("/tmp/test_toon"),
            project_revision: 1,
            character_id: Some("shinano".into()),
            kind: ActorKind::Gltf,
            doc: Some(doc.clone()),
            selected_poses: vec![],
            selected_motion: None,
            backdrop: PreviewBackdrop::Dark,
            paused: false,
            replay_nonce: 0,
            orbit_yaw: 0.0,
            orbit_pitch: 0.0,
        };
        app.update();

        let (scene_holder, scene_cam, key_light, rim_light) = {
            let rt = app.world().resource::<GltfPreviewRuntime>();
            let rig = rt.rig.as_ref().expect("rig spawned");
            (
                rig.scene_holder,
                rig.scene_camera,
                rig.key_light,
                rig.rim_light,
            )
        };

        // Spawn a sweater mesh + a synthetic outline companion to verify companion entities
        // on layer 12 are untouched by `renderables` decoration.
        let mesh_handle = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            ));
        let sweater = app
            .world_mut()
            .spawn((
                Name::new("Cloth_sweater"),
                Mesh3d(mesh_handle.clone()),
                Transform::default(),
                Visibility::Inherited,
                ChildOf(scene_holder),
            ))
            .id();
        let outline_companion = app
            .world_mut()
            .spawn((
                HirakuToonOutline,
                HirakuToonCompanionOf(sweater),
                Mesh3d(mesh_handle),
                Transform::default(),
                Visibility::Inherited,
                RenderLayers::layer(GLTF_PREVIEW_LAYER),
                ChildOf(scene_holder),
            ))
            .id();

        {
            let mut rt = app.world_mut().resource_mut::<GltfPreviewRuntime>();
            rt.spawned_scene = true;
            rt.instance_ready = true;
        }
        app.update();

        // 1. PBR mode: no ToonSurfaceRoot, lights at 280x / 2300x / 650x.
        assert!(app.world().get::<ToonSurfaceRoot>(scene_holder).is_none());
        assert!(
            (app.world().get::<AmbientLight>(scene_cam).unwrap().brightness - 280.0 * 1.5).abs()
                < 1e-2
        );
        assert!(
            (app.world()
                .get::<DirectionalLight>(key_light)
                .unwrap()
                .illuminance
                - 2300.0 * 1.5)
                .abs()
                < 1e-1
        );
        assert!(
            (app.world()
                .get::<DirectionalLight>(rim_light)
                .unwrap()
                .illuminance
                - 650.0 * 1.5)
                .abs()
                < 1e-1
        );
        assert!(
            app.world()
                .get::<GltfPreviewDecorated>(outline_companion)
                .is_none(),
            "outline companions must be left for HirakuToonPlugin sync"
        );
        assert_eq!(
            app.world().get::<RenderLayers>(outline_companion),
            Some(&RenderLayers::layer(GLTF_PREVIEW_LAYER))
        );

        // 2. Flip live to Toon -> ToonSurfaceRoot attached & rig lights switch to 220x / 2050x / 500x.
        let mut toon_cfg = ToonConfig::default();
        toon_cfg.outline_width = 1.6;
        toon_cfg.softness = 0.08;
        doc.gltf.shading = GltfShadingConfig::Toon(toon_cfg.clone());
        app.world_mut()
            .resource_mut::<CharacterPreviewTarget>()
            .doc = Some(doc.clone());
        app.update();

        assert_eq!(
            app.world().get::<ToonSurfaceRoot>(scene_holder),
            Some(&ToonSurfaceRoot(toon_cfg.clone()))
        );
        assert!(
            (app.world().get::<AmbientLight>(scene_cam).unwrap().brightness - 220.0 * 1.5).abs()
                < 1e-2
        );
        assert!(
            (app.world()
                .get::<DirectionalLight>(key_light)
                .unwrap()
                .illuminance
                - 2050.0 * 1.5)
                .abs()
                < 1e-1
        );
        assert!(
            (app.world()
                .get::<DirectionalLight>(rim_light)
                .unwrap()
                .illuminance
                - 500.0 * 1.5)
                .abs()
                < 1e-1
        );

        // 3. Live edit toon parameters -> ToonSurfaceRoot updates in-place.
        toon_cfg.outline_width = 0.75;
        doc.gltf.shading = GltfShadingConfig::Toon(toon_cfg.clone());
        app.world_mut()
            .resource_mut::<CharacterPreviewTarget>()
            .doc = Some(doc.clone());
        app.update();
        assert_eq!(
            app.world().get::<ToonSurfaceRoot>(scene_holder),
            Some(&ToonSurfaceRoot(toon_cfg))
        );

        // 4. Flip back to PBR -> ToonSurfaceRoot removed & PBR light levels restored.
        doc.gltf.shading = GltfShadingConfig::Pbr;
        app.world_mut()
            .resource_mut::<CharacterPreviewTarget>()
            .doc = Some(doc);
        app.update();
        assert!(app.world().get::<ToonSurfaceRoot>(scene_holder).is_none());
        assert!(
            (app.world().get::<AmbientLight>(scene_cam).unwrap().brightness - 280.0 * 1.5).abs()
                < 1e-2
        );
    }

    #[test]
    fn backdrop_and_scene_cameras_share_matching_msaa_setting() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .add_message::<RequestRedraw>()
            .init_resource::<CharacterPreviewTarget>()
            .init_resource::<GltfCharacterPreviewOutput>()
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_asset::<Gltf>()
            .init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>()
            .add_plugins(GltfCharacterPreviewPlugin);

        let doc = sample_shinano_doc();
        *app.world_mut().resource_mut::<CharacterPreviewTarget>() = CharacterPreviewTarget {
            active: true,
            project_root: PathBuf::from("/tmp/test_msaa"),
            project_revision: 1,
            character_id: Some("shinano".into()),
            kind: ActorKind::Gltf,
            doc: Some(doc),
            selected_poses: vec![],
            selected_motion: None,
            backdrop: PreviewBackdrop::Checker,
            paused: false,
            replay_nonce: 0,
            orbit_yaw: 0.0,
            orbit_pitch: 0.0,
        };
        app.update();

        let (scene_cam, backdrop_cam) = {
            let rt = app.world().resource::<GltfPreviewRuntime>();
            let rig = rt.rig.as_ref().expect("rig spawned");
            (rig.scene_camera, rig.backdrop_camera)
        };
        let scene_msaa = app
            .world()
            .get::<Msaa>(scene_cam)
            .expect("scene camera has explicit Msaa");
        let backdrop_msaa = app
            .world()
            .get::<Msaa>(backdrop_cam)
            .expect("backdrop camera has explicit Msaa");
        assert_eq!(
            scene_msaa, backdrop_msaa,
            "backdrop and scene cameras must share identical Msaa to share Bevy's MainTextureKey"
        );
        assert_eq!(*scene_msaa, GLTF_PREVIEW_MSAA);
    }
}
