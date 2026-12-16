//! Data-driven Video Actor runtime (multi-clip transition state machine with
//! `FirstFrameReady` gating and normalized composite crossfades).
//!
//! Each active video actor renders its outgoing and incoming video quads onto a
//! dedicated offscreen 2-cell RGBA render target (`[0..w, 0..h]` and `[w..2w, 0..h]`)
//! isolated on its own [`RenderLayers`]. Those two cells are exposed as two
//! [`LogicalCharacterPart`] children in `slot: Some(0)` under the actor's
//! [`CharacterRoot`], so [`super::character_composite`] composites them with
//! `SpriteLayer::crossfade` (normalized premultiplied `mix(outgoing, incoming, t)`
//! — overlapping body silhouettes preserve `alpha = 1.0` with zero background bleed)
//! and applies `.at()`, `.scale()`, `.rotation()`, `.offset()`, `.jitter()`,
//! `.depth()`, `.focus()`, `.tint()`, `.colorGrade()`, `.blur()`, `.dissolve()`,
//! `.clip()`, and `stage.place(actor, anchor)` identically to 2D sprites.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use bevy::{
    camera::{ClearColorConfig, RenderTarget, ScalingMode, visibility::RenderLayers},
    ecs::system::SystemParam,
    picking::Pickable,
    prelude::*,
};
use hiraku_video::{
    AlphaLayout, VideoAsset, VideoFirstFrame, VideoLoaderSettings, VideoPlaybackId,
    VideoPlaybackState, VideoPlayer, VideoWorldView,
};

use crate::{
    character::{CharacterBlendMode, CharacterPartDefinition},
    render::{
        camera::{WorldCamera3d, focus_layer, new_canvas_target_image, scene_layer},
        character_part::CharacterPartVisual,
        world_sprite::WorldSprite,
    },
    scene::{
        AnimationState, FocusedActorPart, SpriteActor, StageState,
        character_composite::LogicalCharacterPart, complete_missing_animation,
    },
    script::story::AnimationId,
};

/// First render layer index reserved for offscreen multi-mode actor render targets.
/// Layers `0..=4` are reserved by `BACKGROUND_LAYER`, `SCENE_LAYER`, `FOCUS_LAYER`,
/// `UI_LAYER`, and `stage::views::spatial_layer()`.
const FIRST_OFFSCREEN_ACTOR_LAYER: usize = 16;

pub(crate) const DEFAULT_VIDEO_ENTRY_FADE: Duration = Duration::from_millis(80);
#[cfg(test)]
pub(crate) const DEFAULT_VIDEO_FALLBACK_FADE: Duration = Duration::from_millis(180);
const DEFAULT_VIDEO_CELL_SIZE: UVec2 = UVec2::new(1024, 1024);

/// Allocates and recycles isolated [`RenderLayers`] indices for offscreen 3D glTF
/// and Video actor render targets.
#[derive(Resource, Debug)]
pub(crate) struct OffscreenLayerPool {
    next: usize,
    free: Vec<usize>,
}

impl Default for OffscreenLayerPool {
    fn default() -> Self {
        Self {
            next: FIRST_OFFSCREEN_ACTOR_LAYER,
            free: Vec::new(),
        }
    }
}

impl OffscreenLayerPool {
    pub(crate) fn acquire(&mut self) -> (usize, RenderLayers) {
        let index = self.free.pop().unwrap_or_else(|| {
            let current = self.next;
            self.next = self.next.saturating_add(1);
            current
        });
        (index, RenderLayers::none().with(index))
    }

    pub(crate) fn release(&mut self, index: usize) {
        if index >= FIRST_OFFSCREEN_ACTOR_LAYER && !self.free.contains(&index) {
            self.free.push(index);
        }
    }
}

/// Normalized motion clip specification for a `Video` actor.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VideoMotionSpec {
    pub(crate) id: String,
    pub(crate) clip_path: String,
    pub(crate) layout: AlphaLayout,
    pub(crate) looped: bool,
}

/// Matched transition clip specification between two motions.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VideoTransitionSpec {
    pub(crate) clip_path: String,
    pub(crate) layout: AlphaLayout,
    pub(crate) entry_fade: Duration,
    pub(crate) exit_fade: Duration,
}

/// Pure decoder handle identifier used by [`VideoTransitionMachine`].
pub(crate) type ClipSlotId = u64;

/// External media control commands emitted by [`VideoTransitionMachine`] so the
/// state machine is 100% deterministic and unit-testable without a GPU device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MediaOp {
    /// Open `clip_path` (`looped`, `hold_frame`) paused at Frame 0 to pre-decode.
    OpenPaused {
        slot: ClipSlotId,
        clip_path: String,
        layout: AlphaLayout,
        looped: bool,
        hold_frame: bool,
    },
    /// Unpause an already-opened clip once its Frame 0 is ready to display.
    Resume(ClipSlotId),
    /// Release a decoder and its GPU surfaces immediately.
    Release(ClipSlotId),
}

/// Sampled presentation state for the two-layer normalized compositor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VideoCompositeSample {
    /// Optional outgoing clip drawn into the left atlas cell (`alpha = 1.0`).
    pub(crate) outgoing: Option<ClipSlotId>,
    /// Primary/incoming clip drawn into the right atlas cell.
    pub(crate) incoming: Option<ClipSlotId>,
    /// Normalized premultiplied mix factor (`0.0..=1.0`) when `outgoing.is_some()`.
    pub(crate) crossfade: Option<f32>,
}

#[derive(Clone, Debug)]
struct ActiveBlend {
    outgoing: ClipSlotId,
    elapsed: Duration,
    duration: Duration,
}

impl ActiveBlend {
    fn progress(&self) -> f32 {
        if self.duration.is_zero() {
            1.0
        } else {
            (self.elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
        }
    }

    fn is_finished(&self) -> bool {
        self.elapsed >= self.duration
    }
}

#[derive(Clone, Debug)]
enum PendingTransition {
    /// Matched transition clip `T` -> target motion `B`.
    ViaBridge {
        bridge_slot: ClipSlotId,
        bridge_started: bool,
        entry_fade: Duration,
        exit_fade: Duration,
        target: VideoMotionSpec,
        target_slot: ClipSlotId,
        one_shot: bool,
        animation_id: Option<AnimationId>,
    },
    /// Direct cut or cross-dissolve to target motion `B` once `B` Frame 0 is ready.
    Direct {
        target: VideoMotionSpec,
        target_slot: ClipSlotId,
        fade: Duration,
        one_shot: bool,
        animation_id: Option<AnimationId>,
    },
}

#[derive(Clone, Debug)]
struct ActiveOneShotWait {
    slot: ClipSlotId,
    animation_id: Option<AnimationId>,
}

/// Pure data-driven state machine for one `Video` actor.
#[derive(Clone, Debug, Default)]
pub(crate) struct VideoTransitionMachine {
    next_slot_id: ClipSlotId,
    /// Currently presented primary clip (`right_view`).
    current_slot: Option<ClipSlotId>,
    /// Logical motion ID currently active (or targeted once committed).
    current_motion: Option<String>,
    /// Whether the currently playing primary clip is a bridge transition clip `T`.
    in_bridge_clip: bool,
    /// Active normalized crossfade from `blend.outgoing` -> `current_slot`.
    blend: Option<ActiveBlend>,
    /// Queued transition waiting on `FirstFrameReady` or bridge clip completion.
    pending: Option<PendingTransition>,
    /// Active finite `.play(...)` operation awaiting clip completion.
    one_shot_wait: Option<ActiveOneShotWait>,
}

impl VideoTransitionMachine {
    fn alloc_slot(&mut self) -> ClipSlotId {
        self.next_slot_id = self.next_slot_id.saturating_add(1);
        self.next_slot_id
    }

