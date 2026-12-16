//! Live Video (`kind: "video"`) character preview backend for the Characters workspace tab.
//!
//! Reads [`crate::ui::character_preview::CharacterPreviewTarget`] during
//! [`crate::ui::character_preview::CharacterPreviewSet::BackendRender`] and publishes
//! [`crate::ui::character_preview::VideoCharacterPreviewOutput`].
//!
//! Architecture:
//! - Maintains a dedicated offscreen `Image` render target and orthographic `Camera3d` on
//!   [`RenderLayers::layer(10)`] (`order: -10`, `Tonemapping::None`, `DebandDither::Disabled`).
//! - Renders the active [`PreviewBackdrop`] (`Checker` / `Dark` / `Light`) onto an opaque unlit
//!   quad at `z = -5.0` behind the video so the rendered target has opaque `alpha = 1.0` for
//!   `ImageNode` without premultiplied fringes.
//! - Drives decoding via [`VideoPlayer::play_world`] on hidden host entities (`RenderLayers::none()`)
//!   and presents active/crossfading clips through two [`VideoWorldView`] quads on layer 10.
//! - Gates every clip switch on [`VideoFirstFrame::uploaded`] and supports data-driven `A -> T -> B`
//!   bridge transitions (`doc.transitions`, exact > wildcard) with smooth crossfade fallback
//!   (`doc.default_fade_ms`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bevy::{
    asset::{LoadState, RenderAssetUsages},
    camera::{ClearColorConfig, RenderTarget, ScalingMode, visibility::RenderLayers},
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    ecs::system::SystemParam,
    image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    math::Affine2,
    picking::Pickable,
    prelude::*,
    render::{
        render_resource::{Extent3d, TextureDimension, TextureFormat},
        renderer::RenderDevice,
    },
    window::RequestRedraw,
};
use hiraku_script::hson::{self, HsonValue};
use hiraku_video::{
    AlphaLayout, VideoAsset, VideoFirstFrame, VideoLoaderSettings, VideoPlaybackId,
    VideoPlaybackState, VideoPlayer, VideoWorldView,
};

use crate::model::{
    asset_import::resolve_project_asset_dirs,
    character_doc::{ActorKind, CharacterDocument, CharacterTransitionDoc, CharacterVideoPoseDoc},
};
use crate::ui::character_preview::{
    CharacterPreviewSet, CharacterPreviewTarget, PreviewBackdrop, VideoCharacterPreviewOutput,
};

const VIDEO_PREVIEW_RENDER_LAYER: usize = 10;
const VIDEO_PREVIEW_CAMERA_ORDER: isize = -10;
const DEFAULT_VIDEO_PREVIEW_SIZE: UVec2 = UVec2::new(640, 640);
const MIN_PREVIEW_DIM: u32 = 16;
const MAX_PREVIEW_DIM: u32 = 1400;
const DEFAULT_VIDEO_ENTRY_FADE: Duration = Duration::from_millis(80);
const DEFAULT_VIDEO_FALLBACK_FADE: Duration = Duration::from_millis(180);
const CHECKER_TILE_PX: f32 = 14.0;
const BACKDROP_Z: f32 = -5.0;
const OUTGOING_VIEW_Z: f32 = 0.0;
const INCOMING_VIEW_Z: f32 = 0.1;
const CAMERA_Z: f32 = 10.0;

/// Plugin driving live offscreen video rendering for `ActorKind::Video` characters in the
/// Characters workspace preview canvas.
pub struct VideoCharacterPreviewPlugin;

impl Plugin for VideoCharacterPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VideoPreviewState>().add_systems(
            Update,
            sync_video_character_preview.in_set(CharacterPreviewSet::BackendRender),
        );
    }
}

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Component)]
struct VideoPreviewCamera;

#[derive(Component)]
struct VideoPreviewBackdrop;

#[derive(Component)]
struct VideoPreviewOutgoingView;

#[derive(Component)]
struct VideoPreviewIncomingView;

// ---------------------------------------------------------------------------
// Movie Catalog Lookup (.movie.hson fallback & VFS path resolution)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct MovieLookupEntry {
    vfs_path: String,
    layout: AlphaLayout,
}

/// Cached lookup of `.movie.hson` catalog IDs -> `(vfs_video_path, AlphaLayout)` for the
/// currently open project root.
#[derive(Clone, Debug, Default)]
struct MovieLookupCache {
    root: Option<PathBuf>,
    revision: u64,
    entries: HashMap<String, MovieLookupEntry>,
}

impl MovieLookupCache {
    fn ensure_loaded(&mut self, project_root: &Path, revision: u64) {
        if self.root.as_deref() == Some(project_root) && self.revision == revision {
            return;
        }
        self.root = Some(project_root.to_path_buf());
        self.revision = revision;
        self.entries = scan_movie_descriptors(project_root);
    }

    fn invalidate(&mut self) {
        self.root = None;
        self.entries.clear();
    }

    fn resolve(&self, id: &str) -> Option<&MovieLookupEntry> {
        self.entries.get(id)
    }

    #[cfg(test)]
    fn insert_for_test(&mut self, id: impl Into<String>, vfs_path: impl Into<String>, layout: AlphaLayout) {
        self.entries.insert(
            id.into(),
            MovieLookupEntry {
                vfs_path: vfs_path.into(),
                layout,
            },
        );
    }
}

fn scan_movie_descriptors(project_root: &Path) -> HashMap<String, MovieLookupEntry> {
    let mut entries = HashMap::new();
    if project_root.as_os_str().is_empty() || !project_root.is_dir() {
        return entries;
    }

    let dirs = resolve_project_asset_dirs(project_root);
    let movies_dir_rel = normalize_vfs_path(&dirs.movies);
    let movies_dir = project_root.join(&movies_dir_rel);
    if !movies_dir.is_dir() {
        return entries;
    }

    let mut descriptor_paths = Vec::new();
    collect_movie_descriptor_files(&movies_dir, &mut descriptor_paths);
    descriptor_paths.sort();

    for abs_path in descriptor_paths {
        let Ok(rel_path) = abs_path.strip_prefix(project_root) else {
            continue;
        };
        let descriptor_rel = normalize_vfs_path(&rel_path.to_string_lossy());
        let Ok(source) = fs::read_to_string(&abs_path) else {
            continue;
        };
        if let Some((name, entry)) = parse_movie_descriptor(&descriptor_rel, &source) {
            entries.entry(name).or_insert(entry);
        }
    }

    entries
}

fn collect_movie_descriptor_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_movie_descriptor_files(&path, out);
        } else if path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(".movie.hson"))
        {
            out.push(path);
        }
    }
}

fn parse_movie_descriptor(descriptor_rel: &str, source: &str) -> Option<(String, MovieLookupEntry)> {
    let root = hson::parse(source).ok()?;
    let map = root.as_map()?;
    let name = map.get("name").and_then(HsonValue::as_str)?.trim();
    let video = map.get("video").and_then(HsonValue::as_str)?.trim();
    if name.is_empty() || video.is_empty() {
        return None;
    }
    let layout = parse_alpha_layout(map.get("layout").and_then(HsonValue::as_str))
        .unwrap_or_default();
    let vfs_path = resolve_vfs_relative_path(descriptor_rel, video);
    Some((name.to_string(), MovieLookupEntry { vfs_path, layout }))
}

fn normalize_vfs_path(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let mut stack: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    stack.join("/")
}

fn resolve_vfs_relative_path(descriptor_rel: &str, target: &str) -> String {
    let trimmed = target.trim().replace('\\', "/");
    if trimmed.starts_with('/') {
        return normalize_vfs_path(&trimmed);
    }
    let parent = descriptor_rel
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    if parent.is_empty() {
        normalize_vfs_path(&trimmed)
    } else {
        normalize_vfs_path(&format!("{parent}/{trimmed}"))
    }
}

fn parse_alpha_layout(raw: Option<&str>) -> Option<AlphaLayout> {
    let s = raw?.trim();
    if s.eq_ignore_ascii_case("horizontal") {
        Some(AlphaLayout::Horizontal)
    } else if s.eq_ignore_ascii_case("vertical") {
        Some(AlphaLayout::Vertical)
    } else {
        None
    }
}

fn sanitize_speed(speed: f32) -> f32 {
    if speed.is_finite() && speed > 0.0 {
        speed.clamp(0.05, 8.0)
    } else {
        1.0
    }
}

fn resolve_video_clip_path(
    clip: &str,
    explicit_layout: Option<AlphaLayout>,
    movies: &MovieLookupCache,
) -> (String, AlphaLayout) {
    let trimmed = clip.trim();
    if let Some(entry) = movies.resolve(trimmed) {
        return (
            entry.vfs_path.clone(),
            explicit_layout.unwrap_or(entry.layout),
        );
    }
    (
        normalize_vfs_path(trimmed),
        explicit_layout.unwrap_or_default(),
    )
}

