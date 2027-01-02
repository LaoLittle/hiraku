//! Always-on-top native window-DPI Viewport Gizmo overlay, 2D + 3D perspective gizmo math,
//! and Pre-Play / Paused Edit Mode manipulation for `hiraku_editor`.
//!
//! Architecture ("Frame rendered by Engine, Manipulation layer owned by Editor"):
//! - The Engine evaluates the live scene, publishes `StageInspectSnapshot`, answers `PickAt`
//!   queries, and applies non-destructive `StageEditCommand` overrides while paused.
//! - The Editor renders crisp vector handles, rotated bounding boxes, `Shift` snap guides,
//!   and 3D perspective axes / rotation rings directly in Bevy UI at native window DPI above
//!   `GameViewportImage` (never baked into the game canvas or `save_preview`, and visible even
//!   when an actor extends outside the `[0..1]` canvas rect into letterbox margins).

use std::collections::HashSet;

use bevy::{
    clipboard::Clipboard,
    ecs::system::SystemParam,
    feathers::constants::fonts,
    input_focus::InputFocus,
    picking::cursor::EntityCursor,
    prelude::*,
    text::{EditableText, FontSourceTemplate},
    ui::UiGlobalTransform,
    window::{RequestRedraw, SystemCursorIcon},
};
use hiraku_engine::{
    HirakuCanvas,
    input::{HirakuPointerInput, HirakuPointerPhase},
    runtime_control::RuntimeControlStatus,
    stage_inspect::{
        StageCamera3dSnapshot, StageEditCommand, StageInspectElement, StageInspectSnapshot,
        StageInspectTarget, StagePickResult,
    },
};

use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::EditorProject;
use crate::theme::{ThemeLockedColor, colors};
use crate::ui::gizmo_writeback::{
    GizmoSourceProvenance, GizmoTransform2d, GizmoTransform3d, GizmoWritebackPlan,
    GizmoWritebackTarget, ProjectGizmoCache, StageHsonTarget, analyze_gizmo_source_with_cache,
    apply_stage_hson_transform, commit_gizmo_plan, format_3d_placement_snippet,
    insert_gizmo_override_at_line, insert_gizmo_override_command,
};
use crate::ui::multi_window::{DetachablePanel, PanelWindowQuery};
use crate::ui::script_editor::{CodeEditorSurface, ScriptEditorState};
use crate::ui::start_screen::AppViewMode;
use crate::ui::toolbar::PreviewLaunchRequest;
use crate::ui::viewport::{
    GameViewportFrame, GameViewportImage, ViewportPlaybackState, ViewportPointerTracker,
    ViewportSeekFreezeState, ViewportSyncSet, to_hiraku_pointer_id,
};

// ---------------------------------------------------------------------------
// Constants & Palette (ThemeLockedColor so gizmo hues stay crisp in Dark/Bright)
// ---------------------------------------------------------------------------

const MAX_GIZMO_LINES: usize = 108;
const MAX_GIZMO_MARKERS: usize = 16;

const GIZMO_CYAN: Color = Color::srgba(0.24, 0.78, 0.98, 0.96);
const GIZMO_CYAN_SOFT: Color = Color::srgba(0.24, 0.78, 0.98, 0.55);
const GIZMO_SNAP_GUIDE: Color = Color::srgba(0.18, 0.92, 0.98, 0.88);
const GIZMO_SNAP_AXIS: Color = Color::srgba(0.98, 0.74, 0.24, 0.78);
const GIZMO_AXIS_X: Color = Color::srgba(0.95, 0.30, 0.34, 0.96);
const GIZMO_AXIS_Y: Color = Color::srgba(0.34, 0.88, 0.44, 0.96);
const GIZMO_AXIS_Z: Color = Color::srgba(0.32, 0.58, 0.98, 0.96);
const GIZMO_PLANE_XZ: Color = Color::srgba(0.96, 0.80, 0.26, 0.88);
const GIZMO_HIGHLIGHT: Color = Color::srgba(1.0, 0.92, 0.38, 1.0);
const GIZMO_HANDLE_FILL: Color = Color::srgba(0.97, 0.98, 1.0, 0.98);
const GIZMO_DARK_BACKDROP: Color = Color::srgba(0.06, 0.07, 0.09, 0.92);

const ROTATE_STEM_LEN_PX: f32 = 26.0;
const CORNER_HIT_RADIUS_PX: f32 = 10.5;
const KNOB_HIT_RADIUS_PX: f32 = 11.5;
const AXIS_HIT_RADIUS_PX: f32 = 10.0;
const RING_SEGMENTS_PER_AXIS: usize = 24;
const CENTER_SNAP_THRESHOLD_UV: f32 = 0.025;

// ---------------------------------------------------------------------------
// Public Tool & State Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GizmoToolMode {
    /// Unified Move / Transform tool (`W`): 2D interior drag moves, corners scale, top knob rotates;
    /// 3D renders XYZ translation arrows + XZ ground plane quad.
    #[default]
    Transform,
    /// Rotation tool (`E`): 2D rotation knob / ring drag; 3D perspective X/Y/Z rotation rings.
    Rotate,
    /// Scale tool (`R`): 2D corner / uniform scale drag; 3D X/Y/Z axis + uniform scale handles.
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GizmoCorner2d {
    TopLeft = 0,
    TopRight = 1,
    BottomRight = 2,
    BottomLeft = 3,
}

impl GizmoCorner2d {
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomRight,
        Self::BottomLeft,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GizmoAxis3d {
    X = 0,
    Y = 1,
    Z = 2,
}

impl GizmoAxis3d {
    pub const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    pub fn unit_vec(self) -> Vec3 {
        match self {
            Self::X => Vec3::X,
            Self::Y => Vec3::Y,
            Self::Z => Vec3::Z,
        }
    }