    pub(crate) fn current_motion(&self) -> Option<&str> {
        match &self.pending {
            Some(PendingTransition::ViaBridge { target, .. })
            | Some(PendingTransition::Direct { target, .. }) => Some(target.id.as_str()),
            None => self.current_motion.as_deref(),
        }
    }

    pub(crate) fn has_presented_frame(&self) -> bool {
        self.current_slot.is_some()
    }

    pub(crate) fn is_steady_on(&self, motion_id: &str) -> bool {
        self.current_slot.is_some()
            && self.current_motion.as_deref() == Some(motion_id)
            && !self.in_bridge_clip
            && self.blend.is_none()
            && self.pending.is_none()
            && self.one_shot_wait.is_none()
    }

    pub(crate) fn sample(&self) -> VideoCompositeSample {
        match (&self.blend, self.current_slot) {
            (Some(blend), Some(incoming)) => VideoCompositeSample {
                outgoing: Some(blend.outgoing),
                incoming: Some(incoming),
                crossfade: Some(blend.progress()),
            },
            (None, Some(incoming)) => VideoCompositeSample {
                outgoing: None,
                incoming: Some(incoming),
                crossfade: None,
            },
            _ => VideoCompositeSample {
                outgoing: None,
                incoming: None,
                crossfade: None,
            },
        }
    }

    /// Request transitioning to `target`.
    ///
    /// - `requested_fade == Some(Duration::ZERO)`: explicit `.time(0s)` — skips
    ///   transition rules and cuts directly to `target` once `target` Frame 0 is ready.
    /// - Actor in steady state (no active bridge clip and no active crossfade) and
    ///   `matched_transition` is `Some`: plays `A -> T -> B` with `entry_fade` and
    ///   pre-decoding of `B` while `T` plays.
    /// - Otherwise (unmatched or interrupted mid-transition / mid-fade): keeps the
    ///   current visual playing until `B` Frame 0 is ready, then cross-dissolves over
    ///   `requested_fade.unwrap_or(default_fade)`.
    pub(crate) fn request_motion(
        &mut self,
        target: VideoMotionSpec,
        requested_fade: Option<Duration>,
        default_fade: Duration,
        matched_transition: Option<VideoTransitionSpec>,
        one_shot: bool,
        animation_id: Option<AnimationId>,
        ops: &mut Vec<MediaOp>,
        completed_animations: &mut Vec<AnimationId>,
    ) {
        // If already steady on this exact looping motion (and not a fresh one-shot replay),
        // complete immediately without reopening decoders.
        if !one_shot && target.looped && self.is_steady_on(&target.id) {
            if let Some(id) = animation_id {
                completed_animations.push(id);
            }
            return;
        }

        // Cancel any superseded pending transition and release its unpresented decoders,
        // while keeping whatever is currently on screen playing cleanly!
        self.cancel_pending(ops, completed_animations);
        if let Some(mut wait) = self.one_shot_wait.take()
            && let Some(id) = wait.animation_id.take()
        {
            completed_animations.push(id);
        }

        let explicit_instant_cut = requested_fade == Some(Duration::ZERO);
        let can_use_bridge = !explicit_instant_cut
            && self.current_slot.is_some()
            && !self.in_bridge_clip
            && self.blend.is_none();

        if can_use_bridge && let Some(bridge) = matched_transition {
            let bridge_slot = self.alloc_slot();
            let target_slot = self.alloc_slot();
            ops.push(MediaOp::OpenPaused {
                slot: bridge_slot,
                clip_path: bridge.clip_path,
                layout: bridge.layout,
                looped: false,
                // Hold T's last frame if B needs an extra tick to finish Frame 0 upload.
                hold_frame: true,
            });
            ops.push(MediaOp::OpenPaused {
                slot: target_slot,
                clip_path: target.clip_path.clone(),
                layout: target.layout,
                looped: !one_shot && target.looped,
                hold_frame: one_shot || !target.looped,
            });
            self.pending = Some(PendingTransition::ViaBridge {
                bridge_slot,
                bridge_started: false,
                entry_fade: bridge.entry_fade,
                exit_fade: bridge.exit_fade,
                target,
                target_slot,
                one_shot,
                animation_id,
            });
            return;
        }

        let fade = if self.current_slot.is_none() || explicit_instant_cut {
            Duration::ZERO
        } else {
            requested_fade.unwrap_or(default_fade)
        };
        let target_slot = self.alloc_slot();
        ops.push(MediaOp::OpenPaused {
            slot: target_slot,
            clip_path: target.clip_path.clone(),
            layout: target.layout,
            looped: !one_shot && target.looped,
            hold_frame: one_shot || !target.looped,
        });
        self.pending = Some(PendingTransition::Direct {
            target,
            target_slot,
            fade,
            one_shot,
            animation_id,
        });
    }

    fn cancel_pending(&mut self, ops: &mut Vec<MediaOp>, completed: &mut Vec<AnimationId>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match pending {
            PendingTransition::ViaBridge {
                bridge_slot,
                bridge_started,
                target_slot,
                animation_id,
                ..
            } => {
                if !bridge_started && self.current_slot != Some(bridge_slot) {
                    ops.push(MediaOp::Release(bridge_slot));
                }
                if self.current_slot != Some(target_slot) {
                    ops.push(MediaOp::Release(target_slot));
                }
                if let Some(id) = animation_id {
                    completed.push(id);
                }
            }
            PendingTransition::Direct {
                target_slot,
                animation_id,
                ..
            } => {
                if self.current_slot != Some(target_slot) {
                    ops.push(MediaOp::Release(target_slot));
                }
                if let Some(id) = animation_id {
                    completed.push(id);
                }
            }
        }
    }