// ---------------------------------------------------------------------------
// Motion, Pose, Transition & Target Sizing Resolution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct ResolvedVideoMotion {
    motion_id: String,
    clip_path: String,
    layout: AlphaLayout,
    looped: bool,
    speed: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MotionRequestKey {
    motion_id: String,
    clip_path: String,
    layout: AlphaLayout,
    looped: bool,
}

impl ResolvedVideoMotion {
    fn key(&self) -> MotionRequestKey {
        MotionRequestKey {
            motion_id: self.motion_id.clone(),
            clip_path: self.clip_path.clone(),
            layout: self.layout,
            looped: self.looped,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolvedTransition {
    clip_path: String,
    layout: AlphaLayout,
    entry_fade: Duration,
    exit_fade: Duration,
}

/// Resolves the active video motion/clip from `selected_motion`, `selected_poses`, `doc.basis`,
/// `doc.default_motion`, or the first declared motion.
///
/// Precedence:
/// 1. Explicit `selected_motion` (when defined in `doc.motions` with a non-empty `clip`).
/// 2. Video poses (`doc.basis` followed by `selected_poses`, respecting same-slot replacement;
///    a pose's direct `clip` overrides its `motion`, and a pose's `motion` resolves to the
///    declared motion ID so transition rules match seamlessly).
/// 3. `doc.default_motion`.
/// 4. First motion in `doc.motions` with a non-empty `clip`.
fn resolve_video_motion(
    doc: &CharacterDocument,
    selected_motion: Option<&str>,
    selected_poses: &[String],
    movies: &MovieLookupCache,
) -> Option<ResolvedVideoMotion> {
    // 1. Explicit motion chip selection.
    if let Some(motion_id) = selected_motion
        && let Some(motion_def) = doc.motions.get(motion_id)
        && !motion_def.clip.trim().is_empty()
    {
        let (clip_path, layout) = resolve_video_clip_path(
            &motion_def.clip,
            parse_alpha_layout(motion_def.layout.as_deref()),
            movies,
        );
        return Some(ResolvedVideoMotion {
            motion_id: motion_id.to_owned(),
            clip_path,
            layout,
            looped: motion_def.looped,
            speed: sanitize_speed(motion_def.speed),
        });
    }

    // 2. Composed video poses (`doc.basis` + `selected_poses`), replacing prior poses in the same slot.
    let mut ordered_poses: Vec<(&str, &CharacterVideoPoseDoc)> = Vec::new();
    for pose_name in doc.basis.iter().chain(selected_poses.iter()) {
        let Some(pose_def) = doc.video.poses.get(pose_name) else {
            continue;
        };
        if let Some(slot_name) = pose_def.slot.as_deref() {
            ordered_poses.retain(|(_, existing)| existing.slot.as_deref() != Some(slot_name));
        }
        ordered_poses.push((pose_name.as_str(), pose_def));
    }

    let mut pose_resolved: Option<ResolvedVideoMotion> = None;
    for (pose_name, pose_def) in ordered_poses {
        if let Some(raw_clip) = pose_def.clip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let (clip_path, layout) = resolve_video_clip_path(raw_clip, None, movies);
            pose_resolved = Some(ResolvedVideoMotion {
                motion_id: pose_name.to_owned(),
                clip_path,
                layout,
                looped: true,
                speed: 1.0,
            });
        } else if let Some(motion_id) = pose_def
            .motion
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && let Some(motion_def) = doc.motions.get(motion_id)
            && !motion_def.clip.trim().is_empty()
        {
            let (clip_path, layout) = resolve_video_clip_path(
                &motion_def.clip,
                parse_alpha_layout(motion_def.layout.as_deref()),
                movies,
            );
            pose_resolved = Some(ResolvedVideoMotion {
                motion_id: motion_id.to_owned(),
                clip_path,
                layout,
                looped: motion_def.looped,
                speed: sanitize_speed(motion_def.speed),
            });
        }
    }
    if pose_resolved.is_some() {
        return pose_resolved;
    }

    // 3. Character `default_motion`.
    if let Some(def_id) = doc.default_motion.as_deref()
        && let Some(motion_def) = doc.motions.get(def_id)
        && !motion_def.clip.trim().is_empty()
    {
        let (clip_path, layout) = resolve_video_clip_path(
            &motion_def.clip,
            parse_alpha_layout(motion_def.layout.as_deref()),
            movies,
        );
        return Some(ResolvedVideoMotion {
            motion_id: def_id.to_owned(),
            clip_path,
            layout,
            looped: motion_def.looped,
            speed: sanitize_speed(motion_def.speed),
        });
    }

    // 4. First declared motion with a non-empty clip.
    doc.motions
        .iter()
        .find(|(_, m)| !m.clip.trim().is_empty())
        .map(|(id, m)| {
            let (clip_path, layout) = resolve_video_clip_path(
                &m.clip,
                parse_alpha_layout(m.layout.as_deref()),
                movies,
            );
            ResolvedVideoMotion {
                motion_id: id.clone(),
                clip_path,
                layout,
                looped: m.looped,
                speed: sanitize_speed(m.speed),
            }
        })
}

/// Resolves a data-driven transition clip when switching from motion `from` to `to`.
///
/// Matches runtime precedence (`hiraku_engine::character::CharacterDefinition::resolve_transition`):
/// 1. Exact match (`rule.from == from && rule.to == to`, neither `"*"`).
/// 2. Single-ended wildcard (`rule.from == from && rule.to == "*"` or `rule.from == "*" && rule.to == to`).
/// 3. `None` (caller falls back to smooth crossfade over `default_fade_ms`).
fn resolve_transition_rule<'a>(
    doc: &'a CharacterDocument,
    from: &str,
    to: &str,
) -> Option<&'a CharacterTransitionDoc> {
    if let Some(exact) = doc.transitions.iter().find(|rule| {
        !rule.clip.trim().is_empty()
            && rule.from != "*"
            && rule.to != "*"
            && rule.from == from
            && rule.to == to
    }) {
        return Some(exact);
    }
    doc.transitions.iter().find(|rule| {
        !rule.clip.trim().is_empty()
            && ((rule.from != "*" && rule.from == from && rule.to == "*")
                || (rule.from == "*" && rule.to != "*" && rule.to == to))
    })
}

fn resolve_transition_spec(
    doc: &CharacterDocument,
    from: &str,
    to: &str,
    movies: &MovieLookupCache,
) -> Option<ResolvedTransition> {
    let rule = resolve_transition_rule(doc, from, to)?;
    let (clip_path, layout) = resolve_video_clip_path(&rule.clip, None, movies);
    Some(ResolvedTransition {
        clip_path,
        layout,
        entry_fade: rule
            .entry_fade_ms
            .map(|ms| Duration::from_millis(ms as u64))
            .unwrap_or(DEFAULT_VIDEO_ENTRY_FADE),
        exit_fade: rule
            .exit_fade_ms
            .map(|ms| Duration::from_millis(ms as u64))
            .unwrap_or(Duration::ZERO),
    })
}

fn default_fade_duration(doc: &CharacterDocument) -> Duration {
    doc.default_fade_ms
        .map(|ms| Duration::from_millis(ms as u64))
        .unwrap_or(DEFAULT_VIDEO_FALLBACK_FADE)
}

/// Computes `(target_size, source_size)` for the offscreen preview render target.
///
/// Uses `doc.video.size` when provided and positive; otherwise uses the decoded display size
/// (post-`AlphaLayout::display_size`), falling back to `DEFAULT_VIDEO_PREVIEW_SIZE` until the
/// first video asset finishes loading. Scales down proportionally when exceeding `MAX_PREVIEW_DIM`.
fn compute_preview_target_size(
    explicit_size: Option<[f32; 2]>,
    decoded_display_size: Option<UVec2>,
) -> (UVec2, UVec2) {
    let logical = explicit_size
        .and_then(|[w, h]| {
            (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then(|| {
                UVec2::new(
                    w.round().max(MIN_PREVIEW_DIM as f32) as u32,
                    h.round().max(MIN_PREVIEW_DIM as f32) as u32,
                )
            })
        })
        .or_else(|| {
            decoded_display_size.and_then(|sz| {
                (sz.x > 0 && sz.y > 0)
                    .then(|| UVec2::new(sz.x.max(MIN_PREVIEW_DIM), sz.y.max(MIN_PREVIEW_DIM)))
            })
        });

    let Some(source_size) = logical else {
        return (DEFAULT_VIDEO_PREVIEW_SIZE, UVec2::ZERO);
    };

    let max_dim = source_size.x.max(source_size.y);
    let target_size = if max_dim > MAX_PREVIEW_DIM {
        let ratio = MAX_PREVIEW_DIM as f32 / max_dim as f32;
        UVec2::new(
            ((source_size.x as f32 * ratio).round() as u32).clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM),
            ((source_size.y as f32 * ratio).round() as u32).clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM),
        )
    } else {
        UVec2::new(
            source_size.x.clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM),
            source_size.y.clamp(MIN_PREVIEW_DIM, MAX_PREVIEW_DIM),
        )
    };

    (target_size, source_size)
}

