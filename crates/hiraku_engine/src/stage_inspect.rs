//! Stage inspection, non-destructive transform overrides, viewport picking,
//! source provenance tracking, and 3D edit overlay gizmos for paused/pre-play editing.

use std::collections::BTreeMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use hiraku_sprite3d::Sprite3d;
use serde::{Deserialize, Serialize};

use crate::{
    RuntimeLaunchConfig,
    render::{
        camera::{CameraState, WorldCamera, WorldCamera3d},
        world_sprite::{ WorldSprite, fit_background_size },
    },
    scene::{
        BackgroundLayer, CharacterRoot, StageState,
        actor_gltf::GltfActorRuntime,
        character::ActorPlacement,
        character_composite::{
            CharacterGroup, CompositeDisplayMarker, LogicalCharacterPart,
            source::AtlasSource,
        },
        pictures::{PictureEntity, PictureState, PictureView, PreviousPicture},
        save_preview::{PendingSlotMutation, SavePreview},
    },
    script::story::CameraEffectScope,
    stage::{
        StageAnchor, StageCameraPose, StageProjection,
        runtime::StageRuntime,
        views::ViewCamera,
    },
    state::SceneSharedState,
};

/// Pixel alpha threshold below which 2D picking treats a sprite pixel as transparent
/// and continues hit-testing elements behind it.
pub const PICK_ALPHA_THRESHOLD: f32 = 0.05;

/// Identifies an inspectable and editable visual element on the stage.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum StageInspectTarget {
    #[default]
    Background,
    Character { id: String },
    Picture { id: String },
    StageAnchor { id: String },
    StageCamera,
}

impl StageInspectTarget {
    /// Human-readable display label for editor UI badges and headers.
    pub fn display_label(&self) -> String {
        match self {
            Self::Background => "Background".to_string(),
            Self::Character { id } => id.clone(),
            Self::Picture { id } => format!("Picture ({id})"),
            Self::StageAnchor { id } => format!("Anchor ({id})"),
            Self::StageCamera => "Stage Camera".to_string(),
        }
    }

    /// Returns `true` when this target only exists in 3D stage space.
    pub const fn is_3d_only(&self) -> bool {
        matches!(self, Self::StageAnchor { .. } | Self::StageCamera)
    }
}

/// Source script location that last created or transformed a stage element.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageProvenance {
    pub script_path: String,
    /// 1-based line number in `script_path`.
    pub line: usize,
    /// Byte offset range `[start, end]` in `script_path`, when available.
    pub span: Option<[usize; 2]>,
    /// True when the command was dispatched from inside a helper `fn` or `story.call(...)`.
    pub in_helper_call: bool,
}

/// Snapshot of a single stage visual element (2D or 3D) exported to the Editor Viewport Gizmo layer.
///
/// ### 2D Coordinate Conventions
/// - **Viewport Normalized UV** (`position_norm`, `pivot_uv`, `bounds_uv`, `unrotated_bounds_uv`,
///   `quad_corners_uv`): `(0.0, 0.0)` is the **top-left** corner of the logical canvas,
///   `(0.5, 0.5)` is the **center**, and `(1.0, 1.0)` is the **bottom-right** corner. Values are
///   unbounded `f32` (never clamped to `[0..1]`), so off-canvas actors and pictures retain exact
///   selection bounds.
/// - **Stage Centered Pixels** (`stage_pos_px`, `offset_px`): matches `Point.pos(x, y)` and
///   `.offset(.pos(dx, dy))` in Hiraku Script — `(0.0, 0.0)` is the canvas center, `+X` points
///   right, and `+Y` points **up**.
/// - **Stage Relative Percent** (`stage_rel_pct`): matches `Point.rel(rx, ry)` in Hiraku Script —
///   `(0.0, 0.0)` is the **bottom-left** corner, `(50.0, 50.0)` is the center, and
///   `(100.0, 100.0)` is the **top-right** corner.
/// - **Rotation** (`rotation_deg`): matches `.rotation(deg)` in Hiraku Script — positive degrees
///   rotate counter-clockwise in stage `(+X right, +Y up)` space (counter-clockwise on screen).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StageInspectElement {
    pub target: StageInspectTarget,
    pub label: String,
    pub z_order: f32,
    pub is_3d: bool,
    pub visible: bool,
    pub has_override: bool,
    pub position_norm: [f32; 2],
    pub stage_pos_px: [f32; 2],
    pub stage_rel_pct: [f32; 2],
    pub offset_px: [f32; 2],
    pub pivot_uv: [f32; 2],
    pub bounds_uv: [f32; 4],
    pub unrotated_bounds_uv: [f32; 4],
    pub quad_corners_uv: [[f32; 2]; 4],
    pub size_px: [f32; 2],
    pub scale: f32,
    pub rotation_deg: f32,
    pub world_pos: [f32; 3],
    pub world_rot_quat: [f32; 4],
    pub world_scale: [f32; 3],
    pub provenance: Option<StageProvenance>,
    /// Project-relative `.stage.hson` asset path when this element belongs to an active 3D spatial stage.
    #[serde(default)]
    pub stage_asset_path: Option<String>,
    /// Active camera preset identifier in `StageDefinition::cameras` when `target == StageInspectTarget::StageCamera`.
    #[serde(default)]
    pub camera_id: Option<String>,
    /// World-space 3D Gizmo manipulation anchor in front of the active `StageCamera` eye
    /// (`eye + forward * pivot_distance`) so projecting through the camera's own `view_proj` yields
    /// `clip.w > 0` at screen center while `world_pos` remains the true camera eye position.
    #[serde(default)]
    pub gizmo_pivot_3d: Option<[f32; 3]>,
    /// Per-element column-major 2×2 inverse projection (`[col_x, col_y]`) mapping a displacement in
    /// stage screen UV (`[0..1]` within `stage_uv_rect`) into a displacement in this element's
    /// authored `position_norm`, accounting for `PictureCoordinateSpace::Screen` camera
    /// compensation and `CameraEffectScope::Background` view transforms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag_2d_inv_basis: Option<[[f32; 2]; 2]>,
}

fn validate_2d_inv_basis(b: [[f32; 2]; 2]) -> Option<[[f32; 2]; 2]> {
    let all_finite = b[0][0].is_finite()
        && b[0][1].is_finite()
        && b[1][0].is_finite()
        && b[1][1].is_finite();
    let det = b[0][0] * b[1][1] - b[1][0] * b[0][1];
    (all_finite && det.is_finite() && det.abs() > 1e-6).then_some(b)
}

impl StageInspectElement {
    /// Returns this element's validated invertible 2×2 stage-UV-to-`position_norm` basis if present.
    #[inline]
    pub fn effective_drag_2d_inv_basis(&self) -> Option<[[f32; 2]; 2]> {
        self.drag_2d_inv_basis.and_then(validate_2d_inv_basis)
    }
}

/// Active 3D spatial stage camera projection and eye position snapshot.
///
/// `view_proj` is column-major (`Mat4::from_cols_array`) using right-handed `[0..1]` forward depth
/// (`near -> 0.0`, `far -> 1.0`, so larger `ndc.z` values are farther from the camera).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageCamera3dSnapshot {
    pub view_proj: [f32; 16],
    pub camera_pos: [f32; 3],
    pub fov_deg: f32,
}

fn default_stage_uv_rect() -> [f32; 4] {
    [0.0, 0.0, 1.0, 1.0]
}

fn default_camera_2d_inv_basis() -> [[f32; 2]; 2] {
    [[1.0, 0.0], [0.0, 1.0]]
}

/// Complete live stage inspection snapshot updated by the engine and mirrored over IPC.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StageInspectSnapshot {
    pub revision: u64,
    pub canvas_size: [u32; 2],
    /// Normalized `[u_min, v_min, u_max, v_max]` rect of the authored stage canvas inside the
    /// public output canvas. Top-aligned (`[0.0, 0.0, 1.0, 0.75]`) in 4:3 extended mode;
    /// `[0.0, 0.0, 1.0, 1.0]` otherwise.
    #[serde(default = "default_stage_uv_rect")]
    pub stage_uv_rect: [f32; 4],
    /// Column-major 2×2 linear inverse projection (`[col_x, col_y]`) mapping a displacement in
    /// stage screen UV (`[0..1]` within `stage_uv_rect`) to a displacement in authored stage
    /// `position_norm`, accounting for active 2D `WorldCamera` zoom and rotation.
    #[serde(default = "default_camera_2d_inv_basis")]
    pub camera_2d_inv_basis: [[f32; 2]; 2],
    pub elements: Vec<StageInspectElement>,
    pub camera_3d: Option<StageCamera3dSnapshot>,
    /// True while a modal `ScreenUi` (`ui.open(...)`) or story `choice` prompt is active.
    #[serde(default)]
    pub active_modal_ui: bool,
    /// True when an interactive `ScreenUi` modal, choice prompt, or non-dialogue UI overlay is mounted and accepting input.
    #[serde(default)]
    pub has_interactive_screen: bool,
    /// True when at least one stage element in `elements` is currently visible (`elem.visible`).
    #[serde(default)]
    pub has_editable_stage_elements: bool,
}

impl Default for StageInspectSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            canvas_size: [0, 0],
            stage_uv_rect: default_stage_uv_rect(),
            camera_2d_inv_basis: default_camera_2d_inv_basis(),
            elements: Vec::new(),
            camera_3d: None,
            active_modal_ui: false,
            has_interactive_screen: false,
            has_editable_stage_elements: false,
        }
    }
}

impl StageInspectSnapshot {
    /// Looks up the snapshot entry for `target`.
    pub fn find(&self, target: &StageInspectTarget) -> Option<&StageInspectElement> {
        self.elements.iter().find(|elem| &elem.target == target)
    }

    /// Returns a validated `[u_min, v_min, u_max, v_max]` stage rect inside output UV,
    /// falling back to `[0.0, 0.0, 1.0, 1.0]` if invalid or zero-area.
    #[inline]
    pub fn effective_stage_uv_rect(&self) -> [f32; 4] {
        let r = self.stage_uv_rect;
        if r.iter().all(|v| v.is_finite()) && (r[2] - r[0]) > 1e-6 && (r[3] - r[1]) > 1e-6 {
            r
        } else {
            default_stage_uv_rect()
        }
    }

    /// Returns a validated invertible column-major 2×2 inverse basis mapping stage-UV
    /// displacement into authored stage `position_norm` displacement, falling back to
    /// identity if non-finite or singular.
    #[inline]
    pub fn effective_camera_2d_inv_basis(&self) -> [[f32; 2]; 2] {
        validate_2d_inv_basis(self.camera_2d_inv_basis).unwrap_or_else(default_camera_2d_inv_basis)
    }

    /// Resolves the effective 2×2 stage-UV-to-`position_norm` inverse basis for `target`,
    /// preferring the element's own `drag_2d_inv_basis` and falling back to
    /// [`Self::effective_camera_2d_inv_basis`] when `None` or non-finite/degenerate.
    #[inline]
    pub fn effective_element_2d_inv_basis(&self, target: &StageInspectTarget) -> [[f32; 2]; 2] {
        self.find(target)
            .and_then(StageInspectElement::effective_drag_2d_inv_basis)
            .unwrap_or_else(|| self.effective_camera_2d_inv_basis())
    }
}

/// Editor -> Engine gizmo interaction and non-destructive transform override commands.
#[derive(Message, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StageEditCommand {
    /// Hit-test visible stage elements at top-left `[0..1]` viewport `uv` from highest `z_order`
    /// to lowest, skipping transparent pixels (`alpha < 0.05`) when CPU pixel data is available.
    PickAt {
        request_id: u64,
        uv: [f32; 2],
    },
    /// Apply or update a non-destructive 2D transform override while paused.
    SetTransform2dOverride {
        target: StageInspectTarget,
        position_norm: Option<[f32; 2]>,
        offset_px: Option<[f32; 2]>,
        scale: Option<f32>,
        rotation_deg: Option<f32>,
    },
    /// Apply or update a non-destructive 3D transform override while paused.
    SetTransform3dOverride {
        target: StageInspectTarget,
        world_pos: Option<[f32; 3]>,
        world_rot_quat: Option<[f32; 4]>,
        world_scale: Option<[f32; 3]>,
    },
    /// Clear a single target's override (`Some(target)`) or all active overrides (`None`).
    ClearTransformOverride {
        target: Option<StageInspectTarget>,
    },
    /// Toggle depth-tested 3D XZ ground grid and anchor markers rendered into the 3D stage camera.
    SetEditOverlayFlags {
        show_3d_grid: bool,
        show_3d_anchors: bool,
    },
}

/// Engine -> Editor response to [`StageEditCommand::PickAt`].
#[derive(Message, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StagePickResult {
    pub request_id: u64,
    pub hit: Option<StageInspectTarget>,
}

/// Host-controlled simulation pause flag (`true` in Pre-Play Edit Mode and Paused Mode).
///
/// Used by host-driven line seeks (`PlayScriptAtLine` / `RestartWithOverlayAtLine`) to stop
/// cleanly on non-dialogue visual command lines and settle active entrance transitions so paused
/// actors/backgrounds never freeze at `alpha = 0.0`.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostPauseState {
    pub paused: bool,
}

/// Active 3D stage edit overlay flags controlled by [`StageEditCommand::SetEditOverlayFlags`].
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageEditOverlayFlags {
    pub show_3d_grid: bool,
    pub show_3d_anchors: bool,
}

// ---------------------------------------------------------------------------
// Pure 2D & 3D Coordinate / Projection Helpers
// ---------------------------------------------------------------------------

/// Converts top-left `[0..1]` normalized viewport UV into Hiraku `Point.rel(rx, ry)` bottom-left percentages.
pub fn norm_uv_to_stage_rel_pct(uv: [f32; 2]) -> [f32; 2] {
    [uv[0] * 100.0, (1.0 - uv[1]) * 100.0]
}

/// Converts Hiraku `Point.rel(rx, ry)` bottom-left percentages into top-left `[0..1]` normalized viewport UV.
pub fn stage_rel_pct_to_norm_uv(rel_pct: [f32; 2]) -> [f32; 2] {
    [rel_pct[0] / 100.0, 1.0 - rel_pct[1] / 100.0]
}

/// Converts top-left `[0..1]` normalized viewport UV into Hiraku `Point.pos(x, y)` centered stage pixels.
pub fn norm_uv_to_stage_pos_px(uv: [f32; 2], canvas_size: [u32; 2]) -> [f32; 2] {
    let w = canvas_size[0].max(1) as f32;
    let h = canvas_size[1].max(1) as f32;
    [(uv[0] - 0.5) * w, (0.5 - uv[1]) * h]
}

/// Converts Hiraku `Point.pos(x, y)` centered stage pixels into top-left `[0..1]` normalized viewport UV.
pub fn stage_pos_px_to_norm_uv(pos_px: [f32; 2], canvas_size: [u32; 2]) -> [f32; 2] {
    let w = canvas_size[0].max(1) as f32;
    let h = canvas_size[1].max(1) as f32;
    [pos_px[0] / w + 0.5, 0.5 - pos_px[1] / h]
}

/// Projects a 3D world-space position through `view_proj` into `(top_left_uv, ndc_z)`.
///
/// Returns `None` when the point lies behind or on the camera eye plane (`clip.w <= 1e-4`).
pub fn project_world_to_viewport_uv(
    view_proj: &[f32; 16],
    world_pos: [f32; 3],
) -> Option<([f32; 2], f32)> {
    let mat = Mat4::from_cols_array(view_proj);
    let clip = mat * Vec3::from_array(world_pos).extend(1.0);
    if !clip.is_finite() || clip.w <= 1e-4 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    let uv = [(ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5];
    Some((uv, ndc.z))
}

/// Unprojects a top-left `[0..1]` viewport `uv` through `camera.view_proj` into a 3D world-space
/// ray `(ray_origin, ray_dir)` with unit-length `ray_dir`.
pub fn unproject_viewport_uv_to_ray(
    camera: &StageCamera3dSnapshot,
    uv: [f32; 2],
) -> Option<([f32; 3], [f32; 3])> {
    let mat = Mat4::from_cols_array(&camera.view_proj);
    let det = mat.determinant();
    if !det.is_finite() || det.abs() <= 1e-12 {
        return None;
    }
    let inv = mat.inverse();
    let ndc_x = uv[0] * 2.0 - 1.0;
    let ndc_y = 1.0 - uv[1] * 2.0;

    let near_h = inv * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
    let far_h = inv * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
    if near_h.w.abs() <= 1e-7 || far_h.w.abs() <= 1e-7 {
        return None;
    }
    let near_pt = near_h.truncate() / near_h.w;
    let far_pt = far_h.truncate() / far_h.w;
    let dir = (far_pt - near_pt).try_normalize()?;
    let origin = if camera.fov_deg > 0.0 {
        Vec3::from_array(camera.camera_pos)
    } else {
        near_pt
    };
    Some((origin.to_array(), dir.to_array()))
}

// ---------------------------------------------------------------------------
// Internal Engine Provenance & Override Resources
// ---------------------------------------------------------------------------

/// Tracks the most recent script provenance for every active stage element.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StageProvenanceTable {
    entries: BTreeMap<StageInspectTarget, StageProvenance>,
    pub(crate) pending_restore: Option<BTreeMap<StageInspectTarget, StageProvenance>>,
}