    /// Replace the currently presented visual with `incoming` using optional
    /// normalized crossfade duration `fade`. If a previous crossfade was mid-flight,
    /// keeps the dominant visible clip as `outgoing` and releases the other decoder.
    fn promote_to_display(
        &mut self,
        incoming: ClipSlotId,
        fade: Duration,
        ops: &mut Vec<MediaOp>,
    ) {
        ops.push(MediaOp::Resume(incoming));
        let next_outgoing = match (self.blend.take(), self.current_slot.take()) {
            (Some(blend), Some(curr)) => {
                if blend.progress() >= 0.5 {
                    ops.push(MediaOp::Release(blend.outgoing));
                    Some(curr)
                } else {
                    ops.push(MediaOp::Release(curr));
                    Some(blend.outgoing)
                }
            }
            (None, Some(curr)) => Some(curr),
            (Some(blend), None) => Some(blend.outgoing),
            (None, None) => None,
        };

        self.current_slot = Some(incoming);
        if fade.is_zero() {
            if let Some(old) = next_outgoing
                && old != incoming
            {
                ops.push(MediaOp::Release(old));
            }
            self.blend = None;
        } else if let Some(old) = next_outgoing
            && old != incoming
        {
            self.blend = Some(ActiveBlend {
                outgoing: old,
                elapsed: Duration::ZERO,
                duration: fade,
            });
        }
    }

    /// Advance crossfades and poll `FirstFrameReady` / clip completion predicates.
    pub(crate) fn tick(
        &mut self,
        delta: Duration,
        mut is_first_frame_ready: impl FnMut(ClipSlotId) -> bool,
        mut is_clip_finished: impl FnMut(ClipSlotId) -> bool,
        ops: &mut Vec<MediaOp>,
        completed_animations: &mut Vec<AnimationId>,
    ) {
        // 1. Advance any active normalized crossfade.
        if let Some(blend) = &mut self.blend {
            blend.elapsed = blend.elapsed.saturating_add(delta);
            if blend.is_finished() {
                let finished = self.blend.take();
                if let Some(finished) = finished
                    && Some(finished.outgoing) != self.current_slot
                {
                    ops.push(MediaOp::Release(finished.outgoing));
                }
                // Complete Direct transition waits when their crossfade finishes
                // (unless it was a `.play(...)` one-shot, which waits for clip end).
                if self.pending.is_none()
                    && let Some(wait) = &mut self.one_shot_wait
                    && is_clip_finished(wait.slot)
                {
                    if let Some(id) = wait.animation_id.take() {
                        completed_animations.push(id);
                    }
                    self.one_shot_wait = None;
                }
            }
        }

        // 2. Drive pending transitions gated on `FirstFrameReady`.
        enum Action {
            None,
            StartBridge {
                bridge_slot: ClipSlotId,
                entry_fade: Duration,
            },
            FinishBridgeToTarget {
                target: VideoMotionSpec,
                target_slot: ClipSlotId,
                exit_fade: Duration,
                one_shot: bool,
                animation_id: Option<AnimationId>,
            },
            CommitDirect {
                target: VideoMotionSpec,
                target_slot: ClipSlotId,
                fade: Duration,
                one_shot: bool,
                animation_id: Option<AnimationId>,
            },
        }

        let mut action = Action::None;
        if let Some(pending) = &self.pending {
            match pending {
                PendingTransition::ViaBridge {
                    bridge_slot,
                    bridge_started,
                    entry_fade,
                    exit_fade,
                    target,
                    target_slot,
                    one_shot,
                    animation_id,
                } => {
                    if !*bridge_started {
                        if is_first_frame_ready(*bridge_slot) {
                            action = Action::StartBridge {
                                bridge_slot: *bridge_slot,
                                entry_fade: *entry_fade,
                            };
                        }
                    } else if is_clip_finished(*bridge_slot) && is_first_frame_ready(*target_slot) {
                        action = Action::FinishBridgeToTarget {
                            target: target.clone(),
                            target_slot: *target_slot,
                            exit_fade: *exit_fade,
                            one_shot: *one_shot,
                            animation_id: *animation_id,
                        };
                    }
                }
                PendingTransition::Direct {
                    target,
                    target_slot,
                    fade,
                    one_shot,
                    animation_id,
                } => {
                    if is_first_frame_ready(*target_slot) {
                        action = Action::CommitDirect {
                            target: target.clone(),
                            target_slot: *target_slot,
                            fade: *fade,
                            one_shot: *one_shot,
                            animation_id: *animation_id,
                        };
                    }
                }
            }
        }

        match action {
            Action::None => {}
            Action::StartBridge {
                bridge_slot,
                entry_fade,
            } => {
                self.in_bridge_clip = true;
                self.promote_to_display(bridge_slot, entry_fade, ops);
                if let Some(PendingTransition::ViaBridge { bridge_started, .. }) =
                    &mut self.pending
                {
                    *bridge_started = true;
                }
            }
            Action::FinishBridgeToTarget {
                target,
                target_slot,
                exit_fade,
                one_shot,
                animation_id,
            } => {
                self.pending = None;
                self.in_bridge_clip = false;
                self.current_motion = Some(target.id);
                self.promote_to_display(target_slot, exit_fade, ops);
                if one_shot {
                    self.one_shot_wait = Some(ActiveOneShotWait {
                        slot: target_slot,
                        animation_id,
                    });
                } else if exit_fade.is_zero() {
                    if let Some(id) = animation_id {
                        completed_animations.push(id);
                    }
                } else {
                    self.one_shot_wait = Some(ActiveOneShotWait {
                        slot: 0, // Sentinel: wait for `self.blend` completion only.
                        animation_id,
                    });
                }
            }
            Action::CommitDirect {
                target,
                target_slot,
                fade,
                one_shot,
                animation_id,
            } => {
                self.pending = None;
                self.in_bridge_clip = false;
                self.current_motion = Some(target.id);
                self.promote_to_display(target_slot, fade, ops);
                if one_shot {
                    self.one_shot_wait = Some(ActiveOneShotWait {
                        slot: target_slot,
                        animation_id,
                    });
                } else if fade.is_zero() {
                    if let Some(id) = animation_id {
                        completed_animations.push(id);
                    }
                } else {
                    self.one_shot_wait = Some(ActiveOneShotWait {
                        slot: 0, // Sentinel: wait for `self.blend` completion only.
                        animation_id,
                    });
                }
            }
        }

        // 3. Check completion of post-commit fade or finite `.play(...)` one-shot.
        let finish_wait = match &self.one_shot_wait {
            Some(wait) if wait.slot == 0 => self.blend.is_none(),
            Some(wait) => self.blend.is_none() && is_clip_finished(wait.slot),
            None => false,
        };
        if finish_wait
            && let Some(mut wait) = self.one_shot_wait.take()
            && let Some(id) = wait.animation_id.take()
        {
            completed_animations.push(id);
        }
    }

    /// Release all owned clip slots when hiding or resetting the actor.
    pub(crate) fn shutdown(
        &mut self,
        ops: &mut Vec<MediaOp>,
        completed_animations: &mut Vec<AnimationId>,
    ) {
        self.cancel_pending(ops, completed_animations);
        if let Some(mut wait) = self.one_shot_wait.take()
            && let Some(id) = wait.animation_id.take()
        {
            completed_animations.push(id);
        }
        if let Some(blend) = self.blend.take() {
            ops.push(MediaOp::Release(blend.outgoing));
        }
        if let Some(curr) = self.current_slot.take() {
            ops.push(MediaOp::Release(curr));
        }
        self.current_motion = None;
        self.in_bridge_clip = false;
    }