fn compute_video_quad_transform(
    target_size: UVec2,
    source_size: UVec2,
    scale: f32,
    offset: [f32; 2],
    z: f32,
) -> Transform {
    let fit_ratio = if source_size.y > 0 {
        target_size.y as f32 / source_size.y as f32
    } else {
        1.0
    };
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.05, 8.0)
    } else {
        1.0
    };
    let ox = if offset[0].is_finite() {
        offset[0] * fit_ratio
    } else {
        0.0
    };
    let oy = if offset[1].is_finite() {
        offset[1] * fit_ratio
    } else {
        0.0
    };
    Transform {
        translation: Vec3::new(ox, oy, z),
        scale: Vec3::new(safe_scale, safe_scale, 1.0),
        ..default()
    }
}

// ---------------------------------------------------------------------------
// Pure Transition State Machine (FirstFrameReady gated, A -> T -> B & Crossfade)
// ---------------------------------------------------------------------------

type ClipSlotId = u64;

#[derive(Clone, Debug, PartialEq)]
enum PreviewMediaOp {
    OpenPaused {
        slot: ClipSlotId,
        clip_path: String,
        layout: AlphaLayout,
        looped: bool,
        hold_frame: bool,
        speed: f32,
    },
    Resume(ClipSlotId),
    Release(ClipSlotId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PreviewCompositeSample {
    outgoing: Option<ClipSlotId>,
    incoming: Option<ClipSlotId>,
    /// Blend progress `0.0..=1.0` when crossfading (`outgoing.is_some()`).
    crossfade: Option<f32>,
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
    ViaBridge {
        bridge_slot: ClipSlotId,
        bridge_started: bool,
        entry_fade: Duration,
        exit_fade: Duration,
        fallback_fade: Duration,
        target: ResolvedVideoMotion,
        target_slot: ClipSlotId,
    },
    Direct {
        target: ResolvedVideoMotion,
        target_slot: ClipSlotId,
        fade: Duration,
    },
}

#[derive(Clone, Debug, Default)]
struct PreviewVideoMachine {
    next_slot_id: ClipSlotId,
    current_slot: Option<ClipSlotId>,
    current_motion: Option<String>,
    in_bridge_clip: bool,
    blend: Option<ActiveBlend>,
    pending: Option<PendingTransition>,
}

impl PreviewVideoMachine {
    fn alloc_slot(&mut self) -> ClipSlotId {
        self.next_slot_id = self.next_slot_id.saturating_add(1);
        self.next_slot_id
    }

    fn current_motion(&self) -> Option<&str> {
        match &self.pending {
            Some(PendingTransition::ViaBridge { target, .. })
            | Some(PendingTransition::Direct { target, .. }) => Some(target.motion_id.as_str()),
            None => self.current_motion.as_deref(),
        }
    }

    fn has_presented_frame(&self) -> bool {
        self.current_slot.is_some()
    }

    fn is_transitioning(&self) -> bool {
        self.pending.is_some() || self.blend.is_some() || self.in_bridge_clip
    }

    fn sample(&self) -> PreviewCompositeSample {
        match (&self.blend, self.current_slot) {
            (Some(blend), Some(incoming)) => PreviewCompositeSample {
                outgoing: Some(blend.outgoing),
                incoming: Some(incoming),
                crossfade: Some(blend.progress()),
            },
            (None, Some(incoming)) => PreviewCompositeSample {
                outgoing: None,
                incoming: Some(incoming),
                crossfade: None,
            },
            _ => PreviewCompositeSample {
                outgoing: None,
                incoming: None,
                crossfade: None,
            },
        }
    }

    fn request_motion(
        &mut self,
        target: ResolvedVideoMotion,
        requested_fade: Option<Duration>,
        default_fade: Duration,
        matched_transition: Option<ResolvedTransition>,
        ops: &mut Vec<PreviewMediaOp>,
    ) {
        self.cancel_pending(ops);

        let instant_cut = requested_fade == Some(Duration::ZERO);
        let can_use_bridge = !instant_cut
            && self.current_slot.is_some()
            && !self.in_bridge_clip
            && self.blend.is_none();

        if can_use_bridge && let Some(bridge) = matched_transition {
            let bridge_slot = self.alloc_slot();
            let target_slot = self.alloc_slot();
            ops.push(PreviewMediaOp::OpenPaused {
                slot: bridge_slot,
                clip_path: bridge.clip_path,
                layout: bridge.layout,
                looped: false,
                hold_frame: true,
                speed: 1.0,
            });
            ops.push(PreviewMediaOp::OpenPaused {
                slot: target_slot,
                clip_path: target.clip_path.clone(),
                layout: target.layout,
                looped: target.looped,
                hold_frame: !target.looped,
                speed: target.speed,
            });
            self.pending = Some(PendingTransition::ViaBridge {
                bridge_slot,
                bridge_started: false,
                entry_fade: bridge.entry_fade,
                exit_fade: bridge.exit_fade,
                fallback_fade: requested_fade.unwrap_or(default_fade),
                target,
                target_slot,
            });
            return;
        }

        let fade = if self.current_slot.is_none() || instant_cut {
            Duration::ZERO
        } else {
            requested_fade.unwrap_or(default_fade)
        };
        let target_slot = self.alloc_slot();
        ops.push(PreviewMediaOp::OpenPaused {
            slot: target_slot,
            clip_path: target.clip_path.clone(),
            layout: target.layout,
            looped: target.looped,
            hold_frame: !target.looped,
            speed: target.speed,
        });
        self.pending = Some(PendingTransition::Direct {
            target,
            target_slot,
            fade,
        });
    }

    fn cancel_pending(&mut self, ops: &mut Vec<PreviewMediaOp>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match pending {
            PendingTransition::ViaBridge {
                bridge_slot,
                bridge_started,
                target_slot,
                ..
            } => {
                if !bridge_started && self.current_slot != Some(bridge_slot) {
                    ops.push(PreviewMediaOp::Release(bridge_slot));
                }
                if self.current_slot != Some(target_slot) {
                    ops.push(PreviewMediaOp::Release(target_slot));
                }
            }
            PendingTransition::Direct { target_slot, .. } => {
                if self.current_slot != Some(target_slot) {
                    ops.push(PreviewMediaOp::Release(target_slot));
                }
            }
        }
    }

    fn promote_to_display(
        &mut self,
        incoming: ClipSlotId,
        fade: Duration,
        ops: &mut Vec<PreviewMediaOp>,
    ) {
        ops.push(PreviewMediaOp::Resume(incoming));
        let next_outgoing = match (self.blend.take(), self.current_slot.take()) {
            (Some(blend), Some(curr)) => {
                if blend.progress() >= 0.5 {
                    ops.push(PreviewMediaOp::Release(blend.outgoing));
                    Some(curr)
                } else {
                    ops.push(PreviewMediaOp::Release(curr));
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
                ops.push(PreviewMediaOp::Release(old));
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

    fn tick(
        &mut self,
        delta: Duration,
        mut is_first_frame_ready: impl FnMut(ClipSlotId) -> bool,
        mut is_clip_finished: impl FnMut(ClipSlotId) -> bool,
        mut is_clip_failed: impl FnMut(ClipSlotId) -> bool,
        ops: &mut Vec<PreviewMediaOp>,
    ) -> Option<ClipSlotId> {
        // 1. Advance active crossfade.
        if let Some(blend) = &mut self.blend {
            blend.elapsed = blend.elapsed.saturating_add(delta);
            if blend.is_finished()
                && let Some(finished) = self.blend.take()
                && Some(finished.outgoing) != self.current_slot
            {
                ops.push(PreviewMediaOp::Release(finished.outgoing));
            }
        }

        // 2. Drive pending transitions gated on `FirstFrameReady`.
        enum Action {
            None,
            StartBridge {
                bridge_slot: ClipSlotId,
                entry_fade: Duration,
            },
            SkipFailedBridge {
                bridge_slot: ClipSlotId,
                target: ResolvedVideoMotion,
                target_slot: ClipSlotId,
                fallback_fade: Duration,
            },
            FinishBridgeToTarget {
                target: ResolvedVideoMotion,
                target_slot: ClipSlotId,
                exit_fade: Duration,
            },
            CommitDirect {
                target: ResolvedVideoMotion,
                target_slot: ClipSlotId,
                fade: Duration,
            },
            FailTarget(ClipSlotId),
        }

        let mut action = Action::None;
        if let Some(pending) = &self.pending {
            match pending {
                PendingTransition::ViaBridge {
                    bridge_slot,
                    bridge_started,
                    entry_fade,
                    exit_fade,
                    fallback_fade,
                    target,
                    target_slot,
                } => {
                    if is_clip_failed(*target_slot) {
                        action = Action::FailTarget(*target_slot);
                    } else if !*bridge_started {
                        if is_clip_failed(*bridge_slot) {
                            action = Action::SkipFailedBridge {
                                bridge_slot: *bridge_slot,
                                target: target.clone(),
                                target_slot: *target_slot,
                                fallback_fade: *fallback_fade,
                            };
                        } else if is_first_frame_ready(*bridge_slot) {
                            action = Action::StartBridge {
                                bridge_slot: *bridge_slot,
                                entry_fade: *entry_fade,
                            };
                        }
                    } else if (is_clip_finished(*bridge_slot) || is_clip_failed(*bridge_slot))
                        && is_first_frame_ready(*target_slot)
                    {
                        action = Action::FinishBridgeToTarget {
                            target: target.clone(),
                            target_slot: *target_slot,
                            exit_fade: *exit_fade,
                        };
                    }
                }
                PendingTransition::Direct {
                    target,
                    target_slot,
                    fade,
                } => {
                    if is_clip_failed(*target_slot) {
                        action = Action::FailTarget(*target_slot);
                    } else if is_first_frame_ready(*target_slot) {
                        action = Action::CommitDirect {
                            target: target.clone(),
                            target_slot: *target_slot,
                            fade: *fade,
                        };
                    }
                }
            }
        }

        match action {
            Action::None => None,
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
                None
            }
            Action::SkipFailedBridge {
                bridge_slot,
                target,
                target_slot,
                fallback_fade,
            } => {
                ops.push(PreviewMediaOp::Release(bridge_slot));
                if is_first_frame_ready(target_slot) {
                    self.pending = None;
                    self.in_bridge_clip = false;
                    self.current_motion = Some(target.motion_id);
                    self.promote_to_display(target_slot, fallback_fade, ops);
                } else {
                    self.pending = Some(PendingTransition::Direct {
                        target,
                        target_slot,
                        fade: fallback_fade,
                    });
                }
                None
            }
            Action::FinishBridgeToTarget {
                target,
                target_slot,
                exit_fade,
            } => {
                self.pending = None;
                self.in_bridge_clip = false;
                self.current_motion = Some(target.motion_id);
                self.promote_to_display(target_slot, exit_fade, ops);
                None
            }
            Action::CommitDirect {
                target,
                target_slot,
                fade,
            } => {
                self.pending = None;
                self.in_bridge_clip = false;
                self.current_motion = Some(target.motion_id);
                self.promote_to_display(target_slot, fade, ops);
                None
            }
            Action::FailTarget(failed_slot) => {
                self.cancel_pending(ops);
                Some(failed_slot)
            }
        }
    }

    fn shutdown(&mut self, ops: &mut Vec<PreviewMediaOp>) {
        self.cancel_pending(ops);
        if let Some(blend) = self.blend.take() {
            ops.push(PreviewMediaOp::Release(blend.outgoing));
        }
        if let Some(curr) = self.current_slot.take() {
            ops.push(PreviewMediaOp::Release(curr));
        }
        self.current_motion = None;
        self.in_bridge_clip = false;
    }
}

// ---------------------------------------------------------------------------
// Offscreen Rig & Live Backend State
// ---------------------------------------------------------------------------

struct LivePreviewSlot {
    asset: Handle<VideoAsset>,
    clip_path: String,
    looped: bool,
    speed: f32,
    playback: VideoPlaybackId,
    first_frame: VideoFirstFrame,
    host_entity: Entity,
    started_by_machine: bool,
    user_paused: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct AppliedViewState {
    playback: VideoPlaybackId,
    size: Vec2,
    opacity: f32,
}

struct VideoPreviewRig {
    offscreen_root: Entity,
    camera_entity: Entity,
    backdrop_entity: Entity,
    outgoing_view: Entity,
    incoming_view: Entity,
    target_image: Handle<Image>,
    backdrop_mesh: Handle<Mesh>,
    backdrop_material: Handle<StandardMaterial>,
    checker_texture: Handle<Image>,
    target_size: UVec2,
    applied_backdrop: PreviewBackdrop,
    camera_active: bool,
    last_outgoing: Option<AppliedViewState>,
    last_incoming: Option<AppliedViewState>,
}

#[derive(Resource, Default)]
struct VideoPreviewState {
    rig: Option<VideoPreviewRig>,
    machine: PreviewVideoMachine,
    slots: BTreeMap<ClipSlotId, LivePreviewSlot>,
    movies: MovieLookupCache,
    active_character_id: Option<String>,
    requested_motion_key: Option<MotionRequestKey>,
    decoded_display_size: Option<UVec2>,
    last_project_root: Option<PathBuf>,
    last_project_revision: u64,
    last_replay_nonce: u64,
    ever_loaded_paths: HashSet<String>,
    reloaded_for_revision: HashSet<String>,
    last_error: Option<String>,
    redraw_countdown: u8,
}

fn new_video_preview_target_image(width: u32, height: u32) -> Image {
    #[cfg(target_arch = "wasm32")]
    {
        // WebGL2 lacks `DownlevelFlags::VIEW_FORMATS`, so target textures must not
        // request an alternate `view_formats` slice.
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

fn new_checker_texture() -> Image {
    // Matches `character_preview.rs` (`finalize_with_backdrop`): sRGB 42 and 58 on 14px tiles.
    let pixels: Vec<u8> = vec![
        42, 42, 42, 255, 58, 58, 58, 255, // row 0
        58, 58, 58, 255, 42, 42, 42, 255, // row 1
    ];
    let mut image = Image::new(
        Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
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

fn backdrop_clear_color(backdrop: PreviewBackdrop) -> Color {
    match backdrop {
        PreviewBackdrop::Checker => Color::srgb_u8(42, 42, 42),
        PreviewBackdrop::Dark => Color::srgb_u8(22, 22, 22),
        PreviewBackdrop::Light => Color::srgb_u8(224, 224, 224),
    }
}

fn configure_backdrop_material(
    material: &mut StandardMaterial,
    backdrop: PreviewBackdrop,
    checker_texture: &Handle<Image>,
    target_size: UVec2,
) {
    material.unlit = true;
    material.cull_mode = None;
    material.alpha_mode = AlphaMode::Opaque;
    match backdrop {
        PreviewBackdrop::Checker => {
            let repeat_cell = CHECKER_TILE_PX * 2.0;
            let sx = (target_size.x as f32 / repeat_cell).max(1.0);
            let sy = (target_size.y as f32 / repeat_cell).max(1.0);
            material.base_color = Color::WHITE;
            material.base_color_texture = Some(checker_texture.clone());
            material.uv_transform = Affine2::from_scale(Vec2::new(sx, sy));
        }
        PreviewBackdrop::Dark => {
            material.base_color = Color::srgb_u8(22, 22, 22);
            material.base_color_texture = None;
            material.uv_transform = Affine2::IDENTITY;
        }
        PreviewBackdrop::Light => {
            material.base_color = Color::srgb_u8(224, 224, 224);
            material.base_color_texture = None;
            material.uv_transform = Affine2::IDENTITY;
        }
    }
}

fn ensure_rig<'a>(
    state: &'a mut VideoPreviewState,
    commands: &mut Commands,
    images: &mut Assets<Image>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    initial_size: UVec2,
    backdrop: PreviewBackdrop,
) -> &'a mut VideoPreviewRig {
    if state.rig.is_none() {
        let size = initial_size.max(UVec2::splat(MIN_PREVIEW_DIM));
        let render_layers = RenderLayers::layer(VIDEO_PREVIEW_RENDER_LAYER);
        let target_image = images.add(new_video_preview_target_image(size.x, size.y));
        let checker_texture = images.add(new_checker_texture());

        let mut backdrop_mat = StandardMaterial::default();
        configure_backdrop_material(&mut backdrop_mat, backdrop, &checker_texture, size);
        let backdrop_material = materials.add(backdrop_mat);
        let backdrop_mesh = meshes.add(Rectangle::from_size(size.as_vec2()));

        let offscreen_root = commands
            .spawn((Transform::default(), Visibility::Visible))
            .id();

        let mut ortho = OrthographicProjection::default_3d();
        ortho.scaling_mode = ScalingMode::FixedVertical {
            viewport_height: size.y as f32,
        };
        ortho.near = -100.0;
        ortho.far = 100.0;

        let camera_entity = commands
            .spawn((
                VideoPreviewCamera,
                Camera3d::default(),
                Tonemapping::None,
                DebandDither::Disabled,
                Projection::Orthographic(ortho),
                Camera {
                    order: VIDEO_PREVIEW_CAMERA_ORDER,
                    is_active: true,
                    clear_color: ClearColorConfig::Custom(backdrop_clear_color(backdrop)),
                    ..default()
                },
                RenderTarget::Image(target_image.clone().into()),
                Transform::from_xyz(0.0, 0.0, CAMERA_Z),
                render_layers.clone(),
                ChildOf(offscreen_root),
            ))
            .id();

        let backdrop_entity = commands
            .spawn((
                VideoPreviewBackdrop,
                Mesh3d(backdrop_mesh.clone()),
                MeshMaterial3d(backdrop_material.clone()),
                Transform::from_xyz(0.0, 0.0, BACKDROP_Z),
                Visibility::Visible,
                render_layers.clone(),
                Pickable::IGNORE,
                ChildOf(offscreen_root),
            ))
            .id();

        let outgoing_view = commands
            .spawn((
                VideoPreviewOutgoingView,
                Transform::from_xyz(0.0, 0.0, OUTGOING_VIEW_Z),
                Visibility::Hidden,
                render_layers.clone(),
                Pickable::IGNORE,
                ChildOf(offscreen_root),
            ))
            .id();

        let incoming_view = commands
            .spawn((
                VideoPreviewIncomingView,
                Transform::from_xyz(0.0, 0.0, INCOMING_VIEW_Z),
                Visibility::Hidden,
                render_layers,
                Pickable::IGNORE,
                ChildOf(offscreen_root),
            ))
            .id();

        state.rig = Some(VideoPreviewRig {
            offscreen_root,
            camera_entity,
            backdrop_entity,
            outgoing_view,
            incoming_view,
            target_image,
            backdrop_mesh,
            backdrop_material,
            checker_texture,
            target_size: size,
            applied_backdrop: backdrop,
            camera_active: true,
            last_outgoing: None,
            last_incoming: None,
        });
    }
    state.rig.as_mut().expect("video preview rig initialized")
}

fn clear_views(commands: &mut Commands, rig: &mut VideoPreviewRig) {
    if rig.last_outgoing.take().is_some() {
        commands
            .entity(rig.outgoing_view)
            .try_remove::<VideoWorldView>()
            .try_insert(Visibility::Hidden);
    }
    if rig.last_incoming.take().is_some() {
        commands
            .entity(rig.incoming_view)
            .try_remove::<VideoWorldView>()
            .try_insert(Visibility::Hidden);
    }
}

fn shutdown_all_playbacks(
    state: &mut VideoPreviewState,
    commands: &mut Commands,
    player: Option<&mut VideoPlayer>,
) {
    let mut ops = Vec::new();
    state.machine.shutdown(&mut ops);
    if let Some(player) = player {
        for (_, live) in std::mem::take(&mut state.slots) {
            player.cancel(live.playback);
            commands.entity(live.host_entity).try_despawn();
        }
    } else {
        for (_, live) in std::mem::take(&mut state.slots) {
            commands.entity(live.host_entity).try_despawn();
        }
    }
    if let Some(rig) = state.rig.as_mut() {
        clear_views(commands, rig);
    }
    state.requested_motion_key = None;
}

fn apply_media_ops(
    state: &mut VideoPreviewState,
    ops: Vec<PreviewMediaOp>,
    commands: &mut Commands,
    asset_server: &AssetServer,
    player: &mut VideoPlayer,
    paused: bool,
) {
    let (offscreen_root, quad_size) = match state.rig.as_ref() {
        Some(rig) => (
            rig.offscreen_root,
            rig.target_size.as_vec2().max(Vec2::ONE),
        ),
        None => return,
    };

    for op in ops {
        match op {
            PreviewMediaOp::OpenPaused {
                slot,
                clip_path,
                layout,
                looped,
                hold_frame,
                speed,
            } => {
                // Hidden host entity on `RenderLayers::none()` owns the decoder;
                // `VideoWorldView` draws the GPU planes on `RenderLayers::layer(10)`.
                let host_entity = commands
                    .spawn((
                        Transform::default(),
                        Visibility::Hidden,
                        RenderLayers::none(),
                        ChildOf(offscreen_root),
                    ))
                    .id();
                let asset: Handle<VideoAsset> = asset_server
                    .load_builder()
                    .with_settings(move |settings: &mut VideoLoaderSettings| {
                        settings.layout = layout;
                    })
                    .load(clip_path.clone());
                if state.ever_loaded_paths.contains(&clip_path)
                    && !state.reloaded_for_revision.contains(&clip_path)
                {
                    asset_server.reload(clip_path.clone());
                    state.reloaded_for_revision.insert(clip_path.clone());
                } else {
                    state.ever_loaded_paths.insert(clip_path.clone());
                    state.reloaded_for_revision.insert(clip_path.clone());
                }
                if let Ok((playback, first_frame)) =
                    player.play_world(asset.clone(), host_entity, quad_size)
                {
                    player.set_looping(playback, looped);
                    player.set_hold_frame(playback, hold_frame);
                    player.set_opacity(playback, 1.0);
                    player.pause(playback);
                    state.slots.insert(
                        slot,
                        LivePreviewSlot {
                            asset,
                            clip_path,
                            looped,
                            speed,
                            playback,
                            first_frame,
                            host_entity,
                            started_by_machine: false,
                            user_paused: false,
                        },
                    );
                } else {
                    commands.entity(host_entity).try_despawn();
                }
            }
            PreviewMediaOp::Resume(slot) => {
                if let Some(live) = state.slots.get_mut(&slot) {
                    live.started_by_machine = true;
                    live.user_paused = paused;
                    if !paused {
                        player.resume(live.playback);
                    }
                }
            }
            PreviewMediaOp::Release(slot) => {
                if let Some(live) = state.slots.remove(&slot) {
                    player.cancel(live.playback);
                    commands.entity(live.host_entity).try_despawn();
                }
            }
        }
    }
}

fn slot_failure_message(
    live: &LivePreviewSlot,
    player: &VideoPlayer,
    asset_server: &AssetServer,
) -> Option<String> {
    if let Some(VideoPlaybackState::Failed(err)) = player.state(live.playback) {
        return Some(format!("Video error ({}): {err}", live.clip_path));
    }
    if let LoadState::Failed(err) = asset_server.load_state(&live.asset) {
        return Some(format!("Failed to load `{}`: {err}", live.clip_path));
    }
    None
}

fn is_missing_native_clip(project_root: &Path, clip_path: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (project_root, clip_path);
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if project_root.as_os_str().is_empty() || !project_root.is_dir() {
            return false;
        }
        !project_root.join(clip_path).is_file()
    }
}

// ---------------------------------------------------------------------------
// Main BackendRender System
// ---------------------------------------------------------------------------

#[derive(SystemParam)]
struct VideoPreviewQueries<'w, 's> {
    cameras: Query<'w, 's, (&'static mut Camera, &'static mut Projection), With<VideoPreviewCamera>>,
    backdrop_meshes: Query<'w, 's, &'static mut Mesh3d, With<VideoPreviewBackdrop>>,
    views: Query<
        'w,
        's,
        &'static mut Transform,
        Or<(
            With<VideoPreviewOutgoingView>,
            With<VideoPreviewIncomingView>,
        )>,
    >,
}

#[allow(clippy::too_many_arguments)]
fn sync_video_character_preview(
    mut commands: Commands,
    time: Res<Time>,
    target: Res<CharacterPreviewTarget>,
    mut output: ResMut<VideoCharacterPreviewOutput>,
    mut state: ResMut<VideoPreviewState>,
    asset_server: Option<Res<AssetServer>>,
    video_assets: Option<Res<Assets<VideoAsset>>>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut player: Option<ResMut<VideoPlayer>>,
    device: Option<Res<RenderDevice>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut queries: VideoPreviewQueries,
) {
    // 1. Inactive or non-Video actor: deactivate camera, cancel decoders, zero waste.
    if !target.active || target.kind != ActorKind::Video {
        let had_active_work = state.active_character_id.is_some()
            || !state.slots.is_empty()
            || state.rig.as_ref().is_some_and(|r| r.camera_active);
        if had_active_work {
            shutdown_all_playbacks(&mut state, &mut commands, player.as_deref_mut());
            if let Some(rig) = state.rig.as_mut() {
                rig.camera_active = false;
                if let Ok((mut cam, _)) = queries.cameras.get_mut(rig.camera_entity) {
                    cam.is_active = false;
                }
            }
            state.active_character_id = None;
            state.decoded_display_size = None;
            state.last_error = None;
            state.redraw_countdown = 0;
        }
        if output.handle.is_some()
            || output.playing
            || output.status.is_some()
            || output.active_clip.is_some()
            || output.size != UVec2::ZERO
        {
            output.handle = None;
            output.size = UVec2::ZERO;
            output.source_size = UVec2::ZERO;
            output.status = None;
            output.active_clip = None;
            output.playing = false;
        }
        return;
    }

    let (Some(asset_server), Some(player)) = (asset_server.as_deref(), player.as_deref_mut()) else {
        output.handle = None;
        output.playing = false;
        output.status = Some("Video playback subsystem unavailable".to_string());
        return;
    };

    // 2. Detect project root / revision changes (for reload & movie catalog refresh).
    let project_changed = state.last_project_root.as_deref() != Some(target.project_root.as_path())
        || state.last_project_revision != target.project_revision;
    if project_changed {
        state.last_project_root = Some(target.project_root.clone());
        state.last_project_revision = target.project_revision;
        state.movies.invalidate();
        state.reloaded_for_revision.clear();
    }
    state
        .movies
        .ensure_loaded(&target.project_root, target.project_revision);

    // 3. Detect character switch: immediately stop previous character so no stale frame leaks.
    let character_switched = state.active_character_id != target.character_id;
    if character_switched {
        shutdown_all_playbacks(&mut state, &mut commands, Some(player));
        state.active_character_id = target.character_id.clone();
        state.decoded_display_size = None;
        state.last_error = None;
        state.last_replay_nonce = target.replay_nonce;
        output.handle = None;
        output.size = UVec2::ZERO;
        output.source_size = UVec2::ZERO;
        output.playing = false;
        output.active_clip = None;
        output.status = Some("Loading video preview...".to_string());
    }

    let Some(doc) = target.doc.as_ref() else {
        shutdown_all_playbacks(&mut state, &mut commands, Some(player));
        if let Some(rig) = state.rig.as_mut() {
            rig.camera_active = false;
            if let Ok((mut cam, _)) = queries.cameras.get_mut(rig.camera_entity) {
                cam.is_active = false;
            }
        }
        output.handle = None;
        output.playing = false;
        output.status = Some("No character document loaded".to_string());
        return;
    };

    // 4. Compute initial / current target size and ensure offscreen rig is spawned & active.
    let (mut target_size, mut source_size) =
        compute_preview_target_size(doc.video.size, state.decoded_display_size);
    let rig = ensure_rig(
        &mut state,
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        target_size,
        target.backdrop,
    );
    if !rig.camera_active {
        rig.camera_active = true;
        if let Ok((mut cam, _)) = queries.cameras.get_mut(rig.camera_entity) {
            cam.is_active = true;
        }
        state.redraw_countdown = state.redraw_countdown.max(2);
    }

    // 5. Resolve active video clip from motion / pose / default_motion.
    let resolved_motion = resolve_video_motion(
        doc,
        target.selected_motion.as_deref(),
        &target.selected_poses,
        &state.movies,
    );

    let Some(resolved) = resolved_motion else {
        shutdown_all_playbacks(&mut state, &mut commands, Some(player));
        output.handle = None;
        output.playing = false;
        output.active_clip = None;
        output.status = Some("No video clip configured for this character".to_string());
        return;
    };

    // 6. Trigger initial load, clip switch, replay, or project-revision reload.
    let desired_key = resolved.key();
    let replay_requested = target.replay_nonce != state.last_replay_nonce;
    if replay_requested {
        state.last_replay_nonce = target.replay_nonce;
    }
    let motion_changed = state.requested_motion_key.as_ref() != Some(&desired_key);
    let needs_open = motion_changed || replay_requested || project_changed;

    if needs_open {
        state.requested_motion_key = Some(desired_key);
        if is_missing_native_clip(&target.project_root, &resolved.clip_path) {
            let msg = format!("Missing video clip `{}`", resolved.clip_path);
            state.last_error = Some(msg.clone());
            if !state.machine.has_presented_frame() {
                output.handle = None;
                output.playing = false;
                output.active_clip = Some(resolved.clip_path);
                output.status = Some(msg);
                return;
            }
        } else {
            state.last_error = None;
            let force_instant = replay_requested || project_changed || target.paused;
            let matched = if !force_instant && motion_changed {
                state
                    .machine
                    .current_motion()
                    .filter(|&from| from != resolved.motion_id)
                    .and_then(|from| {
                        resolve_transition_spec(doc, from, &resolved.motion_id, &state.movies)
                    })
            } else {
                None
            };
            let requested_fade = if force_instant {
                Some(Duration::ZERO)
            } else {
                None
            };
            let mut ops = Vec::new();
            state.machine.request_motion(
                resolved.clone(),
                requested_fade,
                default_fade_duration(doc),
                matched,
                &mut ops,
            );
            apply_media_ops(
                &mut state,
                ops,
                &mut commands,
                asset_server,
                player,
                target.paused,
            );
            state.redraw_countdown = state.redraw_countdown.max(2);
        }
    }

    // 7. Auto-detect decoded display dimensions (accounting for packed alpha layout) when
    //    `doc.video.size` is omitted.
    if doc.video.size.is_none()
        && let Some(vids) = video_assets.as_deref()
        && let Some(natural) = state.slots.values().find_map(|live| {
            let asset = vids.get(&live.asset)?;
            let (w, h) = asset
                .alpha_layout
                .and_then(|l| l.display_size(asset.metadata.width, asset.metadata.height))
                .unwrap_or((asset.metadata.width, asset.metadata.height));
            (w > 0 && h > 0).then(|| UVec2::new(w, h))
        })
        && state.decoded_display_size != Some(natural)
    {
        state.decoded_display_size = Some(natural);
        (target_size, source_size) = compute_preview_target_size(None, Some(natural));
    }

    // 8. Resize offscreen target & update backdrop if dimensions or backdrop changed.
    let mut visuals_dirty = false;
    if let Some(rig) = state.rig.as_mut() {
        let size_changed = rig.target_size != target_size;
        let backdrop_changed = rig.applied_backdrop != target.backdrop;

        if size_changed {
            rig.target_size = target_size;
            if let Some(mut img) = images.get_mut(&rig.target_image) {
                let mut extent = img.texture_descriptor.size;
                extent.width = target_size.x;
                extent.height = target_size.y;
                img.resize(extent);
            }
            if let Ok((_, mut proj)) = queries.cameras.get_mut(rig.camera_entity)
                && let Projection::Orthographic(ortho) = &mut *proj
            {
                ortho.scaling_mode = ScalingMode::FixedVertical {
                    viewport_height: target_size.y as f32,
                };
            }
            let new_mesh = meshes.add(Rectangle::from_size(target_size.as_vec2()));
            rig.backdrop_mesh = new_mesh.clone();
            if let Ok(mut mesh3d) = queries.backdrop_meshes.get_mut(rig.backdrop_entity) {
                mesh3d.0 = new_mesh;
            }
            visuals_dirty = true;
        }

        if backdrop_changed || size_changed {
            rig.applied_backdrop = target.backdrop;
            if let Some(mut mat) = materials.get_mut(&rig.backdrop_material) {
                configure_backdrop_material(
                    &mut mat,
                    target.backdrop,
                    &rig.checker_texture,
                    target_size,
                );
            }
            if let Ok((mut cam, _)) = queries.cameras.get_mut(rig.camera_entity) {
                cam.clear_color = ClearColorConfig::Custom(backdrop_clear_color(target.backdrop));
            }
            visuals_dirty = true;
        }
    }

    // 9. Respect `target.paused` via `VideoPlayer::pause` / `VideoPlayer::resume`, and
    //    apply optional `speed > 1.0` pacing on non-looping clips.
    for live in state.slots.values_mut() {
        if live.started_by_machine {
            if target.paused && !live.user_paused {
                player.pause(live.playback);
                live.user_paused = true;
                visuals_dirty = true;
            } else if !target.paused && live.user_paused {
                player.resume(live.playback);
                live.user_paused = false;
                visuals_dirty = true;
            }
            if !target.paused && !live.looped && live.speed > 1.001 {
                let scale = (1.0 / live.speed).clamp(0.05, 0.999);
                player.pace_frame(live.playback, scale);
            }
        }
    }

    // 10. Advance transition state machine gated on `VideoFirstFrame::uploaded()`.
    let has_gpu = device.is_some();
    let delta = if target.paused {
        Duration::ZERO
    } else {
        time.delta()
    };
    let mut ops = Vec::new();
    let failed_slot = {
        let state_ref = &mut *state;
        let slots_ref = &state_ref.slots;
        let player_ref = &*player;
        state_ref.machine.tick(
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
                        Some(VideoPlaybackState::Finished | VideoPlaybackState::Skipped)
                    )
            },
            |slot_id| {
                let Some(live) = slots_ref.get(&slot_id) else {
                    return true;
                };
                matches!(
                    player_ref.state(live.playback),
                    Some(VideoPlaybackState::Finished | VideoPlaybackState::Skipped)
                )
            },
            |slot_id| {
                let Some(live) = slots_ref.get(&slot_id) else {
                    return true;
                };
                slot_failure_message(live, player_ref, asset_server).is_some()
            },
            &mut ops,
        )
    };
    if let Some(failed_id) = failed_slot
        && let Some(live) = state.slots.get(&failed_id)
    {
        state.last_error = slot_failure_message(live, player, asset_server)
            .or_else(|| Some(format!("Failed to play `{}`", live.clip_path)));
    }
    if !ops.is_empty() {
        visuals_dirty = true;
        apply_media_ops(
            &mut state,
            ops,
            &mut commands,
            asset_server,
            player,
            target.paused,
        );
    }

    // Also catch runtime decode failures on the currently presented slot.
    if let Some(curr_id) = state.machine.sample().incoming
        && let Some(live) = state.slots.get(&curr_id)
        && let Some(err) = slot_failure_message(live, player, asset_server)
    {
        state.last_error = Some(err);
    }

    // 11. Update `VideoWorldView` quads (including smooth crossfade opacities & framing).
    let sample = state.machine.sample();
    let effective_source = if source_size.x > 0 && source_size.y > 0 {
        source_size
    } else {
        target_size
    };
    let out_tf = compute_video_quad_transform(
        target_size,
        effective_source,
        doc.video.scale,
        doc.video.offset,
        OUTGOING_VIEW_Z,
    );
    let in_tf = compute_video_quad_transform(
        target_size,
        effective_source,
        doc.video.scale,
        doc.video.offset,
        INCOMING_VIEW_Z,
    );

    let state_ref = &mut *state;
    if let Some(rig) = state_ref.rig.as_mut() {
        let slots_ref = &state_ref.slots;
        if let Ok(mut tf) = queries.views.get_mut(rig.outgoing_view)
            && *tf != out_tf
        {
            *tf = out_tf;
            visuals_dirty = true;
        }
        if let Ok(mut tf) = queries.views.get_mut(rig.incoming_view)
            && *tf != in_tf
        {
            *tf = in_tf;
            visuals_dirty = true;
        }

        let quad_size = rig.target_size.as_vec2().max(Vec2::ONE);
        let (out_alpha, in_alpha) = match sample.crossfade {
            Some(t) => ((1.0 - t).clamp(0.0, 1.0), t.clamp(0.0, 1.0)),
            None => (0.0, 1.0),
        };

        if let Some(out_slot) = sample.outgoing
            && let Some(live) = slots_ref.get(&out_slot)
        {
            let desired = AppliedViewState {
                playback: live.playback,
                size: quad_size,
                opacity: out_alpha,
            };
            if rig.last_outgoing != Some(desired)
                && let Ok(mut view) = VideoWorldView::new(live.playback, quad_size)
            {
                let _ = view.set_opacity(out_alpha);
                commands
                    .entity(rig.outgoing_view)
                    .try_insert((view, Visibility::Visible));
                rig.last_outgoing = Some(desired);
                visuals_dirty = true;
            }
        } else if rig.last_outgoing.take().is_some() {
            commands
                .entity(rig.outgoing_view)
                .try_remove::<VideoWorldView>()
                .try_insert(Visibility::Hidden);
            visuals_dirty = true;
        }

        if let Some(in_slot) = sample.incoming
            && let Some(live) = slots_ref.get(&in_slot)
        {
            let desired = AppliedViewState {
                playback: live.playback,
                size: quad_size,
                opacity: in_alpha,
            };
            if rig.last_incoming != Some(desired)
                && let Ok(mut view) = VideoWorldView::new(live.playback, quad_size)
            {
                let _ = view.set_opacity(in_alpha);
                commands
                    .entity(rig.incoming_view)
                    .try_insert((view, Visibility::Visible));
                rig.last_incoming = Some(desired);
                visuals_dirty = true;
            }
        } else if rig.last_incoming.take().is_some() {
            commands
                .entity(rig.incoming_view)
                .try_remove::<VideoWorldView>()
                .try_insert(Visibility::Hidden);
            visuals_dirty = true;
        }
    }

    if visuals_dirty {
        state.redraw_countdown = state.redraw_countdown.max(2);
    }

    // 12. Publish `VideoCharacterPreviewOutput` and schedule redraws only while needed.
    let any_loading = state.slots.values().any(|live| {
        matches!(player.state(live.playback), Some(VideoPlaybackState::Loading))
            || (!live.first_frame.uploaded()
                && has_gpu
                && slot_failure_message(live, player, asset_server).is_none())
    });
    let any_playing = !target.paused
        && state.slots.values().any(|live| {
            live.started_by_machine
                && matches!(player.state(live.playback), Some(VideoPlaybackState::Playing))
        });

    let active_clip = sample
        .incoming
        .and_then(|slot| state.slots.get(&slot))
        .map(|live| live.clip_path.clone())
        .or_else(|| Some(resolved.clip_path.clone()));

    if state.machine.has_presented_frame() {
        if let Some(rig) = state.rig.as_ref() {
            output.handle = Some(rig.target_image.clone());
            output.size = rig.target_size;
            output.source_size = effective_source;
        }
        output.active_clip = active_clip;
        output.playing = any_playing;
        output.status = state.last_error.clone();
    } else {
        output.handle = None;
        output.size = UVec2::ZERO;
        output.source_size = UVec2::ZERO;
        output.active_clip = active_clip;
        output.playing = false;
        output.status = state
            .last_error
            .clone()
            .or_else(|| Some(format!("Loading `{}`...", resolved.clip_path)));
    }

    let needs_redraw = any_playing
        || any_loading
        || (!target.paused && state.machine.is_transitioning())
        || state.redraw_countdown > 0;
    if state.redraw_countdown > 0 {
        state.redraw_countdown -= 1;
    }
    if needs_redraw {
        redraw.write(RequestRedraw);
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::character_doc::CharacterMotionDoc;

    fn sample_holo_doc() -> CharacterDocument {
        let mut doc = CharacterDocument::new_with_kind("holo", ActorKind::Video);
        doc.video.scale = 1.0;
        doc.video.size = Some([480.0, 640.0]);
        doc.default_motion = Some("idle_front".into());
        doc.default_fade_ms = Some(180);
        doc.motions.insert(
            "idle_front".into(),
            CharacterMotionDoc {
                clip: "movies/holo_idle_front.webma".into(),
                looped: true,
                speed: 1.0,
                ..default()
            },
        );
        doc.motions.insert(
            "idle_side".into(),
            CharacterMotionDoc {
                clip: "movie/holo_idle_side".into(),
                looped: true,
                speed: 1.0,
                layout: None,
                ..default()
            },
        );
        doc.motions.insert(
            "pulse".into(),
            CharacterMotionDoc {
                clip: "movies/holo_pulse.webma".into(),
                looped: false,
                speed: 1.25,
                layout: Some("horizontal".into()),
                ..default()
            },
        );
        doc.video.poses.insert(
            "front".into(),
            CharacterVideoPoseDoc {
                slot: Some("angle".into()),
                clip: None,
                motion: Some("idle_front".into()),
            },
        );
        doc.video.poses.insert(
            "side".into(),
            CharacterVideoPoseDoc {
                slot: Some("angle".into()),
                clip: None,
                motion: Some("idle_side".into()),
            },
        );
        doc.video.poses.insert(
            "special_clip".into(),
            CharacterVideoPoseDoc {
                slot: None,
                clip: Some("movie/holo_special".into()),
                motion: None,
            },
        );
        doc.transitions.push(CharacterTransitionDoc {
            from: "*".into(),
            to: "idle_side".into(),
            clip: "movies/holo_any_to_side.webma".into(),
            entry_fade_ms: Some(120),
            exit_fade_ms: Some(40),
        });
        doc.transitions.push(CharacterTransitionDoc {
            from: "idle_front".into(),
            to: "idle_side".into(),
            clip: "movies/holo_turn_front_to_side.webma".into(),
            entry_fade_ms: Some(80),
            exit_fade_ms: None,
        });
        doc.transitions.push(CharacterTransitionDoc {
            from: "idle_side".into(),
            to: "*".into(),
            clip: "movies/holo_side_to_any.webma".into(),
            entry_fade_ms: None,
            exit_fade_ms: Some(50),
        });
        doc
    }

    #[test]
    fn resolves_motion_pose_default_and_movie_catalog_clips() {
        let doc = sample_holo_doc();
        let mut movies = MovieLookupCache::default();
        movies.insert_for_test(
            "movie/holo_idle_side",
            "movies/holo_idle_side.webma",
            AlphaLayout::Horizontal,
        );
        movies.insert_for_test(
            "movie/holo_special",
            "movies/holo_special.webma",
            AlphaLayout::Vertical,
        );

        // 1. Default motion when nothing is selected.
        let def = resolve_video_motion(&doc, None, &[], &movies).expect("default motion");
        assert_eq!(def.motion_id, "idle_front");
        assert_eq!(def.clip_path, "movies/holo_idle_front.webma");
        assert_eq!(def.layout, AlphaLayout::Vertical);
        assert!(def.looped);

        // 2. Video pose mapping to motion ID + MovieCatalog resolution + catalog layout.
        let pose_side = resolve_video_motion(
            &doc,
            None,
            &["front".into(), "side".into()],
            &movies,
        )
        .expect("pose side");
        assert_eq!(pose_side.motion_id, "idle_side");
        assert_eq!(pose_side.clip_path, "movies/holo_idle_side.webma");
        assert_eq!(pose_side.layout, AlphaLayout::Horizontal);
        assert!(pose_side.looped);

        // 3. Direct clip pose overrides earlier motion pose.
        let pose_clip = resolve_video_motion(
            &doc,
            None,
            &["side".into(), "special_clip".into()],
            &movies,
        )
        .expect("direct clip pose");
        assert_eq!(pose_clip.motion_id, "special_clip");
        assert_eq!(pose_clip.clip_path, "movies/holo_special.webma");
        assert!(pose_clip.looped);

        // 4. Explicit selected_motion overrides poses and applies explicit AlphaLayout override.
        let explicit = resolve_video_motion(
            &doc,
            Some("pulse"),
            &["side".into()],
            &movies,
        )
        .expect("explicit pulse");
        assert_eq!(explicit.motion_id, "pulse");
        assert_eq!(explicit.clip_path, "movies/holo_pulse.webma");
        assert_eq!(explicit.layout, AlphaLayout::Horizontal);
        assert!(!explicit.looped);
        assert!((explicit.speed - 1.25).abs() < 1e-5);
    }

    #[test]
    fn transition_matching_prefers_exact_over_wildcard_and_falls_back_to_crossfade() {
        let doc = sample_holo_doc();
        let movies = MovieLookupCache::default();

        // Exact match beats earlier wildcard `(* -> idle_side)`.
        let exact = resolve_transition_spec(&doc, "idle_front", "idle_side", &movies)
            .expect("exact transition");
        assert_eq!(exact.clip_path, "movies/holo_turn_front_to_side.webma");
        assert_eq!(exact.entry_fade, Duration::from_millis(80));
        assert_eq!(exact.exit_fade, Duration::ZERO);

        // Wildcard `(* -> idle_side)` matches when `from` has no exact rule.
        let wild_to = resolve_transition_spec(&doc, "pulse", "idle_side", &movies)
            .expect("wildcard to transition");
        assert_eq!(wild_to.clip_path, "movies/holo_any_to_side.webma");
        assert_eq!(wild_to.entry_fade, Duration::from_millis(120));
        assert_eq!(wild_to.exit_fade, Duration::from_millis(40));

        // Wildcard `(idle_side -> *)` matches when leaving `idle_side`.
        let wild_from = resolve_transition_spec(&doc, "idle_side", "pulse", &movies)
            .expect("wildcard from transition");
        assert_eq!(wild_from.clip_path, "movies/holo_side_to_any.webma");
        assert_eq!(wild_from.entry_fade, DEFAULT_VIDEO_ENTRY_FADE);
        assert_eq!(wild_from.exit_fade, Duration::from_millis(50));

        // Unmatched pair returns None -> crossfade fallback uses `doc.default_fade_ms`.
        assert!(resolve_transition_spec(&doc, "idle_front", "pulse", &movies).is_none());
        assert_eq!(default_fade_duration(&doc), Duration::from_millis(180));
    }

    #[test]
    fn target_sizing_prefers_explicit_size_and_clamps_large_decoded_frames_preserving_aspect() {
        // Explicit size wins over decoded display size.
        let (target, source) =
            compute_preview_target_size(Some([480.0, 640.0]), Some(UVec2::new(1920, 1080)));
        assert_eq!(target, UVec2::new(480, 640));
        assert_eq!(source, UVec2::new(480, 640));

        // Decoded size below MAX_PREVIEW_DIM passes through untouched.
        let (target, source) = compute_preview_target_size(None, Some(UVec2::new(720, 960)));
        assert_eq!(target, UVec2::new(720, 960));
        assert_eq!(source, UVec2::new(720, 960));

        // Large decoded HD video clamps proportionally to MAX_PREVIEW_DIM (1400).
        let (target, source) = compute_preview_target_size(None, Some(UVec2::new(1920, 1080)));
        assert_eq!(source, UVec2::new(1920, 1080));
        assert_eq!(target.x, MAX_PREVIEW_DIM);
        assert_eq!(target.y, 788);

        // Fallback before first asset loads.
        let (target, source) = compute_preview_target_size(None, None);
        assert_eq!(target, DEFAULT_VIDEO_PREVIEW_SIZE);
        assert_eq!(source, UVec2::ZERO);
    }

    #[test]
    fn transition_machine_gates_first_frame_and_runs_bridge_and_crossfade() {
        let mut machine = PreviewVideoMachine::default();
        let mut ops = Vec::new();
        let mut ready = HashSet::new();
        let mut finished = HashSet::new();

        let idle_front = ResolvedVideoMotion {
            motion_id: "idle_front".into(),
            clip_path: "movies/holo_idle_front.webma".into(),
            layout: AlphaLayout::Vertical,
            looped: true,
            speed: 1.0,
        };
        let idle_side = ResolvedVideoMotion {
            motion_id: "idle_side".into(),
            clip_path: "movies/holo_idle_side.webma".into(),
            layout: AlphaLayout::Vertical,
            looped: true,
            speed: 1.0,
        };

        // Initial load: stays unpresented until Frame 0 is ready.
        machine.request_motion(
            idle_front,
            None,
            DEFAULT_VIDEO_FALLBACK_FADE,
            None,
            &mut ops,
        );
        let slot_front = match ops.pop().expect("open front") {
            PreviewMediaOp::OpenPaused { slot, .. } => slot,
            other => panic!("unexpected op {other:?}"),
        };
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert!(!machine.has_presented_frame());

        ready.insert(slot_front);
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert_eq!(ops, vec![PreviewMediaOp::Resume(slot_front)]);
        assert_eq!(machine.sample().incoming, Some(slot_front));
        ops.clear();

        // Bridge transition `idle_front -> turn -> idle_side`.
        machine.request_motion(
            idle_side,
            None,
            DEFAULT_VIDEO_FALLBACK_FADE,
            Some(ResolvedTransition {
                clip_path: "movies/holo_turn_front_to_side.webma".into(),
                layout: AlphaLayout::Vertical,
                entry_fade: Duration::from_millis(80),
                exit_fade: Duration::ZERO,
            }),
            &mut ops,
        );
        assert_eq!(ops.len(), 2);
        let (slot_turn, slot_side) = match (&ops[0], &ops[1]) {
            (
                PreviewMediaOp::OpenPaused { slot: t, hold_frame: true, looped: false, .. },
                PreviewMediaOp::OpenPaused { slot: b, looped: true, .. },
            ) => (*t, *b),
            other => panic!("unexpected ops {other:?}"),
        };
        ops.clear();

        // While turn clip is still decoding Frame 0, front clip stays visible with zero blank flash.
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert_eq!(machine.sample().incoming, Some(slot_front));
        assert_eq!(machine.sample().outgoing, None);

        // Turn Frame 0 ready -> starts 80ms crossfade from front to turn.
        ready.insert(slot_turn);
        ready.insert(slot_side);
        machine.tick(
            Duration::ZERO,
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert_eq!(ops, vec![PreviewMediaOp::Resume(slot_turn)]);
        assert_eq!(machine.sample().outgoing, Some(slot_front));
        assert_eq!(machine.sample().incoming, Some(slot_turn));
        ops.clear();

        // Mid-fade at 40ms.
        machine.tick(
            Duration::from_millis(40),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert!((machine.sample().crossfade.unwrap() - 0.5).abs() < 1e-4);

        // Finish entry fade at 80ms -> front released.
        machine.tick(
            Duration::from_millis(40),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert_eq!(ops, vec![PreviewMediaOp::Release(slot_front)]);
        assert_eq!(machine.sample().incoming, Some(slot_turn));
        assert_eq!(machine.sample().outgoing, None);
        ops.clear();

        // Turn finishes -> seamless handoff to pre-decoded side clip.
        finished.insert(slot_turn);
        machine.tick(
            Duration::from_millis(16),
            |s| ready.contains(&s),
            |s| finished.contains(&s),
            |_| false,
            &mut ops,
        );
        assert_eq!(
            ops,
            vec![
                PreviewMediaOp::Resume(slot_side),
                PreviewMediaOp::Release(slot_turn),
            ]
        );
        assert_eq!(machine.sample().incoming, Some(slot_side));
        assert_eq!(machine.sample().outgoing, None);
    }

    #[test]
    fn parses_movie_descriptor_with_relative_path_and_layout() {
        let (name, entry) = parse_movie_descriptor(
            "movies/actors/holo_idle.movie.hson",
            ".{ name: \"movie/holo_idle\", video: \"../clips/holo_idle.webma\", layout: \"horizontal\" }",
        )
        .expect("parsed movie descriptor");
        assert_eq!(name, "movie/holo_idle");
        assert_eq!(entry.vfs_path, "movies/clips/holo_idle.webma");
        assert_eq!(entry.layout, AlphaLayout::Horizontal);
    }
}