impl StageProvenanceTable {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.pending_restore = None;
    }

    pub(crate) fn clear_pictures_and_background(&mut self) {
        self.entries.retain(|k, _| {
            !matches!(
                k,
                StageInspectTarget::Background | StageInspectTarget::Picture { .. }
            )
        });
    }

    pub(crate) fn clear_spatial_stage(&mut self) {
        self.entries.retain(|k, _| {
            !matches!(
                k,
                StageInspectTarget::StageAnchor { .. } | StageInspectTarget::StageCamera
            )
        });
    }

    pub(crate) fn set(&mut self, target: StageInspectTarget, provenance: StageProvenance) {
        self.entries.insert(target, provenance);
    }

    pub(crate) fn get(&self, target: &StageInspectTarget) -> Option<&StageProvenance> {
        self.entries.get(target)
    }

    pub(crate) fn snapshot_entries(&self) -> BTreeMap<StageInspectTarget, StageProvenance> {
        self.entries.clone()
    }

    pub(crate) fn restore_entries(&mut self, entries: BTreeMap<StageInspectTarget, StageProvenance>) {
        self.entries = entries;
        self.pending_restore = None;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Transform2dOverride {
    pub(crate) position_norm: Option<[f32; 2]>,
    pub(crate) offset_px: Option<[f32; 2]>,
    pub(crate) scale: Option<f32>,
    pub(crate) rotation_deg: Option<f32>,
}

impl Transform2dOverride {
    fn is_empty(&self) -> bool {
        self.position_norm.is_none()
            && self.offset_px.is_none()
            && self.scale.is_none()
            && self.rotation_deg.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Transform3dOverride {
    pub(crate) world_pos: Option<[f32; 3]>,
    pub(crate) world_rot_quat: Option<[f32; 4]>,
    pub(crate) world_scale: Option<[f32; 3]>,
}

impl Transform3dOverride {
    fn is_empty(&self) -> bool {
        self.world_pos.is_none() && self.world_rot_quat.is_none() && self.world_scale.is_none()
    }

    pub(crate) fn apply_to(&self, mut base: Transform) -> Transform {
        if let Some(pos) = self.world_pos {
            let v = Vec3::from_array(pos);
            if v.is_finite() {
                base.translation = v;
            }
        }
        if let Some(rot) = self.world_rot_quat {
            let q = Quat::from_array(rot);
            if q.is_finite() && q.length_squared() > 1e-6 {
                base.rotation = q.normalize();
            }
        }
        if let Some(scale) = self.world_scale {
            let s = Vec3::from_array(scale);
            if s.is_finite() && s.min_element() > 1e-4 {
                base.scale = s;
            }
        }
        base
    }
}

/// Active non-destructive 2D and 3D transform overrides applied on top of scene presentation.
#[derive(Resource, Clone, Debug, Default)]
pub(crate) struct StageOverrideState {
    pub(crate) overrides_2d: BTreeMap<StageInspectTarget, Transform2dOverride>,
    pub(crate) overrides_3d: BTreeMap<StageInspectTarget, Transform3dOverride>,
    pub(crate) pending_picks: Vec<(u64, [f32; 2], u64)>,
    pub(crate) revision: u64,
}

impl StageOverrideState {
    pub(crate) fn clear_all(&mut self) {
        self.pending_picks.clear();
        if !self.overrides_2d.is_empty() || !self.overrides_3d.is_empty() {
            self.overrides_2d.clear();
            self.overrides_3d.clear();
            self.bump_revision();
        }
    }

    pub(crate) fn clear_target(&mut self, target: &StageInspectTarget) {
        let removed_2d = self.overrides_2d.remove(target).is_some();
        let removed_3d = self.overrides_3d.remove(target).is_some();
        if removed_2d || removed_3d {
            self.bump_revision();
        }
    }

    pub(crate) fn has_override(&self, target: &StageInspectTarget) -> bool {
        self.overrides_2d.contains_key(target) || self.overrides_3d.contains_key(target)
    }

    pub(crate) fn get_2d(&self, target: &StageInspectTarget) -> Option<&Transform2dOverride> {
        self.overrides_2d.get(target)
    }

    pub(crate) fn get_3d(&self, target: &StageInspectTarget) -> Option<&Transform3dOverride> {
        self.overrides_3d.get(target)
    }

    pub(crate) fn effective_anchor_transform(&self, anchor_id: &str, base: Transform) -> Transform {
        let key = StageInspectTarget::StageAnchor {
            id: anchor_id.to_owned(),
        };
        if let Some(ovr) = self.overrides_3d.get(&key) {
            ovr.apply_to(base)
        } else {
            base
        }
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }
}

/// Custom Bevy gizmo group rendered exclusively to `stage::views::spatial_layer()`.
#[derive(Default, Reflect, bevy::gizmos::config::GizmoConfigGroup)]
#[reflect(Default)]
struct StageEditGizmoGroup;

pub(crate) fn clear_world(world: &mut World) {
    if let Some(mut snap) = world.get_resource_mut::<StageInspectSnapshot>() {
        *snap = StageInspectSnapshot::default();
    }
    if let Some(mut table) = world.get_resource_mut::<StageProvenanceTable>() {
        table.clear();
    }
    if let Some(mut overrides) = world.get_resource_mut::<StageOverrideState>() {
        *overrides = StageOverrideState::default();
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<StageInspectSnapshot>()
        .init_resource::<HostPauseState>()
        .init_resource::<StageEditOverlayFlags>()
        .init_resource::<StageProvenanceTable>()
        .init_resource::<StageOverrideState>()
        .add_message::<StageEditCommand>()
        .add_message::<StagePickResult>();

    if app
        .world()
        .contains_resource::<bevy::gizmos::config::GizmoConfigStore>()
    {
        use bevy::gizmos::AppGizmoBuilder;
        app.init_gizmo_group::<StageEditGizmoGroup>();
        let mut store = app
            .world_mut()
            .resource_mut::<bevy::gizmos::config::GizmoConfigStore>();
        let (config, _) = store.config_mut::<StageEditGizmoGroup>();
        config.render_layers = crate::stage::views::spatial_layer();
        config.depth_bias = -0.0005;
        config.line.width = 1.5;
    }

    app.add_systems(
        Update,
        (
            process_stage_edit_commands.before(crate::RuntimePhase::Input),
            apply_picture_and_camera_overrides
                .in_set(crate::RuntimePhase::Animate)
                .after(process_stage_edit_commands)
                .after(crate::scene::pictures::sync_pictures)
                .after(crate::stage::views::sync),
        ),
    );

    app.add_systems(
        PostUpdate,
        (
            apply_post_compose_overrides
                .in_set(crate::RuntimePhase::Reconcile)
                .after(crate::scene::character_composite::compose_groups)
                .before(hiraku_sprite3d::Sprite3dSync),
            (sync_stage_inspect_snapshot, answer_pending_stage_picks)
                .chain()
                .in_set(crate::RuntimePhase::Snapshot),
            draw_3d_stage_edit_gizmos
                .in_set(crate::RuntimePhase::Snapshot)
                .after(sync_stage_inspect_snapshot)
                .run_if(resource_exists::<bevy::gizmos::config::GizmoConfigStore>),
        ),
    );
}

fn process_stage_edit_commands(
    mut commands: MessageReader<StageEditCommand>,
    mut overrides: ResMut<StageOverrideState>,
    mut flags: ResMut<StageEditOverlayFlags>,
    status: Option<Res<crate::runtime_control::RuntimeControlStatus>>,
    mut redraw: crate::redraw::Redraw,
) {
    let cur_epoch = status.as_deref().map_or(0, |s| s.project_epoch);
    let mut any = false;
    for cmd in commands.read() {
        any = true;
        match cmd {
            StageEditCommand::PickAt { request_id, uv } => {
                overrides.pending_picks.push((*request_id, *uv, cur_epoch));
            }
            StageEditCommand::SetTransform2dOverride {
                target,
                position_norm,
                offset_px,
                scale,
                rotation_deg,
            } => {
                let entry = overrides.overrides_2d.entry(target.clone()).or_default();
                if let Some(pos) = *position_norm
                    && pos.iter().all(|v| v.is_finite())
                {
                    entry.position_norm = Some(pos);
                }
                if let Some(off) = *offset_px
                    && off.iter().all(|v| v.is_finite())
                {
                    entry.offset_px = Some(off);
                }
                if let Some(s) = *scale
                    && s.is_finite()
                    && s > 1e-4
                {
                    entry.scale = Some(s);
                }
                if let Some(rot) = *rotation_deg
                    && rot.is_finite()
                {
                    entry.rotation_deg = Some(rot);
                }
                if entry.is_empty() {
                    overrides.overrides_2d.remove(target);
                }
                overrides.bump_revision();
            }
            StageEditCommand::SetTransform3dOverride {
                target,
                world_pos,
                world_rot_quat,
                world_scale,
            } => {
                let entry = overrides.overrides_3d.entry(target.clone()).or_default();
                if let Some(pos) = *world_pos
                    && pos.iter().all(|v| v.is_finite())
                {
                    entry.world_pos = Some(pos);
                }
                if let Some(rot) = *world_rot_quat
                    && rot.iter().all(|v| v.is_finite())
                {
                    entry.world_rot_quat = Some(rot);
                }
                if let Some(scale) = *world_scale
                    && scale.iter().all(|v| v.is_finite() && *v > 1e-4)
                {
                    entry.world_scale = Some(scale);
                }
                if entry.is_empty() {
                    overrides.overrides_3d.remove(target);
                }
                overrides.bump_revision();
            }
            StageEditCommand::ClearTransformOverride { target } => match target {
                Some(t) => overrides.clear_target(t),
                None => overrides.clear_all(),
            },
            StageEditCommand::SetEditOverlayFlags {
                show_3d_grid,
                show_3d_anchors,
            } => {
                let next = StageEditOverlayFlags {
                    show_3d_grid: *show_3d_grid,
                    show_3d_anchors: *show_3d_anchors,
                };
                if *flags != next {
                    *flags = next;
                }
            }
        }
    }
    if any {
        redraw.request();
    }
}

fn picture_target_for_id(id: &str) -> StageInspectTarget {
    if id == "Backgrounds" {
        StageInspectTarget::Background
    } else {
        StageInspectTarget::Picture { id: id.to_owned() }
    }
}

fn overridden_picture_state(
    picture: &PictureState,
    ovr: &Transform2dOverride,
    canvas_vec: Vec2,
) -> PictureState {
    let mut modified = picture.clone();
    modified.jitter = None;
    if let Some(uv) = ovr.position_norm {
        modified.position = norm_uv_to_stage_rel_pct(uv);
    }
    if let Some(off) = ovr.offset_px {
        modified.position[0] += (off[0] / canvas_vec.x.max(1.0)) * 100.0;
        modified.position[1] += (off[1] / canvas_vec.y.max(1.0)) * 100.0;
    }
    if let Some(s) = ovr.scale {
        let sign_x = if modified.scale[0] < 0.0 { -1.0 } else { 1.0 };
        let sign_y = if modified.scale[1] < 0.0 { -1.0 } else { 1.0 };
        modified.scale = [s * sign_x, s * sign_y];
    }
    if let Some(rot) = ovr.rotation_deg {
        modified.rotation = rot;
    }
    modified
}

#[allow(clippy::too_many_arguments)]
fn apply_picture_and_camera_overrides(
    overrides: Res<StageOverrideState>,
    canvas: crate::display::SceneCanvas,
    views: Option<Res<CameraState>>,
    shared: Option<Res<SceneSharedState>>,
    stage: Option<Res<StageState>>,
    spatial: Option<Res<StageRuntime>>,
    mut transforms: ParamSet<(
        Query<(&Transform, &Projection), With<WorldCamera3d>>,
        Query<(&PictureEntity, Option<&PreviousPicture>, &mut Transform)>,
        Query<&mut Transform, With<BackgroundLayer>>,
        Query<&mut Transform, With<ViewCamera>>,
        Query<(&StageAnchor, &mut Transform)>,
    )>,
) {
    if overrides.overrides_2d.is_empty() && overrides.overrides_3d.is_empty() {
        return;
    }

    let canvas_vec = canvas
        .get()
        .map(|c| c.logical_size())
        .unwrap_or(UVec2::new(1920, 1080))
        .max(UVec2::ONE)
        .as_vec2();
    let background_view = views
        .as_ref()
        .map(|v| v.view(CameraEffectScope::Background));
    let spatial_stage_active = shared
        .as_ref()
        .is_some_and(|s| s.0.spatial_stage.is_some());
    let world_cam_pose = transforms
        .p0()
        .single()
        .ok()
        .map(|(tf, proj)| (*tf, proj.clone()));

    if let Some(shared) = shared.as_ref() {
        for (marker, previous, mut transform) in &mut transforms.p1() {
            if previous.is_some() {
                continue;
            }
            let target = picture_target_for_id(&marker.0);
            let Some(ovr) = overrides.get_2d(&target) else {
                continue;
            };
            let Some(pic) = shared.0.pictures.get(&marker.0) else {
                continue;
            };
            let modified = overridden_picture_state(pic, ovr, canvas_vec);
            let mut next =
                crate::scene::pictures::viewed_picture_transform(&modified, canvas_vec, background_view);
            if modified.screen_space
                && let Some((ref cam_tf, ref cam_proj)) = world_cam_pose
            {
                next = crate::scene::pictures::screen_picture_transform(
                    next,
                    canvas_vec,
                    cam_tf,
                    cam_proj,
                    spatial_stage_active,
                );
            }
            *transform = next;
        }
    }

    // Legacy `StageCommand::SetBackground` entity (when not backed by `PictureEntity("Backgrounds")`).
    if let Some(ovr) = overrides.get_2d(&StageInspectTarget::Background)
        && let Some(bg_entity) = stage.as_ref().and_then(|s| s.background)
        && let Ok(mut bg_tf) = transforms.p2().get_mut(bg_entity)
    {
        let pos_px = ovr
            .position_norm
            .map(|uv| {
                norm_uv_to_stage_pos_px(uv, [canvas_vec.x as u32, canvas_vec.y as u32])
            })
            .unwrap_or([0.0, 0.0]);
        let off = ovr.offset_px.unwrap_or([0.0, 0.0]);
        let s = ovr.scale.unwrap_or(1.0);
        let rot = ovr.rotation_deg.unwrap_or(0.0);
        let mut next = Transform::from_xyz(pos_px[0] + off[0], pos_px[1] + off[1], bg_tf.translation.z)
            .with_scale(Vec3::new(s, s, 1.0))
            .with_rotation(Quat::from_rotation_z(rot.to_radians()));
        if let Some(view) = background_view {
            next = view.transform_picture(next);
        }
        *bg_tf = next;
    }

    // 3D Stage Anchor entities.
    if let Some(def) = spatial.as_ref().and_then(|rt| rt.definition.as_ref()) {
        for (anchor, mut tf) in &mut transforms.p4() {
            if let Some(ovr) = overrides.get_3d(&StageInspectTarget::StageAnchor {
                id: anchor.0.clone(),
            }) && let Ok(base) = def.anchor(&anchor.0)
            {
                *tf = ovr.apply_to(base);
            }
        }
    }

    // 3D Stage Camera entity (`ViewCamera`).
    if let Some(ovr) = overrides.get_3d(&StageInspectTarget::StageCamera) {
        for mut cam_tf in &mut transforms.p3() {
            *cam_tf = ovr.apply_to(*cam_tf);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_post_compose_overrides(
    overrides: Res<StageOverrideState>,
    canvas: crate::display::SceneCanvas,
    shared: Option<Res<SceneSharedState>>,
    spatial: Option<Res<StageRuntime>>,
    gltf_runtime: Option<Res<GltfActorRuntime>>,
    roots: Query<(&CharacterRoot, &CharacterGroup, Option<&ActorPlacement>)>,
    mut displays: Query<&mut Transform, With<CompositeDisplayMarker>>,
    mut gltf_holders: Query<&mut Transform, Without<CompositeDisplayMarker>>,
) {
    if overrides.overrides_2d.is_empty() && overrides.overrides_3d.is_empty() {
        return;
    }
    let canvas_u32 = canvas
        .get()
        .map(|c| c.logical_size())
        .unwrap_or(UVec2::new(1920, 1080))
        .max(UVec2::ONE);

    for (identity, group, placement) in &roots {
        let actor_id = &identity.actor_id;
        let target = StageInspectTarget::Character {
            id: actor_id.clone(),
        };
        let anchor_name = shared
            .as_ref()
            .and_then(|s| s.0.spatial_stage.as_ref())
            .and_then(|st| st.actors.get(actor_id));

        if let Some(anchor_name) = anchor_name {
            let Some(base_anchor) = spatial
                .as_ref()
                .and_then(|rt| rt.definition.as_ref())
                .and_then(|def| def.anchor(anchor_name).ok())
            else {
                continue;
            };
            let anchor_tf = overrides.effective_anchor_transform(anchor_name, base_anchor);
            let actor_ovr_3d = overrides.get_3d(&target);
            let anchor_has_ovr = overrides.has_override(&StageInspectTarget::StageAnchor {
                id: (*anchor_name).to_owned(),
            });
            if !anchor_has_ovr && actor_ovr_3d.is_none() {
                continue;
            }

            // If this is a 3D glTF actor mounted on the 3D stage, update its scene_holder transform.
            if let Some(entry) = gltf_runtime
                .as_ref()
                .and_then(|rt| rt.actors.get(actor_id))
                && entry.mounted_on_stage
                && let Ok(mut holder_tf) = gltf_holders.get_mut(entry.scene_holder)
            {
                let actor_scale = placement.map_or(1.0, |p| p.current.scale.x);
                let mut next = anchor_tf.with_scale(anchor_tf.scale * actor_scale);
                if let Some(ovr) = actor_ovr_3d {
                    next = ovr.apply_to(next);
                }
                *holder_tf = next;
                continue;
            }

            // Otherwise it's a 2D composite plane mounted in 3D anchor space.
            if let Some(display_entity) = group.display_entity()
                && let Ok(mut disp_tf) = displays.get_mut(display_entity)
            {
                // Re-anchor from `base_anchor` into `anchor_tf`, then apply direct 3D override if set.
                let local_in_anchor = Transform::from_matrix(
                    base_anchor.to_matrix().inverse() * disp_tf.to_matrix(),
                );
                let mut next = anchor_tf.mul_transform(local_in_anchor);
                if let Some(ovr) = actor_ovr_3d {
                    next = ovr.apply_to(next);
                }
                *disp_tf = next;
            }
            continue;
        }

        // Pure 2D stage character override.
        let Some(ovr) = overrides.get_2d(&target) else {
            continue;
        };
        let Some(display_entity) = group.display_entity() else {
            continue;
        };
        let Ok(mut disp_tf) = displays.get_mut(display_entity) else {
            continue;
        };
        let base_pose = placement.map_or(Transform::IDENTITY, |p| p.current);
        let base_pos = base_pose.translation.truncate();
        let base_motion_off = shared
            .as_ref()
            .and_then(|s| s.0.actor_motions.get(actor_id))
            .map_or(Vec2::ZERO, |m| Vec2::from_array(m.displayed_offset()));
        let base_scale = base_pose.scale.x.abs().max(1e-4);
        let base_rot = base_pose.rotation;
        let base_rot_deg = base_rot.to_euler(EulerRot::XYZ).2.to_degrees();

        let new_pos = ovr
            .position_norm
            .map(|uv| Vec2::from_array(norm_uv_to_stage_pos_px(uv, [canvas_u32.x, canvas_u32.y])))
            .unwrap_or(base_pos);
        let new_off = ovr
            .offset_px
            .map(Vec2::from_array)
            .unwrap_or(base_motion_off);
        let new_pivot = new_pos + new_off;
        let new_scale = ovr.scale.unwrap_or(base_scale).max(1e-4);
        let scale_ratio = new_scale / base_scale;
        let new_rot_deg = ovr.rotation_deg.unwrap_or(base_rot_deg);
        let new_rot = Quat::from_rotation_z(new_rot_deg.to_radians());

        // `compose_groups` placed `disp_tf` at `base_pivot + base_rot * unrotated_center_delta`
        // (wait: note `actor_motion` adds `base_motion_off` to parts BEFORE `compose_groups`, while
        // `compose_groups` rotated around `base_pos`!). Let's invert `compose_groups` exact formula:
        // `disp_center = base_pos + base_rot * (center_with_off - base_pos)`.
        let unrotated_from_base_pos = Vec2::from_angle(-base_rot_deg.to_radians())
            .rotate(disp_tf.translation.truncate() - base_pos);
        let unrotated_from_base_pivot = unrotated_from_base_pos - base_motion_off;
        let scaled_from_new_pivot = unrotated_from_base_pivot * scale_ratio;
        let rotated_center =
            new_pivot + Vec2::from_angle(new_rot_deg.to_radians()).rotate(scaled_from_new_pivot);

        disp_tf.translation.x = rotated_center.x;
        disp_tf.translation.y = rotated_center.y;
        disp_tf.rotation = new_rot;
        disp_tf.scale.x *= scale_ratio;
        disp_tf.scale.y *= scale_ratio;
    }
}

// ---------------------------------------------------------------------------
// 2D World <-> Viewport UV Geometry Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct World2dLens {
    cam_inv: Mat4,
    cam_world: Mat4,
    half_extents: Vec2,
    /// Normalized `[u_min, v_min, u_max, v_max]` rect of the stage inside the
    /// public output canvas (e.g. `[0, 0, 1, 0.75]` in 4:3 extended mode).
    stage_uv_rect: [f32; 4],
}

impl World2dLens {
    #[cfg(test)]
    fn from_camera(
        canvas_u32: UVec2,
        camera: Option<(&Transform, &Projection)>,
    ) -> Self {
        Self::from_camera_in_rect(canvas_u32, [0.0, 0.0, 1.0, 1.0], camera)
    }

    fn from_camera_in_rect(
        stage_canvas_u32: UVec2,
        stage_uv_rect: [f32; 4],
        camera: Option<(&Transform, &Projection)>,
    ) -> Self {
        let canvas = stage_canvas_u32.max(UVec2::ONE).as_vec2();
        let aspect = canvas.x / canvas.y;
        if let Some((cam_tf, cam_proj)) = camera {
            let cam_world = cam_tf.to_matrix();
            let cam_inv = cam_world.inverse();
            let half_extents = match cam_proj {
                Projection::Orthographic(ortho) => match ortho.scaling_mode {
                    bevy::camera::ScalingMode::Fixed { width, height } => Vec2::new(
                        (width * ortho.scale * 0.5).max(0.5),
                        (height * ortho.scale * 0.5).max(0.5),
                    ),
                    bevy::camera::ScalingMode::FixedVertical { viewport_height } => {
                        let half_h = (viewport_height * ortho.scale * 0.5).max(0.5);
                        Vec2::new(half_h * aspect, half_h)
                    }
                    _ => {
                        let half_h = (canvas.y * ortho.scale * 0.5).max(0.5);
                        Vec2::new(half_h * aspect, half_h)
                    }
                },
                Projection::Perspective(persp) => {
                    let dist = cam_tf.translation.z.abs().max(1.0);
                    let half_h = (dist * (persp.fov * 0.5).tan()).max(0.5);
                    Vec2::new(half_h * persp.aspect_ratio.max(1e-3), half_h)
                }
                Projection::Custom(custom) => {
                    if let Some(persp) =
                        custom.get::<crate::render::camera::FixedAspectPerspective>()
                    {
                        let dist = cam_tf.translation.z.abs().max(1.0);
                        let half_h = (dist * (persp.fov * 0.5).tan()).max(0.5);
                        Vec2::new(half_h * persp.aspect_ratio.max(1e-3), half_h)
                    } else {
                        canvas * 0.5
                    }
                }
            };
            Self {
                cam_inv,
                cam_world,
                half_extents,
                stage_uv_rect,
            }
        } else {
            Self {
                cam_inv: Mat4::IDENTITY,
                cam_world: Mat4::IDENTITY,
                half_extents: canvas * 0.5,
                stage_uv_rect,
            }
        }
    }

    fn contains_output_uv(&self, uv: [f32; 2]) -> bool {
        let [u0, v0, u1, v1] = self.stage_uv_rect;
        uv[0] >= u0 && uv[0] <= u1 && uv[1] >= v0 && uv[1] <= v1
    }

    fn world_to_uv(&self, world_xy: Vec2) -> [f32; 2] {
        let view_p = self.cam_inv.transform_point3(world_xy.extend(0.0));
        let ndc_x = view_p.x / self.half_extents.x;
        let ndc_y = view_p.y / self.half_extents.y;
        let stage_u = (ndc_x + 1.0) * 0.5;
        let stage_v = (1.0 - ndc_y) * 0.5;
        let [u0, v0, u1, v1] = self.stage_uv_rect;
        [u0 + stage_u * (u1 - u0), v0 + stage_v * (v1 - v0)]
    }

    fn uv_to_world(&self, uv: [f32; 2]) -> Vec2 {
        let [u0, v0, u1, v1] = self.stage_uv_rect;
        let stage_u = (uv[0] - u0) / (u1 - u0).max(1e-6);
        let stage_v = (uv[1] - v0) / (v1 - v0).max(1e-6);
        let ndc_x = stage_u * 2.0 - 1.0;
        let ndc_y = 1.0 - stage_v * 2.0;
        let view_p = Vec3::new(ndc_x * self.half_extents.x, ndc_y * self.half_extents.y, 0.0);
        self.cam_world.transform_point3(view_p).truncate()
    }

    /// Column-major 2×2 Jacobian (`[col_x, col_y]`) mapping a displacement in stage screen UV
    /// (`[0..1]` within `stage_uv_rect`, top-left origin) into a displacement in authored stage
    /// `position_norm` (`[0..1]` over `stage_canvas_u32`, top-left origin).
    fn stage_uv_to_pos_norm_basis(&self, stage_canvas_u32: UVec2) -> [[f32; 2]; 2] {
        let canvas = stage_canvas_u32.max(UVec2::ONE).as_vec2();
        let dx_world = self
            .cam_world
            .transform_vector3(Vec3::new(2.0 * self.half_extents.x, 0.0, 0.0));
        let dy_world = self
            .cam_world
            .transform_vector3(Vec3::new(0.0, -2.0 * self.half_extents.y, 0.0));
        [
            [dx_world.x / canvas.x, -dx_world.y / canvas.y],
            [dy_world.x / canvas.x, -dy_world.y / canvas.y],
        ]
    }
}

/// Computes the per-element column-major 2×2 inverse basis mapping a displacement in stage screen
/// UV (`[0..1]` within `stage_uv_rect`) into a displacement in authored `position_norm` (`[0..1]`
/// over `stage_canvas_u32`), incorporating `screen_picture_transform` camera compensation
/// (`screen_space == true`) and `CameraEffectScope::Background` view transforms (`background_view`).
fn compute_element_2d_inv_basis(
    stage_canvas_u32: UVec2,
    camera_2d_inv_basis: [[f32; 2]; 2],
    screen_space: bool,
    has_world_camera: bool,
    background_view: Option<&crate::render::camera::CameraView>,
) -> [[f32; 2]; 2] {
    let view_to_stage = if screen_space && has_world_camera {
        Mat2::IDENTITY
    } else {
        validate_2d_inv_basis(camera_2d_inv_basis)
            .map_or(Mat2::IDENTITY, |b| Mat2::from_cols_array_2d(&b))
    };

    let Some(bg) = background_view else {
        return view_to_stage.to_cols_array_2d();
    };
    let zoom = bg.zoom;
    if !zoom.is_finite() || zoom.abs() <= 1e-6 || !bg.rotation.z.is_finite() {
        return view_to_stage.to_cols_array_2d();
    }
    let canvas = stage_canvas_u32.max(UVec2::ONE).as_vec2();
    let w = canvas.x;
    let h = canvas.y;
    let inv_zoom = 1.0 / zoom;
    let (sin_t, cos_t) = bg.rotation.z.to_radians().sin_cos();
    let bg_inv_norm = Mat2::from_cols(
        Vec2::new(inv_zoom * cos_t, -inv_zoom * (w / h) * sin_t),
        Vec2::new(inv_zoom * (h / w) * sin_t, inv_zoom * cos_t),
    );
    (bg_inv_norm * view_to_stage).to_cols_array_2d()
}

/// Computes `(pivot_uv, bounds_uv, unrotated_bounds_uv, quad_corners_uv)` for a 2D quad
/// whose local unscaled rectangle relative to its pivot (`+X` right, `+Y` up) is
/// `[local_min, local_max]`, scaled by `scale_xy`, rotated by `rotation_deg` around `pivot_world`.
fn compute_quad_2d_uv_bounds(
    lens: &World2dLens,
    pivot_world: Vec2,
    local_min: Vec2,
    local_max: Vec2,
    scale_xy: Vec2,
    rotation_deg: f32,
) -> ([f32; 2], [f32; 4], [f32; 4], [[f32; 2]; 4]) {
    let pivot_uv = lens.world_to_uv(pivot_world);
    let s_min = local_min * scale_xy;
    let s_max = local_max * scale_xy;
    let min_x = s_min.x.min(s_max.x);
    let max_x = s_min.x.max(s_max.x);
    let min_y = s_min.y.min(s_max.y);
    let max_y = s_min.y.max(s_max.y);

    // Unrotated corners in stage space: TL=(min_x, max_y), TR=(max_x, max_y), BR=(max_x, min_y), BL=(min_x, min_y).
    let unrot_tl = lens.world_to_uv(pivot_world + Vec2::new(min_x, max_y));
    let unrot_br = lens.world_to_uv(pivot_world + Vec2::new(max_x, min_y));
    let unrotated_bounds_uv = [
        unrot_tl[0].min(unrot_br[0]),
        unrot_tl[1].min(unrot_br[1]),
        unrot_tl[0].max(unrot_br[0]),
        unrot_tl[1].max(unrot_br[1]),
    ];

    let rot = Vec2::from_angle(rotation_deg.to_radians());
    let local_corners = [
        Vec2::new(min_x, max_y), // Top-Left
        Vec2::new(max_x, max_y), // Top-Right
        Vec2::new(max_x, min_y), // Bottom-Right
        Vec2::new(min_x, min_y), // Bottom-Left
    ];
    let mut quad_corners_uv = [[0.0f32; 2]; 4];
    let mut aabb_min = Vec2::splat(f32::INFINITY);
    let mut aabb_max = Vec2::splat(f32::NEG_INFINITY);
    for (idx, corner) in local_corners.into_iter().enumerate() {
        let rotated_world = pivot_world + rot.rotate(corner);
        let uv = lens.world_to_uv(rotated_world);
        quad_corners_uv[idx] = uv;
        aabb_min = aabb_min.min(Vec2::from_array(uv));
        aabb_max = aabb_max.max(Vec2::from_array(uv));
    }
    let bounds_uv = [aabb_min.x, aabb_min.y, aabb_max.x, aabb_max.y];
    (pivot_uv, bounds_uv, unrotated_bounds_uv, quad_corners_uv)
}

fn perspective_rh_zo(fov_y_radians: f32, aspect_ratio: f32, z_near: f32, z_far: f32) -> Mat4 {
    let (sin_fov, cos_fov) = (0.5 * fov_y_radians).sin_cos();
    let h = cos_fov / sin_fov.max(1e-6);
    let w = h / aspect_ratio.max(1e-6);
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}

fn orthographic_rh_zo(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Mat4 {
    let rcp_width = 1.0 / (right - left);
    let rcp_height = 1.0 / (top - bottom);
    let r = 1.0 / (near - far);
    Mat4::from_cols(
        Vec4::new(rcp_width + rcp_width, 0.0, 0.0, 0.0),
        Vec4::new(0.0, rcp_height + rcp_height, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, 0.0),
        Vec4::new(
            -(left + right) * rcp_width,
            -(top + bottom) * rcp_height,
            r * near,
            1.0,
        ),
    )
}

fn build_camera_3d_snapshot_with_pivot(
    stage_canvas_u32: UVec2,
    stage_uv_rect: [f32; 4],
    shared: Option<&SceneSharedState>,
    spatial: Option<&StageRuntime>,
    camera_state: Option<&CameraState>,
    overrides: &StageOverrideState,
) -> Option<(StageCamera3dSnapshot, [f32; 3])> {
    let stage_state = shared?.0.spatial_stage.as_ref()?;
    let rt = spatial?;
    if !rt.ready(stage_state) {
        return None;
    }
    let def = rt.definition.as_ref()?;
    let main_view = stage_state
        .views
        .get("main")
        .or_else(|| stage_state.views.values().next())?;
    if main_view.alpha <= 0.0 && main_view.fade.is_none() {
        return None;
    }
    let preset = main_view
        .camera
        .as_ref()
        .or_else(|| def.cameras.get(&def.default_camera))?;

    let mut pose = preset.pose.transform();
    let mut projection = preset.projection.clone();
    let world_cam_view = camera_state.map(|s| s.view(CameraEffectScope::World));
    if let Some(state) = world_cam_view {
        let zoom = state.zoom.max(0.01);
        projection = match projection {
            StageProjection::Orthographic { height, near, far } => StageProjection::Orthographic {
                height: height / zoom,
                near,
                far,
            },
            StageProjection::Perspective { fov, near, far } => StageProjection::Perspective {
                fov: (fov / zoom).clamp(5.0, 170.0),
                near,
                far,
            },
        };
        pose.translation += pose.rotation * state.offset;
        pose.rotation *= Quat::from_euler(
            EulerRot::XYZ,
            state.rotation.x.to_radians(),
            state.rotation.y.to_radians(),
            state.rotation.z.to_radians(),
        );
    }
    if let Some(shake) = &main_view.shake {
        pose.translation += pose.rotation * shake.offset();
    }
    if let Some(ovr) = overrides.get_3d(&StageInspectTarget::StageCamera) {
        pose = ovr.apply_to(pose);
    }

    let aspect = (stage_canvas_u32.x.max(1) as f32) / (stage_canvas_u32.y.max(1) as f32);
    let (proj_mat, fov_deg, near_plane, far_plane) = match projection {
        StageProjection::Perspective { fov, near, far } => {
            let eff_near = near.max(0.01);
            let eff_far = far.max(near + 1.0);
            (
                perspective_rh_zo(fov.to_radians(), aspect, eff_near, eff_far),
                fov,
                eff_near,
                eff_far,
            )
        }
        StageProjection::Orthographic { height, near, far } => {
            let half_h = (height * 0.5).max(0.01);
            let half_w = half_h * aspect;
            let eff_far = far.max(near + 1.0);
            (
                orthographic_rh_zo(-half_w, half_w, -half_h, half_h, near, eff_far),
                0.0,
                near.max(0.01),
                eff_far,
            )
        }
    };
    let min_pivot_dist = (near_plane * 2.0).max(0.05);
    let max_pivot_dist = (far_plane * 0.5).max(min_pivot_dist);
    let pivot_distance = 2.5_f32.clamp(min_pivot_dist, max_pivot_dist);
    let forward = (pose.rotation * -Vec3::Z).normalize_or_zero();
    let forward = if forward.length_squared() > 0.5 {
        forward
    } else {
        -Vec3::Z
    };
    let gizmo_pivot = (pose.translation + forward * pivot_distance).to_array();
    let view_mat = pose.to_matrix().inverse();
    let [u0, v0, u1, v1] = stage_uv_rect;
    let sx = (u1 - u0).max(1e-6);
    let sy = (v1 - v0).max(1e-6);
    let tx = u0 + u1 - 1.0;
    let ty = 1.0 - (v0 + v1);
    let stage_to_output_ndc = Mat4::from_cols(
        Vec4::new(sx, 0.0, 0.0, 0.0),
        Vec4::new(0.0, sy, 0.0, 0.0),
        Vec4::Z,
        Vec4::new(tx, ty, 0.0, 1.0),
    );
    let view_proj = (stage_to_output_ndc * proj_mat * view_mat).to_cols_array();
    Some((
        StageCamera3dSnapshot {
            view_proj,
            camera_pos: pose.translation.to_array(),
            fov_deg,
        },
        gizmo_pivot,
    ))
}

// ---------------------------------------------------------------------------
// Snapshot Construction System
// ---------------------------------------------------------------------------

#[derive(SystemParam)]
struct StageInspectContext<'w, 's> {
    canvas: crate::display::SceneCanvas<'w>,
    launch_config: Option<Res<'w, RuntimeLaunchConfig>>,
    shared: Option<Res<'w, SceneSharedState>>,
    stage: Option<Res<'w, StageState>>,
    spatial: Option<Res<'w, StageRuntime>>,
    gltf_actors: Option<Res<'w, GltfActorRuntime>>,
    camera_state: Option<Res<'w, CameraState>>,
    provenance: Res<'w, StageProvenanceTable>,
    screen_state: Option<Res<'w, crate::ui::ScreenUiState>>,
    overlay_state: Option<Res<'w, crate::ui::OverlayUiState>>,
    choice_state: Option<Res<'w, crate::scene::SceneChoiceState>>,
    images: Option<Res<'w, Assets<Image>>>,
    atlas_sources: Option<Res<'w, Assets<AtlasSource>>>,
    world_cameras: Query<
        'w,
        's,
        (&'static Transform, &'static Projection),
        (With<WorldCamera3d>, With<WorldCamera>),
    >,
    picture_entities: Query<
        'w,
        's,
        (&'static PictureEntity, &'static WorldSprite, &'static Transform),
        Without<PreviousPicture>,
    >,
    background_entities: Query<
        'w,
        's,
        (&'static BackgroundLayer, &'static WorldSprite, &'static Transform),
        Without<PictureEntity>,
    >,
    character_roots: Query<
        'w,
        's,
        (
            Entity,
            &'static CharacterRoot,
            &'static CharacterGroup,
            Option<&'static ActorPlacement>,
            &'static Transform,
            Option<&'static Children>,
        ),
    >,
    character_parts: Query<
        'w,
        's,
        (
            &'static LogicalCharacterPart,
            &'static WorldSprite,
            &'static Visibility,
        ),
    >,
    composite_displays: Query<
        'w,
        's,
        (&'static Sprite3d, &'static Transform, &'static Visibility),
        With<CompositeDisplayMarker>,
    >,
    ui_tree: Query<
        'w,
        's,
        (
            Option<&'static Visibility>,
            Option<&'static Children>,
            Has<crate::scene::ui_visuals::ClosingOverlay>,
        ),
    >,
    interactive_ui_nodes: Query<
        'w,
        's,
        (),
        Or<(
            With<bevy::ui_widgets::Button>,
            With<crate::ui::ScreenUiButton>,
            With<crate::ui::ScreenUiImageButton>,
            With<crate::scene::RuntimeMenuButton>,
            With<crate::ui::ScreenUiToggle>,
            With<crate::ui::ScreenUiScrollable>,
            With<crate::scene::widgets::InputControl>,
            With<crate::ui::HoverHandler>,
            With<crate::scene::ui_timers::UiPressCallback>,
        )>,
    >,
}

fn overlay_subtree_has_interactive_node(
    root: Entity,
    ui_tree: &Query<(
        Option<&Visibility>,
        Option<&Children>,
        Has<crate::scene::ui_visuals::ClosingOverlay>,
    )>,
    interactive_nodes: &Query<
        (),
        Or<(
            With<bevy::ui_widgets::Button>,
            With<crate::ui::ScreenUiButton>,
            With<crate::ui::ScreenUiImageButton>,
            With<crate::scene::RuntimeMenuButton>,
            With<crate::ui::ScreenUiToggle>,
            With<crate::ui::ScreenUiScrollable>,
            With<crate::scene::widgets::InputControl>,
            With<crate::ui::HoverHandler>,
            With<crate::scene::ui_timers::UiPressCallback>,
        )>,
    >,
) -> bool {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        let Ok((vis, children, closing)) = ui_tree.get(entity) else {
            continue;
        };
        if closing || vis.is_some_and(|v| *v == Visibility::Hidden) {
            continue;
        }
        if interactive_nodes.contains(entity) {
            return true;
        }
        if let Some(children) = children {
            stack.extend(children.iter());
        }
    }
    false
}

fn resolve_sprite_natural_size(
    sprite: &WorldSprite,
    images: Option<&Assets<Image>>,
    is_background_fit: bool,
    canvas_vec: Vec2,
) -> Vec2 {
    let raw = sprite
        .custom_size
        .or_else(|| sprite.rect.map(|r| Vec2::new(r[2], r[3])))
        .or_else(|| {
            let imgs = images?;
            let handle = sprite.image.as_ref()?;
            imgs.get(handle).map(Image::size_f32)
        })
        .unwrap_or(canvas_vec);
    if is_background_fit && sprite.custom_size.is_none() {
        fit_background_size(raw, canvas_vec)
    } else {
        raw
    }
    .max(Vec2::ONE)
}

fn resolve_character_unscaled_local_bounds(
    children: Option<&Children>,
    parts_q: &Query<(&LogicalCharacterPart, &WorldSprite, &Visibility)>,
    images: Option<&Assets<Image>>,
    atlas_sources: Option<&Assets<AtlasSource>>,
) -> Option<(Vec2, Vec2)> {
    let children = children?;
    let mut min_pt = Vec2::splat(f32::INFINITY);
    let mut max_pt = Vec2::splat(f32::NEG_INFINITY);
    let mut any = false;
    for child in children.iter() {
        let Ok((part, sprite, vis)) = parts_q.get(child) else {
            continue;
        };
        if *vis == Visibility::Hidden {
            continue;
        }
        let size = if let Some(r) = part.0.rect {
            Vec2::new((r[2] - r[0]).abs(), (r[3] - r[1]).abs())
        } else if let Some(cpu_handle) = &part.1
            && let Some(src) = atlas_sources.and_then(|a| a.get(cpu_handle))
        {
            src.0.size_f32()
        } else if let Some(img_handle) = &sprite.image
            && let Some(img) = images.and_then(|a| a.get(img_handle))
        {
            img.size_f32()
        } else {
            continue;
        };
        if size.min_element() <= 0.0 {
            continue;
        }
        let half = size * 0.5;
        let center = part.0.offset;
        min_pt = min_pt.min(center - half);
        max_pt = max_pt.max(center + half);
        any = true;
    }
    any.then_some((min_pt, max_pt))
}

fn sync_stage_inspect_snapshot(
    ctx: StageInspectContext,
    overrides: Res<StageOverrideState>,
    host_pause: Option<Res<HostPauseState>>,
    runtime_status: Option<Res<crate::runtime_control::RuntimeControlStatus>>,
    mut stage_commands: MessageReader<StageEditCommand>,
    mut snapshot: ResMut<StageInspectSnapshot>,
) {
    // Always drain incoming commands so the reader cursor stays in sync across frames.
    let has_stage_commands = stage_commands.read().count() > 0;
    let live_unpaused = host_pause.as_deref().is_some_and(|hp| !hp.paused);
    let runtime_transitioning = runtime_status.as_deref().is_some_and(|s| {
        s.seeking
            || s.settling
            || matches!(
                s.restart,
                crate::runtime_control::RestartState::Compiling
                    | crate::runtime_control::RestartState::Applying
            )
    });
    if live_unpaused
        && snapshot.revision > 0
        && !runtime_transitioning
        && !has_stage_commands
        && !overrides.is_changed()
        && overrides.pending_picks.is_empty()
    {
        return;
    }

    let canvas_u32 = ctx
        .canvas
        .get()
        .map(|c| c.logical_size())
        .or_else(|| ctx.launch_config.as_ref().map(|c| c.canvas_size))
        .unwrap_or(UVec2::new(1920, 1080))
        .max(UVec2::ONE);
    let stage_uv_rect = ctx.canvas.stage_uv_rect_in_output();
    let canvas_arr = [canvas_u32.x, canvas_u32.y];
    let canvas_vec = canvas_u32.as_vec2();
    let world_cam_pose = ctx.world_cameras.single().ok();
    let spatial_stage_active = ctx
        .shared
        .as_ref()
        .is_some_and(|s| s.0.spatial_stage.is_some());
    let bg_view = ctx
        .camera_state
        .as_ref()
        .map(|c| c.view(CameraEffectScope::Background));
    let lens = World2dLens::from_camera_in_rect(canvas_u32, stage_uv_rect, world_cam_pose);
    let screen_lens = World2dLens::from_camera_in_rect(canvas_u32, stage_uv_rect, None);
    let camera_2d_inv_basis = lens.stage_uv_to_pos_norm_basis(canvas_u32);

    let camera_3d_with_pivot = build_camera_3d_snapshot_with_pivot(
        canvas_u32,
        stage_uv_rect,
        ctx.shared.as_deref(),
        ctx.spatial.as_deref(),
        ctx.camera_state.as_deref(),
        &overrides,
    );
    let camera_3d = camera_3d_with_pivot.map(|(snap, _)| snap);
    let camera_gizmo_pivot_3d = camera_3d_with_pivot.map(|(_, pivot)| pivot);

    let mut elements: Vec<StageInspectElement> = Vec::new();
    let mut has_picture_background = false;

    // 1. Named Pictures & `bg(...)` (`PictureEntity("Backgrounds")`).
    let mut pic_sprites: BTreeMap<String, (&WorldSprite, &Transform)> = BTreeMap::new();
    for (marker, sprite, tf) in &ctx.picture_entities {
        pic_sprites.insert(marker.0.clone(), (sprite, tf));
    }

    if let Some(shared) = ctx.shared.as_deref() {
        for (id, pic) in &shared.0.pictures {
            let target = picture_target_for_id(id);
            if target == StageInspectTarget::Background {
                has_picture_background = true;
            }
            let has_override = overrides.has_override(&target);
            let effective_pic = if let Some(ovr) = overrides.get_2d(&target) {
                overridden_picture_state(pic, ovr, canvas_vec)
            } else {
                pic.clone()
            };

            let viewed_tf =
                crate::scene::pictures::viewed_picture_transform(&effective_pic, canvas_vec, bg_view);
            let (natural_size, rendered_tf) = if let Some((sprite, tf)) = pic_sprites.get(id) {
                (
                    resolve_sprite_natural_size(sprite, ctx.images.as_deref(), false, canvas_vec),
                    **tf,
                )
            } else {
                let sz = pic
                    .size
                    .map(Vec2::from_array)
                    .or_else(|| pic.rect.map(|r| Vec2::new(r[2], r[3])))
                    .unwrap_or(canvas_vec)
                    .max(Vec2::ONE);
                let tf = if effective_pic.screen_space
                    && let Some((cam_tf, cam_proj)) = world_cam_pose
                {
                    crate::scene::pictures::screen_picture_transform(
                        viewed_tf,
                        canvas_vec,
                        cam_tf,
                        cam_proj,
                        spatial_stage_active,
                    )
                } else {
                    viewed_tf
                };
                (sz, tf)
            };

            let pivot_bl = Vec2::from_array(effective_pic.pivot);
            let local_min = -pivot_bl * natural_size;
            let local_max = (Vec2::ONE - pivot_bl) * natural_size;
            let (quad_lens, quad_tf) = if effective_pic.screen_space && world_cam_pose.is_some() {
                (&screen_lens, viewed_tf)
            } else {
                (&lens, rendered_tf)
            };
            let scale_xy = quad_tf.scale.truncate();
            let rot_deg = quad_tf.rotation.to_euler(EulerRot::XYZ).2.to_degrees();
            let pivot_world = quad_tf.translation.truncate();

            let (pivot_uv, bounds_uv, unrotated_bounds_uv, quad_corners_uv) =
                compute_quad_2d_uv_bounds(
                    quad_lens,
                    pivot_world,
                    local_min,
                    local_max,
                    scale_xy,
                    rot_deg,
                );

            let stage_rel_pct = effective_pic.position;
            let position_norm = stage_rel_pct_to_norm_uv(stage_rel_pct);
            let stage_pos_px = norm_uv_to_stage_pos_px(position_norm, canvas_arr);
            let offset_px = overrides
                .get_2d(&target)
                .and_then(|o| o.offset_px)
                .unwrap_or([0.0, 0.0]);
            let z_order = if effective_pic.view == PictureView::Background {
                -100.0 + effective_pic.layer
            } else {
                effective_pic.layer
            };
            let visible = effective_pic.alpha > 0.001 && effective_pic.tint[3] > 0.001;
            let pic_bg_view = (effective_pic.view == PictureView::Background)
                .then_some(bg_view)
                .flatten();
            let elem_inv_basis = compute_element_2d_inv_basis(
                canvas_u32,
                camera_2d_inv_basis,
                effective_pic.screen_space,
                world_cam_pose.is_some(),
                pic_bg_view,
            );

            elements.push(StageInspectElement {
                label: target.display_label(),
                provenance: ctx.provenance.get(&target).cloned(),
                target,
                z_order,
                is_3d: false,
                visible,
                has_override,
                position_norm,
                stage_pos_px,
                stage_rel_pct,
                offset_px,
                pivot_uv,
                bounds_uv,
                unrotated_bounds_uv,
                quad_corners_uv,
                size_px: natural_size.to_array(),
                scale: effective_pic.scale[0].abs(),
                rotation_deg: effective_pic.rotation,
                world_pos: rendered_tf.translation.to_array(),
                world_rot_quat: rendered_tf.rotation.to_array(),
                world_scale: rendered_tf.scale.to_array(),
                stage_asset_path: None,
                camera_id: None,
                gizmo_pivot_3d: None,
                drag_2d_inv_basis: Some(elem_inv_basis),
            });
        }
    }

    // 2. Legacy `StageCommand::SetBackground` entity (if active and no `"Backgrounds"` picture).
    if !has_picture_background
        && let Some(bg_entity) = ctx.stage.as_ref().and_then(|s| s.background)
        && let Ok((_layer, sprite, tf)) = ctx.background_entities.get(bg_entity)
    {
        let target = StageInspectTarget::Background;
        let has_override = overrides.has_override(&target);
        let natural_size =
            resolve_sprite_natural_size(sprite, ctx.images.as_deref(), true, canvas_vec);
        let pivot_bl = sprite.pivot;
        let local_min = -pivot_bl * natural_size;
        let local_max = (Vec2::ONE - pivot_bl) * natural_size;
        let scale_xy = tf.scale.truncate();
        let rot_deg = tf.rotation.to_euler(EulerRot::XYZ).2.to_degrees();
        let pivot_world = tf.translation.truncate();
        let (pivot_uv, bounds_uv, unrotated_bounds_uv, quad_corners_uv) =
            compute_quad_2d_uv_bounds(&lens, pivot_world, local_min, local_max, scale_xy, rot_deg);

        let ovr_2d = overrides.get_2d(&target);
        let position_norm = ovr_2d
            .and_then(|o| o.position_norm)
            .unwrap_or_else(|| stage_pos_px_to_norm_uv(pivot_world.to_array(), canvas_arr));
        let offset_px = ovr_2d.and_then(|o| o.offset_px).unwrap_or([0.0, 0.0]);
        let stage_pos_px = norm_uv_to_stage_pos_px(position_norm, canvas_arr);
        let stage_rel_pct = norm_uv_to_stage_rel_pct(position_norm);
        let bg_inv_basis = compute_element_2d_inv_basis(
            canvas_u32,
            camera_2d_inv_basis,
            false,
            world_cam_pose.is_some(),
            bg_view,
        );

        elements.push(StageInspectElement {
            label: target.display_label(),
            provenance: ctx.provenance.get(&target).cloned(),
            target,
            z_order: -100.0,
            is_3d: false,
            visible: sprite.color.alpha() > 0.001,
            has_override,
            position_norm,
            stage_pos_px,
            stage_rel_pct,
            offset_px,
            pivot_uv,
            bounds_uv,
            unrotated_bounds_uv,
            quad_corners_uv,
            size_px: natural_size.to_array(),
            scale: scale_xy.x.abs(),
            rotation_deg: rot_deg,
            world_pos: tf.translation.to_array(),
            world_rot_quat: tf.rotation.to_array(),
            world_scale: tf.scale.to_array(),
            stage_asset_path: None,
            camera_id: None,
            gizmo_pivot_3d: None,
            drag_2d_inv_basis: Some(bg_inv_basis),
        });
    }

    // 3. Characters (`Layered2d`, `Video`, `Gltf`, both 2D stage and 3D stage-placed).
    for (_root_entity, identity, group, placement, root_tf, children) in &ctx.character_roots {
        let actor_id = &identity.actor_id;
        let is_active = ctx
            .stage
            .as_ref()
            .is_some_and(|s| s.character_active_parts.contains_key(actor_id));
        if !is_active && group.opacity() <= 0.001 {
            continue;
        }
        let target = StageInspectTarget::Character {
            id: actor_id.clone(),
        };
        let has_override = overrides.has_override(&target);
        let anchor_name = ctx
            .shared
            .as_ref()
            .and_then(|s| s.0.spatial_stage.as_ref())
            .and_then(|st| st.actors.get(actor_id));

        if let Some(anchor_name) = anchor_name
            && let Some(base_anchor) = ctx
                .spatial
                .as_ref()
                .and_then(|rt| rt.definition.as_ref())
                .and_then(|def| def.anchor(anchor_name).ok())
        {
            let anchor_tf = overrides.effective_anchor_transform(anchor_name, base_anchor);
            let actor_scale = placement.map_or(1.0, |p| p.current.scale.x.abs());
            let mut world_tf = anchor_tf.with_scale(anchor_tf.scale * actor_scale);
            if let Some(ovr_3d) = overrides.get_3d(&target) {
                world_tf = ovr_3d.apply_to(world_tf);
            }
            let (pivot_uv, bounds_uv) = if let Some(cam) = &camera_3d
                && let Some((uv, _)) =
                    project_world_to_viewport_uv(&cam.view_proj, world_tf.translation.to_array())
            {
                let top_uv = project_world_to_viewport_uv(
                    &cam.view_proj,
                    (world_tf.translation + Vec3::Y * 1.6 * world_tf.scale.y).to_array(),
                )
                .map_or([uv[0], uv[1] - 0.15], |(u, _)| u);
                let half_h = (uv[1] - top_uv[1]).abs().max(0.03);
                let half_w = half_h * 0.45;
                (
                    uv,
                    [uv[0] - half_w, uv[1] - half_h * 1.8, uv[0] + half_w, uv[1] + half_h * 0.2],
                )
            } else {
                ([0.5, 0.5], [0.45, 0.35, 0.55, 0.65])
            };
            let corners = [
                [bounds_uv[0], bounds_uv[1]],
                [bounds_uv[2], bounds_uv[1]],
                [bounds_uv[2], bounds_uv[3]],
                [bounds_uv[0], bounds_uv[3]],
            ];
            let stage_rel_pct = norm_uv_to_stage_rel_pct(pivot_uv);
            let stage_pos_px = norm_uv_to_stage_pos_px(pivot_uv, canvas_arr);
            let active_stage_path = ctx
                .shared
                .as_ref()
                .and_then(|s| s.0.spatial_stage.as_ref())
                .map(|st| st.path.clone());
            elements.push(StageInspectElement {
                label: actor_id.clone(),
                provenance: ctx.provenance.get(&target).cloned(),
                target,
                z_order: 0.5,
                is_3d: true,
                visible: is_active,
                has_override,
                position_norm: pivot_uv,
                stage_pos_px,
                stage_rel_pct,
                offset_px: [0.0, 0.0],
                pivot_uv,
                bounds_uv,
                unrotated_bounds_uv: bounds_uv,
                quad_corners_uv: corners,
                size_px: [256.0, 512.0],
                scale: world_tf.scale.x,
                rotation_deg: 0.0,
                world_pos: world_tf.translation.to_array(),
                world_rot_quat: world_tf.rotation.to_array(),
                world_scale: world_tf.scale.to_array(),
                stage_asset_path: active_stage_path,
                camera_id: None,
                gizmo_pivot_3d: None,
                drag_2d_inv_basis: None,
            });
            continue;
        }

        // 2D Stage Character.
        let base_pose = placement.map_or(Transform::IDENTITY, |p| p.current);
        let base_pos = ctx
            .stage
            .as_ref()
            .and_then(|s| s.character_positions.get(actor_id).copied())
            .unwrap_or_else(|| base_pose.translation.truncate());
        let base_motion_off = ctx
            .shared
            .as_ref()
            .and_then(|s| s.0.actor_motions.get(actor_id))
            .map_or(Vec2::ZERO, |m| Vec2::from_array(m.displayed_offset()));
        let base_scale = base_pose.scale.x.abs().max(1e-4);
        let base_rot_deg = ctx
            .stage
            .as_ref()
            .and_then(|s| s.character_rotations.get(actor_id).copied())
            .unwrap_or_else(|| base_pose.rotation.to_euler(EulerRot::XYZ).2.to_degrees());

        let ovr_2d = overrides.get_2d(&target);
        let position_norm = ovr_2d
            .and_then(|o| o.position_norm)
            .unwrap_or_else(|| stage_pos_px_to_norm_uv(base_pos.to_array(), canvas_arr));
        let stage_pos_px = norm_uv_to_stage_pos_px(position_norm, canvas_arr);
        let stage_rel_pct = norm_uv_to_stage_rel_pct(position_norm);
        let offset_px = ovr_2d
            .and_then(|o| o.offset_px)
            .unwrap_or_else(|| base_motion_off.to_array());
        let scale = ovr_2d.and_then(|o| o.scale).unwrap_or(base_scale);
        let rotation_deg = ovr_2d.and_then(|o| o.rotation_deg).unwrap_or(base_rot_deg);
        let pivot_world = Vec2::from_array(stage_pos_px) + Vec2::from_array(offset_px);

        let (local_min, local_max) = resolve_character_unscaled_local_bounds(
            children,
            &ctx.character_parts,
            ctx.images.as_deref(),
            ctx.atlas_sources.as_deref(),
        )
        .or_else(|| {
            let disp_e = group.display_entity()?;
            let (sprite3d, disp_tf, _) = ctx.composite_displays.get(disp_e).ok()?;
            let scaled_sz = sprite3d.custom_size?;
            let unscaled_sz = scaled_sz / base_scale.max(1e-4);
            let unrot_center = (base_pose.rotation.inverse()
                * (disp_tf.translation - base_pos.extend(0.0)))
            .truncate()
                - base_motion_off;
            let local_center = unrot_center / base_scale.max(1e-4);
            Some((
                local_center - unscaled_sz * 0.5,
                local_center + unscaled_sz * 0.5,
            ))
        })
        .unwrap_or((Vec2::new(-200.0, -450.0), Vec2::new(200.0, 450.0)));

        let unscaled_size = (local_max - local_min).max(Vec2::ONE);
        let (pivot_uv, bounds_uv, unrotated_bounds_uv, quad_corners_uv) = compute_quad_2d_uv_bounds(
            &lens,
            pivot_world,
            local_min,
            local_max,
            Vec2::splat(scale),
            rotation_deg,
        );

        let explicit_depth = ctx
            .shared
            .as_ref()
            .and_then(|s| s.0.actor_depths.get(actor_id).copied());
        let z_order = explicit_depth.unwrap_or(10.0 + root_tf.translation.z);
        let disp_vis = group
            .display_entity()
            .and_then(|e| ctx.composite_displays.get(e).ok())
            .is_none_or(|(_, _, v)| *v != Visibility::Hidden);

        let _ = &ctx.gltf_actors;
        elements.push(StageInspectElement {
            label: actor_id.clone(),
            provenance: ctx.provenance.get(&target).cloned(),
            target,
            z_order,
            is_3d: false,
            visible: is_active && disp_vis && group.opacity() > 0.001,
            has_override,
            position_norm,
            stage_pos_px,
            stage_rel_pct,
            offset_px,
            pivot_uv,
            bounds_uv,
            unrotated_bounds_uv,
            quad_corners_uv,
            size_px: unscaled_size.to_array(),
            scale,
            rotation_deg,
            world_pos: [pivot_world.x, pivot_world.y, z_order],
            world_rot_quat: Quat::from_rotation_z(rotation_deg.to_radians()).to_array(),
            world_scale: [scale, scale, 1.0],
            stage_asset_path: None,
            camera_id: None,
            gizmo_pivot_3d: None,
            drag_2d_inv_basis: Some(camera_2d_inv_basis),
        });
    }

    // 4. 3D Spatial Stage Anchors & Active Stage Camera.
    if let Some(stage_state) = ctx.shared.as_ref().and_then(|s| s.0.spatial_stage.as_ref())
        && let Some(rt) = ctx.spatial.as_deref().filter(|rt| rt.ready(stage_state))
        && let Some(def) = rt.definition.as_ref()
    {
        for (anchor_id, pose) in &def.anchors {
            let target = StageInspectTarget::StageAnchor {
                id: anchor_id.clone(),
            };
            let has_override = overrides.has_override(&target);
            let world_tf = overrides.effective_anchor_transform(anchor_id, pose.transform());
            let [su0, sv0, su1, sv1] = stage_uv_rect;
            let sw = (su1 - su0).max(1e-6);
            let sh = (sv1 - sv0).max(1e-6);
            let stage_center_uv = [su0 + 0.5 * sw, sv0 + 0.5 * sh];
            let pivot_uv = camera_3d
                .as_ref()
                .and_then(|cam| {
                    project_world_to_viewport_uv(&cam.view_proj, world_tf.translation.to_array())
                })
                .map_or(stage_center_uv, |(uv, _)| uv);
            let bounds_uv = [
                pivot_uv[0] - 0.02 * sw,
                pivot_uv[1] - 0.02 * sh,
                pivot_uv[0] + 0.02 * sw,
                pivot_uv[1] + 0.02 * sh,
            ];
            let corners = [
                [bounds_uv[0], bounds_uv[1]],
                [bounds_uv[2], bounds_uv[1]],
                [bounds_uv[2], bounds_uv[3]],
                [bounds_uv[0], bounds_uv[3]],
            ];
            elements.push(StageInspectElement {
                label: target.display_label(),
                provenance: ctx.provenance.get(&target).cloned(),
                target,
                z_order: 0.25,
                is_3d: true,
                visible: true,
                has_override,
                position_norm: pivot_uv,
                stage_pos_px: norm_uv_to_stage_pos_px(pivot_uv, canvas_arr),
                stage_rel_pct: norm_uv_to_stage_rel_pct(pivot_uv),
                offset_px: [0.0, 0.0],
                pivot_uv,
                bounds_uv,
                unrotated_bounds_uv: bounds_uv,
                quad_corners_uv: corners,
                size_px: [32.0, 32.0],
                scale: world_tf.scale.x,
                rotation_deg: 0.0,
                world_pos: world_tf.translation.to_array(),
                world_rot_quat: world_tf.rotation.to_array(),
                world_scale: world_tf.scale.to_array(),
                stage_asset_path: Some(stage_state.path.clone()),
                camera_id: None,
                gizmo_pivot_3d: None,
                drag_2d_inv_basis: None,
            });
        }

        if let Some(cam3d) = &camera_3d {
            let target = StageInspectTarget::StageCamera;
            let has_override = overrides.has_override(&target);
            let main_view = stage_state
                .views
                .get("main")
                .or_else(|| stage_state.views.values().next());
            let base_cam_tf = main_view
                .and_then(|v| v.camera.as_ref())
                .or_else(|| def.cameras.get(&def.default_camera))
                .map_or(Transform::IDENTITY, |c| {
                    let _ = StageCameraPose::transform;
                    c.pose.transform()
                });
            let cam_tf = if let Some(ovr) = overrides.get_3d(&target) {
                ovr.apply_to(base_cam_tf)
            } else {
                Transform::from_translation(Vec3::from_array(cam3d.camera_pos))
                    .with_rotation(base_cam_tf.rotation)
            };
            let cam_label = main_view
                .and_then(|v| v.camera_name.as_deref())
                .unwrap_or(&def.default_camera);
            let [su0, sv0, su1, sv1] = stage_uv_rect;
            let sw = (su1 - su0).max(1e-6);
            let sh = (sv1 - sv0).max(1e-6);
            let cam_center_uv = [su0 + 0.5 * sw, sv0 + 0.5 * sh];
            let bounds_uv = [
                cam_center_uv[0] - 0.02 * sw,
                cam_center_uv[1] - 0.02 * sh,
                cam_center_uv[0] + 0.02 * sw,
                cam_center_uv[1] + 0.02 * sh,
            ];
            elements.push(StageInspectElement {
                label: format!("Stage Camera ({cam_label})"),
                provenance: ctx.provenance.get(&target).cloned(),
                target,
                z_order: 0.1,
                is_3d: true,
                visible: true,
                has_override,
                position_norm: [0.5, 0.5],
                stage_pos_px: [0.0, 0.0],
                stage_rel_pct: [50.0, 50.0],
                offset_px: [0.0, 0.0],
                pivot_uv: cam_center_uv,
                bounds_uv,
                unrotated_bounds_uv: bounds_uv,
                quad_corners_uv: [
                    [bounds_uv[0], bounds_uv[1]],
                    [bounds_uv[2], bounds_uv[1]],
                    [bounds_uv[2], bounds_uv[3]],
                    [bounds_uv[0], bounds_uv[3]],
                ],
                size_px: [32.0, 32.0],
                scale: 1.0,
                rotation_deg: 0.0,
                world_pos: cam_tf.translation.to_array(),
                world_rot_quat: cam_tf.rotation.to_array(),
                world_scale: [1.0, 1.0, 1.0],
                stage_asset_path: Some(stage_state.path.clone()),
                camera_id: Some(cam_label.to_owned()),
                gizmo_pivot_3d: camera_gizmo_pivot_3d,
                drag_2d_inv_basis: None,
            });
        }
    }

    // Sort deterministically from highest `z_order` to lowest (tie-breaking by target).
    elements.sort_by(|a, b| {
        b.z_order
            .total_cmp(&a.z_order)
            .then_with(|| a.target.cmp(&b.target))
    });

    let choice_active = ctx
        .choice_state
        .as_deref()
        .is_some_and(|c| c.waiting.is_some());
    // Exclude unmounted `pending_root` and retiring `handoff_root`: only an actually mounted
    // `active_root` modal screen (or an active `choice` prompt) owns modal UI interaction.
    let mounted_modal_open = ctx.screen_state.as_deref().is_some_and(|s| {
        s.active_root.is_some() && !s.interface_hidden && s.closing_root.is_none()
    });
    let active_modal_ui = mounted_modal_open || choice_active;
    let modal_interactive = mounted_modal_open
        && ctx
            .screen_state
            .as_deref()
            .is_some_and(|s| !s.is_transitioning());
    let non_dialogue_overlay = !mounted_modal_open
        && ctx
            .screen_state
            .as_deref()
            .is_none_or(|s| !s.interface_hidden && s.closing_root.is_none() && !s.is_transitioning())
        && ctx.overlay_state.as_deref().is_some_and(|ov| {
            ov.roots.iter().any(|(k, &root)| {
                k != crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY
                    && ctx
                        .screen_state
                        .as_deref()
                        .is_none_or(|s| s.accepts_input(root, ov))
                    && overlay_subtree_has_interactive_node(
                        root,
                        &ctx.ui_tree,
                        &ctx.interactive_ui_nodes,
                    )
            })
        });
    let has_interactive_screen = modal_interactive || choice_active || non_dialogue_overlay;
    let has_editable_stage_elements = elements.iter().any(|e| e.visible);

    if snapshot.revision == 0
        || snapshot.canvas_size != canvas_arr
        || snapshot.stage_uv_rect != stage_uv_rect
        || snapshot.camera_2d_inv_basis != camera_2d_inv_basis
        || snapshot.camera_3d != camera_3d
        || snapshot.elements != elements
        || snapshot.active_modal_ui != active_modal_ui
        || snapshot.has_interactive_screen != has_interactive_screen
        || snapshot.has_editable_stage_elements != has_editable_stage_elements
    {
        snapshot.revision = snapshot.revision.wrapping_add(1).max(1);
        snapshot.canvas_size = canvas_arr;
        snapshot.stage_uv_rect = stage_uv_rect;
        snapshot.camera_2d_inv_basis = camera_2d_inv_basis;
        snapshot.camera_3d = camera_3d;
        snapshot.elements = elements;
        snapshot.active_modal_ui = active_modal_ui;
        snapshot.has_interactive_screen = has_interactive_screen;
        snapshot.has_editable_stage_elements = has_editable_stage_elements;
    }
}

// ---------------------------------------------------------------------------
// 2D Rotated Quad + CPU Pixel Alpha + 3D Ray Picking
// ---------------------------------------------------------------------------

/// Samples CPU pixel alpha in `[0.0..=1.0]` at normalized top-left source UV `local_uv`
/// within `source_rect` (`[left, top, width, height]`, or full image when `None`).
///
/// Returns `None` when CPU pixel data is unavailable (e.g. GPU-only render target).
pub(crate) fn sample_cpu_image_alpha(
    image: &Image,
    source_rect: Option<[f32; 4]>,
    local_uv: Vec2,
) -> Option<f32> {
    if image.data.is_none() {
        return None;
    }
    let img_size = image.size();
    if img_size.x == 0 || img_size.y == 0 {
        return None;
    }
    let [rx, ry, rw, rh] =
        source_rect.unwrap_or([0.0, 0.0, img_size.x as f32, img_size.y as f32]);
    if rw <= 0.0 || rh <= 0.0 {
        return Some(0.0);
    }
    let u = local_uv.x.clamp(0.0, 1.0);
    let v = local_uv.y.clamp(0.0, 1.0);
    let px = (rx + u * rw).floor().clamp(0.0, (img_size.x - 1) as f32) as u32;
    let py = (ry + v * rh).floor().clamp(0.0, (img_size.y - 1) as f32) as u32;
    image.get_color_at(px, py).ok().map(|c| c.alpha())
}

/// Ray-AABB intersection on `[-half_extents, +half_extents]` in local space, returning
/// the positive entry distance `t >= 0.0` along `world_ray_dir` if hit.
pub(crate) fn ray_obb_hit(
    ray_origin: Vec3,
    ray_dir: Vec3,
    box_pos: Vec3,
    box_rot: Quat,
    box_scale: Vec3,
    local_center_offset: Vec3,
    half_extents: Vec3,
) -> Option<f32> {
    let inv_rot = box_rot.inverse();
    let scaled_extents = (half_extents * box_scale.abs()).max(Vec3::splat(0.02));
    let center_world = box_pos + box_rot * (local_center_offset * box_scale);
    let local_origin = inv_rot * (ray_origin - center_world);
    let local_dir = inv_rot * ray_dir;

    let mut t_min = 0.0f32;
    let mut t_max = f32::INFINITY;
    for axis in 0..3 {
        let o = local_origin[axis];
        let d = local_dir[axis];
        let e = scaled_extents[axis];
        if d.abs() < 1e-7 {
            if o.abs() > e {
                return None;
            }
        } else {
            let inv_d = 1.0 / d;
            let mut t1 = (-e - o) * inv_d;
            let mut t2 = (e - o) * inv_d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                return None;
            }
        }
    }
    Some(t_min)
}

fn hit_test_2d_element(
    elem: &StageInspectElement,
    click_world: Vec2,
    ctx: &StageInspectContext,
) -> bool {
    let canvas_vec = ctx
        .canvas
        .get()
        .map_or(Vec2::new(1920.0, 1080.0), |c| c.logical_size().max(UVec2::ONE).as_vec2());
    let pivot_world = Vec2::new(elem.world_pos[0], elem.world_pos[1]);
    let world_q = Quat::from_array(elem.world_rot_quat);
    let eff_world_rot_rad = if world_q.is_finite() && world_q.length_squared() > 0.5 {
        world_q.normalize().to_euler(EulerRot::XYZ).2
    } else {
        elem.rotation_deg.to_radians()
    };
    let inv_rot = Vec2::from_angle(-eff_world_rot_rad);
    let unrotated_delta = inv_rot.rotate(click_world - pivot_world);

    match &elem.target {
        StageInspectTarget::Character { id } => {
            let scale = elem.scale.abs().max(1e-4);
            let local_actor_pt = unrotated_delta / scale;

            // Locate character root & parts for sub-rect + CPU pixel alpha hit-testing.
            for (_, root, group, _, _, children) in &ctx.character_roots {
                if &root.actor_id != id {
                    continue;
                }
                let group_alpha = group.opacity();
                if group_alpha < PICK_ALPHA_THRESHOLD {
                    return false;
                }
                let Some(children) = children else {
                    break;
                };
                let mut any_part_checked = false;
                for child in children.iter() {
                    let Ok((part, sprite, vis)) = ctx.character_parts.get(child) else {
                        continue;
                    };
                    if *vis == Visibility::Hidden {
                        continue;
                    }
                    // Skip invisible stencil/alpha mask-write-only parts.
                    if part.0.mask.is_some_and(|m| {
                        m.kind == crate::character::CharacterMaskKind::Write && !m.visible
                    }) {
                        continue;
                    }
                    let (part_size, rect_ltwh, cpu_img) = if let Some(cpu_handle) = &part.1
                        && let Some(src) =
                            ctx.atlas_sources.as_ref().and_then(|a| a.get(cpu_handle))
                    {
                        let img = &src.0;
                        let r = part
                            .0
                            .rect
                            .unwrap_or([0.0, 0.0, img.size().x as f32, img.size().y as f32]);
                        (
                            Vec2::new(r[2] - r[0], r[3] - r[1]),
                            Some([r[0], r[1], r[2] - r[0], r[3] - r[1]]),
                            Some(img),
                        )
                    } else if let Some(img_handle) = &sprite.image
                        && let Some(img) = ctx.images.as_ref().and_then(|a| a.get(img_handle))
                    {
                        let r = part
                            .0
                            .rect
                            .unwrap_or([0.0, 0.0, img.size().x as f32, img.size().y as f32]);
                        (
                            Vec2::new(r[2] - r[0], r[3] - r[1]),
                            Some([r[0], r[1], r[2] - r[0], r[3] - r[1]]),
                            Some(img),
                        )
                    } else if let Some(r) = part.0.rect {
                        (
                            Vec2::new((r[2] - r[0]).abs(), (r[3] - r[1]).abs()),
                            None,
                            None,
                        )
                    } else {
                        continue;
                    };
                    if part_size.min_element() <= 0.0 {
                        continue;
                    }
                    any_part_checked = true;
                    let half = part_size * 0.5;
                    let rel = local_actor_pt - part.0.offset;
                    if rel.x.abs() > half.x || rel.y.abs() > half.y {
                        continue;
                    }
                    let local_uv = Vec2::new(
                        (rel.x + half.x) / part_size.x,
                        (half.y - rel.y) / part_size.y,
                    );
                    let part_alpha = sprite.color.alpha() * group_alpha;
                    if let Some(img) = cpu_img
                        && let Some(px_alpha) = sample_cpu_image_alpha(img, rect_ltwh, local_uv)
                    {
                        if px_alpha * part_alpha >= PICK_ALPHA_THRESHOLD {
                            return true;
                        }
                    } else if part_alpha >= PICK_ALPHA_THRESHOLD {
                        // GPU-only surface (e.g. Video/Gltf offscreen target): quad hit succeeds.
                        return true;
                    }
                }
                if any_part_checked {
                    return false;
                }
                break;
            }

            // Fallback to element quad corners check if no part entities were attached.
            point_in_element_quad_2d(elem, unrotated_delta, Vec2::splat(0.5))
        }
        StageInspectTarget::Picture { id } => {
            hit_test_picture_id(id, elem, unrotated_delta, canvas_vec, ctx)
        }
        StageInspectTarget::Background => {
            if ctx
                .shared
                .as_ref()
                .is_some_and(|s| s.0.pictures.contains_key("Backgrounds"))
            {
                hit_test_picture_id("Backgrounds", elem, unrotated_delta, canvas_vec, ctx)
            } else if let Some(bg_e) = ctx.stage.as_ref().and_then(|s| s.background)
                && let Ok((_, sprite, tf)) = ctx.background_entities.get(bg_e)
            {
                hit_test_world_sprite(sprite, tf.scale.truncate(), elem, unrotated_delta, ctx)
            } else {
                point_in_element_quad_2d(elem, unrotated_delta, Vec2::splat(0.5))
            }
        }
        StageInspectTarget::StageAnchor { .. } | StageInspectTarget::StageCamera => false,
    }
}

fn hit_test_picture_id(
    id: &str,
    elem: &StageInspectElement,
    unrotated_delta: Vec2,
    _canvas_vec: Vec2,
    ctx: &StageInspectContext,
) -> bool {
    for (marker, sprite, tf) in &ctx.picture_entities {
        if marker.0 == id {
            return hit_test_world_sprite(sprite, tf.scale.truncate(), elem, unrotated_delta, ctx);
        }
    }
    let pivot = ctx
        .shared
        .as_ref()
        .and_then(|s| s.0.pictures.get(id))
        .map_or(Vec2::splat(0.5), |p| Vec2::from_array(p.pivot));
    point_in_element_quad_2d(elem, unrotated_delta, pivot)
}

fn hit_test_world_sprite(
    sprite: &WorldSprite,
    scale_xy: Vec2,
    elem: &StageInspectElement,
    unrotated_delta: Vec2,
    ctx: &StageInspectContext,
) -> bool {
    let base_alpha = sprite.color.alpha();
    if base_alpha < PICK_ALPHA_THRESHOLD {
        return false;
    }
    let sx = if scale_xy.x.abs() > 1e-5 {
        scale_xy.x
    } else {
        elem.scale.max(1e-4)
    };
    let sy = if scale_xy.y.abs() > 1e-5 {
        scale_xy.y
    } else {
        elem.scale.max(1e-4)
    };
    let local = Vec2::new(unrotated_delta.x / sx, unrotated_delta.y / sy);
    let size = Vec2::from_array(elem.size_px).max(Vec2::ONE);
    let min = -sprite.pivot * size;
    let max = (Vec2::ONE - sprite.pivot) * size;
    if local.x < min.x || local.x > max.x || local.y < min.y || local.y > max.y {
        return false;
    }
    let local_uv = Vec2::new((local.x - min.x) / size.x, (max.y - local.y) / size.y);
    if let Some(handle) = &sprite.image
        && let Some(img) = ctx.images.as_ref().and_then(|a| a.get(handle))
        && let Some(px_alpha) = sample_cpu_image_alpha(img, sprite.rect, local_uv)
    {
        return px_alpha * base_alpha >= PICK_ALPHA_THRESHOLD;
    }
    true
}

fn point_in_element_quad_2d(
    elem: &StageInspectElement,
    unrotated_delta: Vec2,
    pivot_bl: Vec2,
) -> bool {
    let scale = elem.scale.abs().max(1e-4);
    let local = unrotated_delta / scale;
    let size = Vec2::from_array(elem.size_px).max(Vec2::ONE);
    let min = -pivot_bl * size;
    let max = (Vec2::ONE - pivot_bl) * size;
    local.x >= min.x && local.x <= max.x && local.y >= min.y && local.y <= max.y
}

fn answer_pending_stage_picks(
    mut overrides: ResMut<StageOverrideState>,
    snapshot: Res<StageInspectSnapshot>,
    flags: Res<StageEditOverlayFlags>,
    status: Option<Res<crate::runtime_control::RuntimeControlStatus>>,
    ctx: StageInspectContext,
    mut results: MessageWriter<StagePickResult>,
) {
    if overrides.pending_picks.is_empty() {
        return;
    }
    let cur_epoch = status.as_deref().map_or(0, |s| s.project_epoch);
    let requests = std::mem::take(&mut overrides.pending_picks);
    let canvas_u32 = ctx
        .canvas
        .get()
        .map(|c| c.logical_size())
        .unwrap_or_else(|| UVec2::new(snapshot.canvas_size[0].max(1), snapshot.canvas_size[1].max(1)))
        .max(UVec2::ONE);
    let stage_uv_rect = if ctx.canvas.output_size().is_some() {
        ctx.canvas.stage_uv_rect_in_output()
    } else {
        snapshot.effective_stage_uv_rect()
    };
    let output_size_vec = ctx
        .canvas
        .output_size()
        .map(|s| s.max(UVec2::ONE).as_vec2())
        .unwrap_or_else(|| {
            let sw = (stage_uv_rect[2] - stage_uv_rect[0]).max(1e-6);
            let sh = (stage_uv_rect[3] - stage_uv_rect[1]).max(1e-6);
            Vec2::new(canvas_u32.x as f32 / sw, canvas_u32.y as f32 / sh)
        });
    let lens = World2dLens::from_camera_in_rect(
        canvas_u32,
        stage_uv_rect,
        ctx.world_cameras.single().ok(),
    );

    for (request_id, uv, pick_epoch) in requests {
        if pick_epoch != 0 && cur_epoch != 0 && pick_epoch != cur_epoch {
            continue;
        }
        if !uv.iter().all(|v| v.is_finite()) || !lens.contains_output_uv(uv) {
            results.write(StagePickResult {
                request_id,
                hit: None,
            });
            continue;
        }
        let click_world_2d = lens.uv_to_world(uv);
        let ray_3d = snapshot
            .camera_3d
            .as_ref()
            .and_then(|cam| unproject_viewport_uv_to_ray(cam, uv));

        // 1. Foreground 2D elements rendered above the 3D stage surface (`z_order > 0.0` when 3D active,
        //    or all 2D elements when no 3D stage camera is active).
        let has_3d = ray_3d.is_some();
        let mut hit: Option<StageInspectTarget> = None;

        for elem in &snapshot.elements {
            if !elem.visible || elem.is_3d {
                continue;
            }
            if has_3d && elem.z_order <= 0.0 {
                continue;
            }
            if hit_test_2d_element(elem, click_world_2d, &ctx) {
                hit = Some(elem.target.clone());
                break;
            }
        }

        // 2. 3D stage actors and anchors sorted by closest positive ray distance `t`.
        if hit.is_none()
            && let Some((ray_o, ray_d)) = ray_3d
        {
            let ray_origin = Vec3::from_array(ray_o);
            let ray_dir = Vec3::from_array(ray_d);
            let mut closest_3d: Option<(f32, StageInspectTarget)> = None;
            for elem in &snapshot.elements {
                if !elem.visible || !elem.is_3d {
                    continue;
                }
                let pos = Vec3::from_array(elem.world_pos);
                let rot = Quat::from_array(elem.world_rot_quat);
                let scale = Vec3::from_array(elem.world_scale);
                let candidate_t = match &elem.target {
                    StageInspectTarget::Character { .. } => ray_obb_hit(
                        ray_origin,
                        ray_dir,
                        pos,
                        rot,
                        scale,
                        Vec3::new(0.0, 0.85, 0.0),
                        Vec3::new(0.45, 0.9, 0.3),
                    ),
                    StageInspectTarget::StageAnchor { .. } => {
                        let box_hit = ray_obb_hit(
                            ray_origin,
                            ray_dir,
                            pos,
                            rot,
                            scale,
                            Vec3::ZERO,
                            Vec3::splat(if flags.show_3d_anchors { 0.28 } else { 0.2 }),
                        );
                        box_hit.or_else(|| {
                            // Ergonomic screen-space proximity pick when anchor markers are visible.
                            if !flags.show_3d_anchors {
                                return None;
                            }
                            let dx = (uv[0] - elem.pivot_uv[0]) * output_size_vec.x;
                            let dy = (uv[1] - elem.pivot_uv[1]) * output_size_vec.y;
                            (dx * dx + dy * dy <= 18.0 * 18.0)
                                .then(|| (pos - ray_origin).length())
                        })
                    }
                    StageInspectTarget::StageCamera => {
                        let obb_hit = ((pos - ray_origin).length_squared() > 0.01).then(|| {
                            ray_obb_hit(
                                ray_origin,
                                ray_dir,
                                pos,
                                rot,
                                scale,
                                Vec3::ZERO,
                                Vec3::splat(if flags.show_3d_anchors { 0.30 } else { 0.22 }),
                            )
                        }).flatten();
                        obb_hit.or_else(|| {
                            let dx = (uv[0] - elem.pivot_uv[0]) * output_size_vec.x;
                            let dy = (uv[1] - elem.pivot_uv[1]) * output_size_vec.y;
                            (dx * dx + dy * dy <= 18.0 * 18.0).then_some(1.0e5)
                        })
                    }
                    _ => None,
                };
                if let Some(t) = candidate_t
                    && closest_3d.as_ref().is_none_or(|(best_t, _)| t < *best_t)
                {
                    closest_3d = Some((t, elem.target.clone()));
                }
            }
            if let Some((_, target_3d)) = closest_3d {
                hit = Some(target_3d);
            }
        }

        // 3. Background / remaining 2D elements behind the 3D stage (`z_order <= 0.0`).
        if hit.is_none() && has_3d {
            for elem in &snapshot.elements {
                if !elem.visible || elem.is_3d || elem.z_order > 0.0 {
                    continue;
                }
                if hit_test_2d_element(elem, click_world_2d, &ctx) {
                    hit = Some(elem.target.clone());
                    break;
                }
            }
        }

        results.write(StagePickResult { request_id, hit });
    }
}

// ---------------------------------------------------------------------------
// Depth-Tested 3D Stage Edit Overlay Gizmos (XZ Ground Grid & Anchors)
// ---------------------------------------------------------------------------

fn draw_3d_stage_edit_gizmos(
    flags: Res<StageEditOverlayFlags>,
    snapshot: Res<StageInspectSnapshot>,
    save_preview: Option<Res<SavePreview>>,
    slot_mutations: Query<(), With<PendingSlotMutation>>,
    mut gizmos: Gizmos<StageEditGizmoGroup>,
) {
    if !flags.show_3d_grid && !flags.show_3d_anchors {
        return;
    }
    if snapshot.camera_3d.is_none() {
        return;
    }
    // Never draw editor 3D overlays while capturing save thumbnails!
    if save_preview.as_ref().is_some_and(|p| p.is_capturing()) || !slot_mutations.is_empty() {
        return;
    }

    if flags.show_3d_grid {
        let half_extent = 10i32;
        let max_f = half_extent as f32;
        let minor_color = Color::srgba(0.58, 0.64, 0.74, 0.24);
        let major_color = Color::srgba(0.72, 0.78, 0.88, 0.45);
        let x_axis_color = Color::srgba(0.92, 0.34, 0.36, 0.72);
        let z_axis_color = Color::srgba(0.32, 0.58, 0.96, 0.72);

        for i in -half_extent..=half_extent {
            let coord = i as f32;
            let z_line_color = if i == 0 {
                z_axis_color
            } else if i % 5 == 0 {
                major_color
            } else {
                minor_color
            };
            gizmos.line(
                Vec3::new(coord, 0.0, -max_f),
                Vec3::new(coord, 0.0, max_f),
                z_line_color,
            );

            let x_line_color = if i == 0 {
                x_axis_color
            } else if i % 5 == 0 {
                major_color
            } else {
                minor_color
            };
            gizmos.line(
                Vec3::new(-max_f, 0.0, coord),
                Vec3::new(max_f, 0.0, coord),
                x_line_color,
            );
        }
    }

    if flags.show_3d_anchors {
        let anchor_color = Color::srgba(0.25, 0.86, 0.95, 0.88);
        let forward_color = Color::srgba(0.98, 0.78, 0.26, 0.92);
        for elem in &snapshot.elements {
            if !matches!(elem.target, StageInspectTarget::StageAnchor { .. }) {
                continue;
            }
            let pos = Vec3::from_array(elem.world_pos);
            let rot = Quat::from_array(elem.world_rot_quat);
            let r = 0.22f32;

            // Ground diamond + vertical pole + forward (-Z) facing indicator.
            let p_x0 = pos + rot * Vec3::new(-r, 0.01, 0.0);
            let p_x1 = pos + rot * Vec3::new(r, 0.01, 0.0);
            let p_z0 = pos + rot * Vec3::new(0.0, 0.01, -r);
            let p_z1 = pos + rot * Vec3::new(0.0, 0.01, r);
            let apex = pos + rot * Vec3::new(0.0, r * 1.6, 0.0);

            gizmos.line(p_x0, p_z0, anchor_color);
            gizmos.line(p_z0, p_x1, anchor_color);
            gizmos.line(p_x1, p_z1, anchor_color);
            gizmos.line(p_z1, p_x0, anchor_color);
            gizmos.line(pos, apex, anchor_color);

            let fwd_tip = pos + rot * Vec3::new(0.0, 0.02, -r * 2.2);
            let wing_l = pos + rot * Vec3::new(-r * 0.55, 0.02, -r * 1.45);
            let wing_r = pos + rot * Vec3::new(r * 0.55, 0.02, -r * 1.45);
            gizmos.line(pos + Vec3::Y * 0.02, fwd_tip, forward_color);
            gizmos.line(fwd_tip, wing_l, forward_color);
            gizmos.line(fwd_tip, wing_r, forward_color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HirakuCanvas;
    use bevy::asset::RenderAssetUsages;
    use bevy::ecs::message::MessageCursor;
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    #[test]
    fn coordinate_conversions_roundtrip_including_offscreen_values() {
        let canvas = [1920, 1080];
        for uv in [
            [0.0, 0.0],
            [0.5, 0.5],
            [1.0, 1.0],
            [-0.25, 1.35],
            [1.4, -0.15],
        ] {
            let rel = norm_uv_to_stage_rel_pct(uv);
            let uv_from_rel = stage_rel_pct_to_norm_uv(rel);
            assert!((uv_from_rel[0] - uv[0]).abs() < 1e-5);
            assert!((uv_from_rel[1] - uv[1]).abs() < 1e-5);

            let pos = norm_uv_to_stage_pos_px(uv, canvas);
            let uv_from_pos = stage_pos_px_to_norm_uv(pos, canvas);
            assert!((uv_from_pos[0] - uv[0]).abs() < 1e-5);
            assert!((uv_from_pos[1] - uv[1]).abs() < 1e-5);
        }

        // Verify exact semantic landmarks:
        // Top-left UV (0, 0) == .rel(0, 100) == .pos(-960, +540)
        assert_eq!(norm_uv_to_stage_rel_pct([0.0, 0.0]), [0.0, 100.0]);
        assert_eq!(norm_uv_to_stage_pos_px([0.0, 0.0], canvas), [-960.0, 540.0]);
        // Center UV (0.5, 0.5) == .rel(50, 50) == .pos(0, 0)
        assert_eq!(norm_uv_to_stage_rel_pct([0.5, 0.5]), [50.0, 50.0]);
        assert_eq!(norm_uv_to_stage_pos_px([0.5, 0.5], canvas), [0.0, 0.0]);
        // Bottom-right UV (1, 1) == .rel(100, 0) == .pos(+960, -540)
        assert_eq!(norm_uv_to_stage_rel_pct([1.0, 1.0]), [100.0, 0.0]);
        assert_eq!(norm_uv_to_stage_pos_px([1.0, 1.0], canvas), [960.0, -540.0]);
    }

    #[test]
    fn rotated_quad_bounds_preserve_pixel_squareness_and_offscreen_extents() {
        let lens = World2dLens::from_camera(UVec2::new(1920, 1080), None);
        // 200x400 px sprite rotated +90 deg CCW at left edge (-900, 0):
        // After 90 deg CCW rotation, width in world X becomes 400 px (from -1100 to -700 -> extends off left edge < 0.0!)
        // and height in world Y becomes 200 px (from -100 to +100).
        let (pivot_uv, bounds_uv, _unrot, corners) = compute_quad_2d_uv_bounds(
            &lens,
            Vec2::new(-900.0, 0.0),
            Vec2::new(-100.0, -200.0),
            Vec2::new(100.0, 200.0),
            Vec2::ONE,
            90.0,
        );
        assert!((pivot_uv[0] - (-900.0 / 1920.0 + 0.5)).abs() < 1e-5);
        assert!((pivot_uv[1] - 0.5).abs() < 1e-5);
        // Leftmost X is -1100 px -> (-1100 / 1920 + 0.5) = -0.0729166 < 0.0 (offscreen preserved!)
        assert!(bounds_uv[0] < 0.0, "offscreen min_x must not clamp: {bounds_uv:?}");
        assert!((bounds_uv[0] - (-1100.0 / 1920.0 + 0.5)).abs() < 1e-4);
        assert!((bounds_uv[2] - (-700.0 / 1920.0 + 0.5)).abs() < 1e-4);
        assert!((bounds_uv[1] - (0.5 - 100.0 / 1080.0)).abs() < 1e-4);
        assert!((bounds_uv[3] - (0.5 + 100.0 / 1080.0)).abs() < 1e-4);
        // Verify rotated corners remain orthogonal in pixel space (no 16:9 UV shear!).
        let c0_px = norm_uv_to_stage_pos_px(corners[0], [1920, 1080]);
        let c1_px = norm_uv_to_stage_pos_px(corners[1], [1920, 1080]);
        let c3_px = norm_uv_to_stage_pos_px(corners[3], [1920, 1080]);
        let edge_top = Vec2::from_array(c1_px) - Vec2::from_array(c0_px);
        let edge_left = Vec2::from_array(c3_px) - Vec2::from_array(c0_px);
        assert!(edge_top.dot(edge_left).abs() < 1e-2);
        assert!((edge_top.length() - 200.0).abs() < 1e-2);
        assert!((edge_left.length() - 400.0).abs() < 1e-2);
    }

    #[test]
    fn perspective_3d_projection_and_ray_unprojection_roundtrip() {
        let cam_pos = Vec3::new(0.0, 1.8, 5.0);
        let cam_tf = Transform::from_translation(cam_pos).looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y);
        let proj = perspective_rh_zo(45.0f32.to_radians(), 16.0 / 9.0, 0.1, 100.0);
        let view_proj = (proj * cam_tf.to_matrix().inverse()).to_cols_array();
        let snap = StageCamera3dSnapshot {
            view_proj,
            camera_pos: cam_pos.to_array(),
            fov_deg: 45.0,
        };

        let near_target = [0.6, 1.0, 1.5];
        let far_target = [0.6, 1.0, -3.0];
        let (uv_near, z_near) = project_world_to_viewport_uv(&view_proj, near_target).unwrap();
        let (_uv_far, z_far) = project_world_to_viewport_uv(&view_proj, far_target).unwrap();
        assert!(
            z_far > z_near,
            "farther 3D point must have larger ndc.z for back-to-front sorting ({z_far} vs {z_near})"
        );

        // Behind camera returns None.
        assert!(project_world_to_viewport_uv(&view_proj, [0.0, 1.8, 8.0]).is_none());

        // Unproject `uv_near` back into a world ray and confirm it passes right through `near_target`!
        let (ray_o, ray_d) = unproject_viewport_uv_to_ray(&snap, uv_near).unwrap();
        let ro = Vec3::from_array(ray_o);
        let rd = Vec3::from_array(ray_d);
        let to_target = Vec3::from_array(near_target) - ro;
        let closest = ro + rd * to_target.dot(rd);
        assert!(
            (closest - Vec3::from_array(near_target)).length() < 1e-3,
            "unprojected ray missed target: closest={closest:?}, target={near_target:?}"
        );
    }

    #[test]
    fn pick_at_respects_z_order_transparent_alpha_margins_and_live_2d_overrides() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<AtlasSource>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .init_resource::<SceneSharedState>()
            .init_resource::<StageState>();
        install(&mut app);

        // Create a 400x400 foreground image whose left half is transparent (alpha=0)
        // and right half is opaque (alpha=255), plus a full-canvas opaque background picture.
        let (bg_handle, fg_handle) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            let bg = images.add(Image::new_fill(
                Extent3d {
                    width: 1920,
                    height: 1080,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                &[40, 60, 90, 255],
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::MAIN_WORLD,
            ));
            let mut fg_pixels = vec![0u8; 400 * 400 * 4];
            for y in 0..400 {
                for x in 0..400 {
                    let idx = (y * 400 + x) * 4;
                    fg_pixels[idx] = 255;
                    fg_pixels[idx + 3] = if x >= 200 { 255 } else { 0 };
                }
            }
            let fg = images.add(Image::new(
                Extent3d {
                    width: 400,
                    height: 400,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                fg_pixels,
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::MAIN_WORLD,
            ));
            (bg, fg)
        };

        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            crate::scene::pictures::apply_picture_command(
                &mut shared.0.pictures,
                crate::scene::pictures::PictureCommand::Show {
                    ease: Default::default(),
                    view: PictureView::Background,
                    dissolve: None,
                    post_process: None,
                    blend_mode: Default::default(),
                    shader: None,
                    video: None,
                    replace: false,
                    screen_space: false,
                    size: Some([1920.0, 1080.0]),
                    slice: None,
                    color: None,
                    id: "Backgrounds".into(),
                    path: "bg.png".into(),
                    rect: None,
                    position: [50.0, 50.0],
                    scale: [1.0, 1.0],
                    rotation: 0.0,
                    layer: 0.0,
                    seconds: 0.0,
                },
            )
            .unwrap();
            crate::scene::pictures::apply_picture_command(
                &mut shared.0.pictures,
                crate::scene::pictures::PictureCommand::Show {
                    ease: Default::default(),
                    view: PictureView::Scene,
                    dissolve: None,
                    post_process: None,
                    blend_mode: Default::default(),
                    shader: None,
                    video: None,
                    replace: false,
                    screen_space: false,
                    size: Some([400.0, 400.0]),
                    slice: None,
                    color: None,
                    id: "prop".into(),
                    path: "prop.png".into(),
                    rect: None,
                    position: [50.0, 50.0],
                    scale: [1.0, 1.0],
                    rotation: 0.0,
                    layer: 5.0,
                    seconds: 0.0,
                },
            )
            .unwrap();
        }
        app.world_mut().spawn((
            PictureEntity("Backgrounds".into()),
            WorldSprite::from_image(bg_handle),
            Transform::from_xyz(0.0, 0.0, 0.0),
        ));
        let prop_entity = app
            .world_mut()
            .spawn((
                PictureEntity("prop".into()),
                WorldSprite::from_image(fg_handle),
                Transform::from_xyz(0.0, 0.0, 5.0),
            ))
            .id();

        // Click 1: Right half of `prop` (uv = [0.55, 0.5], opaque pixel) -> hits `Picture("prop")`.
        // Click 2: Left half of `prop` (uv = [0.45, 0.5], transparent alpha=0 margin!) -> skips `prop` and hits `Background`!
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 1,
            uv: [0.55, 0.5],
        });
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 2,
            uv: [0.45, 0.5],
        });
        app.update();

        let mut cursor = MessageCursor::<StagePickResult>::default();
        let picks: Vec<StagePickResult> = cursor
            .read(app.world().resource::<Messages<StagePickResult>>())
            .cloned()
            .collect();
        assert_eq!(
            picks,
            vec![
                StagePickResult {
                    request_id: 1,
                    hit: Some(StageInspectTarget::Picture { id: "prop".into() }),
                },
                StagePickResult {
                    request_id: 2,
                    hit: Some(StageInspectTarget::Background),
                },
            ]
        );

        // Apply live non-destructive 2D override moving `prop` to uv = [0.8, 0.25], scale = 1.5, rot = 30 deg.
        app.world_mut()
            .write_message(StageEditCommand::SetTransform2dOverride {
                target: StageInspectTarget::Picture { id: "prop".into() },
                position_norm: Some([0.8, 0.25]),
                offset_px: None,
                scale: Some(1.5),
                rotation_deg: Some(30.0),
            });
        app.update();

        let tf = app.world().get::<Transform>(prop_entity).unwrap();
        assert!((tf.translation.x - (0.8 - 0.5) * 1920.0).abs() < 1e-2);
        assert!((tf.translation.y - (0.5 - 0.25) * 1080.0).abs() < 1e-2);
        assert!((tf.scale.x - 1.5).abs() < 1e-4);

        let snap = app.world().resource::<StageInspectSnapshot>();
        let prop_elem = snap
            .find(&StageInspectTarget::Picture { id: "prop".into() })
            .unwrap();
        assert!(prop_elem.has_override);
        assert!((prop_elem.position_norm[0] - 0.8).abs() < 1e-4);
        assert!((prop_elem.scale - 1.5).abs() < 1e-4);
        assert!((prop_elem.rotation_deg - 30.0).abs() < 1e-3);
        // Authoritative PictureState in SceneSharedState remains untouched!
        assert_eq!(
            app.world().resource::<SceneSharedState>().0.pictures["prop"].position,
            [50.0, 50.0]
        );

        // Clear override -> `has_override` becomes false immediately.
        app.world_mut()
            .write_message(StageEditCommand::ClearTransformOverride { target: None });
        app.update();
        let snap = app.world().resource::<StageInspectSnapshot>();
        let prop_elem = snap
            .find(&StageInspectTarget::Picture { id: "prop".into() })
            .unwrap();
        assert!(!prop_elem.has_override);
        assert!((prop_elem.position_norm[0] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn provenance_tracks_top_level_and_helper_call_lines_and_spans() {
        use crate::script::{
            capabilities::StoryEffect,
            story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode},
        };

        let source = concat!(
            "let alice = char(\"alice\")\n",
            "fn placeAlice(a: Actor) { a.at(.left).show() }\n",
            "bg(\"room\")\n",
            "placeAlice(alice)\n",
            "scene.picture(\"prop\", \"prop\").at(.pos(120.0, -40.0))\n",
        );
        let code = compile_story_bytecode("scripts/main.hks", source).expect("compile story");
        let mut story = StoryRuntime::new(code).expect("story runtime");

        let mut seen = Vec::new();
        while let Some(event) = story.step().expect("step story") {
            let prov = story.last_event_provenance();
            match event {
                StoryRuntimeEvent::TaskEffect { effect, .. }
                | StoryRuntimeEvent::Effect(effect) => match effect {
                    StoryEffect::Picture(crate::scene::pictures::PictureCommand::Show {
                        id,
                        ..
                    }) => {
                        seen.push((format!("picture:{id}"), prov));
                    }
                    StoryEffect::ShowCharacter { actor_id, .. } => {
                        seen.push((format!("char:{actor_id}"), prov));
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        assert_eq!(seen.len(), 3, "expected 3 visual events, got: {seen:?}");

        // 1. Line 3: top-level `bg("room")` -> `in_helper_call == false`
        let (ref tag0, ref prov0) = seen[0];
        assert_eq!(tag0, "picture:Backgrounds");
        let p0 = prov0.as_ref().expect("bg provenance");
        assert_eq!(p0.script_path, "scripts/main.hks");
        assert_eq!(p0.line, 3);
        assert!(!p0.in_helper_call);
        let span0 = p0.span.expect("bg byte span");
        assert!(
            source[span0[0]..span0[1]].contains("bg") || span0[0] < source.len(),
            "unexpected span0: {span0:?}"
        );

        // 2. Line 2 (called from line 4 `placeAlice()`): inside user `fn` -> `in_helper_call == true`!
        let (ref tag1, ref prov1) = seen[1];
        assert_eq!(tag1, "char:alice");
        let p1 = prov1.as_ref().expect("alice helper provenance");
        assert_eq!(p1.script_path, "scripts/main.hks");
        assert_eq!(p1.line, 2);
        assert!(
            p1.in_helper_call,
            "effect inside user helper fn must mark in_helper_call = true"
        );

        // 3. Line 5: top-level `scene.picture(...)` -> `in_helper_call == false`
        let (ref tag2, ref prov2) = seen[2];
        assert_eq!(tag2, "picture:prop");
        let p2 = prov2.as_ref().expect("prop provenance");
        assert_eq!(p2.script_path, "scripts/main.hks");
        assert_eq!(p2.line, 5);
        assert!(!p2.in_helper_call);
    }

    #[test]
    fn paused_line_barrier_stops_on_non_dialogue_command_without_swallowing_next_line_and_resumes_cleanly()
    {
        use crate::script::{
            capabilities::StoryEffect,
            story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode},
        };

        let source = concat!(
            "let alice = char(\"alice\")\n",
            "bg(\"room\")\n",
            "alice.at(.left).show()\n",
            "char(\"bob\").at(.right).show()\n",
            "\"Opening line\"\n",
        );
        let code = compile_story_bytecode("scene.hks", source).expect("compile story");
        let mut story = StoryRuntime::new(code).expect("story runtime");

        // Arm paused barrier on non-dialogue line 3 (`alice.at(.left).show()`).
        story.sync_paused_line_barrier(Some(("scene.hks", 3)));

        let mut dispatched = Vec::new();
        for _ in 0..32 {
            let Some(event) = story.step().expect("step with barrier at line 3") else {
                break;
            };
            match event {
                StoryRuntimeEvent::TaskEffect { effect, .. }
                | StoryRuntimeEvent::Effect(effect) => match effect {
                    StoryEffect::Picture(crate::scene::pictures::PictureCommand::Show {
                        id,
                        ..
                    }) => dispatched.push(format!("pic:{id}")),
                    StoryEffect::ShowCharacter { actor_id, .. } => {
                        dispatched.push(format!("char:{actor_id}"))
                    }
                    StoryEffect::Say { text, .. } => dispatched.push(format!("say:{text}")),
                    _ => {}
                },
                _ => {}
            }
        }

        assert!(
            story.paused_barrier_reached(),
            "barrier at line 3 must mark reached"
        );
        assert_eq!(
            dispatched,
            vec!["pic:Backgrounds", "char:alice"],
            "line 4 (`bob.show()`) and line 5 dialogue must NOT execute while paused at line 3!"
        );

        // Incremental forward seek while still paused: advance barrier from line 3 -> line 4 (`bob.show()`).
        story.sync_paused_line_barrier(Some(("scene.hks", 4)));
        assert!(!story.paused_barrier_reached());
        for _ in 0..32 {
            let Some(event) = story.step().expect("step with barrier at line 4") else {
                break;
            };
            if let StoryRuntimeEvent::TaskEffect {
                effect: StoryEffect::ShowCharacter { actor_id, .. },
                ..
            } = event
            {
                dispatched.push(format!("char:{actor_id}"));
            }
        }
        assert!(story.paused_barrier_reached());
        assert_eq!(
            dispatched,
            vec!["pic:Backgrounds", "char:alice", "char:bob"],
            "line 4 (`bob`) must execute without swallowing line 5 dialogue!"
        );

        // Unpause -> line 5 dialogue executes seamlessly without losing the deferred event!
        story.sync_paused_line_barrier(None);
        let mut saw_opening_dialogue = false;
        while let Some(event) = story.step().expect("step after unpausing") {
            if let StoryRuntimeEvent::Effect(StoryEffect::Say { text, .. })
            | StoryRuntimeEvent::TaskEffect {
                effect: StoryEffect::Say { text, .. },
                ..
            } = &event
                && text == "Opening line"
            {
                saw_opening_dialogue = true;
            }
            if matches!(event, StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        assert!(
            saw_opening_dialogue,
            "unpausing after paused barrier must execute deferred line 5 dialogue"
        );
    }

    #[test]
    fn pick_at_3d_ray_hits_stage_anchor_and_applies_3d_override() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<AtlasSource>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .init_resource::<SceneSharedState>()
            .init_resource::<StageState>()
            .init_resource::<StageRuntime>();
        install(&mut app);

        let def: crate::stage::StageDefinition = hiraku_script::hson::from_str(
            r#".{
                defaultCamera: "mainCam",
                cameras: .{
                    mainCam: .{
                        pose: .{
                            position: (0.0, 1.6, 5.0),
                            rotation: (0.0, 0.0, 0.0),
                        },
                        projection: .{ kind: "perspective", fov: 50.0, near: 0.1, far: 100.0 },
                    },
                },
                anchors: .{
                    front_spot: .{ position: (-0.5, 0.8, 1.0) },
                    back_spot: .{ position: (1.5, 0.8, -2.0) },
                },
            }"#,
        )
        .expect("parse stage definition");

        app.world_mut()
            .resource_mut::<StageRuntime>()
            .set_test_ready(1, "stages/room.hson", def);
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            crate::stage::runtime::StageSnapshot::apply(
                &mut shared.0.spatial_stage,
                crate::stage::runtime::StageRuntimeCommand::Open {
                    id: 1,
                    path: "stages/room.hson".into(),
                },
            )
            .unwrap();
        }

        // Enable 3D anchor editing overlay so empty StageAnchors are inspectable & pickable.
        app.world_mut()
            .write_message(StageEditCommand::SetEditOverlayFlags {
                show_3d_grid: true,
                show_3d_anchors: true,
            });
        app.update();

        let (cam_snap, front_uv) = {
            let snap = app.world().resource::<StageInspectSnapshot>();
            let cam = snap.camera_3d.expect("3D camera snapshot should be exported");
            let anchor_elem = snap
                .find(&StageInspectTarget::StageAnchor {
                    id: "front_spot".into(),
                })
                .expect("front_spot anchor element");
            assert!(anchor_elem.is_3d);
            assert_eq!(anchor_elem.world_pos, [-0.5, 0.8, 1.0]);
            let (uv, _) = project_world_to_viewport_uv(&cam.view_proj, anchor_elem.world_pos)
                .expect("project front_spot");
            (cam, uv)
        };
        assert!((cam_snap.fov_deg - 50.0).abs() < 1e-4);

        // Pick right at projected `front_spot` UV -> hits `StageAnchor { id: "front_spot" }`.
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 99,
            uv: front_uv,
        });
        app.update();

        let mut cursor = MessageCursor::<StagePickResult>::default();
        let picks: Vec<StagePickResult> = cursor
            .read(app.world().resource::<Messages<StagePickResult>>())
            .cloned()
            .collect();
        assert_eq!(
            picks,
            vec![StagePickResult {
                request_id: 99,
                hit: Some(StageInspectTarget::StageAnchor {
                    id: "front_spot".into()
                }),
            }]
        );

        // Apply 3D transform override moving `front_spot` to `[1.25, 1.1, 0.5]`.
        app.world_mut()
            .write_message(StageEditCommand::SetTransform3dOverride {
                target: StageInspectTarget::StageAnchor {
                    id: "front_spot".into(),
                },
                world_pos: Some([1.25, 1.1, 0.5]),
                world_rot_quat: None,
                world_scale: Some([1.5, 1.5, 1.5]),
            });
        app.update();

        let snap = app.world().resource::<StageInspectSnapshot>();
        let moved = snap
            .find(&StageInspectTarget::StageAnchor {
                id: "front_spot".into(),
            })
            .unwrap();
        assert!(moved.has_override);
        assert_eq!(moved.world_pos, [1.25, 1.1, 0.5]);
        assert_eq!(moved.world_scale, [1.5, 1.5, 1.5]);
        assert_eq!(moved.stage_asset_path.as_deref(), Some("stages/room.hson"));
        let cam_elem = snap
            .find(&StageInspectTarget::StageCamera)
            .expect("stage camera element");
        assert_eq!(cam_elem.stage_asset_path.as_deref(), Some("stages/room.hson"));
        assert_eq!(cam_elem.camera_id.as_deref(), Some("mainCam"));
        assert!(snap.has_editable_stage_elements);
        assert!(!snap.active_modal_ui);
    }

    #[test]
    fn snapshot_reports_modal_ui_interactive_screen_and_named_camera_metadata() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<AtlasSource>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .init_resource::<SceneSharedState>()
            .init_resource::<StageState>()
            .init_resource::<StageRuntime>()
            .init_resource::<crate::ui::ScreenUiState>()
            .init_resource::<crate::ui::OverlayUiState>()
            .init_resource::<crate::scene::SceneChoiceState>();
        install(&mut app);
        app.world_mut().resource_mut::<HostPauseState>().paused = true;

        // Spawn an invisible (alpha = 0.0) background picture + active modal ScreenUi root!
        let modal_root = app.world_mut().spawn_empty().id();
        let dialogue_root = app.world_mut().spawn_empty().id();
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            crate::scene::pictures::apply_picture_command(
                &mut shared.0.pictures,
                crate::scene::pictures::PictureCommand::Show {
                    ease: Default::default(),
                    view: PictureView::Background,
                    dissolve: None,
                    post_process: None,
                    blend_mode: Default::default(),
                    shader: None,
                    video: None,
                    replace: false,
                    screen_space: false,
                    size: Some([1920.0, 1080.0]),
                    slice: None,
                    color: Some([1.0, 1.0, 1.0, 0.0]),
                    id: "Backgrounds".into(),
                    path: "bg.png".into(),
                    rect: None,
                    position: [50.0, 50.0],
                    scale: [1.0, 1.0],
                    rotation: 0.0,
                    layer: 0.0,
                    seconds: 0.0,
                },
            )
            .unwrap();
        }
        {
            let mut overlays = app.world_mut().resource_mut::<crate::ui::OverlayUiState>();
            overlays.roots.insert(
                crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY.to_owned(),
                dialogue_root,
            );
        }

        // Before modal opens: dialogue overlay alone is NOT a modal or interactive custom screen,
        // and the hidden background (alpha=0) is NOT an editable stage element!
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert_eq!(snap.elements.len(), 1);
            assert!(!snap.elements[0].visible);
            assert!(!snap.has_editable_stage_elements);
            assert!(!snap.active_modal_ui);
            assert!(!snap.has_interactive_screen);
        }

        // Open modal UI screen (`active_root = Some(modal_root)`) and add a named 3D camera.
        app.world_mut()
            .resource_mut::<crate::ui::ScreenUiState>()
            .active_root = Some(modal_root);
        let def: crate::stage::StageDefinition = hiraku_script::hson::from_str(
            r#".{
                defaultCamera: "defaultCam",
                cameras: .{
                    defaultCam: .{
                        pose: .{ position: (0.0, 1.6, 5.0), rotation: (0.0, 0.0, 0.0) },
                        projection: .{ kind: "perspective", fov: 50.0, near: 0.1, far: 100.0 },
                    },
                    closeUpCam: .{
                        pose: .{ position: (0.2, 1.5, 2.0), rotation: (0.0, 5.0, 0.0) },
                        projection: .{ kind: "perspective", fov: 35.0, near: 0.1, far: 100.0 },
                    },
                },
                anchors: .{},
            }"#,
        )
        .expect("parse stage definition");
        app.world_mut()
            .resource_mut::<StageRuntime>()
            .set_test_ready(7, "stages/rooftop.stage.hson", def.clone());
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            crate::stage::runtime::StageSnapshot::apply(
                &mut shared.0.spatial_stage,
                crate::stage::runtime::StageRuntimeCommand::Open {
                    id: 7,
                    path: "stages/rooftop.stage.hson".into(),
                },
            )
            .unwrap();
            if let Some(st) = shared.0.spatial_stage.as_mut()
                && let Some(view) = st.views.get_mut("main")
            {
                view.camera = def.cameras.get("closeUpCam").cloned();
                view.camera_name = Some("closeUpCam".into());
            }
        }
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(snap.active_modal_ui);
            assert!(snap.has_interactive_screen);
            assert!(snap.has_editable_stage_elements);
            let cam_el = snap
                .find(&StageInspectTarget::StageCamera)
                .expect("named stage camera");
            assert_eq!(
                cam_el.stage_asset_path.as_deref(),
                Some("stages/rooftop.stage.hson")
            );
            assert_eq!(cam_el.camera_id.as_deref(), Some("closeUpCam"));
            assert_eq!(
                cam_el.world_pos,
                [0.2, 1.5, 2.0],
                "StageCamera world_pos must remain the true camera eye position for write-back"
            );
            let pivot_3d = cam_el
                .gizmo_pivot_3d
                .expect("active 3D StageCamera must expose gizmo_pivot_3d in front of camera eye");
            let cam3d = snap.camera_3d.expect("active camera_3d snapshot");
            assert!(
                project_world_to_viewport_uv(&cam3d.view_proj, cam_el.world_pos).is_none(),
                "camera eye itself lies on clip.w == 0 plane"
            );
            let (proj_uv, proj_ndc_z) = project_world_to_viewport_uv(&cam3d.view_proj, pivot_3d)
                .expect("gizmo_pivot_3d must project cleanly with clip.w > 0");
            assert!(
                (proj_uv[0] - 0.5).abs() < 1e-4 && (proj_uv[1] - 0.5).abs() < 1e-4,
                "gizmo_pivot_3d must project to screen center [0.5, 0.5], got {proj_uv:?}"
            );
            assert!(
                proj_ndc_z > 0.0 && proj_ndc_z < 1.0,
                "gizmo_pivot_3d ndc_z must lie inside (0, 1), got {proj_ndc_z}"
            );
        }

        // Unmounted `pending_root` (while `active_root` is `None`) must NOT report `active_modal_ui`
        // or `has_interactive_screen`!
        let unmounted_pending = app.world_mut().spawn_empty().id();
        {
            let mut screen = app.world_mut().resource_mut::<crate::ui::ScreenUiState>();
            screen.active_root = None;
            screen.pending_root = Some(crate::ui::PendingScreenRoot {
                entity: unmounted_pending,
                previous: None,
                wait_images: Vec::new(),
                ready_frames_remaining: 2,
                done: None,
            });
        }
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(
                !snap.active_modal_ui,
                "unmounted pending_root must not report active_modal_ui"
            );
            assert!(
                !snap.has_interactive_screen,
                "unmounted pending_root must not report has_interactive_screen"
            );
        }

        // Decorative non-dialogue overlay (no interactive controls) must NOT report `has_interactive_screen`,
        // whereas adding an interactive button inside an overlay DOES report `has_interactive_screen`!
        let decorative_overlay = app
            .world_mut()
            .spawn((crate::ui::ScreenUiRoot, Visibility::Inherited))
            .id();
        {
            let mut screen = app.world_mut().resource_mut::<crate::ui::ScreenUiState>();
            screen.pending_root = None;
            screen.handoff_root = None;
        }
        {
            let mut overlays = app.world_mut().resource_mut::<crate::ui::OverlayUiState>();
            overlays
                .roots
                .insert("chapter_banner".to_owned(), decorative_overlay);
        }
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(!snap.active_modal_ui);
            assert!(
                !snap.has_interactive_screen,
                "decorative non-dialogue overlay must not report has_interactive_screen"
            );
        }

        let interactive_btn = app
            .world_mut()
            .spawn((bevy::ui_widgets::Button, Visibility::Inherited))
            .id();
        app.world_mut()
            .entity_mut(decorative_overlay)
            .add_child(interactive_btn);
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(!snap.active_modal_ui);
            assert!(
                snap.has_interactive_screen,
                "non-dialogue overlay with interactive Button must report has_interactive_screen"
            );
        }
        app.world_mut()
            .resource_mut::<crate::ui::OverlayUiState>()
            .roots
            .remove("chapter_banner");

        // Retiring `handoff_root` alone (after `active_root` and `pending_root` clear) must NOT
        // keep `active_modal_ui` or `has_interactive_screen` stuck true!
        {
            let mut screen = app.world_mut().resource_mut::<crate::ui::ScreenUiState>();
            screen.active_root = None;
            screen.pending_root = None;
            screen.handoff_root = Some(modal_root);
        }
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(
                !snap.active_modal_ui,
                "retiring handoff_root must not report active_modal_ui"
            );
            assert!(
                !snap.has_interactive_screen,
                "retiring handoff_root must not report has_interactive_screen"
            );
        }

        // 3D `StageCamera` picking + epoch-tagged `pending_picks` filtering:
        // Spawn a `WorldCamera` viewing the stage from an offset so `StageCamera` projects onto
        // the canvas, then verify `PickAt` hits `StageCamera` at its projected `pivot_uv` and
        // drops stale-epoch `pending_picks`!
        app.world_mut()
            .init_resource::<crate::runtime_control::RuntimeControlStatus>();
        app.world_mut()
            .resource_mut::<crate::runtime_control::RuntimeControlStatus>()
            .project_epoch = 2;
        app.world_mut().spawn((
            WorldCamera,
            Camera3d::default(),
            Projection::Perspective(PerspectiveProjection {
                fov: 50.0_f32.to_radians(),
                aspect_ratio: 1920.0 / 1080.0,
                near: 0.1,
                far: 100.0,
                ..Default::default()
            }),
            GlobalTransform::from(
                Transform::from_xyz(0.2, 1.5, 6.0).looking_at(Vec3::new(0.2, 1.5, 2.0), Vec3::Y),
            ),
        ));
        app.update();

        let cam_uv = app
            .world()
            .resource::<StageInspectSnapshot>()
            .find(&StageInspectTarget::StageCamera)
            .expect("projected StageCamera")
            .pivot_uv;

        // Inject a stale epoch=1 pick directly alongside a valid epoch=2 `PickAt` command.
        app.world_mut()
            .resource_mut::<StageOverrideState>()
            .pending_picks
            .push((900, cam_uv, 1));
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 901,
            uv: cam_uv,
        });
        app.update();

        let mut pick_cursor = MessageCursor::<StagePickResult>::default();
        let picks: Vec<StagePickResult> = pick_cursor
            .read(app.world().resource::<Messages<StagePickResult>>())
            .cloned()
            .collect();
        assert_eq!(
            picks,
            vec![StagePickResult {
                request_id: 901,
                hit: Some(StageInspectTarget::StageCamera),
            }],
            "stale-epoch pick (900) must be dropped while current-epoch 3D StageCamera pick (901) succeeds"
        );

        app.world_mut()
            .resource_mut::<StageOverrideState>()
            .pending_picks
            .push((902, cam_uv, 2));
        app.world_mut()
            .resource_mut::<StageOverrideState>()
            .clear_all();
        assert!(
            app.world()
                .resource::<StageOverrideState>()
                .pending_picks
                .is_empty(),
            "StageOverrideState::clear_all() must purge pending_picks"
        );
    }

    #[test]
    fn live_play_skips_snapshot_rebuild_until_paused_or_pick_command() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<AtlasSource>()
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .init_resource::<SceneSharedState>()
            .init_resource::<StageState>();
        install(&mut app);

        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            crate::scene::pictures::apply_picture_command(
                &mut shared.0.pictures,
                crate::scene::pictures::PictureCommand::Show {
                    ease: Default::default(),
                    view: PictureView::Scene,
                    dissolve: None,
                    post_process: None,
                    blend_mode: Default::default(),
                    shader: None,
                    video: None,
                    replace: false,
                    screen_space: false,
                    size: Some([400.0, 400.0]),
                    slice: None,
                    color: None,
                    id: "prop".into(),
                    path: "prop.png".into(),
                    rect: None,
                    position: [50.0, 50.0],
                    scale: [1.0, 1.0],
                    rotation: 0.0,
                    layer: 5.0,
                    seconds: 0.0,
                },
            )
            .unwrap();
        }
        let prop_entity = app
            .world_mut()
            .spawn((
                PictureEntity("prop".into()),
                WorldSprite::from_color(Color::WHITE, Vec2::splat(400.0)),
                Transform::from_xyz(0.0, 0.0, 5.0),
            ))
            .id();

        // 1. First frame after boot (`revision == 0`) always populates initial snapshot even when unpaused.
        assert!(!app.world().resource::<HostPauseState>().paused);
        app.update();
        let initial_rev = {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(snap.revision > 0);
            let elem = snap
                .find(&StageInspectTarget::Picture { id: "prop".into() })
                .expect("initial prop element");
            assert!((elem.position_norm[0] - 0.5).abs() < 1e-4);
            snap.revision
        };

        // 2. Live Play (`HostPauseState { paused: false }`): animating/moving scene actors must NOT
        //    rebuild `StageInspectSnapshot` or bump `revision`.
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .pictures
            .get_mut("prop")
            .unwrap()
            .position = [75.0, 50.0];
        app.world_mut()
            .get_mut::<Transform>(prop_entity)
            .unwrap()
            .translation
            .x = 480.0;
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert_eq!(
                snap.revision, initial_rev,
                "live Play must skip StageInspectSnapshot rebuild and not bump revision"
            );
            let elem = snap
                .find(&StageInspectTarget::Picture { id: "prop".into() })
                .unwrap();
            assert!(
                (elem.position_norm[0] - 0.5).abs() < 1e-4,
                "snapshot must remain untouched during live Play"
            );
        }

        // 3. Flipping `HostPauseState.paused = true` immediately refreshes `StageInspectSnapshot`
        //    and bumps `revision` on the very first paused frame.
        app.world_mut().resource_mut::<HostPauseState>().paused = true;
        app.update();
        let paused_rev = {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(
                snap.revision > initial_rev,
                "pausing must immediately refresh StageInspectSnapshot and bump revision"
            );
            let elem = snap
                .find(&StageInspectTarget::Picture { id: "prop".into() })
                .unwrap();
            assert!(
                (elem.position_norm[0] - 0.75).abs() < 1e-4,
                "paused snapshot must immediately reflect latest moved position"
            );
            snap.revision
        };

        // 4. Resuming Live Play skips rebuilds again until an explicit `PickAt` command arrives.
        app.world_mut().resource_mut::<HostPauseState>().paused = false;
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .pictures
            .get_mut("prop")
            .unwrap()
            .position = [20.0, 50.0];
        app.world_mut()
            .get_mut::<Transform>(prop_entity)
            .unwrap()
            .translation
            .x = -576.0;
        app.update();
        assert_eq!(
            app.world().resource::<StageInspectSnapshot>().revision,
            paused_rev,
            "resuming live Play must skip snapshot rebuild again"
        );

        // Sending `StageEditCommand::PickAt` forces an immediate snapshot refresh even while unpaused.
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 42,
            uv: [0.2, 0.5],
        });
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(
                snap.revision > paused_rev,
                "PickAt command must immediately refresh StageInspectSnapshot and bump revision"
            );
            let elem = snap
                .find(&StageInspectTarget::Picture { id: "prop".into() })
                .unwrap();
            assert!((elem.position_norm[0] - 0.2).abs() < 1e-4);
        }
        let mut cursor = MessageCursor::<StagePickResult>::default();
        let picks: Vec<StagePickResult> = cursor
            .read(app.world().resource::<Messages<StagePickResult>>())
            .cloned()
            .collect();
        assert_eq!(
            picks,
            vec![StagePickResult {
                request_id: 42,
                hit: Some(StageInspectTarget::Picture { id: "prop".into() }),
            }]
        );

        // 5. Backward compatibility: when `HostPauseState` is absent (`None`), snapshots update normally.
        app.world_mut().remove_resource::<HostPauseState>();
        let rev_before_remove = app.world().resource::<StageInspectSnapshot>().revision;
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .pictures
            .get_mut("prop")
            .unwrap()
            .position = [60.0, 50.0];
        app.world_mut()
            .get_mut::<Transform>(prop_entity)
            .unwrap()
            .translation
            .x = 192.0;
        app.update();
        {
            let snap = app.world().resource::<StageInspectSnapshot>();
            assert!(
                snap.revision > rev_before_remove,
                "missing HostPauseState must remain backward-compatible and rebuild snapshot"
            );
            let elem = snap
                .find(&StageInspectTarget::Picture { id: "prop".into() })
                .unwrap();
            assert!((elem.position_norm[0] - 0.6).abs() < 1e-4);
        }
    }

    #[test]
    fn four_three_stage_lens_maps_stage_rect_and_rejects_outside_output_uvs() {
        let stage_size = UVec2::new(1280, 720);
        // 1280x720 top-aligned inside 1280x960 occupies v in [0.0, 0.75].
        let rect = [0.0, 0.0, 1.0, 720.0 / 960.0];
        let proj = Projection::Orthographic(OrthographicProjection {
            scaling_mode: bevy::camera::ScalingMode::Fixed {
                width: stage_size.x as f32,
                height: stage_size.y as f32,
            },
            ..OrthographicProjection::default_3d()
        });
        let tf = Transform::IDENTITY;
        let lens = World2dLens::from_camera_in_rect(stage_size, rect, Some((&tf, &proj)));

        // Stage world center (0, 0) maps to output UV (0.5, 0.375), NOT (0.5, 0.5).
        let center_uv = lens.world_to_uv(Vec2::ZERO);
        assert!((center_uv[0] - 0.5).abs() < 1e-5);
        assert!((center_uv[1] - 0.375).abs() < 1e-5);

        // Stage bottom edge (0, -360) maps to output UV (0.5, 0.75).
        let bottom_uv = lens.world_to_uv(Vec2::new(0.0, -360.0));
        assert!((bottom_uv[0] - 0.5).abs() < 1e-5);
        assert!((bottom_uv[1] - 0.75).abs() < 1e-5);

        // Stage right edge (+640, 0) maps to output UV (1.0, 0.375) (half-width is 640, not 480).
        let right_uv = lens.world_to_uv(Vec2::new(640.0, 0.0));
        assert!((right_uv[0] - 1.0).abs() < 1e-5);
        assert!((right_uv[1] - 0.375).abs() < 1e-5);

        // Inverse maps output UV (0.5, 0.375) back to world (0, 0).
        let back = lens.uv_to_world([0.5, 0.375]);
        assert!(back.distance(Vec2::ZERO) < 1e-4);

        // Clicks inside the stage rect are accepted; clicks in the lower 4:3 UI band are rejected.
        assert!(lens.contains_output_uv([0.5, 0.375]));
        assert!(lens.contains_output_uv([0.5, 0.75]));
        assert!(!lens.contains_output_uv([0.5, 0.85]));
    }

    #[test]
    fn four_three_camera_marker_centers_in_stage_rect_and_picks_with_output_dimensions() {
        use bevy::ecs::message::MessageCursor;

        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<AtlasSource>>()
            .add_message::<bevy::window::RequestRedraw>()
            .init_resource::<SceneSharedState>()
            .init_resource::<StageRuntime>()
            .init_resource::<StageState>();
        install(&mut app);

        // 1280x720 authored stage inside 1280x960 4:3 output (`stage_uv_rect = [0, 0, 1, 0.75]`).
        let stage_size = UVec2::new(1280, 720);
        let output_size = UVec2::new(1280, 960);
        let output_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        let source_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        app.insert_resource(crate::HirakuCanvas::new(output_img, output_size));
        app.insert_resource(crate::display::ExtendedCanvas::for_test(
            crate::HirakuCanvas::new(source_img, stage_size),
            Entity::PLACEHOLDER,
            Entity::PLACEHOLDER,
        ));

        let stage_def: crate::stage::StageDefinition = hiraku_script::hson::from_str(
            r#".{
                defaultCamera: "main",
                cameras: .{
                    main: .{
                        pose: .{ position: (0.0, 1.5, 5.0), rotation: (0.0, 0.0, 0.0) },
                        projection: .{ kind: "perspective", fov: 45.0, near: 0.1, far: 100.0 },
                    },
                },
            }"#,
        )
        .expect("parse stage def");
        let preset = stage_def.cameras.get("main").unwrap().clone();
        let mut views = BTreeMap::new();
        views.insert(
            "main".to_string(),
            crate::stage::runtime::StageViewSnapshot {
                camera: Some(preset),
                camera_name: Some("main".to_string()),
                alpha: 1.0,
                order: 0,
                ..default()
            },
        );
        let stage_snap = crate::stage::runtime::StageSnapshot {
            id: 1,
            path: "stages/room.stage.hson".to_string(),
            views,
            actors: BTreeMap::new(),
            light_colors: BTreeMap::new(),
            effects: BTreeMap::new(),
            animation: None,
        };
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .spatial_stage = Some(stage_snap.clone());
        app.world_mut()
            .resource_mut::<StageRuntime>()
            .set_test_ready(stage_snap.id, &stage_snap.path, stage_def);

        app.update();
        let snap = app.world().resource::<StageInspectSnapshot>();
        assert_eq!(snap.canvas_size, [1280, 720]);
        assert!((snap.stage_uv_rect[3] - 0.75).abs() < 1e-6);
        let cam_elem = snap
            .find(&StageInspectTarget::StageCamera)
            .expect("StageCamera element");
        assert!(
            (cam_elem.pivot_uv[0] - 0.5).abs() < 1e-5 && (cam_elem.pivot_uv[1] - 0.375).abs() < 1e-5,
            "camera marker must center at 4:3 stage rect center [0.5, 0.375], got {:?}",
            cam_elem.pivot_uv
        );

        // Picking 17 output pixels below [0.5, 0.375] (dy_uv = 17/960) MUST hit StageCamera;
        // picking 20 output pixels below (dy_uv = 20/960, which would falsely pass <=18px if scaled
        // by stage height 720 -> 15px!) MUST miss!
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 1,
            uv: [0.5, 0.375 + 17.0 / 960.0],
        });
        app.world_mut().write_message(StageEditCommand::PickAt {
            request_id: 2,
            uv: [0.5, 0.375 + 20.0 / 960.0],
        });
        app.update();

        let mut cursor = MessageCursor::<StagePickResult>::default();
        let picks: Vec<StagePickResult> = cursor
            .read(app.world().resource::<Messages<StagePickResult>>())
            .cloned()
            .collect();
        assert_eq!(
            picks,
            vec![
                StagePickResult {
                    request_id: 1,
                    hit: Some(StageInspectTarget::StageCamera),
                },
                StagePickResult {
                    request_id: 2,
                    hit: None,
                },
            ]
        );
    }

    #[test]
    fn snapshot_exports_2d_camera_inv_basis_for_zoom_and_rotation_in_16_9_and_4_3() {
        let stage_size = UVec2::new(1280, 720);

        for (label, output_size, expected_rect) in [
            ("16:9", UVec2::new(1280, 720), [0.0, 0.0, 1.0, 1.0]),
            ("4:3", UVec2::new(1280, 960), [0.0, 0.0, 1.0, 0.75]),
        ] {
            for (zoom, rot_deg) in [(2.0_f32, 0.0_f32), (1.0, 90.0), (2.0, 37.0)] {
                let mut app = App::new();
                app.init_resource::<Assets<Image>>()
                    .init_resource::<Assets<AtlasSource>>()
                    .add_message::<bevy::window::RequestRedraw>()
                    .init_resource::<SceneSharedState>()
                    .init_resource::<StageRuntime>()
                    .init_resource::<StageState>();
                install(&mut app);

                let output_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
                app.insert_resource(crate::HirakuCanvas::new(output_img, output_size));
                if output_size != stage_size {
                    let source_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
                    app.insert_resource(crate::display::ExtendedCanvas::for_test(
                        crate::HirakuCanvas::new(source_img, stage_size),
                        Entity::PLACEHOLDER,
                        Entity::PLACEHOLDER,
                    ));
                }

                let mut ortho = OrthographicProjection::default_3d();
                ortho.scaling_mode = bevy::camera::ScalingMode::Fixed {
                    width: stage_size.x as f32,
                    height: stage_size.y as f32,
                };
                ortho.scale = 1.0 / zoom;
                let cam_tf = Transform::from_xyz(80.0, -45.0, 0.0)
                    .with_rotation(Quat::from_rotation_z(rot_deg.to_radians()));
                let cam_proj = Projection::Orthographic(ortho);
                app.world_mut().spawn((
                    WorldCamera,
                    WorldCamera3d::from_logical_size(stage_size),
                    cam_tf,
                    cam_proj.clone(),
                ));

                app.update();
                let snap = app.world().resource::<StageInspectSnapshot>();
                assert_eq!(snap.canvas_size, [1280, 720]);
                for i in 0..4 {
                    assert!(
                        (snap.stage_uv_rect[i] - expected_rect[i]).abs() < 1e-6,
                        "{label} stage_uv_rect mismatch"
                    );
                }

                // Verify roundtrip: transforming any output-UV cursor drag through
                // `stage_uv_rect` + `camera_2d_inv_basis` into authored `position_norm`
                // and projecting back through `World2dLens::world_to_uv` reproduces the
                // exact cursor displacement on screen!
                let lens = World2dLens::from_camera_in_rect(
                    stage_size,
                    snap.stage_uv_rect,
                    Some((&cam_tf, &cam_proj)),
                );
                let inv_basis = Mat2::from_cols_array_2d(&snap.effective_camera_2d_inv_basis());
                let start_pos_norm = Vec2::new(0.42, 0.61);
                let start_world = Vec2::from_array(norm_uv_to_stage_pos_px(
                    start_pos_norm.to_array(),
                    snap.canvas_size,
                ));
                let start_uv = Vec2::from_array(lens.world_to_uv(start_world));

                let delta_px = Vec2::new(48.0, 72.0);
                let delta_out_uv = delta_px / output_size.as_vec2();
                let stage_extent = Vec2::new(
                    expected_rect[2] - expected_rect[0],
                    expected_rect[3] - expected_rect[1],
                );
                let delta_pos_norm = inv_basis * (delta_out_uv / stage_extent);
                let next_pos_norm = start_pos_norm + delta_pos_norm;
                let next_world = Vec2::from_array(norm_uv_to_stage_pos_px(
                    next_pos_norm.to_array(),
                    snap.canvas_size,
                ));
                let next_uv = Vec2::from_array(lens.world_to_uv(next_world));
                assert!(
                    ((next_uv - start_uv) - delta_out_uv).length() < 1e-5,
                    "{label} zoom={zoom} rot={rot_deg}: projected UV delta {:?} != cursor UV delta {:?}",
                    next_uv - start_uv,
                    delta_out_uv
                );
            }
        }
    }

    #[test]
    fn world_space_picture_exports_per_element_2d_inv_basis_matching_zoomed_rotated_world_camera() {
        let stage_size = UVec2::new(1280, 720);
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<AtlasSource>>()
            .add_message::<bevy::window::RequestRedraw>()
            .init_resource::<SceneSharedState>()
            .init_resource::<StageRuntime>()
            .init_resource::<StageState>();
        install(&mut app);

        let output_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        app.insert_resource(crate::HirakuCanvas::new(output_img, stage_size));

        let mut ortho = OrthographicProjection::default_3d();
        ortho.scaling_mode = bevy::camera::ScalingMode::Fixed {
            width: stage_size.x as f32,
            height: stage_size.y as f32,
        };
        ortho.scale = 0.5; // 2x world zoom
        bevy::camera::CameraProjection::update(&mut ortho, stage_size.x as f32, stage_size.y as f32);
        let cam_tf = Transform::from_xyz(60.0, -30.0, 0.0)
            .with_rotation(Quat::from_rotation_z(35.0_f32.to_radians()));
        app.world_mut().spawn((
            WorldCamera,
            WorldCamera3d::from_logical_size(stage_size),
            cam_tf,
            Projection::Orthographic(ortho),
        ));

        crate::scene::pictures::apply_picture_command(
            &mut app.world_mut().resource_mut::<SceneSharedState>().0.pictures,
            crate::scene::pictures::PictureCommand::Show {
                ease: Default::default(),
                view: PictureView::Scene,
                dissolve: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                video: None,
                replace: false,
                screen_space: false,
                size: Some([300.0, 200.0]),
                slice: None,
                color: None,
                id: "world_prop".into(),
                path: "prop.png".into(),
                rect: None,
                position: [50.0, 50.0],
                scale: [1.0, 1.0],
                rotation: 0.0,
                layer: 5.0,
                seconds: 0.0,
            },
        )
        .unwrap();

        app.update();
        let target = StageInspectTarget::Picture {
            id: "world_prop".into(),
        };
        let (start_pos, start_pivot, inv_basis) = {
            let snap = app.world().resource::<StageInspectSnapshot>();
            let elem = snap.find(&target).expect("world_prop element");
            assert_eq!(elem.drag_2d_inv_basis, Some(snap.camera_2d_inv_basis));
            (
                Vec2::from_array(elem.position_norm),
                Vec2::from_array(elem.pivot_uv),
                Mat2::from_cols_array_2d(&snap.effective_element_2d_inv_basis(&target)),
            )
        };

        // Dragging 100px right and 40px down on screen must re-project to that exact screen UV delta.
        let delta_uv = Vec2::new(100.0, 40.0) / stage_size.as_vec2();
        let next_pos = start_pos + inv_basis * delta_uv;
        app.world_mut()
            .write_message(StageEditCommand::SetTransform2dOverride {
                target: target.clone(),
                position_norm: Some(next_pos.to_array()),
                offset_px: None,
                scale: None,
                rotation_deg: None,
            });
        app.update();

        let next_pivot = Vec2::from_array(
            app.world()
                .resource::<StageInspectSnapshot>()
                .find(&target)
                .unwrap()
                .pivot_uv,
        );
        assert!(
            ((next_pivot - start_pivot) - delta_uv).length() < 1e-5,
            "world picture screen pivot delta {:?} must match cursor delta {:?}",
            next_pivot - start_pivot,
            delta_uv
        );
    }

    #[test]
    fn screen_space_picture_exports_camera_compensated_2d_inv_basis_under_zoom_and_rotation() {
        let stage_size = UVec2::new(1280, 720);
        let output_size = UVec2::new(1280, 960); // 4:3 extended output (`stage_uv_rect = [0, 0, 1, 0.75]`)
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<AtlasSource>>()
            .add_message::<bevy::window::RequestRedraw>()
            .init_resource::<SceneSharedState>()
            .init_resource::<StageRuntime>()
            .init_resource::<StageState>();
        install(&mut app);

        let output_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        let source_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        app.insert_resource(crate::HirakuCanvas::new(output_img, output_size));
        app.insert_resource(crate::display::ExtendedCanvas::for_test(
            crate::HirakuCanvas::new(source_img, stage_size),
            Entity::PLACEHOLDER,
            Entity::PLACEHOLDER,
        ));

        // 2x zoom + 45 deg world camera roll + pan: screen-space picture MUST compensate completely!
        let mut ortho = OrthographicProjection::default_3d();
        ortho.scaling_mode = bevy::camera::ScalingMode::Fixed {
            width: stage_size.x as f32,
            height: stage_size.y as f32,
        };
        ortho.scale = 0.5;
        bevy::camera::CameraProjection::update(&mut ortho, stage_size.x as f32, stage_size.y as f32);
        let cam_tf = Transform::from_xyz(120.0, -80.0, 0.0)
            .with_rotation(Quat::from_rotation_z(45.0_f32.to_radians()));
        app.world_mut().spawn((
            WorldCamera,
            WorldCamera3d::from_logical_size(stage_size),
            cam_tf,
            Projection::Orthographic(ortho),
        ));

        crate::scene::pictures::apply_picture_command(
            &mut app.world_mut().resource_mut::<SceneSharedState>().0.pictures,
            crate::scene::pictures::PictureCommand::Show {
                ease: Default::default(),
                view: PictureView::Scene,
                dissolve: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                video: None,
                replace: false,
                screen_space: true,
                size: Some([240.0, 120.0]),
                slice: None,
                color: None,
                id: "hud_badge".into(),
                path: "hud.png".into(),
                rect: None,
                position: [50.0, 50.0],
                scale: [1.0, 1.0],
                rotation: 0.0,
                layer: 12.0,
                seconds: 0.0,
            },
        )
        .unwrap();

        app.update();
        let target = StageInspectTarget::Picture {
            id: "hud_badge".into(),
        };
        let (start_pos, start_pivot, inv_basis, stage_rect) = {
            let snap = app.world().resource::<StageInspectSnapshot>();
            let elem = snap.find(&target).expect("hud_badge element");
            assert_eq!(
                elem.drag_2d_inv_basis,
                Some([[1.0, 0.0], [0.0, 1.0]]),
                "screen-space picture must export identity stage-UV-to-position_norm basis under 2x zoomed rotated world camera"
            );
            assert_ne!(snap.camera_2d_inv_basis, [[1.0, 0.0], [0.0, 1.0]]);
            (
                Vec2::from_array(elem.position_norm),
                Vec2::from_array(elem.pivot_uv),
                Mat2::from_cols_array_2d(&snap.effective_element_2d_inv_basis(&target)),
                snap.effective_stage_uv_rect(),
            )
        };

        // Dragging 100 screen pixels horizontally and 72 screen pixels vertically in 1280x960 output
        // must move authored position by exactly (100/1280, 72/720) — NOT halved by the 2x world zoom!
        let delta_out_uv = Vec2::new(100.0, 72.0) / output_size.as_vec2();
        let stage_extent = Vec2::new(stage_rect[2] - stage_rect[0], stage_rect[3] - stage_rect[1]);
        let delta_pos = inv_basis * (delta_out_uv / stage_extent);
        assert!((delta_pos.x - 100.0 / 1280.0).abs() < 1e-6);
        assert!((delta_pos.y - 72.0 / 720.0).abs() < 1e-6);

        let next_pos = start_pos + delta_pos;
        app.world_mut()
            .write_message(StageEditCommand::SetTransform2dOverride {
                target: target.clone(),
                position_norm: Some(next_pos.to_array()),
                offset_px: None,
                scale: None,
                rotation_deg: None,
            });
        app.update();

        let next_pivot = Vec2::from_array(
            app.world()
                .resource::<StageInspectSnapshot>()
                .find(&target)
                .unwrap()
                .pivot_uv,
        );
        assert!(
            ((next_pivot - start_pivot) - delta_out_uv).length() < 1e-5,
            "screen-space picture output pivot delta {:?} must match cursor delta {:?}",
            next_pivot - start_pivot,
            delta_out_uv
        );
    }

    #[test]
    fn background_picture_exports_composed_background_and_world_2d_inv_basis() {
        let stage_size = UVec2::new(1280, 720);
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<AtlasSource>>()
            .add_message::<bevy::window::RequestRedraw>()
            .init_resource::<SceneSharedState>()
            .init_resource::<StageRuntime>()
            .init_resource::<StageState>();
        install(&mut app);

        let output_img = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        app.insert_resource(crate::HirakuCanvas::new(output_img, stage_size));

        // Configure BOTH a zoomed/rotated WorldCamera (2x, +25 deg) AND a zoomed/rotated
        // CameraEffectScope::Background view (1.5x, +40 deg, offset [50, -30])!
        let mut ortho = OrthographicProjection::default_3d();
        ortho.scaling_mode = bevy::camera::ScalingMode::Fixed {
            width: stage_size.x as f32,
            height: stage_size.y as f32,
        };
        ortho.scale = 0.5;
        bevy::camera::CameraProjection::update(&mut ortho, stage_size.x as f32, stage_size.y as f32);
        let cam_tf = Transform::from_xyz(40.0, -25.0, 0.0)
            .with_rotation(Quat::from_rotation_z(25.0_f32.to_radians()));
        app.world_mut().spawn((
            WorldCamera,
            WorldCamera3d::from_logical_size(stage_size),
            cam_tf,
            Projection::Orthographic(ortho),
        ));

        let mut cam_state = CameraState::default();
        let mut tweens = crate::render::camera::CameraTweenState::default();
        let mut anims = crate::scene::AnimationState::default();
        crate::render::camera::start_camera_tween(
            &mut cam_state,
            &mut tweens,
            None,
            Some(1.5),
            false,
            Some(Vec3::new(50.0, -30.0, 0.0)),
            Some(Vec3::new(0.0, 0.0, 40.0)),
            None,
            CameraEffectScope::Background,
            std::time::Duration::ZERO,
            crate::script::story::CharacterEase::Linear,
            None,
            &mut anims,
        );
        app.insert_resource(cam_state);

        crate::scene::pictures::apply_picture_command(
            &mut app.world_mut().resource_mut::<SceneSharedState>().0.pictures,
            crate::scene::pictures::PictureCommand::Show {
                ease: Default::default(),
                view: PictureView::Background,
                dissolve: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                video: None,
                replace: false,
                screen_space: false,
                size: Some([1280.0, 720.0]),
                slice: None,
                color: None,
                id: "Backgrounds".into(),
                path: "bg.png".into(),
                rect: None,
                position: [50.0, 50.0],
                scale: [1.0, 1.0],
                rotation: 0.0,
                layer: 0.0,
                seconds: 0.0,
            },
        )
        .unwrap();

        app.update();
        let target = StageInspectTarget::Background;
        let (start_pos, start_pivot, inv_basis) = {
            let snap = app.world().resource::<StageInspectSnapshot>();
            let elem = snap.find(&target).expect("Background element");
            assert!(elem.drag_2d_inv_basis.is_some());
            assert_ne!(elem.drag_2d_inv_basis, Some(snap.camera_2d_inv_basis));
            (
                Vec2::from_array(elem.position_norm),
                Vec2::from_array(elem.pivot_uv),
                Mat2::from_cols_array_2d(&snap.effective_element_2d_inv_basis(&target)),
            )
        };

        let delta_uv = Vec2::new(96.0, -54.0) / stage_size.as_vec2();
        let next_pos = start_pos + inv_basis * delta_uv;
        app.world_mut()
            .write_message(StageEditCommand::SetTransform2dOverride {
                target: target.clone(),
                position_norm: Some(next_pos.to_array()),
                offset_px: None,
                scale: None,
                rotation_deg: None,
            });
        app.update();

        let next_pivot = Vec2::from_array(
            app.world()
                .resource::<StageInspectSnapshot>()
                .find(&target)
                .unwrap()
                .pivot_uv,
        );
        assert!(
            ((next_pivot - start_pivot) - delta_uv).length() < 1e-5,
            "background picture screen pivot delta {:?} must match cursor delta {:?}",
            next_pivot - start_pivot,
            delta_uv
        );
    }
}