    /// Active playback slot IDs that should advance fast-forward pacing when joined.
    pub(crate) fn paceable_slots(&self) -> Vec<ClipSlotId> {
        let mut slots = Vec::new();
        if let Some(PendingTransition::ViaBridge {
            bridge_slot,
            bridge_started: true,
            ..
        }) = &self.pending
        {
            slots.push(*bridge_slot);
        }
        if let Some(wait) = &self.one_shot_wait
            && wait.slot != 0
        {
            slots.push(wait.slot);
        }
        slots
    }
}

/// Live Bevy ECS resources & entities backing one `Video` actor.
pub(crate) struct VideoActorEntry {
    pub(crate) machine: VideoTransitionMachine,
    pub(crate) layer_index: usize,
    pub(crate) cell_size: UVec2,
    pub(crate) explicit_size: bool,
    pub(crate) target_image: Handle<Image>,
    pub(crate) offscreen_root: Entity,
    pub(crate) camera_entity: Entity,
    pub(crate) left_view: Entity,
    pub(crate) right_view: Entity,
    pub(crate) outgoing_part: Entity,
    pub(crate) incoming_part: Entity,
    pub(crate) outgoing_part_id: String,
    pub(crate) incoming_part_id: String,
    pub(crate) slots: BTreeMap<ClipSlotId, LiveVideoSlot>,
    pub(crate) pending_reveal_fade: Option<Duration>,
    pub(crate) pending_reveal_animation: Option<AnimationId>,
    pub(crate) revealed: bool,
}

pub(crate) struct LiveVideoSlot {
    pub(crate) asset: Handle<VideoAsset>,
    pub(crate) playback: VideoPlaybackId,
    pub(crate) first_frame: VideoFirstFrame,
    pub(crate) host_entity: Entity,
}

#[derive(Component)]
pub(crate) struct VideoActorCamera;

#[derive(Resource, Default)]
pub(crate) struct VideoActorRuntime {
    pub(crate) actors: BTreeMap<String, VideoActorEntry>,
}

impl VideoActorRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_actor(
        &mut self,
        commands: &mut Commands,
        images: &mut Assets<Image>,
        layer_pool: &mut OffscreenLayerPool,
        stage: &mut StageState,
        actor_id: &str,
        root: Entity,
        cell_size: Option<UVec2>,
        offset: Vec2,
        scale: f32,
        position: Vec2,
        focused: bool,
        primary_camera_order: isize,
    ) -> &mut VideoActorEntry {
        let explicit_size = cell_size.is_some();
        let cell_size = cell_size.unwrap_or(DEFAULT_VIDEO_CELL_SIZE).max(UVec2::splat(16));
        if !self.actors.contains_key(actor_id) {
            let (layer_index, render_layers) = layer_pool.acquire();
            let atlas_width = cell_size.x.saturating_mul(2);
            let atlas_height = cell_size.y;
            let target_image = images.add(new_canvas_target_image(atlas_width, atlas_height));

            let offscreen_root = commands
                .spawn((Transform::default(), Visibility::Visible))
                .id();

            let mut ortho = OrthographicProjection::default_3d();
            ortho.scaling_mode = ScalingMode::FixedVertical {
                viewport_height: cell_size.y as f32,
            };
            ortho.near = -100.0;
            ortho.far = 100.0;

            let camera_entity = commands
                .spawn((
                    VideoActorCamera,
                    Camera3d::default(),
                    bevy::core_pipeline::tonemapping::Tonemapping::None,
                    bevy::core_pipeline::tonemapping::DebandDither::Disabled,
                    Projection::Orthographic(ortho),
                    Camera {
                        order: primary_camera_order - 20 - (layer_index as isize),
                        is_active: true,
                        clear_color: ClearColorConfig::Custom(Color::NONE),
                        ..default()
                    },
                    RenderTarget::Image(target_image.clone().into()),
                    Transform::from_xyz(0.0, 0.0, 10.0),
                    render_layers.clone(),
                    ChildOf(offscreen_root),
                ))
                .id();

            let w = cell_size.x as f32;
            let left_view = commands
                .spawn((
                    Transform::from_xyz(-0.5 * w, 0.0, 0.0),
                    Visibility::Hidden,
                    render_layers.clone(),
                    Pickable::IGNORE,
                    ChildOf(offscreen_root),
                ))
                .id();
            let right_view = commands
                .spawn((
                    Transform::from_xyz(0.5 * w, 0.0, 0.0),
                    Visibility::Hidden,
                    render_layers.clone(),
                    Pickable::IGNORE,
                    ChildOf(offscreen_root),
                ))
                .id();

            let outgoing_rect = [0.0, 0.0, cell_size.x as f32, cell_size.y as f32];
            let incoming_rect = [
                cell_size.x as f32,
                0.0,
                (cell_size.x * 2) as f32,
                cell_size.y as f32,
            ];
            let outgoing_part_def = CharacterPartDefinition {
                id: "__video_out".into(),
                slot: Some(0),
                path: "__video_target".into(),
                pack_source: false,
                offset,
                layer: 0.0,
                rect: Some(outgoing_rect),
                mask: None,
                blend: CharacterBlendMode::Normal,
                color: [255, 255, 255, 255],
            };
            let incoming_part_def = CharacterPartDefinition {
                id: "__video_in".into(),
                slot: Some(0),
                path: "__video_target".into(),
                pack_source: false,
                offset,
                layer: 0.0,
                rect: Some(incoming_rect),
                mask: None,
                blend: CharacterBlendMode::Normal,
                color: [255, 255, 255, 255],
            };
            let outgoing_part_id = super::character::character_part_id(actor_id, &outgoing_part_def);
            let incoming_part_id = super::character::character_part_id(actor_id, &incoming_part_def);

            let part_transform = Transform {
                translation: Vec3::new(
                    position.x + offset.x * scale,
                    position.y + offset.y * scale,
                    super::STAGE_Z_SPRITE,
                ),
                scale: Vec3::splat(scale),
                ..default()
            };

            let spawn_part = |commands: &mut Commands,
                              sprite_id: &str,
                              def: CharacterPartDefinition,
                              rect: [f32; 4]| {
                let mut sprite = WorldSprite::from_image(target_image.clone())
                    .with_rect(Some(super::character::source_rect_from_corners(rect)));
                sprite.color = Color::WHITE;
                let entity = commands
                    .spawn((
                        SpriteActor {
                            id: sprite_id.to_owned(),
                            path: def.path.clone(),
                        },
                        sprite,
                        CharacterPartVisual {
                            base_alpha: 1.0,
                            rect: Some(rect),
                        },
                        LogicalCharacterPart(def, None),
                        Visibility::Hidden,
                        part_transform,
                    ))
                    .id();
                commands.entity(root).add_child(entity);
                if focused {
                    commands
                        .entity(entity)
                        .try_insert((FocusedActorPart, focus_layer()));
                } else {
                    commands.entity(entity).try_insert(scene_layer());
                }
                entity
            };

            let outgoing_part = spawn_part(
                commands,
                &outgoing_part_id,
                outgoing_part_def,
                outgoing_rect,
            );
            let incoming_part = spawn_part(
                commands,
                &incoming_part_id,
                incoming_part_def,
                incoming_rect,
            );

            stage.sprites.insert(outgoing_part_id.clone(), outgoing_part);
            stage.sprites.insert(incoming_part_id.clone(), incoming_part);

            self.actors.insert(
                actor_id.to_owned(),
                VideoActorEntry {
                    machine: VideoTransitionMachine::default(),
                    layer_index,
                    cell_size,
                    explicit_size,
                    target_image,
                    offscreen_root,
                    camera_entity,
                    left_view,
                    right_view,
                    outgoing_part,
                    incoming_part,
                    outgoing_part_id,
                    incoming_part_id,
                    slots: BTreeMap::new(),
                    pending_reveal_fade: None,
                    pending_reveal_animation: None,
                    revealed: false,
                },
            );
        } else if let Some(entry) = self.actors.get(actor_id) {
            for &part_entity in &[entry.outgoing_part, entry.incoming_part] {
                if focused {
                    commands
                        .entity(part_entity)
                        .try_insert((FocusedActorPart, focus_layer()));
                } else {
                    commands
                        .entity(part_entity)
                        .try_remove::<FocusedActorPart>()
                        .try_insert(scene_layer());
                }
            }
        }

        // unwrap-safe because we just inserted `actor_id` if missing.
        match self.actors.get_mut(actor_id) {
            Some(entry) => entry,
            None => unreachable!("video actor entry was just ensured"),
        }
    }