    pub fn color(self) -> Color {
        match self {
            Self::X => GIZMO_AXIS_X,
            Self::Y => GIZMO_AXIS_Y,
            Self::Z => GIZMO_AXIS_Z,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GizmoHandleKind {
    Move2d,
    ScaleCorner2d(GizmoCorner2d),
    ScaleUniform2d,
    Rotate2d,
    MoveAxis3d(GizmoAxis3d),
    MovePlaneXz3d,
    RotateAxis3d(GizmoAxis3d),
    ScaleAxis3d(GizmoAxis3d),
    ScaleUniform3d,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SnapGuideLine {
    Vertical { x_uv: f32, is_center: bool },
    Horizontal { y_uv: f32, is_center: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snap2dResult {
    pub uv: Vec2,
    pub guides: Vec<SnapGuideLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Live2dOverride {
    pub target: StageInspectTarget,
    pub position_norm: [f32; 2],
    pub pivot_uv: [f32; 2],
    pub bounds_uv: [f32; 4],
    pub scale: f32,
    pub rotation_deg: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Live3dOverride {
    pub target: StageInspectTarget,
    pub world_pos: [f32; 3],
    pub world_rot_quat: [f32; 4],
    pub world_scale: [f32; 3],
}

#[derive(Clone, Debug)]
pub struct ActiveGizmoDrag {
    pub target: StageInspectTarget,
    pub handle: GizmoHandleKind,
    pub start_cursor_frame: Vec2,
    pub last_cursor_frame: Vec2,
    pub moved: bool,
    // 2D baseline at drag start
    pub start_pos_norm: Vec2,
    pub start_pivot_uv: Vec2,
    pub start_bounds_uv: [f32; 4],
    pub start_scale_2d: f32,
    pub start_rot_deg_2d: f32,
    pub start_pivot_dist_px: f32,
    pub start_angle_screen_rad: f32,
    pub start_2d_inv_basis: Option<[[f32; 2]; 2]>,
    // 3D baseline at drag start
    pub start_world_pos: Vec3,
    pub start_world_rot: Quat,
    pub start_world_scale: Vec3,
    pub start_axis_param: f32,
    pub start_plane_hit: Vec3,
    pub start_ray: Option<WorldRay3d>,
    pub start_gizmo_scale_3d: f32,
    /// World-space offset from the element's true `world_pos` to the point where its 3D handles are
    /// anchored (non-zero for the active `StageCamera`, whose eye cannot be projected through its
    /// own view). Drag math runs at the anchor; write-back subtracts this offset again.
    pub pivot_offset_3d: Vec3,
    /// Camera snapshot frozen at drag start for targets that move the viewing camera itself
    /// (`StageCamera`), so ray math never feeds back through the camera being dragged.
    pub drag_camera_3d: Option<StageCamera3dSnapshot>,
}

#[derive(Resource)]
pub struct ViewportGizmoState {
    pub enabled: bool,
    pub tool: GizmoToolMode,
    pub show_3d_grid: bool,
    /// Automatically commits static 2D `.hks` gizmo drags into in-memory `.hks` undo buffers on release.
    pub auto_apply: bool,
    /// Whether 3D `.stage.hson` drags auto-commit on release (`false` by default so 3D edits require
    /// explicit **Apply** into the Undo-backed in-memory HSON buffer and NEVER silently touch disk).
    pub auto_apply_3d: bool,
    pub selected: Option<StageInspectTarget>,
    pub pending_pick_request_id: Option<u64>,
    pub next_request_id: u64,
    pub hovered_handle: Option<GizmoHandleKind>,
    pub active_drag: Option<ActiveGizmoDrag>,
    pub active_snap_guides: Vec<SnapGuideLine>,
    pub live_2d: Option<Live2dOverride>,
    pub live_3d: Option<Live3dOverride>,
    pub dirty_unapplied: bool,
    pub pending_runtime_sync: bool,
    pub last_observed_paused: bool,
    pub last_observed_content_rev: u64,
    pub last_observed_project_root: Option<std::path::PathBuf>,
    /// Exact `EditorProject::content_revision` produced by Gizmo's own most recent source commit
    /// so ONLY that revision is ignored by external-change detection and an immediate `Cmd+Z` Undo
    /// triggers full Viewport override clear + runtime overlay hot-sync.
    pub last_self_authored_revision: Option<u64>,
    pub last_sent_3d_flags: (bool, bool),
    pub invalidated_spans: HashSet<(String, usize)>,
}

impl Default for ViewportGizmoState {
    fn default() -> Self {
        Self {
            enabled: true,
            tool: GizmoToolMode::Transform,
            show_3d_grid: false,
            auto_apply: true,
            auto_apply_3d: false,
            selected: None,
            pending_pick_request_id: None,
            next_request_id: 1,
            hovered_handle: None,
            active_drag: None,
            active_snap_guides: Vec::new(),
            live_2d: None,
            live_3d: None,
            dirty_unapplied: false,
            pending_runtime_sync: false,
            last_observed_paused: true,
            last_observed_content_rev: 0,
            last_observed_project_root: None,
            last_self_authored_revision: None,
            last_sent_3d_flags: (false, false),
            invalidated_spans: HashSet::new(),
        }
    }
}

impl ViewportGizmoState {
    pub fn reset_transient_for_launch(&mut self) {
        self.active_drag = None;
        self.active_snap_guides.clear();
        self.hovered_handle = None;
        self.pending_pick_request_id = None;
        self.live_2d = None;
        self.live_3d = None;
        self.dirty_unapplied = false;
        self.pending_runtime_sync = false;
        self.invalidated_spans.clear();
    }

    pub fn clear_for_play(&mut self) {
        self.reset_transient_for_launch();
        self.selected = None;
        self.last_self_authored_revision = None;
    }

    pub fn reset_for_project_switch(
        &mut self,
        project_root: std::path::PathBuf,
        content_revision: u64,
        paused: bool,
    ) {
        self.clear_for_play();
        self.last_observed_project_root = Some(project_root);
        self.last_observed_content_rev = content_revision;
        self.last_observed_paused = paused;
        self.last_self_authored_revision = None;
    }
}

/// Returns `true` when the paused runtime has settled on an explicit interactive `ScreenUi`
/// (`active_modal_ui` or `has_interactive_screen`, such as a Title Screen, Language Selection
/// dialog, Settings/Load menu, Choice prompt, or interactive HUD — **even when** a background
/// image, hidden actors, or 3D stage elements exist behind it!).
///
/// Empty settled non-UI story scenes (`!active_modal_ui && !has_interactive_screen`) are NEVER
/// classified as interactive UI screens so clicking them while paused with Gizmo disabled never
/// unexpectedly unpauses playback.
pub fn is_paused_interactive_ui_screen(
    snapshot: Option<&StageInspectSnapshot>,
    status: Option<&RuntimeControlStatus>,
) -> bool {
    let runtime_settled = status.is_some_and(|s| {
        s.ready
            && !s.switch_failed
            && !s.settling
            && !s.seeking
            && !matches!(
                s.restart,
                hiraku_engine::runtime_control::RestartState::Compiling
                    | hiraku_engine::runtime_control::RestartState::Applying
            )
    });
    if !runtime_settled {
        return false;
    }
    snapshot.is_some_and(|snap| {
        snap.revision > 0 && (snap.active_modal_ui || snap.has_interactive_screen)
    })
}

/// Returns `true` when the paused Viewport Gizmo layer should intercept canvas pointer input
/// for 2D/3D stage picking and handle manipulation.
///
/// - When an active modal UI (`active_modal_ui`) is settled on screen, pointer input ALWAYS passes
///   through to `GameViewportImage` so modal/title UI buttons respond immediately on the first click.
/// - When a non-modal interactive screen (`has_interactive_screen`) is settled on screen, pointer
///   input ALSO passes through unless Gizmo currently has an active drag or an explicitly selected
///   live stage element whose handles are being manipulated (and clicks missing that handle/element
///   still pass straight through to the interactive UI!).
pub fn gizmo_captures_viewport_pointer(
    playback: &ViewportPlaybackState,
    gizmo: Option<&ViewportGizmoState>,
    snapshot: Option<&StageInspectSnapshot>,
    status: Option<&RuntimeControlStatus>,
) -> bool {
    if !playback.paused || !gizmo.is_none_or(|g| g.enabled) {
        return false;
    }
    if !is_paused_interactive_ui_screen(snapshot, status) {
        return true;
    }
    let Some(snap) = snapshot else {
        return false;
    };
    if snap.active_modal_ui {
        return false;
    }
    // Non-modal `has_interactive_screen`: only keep the Gizmo surface active while a concrete
    // stage element is selected or actively being dragged (missing clicks pass through in
    // `on_gizmo_surface_press`).
    gizmo.is_some_and(|g| {
        g.active_drag.is_some() || find_selected_element(snap, g.selected.as_ref()).is_some()
    })
}

// ---------------------------------------------------------------------------
// Section 2: Pure 2D & 3D Perspective Gizmo Math + Hit-Testing
// ---------------------------------------------------------------------------

/// Maps between normalized `[0..1]` top-left game canvas UV coordinates (including off-canvas
/// values `< 0.0` or `> 1.0`) and `GameViewportFrame` local logical window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasViewportMapping {
    pub canvas_offset: Vec2,
    pub canvas_size: Vec2,
    pub frame_size: Vec2,
}

impl CanvasViewportMapping {
    /// Computes the centered letterboxed/pillarboxed canvas rect inside `frame_size` with uniform
    /// `padding` on each side (matching `sync_canvas_image_and_aspect` in `viewport.rs`).
    pub fn from_frame_and_resolution(frame_size: Vec2, padding: f32, canvas_res: UVec2) -> Self {
        let avail = (frame_size - Vec2::splat(padding * 2.0)).max(Vec2::ONE);
        let aspect = (canvas_res.x.max(1) as f32) / (canvas_res.y.max(1) as f32);
        let (w, h) = if avail.x / avail.y > aspect {
            (avail.y * aspect, avail.y)
        } else {
            (avail.x, avail.x / aspect)
        };
        let canvas_size = Vec2::new(w.floor().max(1.0), h.floor().max(1.0));
        let canvas_offset = (frame_size - canvas_size) * 0.5;
        Self {
            canvas_offset,
            canvas_size,
            frame_size,
        }
    }

    /// Builds exact sub-pixel mapping directly from live `GameViewportFrame` and `GameViewportImage`
    /// layout nodes.
    pub fn from_computed_nodes(
        frame_comp: &ComputedNode,
        frame_tf: &UiGlobalTransform,
        img_comp: &ComputedNode,
        img_tf: &UiGlobalTransform,
    ) -> Option<Self> {
        let f_inv = frame_comp.inverse_scale_factor();
        let frame_size = frame_comp.size() * f_inv;
        let i_inv = img_comp.inverse_scale_factor();
        let canvas_size = img_comp.size() * i_inv;
        if frame_size.x <= 1.0 || frame_size.y <= 1.0 || canvas_size.x <= 1.0 || canvas_size.y <= 1.0
        {
            return None;
        }
        let (_, _, f_center) = frame_tf.to_scale_angle_translation();
        let (_, _, i_center) = img_tf.to_scale_angle_translation();
        let frame_tl = f_center * f_inv - frame_size * 0.5;
        let img_tl = i_center * i_inv - canvas_size * 0.5;
        Some(Self {
            canvas_offset: img_tl - frame_tl,
            canvas_size,
            frame_size,
        })
    }

    /// Converts canvas UV (unclamped: negative or `> 1.0` off-canvas coordinates are preserved!)
    /// into `GameViewportFrame`-local logical pixels.
    #[inline]
    pub fn uv_to_frame(&self, uv: Vec2) -> Vec2 {
        self.canvas_offset + uv * self.canvas_size
    }

    /// Converts `GameViewportFrame`-local logical pixels into unclamped canvas UV.
    #[inline]
    pub fn frame_to_uv(&self, frame_pt: Vec2) -> Vec2 {
        (frame_pt - self.canvas_offset) / self.canvas_size.max(Vec2::splat(1e-5))
    }

    /// Converts screen/window cursor coordinates into `GameViewportFrame`-local logical pixels.
    pub fn screen_to_frame(
        screen_pos: Vec2,
        frame_comp: &ComputedNode,
        frame_tf: &UiGlobalTransform,
    ) -> Option<Vec2> {
        let inv = frame_comp.inverse_scale_factor();
        let size = frame_comp.size() * inv;
        if size.x <= 1.0 || size.y <= 1.0 {
            return None;
        }
        let (_, _, center) = frame_tf.to_scale_angle_translation();
        let top_left = center * inv - size * 0.5;
        Some(screen_pos - top_left)
    }

    #[inline]
    pub fn is_uv_on_canvas(uv: Vec2) -> bool {
        uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0
    }
}

/// Oriented 2D gizmo geometry in isotropic `GameViewportFrame` logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Gizmo2dLayout {
    /// Rotated corners `[TopLeft, TopRight, BottomRight, BottomLeft]` in frame logical pixels.
    pub corners: [Vec2; 4],
    pub top_midpoint: Vec2,
    pub rotate_knob_pos: Vec2,
    pub pivot_pos: Vec2,
    pub box_center: Vec2,
    pub screen_angle_rad: f32,
}

impl Gizmo2dLayout {
    /// Builds the 2D oriented selection quad and handle coordinates from normalized `[min_x, min_y, max_x, max_y]`
    /// unrotated bounds, `pivot_uv`, and Hiraku's `rotation_deg` (`+deg` = Bevy 2D `+Z` counter-clockwise).
    pub fn build(
        mapping: &CanvasViewportMapping,
        unrotated_bounds_uv: [f32; 4],
        pivot_uv: Vec2,
        rotation_deg: f32,
    ) -> Self {
        let pivot_frame = mapping.uv_to_frame(pivot_uv);
        let mut min_f = mapping.uv_to_frame(Vec2::new(
            unrotated_bounds_uv[0].min(unrotated_bounds_uv[2]),
            unrotated_bounds_uv[1].min(unrotated_bounds_uv[3]),
        ));
        let mut max_f = mapping.uv_to_frame(Vec2::new(
            unrotated_bounds_uv[0].max(unrotated_bounds_uv[2]),
            unrotated_bounds_uv[1].max(unrotated_bounds_uv[3]),
        ));
        // Enforce a minimum 24x24px handle frame so zero-area or tiny elements stay easy to grab.
        if (max_f.x - min_f.x) < 24.0 {
            let cx = (min_f.x + max_f.x) * 0.5;
            min_f.x = cx - 12.0;
            max_f.x = cx + 12.0;
        }
        if (max_f.y - min_f.y) < 24.0 {
            let cy = (min_f.y + max_f.y) * 0.5;
            min_f.y = cy - 12.0;
            max_f.y = cy + 12.0;
        }

        // Hiraku 2D world uses `+Y` up (`Quat::from_rotation_z(+deg)` = counter-clockwise on screen);
        // in UI screen space (`+Y` down), counter-clockwise is `-rotation_deg.to_radians()`.
        let screen_angle_rad = -rotation_deg.to_radians();
        let rot = Rot2::radians(screen_angle_rad);
        let rotate_pt = |p: Vec2| -> Vec2 { pivot_frame + rot * (p - pivot_frame) };

        let corners = [
            rotate_pt(Vec2::new(min_f.x, min_f.y)),
            rotate_pt(Vec2::new(max_f.x, min_f.y)),
            rotate_pt(Vec2::new(max_f.x, max_f.y)),
            rotate_pt(Vec2::new(min_f.x, max_f.y)),
        ];
        let top_midpoint = (corners[0] + corners[1]) * 0.5;
        let outward_up = rot * Vec2::new(0.0, -1.0);
        let rotate_knob_pos = top_midpoint + outward_up * ROTATE_STEM_LEN_PX;
        let box_center = (corners[0] + corners[2]) * 0.5;

        Self {
            corners,
            top_midpoint,
            rotate_knob_pos,
            pivot_pos: pivot_frame,
            box_center,
            screen_angle_rad,
        }
    }

    /// Always-on-top X-Ray handle hit-test in `GameViewportFrame` logical pixels.
    pub fn hit_test(&self, cursor_frame: Vec2, tool: GizmoToolMode) -> Option<GizmoHandleKind> {
        // 1. Rotation knob (active in unified Transform and Rotate modes)
        if matches!(tool, GizmoToolMode::Transform | GizmoToolMode::Rotate)
            && cursor_frame.distance(self.rotate_knob_pos) <= KNOB_HIT_RADIUS_PX
        {
            return Some(GizmoHandleKind::Rotate2d);
        }

        // 2. 4 Corner scale handles (active in unified Transform and Scale modes)
        if matches!(tool, GizmoToolMode::Transform | GizmoToolMode::Scale) {
            let mut best: Option<(GizmoCorner2d, f32)> = None;
            for corner in GizmoCorner2d::ALL {
                let d = cursor_frame.distance(self.corners[corner as usize]);
                if d <= CORNER_HIT_RADIUS_PX && best.is_none_or(|(_, prev)| d < prev) {
                    best = Some((corner, d));
                }
            }
            if let Some((corner, _)) = best {
                return Some(GizmoHandleKind::ScaleCorner2d(corner));
            }
        }

        // 3. Interior / edge / pivot interaction per active tool
        let inside_quad = point_in_oriented_quad(cursor_frame, &self.corners);
        let near_pivot = cursor_frame.distance(self.pivot_pos) <= 12.0;
        let near_edge = (0..4).any(|i| {
            distance_point_to_segment_2d(cursor_frame, self.corners[i], self.corners[(i + 1) % 4])
                <= 7.0
        });

        match tool {
            GizmoToolMode::Transform => {
                if inside_quad || near_pivot || near_edge {
                    Some(GizmoHandleKind::Move2d)
                } else {
                    None
                }
            }
            GizmoToolMode::Rotate => {
                if near_pivot {
                    Some(GizmoHandleKind::Move2d)
                } else if inside_quad || near_edge {
                    Some(GizmoHandleKind::Rotate2d)
                } else {
                    None
                }
            }
            GizmoToolMode::Scale => {
                if inside_quad || near_pivot || near_edge {
                    Some(GizmoHandleKind::ScaleUniform2d)
                } else {
                    None
                }
            }
        }
    }
}

/// Tests whether `pt` lies inside a convex quad `corners` (`[TL, TR, BR, BL]`).
pub fn point_in_oriented_quad(pt: Vec2, corners: &[Vec2; 4]) -> bool {
    let mut pos = 0usize;
    let mut neg = 0usize;
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        let cross = (b - a).perp_dot(pt - a);
        if cross > 1e-3 {
            pos += 1;
        } else if cross < -1e-3 {
            neg += 1;
        }
    }
    pos == 0 || neg == 0
}

#[inline]
pub fn distance_point_to_segment_2d(pt: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= 1e-6 {
        return pt.distance(a);
    }
    let t = ((pt - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    pt.distance(a + ab * t)
}

/// `Shift` position snapping for 2D elements:
/// - Magnetically snaps to canvas center `(0.5, 0.5)` when within `center_threshold_uv`;
/// - Otherwise locks motion to the dominant X or Y drag axis from `start_uv`, while still
///   magnetically snapping along that axis if crossing `0.5`, and emits visual `SnapGuideLine`s.
pub fn snap_2d_position(
    start_uv: Vec2,
    raw_uv: Vec2,
    shift_held: bool,
    center_threshold_uv: f32,
) -> Snap2dResult {
    if !shift_held {
        return Snap2dResult {
            uv: raw_uv,
            guides: Vec::new(),
        };
    }

    let near_cx = (raw_uv.x - 0.5).abs() <= center_threshold_uv;
    let near_cy = (raw_uv.y - 0.5).abs() <= center_threshold_uv;
    if near_cx && near_cy {
        return Snap2dResult {
            uv: Vec2::splat(0.5),
            guides: vec![
                SnapGuideLine::Vertical {
                    x_uv: 0.5,
                    is_center: true,
                },
                SnapGuideLine::Horizontal {
                    y_uv: 0.5,
                    is_center: true,
                },
            ],
        };
    }

    let delta = raw_uv - start_uv;
    let mut guides = Vec::with_capacity(2);
    if delta.x.abs() >= delta.y.abs() {
        let x = if near_cx {
            guides.push(SnapGuideLine::Vertical {
                x_uv: 0.5,
                is_center: true,
            });
            0.5
        } else {
            raw_uv.x
        };
        let y = start_uv.y;
        guides.push(SnapGuideLine::Horizontal {
            y_uv: y,
            is_center: (y - 0.5).abs() < 1e-4,
        });
        Snap2dResult {
            uv: Vec2::new(x, y),
            guides,
        }
    } else {
        let y = if near_cy {
            guides.push(SnapGuideLine::Horizontal {
                y_uv: 0.5,
                is_center: true,
            });
            0.5
        } else {
            raw_uv.y
        };
        let x = start_uv.x;
        guides.push(SnapGuideLine::Vertical {
            x_uv: x,
            is_center: (x - 0.5).abs() < 1e-4,
        });
        Snap2dResult {
            uv: Vec2::new(x, y),
            guides,
        }
    }
}

/// Pure 2D move drag calculation mapping viewport-frame pixel displacement through
/// `stage_uv_rect` (`[u_min, v_min, u_max, v_max]` of the authored stage inside the
/// output canvas) and `camera_2d_inv_basis` (column-major 2×2 inverse projection from
/// stage screen UV displacement to authored stage `position_norm` displacement) so
/// authored `position_norm` moves accurately under camera zoom/rotation while `pivot_uv`,
/// `bounds_uv`, and `guides` remain in output UV space.
#[allow(clippy::too_many_arguments)]
pub fn compute_2d_move_drag(
    start_pos_norm: Vec2,
    start_pivot_uv: Vec2,
    start_bounds_uv: [f32; 4],
    delta_frame: Vec2,
    output_canvas_size_px: Vec2,
    stage_uv_rect: [f32; 4],
    camera_2d_inv_basis: [[f32; 2]; 2],
    shift_held: bool,
) -> (Vec2, Vec2, [f32; 4], Vec<SnapGuideLine>) {
    let [u0, v0, u1, v1] = if stage_uv_rect.iter().all(|v| v.is_finite())
        && (stage_uv_rect[2] - stage_uv_rect[0]) > 1e-6
        && (stage_uv_rect[3] - stage_uv_rect[1]) > 1e-6
    {
        stage_uv_rect
    } else {
        [0.0, 0.0, 1.0, 1.0]
    };
    let inv_basis = {
        let b = camera_2d_inv_basis;
        let all_finite = b[0][0].is_finite()
            && b[0][1].is_finite()
            && b[1][0].is_finite()
            && b[1][1].is_finite();
        let det = b[0][0] * b[1][1] - b[1][0] * b[0][1];
        if all_finite && det.is_finite() && det.abs() > 1e-6 {
            Mat2::from_cols_array_2d(&b)
        } else {
            Mat2::IDENTITY
        }
    };
    let fwd_basis = inv_basis.inverse();
    let stage_extent = Vec2::new(u1 - u0, v1 - v0);
    let delta_output_uv = delta_frame / output_canvas_size_px.max(Vec2::ONE);
    let delta_stage_uv = delta_output_uv / stage_extent;
    let delta_stage_pos = inv_basis * delta_stage_uv;
    let raw_stage_pos = start_pos_norm + delta_stage_pos;
    let snapped = snap_2d_position(
        start_pos_norm,
        raw_stage_pos,
        shift_held,
        CENTER_SNAP_THRESHOLD_UV,
    );
    let applied_stage_delta = snapped.uv - start_pos_norm;
    let applied_output_delta = (fwd_basis * applied_stage_delta) * stage_extent;
    let next_pivot = start_pivot_uv + applied_output_delta;
    let next_bounds = [
        start_bounds_uv[0] + applied_output_delta.x,
        start_bounds_uv[1] + applied_output_delta.y,
        start_bounds_uv[2] + applied_output_delta.x,
        start_bounds_uv[3] + applied_output_delta.y,
    ];
    let axis_aligned = fwd_basis.x_axis.y.abs() < 1e-4 && fwd_basis.y_axis.x.abs() < 1e-4;
    let swapped_axes = fwd_basis.x_axis.x.abs() < 1e-4 && fwd_basis.y_axis.y.abs() < 1e-4;
    let guides = snapped
        .guides
        .into_iter()
        .filter_map(|g| match g {
            SnapGuideLine::Vertical { x_uv, is_center } => {
                if axis_aligned {
                    Some(SnapGuideLine::Vertical {
                        x_uv: start_pivot_uv.x
                            + (x_uv - start_pos_norm.x) * fwd_basis.x_axis.x * stage_extent.x,
                        is_center,
                    })
                } else if swapped_axes {
                    Some(SnapGuideLine::Horizontal {
                        y_uv: start_pivot_uv.y
                            + (x_uv - start_pos_norm.x) * fwd_basis.x_axis.y * stage_extent.y,
                        is_center,
                    })
                } else {
                    None
                }
            }
            SnapGuideLine::Horizontal { y_uv, is_center } => {
                if axis_aligned {
                    Some(SnapGuideLine::Horizontal {
                        y_uv: start_pivot_uv.y
                            + (y_uv - start_pos_norm.y) * fwd_basis.y_axis.y * stage_extent.y,
                        is_center,
                    })
                } else if swapped_axes {
                    Some(SnapGuideLine::Vertical {
                        x_uv: start_pivot_uv.x
                            + (y_uv - start_pos_norm.y) * fwd_basis.y_axis.x * stage_extent.x,
                        is_center,
                    })
                } else {
                    None
                }
            }
        })
        .collect();
    (snapped.uv, next_pivot, next_bounds, guides)
}

/// Snaps 2D/3D rotation angle in degrees to `15°` increments when `shift_held` is true.
#[inline]
pub fn snap_rotation_deg(raw_deg: f32, shift_held: bool) -> f32 {
    let val = if shift_held {
        (raw_deg / 15.0).round() * 15.0
    } else {
        raw_deg
    };
    if val.abs() < 1e-5 { 0.0 } else { val }
}

/// Snaps scale to `0.05` increments (with a magnetic detent at `1.0`) when `shift_held` is true.
#[inline]
pub fn snap_scale(raw_scale: f32, shift_held: bool) -> f32 {
    let clamped = raw_scale.clamp(0.05, 50.0);
    if !shift_held {
        return clamped;
    }
    if (clamped - 1.0).abs() <= 0.04 {
        1.0
    } else {
        ((clamped / 0.05).round() * 0.05).max(0.05)
    }
}

// ---------------------------------------------------------------------------
// 3D Perspective Projection, Z-Sorting, & Ray Unprojection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldRay3d {
    pub origin: Vec3,
    pub dir: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint3d {
    pub world: Vec3,
    pub ndc: Vec3,
    pub clip_w: f32,
    pub uv: Vec2,
    pub frame_pos: Vec2,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedAxis3d {
    pub axis: GizmoAxis3d,
    pub end: ProjectedPoint3d,
    /// `ndc.z` of the axis endpoint (used for back-to-front self-occlusion sorting).
    pub depth_ndc_z: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedRingSegment3d {
    pub axis: GizmoAxis3d,
    pub p0_frame: Vec2,
    pub p1_frame: Vec2,
    pub mid_ndc_z: f32,
    pub back_facing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gizmo3dLayout {
    pub origin: ProjectedPoint3d,
    pub world_scale: f32,
    /// Sorted back-to-front by `ndc.z` so front axes draw on top of back axes.
    pub axes_back_to_front: Vec<ProjectedAxis3d>,
    /// Optional projected XZ ground-plane quad corners `[0..4]` in frame logical pixels.
    pub plane_xz_quad: Option<[Vec2; 4]>,
    /// Projected 3D rotation ring segments sorted back-to-front by `ndc.z` with back-face flag.
    pub ring_segments_back_to_front: Vec<ProjectedRingSegment3d>,
}

/// Constant screen-size world scale `s = (world_pos - cam_pos).length() * 0.18`.
#[inline]
pub fn gizmo_world_scale(world_pos: Vec3, cam_pos: Vec3) -> f32 {
    ((world_pos - cam_pos).length() * 0.18).max(0.02)
}

/// Projects a 3D world point through `view_proj` into NDC, top-left `[0..1]` canvas UV, and
/// `GameViewportFrame` logical pixels. Rejects points behind or on the near clip plane (`clip.w <= 1e-4`).
pub fn project_world_point(
    view_proj: Mat4,
    world_pt: Vec3,
    mapping: &CanvasViewportMapping,
) -> Option<ProjectedPoint3d> {
    let clip = view_proj * world_pt.extend(1.0);
    if clip.w <= 1e-4 || !clip.is_finite() {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    let uv = Vec2::new((ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5);
    let frame_pos = mapping.uv_to_frame(uv);
    Some(ProjectedPoint3d {
        world: world_pt,
        ndc,
        clip_w: clip.w,
        uv,
        frame_pos,
    })
}

/// Detects whether `view_proj` uses Reverse-Z (`ndc.z` larger near the camera, as in Bevy `Camera3d`)
/// or Standard-Z (`ndc.z` smaller near the camera, as in `Mat4::perspective_rh`).
pub fn is_reverse_z_projection(view_proj: Mat4, cam_pos: Vec3, target_pos: Vec3) -> bool {
    let to_target = target_pos - cam_pos;
    let dist = to_target.length();
    if dist <= 1e-4 {
        return true;
    }
    let dir = to_target / dist;
    let near_pt = cam_pos + dir * (dist * 0.7).max(0.05);
    let far_pt = cam_pos + dir * (dist * 1.3).max(0.1);
    let c_near = view_proj * near_pt.extend(1.0);
    let c_far = view_proj * far_pt.extend(1.0);
    if c_near.w > 1e-4 && c_far.w > 1e-4 {
        (c_near.z / c_near.w) > (c_far.z / c_far.w)
    } else {
        true
    }
}

#[inline]
fn compare_ndc_z_back_to_front(z_a: f32, z_b: f32, reverse_z: bool) -> std::cmp::Ordering {
    if reverse_z {
        // Reverse-Z: smaller `ndc.z` is farther from camera (draw first), larger `ndc.z` is closer (draw last).
        z_a.total_cmp(&z_b)
    } else {
        // Standard-Z: larger `ndc.z` is farther from camera (draw first), smaller `ndc.z` is closer (draw last).
        z_b.total_cmp(&z_a)
    }
}

/// Distance in front of the active camera eye used to anchor `StageCamera` handles when the engine
/// does not report `StageInspectElement::gizmo_pivot_3d`.
pub const STAGE_CAMERA_FALLBACK_PIVOT_DISTANCE: f32 = 2.5;

/// Returns the world-space offset from `el.world_pos` to where its 3D Gizmo handles are anchored.
///
/// The active `StageCamera` element sits at the camera eye (`clip.w ~ 0` through its own view), so
/// its handles are anchored at the engine-provided `gizmo_pivot_3d` in front of the eye (or, as a
/// fallback, `STAGE_CAMERA_FALLBACK_PIVOT_DISTANCE` along the view's center ray). Every other
/// element is anchored at its own `world_pos` (zero offset).
pub fn gizmo_anchor_offset_3d(
    el: &StageInspectElement,
    cam: Option<&StageCamera3dSnapshot>,
) -> Vec3 {
    if !matches!(el.target, StageInspectTarget::StageCamera) {
        return Vec3::ZERO;
    }
    let eye = Vec3::from_array(el.world_pos);
    if let Some(pivot) = el.gizmo_pivot_3d.map(Vec3::from_array)
        && pivot.is_finite()
        && eye.is_finite()
        && (pivot - eye).length_squared() > 1e-8
    {
        return pivot - eye;
    }
    let Some(cam) = cam else {
        return Vec3::ZERO;
    };
    let cam_pos = Vec3::from_array(cam.camera_pos);
    let vp = Mat4::from_cols_array(&cam.view_proj);
    let clip = vp * eye.extend(1.0);
    let at_eye = (eye - cam_pos).length() <= 1e-2 || !clip.is_finite() || clip.w <= 1e-4;
    if !at_eye {
        return Vec3::ZERO;
    }
    unproject_uv_to_world_ray(vp, cam_pos, Vec2::splat(0.5))
        .map(|ray| ray.dir.normalize_or_zero() * STAGE_CAMERA_FALLBACK_PIVOT_DISTANCE)
        .filter(|v| v.is_finite() && v.length_squared() > 1e-8)
        .unwrap_or(Vec3::ZERO)
}

/// Projects the 3D gizmo origin, XYZ axis handles, XZ ground plane quad, and 3D rotation rings
/// through `view_proj`, sorting axes and ring segments back-to-front by `ndc.z`.
pub fn build_3d_gizmo_layout(
    world_pos: Vec3,
    _world_rot: Quat,
    cam_pos: Vec3,
    view_proj: Mat4,
    mapping: &CanvasViewportMapping,
) -> Option<Gizmo3dLayout> {
    let origin = project_world_point(view_proj, world_pos, mapping)?;
    let s = gizmo_world_scale(world_pos, cam_pos);
    let reverse_z = is_reverse_z_projection(view_proj, cam_pos, world_pos);

    let mut axes_back_to_front = Vec::with_capacity(3);
    for axis in GizmoAxis3d::ALL {
        let end_world = world_pos + axis.unit_vec() * s;
        if let Some(end) = project_world_point(view_proj, end_world, mapping) {
            axes_back_to_front.push(ProjectedAxis3d {
                axis,
                end,
                depth_ndc_z: end.ndc.z,
            });
        }
    }
    axes_back_to_front.sort_by(|a, b| {
        compare_ndc_z_back_to_front(a.depth_ndc_z, b.depth_ndc_z, reverse_z)
    });

    // XZ ground plane handle quad `[0.14s .. 0.42s]`
    let p0 = project_world_point(view_proj, world_pos + Vec3::new(0.14 * s, 0.0, 0.14 * s), mapping);
    let p1 = project_world_point(view_proj, world_pos + Vec3::new(0.42 * s, 0.0, 0.14 * s), mapping);
    let p2 = project_world_point(view_proj, world_pos + Vec3::new(0.42 * s, 0.0, 0.42 * s), mapping);
    let p3 = project_world_point(view_proj, world_pos + Vec3::new(0.14 * s, 0.0, 0.42 * s), mapping);
    let plane_xz_quad = match (p0, p1, p2, p3) {
        (Some(a), Some(b), Some(c), Some(d)) => {
            Some([a.frame_pos, b.frame_pos, c.frame_pos, d.frame_pos])
        }
        _ => None,
    };

    // 3D rotation ring polylines (X, Y, Z) with view-dot back-face dimming
    let ring_r = s * 0.92;
    let mut ring_segments_back_to_front =
        Vec::with_capacity(RING_SEGMENTS_PER_AXIS * GizmoAxis3d::ALL.len());
    for axis in GizmoAxis3d::ALL {
        let (tangent_u, tangent_v) = match axis {
            GizmoAxis3d::X => (Vec3::Y, Vec3::Z),
            GizmoAxis3d::Y => (Vec3::Z, Vec3::X),
            GizmoAxis3d::Z => (Vec3::X, Vec3::Y),
        };
        for i in 0..RING_SEGMENTS_PER_AXIS {
            let a0 = (i as f32 / RING_SEGMENTS_PER_AXIS as f32) * std::f32::consts::TAU;
            let a1 = ((i + 1) as f32 / RING_SEGMENTS_PER_AXIS as f32) * std::f32::consts::TAU;
            let w0 = world_pos + (tangent_u * a0.cos() + tangent_v * a0.sin()) * ring_r;
            let w1 = world_pos + (tangent_u * a1.cos() + tangent_v * a1.sin()) * ring_r;
            let (Some(proj0), Some(proj1)) = (
                project_world_point(view_proj, w0, mapping),
                project_world_point(view_proj, w1, mapping),
            ) else {
                continue;
            };
            let mid_world = (w0 + w1) * 0.5;
            let radial = (mid_world - world_pos).normalize_or_zero();
            let to_cam = (cam_pos - mid_world).normalize_or_zero();
            let back_facing = radial.dot(to_cam) < -0.05;
            ring_segments_back_to_front.push(ProjectedRingSegment3d {
                axis,
                p0_frame: proj0.frame_pos,
                p1_frame: proj1.frame_pos,
                mid_ndc_z: (proj0.ndc.z + proj1.ndc.z) * 0.5,
                back_facing,
            });
        }
    }
    ring_segments_back_to_front.sort_by(|a, b| {
        compare_ndc_z_back_to_front(a.mid_ndc_z, b.mid_ndc_z, reverse_z)
    });

    Some(Gizmo3dLayout {
        origin,
        world_scale: s,
        axes_back_to_front,
        plane_xz_quad,
        ring_segments_back_to_front,
    })
}

impl Gizmo3dLayout {
    /// Always-on-top X-Ray handle hit-test in `GameViewportFrame` logical pixels.
    /// Tests front-most projected handles first (reverse of back-to-front draw order).
    pub fn hit_test(&self, cursor_frame: Vec2, tool: GizmoToolMode) -> Option<GizmoHandleKind> {
        match tool {
            GizmoToolMode::Transform => {
                if let Some(quad) = &self.plane_xz_quad
                    && (point_in_oriented_quad(cursor_frame, quad)
                        || (0..4).any(|i| {
                            distance_point_to_segment_2d(cursor_frame, quad[i], quad[(i + 1) % 4])
                                <= 6.0
                        }))
                {
                    return Some(GizmoHandleKind::MovePlaneXz3d);
                }
                for ax in self.axes_back_to_front.iter().rev() {
                    let d = distance_point_to_segment_2d(
                        cursor_frame,
                        self.origin.frame_pos,
                        ax.end.frame_pos,
                    );
                    if d <= AXIS_HIT_RADIUS_PX {
                        return Some(GizmoHandleKind::MoveAxis3d(ax.axis));
                    }
                }
                None
            }
            GizmoToolMode::Rotate => {
                // Prioritize front-facing ring segments first, then back-facing segments.
                for prefer_front in [true, false] {
                    for seg in self.ring_segments_back_to_front.iter().rev() {
                        if prefer_front && seg.back_facing {
                            continue;
                        }
                        let d =
                            distance_point_to_segment_2d(cursor_frame, seg.p0_frame, seg.p1_frame);
                        if d <= 9.0 {
                            return Some(GizmoHandleKind::RotateAxis3d(seg.axis));
                        }
                    }
                }
                None
            }
            GizmoToolMode::Scale => {
                if cursor_frame.distance(self.origin.frame_pos) <= 11.0 {
                    return Some(GizmoHandleKind::ScaleUniform3d);
                }
                for ax in self.axes_back_to_front.iter().rev() {
                    let d = distance_point_to_segment_2d(
                        cursor_frame,
                        self.origin.frame_pos,
                        ax.end.frame_pos,
                    );
                    if d <= AXIS_HIT_RADIUS_PX {
                        return Some(GizmoHandleKind::ScaleAxis3d(ax.axis));
                    }
                }
                None
            }
        }
    }
}

/// Unprojects a top-left `[0..1]` viewport UV through `view_proj.inverse()` into a 3D world ray.
///
/// Uses interior finite NDC depths (`0.5` and `0.25`) so unprojection has zero `w = 0` singularity
/// under Bevy's Infinite Reverse-Z (`Camera3d`, where `ndc.z = 0.0` is infinity!), Finite Reverse-Z,
/// Standard `[0..1]` / `[-1..1]` perspective, and orthographic projections alike.
pub fn unproject_uv_to_world_ray(
    view_proj: Mat4,
    cam_pos: Vec3,
    uv: Vec2,
) -> Option<WorldRay3d> {
    let det = view_proj.determinant();
    if !det.is_finite() || det.abs() <= 1e-12 {
        return None;
    }
    let inv_vp = view_proj.inverse();
    let ndc_x = uv.x * 2.0 - 1.0;
    let ndc_y = 1.0 - uv.y * 2.0;

    let h_a = inv_vp * Vec4::new(ndc_x, ndc_y, 0.5, 1.0);
    if !h_a.is_finite() || h_a.w.abs() <= 1e-6 {
        return None;
    }
    let p_a = h_a.truncate() / h_a.w;

    // Perspective matrix check (`w` row has non-zero XYZ components)
    let is_perspective = view_proj.row(3).truncate().length_squared() > 1e-8;
    if is_perspective {
        let dir = (p_a - cam_pos).try_normalize()?;
        Some(WorldRay3d {
            origin: cam_pos,
            dir,
        })
    } else {
        let h_b = inv_vp * Vec4::new(ndc_x, ndc_y, 0.25, 1.0);
        if !h_b.is_finite() || h_b.w.abs() <= 1e-6 {
            return None;
        }
        let p_b = h_b.truncate() / h_b.w;
        // Orient from nearer point to farther point relative to `cam_pos`.
        let (origin, target) = if p_a.distance_squared(cam_pos) <= p_b.distance_squared(cam_pos) {
            (p_a, p_b)
        } else {
            (p_b, p_a)
        };
        let dir = (target - origin).try_normalize()?;
        Some(WorldRay3d { origin, dir })
    }
}

/// Computes the signed parameter `t` along the 3D axis line `axis_origin + t * axis_dir`
/// (`||axis_dir|| = 1`) that is closest to the 3D mouse ray `(ray.origin, ray.dir)`.
pub fn closest_point_param_on_axis(
    ray: WorldRay3d,
    axis_origin: Vec3,
    axis_dir: Vec3,
) -> Option<f32> {
    let a = axis_dir.try_normalize()?;
    let d_ray = ray.dir.try_normalize()?;
    let w0 = axis_origin - ray.origin;
    let b = a.dot(d_ray);
    let d = a.dot(w0);
    let e = d_ray.dot(w0);
    let denom = 1.0 - b * b;
    if denom <= 1e-5 {
        return None;
    }
    let ray_u = (e - b * d) / denom;
    if !ray_u.is_finite() || ray_u < 0.0 {
        return None;
    }
    let t = (b * e - d) / denom;
    t.is_finite().then_some(t)
}

/// Intersects a 3D world ray with the plane passing through `plane_origin` with `plane_normal`.
pub fn intersect_ray_plane(
    ray: WorldRay3d,
    plane_origin: Vec3,
    plane_normal: Vec3,
) -> Option<Vec3> {
    let n = plane_normal.try_normalize()?;
    let denom = ray.dir.dot(n);
    if denom.abs() <= 1e-4 {
        return None;
    }
    let u = (plane_origin - ray.origin).dot(n) / denom;
    if !u.is_finite() || u < 0.0 {
        return None;
    }
    Some(ray.origin + ray.dir * u)
}

/// Computes the signed rotation angle delta (in radians) around `axis_dir` between `start_ray`
/// and `current_ray` via ray-plane intersection on `(ring_center, axis_dir)`.
pub fn compute_ring_rotation_delta_rad(
    start_ray: WorldRay3d,
    current_ray: WorldRay3d,
    ring_center: Vec3,
    axis_dir: Vec3,
) -> Option<f32> {
    let axis = axis_dir.try_normalize()?;
    let hit_start = intersect_ray_plane(start_ray, ring_center, axis)?;
    let hit_now = intersect_ray_plane(current_ray, ring_center, axis)?;
    let v0 = (hit_start - ring_center).try_normalize()?;
    let v1 = (hit_now - ring_center).try_normalize()?;
    let sin_t = v0.cross(v1).dot(axis);
    let cos_t = v0.dot(v1);
    let angle = sin_t.atan2(cos_t);
    angle.is_finite().then_some(angle)
}

/// Snaps 3D translation coordinates to `0.25` world-unit increments when `shift_held` is true.
#[inline]
pub fn snap_3d_scalar(val: f32, shift_held: bool) -> f32 {
    if shift_held {
        (val / 0.25).round() * 0.25
    } else {
        val
    }
}

// ---------------------------------------------------------------------------
// Section 3: Bevy 0.20 `bsn!` Gizmo Bars & Pooled Vector Overlay Scene
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportGizmoBarsRoot;

#[derive(Component, Default, Clone, Copy)]
struct GizmoToggleEnabledBtn;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct GizmoToolBtn(GizmoToolMode);

#[derive(Component, Default, Clone, Copy)]
struct Gizmo3dGridBtn;

#[derive(Component, Default, Clone, Copy)]
struct GizmoAutoApplyBtn;

#[derive(Component, Default, Clone, Copy)]
struct GizmoContextBarRow;

#[derive(Component, Default, Clone, Copy)]
struct GizmoSelectedTitleText;

#[derive(Component, Default, Clone, Copy)]
struct GizmoReadoutText;

#[derive(Component, Default, Clone, Copy)]
struct GizmoProvenancePill;

#[derive(Component, Default, Clone, Copy)]
struct GizmoProvenanceText;

#[derive(Component, Default, Clone, Copy)]
struct GizmoApplyBtn;

#[derive(Component, Default, Clone, Copy)]
struct GizmoCopySnippetBtn;

#[derive(Component, Default, Clone, Copy)]
struct GizmoInsertOverrideBtn;

#[derive(Component, Default, Clone, Copy)]
struct GizmoRevertBtn;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportGizmoOverlayRoot;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportGizmoInputSurface;

#[derive(Component, Default, Clone, Copy)]
struct ViewportGizmoVectorCanvas;

#[derive(Component, Clone, Copy)]
struct GizmoPoolLine(usize);

#[derive(Component, Clone, Copy)]
struct GizmoPoolMarker(usize);

#[derive(Component, Default, Clone, Copy)]
struct GizmoFloatingReadoutPill;

#[derive(Component, Default, Clone, Copy)]
struct GizmoFloatingReadoutLabel;

fn gizmo_pill_button_scene(icon_glyph: Icon, label: &'static str) -> impl Scene {
    bsn! {
        Node {
            height: px(22),
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            padding: UiRect::axes(px(7), px(2)),
            column_gap: px(4),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor({Color::NONE})
        BorderColor::all(colors::PANEL_BORDER)
        Pickable::default()
        EntityCursor::System(SystemCursorIcon::Pointer)
        Children [
            @{icons::icon(icon_glyph, 11.5, colors::TEXT_PRIMARY)}
            --
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.5),
            }
            TextColor({colors::TEXT_PRIMARY})
            TextLayout { linebreak: LineBreak::NoWrap }
            Pickable::IGNORE
        ]
    }
}

/// Compact Pre-Play / Paused Edit Mode Gizmo toolbar + contextual write-back bar mounted between
/// `GameViewportHeader` and `GameViewportFrame` (automatically hidden during live Play).
pub fn viewport_gizmo_bars_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            flex_shrink: 0.0,
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::bottom(px(1)),
        }
        ViewportGizmoBarsRoot
        BackgroundColor({colors::PANEL_HEADER_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Row 1: Gizmo On/Off, Move(W)/Rotate(E)/Scale(R), 3D Grid, Auto-Apply
            Node {
                width: percent(100),
                min_height: px(28),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(3)),
                column_gap: px(6),
                row_gap: px(3),
            }
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @gizmo_pill_button_scene(Icon::Crosshair, "Gizmo")
                    GizmoToggleEnabledBtn
                    Tooltip("Toggle Viewport Gizmo Overlay (Paused / Edit Mode)")
                    on(on_gizmo_toggle_enabled_press)
                    --
                    Node {
                        width: px(1),
                        height: px(14),
                        margin: UiRect::horizontal(px(2)),
                    }
                    BackgroundColor({colors::PANEL_BORDER})
                    Pickable::IGNORE
                    --
                    @gizmo_pill_button_scene(Icon::Move, "Move (W)")
                    GizmoToolBtn(GizmoToolMode::Transform)
                    Tooltip("Move / Unified Transform Tool (W) — Hold Shift to Snap")
                    on(on_gizmo_tool_press)
                    --
                    @gizmo_pill_button_scene(Icon::RotateCw, "Rotate (E)")
                    GizmoToolBtn(GizmoToolMode::Rotate)
                    Tooltip("Rotate Tool (E) — Hold Shift for 15° Increments")
                    on(on_gizmo_tool_press)
                    --
                    @gizmo_pill_button_scene(Icon::Maximize2, "Scale (R)")
                    GizmoToolBtn(GizmoToolMode::Scale)
                    Tooltip("Scale Tool (R) — Hold Shift for 0.05 / 1.0 Snap")
                    on(on_gizmo_tool_press)
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(5),
                }
                Children [
                    @gizmo_pill_button_scene(Icon::Box, "3D Grid")
                    Gizmo3dGridBtn
                    Tooltip("Toggle Depth-Occluded 3D Floor Grid & Anchors")
                    on(on_gizmo_3d_grid_press)
                    --
                    @gizmo_pill_button_scene(Icon::Check, "Auto-Apply")
                    GizmoAutoApplyBtn
                    Tooltip("Automatically Write Static Transform Edits to .hks on Mouse Release")
                    on(on_gizmo_auto_apply_press)
                ]
            ]
            --
            // Row 2: Contextual selected-element readout, provenance badge, & Apply/Copy/Insert/Revert
            Node {
                width: percent(100),
                min_height: px(26),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(8), px(3)),
                column_gap: px(8),
                row_gap: px(3),
                border: UiRect::top(px(1)),
            }
            GizmoContextBarRow
            BackgroundColor({colors::PANEL_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: px(7),
                    row_gap: px(2),
                }
                Children [
                    Text("Edit Mode — Click a stage element to transform")
                    GizmoSelectedTitleText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                    Pickable::IGNORE
                    --
                    Text("")
                    GizmoReadoutText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        display: Display::None,
                        padding: UiRect::axes(px(6), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    GizmoProvenancePill
                    BackgroundColor({Color::NONE})
                    BorderColor::all(colors::PANEL_BORDER)
                    Pickable::default()
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Jump to Source Line in Script")
                    on(on_gizmo_provenance_press)
                    Children [
                        Text("")
                        GizmoProvenanceText
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
                    @gizmo_pill_button_scene(Icon::Check, "Apply")
                    GizmoApplyBtn
                    Tooltip("Write Transform into Source Statement (1 Undo Step)")
                    on(on_gizmo_apply_press)
                    --
                    @gizmo_pill_button_scene(Icon::Copy, "Copy .at(...)")
                    GizmoCopySnippetBtn
                    Tooltip("Copy Standalone HKS Transform Snippet to Clipboard")
                    on(on_gizmo_copy_snippet_press)
                    --
                    @gizmo_pill_button_scene(Icon::Plus, "Insert Override")
                    GizmoInsertOverrideBtn
                    Tooltip("Insert Standalone Override Statement on Next Line (1 Undo Step)")
                    on(on_gizmo_insert_override_press)
                    --
                    @gizmo_pill_button_scene(Icon::RotateCcw, "Revert")
                    GizmoRevertBtn
                    Tooltip("Revert Unapplied Stage Override")
                    on(on_gizmo_revert_press)
                ]
            ]
        ]
    }
}

/// Always-on-top native window-DPI Gizmo vector overlay mounted inside `GameViewportFrame` above
/// `GameViewportImage` (covers letterbox margins too so off-canvas actor bounds remain visible
/// and interactive!).
pub fn viewport_gizmo_overlay_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
            display: Display::None,
            overflow: Overflow::clip(),
        }
        ZIndex(12)
        ViewportGizmoOverlayRoot
        Pickable::IGNORE
        Children [
            // Full-frame transparent input layer (active only when `playback.paused && gizmo.enabled`)
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
            }
            ViewportGizmoInputSurface
            Pickable::default()
            EntityCursor::System(SystemCursorIcon::Crosshair)
            on(on_gizmo_surface_over)
            on(on_gizmo_surface_out)
            on(on_gizmo_surface_press)
            on(on_gizmo_surface_move)
            on(on_gizmo_surface_release)
            --
            // Pooled vector segments & handle markers layer
            Node {
                position_type: PositionType::Absolute,
                left: px(0),
                top: px(0),
                width: percent(100),
                height: percent(100),
            }
            ViewportGizmoVectorCanvas
            Pickable::IGNORE
            --
            // Floating live coordinate pill near active gizmo while dragging
            Node {
                position_type: PositionType::Absolute,
                left: px(12),
                top: px(12),
                display: Display::None,
                padding: UiRect::axes(px(7), px(3)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            ZIndex(15)
            GizmoFloatingReadoutPill
            ThemeLockedColor
            BackgroundColor({GIZMO_DARK_BACKDROP})
            BorderColor::all(GIZMO_CYAN_SOFT)
            Pickable::IGNORE
            Children [
                Text("")
                GizmoFloatingReadoutLabel
                ThemeLockedColor
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::MONO),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({Color::srgb(0.94, 0.96, 0.99)})
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Plugin Registration
// ---------------------------------------------------------------------------

pub struct ViewportGizmoPlugin;

impl Plugin for ViewportGizmoPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportGizmoState>()
            .init_resource::<ProjectGizmoCache>()
            .init_resource::<StageInspectSnapshot>()
            .add_message::<StageEditCommand>()
            .add_message::<StagePickResult>()
            .add_systems(
                Update,
                (
                    ensure_gizmo_vector_pool,
                    sync_pause_transitions_and_external_undo,
                    handle_viewport_gizmo_shortcuts,
                    handle_stage_pick_results,
                    drive_active_gizmo_drag,
                    sync_gizmo_bars_ui,
                    render_gizmo_vector_overlay,
                )
                    .chain()
                    .after(ViewportSyncSet),
            );
    }
}

fn ensure_gizmo_vector_pool(
    q_canvas: Query<(Entity, Option<&Children>), With<ViewportGizmoVectorCanvas>>,
    mut commands: Commands,
) {
    for (canvas_ent, children) in &q_canvas {
        if children.is_some_and(|c| !c.is_empty()) {
            continue;
        }
        commands.entity(canvas_ent).with_children(|parent| {
            for idx in 0..MAX_GIZMO_LINES {
                parent.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        display: Display::None,
                        left: px(0),
                        top: px(0),
                        width: px(1),
                        height: px(2),
                        ..default()
                    },
                    LayoutConfig {
                        use_rounding: false,
                    },
                    UiTransform::IDENTITY,
                    ThemeLockedColor,
                    BackgroundColor(GIZMO_CYAN),
                    GizmoPoolLine(idx),
                    Pickable::IGNORE,
                ));
            }
            for idx in 0..MAX_GIZMO_MARKERS {
                parent.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        display: Display::None,
                        left: px(0),
                        top: px(0),
                        width: px(8),
                        height: px(8),
                        border: UiRect::all(px(1.5)),
                        ..default()
                    },
                    LayoutConfig {
                        use_rounding: false,
                    },
                    UiTransform::IDENTITY,
                    ThemeLockedColor,
                    BackgroundColor(GIZMO_HANDLE_FILL),
                    BorderColor::all(GIZMO_CYAN),
                    GizmoPoolMarker(idx),
                    Pickable::IGNORE,
                ));
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Section 4: Helpers — Effective Element State & Write-Back Plan Resolution
// ---------------------------------------------------------------------------

fn find_selected_element<'a>(
    snapshot: &'a StageInspectSnapshot,
    selected: Option<&StageInspectTarget>,
) -> Option<&'a StageInspectElement> {
    let target = selected?;
    snapshot
        .elements
        .iter()
        .find(|el| &el.target == target && el.visible)
        .or_else(|| snapshot.elements.iter().find(|el| &el.target == target))
}

fn effective_2d_values(
    el: &StageInspectElement,
    gizmo: &ViewportGizmoState,
) -> ([f32; 2], [f32; 2], [f32; 4], f32, f32) {
    if let Some(live) = gizmo.live_2d.as_ref()
        && live.target == el.target
    {
        return (
            live.position_norm,
            live.pivot_uv,
            live.bounds_uv,
            live.scale,
            live.rotation_deg,
        );
    }
    (
        el.position_norm,
        el.pivot_uv,
        el.unrotated_bounds_uv,
        el.scale.max(0.05),
        el.rotation_deg,
    )
}

fn effective_3d_values(
    el: &StageInspectElement,
    gizmo: &ViewportGizmoState,
) -> ([f32; 3], [f32; 4], [f32; 3]) {
    if let Some(live) = gizmo.live_3d.as_ref()
        && live.target == el.target
    {
        return (live.world_pos, live.world_rot_quat, live.world_scale);
    }
    (el.world_pos, el.world_rot_quat, el.world_scale)
}

/// Builds the projected 3D handle layout for `el` anchored at its effective world position plus
/// [`gizmo_anchor_offset_3d`] (so the active `StageCamera` gets usable handles in front of its eye).
fn element_3d_gizmo_layout(
    el: &StageInspectElement,
    gizmo: &ViewportGizmoState,
    cam: &StageCamera3dSnapshot,
    mapping: &CanvasViewportMapping,
) -> Option<Gizmo3dLayout> {
    let (w_pos, w_rot, _) = effective_3d_values(el, gizmo);
    let anchor = Vec3::from_array(w_pos) + gizmo_anchor_offset_3d(el, Some(cam));
    build_3d_gizmo_layout(
        anchor,
        Quat::from_array(w_rot),
        Vec3::from_array(cam.camera_pos),
        Mat4::from_cols_array(&cam.view_proj),
        mapping,
    )
}

fn to_writeback_target(el: &StageInspectElement) -> GizmoWritebackTarget {
    match &el.target {
        StageInspectTarget::Background => GizmoWritebackTarget::Background,
        StageInspectTarget::Character { id } => GizmoWritebackTarget::Character { id: id.clone() },
        StageInspectTarget::Picture { id } => GizmoWritebackTarget::Picture { id: id.clone() },
        StageInspectTarget::StageAnchor { id } => {
            GizmoWritebackTarget::StageAnchor { id: id.clone() }
        }
        StageInspectTarget::StageCamera => GizmoWritebackTarget::StageCamera {
            id: el
                .camera_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        },
    }
}

fn to_stage_hson_target(el: &StageInspectElement) -> Option<StageHsonTarget> {
    if !el.is_3d {
        return None;
    }
    match &el.target {
        StageInspectTarget::StageAnchor { id } => Some(StageHsonTarget::Anchor { id: id.clone() }),
        StageInspectTarget::StageCamera => {
            if let Some(cam_id) = el
                .camera_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(StageHsonTarget::Camera {
                    id: Some(cam_id.to_string()),
                })
            } else if el
                .stage_asset_path
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
            {
                Some(StageHsonTarget::Camera { id: None })
            } else {
                // Procedural / non-preset 3D camera without an explicit preset ID or `.stage.hson`
                // asset path: treat as preview-only so we never overwrite `defaultCamera` by mistake!
                None
            }
        }
        // 3D characters (`is_3d == true`) are preview-only in 3D space and must NEVER fall through
        // into 2D `.hks` `.at(.rel(...))` write-back!
        StageInspectTarget::Character { .. }
        | StageInspectTarget::Background
        | StageInspectTarget::Picture { .. } => None,
    }
}

fn build_writeback_plan_for_element(
    project: &EditorProject,
    script_editor: Option<&ScriptEditorState>,
    snapshot: &StageInspectSnapshot,
    el: &StageInspectElement,
    gizmo: &ViewportGizmoState,
    gizmo_cache: &mut ProjectGizmoCache,
) -> GizmoWritebackPlan {
    let canvas_size = if snapshot.canvas_size[0] > 0 && snapshot.canvas_size[1] > 0 {
        snapshot.canvas_size
    } else {
        [1920, 1080]
    };
    let (pos_norm, _pivot_uv, _bounds_uv, scale, rot_deg) = effective_2d_values(el, gizmo);

    let prov = el.provenance.as_ref().map(|p| {
        let span = if gizmo
            .invalidated_spans
            .contains(&(p.script_path.clone(), p.line))
        {
            None
        } else {
            p.span
        };
        GizmoSourceProvenance::new(&p.script_path, p.line, span, p.in_helper_call)
    });

    let desired = GizmoTransform2d::new(canvas_size)
        .with_position_norm(pos_norm)
        .with_scale(scale)
        .with_rotation_deg(rot_deg);
    let wb_target = to_writeback_target(el);

    analyze_gizmo_source_with_cache(
        project,
        script_editor,
        &wb_target,
        prov.as_ref(),
        &desired,
        gizmo_cache,
    )
}

#[cfg(test)]
fn commit_current_element_writeback(
    project: &mut EditorProject,
    script_editor: Option<&mut ScriptEditorState>,
    snapshot: &StageInspectSnapshot,
    el: &StageInspectElement,
    gizmo: &mut ViewportGizmoState,
) -> bool {
    let mut cache = ProjectGizmoCache::default();
    commit_current_element_writeback_with_cache(
        project,
        script_editor,
        snapshot,
        el,
        gizmo,
        &mut cache,
    )
}

fn commit_current_element_writeback_with_cache(
    project: &mut EditorProject,
    mut script_editor: Option<&mut ScriptEditorState>,
    snapshot: &StageInspectSnapshot,
    el: &StageInspectElement,
    gizmo: &mut ViewportGizmoState,
    gizmo_cache: &mut ProjectGizmoCache,
) -> bool {
    // Always flush any pending `.hks` / `.hson` code-editor drafts BEFORE analyzing or writing back
    // so byte ranges, content revisions, and Undo baselines reflect the latest live text (§6.1 & §6.3).
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(project);
        if let Err(err) = se.flush_dirty_hson_to_project(project) {
            project.log_error(err);
            project.bump();
            return false;
        }
    }

    // 3D Stage elements: ONLY commit supported `.stage.hson` anchor/camera targets into the
    // Undo-backed in-memory HSON buffer (NEVER writing directly to disk, and NEVER falling through
    // to 2D `.hks` write-back for 3D characters!).
    if el.is_3d {
        let Some(hson_target) = to_stage_hson_target(el) else {
            return false;
        };
        let (world_pos, world_rot_quat, world_scale) = effective_3d_values(el, gizmo);
        let tf_3d = GizmoTransform3d::default()
            .with_pos(world_pos)
            .with_rot_quat(world_rot_quat)
            .with_scale(world_scale);
        let explicit_stage_path = el
            .stage_asset_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if apply_stage_hson_transform(
            project,
            script_editor,
            explicit_stage_path,
            &hson_target,
            &tf_3d,
        )
        .is_ok()
        {
            gizmo.dirty_unapplied = false;
            gizmo.pending_runtime_sync = true;
            gizmo.last_self_authored_revision = Some(project.content_revision);
            gizmo.last_observed_content_rev = project.content_revision;
            return true;
        }
        return false;
    }

    let plan = build_writeback_plan_for_element(
        project,
        script_editor.as_deref(),
        snapshot,
        el,
        gizmo,
        gizmo_cache,
    );
    if let GizmoWritebackPlan::InPlaceEdit {
        ref script_path,
        line,
        ..
    } = plan
    {
        let key = (script_path.clone(), line);
        if matches!(commit_gizmo_plan(project, script_editor, &plan), Ok(true)) {
            gizmo.invalidated_spans.insert(key);
            gizmo.dirty_unapplied = false;
            gizmo.pending_runtime_sync = true;
            gizmo.last_self_authored_revision = Some(project.content_revision);
            gizmo.last_observed_content_rev = project.content_revision;
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Toolbar & Contextual Action Bar Observers
// ---------------------------------------------------------------------------

fn on_gizmo_toggle_enabled_press(
    mut press: On<PointerPress>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut stage_cmds: MessageWriter<StageEditCommand>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    gizmo.enabled = !gizmo.enabled;
    gizmo.active_drag = None;
    gizmo.active_snap_guides.clear();
    if !gizmo.enabled && gizmo.last_sent_3d_flags != (false, false) {
        gizmo.last_sent_3d_flags = (false, false);
        stage_cmds.write(StageEditCommand::SetEditOverlayFlags {
            show_3d_grid: false,
            show_3d_anchors: false,
        });
    }
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_gizmo_tool_press(
    mut press: On<PointerPress>,
    q_btn: Query<&GizmoToolBtn>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(btn) = q_btn.get(press.event_target()) {
        gizmo.enabled = true;
        gizmo.tool = btn.0;
        redraw.write(RequestRedraw);
        press.propagate(false);
    }
}

fn on_gizmo_3d_grid_press(
    mut press: On<PointerPress>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut stage_cmds: MessageWriter<StageEditCommand>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    gizmo.show_3d_grid = !gizmo.show_3d_grid;
    let show = gizmo.enabled && gizmo.show_3d_grid;
    gizmo.last_sent_3d_flags = (show, show);
    stage_cmds.write(StageEditCommand::SetEditOverlayFlags {
        show_3d_grid: show,
        show_3d_anchors: show,
    });
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_gizmo_auto_apply_press(
    mut press: On<PointerPress>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    gizmo.auto_apply = !gizmo.auto_apply;
    redraw.write(RequestRedraw);
    press.propagate(false);
}

fn on_gizmo_provenance_press(
    mut press: On<PointerPress>,
    snapshot: Res<StageInspectSnapshot>,
    gizmo: Res<ViewportGizmoState>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref())
        && let Some(prov) = el.provenance.as_ref()
    {
        project.focus_playing(&prov.script_path, Some(prov.line));
    }
    press.propagate(false);
}

fn on_gizmo_apply_press(
    mut press: On<PointerPress>,
    snapshot: Res<StageInspectSnapshot>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut gizmo_cache: Option<ResMut<ProjectGizmoCache>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref()).cloned() {
        let mut fallback_cache = ProjectGizmoCache::default();
        let cache = gizmo_cache.as_deref_mut().unwrap_or(&mut fallback_cache);
        commit_current_element_writeback_with_cache(
            &mut project,
            script_editor.as_deref_mut(),
            &snapshot,
            &el,
            &mut gizmo,
            cache,
        );
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

fn on_gizmo_copy_snippet_press(
    mut press: On<PointerPress>,
    snapshot: Res<StageInspectSnapshot>,
    mut project: ResMut<EditorProject>,
    script_editor: Option<Res<ScriptEditorState>>,
    gizmo: Res<ViewportGizmoState>,
    mut gizmo_cache: Option<ResMut<ProjectGizmoCache>>,
    mut clipboard: Option<ResMut<Clipboard>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref()) {
        let snippet_opt = if el.is_3d {
            let (world_pos, world_rot_quat, world_scale) = effective_3d_values(el, &gizmo);
            Some(format_3d_placement_snippet(
                world_pos,
                world_rot_quat,
                world_scale,
            ))
        } else {
            let mut fallback_cache = ProjectGizmoCache::default();
            let cache = gizmo_cache.as_deref_mut().unwrap_or(&mut fallback_cache);
            let plan = build_writeback_plan_for_element(
                &project,
                script_editor.as_deref(),
                &snapshot,
                el,
                &gizmo,
                cache,
            );
            match plan {
                GizmoWritebackPlan::DynamicFallback { copy_snippet, .. } => Some(copy_snippet),
                GizmoWritebackPlan::InPlaceEdit { .. } => None,
            }
        };
        if let Some(raw_snippet) = snippet_opt {
            let trimmed = raw_snippet.trim().to_string();
            if !trimmed.is_empty() {
                if let Some(cb) = clipboard.as_deref_mut() {
                    match cb.set_text(trimmed.clone()) {
                        Ok(()) => project.log_info(format!("Copied placement snippet: {trimmed}")),
                        Err(err) => {
                            project.log_warn(format!("Failed to copy snippet to clipboard: {err}"))
                        }
                    }
                } else {
                    project.log_info(format!("Snippet ready: {trimmed}"));
                }
                project.bump();
            }
        }
    }
    press.propagate(false);
}

fn on_gizmo_insert_override_press(
    mut press: On<PointerPress>,
    snapshot: Res<StageInspectSnapshot>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut gizmo_cache: Option<ResMut<ProjectGizmoCache>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref()) {
        if el.is_3d {
            press.propagate(false);
            return;
        }
        if let Some(se) = script_editor.as_deref_mut() {
            se.flush_pending_edits(&mut project);
        }
        let mut fallback_cache = ProjectGizmoCache::default();
        let cache = gizmo_cache.as_deref_mut().unwrap_or(&mut fallback_cache);
        let plan = build_writeback_plan_for_element(
            &project,
            script_editor.as_deref(),
            &snapshot,
            el,
            &gizmo,
            cache,
        );
        let inserted = match insert_gizmo_override_command(
            &mut project,
            script_editor.as_deref_mut(),
            &plan,
        ) {
            Ok(_) => true,
            Err(_) => {
                if let GizmoWritebackPlan::DynamicFallback {
                    ref copy_snippet, ..
                } = plan
                    && let Some(active_tab) = project.active_tab.clone()
                {
                    let after_line = project
                        .selected_command_item()
                        .map(|c| c.line)
                        .unwrap_or_else(|| {
                            project
                                .documents
                                .get(&active_tab)
                                .map(|d| d.source.lines().count())
                                .unwrap_or(0)
                        });
                    insert_gizmo_override_at_line(
                        &mut project,
                        script_editor.as_deref_mut(),
                        &active_tab,
                        after_line,
                        copy_snippet,
                    )
                    .is_ok()
                } else {
                    false
                }
            }
        };
        if inserted {
            gizmo.dirty_unapplied = false;
            gizmo.pending_runtime_sync = true;
            gizmo.last_self_authored_revision = Some(project.content_revision);
            gizmo.last_observed_content_rev = project.content_revision;
            redraw.write(RequestRedraw);
        }
    }
    press.propagate(false);
}

fn on_gizmo_revert_press(
    mut press: On<PointerPress>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut stage_cmds: MessageWriter<StageEditCommand>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(target) = gizmo.selected.clone() {
        gizmo.active_drag = None;
        gizmo.active_snap_guides.clear();
        gizmo.live_2d = None;
        gizmo.live_3d = None;
        gizmo.dirty_unapplied = false;
        stage_cmds.write(StageEditCommand::ClearTransformOverride {
            target: Some(target),
        });
        redraw.write(RequestRedraw);
    }
    press.propagate(false);
}

// ---------------------------------------------------------------------------
// Interactive Viewport Gizmo Surface Observers & Drag Systems
// ---------------------------------------------------------------------------

fn on_gizmo_surface_over(_: On<PointerOver>, mut playback: ResMut<ViewportPlaybackState>) {
    playback.hovered = true;
}

fn on_gizmo_surface_out(
    _: On<PointerOut>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut gizmo: ResMut<ViewportGizmoState>,
) {
    playback.hovered = false;
    if gizmo.active_drag.is_none() {
        gizmo.hovered_handle = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn on_gizmo_surface_press(
    mut ev: On<PointerPress>,
    q_frame: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportFrame>>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    canvas: Option<Res<HirakuCanvas>>,
    snapshot: Res<StageInspectSnapshot>,
    status: Option<Res<RuntimeControlStatus>>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut pointers: Option<ResMut<ViewportPointerTracker>>,
    mut focus: ResMut<InputFocus>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut stage_cmds: MessageWriter<StageEditCommand>,
    mut pointer_out: MessageWriter<HirakuPointerInput>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    if !playback.paused || !gizmo.enabled {
        return;
    }
    playback.focused = true;
    focus.clear();
    ev.propagate(false);

    let Ok((frame_comp, frame_tf)) = q_frame.single() else {
        return;
    };
    let Some(cursor_frame) =
        CanvasViewportMapping::screen_to_frame(ev.pointer.position, frame_comp, frame_tf)
    else {
        return;
    };
    let Some(mapping) = resolve_live_mapping(&q_frame, &q_img, canvas.as_deref(), &snapshot) else {
        return;
    };

    // 1. Always-on-top X-Ray hit-test against currently selected element's handles FIRST!
    if let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref()) {
        let hit_handle = if el.is_3d
            && let Some(cam) = snapshot.camera_3d.as_ref()
        {
            element_3d_gizmo_layout(el, &gizmo, cam, &mapping)
                .and_then(|layout| layout.hit_test(cursor_frame, gizmo.tool))
        } else {
            let (_pos_norm, pivot_uv, bounds_uv, _scale, rot_deg) = effective_2d_values(el, &gizmo);
            let layout = Gizmo2dLayout::build(&mapping, bounds_uv, Vec2::from_array(pivot_uv), rot_deg);
            layout.hit_test(cursor_frame, gizmo.tool)
        };

        if let Some(handle) = hit_handle {
            begin_gizmo_drag(el, handle, cursor_frame, &mapping, snapshot.camera_3d.as_ref(), &mut gizmo);
            redraw.write(RequestRedraw);
            return;
        }
    }

    let uv = mapping.frame_to_uv(cursor_frame);

    // 2. If a paused interactive `ScreenUi` (`active_modal_ui` or `has_interactive_screen`) is
    //    settled and the click did NOT hit an explicit active Gizmo handle (step 1), pass the click
    //    straight through to the interactive UI screen (§4.1). Broad stage-element bounding boxes
    //    are NEVER used here, so overlapping interactive UI controls always receive their clicks.
    if is_paused_interactive_ui_screen(Some(&snapshot), status.as_deref()) {
        {
            gizmo.selected = None;
            gizmo.hovered_handle = None;
            gizmo.live_2d = None;
            gizmo.live_3d = None;
            gizmo.dirty_unapplied = false;
            if CanvasViewportMapping::is_uv_on_canvas(uv)
                && let Some(pointer) = to_hiraku_pointer_id(ev.pointer.id)
            {
                playback.paused = false;
                if let Some(tracker) = pointers.as_deref_mut() {
                    tracker.was_paused = false;
                    tracker.pressed.insert(pointer, uv);
                }
                pointer_out.write(HirakuPointerInput {
                    pointer,
                    uv,
                    phase: HirakuPointerPhase::Move,
                });
                pointer_out.write(HirakuPointerInput {
                    pointer,
                    uv,
                    phase: HirakuPointerPhase::Press,
                });
            }
            redraw.write(RequestRedraw);
            return;
        }
    }

    // 3. Otherwise send `StageEditCommand::PickAt` to the engine (do NOT advance dialogue!).
    if CanvasViewportMapping::is_uv_on_canvas(uv) {
        let req_id = gizmo.next_request_id;
        gizmo.next_request_id = gizmo.next_request_id.wrapping_add(1).max(1);
        gizmo.pending_pick_request_id = Some(req_id);
        stage_cmds.write(StageEditCommand::PickAt {
            request_id: req_id,
            uv: uv.to_array(),
        });
    } else {
        gizmo.selected = None;
        gizmo.hovered_handle = None;
    }
    redraw.write(RequestRedraw);
}

fn on_gizmo_surface_move(
    mut ev: On<PointerMove>,
    q_frame: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportFrame>>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    canvas: Option<Res<HirakuCanvas>>,
    playback: Res<ViewportPlaybackState>,
    snapshot: Res<StageInspectSnapshot>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut q_surface_cursor: Query<&mut EntityCursor, With<ViewportGizmoInputSurface>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !playback.paused || !gizmo.enabled {
        return;
    }
    ev.propagate(false);
    if gizmo.active_drag.is_some() {
        return;
    }
    let Ok((frame_comp, frame_tf)) = q_frame.single() else {
        return;
    };
    let Some(cursor_frame) =
        CanvasViewportMapping::screen_to_frame(ev.pointer.position, frame_comp, frame_tf)
    else {
        return;
    };
    let Some(mapping) = resolve_live_mapping(&q_frame, &q_img, canvas.as_deref(), &snapshot) else {
        return;
    };
    let next_hover = find_selected_element(&snapshot, gizmo.selected.as_ref()).and_then(|el| {
        if el.is_3d
            && let Some(cam) = snapshot.camera_3d.as_ref()
        {
            element_3d_gizmo_layout(el, &gizmo, cam, &mapping)
                .and_then(|l| l.hit_test(cursor_frame, gizmo.tool))
        } else {
            let (_pos, pivot_uv, bounds_uv, _sc, rot_deg) = effective_2d_values(el, &gizmo);
            Gizmo2dLayout::build(&mapping, bounds_uv, Vec2::from_array(pivot_uv), rot_deg)
                .hit_test(cursor_frame, gizmo.tool)
        }
    });
    if gizmo.hovered_handle != next_hover {
        gizmo.hovered_handle = next_hover;
        if let Ok(mut cur) = q_surface_cursor.single_mut() {
            *cur = EntityCursor::System(cursor_icon_for_handle(next_hover));
        }
        redraw.write(RequestRedraw);
    }
}

fn on_gizmo_surface_release(
    mut ev: On<PointerRelease>,
    q_frame: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportFrame>>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    canvas: Option<Res<HirakuCanvas>>,
    snapshot: Res<StageInspectSnapshot>,
    playback: Res<ViewportPlaybackState>,
    gizmo: Res<ViewportGizmoState>,
    mut pointers: Option<ResMut<ViewportPointerTracker>>,
    mut pointer_out: MessageWriter<HirakuPointerInput>,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    if !playback.paused
        && let Some(pointer) = to_hiraku_pointer_id(ev.pointer.id)
        && let Some(tracked_uv) = pointers
            .as_deref_mut()
            .and_then(|t| t.pressed.remove(&pointer))
    {
        let resolved_uv = q_frame
            .single()
            .ok()
            .and_then(|(fc, ftf)| {
                CanvasViewportMapping::screen_to_frame(ev.pointer.position, fc, ftf)
            })
            .and_then(|cf| {
                resolve_live_mapping(&q_frame, &q_img, canvas.as_deref(), &snapshot)
                    .map(|m| m.frame_to_uv(cf))
            })
            .filter(|uv| CanvasViewportMapping::is_uv_on_canvas(*uv))
            .unwrap_or(tracked_uv);
        pointer_out.write(HirakuPointerInput {
            pointer,
            uv: resolved_uv,
            phase: HirakuPointerPhase::Release,
        });
        ev.propagate(false);
        return;
    }
    if playback.paused && gizmo.enabled {
        ev.propagate(false);
    }
}

fn cursor_icon_for_handle(handle: Option<GizmoHandleKind>) -> SystemCursorIcon {
    match handle {
        Some(
            GizmoHandleKind::Move2d
            | GizmoHandleKind::MoveAxis3d(_)
            | GizmoHandleKind::MovePlaneXz3d,
        ) => SystemCursorIcon::Grab,
        Some(GizmoHandleKind::Rotate2d | GizmoHandleKind::RotateAxis3d(_)) => {
            SystemCursorIcon::Alias
        }
        Some(
            GizmoHandleKind::ScaleCorner2d(GizmoCorner2d::TopLeft | GizmoCorner2d::BottomRight)
            | GizmoHandleKind::ScaleUniform2d
            | GizmoHandleKind::ScaleAxis3d(_)
            | GizmoHandleKind::ScaleUniform3d,
        ) => SystemCursorIcon::NwseResize,
        Some(GizmoHandleKind::ScaleCorner2d(
            GizmoCorner2d::TopRight | GizmoCorner2d::BottomLeft,
        )) => SystemCursorIcon::NeswResize,
        None => SystemCursorIcon::Crosshair,
    }
}

fn begin_gizmo_drag(
    el: &StageInspectElement,
    handle: GizmoHandleKind,
    cursor_frame: Vec2,
    mapping: &CanvasViewportMapping,
    cam_3d: Option<&StageCamera3dSnapshot>,
    gizmo: &mut ViewportGizmoState,
) {
    let (pos_norm, pivot_uv, bounds_uv, scale_2d, rot_deg_2d) = effective_2d_values(el, gizmo);
    let (w_pos, w_rot, w_scale) = effective_3d_values(el, gizmo);

    let pivot_frame = mapping.uv_to_frame(Vec2::from_array(pivot_uv));
    let to_cursor = cursor_frame - pivot_frame;
    let start_pivot_dist_px = to_cursor.length().max(8.0);
    let start_angle_screen_rad = to_cursor.y.atan2(to_cursor.x);

    let start_world_rot = Quat::from_array(w_rot).normalize();
    let start_world_scale = Vec3::from_array(w_scale);
    let uv = mapping.frame_to_uv(cursor_frame);
    let pivot_offset_3d = if el.is_3d {
        gizmo_anchor_offset_3d(el, cam_3d)
    } else {
        Vec3::ZERO
    };
    // 3D drag math runs at the handle anchor (offset removed again on write-back).
    let start_world_pos = Vec3::from_array(w_pos) + pivot_offset_3d;
    let drag_camera_3d = if matches!(el.target, StageInspectTarget::StageCamera) {
        cam_3d.copied()
    } else {
        None
    };

    let mut start_axis_param = 0.0;
    let mut start_plane_hit = start_world_pos;
    let mut start_ray = None;
    let mut start_gizmo_scale_3d = 1.0;

    if let Some(cam) = cam_3d {
        let vp = Mat4::from_cols_array(&cam.view_proj);
        let cam_pos = Vec3::from_array(cam.camera_pos);
        start_gizmo_scale_3d = gizmo_world_scale(start_world_pos, cam_pos);
        start_ray = unproject_uv_to_world_ray(vp, cam_pos, uv);
        if let Some(ray) = start_ray {
            match handle {
                GizmoHandleKind::MoveAxis3d(ax) | GizmoHandleKind::ScaleAxis3d(ax) => {
                    start_axis_param =
                        closest_point_param_on_axis(ray, start_world_pos, ax.unit_vec())
                            .unwrap_or(0.0);
                }
                GizmoHandleKind::MovePlaneXz3d => {
                    start_plane_hit = intersect_ray_plane(ray, start_world_pos, Vec3::Y)
                        .unwrap_or(start_world_pos);
                }
                _ => {}
            }
        }
    }

    gizmo.active_snap_guides.clear();
    gizmo.active_drag = Some(ActiveGizmoDrag {
        target: el.target.clone(),
        handle,
        start_cursor_frame: cursor_frame,
        last_cursor_frame: cursor_frame,
        moved: false,
        start_pos_norm: Vec2::from_array(pos_norm),
        start_pivot_uv: Vec2::from_array(pivot_uv),
        start_bounds_uv: bounds_uv,
        start_scale_2d: scale_2d,
        start_rot_deg_2d: rot_deg_2d,
        start_pivot_dist_px,
        start_angle_screen_rad,
        start_2d_inv_basis: el.effective_drag_2d_inv_basis(),
        start_world_pos,
        start_world_rot,
        start_world_scale,
        start_axis_param,
        start_plane_hit,
        start_ray,
        start_gizmo_scale_3d,
        pivot_offset_3d,
        drag_camera_3d,
    });
}

/// Pure 3D drag step: given the drag baseline, the (frozen-for-camera-targets) view snapshot and
/// the current cursor, returns the next `(world_pos, world_rot, world_scale)` for the element's TRUE
/// transform (the handle-anchor `pivot_offset_3d` is removed again so the active `StageCamera` eye
/// and rotation receive exactly the dragged world-space delta).
pub fn compute_3d_drag_transform(
    drag: &ActiveGizmoDrag,
    cam: &StageCamera3dSnapshot,
    mapping: &CanvasViewportMapping,
    cursor_frame: Vec2,
    shift_held: bool,
) -> Option<(Vec3, Quat, Vec3)> {
    let vp = Mat4::from_cols_array(&cam.view_proj);
    let cam_pos = Vec3::from_array(cam.camera_pos);
    let uv = mapping.frame_to_uv(cursor_frame);
    let base_pos = drag.start_world_pos - drag.pivot_offset_3d;
    match drag.handle {
        GizmoHandleKind::MoveAxis3d(ax) => {
            let ray = unproject_uv_to_world_ray(vp, cam_pos, uv)?;
            let t_now = closest_point_param_on_axis(ray, drag.start_world_pos, ax.unit_vec())?;
            let delta = snap_3d_scalar(t_now - drag.start_axis_param, shift_held);
            Some((
                base_pos + ax.unit_vec() * delta,
                drag.start_world_rot,
                drag.start_world_scale,
            ))
        }
        GizmoHandleKind::MovePlaneXz3d => {
            let ray = unproject_uv_to_world_ray(vp, cam_pos, uv)?;
            let hit_now = intersect_ray_plane(ray, drag.start_world_pos, Vec3::Y)?;
            let raw_delta = hit_now - drag.start_plane_hit;
            let delta = Vec3::new(
                snap_3d_scalar(raw_delta.x, shift_held),
                0.0,
                snap_3d_scalar(raw_delta.z, shift_held),
            );
            Some((base_pos + delta, drag.start_world_rot, drag.start_world_scale))
        }
        GizmoHandleKind::RotateAxis3d(ax) => {
            let angle_rad = unproject_uv_to_world_ray(vp, cam_pos, uv)
                .and_then(|ray_now| {
                    drag.start_ray.and_then(|ray_start| {
                        compute_ring_rotation_delta_rad(
                            ray_start,
                            ray_now,
                            drag.start_world_pos,
                            ax.unit_vec(),
                        )
                    })
                })
                .unwrap_or_else(|| {
                    // Smooth screen-space fallback when viewing a ring nearly edge-on.
                    ((cursor_frame.x - drag.start_cursor_frame.x)
                        - (cursor_frame.y - drag.start_cursor_frame.y))
                        * 0.012
                });
            let snapped_deg = snap_rotation_deg(angle_rad.to_degrees(), shift_held);
            let next_rot = (Quat::from_axis_angle(ax.unit_vec(), snapped_deg.to_radians())
                * drag.start_world_rot)
                .normalize();
            Some((base_pos, next_rot, drag.start_world_scale))
        }
        GizmoHandleKind::ScaleAxis3d(ax) => {
            let ratio = unproject_uv_to_world_ray(vp, cam_pos, uv)
                .and_then(|ray| {
                    closest_point_param_on_axis(ray, drag.start_world_pos, ax.unit_vec())
                })
                .map(|t_now| {
                    (1.0 + (t_now - drag.start_axis_param) / drag.start_gizmo_scale_3d.max(1e-3))
                        .clamp(0.05, 50.0)
                })
                .unwrap_or(1.0);
            let mut sc = drag.start_world_scale;
            match ax {
                GizmoAxis3d::X => sc.x = snap_scale(sc.x * ratio, shift_held),
                GizmoAxis3d::Y => sc.y = snap_scale(sc.y * ratio, shift_held),
                GizmoAxis3d::Z => sc.z = snap_scale(sc.z * ratio, shift_held),
            }
            Some((base_pos, drag.start_world_rot, sc))
        }
        GizmoHandleKind::ScaleUniform3d => {
            let d = (cursor_frame.x - drag.start_cursor_frame.x)
                - (cursor_frame.y - drag.start_cursor_frame.y);
            let factor = snap_scale((1.0 + d / 160.0).clamp(0.05, 50.0), shift_held);
            Some((
                base_pos,
                drag.start_world_rot,
                (drag.start_world_scale * factor).max(Vec3::splat(0.05)),
            ))
        }
        _ => None,
    }
}

fn resolve_live_mapping(
    q_frame: &Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportFrame>>,
    q_img: &Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    canvas: Option<&HirakuCanvas>,
    snapshot: &StageInspectSnapshot,
) -> Option<CanvasViewportMapping> {
    let (frame_comp, frame_tf) = q_frame.single().ok()?;
    if let Ok((img_comp, img_tf)) = q_img.single()
        && let Some(m) =
            CanvasViewportMapping::from_computed_nodes(frame_comp, frame_tf, img_comp, img_tf)
    {
        return Some(m);
    }
    let f_size = frame_comp.size() * frame_comp.inverse_scale_factor();
    if f_size.x <= 1.0 || f_size.y <= 1.0 {
        return None;
    }
    let res = canvas
        .map(|c| c.size)
        .filter(|s| s.x > 0 && s.y > 0)
        .unwrap_or_else(|| {
            let [u0, v0, u1, v1] = snapshot.effective_stage_uv_rect();
            let sw = (u1 - u0).max(1e-6);
            let sh = (v1 - v0).max(1e-6);
            UVec2::new(
                ((snapshot.canvas_size[0].max(16) as f32) / sw).round().max(16.0) as u32,
                ((snapshot.canvas_size[1].max(9) as f32) / sh).round().max(9.0) as u32,
            )
        });
    Some(CanvasViewportMapping::from_frame_and_resolution(f_size, 4.0, res))
}

#[allow(clippy::too_many_arguments)]
fn drive_active_gizmo_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    panel_win: PanelWindowQuery,
    q_frame: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportFrame>>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    canvas: Option<Res<HirakuCanvas>>,
    playback: Res<ViewportPlaybackState>,
    snapshot: Res<StageInspectSnapshot>,
    mut project: ResMut<EditorProject>,
    mut script_editor: Option<ResMut<ScriptEditorState>>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut gizmo_cache: Option<ResMut<ProjectGizmoCache>>,
    mut stage_cmds: MessageWriter<StageEditCommand>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if gizmo.active_drag.is_none() {
        return;
    }
    if !playback.paused || !gizmo.enabled {
        gizmo.active_drag = None;
        gizmo.active_snap_guides.clear();
        return;
    }

    let shift_held = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    if mouse.pressed(MouseButton::Left) {
        let (Ok((frame_comp, frame_tf)), Some(screen_cursor)) =
            (q_frame.single(), panel_win.cursor(DetachablePanel::GameViewport))
        else {
            return;
        };
        let Some(cursor_frame) =
            CanvasViewportMapping::screen_to_frame(screen_cursor, frame_comp, frame_tf)
        else {
            return;
        };
        let Some(mapping) = resolve_live_mapping(&q_frame, &q_img, canvas.as_deref(), &snapshot)
        else {
            return;
        };

        let mut drag = gizmo.active_drag.take().unwrap();
        if cursor_frame.distance_squared(drag.last_cursor_frame) < 0.04 && !keys.is_changed() {
            gizmo.active_drag = Some(drag);
            return;
        }
        drag.last_cursor_frame = cursor_frame;
        if cursor_frame.distance(drag.start_cursor_frame) >= 1.0 {
            drag.moved = true;
        }

        match drag.handle {
            GizmoHandleKind::Move2d => {
                let elem_inv_basis = snapshot
                    .find(&drag.target)
                    .and_then(StageInspectElement::effective_drag_2d_inv_basis)
                    .or(drag.start_2d_inv_basis)
                    .unwrap_or_else(|| snapshot.effective_camera_2d_inv_basis());
                let (snapped_pos, next_pivot, next_bounds, guides) = compute_2d_move_drag(
                    drag.start_pos_norm,
                    drag.start_pivot_uv,
                    drag.start_bounds_uv,
                    cursor_frame - drag.start_cursor_frame,
                    mapping.canvas_size,
                    snapshot.effective_stage_uv_rect(),
                    elem_inv_basis,
                    shift_held,
                );
                gizmo.active_snap_guides = guides;
                gizmo.live_2d = Some(Live2dOverride {
                    target: drag.target.clone(),
                    position_norm: snapped_pos.to_array(),
                    pivot_uv: next_pivot.to_array(),
                    bounds_uv: next_bounds,
                    scale: drag.start_scale_2d,
                    rotation_deg: drag.start_rot_deg_2d,
                });
                gizmo.dirty_unapplied = true;
                stage_cmds.write(StageEditCommand::SetTransform2dOverride {
                    target: drag.target.clone(),
                    position_norm: Some(snapped_pos.to_array()),
                    offset_px: None,
                    scale: Some(drag.start_scale_2d),
                    rotation_deg: Some(drag.start_rot_deg_2d),
                });
            }
            GizmoHandleKind::ScaleCorner2d(_) | GizmoHandleKind::ScaleUniform2d => {
                gizmo.active_snap_guides.clear();
                let pivot_frame = mapping.uv_to_frame(drag.start_pivot_uv);
                let ratio = if matches!(drag.handle, GizmoHandleKind::ScaleCorner2d(_)) {
                    (cursor_frame.distance(pivot_frame) / drag.start_pivot_dist_px.max(8.0))
                        .clamp(0.05, 50.0)
                } else {
                    let dy = drag.start_cursor_frame.y - cursor_frame.y;
                    let dx = cursor_frame.x - drag.start_cursor_frame.x;
                    (1.0 + (dx + dy) / 180.0).clamp(0.05, 50.0)
                };
                let next_scale = snap_scale(drag.start_scale_2d * ratio, shift_held);
                let eff_ratio = next_scale / drag.start_scale_2d.max(0.05);
                let px = drag.start_pivot_uv.x;
                let py = drag.start_pivot_uv.y;
                let next_bounds = [
                    px + (drag.start_bounds_uv[0] - px) * eff_ratio,
                    py + (drag.start_bounds_uv[1] - py) * eff_ratio,
                    px + (drag.start_bounds_uv[2] - px) * eff_ratio,
                    py + (drag.start_bounds_uv[3] - py) * eff_ratio,
                ];
                gizmo.live_2d = Some(Live2dOverride {
                    target: drag.target.clone(),
                    position_norm: drag.start_pos_norm.to_array(),
                    pivot_uv: drag.start_pivot_uv.to_array(),
                    bounds_uv: next_bounds,
                    scale: next_scale,
                    rotation_deg: drag.start_rot_deg_2d,
                });
                gizmo.dirty_unapplied = true;
                stage_cmds.write(StageEditCommand::SetTransform2dOverride {
                    target: drag.target.clone(),
                    position_norm: Some(drag.start_pos_norm.to_array()),
                    offset_px: None,
                    scale: Some(next_scale),
                    rotation_deg: Some(drag.start_rot_deg_2d),
                });
            }
            GizmoHandleKind::Rotate2d => {
                gizmo.active_snap_guides.clear();
                let pivot_frame = mapping.uv_to_frame(drag.start_pivot_uv);
                let d = cursor_frame - pivot_frame;
                if d.length_squared() > 4.0 {
                    let angle_now = d.y.atan2(d.x);
                    // Screen `+Y` is down, while Hiraku `rotation_deg` (`Quat::from_rotation_z`) is CCW.
                    let mut delta_rad = -(angle_now - drag.start_angle_screen_rad);
                    while delta_rad > std::f32::consts::PI {
                        delta_rad -= std::f32::consts::TAU;
                    }
                    while delta_rad < -std::f32::consts::PI {
                        delta_rad += std::f32::consts::TAU;
                    }
                    let next_rot = snap_rotation_deg(
                        drag.start_rot_deg_2d + delta_rad.to_degrees(),
                        shift_held,
                    );
                    gizmo.live_2d = Some(Live2dOverride {
                        target: drag.target.clone(),
                        position_norm: drag.start_pos_norm.to_array(),
                        pivot_uv: drag.start_pivot_uv.to_array(),
                        bounds_uv: drag.start_bounds_uv,
                        scale: drag.start_scale_2d,
                        rotation_deg: next_rot,
                    });
                    gizmo.dirty_unapplied = true;
                    stage_cmds.write(StageEditCommand::SetTransform2dOverride {
                        target: drag.target.clone(),
                        position_norm: Some(drag.start_pos_norm.to_array()),
                        offset_px: None,
                        scale: Some(drag.start_scale_2d),
                        rotation_deg: Some(next_rot),
                    });
                }
            }
            GizmoHandleKind::MoveAxis3d(_)
            | GizmoHandleKind::MovePlaneXz3d
            | GizmoHandleKind::RotateAxis3d(_)
            | GizmoHandleKind::ScaleAxis3d(_)
            | GizmoHandleKind::ScaleUniform3d => {
                // Camera-moving targets use the camera frozen at drag start (no feedback loop).
                let cam = drag.drag_camera_3d.or(snapshot.camera_3d);
                if let Some(cam) = cam
                    && let Some((next_pos, next_rot, next_scale)) = compute_3d_drag_transform(
                        &drag,
                        &cam,
                        &mapping,
                        cursor_frame,
                        shift_held,
                    )
                {
                    gizmo.live_3d = Some(Live3dOverride {
                        target: drag.target.clone(),
                        world_pos: next_pos.to_array(),
                        world_rot_quat: next_rot.to_array(),
                        world_scale: next_scale.to_array(),
                    });
                    gizmo.dirty_unapplied = true;
                    stage_cmds.write(StageEditCommand::SetTransform3dOverride {
                        target: drag.target.clone(),
                        world_pos: Some(next_pos.to_array()),
                        world_rot_quat: Some(next_rot.to_array()),
                        world_scale: Some(next_scale.to_array()),
                    });
                }
            }
        }

        gizmo.active_drag = Some(drag);
        redraw.write(RequestRedraw);
        return;
    }

    // Mouse released: end drag & commit one single atomic Undo-safe edit when auto-apply is enabled
    // for this target domain (2D `.hks` follows `auto_apply`; 3D `.stage.hson` defaults to explicit
    // `Apply` via `auto_apply_3d = false` and never writes directly to disk!).
    let finished = gizmo.active_drag.take().unwrap();
    gizmo.active_snap_guides.clear();
    if finished.moved
        && let Some(el) = find_selected_element(&snapshot, Some(&finished.target)).cloned()
        && if el.is_3d {
            gizmo.auto_apply_3d
        } else {
            gizmo.auto_apply
        }
    {
        let mut fallback_cache = ProjectGizmoCache::default();
        let cache = gizmo_cache.as_deref_mut().unwrap_or(&mut fallback_cache);
        commit_current_element_writeback_with_cache(
            &mut project,
            script_editor.as_deref_mut(),
            &snapshot,
            &el,
            &mut gizmo,
            cache,
        );
    }
    redraw.write(RequestRedraw);
}

fn handle_stage_pick_results(
    mut results: MessageReader<StagePickResult>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    for res in results.read() {
        // Strictly accept ONLY the exact in-flight pick request (`pending_pick_request_id == Some(id)`)
        // so unsolicited or delayed pick results from a previous project epoch are never applied!
        if gizmo.pending_pick_request_id == Some(res.request_id) {
            gizmo.pending_pick_request_id = None;
            if gizmo.selected != res.hit {
                gizmo.selected = res.hit.clone();
                gizmo.hovered_handle = None;
                gizmo.live_2d = None;
                gizmo.live_3d = None;
                gizmo.dirty_unapplied = false;
                redraw.write(RequestRedraw);
            }
        }
    }
}

fn handle_viewport_gizmo_shortcuts(
    view_mode: Option<Res<AppViewMode>>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<CodeEditorSurface>)>>,
    playback: Res<ViewportPlaybackState>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if view_mode.as_deref() == Some(&AppViewMode::Hub) {
        return;
    }
    if !playback.paused || !(playback.hovered || playback.focused) {
        return;
    }
    if focus.get().is_some_and(|e| editable.contains(e)) {
        return;
    }
    let cmd = keys.any_pressed([
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::AltLeft,
        KeyCode::AltRight,
    ]);
    if cmd {
        return;
    }
    if keys.just_pressed(KeyCode::KeyW) {
        gizmo.enabled = true;
        gizmo.tool = GizmoToolMode::Transform;
        redraw.write(RequestRedraw);
    } else if keys.just_pressed(KeyCode::KeyE) {
        gizmo.enabled = true;
        gizmo.tool = GizmoToolMode::Rotate;
        redraw.write(RequestRedraw);
    } else if keys.just_pressed(KeyCode::KeyR) {
        gizmo.enabled = true;
        gizmo.tool = GizmoToolMode::Scale;
        redraw.write(RequestRedraw);
    } else if keys.just_pressed(KeyCode::Escape) && gizmo.active_drag.is_none() && gizmo.selected.is_some() {
        gizmo.selected = None;
        gizmo.hovered_handle = None;
        redraw.write(RequestRedraw);
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_pause_transitions_and_external_undo(
    view_mode: Option<Res<AppViewMode>>,
    playback: Res<ViewportPlaybackState>,
    freeze: Res<ViewportSeekFreezeState>,
    status: Option<Res<RuntimeControlStatus>>,
    project: Res<EditorProject>,
    mut gizmo: ResMut<ViewportGizmoState>,
    mut stage_cmds: MessageWriter<StageEditCommand>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if gizmo.last_observed_project_root.as_ref() != Some(&project.root) {
        let had_previous = gizmo.last_observed_project_root.is_some();
        gizmo.reset_for_project_switch(
            project.root.clone(),
            project.content_revision,
            playback.paused,
        );
        if had_previous && gizmo.last_sent_3d_flags != (false, false) {
            gizmo.last_sent_3d_flags = (false, false);
            stage_cmds.write(StageEditCommand::SetEditOverlayFlags {
                show_3d_grid: false,
                show_3d_anchors: false,
            });
        }
        return;
    }

    if view_mode.as_deref() == Some(&AppViewMode::Hub) {
        gizmo.last_observed_paused = playback.paused;
        gizmo.last_observed_content_rev = project.content_revision;
        return;
    }

    // Detect Pause <-> Play transitions
    if gizmo.last_observed_paused != playback.paused {
        let was_paused = gizmo.last_observed_paused;
        gizmo.last_observed_paused = playback.paused;

        if was_paused && !playback.paused {
            // Transitioned Paused -> Live Play: clear overrides & 3D edit grid, and if `.hks`
            // edits were committed while paused without reloading the VM yet, hot-sync at current line!
            let need_hot_sync = gizmo.pending_runtime_sync && !freeze.is_frozen();
            gizmo.clear_for_play();
            stage_cmds.write(StageEditCommand::ClearTransformOverride { target: None });
            if gizmo.last_sent_3d_flags != (false, false) {
                gizmo.last_sent_3d_flags = (false, false);
                stage_cmds.write(StageEditCommand::SetEditOverlayFlags {
                    show_3d_grid: false,
                    show_3d_anchors: false,
                });
            }
            if need_hot_sync
                && let Some(st) = status.as_deref()
                && let Some(script) = st.current_script.clone()
            {
                preview_req.write(PreviewLaunchRequest {
                    origin_project_root: project.root.clone(),
                    origin_project_epoch: project.session_id,
                    script_path: Some(script),
                    target_line: st.current_line,
                    preserve_pause: false,
                });
            }
            redraw.write(RequestRedraw);
        } else if !was_paused && playback.paused {
            // Transitioned Live Play -> Paused: restore 3D grid flag if enabled
            if gizmo.enabled && gizmo.show_3d_grid {
                gizmo.last_sent_3d_flags = (true, true);
                stage_cmds.write(StageEditCommand::SetEditOverlayFlags {
                    show_3d_grid: true,
                    show_3d_anchors: true,
                });
            }
            redraw.write(RequestRedraw);
        }
    }

    // When a seek/jump finishes, clear stale cached overrides so fresh snapshot takes over cleanly.
    if freeze.is_frozen() && gizmo.active_drag.is_none() {
        gizmo.live_2d = None;
        gizmo.live_3d = None;
        gizmo.dirty_unapplied = false;
        gizmo.pending_runtime_sync = false;
        gizmo.invalidated_spans.clear();
    }

    // Detect external buffer changes while paused (e.g. `Cmd+Z` Undo / `Cmd+Shift+Z` Redo / Inspector edit).
    // Only the exact `content_revision` authored by Gizmo's own commit is ignored so an immediate
    // `Cmd+Z` Undo right after Gizmo Apply ALWAYS clears overrides and hot-syncs the Viewport!
    if gizmo.last_observed_content_rev != project.content_revision {
        let new_rev = project.content_revision;
        gizmo.last_observed_content_rev = new_rev;
        if gizmo.last_self_authored_revision != Some(new_rev) {
            gizmo.last_self_authored_revision = None;
            if playback.paused && gizmo.active_drag.is_none() && !freeze.is_frozen() {
                gizmo.live_2d = None;
                gizmo.live_3d = None;
                gizmo.dirty_unapplied = false;
                gizmo.pending_runtime_sync = false;
                gizmo.invalidated_spans.clear();
                stage_cmds.write(StageEditCommand::ClearTransformOverride { target: None });
                if let Some(st) = status.as_deref()
                    && st.ready
                    && !st.settling
                    && !matches!(
                        st.restart,
                        hiraku_engine::runtime_control::RestartState::Compiling
                            | hiraku_engine::runtime_control::RestartState::Applying
                    )
                    && let Some(script) = st.current_script.clone()
                    && project.documents.contains_key(&script)
                {
                    preview_req.write(PreviewLaunchRequest {
                        origin_project_root: project.root.clone(),
                        origin_project_epoch: project.session_id,
                        script_path: Some(script),
                        target_line: st.current_line,
                        preserve_pause: true,
                    });
                }
                redraw.write(RequestRedraw);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// UI Synchronization & Pooled Vector Overlay Rendering
// ---------------------------------------------------------------------------

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct GizmoBarsQueries<'w, 's> {
    bars_root: Query<'w, 's, &'static mut Node, With<ViewportGizmoBarsRoot>>,
    context_row: Query<
        'w,
        's,
        &'static mut Node,
        (With<GizmoContextBarRow>, Without<ViewportGizmoBarsRoot>),
    >,
    toggle_btn: Query<
        'w,
        's,
        (&'static mut BackgroundColor, &'static mut BorderColor),
        (
            With<GizmoToggleEnabledBtn>,
            Without<GizmoToolBtn>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoAutoApplyBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
        ),
    >,
    tool_btns: Query<
        'w,
        's,
        (
            &'static GizmoToolBtn,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            Without<GizmoToggleEnabledBtn>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoAutoApplyBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
        ),
    >,
    grid_btn: Query<
        'w,
        's,
        (
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            With<Gizmo3dGridBtn>,
            Without<ViewportGizmoBarsRoot>,
            Without<GizmoContextBarRow>,
            Without<GizmoToggleEnabledBtn>,
            Without<GizmoToolBtn>,
            Without<GizmoAutoApplyBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
            Without<GizmoCopySnippetBtn>,
            Without<GizmoInsertOverrideBtn>,
            Without<GizmoRevertBtn>,
        ),
    >,
    auto_btn: Query<
        'w,
        's,
        (&'static mut BackgroundColor, &'static mut BorderColor),
        (
            With<GizmoAutoApplyBtn>,
            Without<GizmoToggleEnabledBtn>,
            Without<GizmoToolBtn>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
        ),
    >,
    title_text: Query<
        'w,
        's,
        (&'static mut Text, &'static mut TextColor),
        (
            With<GizmoSelectedTitleText>,
            Without<GizmoReadoutText>,
            Without<GizmoProvenanceText>,
        ),
    >,
    readout_text: Query<
        'w,
        's,
        &'static mut Text,
        (
            With<GizmoReadoutText>,
            Without<GizmoSelectedTitleText>,
            Without<GizmoProvenanceText>,
        ),
    >,
    prov_pill: Query<
        'w,
        's,
        (&'static mut Node, &'static mut BorderColor),
        (
            With<GizmoProvenancePill>,
            Without<ViewportGizmoBarsRoot>,
            Without<GizmoContextBarRow>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoApplyBtn>,
            Without<GizmoCopySnippetBtn>,
            Without<GizmoInsertOverrideBtn>,
            Without<GizmoRevertBtn>,
        ),
    >,
    prov_text: Query<
        'w,
        's,
        (&'static mut Text, &'static mut TextColor),
        (
            With<GizmoProvenanceText>,
            Without<GizmoSelectedTitleText>,
            Without<GizmoReadoutText>,
        ),
    >,
    apply_btn: Query<
        'w,
        's,
        (
            &'static mut Node,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        (
            With<GizmoApplyBtn>,
            Without<ViewportGizmoBarsRoot>,
            Without<GizmoContextBarRow>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoCopySnippetBtn>,
            Without<GizmoInsertOverrideBtn>,
            Without<GizmoRevertBtn>,
        ),
    >,
    copy_btn: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<GizmoCopySnippetBtn>,
            Without<ViewportGizmoBarsRoot>,
            Without<GizmoContextBarRow>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
            Without<GizmoInsertOverrideBtn>,
            Without<GizmoRevertBtn>,
        ),
    >,
    insert_btn: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<GizmoInsertOverrideBtn>,
            Without<ViewportGizmoBarsRoot>,
            Without<GizmoContextBarRow>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
            Without<GizmoCopySnippetBtn>,
            Without<GizmoRevertBtn>,
        ),
    >,
    revert_btn: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<GizmoRevertBtn>,
            Without<ViewportGizmoBarsRoot>,
            Without<GizmoContextBarRow>,
            Without<Gizmo3dGridBtn>,
            Without<GizmoProvenancePill>,
            Without<GizmoApplyBtn>,
            Without<GizmoCopySnippetBtn>,
            Without<GizmoInsertOverrideBtn>,
        ),
    >,
}

fn style_toggle_pill(bg: &mut BackgroundColor, border: &mut BorderColor, active: bool) {
    let want_bg = if active {
        colors::ROW_SELECTED_BG
    } else {
        Color::NONE
    };
    let want_border = BorderColor::all(if active {
        colors::ROW_SELECTED_BORDER
    } else {
        colors::PANEL_BORDER
    });
    if bg.0 != want_bg {
        bg.0 = want_bg;
    }
    if *border != want_border {
        *border = want_border;
    }
}

fn set_display_if_changed(node: &mut Node, want: Display) {
    if node.display != want {
        node.display = want;
    }
}

#[derive(Clone, PartialEq)]
struct CachedUiPlanKey {
    root: std::path::PathBuf,
    content_rev: u64,
    snapshot_rev: u64,
    target: StageInspectTarget,
    pos_norm: [f32; 2],
    scale: f32,
    rot_deg: f32,
    span_invalidated: bool,
}

#[allow(clippy::too_many_arguments)]
fn sync_gizmo_bars_ui(
    playback: Res<ViewportPlaybackState>,
    status: Option<Res<RuntimeControlStatus>>,
    snapshot: Res<StageInspectSnapshot>,
    project: Res<EditorProject>,
    script_editor: Option<Res<ScriptEditorState>>,
    gizmo: Res<ViewportGizmoState>,
    mut gizmo_cache: Option<ResMut<ProjectGizmoCache>>,
    mut cached_2d_plan: Local<Option<(CachedUiPlanKey, GizmoWritebackPlan)>>,
    mut q: GizmoBarsQueries,
) {
    let Ok(mut root_node) = q.bars_root.single_mut() else {
        return;
    };
    if !playback.paused {
        set_display_if_changed(&mut root_node, Display::None);
        return;
    }
    set_display_if_changed(&mut root_node, Display::Flex);

    if let Ok((mut bg, mut border)) = q.toggle_btn.single_mut() {
        style_toggle_pill(&mut bg, &mut border, gizmo.enabled);
    }
    for (btn, mut bg, mut border) in &mut q.tool_btns {
        style_toggle_pill(&mut bg, &mut border, gizmo.enabled && gizmo.tool == btn.0);
    }
    if let Ok((mut node, mut bg, mut border)) = q.grid_btn.single_mut() {
        set_display_if_changed(
            &mut node,
            if snapshot.camera_3d.is_some() {
                Display::Flex
            } else {
                Display::None
            },
        );
        style_toggle_pill(&mut bg, &mut border, gizmo.show_3d_grid);
    }
    if let Ok((mut bg, mut border)) = q.auto_btn.single_mut() {
        style_toggle_pill(&mut bg, &mut border, gizmo.auto_apply);
    }
    if let Ok(mut ctx_row) = q.context_row.single_mut() {
        set_display_if_changed(
            &mut ctx_row,
            if gizmo.enabled {
                Display::Flex
            } else {
                Display::None
            },
        );
    }
    if !gizmo.enabled {
        return;
    }

    let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref()) else {
        if let Ok((mut txt, mut col)) = q.title_text.single_mut() {
            let hint = if !gizmo_captures_viewport_pointer(
                &playback,
                Some(&gizmo),
                Some(&snapshot),
                status.as_deref(),
            ) {
                "UI Screen (Paused) — Click in Viewport or press Play (F5) to interact"
            } else {
                "Edit Mode — Click a stage element in Viewport to select & transform, or press Play (F5)"
            };
            if txt.0 != hint {
                txt.0 = hint.to_string();
            }
            col.0 = colors::TEXT_MUTED;
        }
        if let Ok(mut r) = q.readout_text.single_mut() && !r.0.is_empty() {
            r.0.clear();
        }
        if let Ok((mut n, _)) = q.prov_pill.single_mut() {
            set_display_if_changed(&mut n, Display::None);
        }
        if let Ok((mut n, _, _)) = q.apply_btn.single_mut() {
            set_display_if_changed(&mut n, Display::None);
        }
        if let Ok(mut n) = q.copy_btn.single_mut() {
            set_display_if_changed(&mut n, Display::None);
        }
        if let Ok(mut n) = q.insert_btn.single_mut() {
            set_display_if_changed(&mut n, Display::None);
        }
        if let Ok(mut n) = q.revert_btn.single_mut() {
            set_display_if_changed(&mut n, Display::None);
        }
        return;
    };

    if let Ok((mut txt, mut col)) = q.title_text.single_mut() {
        let desired = if el.label.is_empty() {
            format!("{:?}", el.target)
        } else {
            el.label.clone()
        };
        if txt.0 != desired {
            txt.0 = desired;
        }
        col.0 = colors::TEXT_PRIMARY;
    }

    let readout = format_element_readout(el, &gizmo);
    if let Ok(mut r) = q.readout_text.single_mut()
        && r.0 != readout
    {
        r.0 = readout;
    }

    let hson_target_3d = to_stage_hson_target(el);
    let is_static_hson_3d = el.is_3d && hson_target_3d.is_some();
    let is_preview_only_3d = el.is_3d && hson_target_3d.is_none();

    let plan_2d = if !el.is_3d {
        let (pos_norm, _, _, scale, rot_deg) = effective_2d_values(el, &gizmo);
        let span_invalidated = el.provenance.as_ref().is_some_and(|p| {
            gizmo
                .invalidated_spans
                .contains(&(p.script_path.clone(), p.line))
        });
        let un_flushed = el
            .provenance
            .as_ref()
            .and_then(|p| {
                script_editor
                    .as_deref()
                    .and_then(|se| se.live_hks_buffer_source(&p.script_path))
            })
            .is_some_and(|(_, synced)| !synced);
        let key = CachedUiPlanKey {
            root: project.root.clone(),
            content_rev: project.content_revision,
            snapshot_rev: snapshot.revision,
            target: el.target.clone(),
            pos_norm,
            scale,
            rot_deg,
            span_invalidated,
        };
        if !un_flushed
            && let Some((prev_key, prev_plan)) = cached_2d_plan.as_ref()
            && *prev_key == key
        {
            Some(prev_plan.clone())
        } else {
            let mut fallback_cache = ProjectGizmoCache::default();
            let cache = gizmo_cache.as_deref_mut().unwrap_or(&mut fallback_cache);
            let computed = build_writeback_plan_for_element(
                &project,
                script_editor.as_deref(),
                &snapshot,
                el,
                &gizmo,
                cache,
            );
            if !un_flushed {
                *cached_2d_plan = Some((key, computed.clone()));
            }
            Some(computed)
        }
    } else {
        None
    };

    let is_static = is_static_hson_3d
        || plan_2d
            .as_ref()
            .is_some_and(|p| matches!(p, GizmoWritebackPlan::InPlaceEdit { .. }));

    if let (Ok((mut pill_node, mut pill_border)), Ok((mut p_txt, mut p_col))) =
        (q.prov_pill.single_mut(), q.prov_text.single_mut())
    {
        if is_preview_only_3d {
            set_display_if_changed(&mut pill_node, Display::Flex);
            let badge = if let Some(prov) = el.provenance.as_ref() {
                format!("3D Preview Only: {}:{}", prov.script_path, prov.line)
            } else {
                "3D Preview Only (copy pose)".to_string()
            };
            if p_txt.0 != badge {
                p_txt.0 = badge;
            }
            p_col.0 = colors::PAUSE_AMBER;
            *pill_border = BorderColor::all(colors::PAUSE_AMBER.with_alpha(0.55));
        } else if is_static_hson_3d {
            set_display_if_changed(&mut pill_node, Display::Flex);
            let stage_label = el
                .stage_asset_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(".stage.hson");
            let badge = match hson_target_3d.as_ref() {
                Some(StageHsonTarget::Camera { id: Some(cam_id) }) => {
                    format!("{stage_label} · camera:{cam_id}")
                }
                Some(StageHsonTarget::Anchor { id }) => {
                    format!("{stage_label} · anchor:{id}")
                }
                _ => format!("{stage_label} (3D)"),
            };
            if p_txt.0 != badge {
                p_txt.0 = badge;
            }
            p_col.0 = colors::PLAY_GREEN;
            *pill_border = BorderColor::all(colors::PLAY_GREEN.with_alpha(0.55));
        } else if let Some(prov) = el.provenance.as_ref() {
            set_display_if_changed(&mut pill_node, Display::Flex);
            let badge = if is_static {
                format!("{}:{}", prov.script_path, prov.line)
            } else {
                format!("Dynamic: {}:{}", prov.script_path, prov.line)
            };
            if p_txt.0 != badge {
                p_txt.0 = badge;
            }
            let accent = if is_static {
                colors::PLAY_GREEN
            } else {
                colors::PAUSE_AMBER
            };
            p_col.0 = accent;
            *pill_border = BorderColor::all(accent.with_alpha(0.55));
        } else {
            set_display_if_changed(&mut pill_node, Display::Flex);
            let badge = "Dynamic (no static literal)";
            if p_txt.0 != badge {
                p_txt.0 = badge.to_string();
            }
            p_col.0 = colors::PAUSE_AMBER;
            *pill_border = BorderColor::all(colors::PAUSE_AMBER.with_alpha(0.55));
        }
    }

    let has_revertable =
        gizmo.dirty_unapplied || el.has_override || gizmo.live_2d.is_some() || gizmo.live_3d.is_some();

    if let Ok((mut n, mut bg, mut border)) = q.apply_btn.single_mut() {
        let auto_on = if el.is_3d {
            gizmo.auto_apply_3d
        } else {
            gizmo.auto_apply
        };
        let show_apply = is_static && (!auto_on || gizmo.dirty_unapplied);
        set_display_if_changed(&mut n, if show_apply { Display::Flex } else { Display::None });
        style_toggle_pill(&mut bg, &mut border, gizmo.dirty_unapplied);
    }
    if let Ok(mut n) = q.copy_btn.single_mut() {
        let show_copy = is_preview_only_3d || (!el.is_3d && !is_static);
        set_display_if_changed(&mut n, if show_copy { Display::Flex } else { Display::None });
    }
    if let Ok(mut n) = q.insert_btn.single_mut() {
        let can_insert = !el.is_3d
            && !is_static
            && (plan_2d.as_ref().is_some_and(|p| {
                matches!(
                    p,
                    GizmoWritebackPlan::DynamicFallback {
                        insert_line_after: Some(_),
                        ..
                    }
                )
            }) || project.active_tab.is_some());
        set_display_if_changed(&mut n, if can_insert { Display::Flex } else { Display::None });
    }
    if let Ok(mut n) = q.revert_btn.single_mut() {
        set_display_if_changed(
            &mut n,
            if has_revertable {
                Display::Flex
            } else {
                Display::None
            },
        );
    }
}

fn format_element_readout(el: &StageInspectElement, gizmo: &ViewportGizmoState) -> String {
    if el.is_3d {
        let (pos, rot_q, sc) = effective_3d_values(el, gizmo);
        let (yaw, pitch, roll) = Quat::from_array(rot_q).to_euler(EulerRot::YXZ);
        format!(
            "pos ({:.2}, {:.2}, {:.2}) · rot ({:.0}°, {:.0}°, {:.0}°) · scale ({:.2}, {:.2}, {:.2})",
            pos[0],
            pos[1],
            pos[2],
            pitch.to_degrees(),
            yaw.to_degrees(),
            roll.to_degrees(),
            sc[0],
            sc[1],
            sc[2]
        )
    } else {
        let (pos, _piv, _b, sc, rot) = effective_2d_values(el, gizmo);
        format!(
            "pos ({:.3}, {:.3}) · scale {:.2} · rot {:.1}°",
            pos[0], pos[1], sc, rot
        )
    }
}

struct VectorLineDraw {
    p0: Vec2,
    p1: Vec2,
    thickness: f32,
    color: Color,
}

struct VectorMarkerDraw {
    center: Vec2,
    size: f32,
    round_radius: f32,
    rotation_rad: f32,
    fill: Color,
    border: Color,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn render_gizmo_vector_overlay(
    playback: Res<ViewportPlaybackState>,
    status: Option<Res<RuntimeControlStatus>>,
    freeze: Res<ViewportSeekFreezeState>,
    canvas: Option<Res<HirakuCanvas>>,
    snapshot: Res<StageInspectSnapshot>,
    gizmo: Res<ViewportGizmoState>,
    q_frame: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportFrame>>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    mut q_root: Query<&mut Node, With<ViewportGizmoOverlayRoot>>,
    mut q_lines: Query<
        (&GizmoPoolLine, &mut Node, &mut UiTransform, &mut BackgroundColor),
        (
            Without<ViewportGizmoOverlayRoot>,
            Without<GizmoPoolMarker>,
            Without<GizmoFloatingReadoutPill>,
        ),
    >,
    mut q_markers: Query<
        (
            &GizmoPoolMarker,
            &mut Node,
            &mut UiTransform,
            &mut BackgroundColor,
            &mut BorderColor,
        ),
        (
            Without<ViewportGizmoOverlayRoot>,
            Without<GizmoPoolLine>,
            Without<GizmoFloatingReadoutPill>,
        ),
    >,
    mut q_float_pill: Query<
        &mut Node,
        (
            With<GizmoFloatingReadoutPill>,
            Without<ViewportGizmoOverlayRoot>,
            Without<GizmoPoolLine>,
            Without<GizmoPoolMarker>,
        ),
    >,
    mut q_float_text: Query<&mut Text, With<GizmoFloatingReadoutLabel>>,
) {
    let Ok(mut root_node) = q_root.single_mut() else {
        return;
    };
    let show_overlay = gizmo_captures_viewport_pointer(
        &playback,
        Some(&gizmo),
        Some(&snapshot),
        status.as_deref(),
    ) && !freeze.is_frozen();
    if !show_overlay {
        set_display_if_changed(&mut root_node, Display::None);
        return;
    }
    set_display_if_changed(&mut root_node, Display::Flex);

    let mut lines: Vec<VectorLineDraw> = Vec::with_capacity(64);
    let mut markers: Vec<VectorMarkerDraw> = Vec::with_capacity(12);
    let mut floating_badge: Option<(Vec2, String)> = None;

    if let Some(mapping) = resolve_live_mapping(&q_frame, &q_img, canvas.as_deref(), &snapshot)
        && let Some(el) = find_selected_element(&snapshot, gizmo.selected.as_ref())
    {
        let active_handle = gizmo
            .active_drag
            .as_ref()
            .map(|d| d.handle)
            .or(gizmo.hovered_handle);

        // 1. Draw `Shift` snap guide lines across the canvas rect!
        for guide in &gizmo.active_snap_guides {
            let col = match guide {
                SnapGuideLine::Vertical { is_center: true, .. }
                | SnapGuideLine::Horizontal { is_center: true, .. } => GIZMO_SNAP_GUIDE,
                _ => GIZMO_SNAP_AXIS,
            };
            match *guide {
                SnapGuideLine::Vertical { x_uv, .. } => {
                    let top = mapping.uv_to_frame(Vec2::new(x_uv, 0.0));
                    let bot = mapping.uv_to_frame(Vec2::new(x_uv, 1.0));
                    lines.push(VectorLineDraw {
                        p0: Vec2::new(top.x, 0.0),
                        p1: Vec2::new(bot.x, mapping.frame_size.y),
                        thickness: 1.5,
                        color: col,
                    });
                }
                SnapGuideLine::Horizontal { y_uv, .. } => {
                    let left = mapping.uv_to_frame(Vec2::new(0.0, y_uv));
                    let right = mapping.uv_to_frame(Vec2::new(1.0, y_uv));
                    lines.push(VectorLineDraw {
                        p0: Vec2::new(0.0, left.y),
                        p1: Vec2::new(mapping.frame_size.x, right.y),
                        thickness: 1.5,
                        color: col,
                    });
                }
            }
        }

        // 2. Draw 3D Perspective or 2D Oriented Bounding-Box Gizmo
        if el.is_3d
            && let Some(cam) = snapshot.camera_3d.as_ref()
        {
            if let Some(layout) = element_3d_gizmo_layout(el, &gizmo, cam, &mapping) {
                match gizmo.tool {
                    GizmoToolMode::Transform => {
                        if let Some(quad) = &layout.plane_xz_quad {
                            let hi = active_handle == Some(GizmoHandleKind::MovePlaneXz3d);
                            let col = if hi { GIZMO_HIGHLIGHT } else { GIZMO_PLANE_XZ };
                            for i in 0..4 {
                                lines.push(VectorLineDraw {
                                    p0: quad[i],
                                    p1: quad[(i + 1) % 4],
                                    thickness: if hi { 2.5 } else { 1.8 },
                                    color: col,
                                });
                            }
                        }
                        for ax in &layout.axes_back_to_front {
                            let hi = active_handle == Some(GizmoHandleKind::MoveAxis3d(ax.axis));
                            let col = if hi { GIZMO_HIGHLIGHT } else { ax.axis.color() };
                            lines.push(VectorLineDraw {
                                p0: layout.origin.frame_pos,
                                p1: ax.end.frame_pos,
                                thickness: if hi { 3.2 } else { 2.4 },
                                color: col,
                            });
                            // Crisp 2-wing vector arrowhead at axis tip
                            let dir = (ax.end.frame_pos - layout.origin.frame_pos).normalize_or_zero();
                            if dir.length_squared() > 0.5 {
                                let perp = Vec2::new(-dir.y, dir.x);
                                let tip = ax.end.frame_pos;
                                for sign in [-1.0, 1.0] {
                                    lines.push(VectorLineDraw {
                                        p0: tip,
                                        p1: tip - dir * 10.0 + perp * (5.0 * sign),
                                        thickness: if hi { 2.8 } else { 2.2 },
                                        color: col,
                                    });
                                }
                            }
                        }
                        markers.push(VectorMarkerDraw {
                            center: layout.origin.frame_pos,
                            size: 9.0,
                            round_radius: 4.5,
                            rotation_rad: 0.0,
                            fill: GIZMO_HANDLE_FILL,
                            border: GIZMO_DARK_BACKDROP,
                        });
                    }
                    GizmoToolMode::Rotate => {
                        for seg in &layout.ring_segments_back_to_front {
                            let hi = active_handle == Some(GizmoHandleKind::RotateAxis3d(seg.axis));
                            let base = if hi { GIZMO_HIGHLIGHT } else { seg.axis.color() };
                            let alpha = if seg.back_facing { 0.25 } else { 0.96 };
                            lines.push(VectorLineDraw {
                                p0: seg.p0_frame,
                                p1: seg.p1_frame,
                                thickness: if hi {
                                    3.0
                                } else if seg.back_facing {
                                    1.3
                                } else {
                                    2.2
                                },
                                color: base.with_alpha(alpha),
                            });
                        }
                        markers.push(VectorMarkerDraw {
                            center: layout.origin.frame_pos,
                            size: 7.0,
                            round_radius: 3.5,
                            rotation_rad: 0.0,
                            fill: GIZMO_HANDLE_FILL,
                            border: GIZMO_CYAN,
                        });
                    }
                    GizmoToolMode::Scale => {
                        for ax in &layout.axes_back_to_front {
                            let hi = active_handle == Some(GizmoHandleKind::ScaleAxis3d(ax.axis));
                            let col = if hi { GIZMO_HIGHLIGHT } else { ax.axis.color() };
                            lines.push(VectorLineDraw {
                                p0: layout.origin.frame_pos,
                                p1: ax.end.frame_pos,
                                thickness: if hi { 3.2 } else { 2.4 },
                                color: col,
                            });
                            markers.push(VectorMarkerDraw {
                                center: ax.end.frame_pos,
                                size: if hi { 10.5 } else { 9.0 },
                                round_radius: 1.5,
                                rotation_rad: 0.0,
                                fill: col,
                                border: GIZMO_DARK_BACKDROP,
                            });
                        }
                        let hi_uni = active_handle == Some(GizmoHandleKind::ScaleUniform3d);
                        markers.push(VectorMarkerDraw {
                            center: layout.origin.frame_pos,
                            size: if hi_uni { 12.0 } else { 10.0 },
                            round_radius: 2.0,
                            rotation_rad: 0.0,
                            fill: if hi_uni { GIZMO_HIGHLIGHT } else { GIZMO_HANDLE_FILL },
                            border: GIZMO_DARK_BACKDROP,
                        });
                    }
                }
                if gizmo.active_drag.is_some() {
                    floating_badge = Some((
                        layout.origin.frame_pos + Vec2::new(16.0, 16.0),
                        format_element_readout(el, &gizmo),
                    ));
                }
            }
        } else {
            let (_pos_norm, pivot_uv, bounds_uv, _scale, rot_deg) = effective_2d_values(el, &gizmo);
            let layout =
                Gizmo2dLayout::build(&mapping, bounds_uv, Vec2::from_array(pivot_uv), rot_deg);
            let border_hi = matches!(
                active_handle,
                Some(GizmoHandleKind::Move2d | GizmoHandleKind::ScaleUniform2d)
            );
            let box_col = if border_hi { GIZMO_HIGHLIGHT } else { GIZMO_CYAN };

            // 4 crisp rotated selection border edges
            for i in 0..4 {
                lines.push(VectorLineDraw {
                    p0: layout.corners[i],
                    p1: layout.corners[(i + 1) % 4],
                    thickness: if border_hi { 2.2 } else { 1.75 },
                    color: box_col,
                });
            }

            // Rotation stem & circular knob (shown in Transform & Rotate modes)
            if matches!(gizmo.tool, GizmoToolMode::Transform | GizmoToolMode::Rotate) {
                let rot_hi = active_handle == Some(GizmoHandleKind::Rotate2d);
                let r_col = if rot_hi { GIZMO_HIGHLIGHT } else { GIZMO_CYAN };
                lines.push(VectorLineDraw {
                    p0: layout.top_midpoint,
                    p1: layout.rotate_knob_pos,
                    thickness: 1.75,
                    color: r_col,
                });
                markers.push(VectorMarkerDraw {
                    center: layout.rotate_knob_pos,
                    size: if rot_hi { 12.0 } else { 10.0 },
                    round_radius: 6.0,
                    rotation_rad: 0.0,
                    fill: if rot_hi { GIZMO_HIGHLIGHT } else { GIZMO_HANDLE_FILL },
                    border: r_col,
                });
            }

            // 4 rotated square corner scale handles (shown in Transform & Scale modes)
            if matches!(gizmo.tool, GizmoToolMode::Transform | GizmoToolMode::Scale) {
                for corner in GizmoCorner2d::ALL {
                    let hi = active_handle == Some(GizmoHandleKind::ScaleCorner2d(corner));
                    markers.push(VectorMarkerDraw {
                        center: layout.corners[corner as usize],
                        size: if hi { 10.5 } else { 8.5 },
                        round_radius: 1.5,
                        rotation_rad: layout.screen_angle_rad,
                        fill: if hi { GIZMO_HIGHLIGHT } else { GIZMO_HANDLE_FILL },
                        border: if hi { GIZMO_DARK_BACKDROP } else { GIZMO_CYAN },
                    });
                }
            }

            // Stage Pivot bullseye dot + subtle crosshair ticks
            let piv = layout.pivot_pos;
            lines.push(VectorLineDraw {
                p0: piv - Vec2::new(6.0, 0.0),
                p1: piv + Vec2::new(6.0, 0.0),
                thickness: 1.4,
                color: GIZMO_CYAN,
            });
            lines.push(VectorLineDraw {
                p0: piv - Vec2::new(0.0, 6.0),
                p1: piv + Vec2::new(0.0, 6.0),
                thickness: 1.4,
                color: GIZMO_CYAN,
            });
            markers.push(VectorMarkerDraw {
                center: piv,
                size: 7.0,
                round_radius: 3.5,
                rotation_rad: 0.0,
                fill: GIZMO_DARK_BACKDROP,
                border: GIZMO_HIGHLIGHT,
            });

            if let Some(drag) = gizmo.active_drag.as_ref() {
                floating_badge = Some((
                    drag.last_cursor_frame + Vec2::new(14.0, 14.0),
                    format_element_readout(el, &gizmo),
                ));
            }
        }
    }

    // Flush pooled line quads
    for (slot, mut node, mut tf, mut bg) in &mut q_lines {
        if let Some(spec) = lines.get(slot.0) {
            let delta = spec.p1 - spec.p0;
            let len = delta.length();
            if len >= 0.5 {
                let mid = (spec.p0 + spec.p1) * 0.5;
                let angle = delta.y.atan2(delta.x);
                node.display = Display::Flex;
                node.width = px(len);
                node.height = px(spec.thickness);
                node.left = px(mid.x - len * 0.5);
                node.top = px(mid.y - spec.thickness * 0.5);
                node.border_radius = BorderRadius::all(px(spec.thickness * 0.5));
                *tf = UiTransform::from_rotation(Rot2::radians(angle));
                bg.0 = spec.color;
                continue;
            }
        }
        if node.display != Display::None {
            node.display = Display::None;
        }
    }

    // Flush pooled handle markers
    for (slot, mut node, mut tf, mut bg, mut border) in &mut q_markers {
        if let Some(spec) = markers.get(slot.0) {
            node.display = Display::Flex;
            node.width = px(spec.size);
            node.height = px(spec.size);
            node.left = px(spec.center.x - spec.size * 0.5);
            node.top = px(spec.center.y - spec.size * 0.5);
            node.border_radius = BorderRadius::all(px(spec.round_radius));
            *tf = UiTransform::from_rotation(Rot2::radians(spec.rotation_rad));
            bg.0 = spec.fill;
            *border = BorderColor::all(spec.border);
        } else if node.display != Display::None {
            node.display = Display::None;
        }
    }

    // Flush floating live drag coordinate pill
    if let Ok(mut pill_node) = q_float_pill.single_mut() {
        if let Some((pos, label)) = floating_badge {
            pill_node.display = Display::Flex;
            pill_node.left = px(pos.x.max(6.0));
            pill_node.top = px(pos.y.max(6.0));
            if let Ok(mut txt) = q_float_text.single_mut()
                && txt.0 != label
            {
                txt.0 = label;
            }
        } else if pill_node.display != Display::None {
            pill_node.display = Display::None;
        }
    }
}

// ---------------------------------------------------------------------------
// Section 5: Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_viewport_mapping_handles_letterbox_pillarbox_and_off_canvas_bounds() {
        // 16:9 canvas (1920x1080) inside a taller 1000x800 frame (4px padding -> 992x792 avail):
        // width-constrained to 992 -> height = 992 * 9 / 16 = 558 -> top/bottom letterbox offset = (800 - 558)/2 = 121.
        let letterbox = CanvasViewportMapping::from_frame_and_resolution(
            Vec2::new(1000.0, 800.0),
            4.0,
            UVec2::new(1920, 1080),
        );
        assert_eq!(letterbox.canvas_size, Vec2::new(992.0, 558.0));
        assert_eq!(letterbox.canvas_offset, Vec2::new(4.0, 121.0));

        // Center (0.5, 0.5) maps to exact frame center (500, 400).
        let center_f = letterbox.uv_to_frame(Vec2::splat(0.5));
        assert!((center_f - Vec2::new(500.0, 400.0)).length() < 1e-4);
        assert!((letterbox.frame_to_uv(center_f) - Vec2::splat(0.5)).length() < 1e-5);

        // Off-canvas character feet extending to uv = (-0.25, 1.20) map smoothly into negative X
        // and bottom letterbox bar without clamping!
        let off_uv = Vec2::new(-0.25, 1.20);
        assert!(!CanvasViewportMapping::is_uv_on_canvas(off_uv));
        let off_frame = letterbox.uv_to_frame(off_uv);
        assert!(off_frame.x < letterbox.canvas_offset.x);
        assert!(off_frame.y > letterbox.canvas_offset.y + letterbox.canvas_size.y);
        assert!((letterbox.frame_to_uv(off_frame) - off_uv).length() < 1e-5);

        // 16:9 canvas inside an ultrawide 1200x400 frame -> pillarboxed horizontally!
        let pillarbox = CanvasViewportMapping::from_frame_and_resolution(
            Vec2::new(1200.0, 400.0),
            4.0,
            UVec2::new(1920, 1080),
        );
        assert_eq!(pillarbox.canvas_size.y, 392.0);
        assert!(pillarbox.canvas_offset.x > 200.0);

        // 2D Gizmo layout & X-Ray hit-testing work even on off-canvas bottom-right corner!
        let layout = Gizmo2dLayout::build(
            &letterbox,
            [0.35, 0.40, 0.65, 1.15],
            Vec2::new(0.50, 1.00),
            0.0,
        );
        assert!(layout.corners[2].y > letterbox.canvas_offset.y + letterbox.canvas_size.y);
        assert_eq!(
            layout.hit_test(layout.corners[2], GizmoToolMode::Transform),
            Some(GizmoHandleKind::ScaleCorner2d(GizmoCorner2d::BottomRight))
        );
        assert_eq!(
            layout.hit_test(layout.rotate_knob_pos, GizmoToolMode::Transform),
            Some(GizmoHandleKind::Rotate2d)
        );
        assert_eq!(
            layout.hit_test(layout.box_center, GizmoToolMode::Transform),
            Some(GizmoHandleKind::Move2d)
        );
    }

    #[test]
    fn shift_snapping_snaps_center_locks_dominant_axis_and_quantizes_rotation_and_scale() {
        let start = Vec2::new(0.20, 0.30);

        // 1. Both X and Y near canvas center (0.5, 0.5) -> snaps to (0.5, 0.5) with both center guides.
        let center_snap = snap_2d_position(start, Vec2::new(0.49, 0.515), true, 0.025);
        assert_eq!(center_snap.uv, Vec2::splat(0.5));
        assert_eq!(center_snap.guides.len(), 2);
        assert!(center_snap.guides.contains(&SnapGuideLine::Vertical {
            x_uv: 0.5,
            is_center: true
        }));
        assert!(center_snap.guides.contains(&SnapGuideLine::Horizontal {
            y_uv: 0.5,
            is_center: true
        }));

        // 2. Horizontal drag locks Y to `start.y` (0.30), and snaps X to 0.5 when crossing center!
        let horiz_lock = snap_2d_position(start, Vec2::new(0.75, 0.36), true, 0.025);
        assert_eq!(horiz_lock.uv, Vec2::new(0.75, 0.30));
        assert_eq!(
            horiz_lock.guides,
            vec![SnapGuideLine::Horizontal {
                y_uv: 0.30,
                is_center: false
            }]
        );
        let horiz_center_x = snap_2d_position(start, Vec2::new(0.51, 0.34), true, 0.025);
        assert_eq!(horiz_center_x.uv, Vec2::new(0.5, 0.30));
        assert_eq!(horiz_center_x.guides.len(), 2);

        // 3. Vertical drag locks X to `start.x` (0.20).
        let vert_lock = snap_2d_position(start, Vec2::new(0.24, 0.80), true, 0.025);
        assert_eq!(vert_lock.uv, Vec2::new(0.20, 0.80));

        // 4. Rotation snaps to 15° increments and scale snaps to 0.05 / 1.0 detent.
        assert_eq!(snap_rotation_deg(23.2, true), 30.0);
        assert_eq!(snap_rotation_deg(-8.0, true), -15.0);
        assert_eq!(snap_rotation_deg(23.2, false), 23.2);

        assert_eq!(snap_scale(1.03, true), 1.0);
        assert_eq!(snap_scale(1.24, true), 1.25);
        assert_eq!(snap_scale(0.001, true), 0.05);
    }

    #[test]
    #[allow(deprecated)]
    fn perspective_3d_projection_sorts_axes_back_to_front_for_standard_and_reverse_z() {
        let mapping = CanvasViewportMapping::from_frame_and_resolution(
            Vec2::new(800.0, 450.0),
            0.0,
            UVec2::new(1600, 900),
        );
        // Camera at (+4, +3, +5) looking at origin (0, 0, 0):
        // +Z endpoint (0, 0, +s) is CLOSEST to the camera, while +Y / +X are farther depending on dot((4,3,5), axis):
        // dot((4,3,5), Y) = 3 (FARTHEST from camera), dot((4,3,5), X) = 4 (middle), dot((4,3,5), Z) = 5 (CLOSEST to camera!).
        let cam_pos = Vec3::new(4.0, 3.0, 5.0);
        let view = Mat4::look_at_rh(cam_pos, Vec3::ZERO, Vec3::Y);

        let proj_std = Mat4::perspective_rh(45.0_f32.to_radians(), 16.0 / 9.0, 0.1, 100.0);
        let proj_rev = Mat4::perspective_infinite_reverse_rh(45.0_f32.to_radians(), 16.0 / 9.0, 0.1);

        for (label, vp) in [("standard-z", proj_std * view), ("reverse-z", proj_rev * view)] {
            let layout = build_3d_gizmo_layout(Vec3::ZERO, Quat::IDENTITY, cam_pos, vp, &mapping)
                .expect(label);
            assert!(
                (layout.world_scale - cam_pos.length() * 0.18).abs() < 1e-4,
                "{label} constant screen-size scale"
            );
            let order: Vec<GizmoAxis3d> =
                layout.axes_back_to_front.iter().map(|a| a.axis).collect();
            assert_eq!(
                order,
                vec![GizmoAxis3d::Y, GizmoAxis3d::X, GizmoAxis3d::Z],
                "{label}: Y is farthest (drawn first), Z is closest (drawn last on top)"
            );
            // Rotation rings contain both front-facing and dimmed back-facing segments.
            assert!(layout.ring_segments_back_to_front.iter().any(|s| !s.back_facing));
            assert!(layout.ring_segments_back_to_front.iter().any(|s| s.back_facing));
        }

        // Points behind the camera (`clip.w <= 1e-4`) are cleanly rejected.
        let behind = project_world_point(proj_rev * view, Vec3::new(8.0, 6.0, 10.0), &mapping);
        assert!(behind.is_none());
    }

    #[test]
    #[allow(deprecated)]
    fn ray_unprojection_and_closest_point_on_axis_recover_exact_3d_drag_delta() {
        let mapping = CanvasViewportMapping::from_frame_and_resolution(
            Vec2::new(1600.0, 900.0),
            0.0,
            UVec2::new(1600, 900),
        );
        let cam_pos = Vec3::new(0.0, 2.5, 6.0);
        let view = Mat4::look_at_rh(cam_pos, Vec3::ZERO, Vec3::Y);
        // Test specifically with Bevy's Infinite Reverse-Z projection!
        let vp = Mat4::perspective_infinite_reverse_rh(50.0_f32.to_radians(), 16.0 / 9.0, 0.1) * view;

        let anchor = Vec3::new(-0.5, 0.2, -1.0);
        let target_x = anchor + Vec3::X * 1.75;

        let proj_start = project_world_point(vp, anchor, &mapping).unwrap();
        let proj_dragged = project_world_point(vp, target_x, &mapping).unwrap();

        let ray_start = unproject_uv_to_world_ray(vp, cam_pos, proj_start.uv).unwrap();
        let ray_dragged = unproject_uv_to_world_ray(vp, cam_pos, proj_dragged.uv).unwrap();

        let t0 = closest_point_param_on_axis(ray_start, anchor, Vec3::X).unwrap();
        let t1 = closest_point_param_on_axis(ray_dragged, anchor, Vec3::X).unwrap();
        assert!(t0.abs() < 1e-4, "expected t0 ~ 0, got {t0}");
        assert!((t1 - 1.75).abs() < 1e-3, "expected t1 ~ 1.75, got {t1}");

        // XZ ground plane drag intersection recovers exact planar offset
        let target_xz = anchor + Vec3::new(1.2, 0.0, -0.85);
        let proj_xz = project_world_point(vp, target_xz, &mapping).unwrap();
        let ray_xz = unproject_uv_to_world_ray(vp, cam_pos, proj_xz.uv).unwrap();
        let hit_xz = intersect_ray_plane(ray_xz, anchor, Vec3::Y).unwrap();
        assert!((hit_xz - target_xz).length() < 1e-3, "got {hit_xz:?}");

        // 3D Y-axis rotation ring drag recovers exact +35° rotation around +Y
        let p_ring0 = anchor + Vec3::Z * 1.0;
        let expected_rad = 35.0_f32.to_radians();
        let p_ring1 = anchor + Quat::from_rotation_y(expected_rad) * Vec3::Z;
        let r0 = unproject_uv_to_world_ray(
            vp,
            cam_pos,
            project_world_point(vp, p_ring0, &mapping).unwrap().uv,
        )
        .unwrap();
        let r1 = unproject_uv_to_world_ray(
            vp,
            cam_pos,
            project_world_point(vp, p_ring1, &mapping).unwrap().uv,
        )
        .unwrap();
        let delta_rad = compute_ring_rotation_delta_rad(r0, r1, anchor, Vec3::Y).unwrap();
        assert!(
            (delta_rad - expected_rad).abs() < 1e-3,
            "expected {expected_rad}, got {delta_rad}"
        );
    }

    #[test]
    fn gizmo_shortcuts_pick_results_and_play_transition_cleanup_work_end_to_end() {
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(EditorProject::load_embedded_demo())
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: true,
                hovered: true,
            })
            .init_resource::<ViewportSeekFreezeState>()
            .init_resource::<InputFocus>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<crate::ui::multi_window::MultiWindowManager>()
            .add_message::<PreviewLaunchRequest>()
            .add_message::<RequestRedraw>()
            .add_plugins(ViewportGizmoPlugin);

        // 1. W / E / R shortcuts switch tool mode when viewport is focused and paused.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyE);
        app.update();
        assert_eq!(
            app.world().resource::<ViewportGizmoState>().tool,
            GizmoToolMode::Rotate
        );
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyR);
        app.update();
        assert_eq!(
            app.world().resource::<ViewportGizmoState>().tool,
            GizmoToolMode::Scale
        );
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();

        // 2. Unsolicited StagePickResult (without matching `pending_pick_request_id`) is ignored,
        //    while the matching in-flight `pending_pick_request_id` selects the target cleanly!
        let alice = StageInspectTarget::Character {
            id: "alice".to_string(),
        };
        app.world_mut()
            .resource_mut::<Messages<StagePickResult>>()
            .write(StagePickResult {
                request_id: 99,
                hit: Some(alice.clone()),
            });
        app.update();
        assert!(
            app.world()
                .resource::<ViewportGizmoState>()
                .selected
                .is_none(),
            "unsolicited StagePickResult must be ignored"
        );

        app.world_mut()
            .resource_mut::<ViewportGizmoState>()
            .pending_pick_request_id = Some(1);
        app.world_mut()
            .resource_mut::<Messages<StagePickResult>>()
            .write(StagePickResult {
                request_id: 1,
                hit: Some(alice.clone()),
            });
        app.update();
        assert_eq!(
            app.world().resource::<ViewportGizmoState>().selected,
            Some(alice)
        );

        // 3. Transitioning from Paused -> Play clears selection and emits ClearTransformOverride.
        app.world_mut()
            .resource_mut::<ViewportPlaybackState>()
            .paused = false;
        app.update();
        assert!(
            app.world()
                .resource::<ViewportGizmoState>()
                .selected
                .is_none()
        );
        let cmds: Vec<StageEditCommand> = app
            .world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .drain()
            .collect();
        assert!(
            cmds.contains(&StageEditCommand::ClearTransformOverride { target: None }),
            "entering Play mode must clear active stage overrides"
        );
    }

    #[test]
    fn consecutive_paused_gizmo_commits_invalidate_stale_byte_spans_and_preserve_single_undo_steps() {
        use hiraku_engine::stage_inspect::StageProvenance;

        let mut project = EditorProject::load_embedded_demo();
        let script_path = project.startup_script.clone();
        let initial_src = "let alice = char(\"alice\")\nalice.at(.center).show()\n\"Alice\": \"Hi\"\n";
        project.open_script(&script_path);
        project.replace_active_source(initial_src.to_string());

        let alice_target = StageInspectTarget::Character {
            id: "alice".to_string(),
        };
        let line2_start = "let alice = char(\"alice\")\n".len();
        let line2_end = line2_start + "alice.at(.center).show()".len();
        let el = StageInspectElement {
            target: alice_target.clone(),
            label: "alice".to_string(),
            z_order: 10.0,
            is_3d: false,
            visible: true,
            has_override: true,
            position_norm: [0.5, 0.5],
            stage_pos_px: [0.0, 0.0],
            stage_rel_pct: [50.0, 50.0],
            offset_px: [0.0, 0.0],
            pivot_uv: [0.5, 0.8],
            bounds_uv: [0.4, 0.3, 0.6, 0.9],
            unrotated_bounds_uv: [0.4, 0.3, 0.6, 0.9],
            quad_corners_uv: [[0.4, 0.3], [0.6, 0.3], [0.6, 0.9], [0.4, 0.9]],
            size_px: [384.0, 648.0],
            scale: 1.0,
            rotation_deg: 0.0,
            world_pos: [0.0; 3],
            world_rot_quat: [0.0, 0.0, 0.0, 1.0],
            world_scale: [1.0; 3],
            provenance: Some(StageProvenance {
                script_path: script_path.clone(),
                line: 2,
                span: Some([line2_start, line2_end]),
                in_helper_call: false,
            }),
            ..Default::default()
        };
        let snapshot = StageInspectSnapshot {
            revision: 1,
            canvas_size: [1920, 1080],
            elements: vec![el.clone()],
            camera_3d: None,
            has_editable_stage_elements: true,
            ..Default::default()
        };
        let mut gizmo = ViewportGizmoState::default();

        // First drag release -> commits `.at(...)`
        gizmo.live_2d = Some(Live2dOverride {
            target: alice_target.clone(),
            position_norm: [0.75, 0.5],
            pivot_uv: [0.75, 0.8],
            bounds_uv: [0.65, 0.3, 0.85, 0.9],
            scale: 1.2,
            rotation_deg: 0.0,
        });
        assert!(commit_current_element_writeback(
            &mut project,
            None,
            &snapshot,
            &el,
            &mut gizmo,
        ));
        let after_first = project.documents[&script_path].source.clone();
        assert_ne!(after_first, initial_src);
        assert!(gizmo.pending_runtime_sync);

        // Second drag release WITHOUT runtime recompile -> stale `span` is invalidated,
        // locates statement by 1-based line 2, and commits a distinct second Undo step!
        gizmo.live_2d = Some(Live2dOverride {
            target: alice_target,
            position_norm: [0.25, 0.4],
            pivot_uv: [0.25, 0.7],
            bounds_uv: [0.15, 0.2, 0.35, 0.8],
            scale: 1.2,
            rotation_deg: 15.0,
        });
        assert!(commit_current_element_writeback(
            &mut project,
            None,
            &snapshot,
            &el,
            &mut gizmo,
        ));
        let after_second = project.documents[&script_path].source.clone();
        assert_ne!(after_second, after_first);

        // Undo 1 -> back to `after_first`; Undo 2 -> back to `initial_src`!
        project.undo_active();
        assert_eq!(project.documents[&script_path].source, after_first);
        project.undo_active();
        assert_eq!(project.documents[&script_path].source, initial_src);
    }

    #[test]
    fn project_switch_from_hub_to_workbench_never_emits_stale_standby_preview_launch() {
        use hiraku_engine::runtime_control::RestartState;

        let mut app = App::new();
        let mut standby = EditorProject::load_embedded_demo();
        standby.root = std::path::PathBuf::from("/tmp/hiraku_hub_standby/project");
        standby.content_revision = 1;

        app.insert_resource(AppViewMode::Hub)
            .insert_resource(standby)
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: false,
                hovered: false,
            })
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Idle,
                current_script: Some("startup.hks".to_string()),
                current_line: None,
                seeking: false,
                settling: false,
                diagnostics: Vec::new(),
                last_error: None,
                ..Default::default()
            })
            .init_resource::<ViewportSeekFreezeState>()
            .init_resource::<InputFocus>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<crate::ui::multi_window::MultiWindowManager>()
            .add_message::<PreviewLaunchRequest>()
            .add_message::<RequestRedraw>()
            .add_plugins(ViewportGizmoPlugin);

        // Frame 1 in Hub: records standby root & content_revision = 1.
        app.update();

        // Frame 2: User clicks a project in Hub -> EditorProject is replaced with a different root
        // and incremented `content_revision = 2`, and `AppViewMode` switches to `Workbench` while
        // `RuntimeControlStatus` still momentarily holds standby's `startup.hks`.
        {
            let mut opened = EditorProject::load_embedded_demo();
            opened.root = std::path::PathBuf::from("/tmp/hiraku_real_project/project");
            opened.content_revision = 2;
            app.insert_resource(opened);
            app.insert_resource(AppViewMode::Workbench);
        }
        app.update();

        let launches: Vec<PreviewLaunchRequest> = app
            .world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .drain()
            .collect();
        assert!(
            launches.is_empty(),
            "switching projects from Hub to Workbench must NEVER emit a stale PreviewLaunchRequest: {launches:?}"
        );

        // Frame 3: Once the new project is active and settled on an actual document in `opened`,
        // an external buffer edit (`content_revision = 3` with unchanged `project.root`) DOES hot-sync.
        let active_doc = app
            .world()
            .resource::<EditorProject>()
            .startup_script
            .clone();
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.ready = true;
            st.settling = false;
            st.restart = RestartState::Restarted;
            st.current_script = Some(active_doc.clone());
            st.current_line = Some(1);
        }
        app.world_mut()
            .resource_mut::<EditorProject>()
            .content_revision = 3;
        app.update();

        let launches_after_edit: Vec<PreviewLaunchRequest> = app
            .world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .drain()
            .collect();
        assert_eq!(launches_after_edit.len(), 1);
        assert_eq!(
            launches_after_edit[0].script_path.as_deref(),
            Some(active_doc.as_str())
        );
        assert!(launches_after_edit[0].preserve_pause);
    }

    #[test]
    fn gizmo_pointer_capture_passes_through_on_settled_zero_element_ui_screens() {
        use hiraku_engine::runtime_control::RestartState;

        let paused = ViewportPlaybackState {
            paused: true,
            focused: false,
            hovered: false,
        };
        let gizmo = ViewportGizmoState::default();
        let settled_status = RuntimeControlStatus {
            ready: true,
            restart: RestartState::Restarted,
            current_script: Some("startup.hks".into()),
            current_line: Some(38),
            seeking: false,
            settling: false,
            diagnostics: Vec::new(),
            last_error: None,
            ..Default::default()
        };
        let empty_ui_snap = StageInspectSnapshot {
            revision: 2,
            canvas_size: [2560, 1440],
            elements: Vec::new(),
            camera_3d: None,
            has_interactive_screen: true,
            ..Default::default()
        };

        // Pure `ScreenUi` title/language screen (`has_interactive_screen = true`) with 0 stage elements -> pass pointer through!
        assert!(is_paused_interactive_ui_screen(
            Some(&empty_ui_snap),
            Some(&settled_status)
        ));
        assert!(!gizmo_captures_viewport_pointer(
            &paused,
            Some(&gizmo),
            Some(&empty_ui_snap),
            Some(&settled_status),
        ));

        // Empty settled non-UI story scene (`active_modal_ui = false`, `has_interactive_screen = false`)
        // MUST NOT be misclassified as an interactive UI screen!
        let empty_non_ui_snap = StageInspectSnapshot {
            has_interactive_screen: false,
            active_modal_ui: false,
            ..empty_ui_snap.clone()
        };
        assert!(!is_paused_interactive_ui_screen(
            Some(&empty_non_ui_snap),
            Some(&settled_status)
        ));
        assert!(gizmo_captures_viewport_pointer(
            &paused,
            Some(&gizmo),
            Some(&empty_non_ui_snap),
            Some(&settled_status),
        ));

        // Still settling -> keep gizmo capture guard active until snapshot settles.
        let mut settling_status = RuntimeControlStatus {
            settling: true,
            ..Default::default()
        };
        settling_status.ready = true;
        assert!(gizmo_captures_viewport_pointer(
            &paused,
            Some(&gizmo),
            Some(&empty_ui_snap),
            Some(&settling_status),
        ));

        // Stage has a 3D camera (or 2D element) on a non-UI story scene -> gizmo captures pointer!
        let mut stage_snap = empty_non_ui_snap;
        stage_snap.camera_3d = Some(StageCamera3dSnapshot {
            view_proj: Mat4::IDENTITY.to_cols_array(),
            camera_pos: [0.0, 1.5, 4.0],
            fov_deg: 45.0,
        });
        assert!(gizmo_captures_viewport_pointer(
            &paused,
            Some(&gizmo),
            Some(&stage_snap),
            Some(&settled_status),
        ));
    }

    #[test]
    fn paused_modal_with_background_accepts_click() {
        use hiraku_engine::runtime_control::RestartState;

        let paused = ViewportPlaybackState {
            paused: true,
            focused: false,
            hovered: false,
        };
        let gizmo = ViewportGizmoState::default();
        let settled_status = RuntimeControlStatus {
            ready: true,
            restart: RestartState::Restarted,
            current_script: Some("startup.hks".into()),
            current_line: Some(42),
            seeking: false,
            settling: false,
            diagnostics: Vec::new(),
            last_error: None,
            ..Default::default()
        };

        // Title Screen / Modal UI (`active_modal_ui = true`, `has_interactive_screen = true`)
        // WITH a visible background image, a hidden character, AND a 3D camera behind it!
        let bg_elem = StageInspectElement {
            target: StageInspectTarget::Background,
            label: "Title Background".into(),
            visible: true,
            ..Default::default()
        };
        let hidden_actor = StageInspectElement {
            target: StageInspectTarget::Character {
                id: "heroine".into(),
            },
            label: "heroine".into(),
            visible: false,
            ..Default::default()
        };
        let modal_with_bg_snap = StageInspectSnapshot {
            revision: 5,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
            elements: vec![bg_elem.clone(), hidden_actor.clone()],
            camera_3d: Some(StageCamera3dSnapshot {
                view_proj: Mat4::IDENTITY.to_cols_array(),
                camera_pos: [0.0, 1.6, 5.0],
                fov_deg: 45.0,
            }),
            active_modal_ui: true,
            has_interactive_screen: true,
            has_editable_stage_elements: true,
        };

        assert!(is_paused_interactive_ui_screen(
            Some(&modal_with_bg_snap),
            Some(&settled_status)
        ));
        assert!(
            !gizmo_captures_viewport_pointer(
                &paused,
                Some(&gizmo),
                Some(&modal_with_bg_snap),
                Some(&settled_status),
            ),
            "Paused modal / Title Screen with background must NOT be blocked by Viewport Gizmo!"
        );

        // Once the modal closes into a normal paused story scene (`active_modal_ui = false`) with
        // the visible background (`has_editable_stage_elements = true`), Gizmo captures again!
        let normal_story_snap = StageInspectSnapshot {
            active_modal_ui: false,
            has_interactive_screen: false,
            has_editable_stage_elements: true,
            camera_3d: None,
            elements: vec![bg_elem.clone()],
            ..modal_with_bg_snap.clone()
        };
        assert!(!is_paused_interactive_ui_screen(
            Some(&normal_story_snap),
            Some(&settled_status)
        ));
        assert!(gizmo_captures_viewport_pointer(
            &paused,
            Some(&gizmo),
            Some(&normal_story_snap),
            Some(&settled_status),
        ));

        // Full end-to-end `PointerPress` + `PointerRelease` event dispatch verification across:
        // (A) Paused modal with background -> forwards `[Move, Press, Release]` & unpauses!
        // (B) Non-modal `has_interactive_screen` with background (both unselected and with a selected
        //     actor when clicking outside its handle/bounds) -> forwards `[Move, Press, Release]`!
        // (C) Empty settled non-UI scene (`!active_modal_ui && !has_interactive_screen`) with Gizmo OFF
        //     -> MUST stay paused and emit 0 `HirakuPointerInput` events!
        use bevy::camera::NormalizedRenderTarget;
        use bevy::math::Affine2;
        use bevy::picking::backend::HitData;
        use bevy::picking::events::{Pointer, PointerPress, PointerRelease};
        use bevy::picking::pointer::{Location, PointerButton, PointerId};
        use hiraku_engine::input::HirakuPointerId;

        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: false,
                hovered: true,
            })
            .insert_resource(ViewportGizmoState::default())
            .insert_resource(modal_with_bg_snap.clone())
            .insert_resource(settled_status.clone())
            .init_resource::<ViewportPointerTracker>()
            .init_resource::<InputFocus>()
            .add_message::<HirakuPointerInput>()
            .add_message::<StageEditCommand>()
            .add_message::<RequestRedraw>();

        let mut canvas_comp = ComputedNode::default();
        canvas_comp.size = Vec2::new(1920.0, 1080.0);
        let canvas_tf = UiGlobalTransform::from(Affine2::from_translation(Vec2::new(960.0, 540.0)));

        let _frame_ent = app
            .world_mut()
            .spawn((GameViewportFrame, canvas_comp.clone(), canvas_tf))
            .id();
        let img_ent = app
            .world_mut()
            .spawn((GameViewportImage, canvas_comp.clone(), canvas_tf))
            .observe(crate::ui::viewport::on_canvas_move)
            .observe(crate::ui::viewport::on_canvas_press)
            .observe(crate::ui::viewport::on_canvas_release)
            .id();
        let gizmo_surface_ent = app
            .world_mut()
            .spawn((ViewportGizmoInputSurface, canvas_comp, canvas_tf))
            .observe(on_gizmo_surface_press)
            .observe(on_gizmo_surface_release)
            .id();

        let make_pointer = |pos: Vec2| {
            Pointer::new(
                PointerId::Mouse,
                Location {
                    target: NormalizedRenderTarget::None {
                        width: 1920,
                        height: 1080,
                    },
                    position: pos,
                },
            )
        };

        // (A) Click at `(960, 540)` (`uv = (0.5, 0.5)`) on paused modal with background:
        let ptr_center = make_pointer(Vec2::new(960.0, 540.0));
        let hit_img = HitData::new(img_ent, 0.0, None, None);
        app.world_mut().trigger(PointerPress {
            entity: img_ent,
            pointer: ptr_center.clone(),
            button: PointerButton::Primary,
            hit: hit_img.clone(),
            count: 1,
        });
        app.world_mut().trigger(PointerRelease {
            entity: img_ent,
            pointer: ptr_center,
            button: PointerButton::Primary,
            hit: hit_img.clone(),
        });
        assert!(
            !app.world().resource::<ViewportPlaybackState>().paused,
            "clicking paused modal UI button must unpause & dispatch click"
        );
        let modal_events: Vec<HirakuPointerInput> = app
            .world_mut()
            .resource_mut::<Messages<HirakuPointerInput>>()
            .drain()
            .collect();
        assert_eq!(modal_events.len(), 3);
        assert_eq!(modal_events[0].pointer, HirakuPointerId::Pointer(0));
        assert_eq!(modal_events[0].phase, HirakuPointerPhase::Move);
        assert_eq!(modal_events[1].phase, HirakuPointerPhase::Press);
        assert_eq!(modal_events[2].phase, HirakuPointerPhase::Release);
        assert!((modal_events[1].uv - Vec2::new(0.5, 0.5)).length() < 1e-4);

        // (B) Non-modal `has_interactive_screen = true` WITH an editable background AND a selected
        //     actor on the left (`bounds_uv = [0.1, 0.2, 0.3, 0.8]`): clicking an interactive UI
        //     button on the right (`uv = (0.8, 0.5)`) on `ViewportGizmoInputSurface` passes straight through!
        let left_actor = StageInspectElement {
            target: StageInspectTarget::Character {
                id: "guide".into(),
            },
            label: "guide".into(),
            visible: true,
            position_norm: [0.2, 0.5],
            pivot_uv: [0.2, 0.5],
            bounds_uv: [0.1, 0.2, 0.3, 0.8],
            unrotated_bounds_uv: [0.1, 0.2, 0.3, 0.8],
            scale: 1.0,
            ..Default::default()
        };
        let non_modal_interactive_snap = StageInspectSnapshot {
            revision: 6,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
            elements: vec![bg_elem, left_actor],
            camera_3d: None,
            active_modal_ui: false,
            has_interactive_screen: true,
            has_editable_stage_elements: true,
        };
        assert!(
            !gizmo_captures_viewport_pointer(
                &paused,
                Some(&gizmo),
                Some(&non_modal_interactive_snap),
                Some(&settled_status),
            ),
            "non-modal interactive screen with background must pass pointer through when no element is selected"
        );
        app.world_mut().insert_resource(non_modal_interactive_snap);
        app.world_mut()
            .resource_mut::<ViewportPlaybackState>()
            .paused = true;
        app.world_mut()
            .resource_mut::<ViewportGizmoState>()
            .selected = Some(StageInspectTarget::Character {
            id: "guide".into(),
        });
        let ptr_right_btn = make_pointer(Vec2::new(1536.0, 540.0)); // uv = (0.8, 0.5)
        let hit_gizmo = HitData::new(gizmo_surface_ent, 0.0, None, None);
        app.world_mut().trigger(PointerPress {
            entity: gizmo_surface_ent,
            pointer: ptr_right_btn.clone(),
            button: PointerButton::Primary,
            hit: hit_gizmo.clone(),
            count: 1,
        });
        app.world_mut().trigger(PointerRelease {
            entity: gizmo_surface_ent,
            pointer: ptr_right_btn,
            button: PointerButton::Primary,
            hit: hit_gizmo,
        });
        let non_modal_events: Vec<HirakuPointerInput> = app
            .world_mut()
            .resource_mut::<Messages<HirakuPointerInput>>()
            .drain()
            .collect();
        assert_eq!(
            non_modal_events.len(),
            3,
            "click outside selected gizmo element on non-modal interactive screen must forward Move+Press+Release"
        );
        assert_eq!(non_modal_events[0].phase, HirakuPointerPhase::Move);
        assert_eq!(non_modal_events[1].phase, HirakuPointerPhase::Press);
        assert_eq!(non_modal_events[2].phase, HirakuPointerPhase::Release);

        // (C) Empty settled non-UI scene (`active_modal_ui = false`, `has_interactive_screen = false`)
        //     while paused with Gizmo toggled OFF (`enabled = false`): clicking MUST NOT unpause!
        app.world_mut().insert_resource(StageInspectSnapshot {
            revision: 7,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
            elements: Vec::new(),
            camera_3d: None,
            active_modal_ui: false,
            has_interactive_screen: false,
            has_editable_stage_elements: false,
        });
        app.world_mut()
            .resource_mut::<ViewportPlaybackState>()
            .paused = true;
        app.world_mut().resource_mut::<ViewportGizmoState>().enabled = false;
        let ptr_empty = make_pointer(Vec2::new(960.0, 540.0));
        app.world_mut().trigger(PointerPress {
            entity: img_ent,
            pointer: ptr_empty.clone(),
            button: PointerButton::Primary,
            hit: hit_img.clone(),
            count: 1,
        });
        app.world_mut().trigger(PointerRelease {
            entity: img_ent,
            pointer: ptr_empty,
            button: PointerButton::Primary,
            hit: hit_img,
        });
        assert!(
            app.world().resource::<ViewportPlaybackState>().paused,
            "empty paused non-UI scene with Gizmo OFF must NEVER silently unpause on click!"
        );
        assert!(
            app.world_mut()
                .resource_mut::<Messages<HirakuPointerInput>>()
                .drain()
                .next()
                .is_none(),
            "empty paused non-UI scene must not forward click events"
        );
    }

    #[test]
    fn gizmo_apply_then_immediate_undo() {
        use hiraku_engine::{runtime_control::RestartState, stage_inspect::StageProvenance};

        let mut app = App::new();
        let mut project = EditorProject::load_embedded_demo();
        let script_path = project.startup_script.clone();
        let initial_src = "let alice = char(\"alice\")\nalice.at(.center).show()\n\"Alice\": \"Hi\"\n";
        project.open_script(&script_path);
        project.replace_active_source(initial_src.to_string());

        let alice_target = StageInspectTarget::Character {
            id: "alice".to_string(),
        };
        let el = StageInspectElement {
            target: alice_target.clone(),
            label: "alice".to_string(),
            z_order: 10.0,
            is_3d: false,
            visible: true,
            has_override: true,
            position_norm: [0.5, 0.5],
            pivot_uv: [0.5, 0.8],
            bounds_uv: [0.4, 0.3, 0.6, 0.9],
            unrotated_bounds_uv: [0.4, 0.3, 0.6, 0.9],
            scale: 1.0,
            rotation_deg: 0.0,
            provenance: Some(StageProvenance {
                script_path: script_path.clone(),
                line: 2,
                span: None,
                in_helper_call: false,
            }),
            ..Default::default()
        };
        let snapshot = StageInspectSnapshot {
            revision: 1,
            canvas_size: [1920, 1080],
            elements: vec![el.clone()],
            camera_3d: None,
            has_editable_stage_elements: true,
            ..Default::default()
        };

        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(project)
            .insert_resource(snapshot.clone())
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: true,
                hovered: true,
            })
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Restarted,
                current_script: Some(script_path.clone()),
                current_line: Some(3),
                seeking: false,
                settling: false,
                diagnostics: Vec::new(),
                last_error: None,
                ..Default::default()
            })
            .init_resource::<ViewportSeekFreezeState>()
            .init_resource::<InputFocus>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<crate::ui::multi_window::MultiWindowManager>()
            .add_message::<PreviewLaunchRequest>()
            .add_message::<RequestRedraw>()
            .add_plugins(ViewportGizmoPlugin);

        // Frame 1: initialize baseline `last_observed_project_root` & `last_observed_content_rev`.
        app.update();
        app.world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .clear();
        app.world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .clear();

        // Frame 2: Apply a Gizmo transform edit on `alice`.
        {
            let world = app.world_mut();
            world.resource_scope(|world, mut project: Mut<EditorProject>| {
                let mut gizmo = world.resource_mut::<ViewportGizmoState>();
                gizmo.selected = Some(alice_target.clone());
                gizmo.live_2d = Some(Live2dOverride {
                    target: alice_target.clone(),
                    position_norm: [0.72, 0.40],
                    pivot_uv: [0.72, 0.70],
                    bounds_uv: [0.62, 0.20, 0.82, 0.80],
                    scale: 1.15,
                    rotation_deg: 0.0,
                });
                assert!(commit_current_element_writeback(
                    &mut project,
                    None,
                    &snapshot,
                    &el,
                    &mut gizmo,
                ));
            });
        }
        app.update();

        // Gizmo's own commit must NOT trigger an immediate full-VM restart while still paused;
        // `live_2d` remains active for smooth continued manipulation.
        assert_ne!(
            app.world().resource::<EditorProject>().documents[&script_path].source,
            initial_src
        );
        assert!(
            app.world()
                .resource::<ViewportGizmoState>()
                .live_2d
                .is_some()
        );
        assert!(
            app.world_mut()
                .resource_mut::<Messages<PreviewLaunchRequest>>()
                .drain()
                .next()
                .is_none(),
            "self-authored Gizmo commit must not trigger redundant restart"
        );

        // Frame 3: Immediate `Cmd+Z` Undo (`project.undo_active()`) MUST NOT be swallowed!
        // Source AND Viewport (`ClearTransformOverride` + `PreviewLaunchRequest` hot-sync) MUST both restore!
        assert!(app.world_mut().resource_mut::<EditorProject>().undo_active());
        app.update();

        assert_eq!(
            app.world().resource::<EditorProject>().documents[&script_path].source,
            initial_src,
            "source must revert to pre-gizmo text on immediate Undo"
        );
        assert!(
            app.world()
                .resource::<ViewportGizmoState>()
                .live_2d
                .is_none(),
            "live_2d override must clear on immediate Undo"
        );
        let stage_cmds: Vec<StageEditCommand> = app
            .world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .drain()
            .collect();
        assert!(
            stage_cmds.contains(&StageEditCommand::ClearTransformOverride { target: None }),
            "immediate Undo must clear runtime transform overrides, got: {stage_cmds:?}"
        );
        let launches: Vec<PreviewLaunchRequest> = app
            .world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .drain()
            .collect();
        assert_eq!(
            launches.len(),
            1,
            "immediate Undo after Gizmo Apply must emit PreviewLaunchRequest to restore Viewport"
        );
        assert_eq!(launches[0].script_path.as_deref(), Some(script_path.as_str()));
        assert_eq!(launches[0].target_line, Some(3));
        assert!(launches[0].preserve_pause);

        // Frame 4–5 (§6.4): Gizmo write-back to an INACTIVE script (`scripts/helper_scene.hks`,
        // while `active_tab` remains `script_path`) MUST push `UndoTargetDoc::Hks("scripts/helper_scene.hks")`
        // so immediate `Cmd+Z` undoes that inactive provenance script (NOT `active_tab`) and refreshes Viewport!
        let inactive_path = "scripts/helper_scene.hks".to_string();
        let inactive_initial =
            "let bob = char(\"bob\")\nbob.at(.left).show()\n\"Bob\": \"From helper\"\n";
        let active_modified =
            "let alice = char(\"alice\")\nalice.at(.center).show()\n\"Alice\": \"Active edit\"\n";
        {
            let mut proj = app.world_mut().resource_mut::<EditorProject>();
            proj.documents.insert(
                inactive_path.clone(),
                crate::model::project::ScriptDocument::from_source(
                    inactive_path.clone(),
                    inactive_initial.to_string(),
                    false,
                ),
            );
            proj.open_script(&script_path);
            proj.replace_active_source(active_modified.to_string());
            assert_eq!(proj.active_tab.as_deref(), Some(script_path.as_str()));
        }
        app.update();
        app.world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .clear();
        app.world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .clear();

        let bob_target = StageInspectTarget::Character {
            id: "bob".to_string(),
        };
        let bob_el = StageInspectElement {
            target: bob_target.clone(),
            label: "bob".to_string(),
            z_order: 11.0,
            is_3d: false,
            visible: true,
            has_override: true,
            position_norm: [0.25, 0.5],
            pivot_uv: [0.25, 0.8],
            bounds_uv: [0.15, 0.3, 0.35, 0.9],
            unrotated_bounds_uv: [0.15, 0.3, 0.35, 0.9],
            scale: 1.0,
            rotation_deg: 0.0,
            provenance: Some(StageProvenance {
                script_path: inactive_path.clone(),
                line: 2,
                span: None,
                in_helper_call: false,
            }),
            ..Default::default()
        };
        let inactive_snap = StageInspectSnapshot {
            revision: 2,
            canvas_size: [1920, 1080],
            elements: vec![bob_el.clone()],
            camera_3d: None,
            has_editable_stage_elements: true,
            ..Default::default()
        };
        app.world_mut().insert_resource(inactive_snap.clone());
        {
            let world = app.world_mut();
            world.resource_scope(|world, mut project: Mut<EditorProject>| {
                let mut gizmo = world.resource_mut::<ViewportGizmoState>();
                gizmo.selected = Some(bob_target.clone());
                gizmo.live_2d = Some(Live2dOverride {
                    target: bob_target,
                    position_norm: [0.80, 0.45],
                    pivot_uv: [0.80, 0.75],
                    bounds_uv: [0.70, 0.25, 0.90, 0.85],
                    scale: 1.25,
                    rotation_deg: 0.0,
                });
                assert!(commit_current_element_writeback(
                    &mut project,
                    None,
                    &inactive_snap,
                    &bob_el,
                    &mut gizmo,
                ));
            });
        }
        app.update();
        app.world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .clear();
        app.world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .clear();

        let undone_doc = app
            .world_mut()
            .resource_mut::<EditorProject>()
            .undo_active_with_target()
            .expect("immediate Undo after inactive-script Gizmo edit must succeed");
        assert_eq!(
            undone_doc,
            crate::model::project::UndoTargetDoc::Hks(inactive_path.clone()),
            "immediate Undo must target the inactive provenance script rather than active_tab!"
        );
        app.update();

        assert_eq!(
            app.world().resource::<EditorProject>().documents[&inactive_path].source,
            inactive_initial,
            "inactive provenance script must revert cleanly on immediate Undo"
        );
        assert_eq!(
            app.world().resource::<EditorProject>().documents[&script_path].source,
            active_modified,
            "active_tab must NOT be undone when the most recent edit was Gizmo write-back to an inactive script"
        );
        let inactive_launches: Vec<PreviewLaunchRequest> = app
            .world_mut()
            .resource_mut::<Messages<PreviewLaunchRequest>>()
            .drain()
            .collect();
        assert_eq!(inactive_launches.len(), 1);
        assert_eq!(
            inactive_launches[0].origin_project_root,
            app.world().resource::<EditorProject>().root
        );
        assert!(inactive_launches[0].preserve_pause);
    }

    #[test]
    fn character_3d_is_preview_only_and_named_3d_camera_targets_exact_preset() {
        use hiraku_engine::stage::StageDefinition;
        use hiraku_engine::stage_inspect::StageProvenance;

        let mut project = EditorProject::load_embedded_demo();
        let script_path = project.startup_script.clone();
        let initial_hks = "let alice = char(\"alice\")\nalice.show()\n";
        project.open_script(&script_path);
        project.replace_active_source(initial_hks.to_string());

        let stage_hson = "\
.{
    scene: null,
    defaultCamera: \"wide\",
    anchors: .{
        desk: .{ position: (0, 0, -2) },
    },
    cameras: .{
        wide: .{
            pose: .{ position: (0, 1.8, 6) },
            projection: .{ kind: \"perspective\", fov: 50, near: 0.1, far: 100 },
        },
        closeup: .{
            pose: .{ position: (0.2, 1.5, 2.0) },
            projection: .{ kind: \"perspective\", fov: 35, near: 0.1, far: 100 },
        },
    },
}
";
        project
            .sync_hson_working_copy("stages/court.stage.hson", stage_hson)
            .unwrap();

        // 1. 3D Character (`is_3d = true`) must NEVER route into 2D `.hks` write-back!
        let actor_3d = StageInspectElement {
            target: StageInspectTarget::Character {
                id: "alice".to_string(),
            },
            label: "alice (3D)".to_string(),
            is_3d: true,
            visible: true,
            world_pos: [1.5, 0.0, -2.5],
            world_rot_quat: [0.0, 0.0, 0.0, 1.0],
            world_scale: [1.0, 1.0, 1.0],
            stage_asset_path: Some("stages/court.stage.hson".to_string()),
            provenance: Some(StageProvenance {
                script_path: script_path.clone(),
                line: 2,
                span: None,
                in_helper_call: false,
            }),
            ..Default::default()
        };
        let mut gizmo = ViewportGizmoState::default();
        let snap = StageInspectSnapshot {
            revision: 1,
            canvas_size: [1920, 1080],
            elements: vec![actor_3d.clone()],
            has_editable_stage_elements: true,
            ..Default::default()
        };
        assert!(to_stage_hson_target(&actor_3d).is_none());
        assert!(
            !commit_current_element_writeback(&mut project, None, &snap, &actor_3d, &mut gizmo),
            "3D Character must remain preview-only and never corrupt 2D .hks statements"
        );
        assert_eq!(project.documents[&script_path].source, initial_hks);

        // 2. Named non-default 3D camera (`camera_id = Some("closeup")`) updates ONLY `closeup`,
        //    leaving `defaultCamera: "wide"` untouched!
        let cam_closeup = StageInspectElement {
            target: StageInspectTarget::StageCamera,
            label: "Camera (closeup)".to_string(),
            is_3d: true,
            visible: true,
            world_pos: [1.25, 1.65, 2.75],
            world_rot_quat: [0.0, 0.0, 0.0, 1.0],
            world_scale: [1.0, 1.0, 1.0],
            stage_asset_path: Some("stages/court.stage.hson".to_string()),
            camera_id: Some("closeup".to_string()),
            ..Default::default()
        };
        assert_eq!(
            to_stage_hson_target(&cam_closeup),
            Some(StageHsonTarget::Camera {
                id: Some("closeup".to_string())
            })
        );
        assert!(commit_current_element_writeback(
            &mut project,
            None,
            &snap,
            &cam_closeup,
            &mut gizmo,
        ));
        let updated_hson = project.read_hson_text("stages/court.stage.hson").unwrap();
        let parsed: StageDefinition = hiraku_script::hson::from_str(&updated_hson).unwrap();
        let wide_tf = parsed.camera("wide").unwrap().pose.transform();
        let closeup_tf = parsed.camera("closeup").unwrap().pose.transform();
        assert!(
            (wide_tf.translation - Vec3::new(0.0, 1.8, 6.0)).length() < 1e-3,
            "default camera `wide` must NOT be overwritten when editing `closeup`"
        );
        assert!(
            (closeup_tf.translation - Vec3::new(1.25, 1.65, 2.75)).length() < 1e-3,
            "`closeup` camera must receive the exact 3D Gizmo transform"
        );
    }
    #[test]
    #[allow(deprecated)]
    fn active_3d_stage_camera_projects_usable_handles_and_drags_cleanly() {
        let mapping = CanvasViewportMapping::from_frame_and_resolution(
            Vec2::new(1600.0, 900.0),
            0.0,
            UVec2::new(1600, 900),
        );
        let eye = Vec3::new(0.0, 1.5, 6.0);
        let look_at = Vec3::new(0.0, 1.0, 0.0);
        let view = Mat4::look_at_rh(eye, look_at, Vec3::Y);
        let vp = Mat4::perspective_infinite_reverse_rh(50.0_f32.to_radians(), 16.0 / 9.0, 0.1) * view;
        let cam = StageCamera3dSnapshot {
            view_proj: vp.to_cols_array(),
            camera_pos: eye.to_array(),
            fov_deg: 50.0,
        };
        let cam_rot = Transform::from_translation(eye)
            .looking_at(look_at, Vec3::Y)
            .rotation;
        let pivot = eye + (look_at - eye).normalize() * 2.5;
        let el = StageInspectElement {
            target: StageInspectTarget::StageCamera,
            label: "Stage Camera".to_string(),
            is_3d: true,
            visible: true,
            world_pos: eye.to_array(),
            world_rot_quat: cam_rot.to_array(),
            world_scale: [1.0, 1.0, 1.0],
            camera_id: Some("wide".to_string()),
            gizmo_pivot_3d: Some(pivot.to_array()),
            ..Default::default()
        };
        let mut gizmo = ViewportGizmoState {
            selected: Some(StageInspectTarget::StageCamera),
            ..Default::default()
        };
        let center = Vec2::new(800.0, 450.0);

        // 1. The camera eye itself can never be projected through its own view (`clip.w ~ 0`).
        assert!(build_3d_gizmo_layout(eye, cam_rot, eye, vp, &mapping).is_none());

        // 2. Anchored at `gizmo_pivot_3d`, crisp handles project to the Viewport center.
        let layout = element_3d_gizmo_layout(&el, &gizmo, &cam, &mapping)
            .expect("active StageCamera must project usable 3D handles");
        assert!((layout.origin.frame_pos - center).length() < 1.0);
        assert_eq!(layout.axes_back_to_front.len(), 3);
        // Editor-side fallback (no engine pivot) also yields centered, usable handles.
        let mut el_fallback = el.clone();
        el_fallback.gizmo_pivot_3d = None;
        let layout_fb = element_3d_gizmo_layout(&el_fallback, &gizmo, &cam, &mapping)
            .expect("fallback pivot must project usable handles");
        assert!((layout_fb.origin.frame_pos - center).length() < 1.0);
        // Non-camera elements are anchored exactly at their own world position.
        let anchor_el = StageInspectElement {
            target: StageInspectTarget::StageAnchor { id: "desk".into() },
            is_3d: true,
            world_pos: [1.0, 0.0, -2.0],
            ..Default::default()
        };
        assert_eq!(gizmo_anchor_offset_3d(&anchor_el, Some(&cam)), Vec3::ZERO);

        // 3. Grab the +Y move handle and drag it: the camera EYE moves by the dragged world delta.
        let y_axis = layout
            .axes_back_to_front
            .iter()
            .find(|a| a.axis == GizmoAxis3d::Y)
            .unwrap();
        let grab = layout.origin.frame_pos.lerp(y_axis.end.frame_pos, 0.6);
        let handle = layout.hit_test(grab, GizmoToolMode::Transform);
        assert_eq!(handle, Some(GizmoHandleKind::MoveAxis3d(GizmoAxis3d::Y)));
        begin_gizmo_drag(&el, handle.unwrap(), grab, &mapping, Some(&cam), &mut gizmo);
        let drag = gizmo.active_drag.clone().expect("drag must begin on camera handle");
        assert!((drag.start_world_pos - pivot).length() < 1e-4);
        assert!((drag.pivot_offset_3d - (pivot - eye)).length() < 1e-4);
        assert_eq!(drag.drag_camera_3d, Some(cam), "camera frozen at drag start");
        let target = pivot + Vec3::Y * (drag.start_axis_param + 0.3);
        let cursor = project_world_point(vp, target, &mapping).unwrap().frame_pos;
        let frozen_cam = drag.drag_camera_3d.unwrap();
        let (next_pos, next_rot, next_scale) =
            compute_3d_drag_transform(&drag, &frozen_cam, &mapping, cursor, false)
                .expect("camera move drag must produce a transform");
        assert!(
            (next_pos - (eye + Vec3::new(0.0, 0.3, 0.0))).length() < 1e-3,
            "camera eye must move by exactly the dragged delta, got {next_pos:?}"
        );
        assert!(next_rot.angle_between(cam_rot) < 1e-4);
        assert_eq!(next_scale, Vec3::ONE);

        // 4. Rotate ring on the camera: rotation changes while the eye stays exactly in place.
        gizmo.active_drag = None;
        gizmo.tool = GizmoToolMode::Rotate;
        let rot_layout = element_3d_gizmo_layout(&el, &gizmo, &cam, &mapping).unwrap();
        let seg = rot_layout
            .ring_segments_back_to_front
            .iter()
            .rev()
            .find(|s| s.axis == GizmoAxis3d::Y && !s.back_facing)
            .expect("front-facing Y ring segment");
        let ring_grab = (seg.p0_frame + seg.p1_frame) * 0.5;
        let rot_handle = rot_layout.hit_test(ring_grab, GizmoToolMode::Rotate).unwrap();
        begin_gizmo_drag(&el, rot_handle, ring_grab, &mapping, Some(&cam), &mut gizmo);
        let rot_drag = gizmo.active_drag.clone().unwrap();
        let (rot_pos, rot_next, _) = compute_3d_drag_transform(
            &rot_drag,
            &cam,
            &mapping,
            ring_grab + Vec2::new(40.0, 0.0),
            false,
        )
        .unwrap();
        assert!((rot_pos - eye).length() < 1e-4, "rotation must keep the camera eye in place");
        assert!(rot_next.angle_between(cam_rot) > 1e-3, "rotation must change the camera rotation");
    }

    #[test]
    fn non_modal_interactive_screen_click_on_unselected_element_bounds_passes_through_to_ui() {
        use bevy::camera::NormalizedRenderTarget;
        use bevy::math::Affine2;
        use bevy::picking::backend::HitData;
        use bevy::picking::events::{Pointer, PointerPress};
        use bevy::picking::pointer::{Location, PointerButton, PointerId};
        use hiraku_engine::runtime_control::RestartState;

        // Selected actor on the left; an UNSELECTED actor on the right whose bounding box overlaps
        // an interactive (non-modal) UI button at `uv = (0.8, 0.5)`.
        let guide = StageInspectElement {
            target: StageInspectTarget::Character { id: "guide".into() },
            visible: true,
            position_norm: [0.2, 0.5],
            pivot_uv: [0.2, 0.5],
            bounds_uv: [0.1, 0.2, 0.3, 0.8],
            unrotated_bounds_uv: [0.1, 0.2, 0.3, 0.8],
            scale: 1.0,
            ..Default::default()
        };
        let npc = StageInspectElement {
            target: StageInspectTarget::Character { id: "npc".into() },
            visible: true,
            position_norm: [0.8, 0.5],
            pivot_uv: [0.8, 0.5],
            bounds_uv: [0.7, 0.2, 0.9, 0.8],
            unrotated_bounds_uv: [0.7, 0.2, 0.9, 0.8],
            scale: 1.0,
            ..Default::default()
        };
        let snap = StageInspectSnapshot {
            revision: 9,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
            elements: vec![guide.clone(), npc],
            camera_3d: None,
            active_modal_ui: false,
            has_interactive_screen: true,
            has_editable_stage_elements: true,
        };
        let status = RuntimeControlStatus {
            ready: true,
            restart: RestartState::Restarted,
            ..Default::default()
        };
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: false,
                hovered: true,
            })
            .insert_resource(ViewportGizmoState {
                selected: Some(guide.target.clone()),
                ..Default::default()
            })
            .insert_resource(snap)
            .insert_resource(status)
            .init_resource::<ViewportPointerTracker>()
            .init_resource::<InputFocus>()
            .add_message::<HirakuPointerInput>()
            .add_message::<StageEditCommand>()
            .add_message::<RequestRedraw>();
        let mut comp = ComputedNode::default();
        comp.size = Vec2::new(1920.0, 1080.0);
        let tf = UiGlobalTransform::from(Affine2::from_translation(Vec2::new(960.0, 540.0)));
        app.world_mut().spawn((GameViewportFrame, comp.clone(), tf));
        app.world_mut().spawn((GameViewportImage, comp.clone(), tf));
        let surface = app
            .world_mut()
            .spawn((ViewportGizmoInputSurface, comp, tf))
            .observe(on_gizmo_surface_press)
            .id();
        let pointer = Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 1920,
                    height: 1080,
                },
                position: Vec2::new(1536.0, 540.0),
            },
        );
        app.world_mut().trigger(PointerPress {
            entity: surface,
            pointer,
            button: PointerButton::Primary,
            hit: HitData::new(surface, 0.0, None, None),
            count: 1,
        });
        let picks: Vec<StageEditCommand> = app
            .world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .drain()
            .collect();
        assert!(
            !picks.iter().any(|c| matches!(c, StageEditCommand::PickAt { .. })),
            "stage-element bounds must never swallow a click on an overlapping interactive UI control"
        );
        let forwarded: Vec<HirakuPointerInput> = app
            .world_mut()
            .resource_mut::<Messages<HirakuPointerInput>>()
            .drain()
            .collect();
        assert_eq!(forwarded.len(), 2, "Move + Press must reach the interactive UI");
        assert_eq!(forwarded[1].phase, HirakuPointerPhase::Press);
        assert!((forwarded[1].uv - Vec2::new(0.8, 0.5)).length() < 1e-4);
    }

    #[test]
    fn four_three_2d_gizmo_drag_converts_stage_delta_pivot_bounds_and_guides() {
        // 1280x720 authored stage inside 1280x960 4:3 output -> stage_uv_rect = [0, 0, 1, 0.75].
        let stage_uv_rect = [0.0, 0.0, 1.0, 0.75];
        let output_px = Vec2::new(1280.0, 960.0);
        // Element starts at stage center (0.5, 0.5) -> output pivot (0.5, 0.375).
        let start_pos_norm = Vec2::new(0.5, 0.5);
        let start_pivot_uv = Vec2::new(0.5, 0.375);
        let start_bounds_uv = [0.4, 0.3, 0.6, 0.45];

        // Dragging 96px vertically in the 1280x960 viewport MUST write 96px stage displacement
        // (96 / 720 = 0.13333... in stage position_norm), NOT 72px (96 / 960 = 0.10), while
        // moving the displayed pivot/bounds by 0.10 in output UV so the gizmo tracks the cursor.
        let identity_basis = [[1.0, 0.0], [0.0, 1.0]];
        let (next_pos, next_pivot, next_bounds, guides) = compute_2d_move_drag(
            start_pos_norm,
            start_pivot_uv,
            start_bounds_uv,
            Vec2::new(0.0, 96.0),
            output_px,
            stage_uv_rect,
            identity_basis,
            false,
        );
        assert!(guides.is_empty());
        assert!((next_pos.x - 0.5).abs() < 1e-5);
        assert!(
            (next_pos.y - (0.5 + 96.0 / 720.0)).abs() < 1e-5,
            "96px vertical drag must produce 96/720 stage delta, got {}",
            next_pos.y - 0.5
        );
        assert!((next_pivot.x - 0.5).abs() < 1e-5);
        assert!((next_pivot.y - (0.375 + 96.0 / 960.0)).abs() < 1e-5);
        assert!((next_bounds[1] - (0.3 + 0.1)).abs() < 1e-5);
        assert!((next_bounds[3] - (0.45 + 0.1)).abs() < 1e-5);

        // Shift-snapping to stage center (0.5, 0.5) must place the horizontal center guide
        // at output UV y = 0.375 (stage center) and move pivot back to (0.5, 0.375).
        let (snapped_pos, snapped_pivot, _, snap_guides) = compute_2d_move_drag(
            Vec2::new(0.51, 0.51),
            Vec2::new(0.51, 0.51 * 0.75),
            [0.41, 0.31, 0.61, 0.46],
            Vec2::new(-5.0, -5.0),
            output_px,
            stage_uv_rect,
            identity_basis,
            true,
        );
        assert!((snapped_pos - Vec2::splat(0.5)).length() < 1e-5);
        assert!((snapped_pivot - Vec2::new(0.5, 0.375)).length() < 1e-5);
        assert!(snap_guides.iter().any(|g| matches!(
            g,
            SnapGuideLine::Horizontal { y_uv, is_center: true } if (*y_uv - 0.375).abs() < 1e-5
        )));
    }

    #[test]
    fn transformed_camera_2d_gizmo_drag_handles_zoom_and_rotation_in_16_9_and_4_3() {
        let stage_px = Vec2::new(1280.0, 720.0);

        // Helper reproducing engine `World2dLens::stage_uv_to_pos_norm_basis` for an
        // orthographic 2D camera with `zoom` and Z rotation `rot_deg`.
        let make_inv_basis = |zoom: f32, rot_deg: f32| -> [[f32; 2]; 2] {
            let cam_world = Mat4::from_rotation_z(rot_deg.to_radians());
            let half = stage_px * (0.5 / zoom);
            let dx_world = cam_world.transform_vector3(Vec3::new(2.0 * half.x, 0.0, 0.0));
            let dy_world = cam_world.transform_vector3(Vec3::new(0.0, -2.0 * half.y, 0.0));
            [
                [dx_world.x / stage_px.x, -dx_world.y / stage_px.y],
                [dy_world.x / stage_px.x, -dy_world.y / stage_px.y],
            ]
        };

        for (mode, output_px, stage_uv_rect) in [
            ("16:9", Vec2::new(1280.0, 720.0), [0.0, 0.0, 1.0, 1.0]),
            ("4:3", Vec2::new(1280.0, 960.0), [0.0, 0.0, 1.0, 0.75]),
        ] {
            let stage_extent = Vec2::new(
                stage_uv_rect[2] - stage_uv_rect[0],
                stage_uv_rect[3] - stage_uv_rect[1],
            );
            let start_pos_norm = Vec2::new(0.5, 0.5);
            let start_pivot_uv = Vec2::new(0.5, 0.5 * stage_extent.y);
            let start_bounds_uv = [0.4, 0.3, 0.6, 0.45];

            // 1. 2x orthographic zoom: dragging 72px vertically on screen must move authored
            //    stage position by 36px (36/720 = 0.05), NOT 72px (which would render as 144px!).
            let zoom_basis = make_inv_basis(2.0, 0.0);
            let (pos_zoom, pivot_zoom, _, _) = compute_2d_move_drag(
                start_pos_norm,
                start_pivot_uv,
                start_bounds_uv,
                Vec2::new(0.0, 72.0),
                output_px,
                stage_uv_rect,
                zoom_basis,
                false,
            );
            assert!(
                (pos_zoom.x - 0.5).abs() < 1e-5,
                "{mode} 2x zoom: X must stay 0.5, got {}",
                pos_zoom.x
            );
            assert!(
                (pos_zoom.y - (0.5 + 36.0 / 720.0)).abs() < 1e-5,
                "{mode} 2x zoom: 72px screen drag must produce 36/720 authored delta, got {}",
                pos_zoom.y - 0.5
            );
            assert!(
                (pivot_zoom - (start_pivot_uv + Vec2::new(0.0, 72.0 / output_px.y))).length()
                    < 1e-5,
                "{mode} 2x zoom: displayed pivot must track cursor 1:1"
            );

            // 2. 90° CCW camera rotation (1x zoom): dragging 72px RIGHT on screen moves along
            //    camera +X == authored world +Y (up), i.e. position_norm.y decreases by 72/720 = 0.1
            //    while position_norm.x stays 0.5!
            let rot90_basis = make_inv_basis(1.0, 90.0);
            let (pos_rot90, pivot_rot90, _, _) = compute_2d_move_drag(
                start_pos_norm,
                start_pivot_uv,
                start_bounds_uv,
                Vec2::new(72.0, 0.0),
                output_px,
                stage_uv_rect,
                rot90_basis,
                false,
            );
            assert!(
                (pos_rot90.x - 0.5).abs() < 1e-5,
                "{mode} 90deg rot: X must stay 0.5, got {}",
                pos_rot90.x
            );
            assert!(
                (pos_rot90.y - (0.5 - 72.0 / 720.0)).abs() < 1e-5,
                "{mode} 90deg rot: 72px right drag must move authored Y by -72/720, got {}",
                pos_rot90.y - 0.5
            );
            assert!(
                (pivot_rot90 - (start_pivot_uv + Vec2::new(72.0 / output_px.x, 0.0))).length()
                    < 1e-5,
                "{mode} 90deg rot: displayed pivot must track cursor 1:1"
            );

            // 3. Arbitrary rotation (37°) + 2x zoom: forward-projecting the resulting authored
            //    world displacement back through the rotated/zoomed camera must match cursor delta!
            let arb_basis = make_inv_basis(2.0, 37.0);
            let delta_px = Vec2::new(64.0, -48.0);
            let (pos_arb, pivot_arb, _, _) = compute_2d_move_drag(
                start_pos_norm,
                start_pivot_uv,
                start_bounds_uv,
                delta_px,
                output_px,
                stage_uv_rect,
                arb_basis,
                false,
            );
            let delta_world = Vec2::new(
                (pos_arb.x - start_pos_norm.x) * stage_px.x,
                -(pos_arb.y - start_pos_norm.y) * stage_px.y,
            );
            let cam_inv = Mat4::from_rotation_z(37.0_f32.to_radians()).inverse();
            let view_delta = cam_inv.transform_vector3(delta_world.extend(0.0));
            let half = stage_px * (0.5 / 2.0);
            let stage_uv_delta = Vec2::new(
                view_delta.x / (2.0 * half.x),
                -view_delta.y / (2.0 * half.y),
            );
            let projected_output_uv_delta = stage_uv_delta * stage_extent;
            let expected_output_uv_delta = delta_px / output_px;
            assert!(
                (projected_output_uv_delta - expected_output_uv_delta).length() < 1e-5,
                "{mode} 37deg+2x: reprojected output UV delta {:?} != cursor UV delta {:?}",
                projected_output_uv_delta,
                expected_output_uv_delta
            );
            assert!(
                ((pivot_arb - start_pivot_uv) - expected_output_uv_delta).length() < 1e-5,
                "{mode} 37deg+2x: pivot UV delta must match cursor UV delta"
            );
        }
    }

    fn setup_2d_element_drag_app(
        stage_px: UVec2,
        camera_2d_inv_basis: [[f32; 2]; 2],
        el: StageInspectElement,
        cursor_pos: Vec2,
    ) -> App {
        use bevy::math::Affine2;
        use bevy::window::PrimaryWindow;

        let mut app = App::new();
        let mut mouse = ButtonInput::<MouseButton>::default();
        mouse.press(MouseButton::Left);

        let mapping = CanvasViewportMapping::from_frame_and_resolution(
            stage_px.as_vec2(),
            0.0,
            stage_px,
        );
        let mut gizmo = ViewportGizmoState {
            selected: Some(el.target.clone()),
            ..Default::default()
        };
        begin_gizmo_drag(
            &el,
            GizmoHandleKind::Move2d,
            Vec2::new(stage_px.x as f32 * 0.5, stage_px.y as f32 * 0.5),
            &mapping,
            None,
            &mut gizmo,
        );

        let snap = StageInspectSnapshot {
            revision: 1,
            canvas_size: [stage_px.x, stage_px.y],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis,
            elements: vec![el],
            camera_3d: None,
            active_modal_ui: false,
            has_interactive_screen: false,
            has_editable_stage_elements: true,
        };

        app.insert_resource(mouse)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<crate::ui::multi_window::MultiWindowManager>()
            .insert_resource(ViewportPlaybackState {
                paused: true,
                focused: true,
                hovered: true,
            })
            .insert_resource(snap)
            .insert_resource(EditorProject::load_embedded_demo())
            .insert_resource(gizmo)
            .add_message::<StageEditCommand>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, drive_active_gizmo_drag);

        let mut win = Window::default();
        win.set_physical_cursor_position(Some(cursor_pos.as_dvec2()));
        app.world_mut().spawn((win, PrimaryWindow));

        let mut comp = ComputedNode::default();
        comp.size = stage_px.as_vec2();
        let tf = UiGlobalTransform::from(Affine2::from_translation(stage_px.as_vec2() * 0.5));
        app.world_mut().spawn((GameViewportFrame, comp.clone(), tf));
        app.world_mut().spawn((GameViewportImage, comp, tf));
        app
    }

    #[test]
    fn world_space_element_drag_uses_world_camera_basis_and_falls_back_when_degenerate() {
        let stage_px = UVec2::new(1280, 720);
        // 2x world zoom + 90 deg CCW camera roll:
        // dx_world = R_z(90) * (1280/2, 0) = (0, 640) -> col0 = [0, -640/720]
        // dy_world = R_z(90) * (0, -720/2) = (360, 0) -> col1 = [360/1280, 0]
        let world_basis = [[0.0, -640.0 / 720.0], [360.0 / 1280.0, 0.0]];

        // Degenerate/singular per-element basis must safely fall back to snapshot world basis!
        let actor = StageInspectElement {
            target: StageInspectTarget::Character {
                id: "alice".into(),
            },
            visible: true,
            position_norm: [0.5, 0.5],
            pivot_uv: [0.5, 0.5],
            bounds_uv: [0.4, 0.3, 0.6, 0.7],
            unrotated_bounds_uv: [0.4, 0.3, 0.6, 0.7],
            scale: 1.0,
            drag_2d_inv_basis: Some([[0.0, 0.0], [0.0, 0.0]]),
            ..Default::default()
        };

        // Drag 144px RIGHT from center (640, 360) -> (784, 360).
        let mut app = setup_2d_element_drag_app(
            stage_px,
            world_basis,
            actor,
            Vec2::new(640.0 + 144.0, 360.0),
        );
        app.update();

        let cmds: Vec<StageEditCommand> = app
            .world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .drain()
            .collect();
        let Some(StageEditCommand::SetTransform2dOverride {
            position_norm: Some(pos),
            ..
        }) = cmds.last()
        else {
            panic!("expected SetTransform2dOverride, got {cmds:?}");
        };
        // delta_stage_uv = (144 / 1280, 0); world_basis * delta_stage_uv = (0, -(640/720)*(144/1280)) = (0, -72/720) = (0, -0.1).
        assert!((pos[0] - 0.5).abs() < 1e-5, "got {pos:?}");
        assert!((pos[1] - 0.4).abs() < 1e-5, "got {pos:?}");
    }

    #[test]
    fn screen_space_picture_drag_ignores_zoomed_rotated_world_camera_basis() {
        let stage_px = UVec2::new(1280, 720);
        // Active 2D world camera is zoomed 2x and rotated 90 deg CCW:
        let zoomed_rotated_world_basis = [[0.0, -640.0 / 720.0], [360.0 / 1280.0, 0.0]];

        // Screen-space picture carries identity `drag_2d_inv_basis` (`[[1, 0], [0, 1]]`).
        let screen_pic = StageInspectElement {
            target: StageInspectTarget::Picture {
                id: "hud_frame".into(),
            },
            visible: true,
            position_norm: [0.25, 0.25],
            pivot_uv: [0.25, 0.25],
            bounds_uv: [0.15, 0.15, 0.35, 0.35],
            unrotated_bounds_uv: [0.15, 0.15, 0.35, 0.35],
            scale: 1.0,
            drag_2d_inv_basis: Some([[1.0, 0.0], [0.0, 1.0]]),
            ..Default::default()
        };

        // Dragging 100 screen pixels RIGHT and 72 screen pixels DOWN must move authored position
        // by the full (100/1280, 72/720) — NOT 50px or rotated axes from the world camera!
        let mut app = setup_2d_element_drag_app(
            stage_px,
            zoomed_rotated_world_basis,
            screen_pic,
            Vec2::new(640.0 + 100.0, 360.0 + 72.0),
        );
        app.update();

        let cmds: Vec<StageEditCommand> = app
            .world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .drain()
            .collect();
        let Some(StageEditCommand::SetTransform2dOverride {
            position_norm: Some(pos),
            ..
        }) = cmds.last()
        else {
            panic!("expected SetTransform2dOverride, got {cmds:?}");
        };
        assert!(
            (pos[0] - (0.25 + 100.0 / 1280.0)).abs() < 1e-5,
            "100px drag must move screen-space picture by 100/1280, got {}",
            pos[0] - 0.25
        );
        assert!(
            (pos[1] - (0.25 + 72.0 / 720.0)).abs() < 1e-5,
            "72px drag must move screen-space picture by 72/720, got {}",
            pos[1] - 0.25
        );
    }

    #[test]
    fn background_picture_drag_uses_per_element_background_view_basis() {
        let stage_px = UVec2::new(1280, 720);
        // World camera is at 1x identity, while Background view has 2x zoom and +90 deg rotation:
        // bg_inv_norm: col0 = [0, -0.5 * (1280/720)], col1 = [0.5 * (720/1280), 0].
        let world_identity = [[1.0, 0.0], [0.0, 1.0]];
        let bg_basis = [
            [0.0, -0.5 * (1280.0 / 720.0)],
            [0.5 * (720.0 / 1280.0), 0.0],
        ];
        let bg_pic = StageInspectElement {
            target: StageInspectTarget::Background,
            visible: true,
            position_norm: [0.3, 0.4],
            pivot_uv: [0.3, 0.4],
            bounds_uv: [0.0, 0.0, 1.0, 1.0],
            unrotated_bounds_uv: [0.0, 0.0, 1.0, 1.0],
            scale: 1.0,
            drag_2d_inv_basis: Some(bg_basis),
            ..Default::default()
        };

        // Dragging 72px DOWN on screen (`delta_stage_uv = (0, 72/720)`) must transform through
        // `bg_basis` into `delta_pos_norm = (+36/1280, 0)` (not `(0, +72/720)`!).
        let mut app = setup_2d_element_drag_app(
            stage_px,
            world_identity,
            bg_pic,
            Vec2::new(640.0, 360.0 + 72.0),
        );
        app.update();

        let cmds: Vec<StageEditCommand> = app
            .world_mut()
            .resource_mut::<Messages<StageEditCommand>>()
            .drain()
            .collect();
        let Some(StageEditCommand::SetTransform2dOverride {
            position_norm: Some(pos),
            ..
        }) = cmds.last()
        else {
            panic!("expected SetTransform2dOverride, got {cmds:?}");
        };
        assert!(
            (pos[0] - (0.3 + 36.0 / 1280.0)).abs() < 1e-5,
            "background X must advance by +36/1280, got {}",
            pos[0] - 0.3
        );
        assert!(
            (pos[1] - 0.4).abs() < 1e-5,
            "background Y must remain 0.4, got {}",
            pos[1]
        );
    }
}