    pub(crate) fn apply_media_ops(
        entry: &mut VideoActorEntry,
        ops: Vec<MediaOp>,
        commands: &mut Commands,
        assets: &AssetServer,
        player: &mut VideoPlayer,
        paused_clock: bool,
    ) {
        let quad_size = entry.cell_size.as_vec2().max(Vec2::ONE);
        for op in ops {
            match op {
                MediaOp::OpenPaused {
                    slot,
                    clip_path,
                    layout,
                    looped,
                    hold_frame,
                } => {
                    // Hidden host entity on `RenderLayers::none()` owns the decoder;
                    // `VideoWorldView` draws the actual GPU planes on `entry.render_layers`.
                    let host_entity = commands
                        .spawn((
                            Transform::default(),
                            Visibility::Hidden,
                            RenderLayers::none(),
                            ChildOf(entry.offscreen_root),
                        ))
                        .id();
                    let asset: Handle<VideoAsset> = assets
                        .load_builder()
                        .with_settings(move |settings: &mut VideoLoaderSettings| {
                            settings.layout = layout;
                        })
                        .load(clip_path);
                    if let Ok((playback, first_frame)) =
                        player.play_world(asset.clone(), host_entity, quad_size)
                    {
                        player.set_looping(playback, looped);
                        player.set_hold_frame(playback, hold_frame);
                        player.set_opacity(playback, 1.0);
                        player.set_suspended(playback, paused_clock);
                        player.pause(playback);
                        entry.slots.insert(
                            slot,
                            LiveVideoSlot {
                                asset,
                                playback,
                                first_frame,
                                host_entity,
                            },
                        );
                    }
                }
                MediaOp::Resume(slot) => {
                    if let Some(live) = entry.slots.get(&slot) {
                        player.resume(live.playback);
                    }
                }
                MediaOp::Release(slot) => {
                    if let Some(live) = entry.slots.remove(&slot) {
                        player.cancel(live.playback);
                        commands.entity(live.host_entity).try_despawn();
                    }
                }
            }
        }
    }

    pub(crate) fn remove_actor(
        &mut self,
        actor_id: &str,
        commands: &mut Commands,
        player: &mut VideoPlayer,
        layer_pool: &mut OffscreenLayerPool,
        stage: &mut StageState,
        animations: &mut AnimationState,
    ) {
        let Some(mut entry) = self.actors.remove(actor_id) else {
            return;
        };
        let mut ops = Vec::new();
        let mut completed = Vec::new();
        entry.machine.shutdown(&mut ops, &mut completed);
        for id in completed {
            complete_missing_animation(animations, Some(id));
        }
        complete_missing_animation(animations, entry.pending_reveal_animation.take());
        for (_, live) in std::mem::take(&mut entry.slots) {
            player.cancel(live.playback);
            commands.entity(live.host_entity).try_despawn();
        }
        commands.entity(entry.offscreen_root).try_despawn();
        if stage.sprites.get(&entry.outgoing_part_id) == Some(&entry.outgoing_part) {
            stage.sprites.remove(&entry.outgoing_part_id);
        }
        if stage.sprites.get(&entry.incoming_part_id) == Some(&entry.incoming_part) {
            stage.sprites.remove(&entry.incoming_part_id);
        }
        commands.entity(entry.outgoing_part).try_despawn();
        commands.entity(entry.incoming_part).try_despawn();
        layer_pool.release(entry.layer_index);
    }

    pub(crate) fn clear_all(
        &mut self,
        commands: &mut Commands,
        player: &mut VideoPlayer,
        layer_pool: &mut OffscreenLayerPool,
        stage: &mut StageState,
        animations: &mut AnimationState,
    ) {
        let ids: Vec<String> = self.actors.keys().cloned().collect();
        for id in ids {
            self.remove_actor(&id, commands, player, layer_pool, stage, animations);
        }
    }
}

#[derive(SystemParam)]
pub(crate) struct VideoActorQueries<'w, 's> {
    part_sprites: Query<
        'w,
        's,
        (
            &'static mut LogicalCharacterPart,
            &'static mut CharacterPartVisual,
            &'static mut WorldSprite,
            &'static mut Visibility,
        ),
    >,
    view_transforms: Query<
        'w,
        's,
        &'static mut Transform,
        (Without<VideoActorCamera>, Without<LogicalCharacterPart>),
    >,
    cameras: Query<'w, 's, (&'static mut Camera, &'static mut Projection), With<VideoActorCamera>>,
    primary_camera: Query<'w, 's, &'static Camera, (With<WorldCamera3d>, Without<VideoActorCamera>)>,
}

/// System advancing all active `Video` actors on [`crate::scene::playback::StoryTime`],
/// updating offscreen [`VideoWorldView`] quads and normalized composite weights.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_video_actors(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    time: crate::scene::playback::StoryTime,
    clock: Res<Time<super::clock::SceneClock>>,
    pacing: Res<super::playback::FastForward>,
    assets: Res<AssetServer>,
    video_assets: Option<Res<Assets<VideoAsset>>>,
    mut images: ResMut<Assets<Image>>,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
    mut runtime: ResMut<VideoActorRuntime>,
    mut layer_pool: ResMut<OffscreenLayerPool>,
    mut player: ResMut<VideoPlayer>,
    mut stage: ResMut<StageState>,
    mut animations: ResMut<AnimationState>,
    mut queries: VideoActorQueries,
) {
    if runtime.actors.is_empty() {
        return;
    }

    let paused_clock = clock.context().paused;
    let has_gpu = device.is_some();
    let delta = time.transition_delta();
    let primary_order = queries.primary_camera.single().map_or(-1, |c| c.order);

    // Retire actors that are no longer active and no longer fading out.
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
            &mut player,
            &mut layer_pool,
            &mut stage,
            &mut animations,
        );
    }

    for (actor_id, entry) in &mut runtime.actors {
        redraw.request();

        // Auto-detect native video display dimensions (accounting for Vertical/Horizontal
        // packed-alpha `.webma`/`.mkva` halves!) when `.hson` omits explicit `size`.
        if !entry.explicit_size
            && let Some(vids) = video_assets.as_deref()
            && let Some(natural_size) = entry.slots.values().find_map(|live| {
                let asset = vids.get(&live.asset)?;
                let (w, h) = asset
                    .alpha_layout
                    .and_then(|l| l.display_size(asset.metadata.width, asset.metadata.height))
                    .unwrap_or((asset.metadata.width, asset.metadata.height));
                (w > 0 && h > 0).then(|| UVec2::new(w, h))
            })
            && natural_size != entry.cell_size
        {
            entry.cell_size = natural_size;
            if let Some(mut img) = images.get_mut(&entry.target_image) {
                let mut extent = img.texture_descriptor.size;
                extent.width = natural_size.x.saturating_mul(2);
                extent.height = natural_size.y;
                img.resize(extent);
            }
            if let Ok((_, mut proj)) = queries.cameras.get_mut(entry.camera_entity)
                && let Projection::Orthographic(ortho) = &mut *proj
            {
                ortho.scaling_mode = ScalingMode::FixedVertical {
                    viewport_height: natural_size.y as f32,
                };
            }
            let w = natural_size.x as f32;
            let h = natural_size.y as f32;
            if let Ok(mut tf) = queries.view_transforms.get_mut(entry.left_view) {
                tf.translation.x = -0.5 * w;
            }
            if let Ok(mut tf) = queries.view_transforms.get_mut(entry.right_view) {
                tf.translation.x = 0.5 * w;
            }
            let out_rect = [0.0, 0.0, w, h];
            let in_rect = [w, 0.0, 2.0 * w, h];
            if let Ok((mut part, mut vis, mut spr, _)) =
                queries.part_sprites.get_mut(entry.outgoing_part)
            {
                part.0.rect = Some(out_rect);
                vis.rect = Some(out_rect);
                spr.rect = Some(super::character::source_rect_from_corners(out_rect));
            }
            if let Ok((mut part, mut vis, mut spr, _)) =
                queries.part_sprites.get_mut(entry.incoming_part)
            {
                part.0.rect = Some(in_rect);
                vis.rect = Some(in_rect);
                spr.rect = Some(super::character::source_rect_from_corners(in_rect));
            }
        }

        if let Ok((mut cam, _)) = queries.cameras.get_mut(entry.camera_entity) {
            let desired_order = primary_order - 20 - (entry.layer_index as isize);
            if cam.order != desired_order {
                cam.order = desired_order;
            }
        }

        for live in entry.slots.values() {
            player.set_suspended(live.playback, paused_clock);
        }

        if pacing.active && !paused_clock && (0.0..1.0).contains(&pacing.duration_scale) {
            for slot_id in entry.machine.paceable_slots() {
                if let Some(live) = entry.slots.get(&slot_id) {
                    player.pace_frame(live.playback, pacing.duration_scale);
                }
            }
        }

        let mut ops = Vec::new();
        let mut completed = Vec::new();
        {
            let slots_ref = &entry.slots;
            let player_ref = &*player;
            entry.machine.tick(
                delta,
                |slot_id| {
                    let Some(live) = slots_ref.get(&slot_id) else {
                        return false;
                    };
                    if !has_gpu {
                        return true;
                    }
                    live.first_frame.uploaded()
                        || matches!(
                            player_ref.state(live.playback),
                            Some(
                                VideoPlaybackState::Finished
                                    | VideoPlaybackState::Skipped
                                    | VideoPlaybackState::Failed(_)
                            )
                        )
                },
                |slot_id| {
                    let Some(live) = slots_ref.get(&slot_id) else {
                        return true;
                    };
                    matches!(
                        player_ref.state(live.playback),
                        Some(
                            VideoPlaybackState::Finished
                                | VideoPlaybackState::Skipped
                                | VideoPlaybackState::Failed(_)
                        )
                    )
                },
                &mut ops,
                &mut completed,
            );
        }

        VideoActorRuntime::apply_media_ops(
            entry,
            ops,
            &mut commands,
            &assets,
            &mut player,
            paused_clock,
        );
        for id in completed {
            complete_missing_animation(&mut animations, Some(id));
        }

        // Gate initial CharacterGroup fade-in until the very first video frame is ready!
        if !entry.revealed && entry.machine.has_presented_frame() {
            entry.revealed = true;
            if let Some(root) = stage.character_roots.get(actor_id).copied() {
                super::character_composite::fade_group(
                    &mut commands,
                    root,
                    1.0,
                    entry.pending_reveal_fade.take().unwrap_or(Duration::ZERO),
                    crate::script::animation::Easing::Linear,
                    entry.pending_reveal_animation.take(),
                );
            } else {
                complete_missing_animation(&mut animations, entry.pending_reveal_animation.take());
            }
        }

        // Update offscreen `VideoWorldView`s and `CharacterGroup` logical parts.
        let sample = entry.machine.sample();
        let quad_size = entry.cell_size.as_vec2().max(Vec2::ONE);

        if let Some(out_slot) = sample.outgoing
            && let Some(live) = entry.slots.get(&out_slot)
            && let Ok(view) = VideoWorldView::new(live.playback, quad_size)
        {
            commands
                .entity(entry.left_view)
                .try_insert((view, Visibility::Visible));
            if let Ok((_, _, mut sprite, mut vis)) =
                queries.part_sprites.get_mut(entry.outgoing_part)
            {
                sprite.color = Color::WHITE;
                *vis = Visibility::Visible;
            }
        } else {
            commands
                .entity(entry.left_view)
                .try_remove::<VideoWorldView>()
                .try_insert(Visibility::Hidden);
            if let Ok((_, _, _, mut vis)) = queries.part_sprites.get_mut(entry.outgoing_part) {
                *vis = Visibility::Hidden;
            }
        }

        if let Some(in_slot) = sample.incoming
            && let Some(live) = entry.slots.get(&in_slot)
            && let Ok(view) = VideoWorldView::new(live.playback, quad_size)
        {
            commands
                .entity(entry.right_view)
                .try_insert((view, Visibility::Visible));
            if let Ok((_, _, mut sprite, mut vis)) =
                queries.part_sprites.get_mut(entry.incoming_part)
            {
                let alpha = sample.crossfade.unwrap_or(1.0).clamp(0.0, 1.0);
                sprite.color = Color::srgba(1.0, 1.0, 1.0, alpha);
                *vis = Visibility::Visible;
            }
        } else {
            commands
                .entity(entry.right_view)
                .try_remove::<VideoWorldView>()
                .try_insert(Visibility::Hidden);
            if let Ok((_, _, _, mut vis)) = queries.part_sprites.get_mut(entry.incoming_part) {
                *vis = Visibility::Hidden;
            }
        }

        // Ensure `character_active_parts` tracks `incoming_part_id` so `compose_groups`
        // orders `outgoing_part` (index 0) before `incoming_part` (index 1, crossfade).
        if stage.character_active_parts.contains_key(actor_id) {
            let mut active = HashSet::with_capacity(1);
            active.insert(entry.incoming_part_id.clone());
            stage.character_active_parts.insert(actor_id.clone(), active);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::story::ScriptRequestId;

    fn motion(id: &str, clip: &str, looped: bool) -> VideoMotionSpec {
        VideoMotionSpec {
            id: id.into(),
            clip_path: clip.into(),
            layout: AlphaLayout::Vertical,
            looped,
        }
    }

    #[test]
    fn matched_transition_waits_for_first_frame_blends_predecodes_and_hands_off_seamlessly() {
        let mut machine = VideoTransitionMachine::default();
        let mut ops = Vec::new();
        let mut completed = Vec::new();
        let mut ready = HashSet::<ClipSlotId>::new();
        let mut finished = HashSet::<ClipSlotId>::new();

        // 1. Initial show into `idle_a`.
        let show_anim = AnimationId::new(ScriptRequestId(1));
        machine.request_motion(
            motion("idle_a", "clips/idle_a.webm", true),
            Some(Duration::ZERO),
            DEFAULT_VIDEO_FALLBACK_FADE,
            None,
            false,
            Some(show_anim),
            &mut ops,
            &mut completed,
        );
        assert_eq!(ops.len(), 1);
        let slot_a = match &ops[0] {
            MediaOp::OpenPaused { slot, looped: true, .. } => *slot,
            other => panic!("expected OpenPaused for A, got {other:?}"),
        };
        ops.clear();

        // Before A's Frame 0 is ready, nothing is presented yet.
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(machine.sample().incoming, None);
        assert!(completed.is_empty());

        // A's Frame 0 becomes ready -> immediately presented & resumed!
        ready.insert(slot_a);
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(ops, vec![MediaOp::Resume(slot_a)]);
        assert_eq!(machine.sample().incoming, Some(slot_a));
        assert_eq!(machine.sample().outgoing, None);
        assert_eq!(completed, vec![show_anim]);
        ops.clear();
        completed.clear();

        // 2. Switch `idle_a -> idle_b` with matched transition clip `turn_a_to_b`.
        let trans_anim = AnimationId::new(ScriptRequestId(2));
        machine.request_motion(
            motion("idle_b", "clips/idle_b.webm", true),
            None,
            DEFAULT_VIDEO_FALLBACK_FADE,
            Some(VideoTransitionSpec {
                clip_path: "clips/turn_a_to_b.webm".into(),
                layout: AlphaLayout::Vertical,
                entry_fade: Duration::from_millis(80),
                exit_fade: Duration::ZERO,
            }),
            false,
            Some(trans_anim),
            &mut ops,
            &mut completed,
        );
        // Both T and B are pre-opened immediately while A keeps playing!
        assert_eq!(ops.len(), 2);
        let slot_t = match &ops[0] {
            MediaOp::OpenPaused { slot, clip_path, looped: false, hold_frame: true, .. }
                if clip_path == "clips/turn_a_to_b.webm" => *slot,
            other => panic!("expected OpenPaused for T, got {other:?}"),
        };
        let slot_b = match &ops[1] {
            MediaOp::OpenPaused { slot, clip_path, looped: true, .. }
                if clip_path == "clips/idle_b.webm" => *slot,
            other => panic!("expected OpenPaused for B, got {other:?}"),
        };
        ops.clear();

        // While T is still decoding Frame 0, A MUST remain solo on screen (zero blank flash!).
        machine.tick(
            Duration::from_millis(32),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(machine.sample().incoming, Some(slot_a));
        assert_eq!(machine.sample().outgoing, None);
        assert!(ops.is_empty());

        // T's Frame 0 arrives -> Resume(T) and start 80ms normalized blend A -> T!
        ready.insert(slot_t);
        machine.tick(
            Duration::ZERO,
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(ops, vec![MediaOp::Resume(slot_t)]);
        ops.clear();
        assert_eq!(machine.sample().outgoing, Some(slot_a));
        assert_eq!(machine.sample().incoming, Some(slot_t));
        assert_eq!(machine.sample().crossfade, Some(0.0));

        // Mid-entry_fade (40ms / 80ms = 0.5): normalized crossfade is 0.5, B finishes pre-decoding Frame 0!
        ready.insert(slot_b);
        machine.tick(
            Duration::from_millis(40),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(machine.sample().outgoing, Some(slot_a));
        assert_eq!(machine.sample().incoming, Some(slot_t));
        assert!((machine.sample().crossfade.unwrap() - 0.5).abs() < 1e-4);
        assert!(completed.is_empty(), "operation must not complete until B loop starts");

        // Entry fade finishes at 80ms -> A is released, T plays solo!
        machine.tick(
            Duration::from_millis(40),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(ops, vec![MediaOp::Release(slot_a)]);
        ops.clear();
        assert_eq!(machine.sample().outgoing, None);
        assert_eq!(machine.sample().incoming, Some(slot_t));
        assert!(completed.is_empty());

        // T reaches end -> seamless handoff to pre-decoded B, T released, operation completed!
        finished.insert(slot_t);
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            &mut ops,
            &mut completed,
        );
        assert_eq!(ops, vec![MediaOp::Resume(slot_b), MediaOp::Release(slot_t)]);
        assert_eq!(machine.sample().outgoing, None);
        assert_eq!(machine.sample().incoming, Some(slot_b));
        assert_eq!(completed, vec![trans_anim]);
        assert!(machine.is_steady_on("idle_b"));
    }

    #[test]
    fn unmatched_and_mid_transition_interrupt_cross_dissolve_without_blank_frames_or_leaks() {
        let mut machine = VideoTransitionMachine::default();
        let mut ops = Vec::new();
        let mut completed = Vec::new();
        let mut ready = HashSet::<ClipSlotId>::new();
        let finished = HashSet::<ClipSlotId>::new();

        // Boot on A.
        machine.request_motion(
            motion("a", "a.webm", true),
            Some(Duration::ZERO),
            DEFAULT_VIDEO_FALLBACK_FADE,
            None,
            false,
            None,
            &mut ops,
            &mut completed,
        );
        let slot_a = match ops.pop().unwrap() {
            MediaOp::OpenPaused { slot, .. } => slot,
            _ => unreachable!(),
        };
        ready.insert(slot_a);
        machine.tick(Duration::ZERO, |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        ops.clear();

        // Start bridge A -> T -> B.
        let op_ab = AnimationId::new(ScriptRequestId(10));
        machine.request_motion(
            motion("b", "b.webm", true),
            None,
            Duration::from_millis(200),
            Some(VideoTransitionSpec {
                clip_path: "t.webm".into(),
                layout: AlphaLayout::Vertical,
                entry_fade: Duration::from_millis(80),
                exit_fade: Duration::ZERO,
            }),
            false,
            Some(op_ab),
            &mut ops,
            &mut completed,
        );
        let (slot_t, slot_b) = match (&ops[0], &ops[1]) {
            (MediaOp::OpenPaused { slot: t, .. }, MediaOp::OpenPaused { slot: b, .. }) => (*t, *b),
            _ => unreachable!(),
        };
        ops.clear();
        ready.insert(slot_t);
        machine.tick(Duration::from_millis(80), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        // A -> T entry fade started; tick another 80ms so A is released and T is playing mid-bridge.
        ops.clear();
        machine.tick(Duration::from_millis(80), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert_eq!(ops, vec![MediaOp::Release(slot_a)]);
        ops.clear();

        // Interrupt mid-bridge T with a switch to C!
        let op_c = AnimationId::new(ScriptRequestId(11));
        machine.request_motion(
            motion("c", "c.webm", true),
            None,
            Duration::from_millis(200),
            Some(VideoTransitionSpec {
                clip_path: "unused_bridge.webm".into(),
                layout: AlphaLayout::Vertical,
                entry_fade: Duration::from_millis(80),
                exit_fade: Duration::ZERO,
            }),
            false,
            Some(op_c),
            &mut ops,
            &mut completed,
        );
        // Superseded B pre-decoder is released immediately, op_ab is settled, and mid-bridge
        // falls back to direct cross-dissolve T -> C (never opening `unused_bridge.webm`)!
        assert_eq!(completed, vec![op_ab]);
        completed.clear();
        assert!(ops.contains(&MediaOp::Release(slot_b)));
        let slot_c = ops
            .iter()
            .find_map(|op| match op {
                MediaOp::OpenPaused { slot, clip_path, .. } if clip_path == "c.webm" => Some(*slot),
                _ => None,
            })
            .expect("opened C");
        ops.clear();

        // T stays visible until C's Frame 0 is ready!
        machine.tick(Duration::from_millis(16), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert_eq!(machine.sample().incoming, Some(slot_t));

        // C Frame 0 ready -> 200ms cross-dissolve T -> C!
        ready.insert(slot_c);
        machine.tick(Duration::ZERO, |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert_eq!(ops, vec![MediaOp::Resume(slot_c)]);
        ops.clear();
        assert_eq!(machine.sample().outgoing, Some(slot_t));
        assert_eq!(machine.sample().incoming, Some(slot_c));

        machine.tick(Duration::from_millis(100), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert!((machine.sample().crossfade.unwrap() - 0.5).abs() < 1e-4);
        assert!(completed.is_empty());

        machine.tick(Duration::from_millis(100), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert_eq!(ops, vec![MediaOp::Release(slot_t)]);
        assert_eq!(completed, vec![op_c]);
        assert!(machine.is_steady_on("c"));
    }

    #[test]
    fn explicit_zero_time_skips_transitions_table_and_one_shot_waits_for_clip_end() {
        let mut machine = VideoTransitionMachine::default();
        let mut ops = Vec::new();
        let mut completed = Vec::new();
        let mut ready = HashSet::<ClipSlotId>::new();
        let mut finished = HashSet::<ClipSlotId>::new();

        machine.request_motion(
            motion("a", "a.webm", true),
            Some(Duration::ZERO),
            DEFAULT_VIDEO_FALLBACK_FADE,
            None,
            false,
            None,
            &mut ops,
            &mut completed,
        );
        let slot_a = match ops.pop().unwrap() {
            MediaOp::OpenPaused { slot, .. } => slot,
            _ => unreachable!(),
        };
        ready.insert(slot_a);
        machine.tick(Duration::ZERO, |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        ops.clear();

        // Explicit `.time(0s)` must skip matched transition clip!
        let cut_id = AnimationId::new(ScriptRequestId(20));
        machine.request_motion(
            motion("b", "b.webm", true),
            Some(Duration::ZERO),
            DEFAULT_VIDEO_FALLBACK_FADE,
            Some(VideoTransitionSpec {
                clip_path: "must_not_open.webm".into(),
                layout: AlphaLayout::Vertical,
                entry_fade: Duration::from_millis(80),
                exit_fade: Duration::ZERO,
            }),
            false,
            Some(cut_id),
            &mut ops,
            &mut completed,
        );
        assert_eq!(ops.len(), 1);
        let slot_b = match &ops[0] {
            MediaOp::OpenPaused { slot, clip_path, .. } if clip_path == "b.webm" => *slot,
            other => panic!("unexpected op: {other:?}"),
        };
        ops.clear();
        ready.insert(slot_b);
        machine.tick(Duration::ZERO, |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert_eq!(ops, vec![MediaOp::Resume(slot_b), MediaOp::Release(slot_a)]);
        assert_eq!(completed, vec![cut_id]);
        ops.clear();
        completed.clear();

        // One-shot `.play("wave")` waits until the wave clip itself finishes!
        let play_id = AnimationId::new(ScriptRequestId(21));
        machine.request_motion(
            motion("wave", "wave.webm", false),
            Some(Duration::from_millis(100)),
            DEFAULT_VIDEO_FALLBACK_FADE,
            None,
            true,
            Some(play_id),
            &mut ops,
            &mut completed,
        );
        let slot_wave = match ops.pop().unwrap() {
            MediaOp::OpenPaused { slot, looped: false, hold_frame: true, .. } => slot,
            other => panic!("unexpected op: {other:?}"),
        };
        ready.insert(slot_wave);
        machine.tick(Duration::ZERO, |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        // Crossfade finishes at 100ms, but wave clip is still playing -> play_id NOT completed yet!
        machine.tick(Duration::from_millis(100), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert!(completed.is_empty());
        // Wave clip finishes -> play_id completes!
        finished.insert(slot_wave);
        machine.tick(Duration::from_millis(16), |s| ready.contains(&s), |s| finished.contains(&s), &mut ops, &mut completed);
        assert_eq!(completed, vec![play_id]);
    }
}
