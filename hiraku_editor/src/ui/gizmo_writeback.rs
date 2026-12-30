//! Lossless `.hks` and `.stage.hson` AST/CST source write-back and atomic undo/redo
//! commit helpers for Viewport Gizmo editing.
//!
//! Design principles:
//! - **Lossless surgical byte-span patching**: parses the target document with
//!   `hiraku_script::cst::SyntaxTree` (`parse` for `.hks`, `parse_literal` for `.stage.hson`)
//!   and replaces only the specific argument/expression spans that changed, preserving all
//!   surrounding comments, whitespace, indentation, and unrelated fluent modifiers byte-for-byte.
//! - **Strict static vs. dynamic safety**: automatically detects `in_helper_call`, enclosing
//!   loops (`while` or closure/iterator blocks), multi-call helper `fn` bodies, and dynamic
//!   modifier expressions (variables, arithmetic, function calls), returning
//!   [`GizmoWritebackPlan::DynamicFallback`] with a type-valid standalone `copy_snippet` and
//!   `insert_line_after` override command.
//! - **Atomic Undo/Redo**: commits one single undo step per completed gizmo drag or explicit
//!   Apply / Insert Override click across [`EditorProject`] and [`ScriptEditorState`] without
//!   wiping code-editor scroll or cursor state.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use bevy::prelude::{EulerRot, Quat, Resource, Vec3};
use hiraku_engine::stage::{StageCameraPose, StageDefinition};
use hiraku_script::ast::{
    Argument, BinaryOp, Expr, ExprKind, FunctionParameter, MapField, NumberUnit, Program, Stmt,
};
use hiraku_script::cst::{SyntaxTree, statement_span};
use hiraku_script::span::Span;

use crate::model::command_list::escape_hks_string;
use crate::model::{EditorProject, story_fluent_schema};
use crate::ui::script_editor::ScriptEditorState;

/// Default logical canvas size when a caller passes `[0, 0]`.
const DEFAULT_CANVAS_SIZE: [f32; 2] = [1920.0, 1080.0];

// ---------------------------------------------------------------------------
// Public API Types
// ---------------------------------------------------------------------------

/// Visual stage element targeted by a Viewport Gizmo edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GizmoWritebackTarget {
    Background,
    Character { id: String },
    Picture { id: String },
    StageAnchor { id: String },
    StageCamera { id: Option<String> },
}

impl GizmoWritebackTarget {
    pub fn background() -> Self {
        Self::Background
    }

    pub fn character(id: impl Into<String>) -> Self {
        Self::Character { id: id.into() }
    }

    pub fn picture(id: impl Into<String>) -> Self {
        Self::Picture { id: id.into() }
    }

    pub fn stage_anchor(id: impl Into<String>) -> Self {
        Self::StageAnchor { id: id.into() }
    }

    pub fn stage_camera(id: Option<String>) -> Self {
        Self::StageCamera { id }
    }

    pub fn summary_label(&self) -> String {
        match self {
            Self::Background => "Background".to_string(),
            Self::Character { id } => format!("Character({id})"),
            Self::Picture { id } => format!("Picture({id})"),
            Self::StageAnchor { id } => format!("StageAnchor({id})"),
            Self::StageCamera { id: Some(id) } => format!("StageCamera({id})"),
            Self::StageCamera { id: None } => "StageCamera".to_string(),
        }
    }
}

/// Source provenance captured by the runtime when a visual element was placed or transformed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GizmoSourceProvenance {
    pub script_path: String,
    /// 1-based line number in `script_path`.
    pub line: usize,
    /// Optional `[start_byte, end_byte]` UTF-8 span in `script_path`.
    pub span: Option<[usize; 2]>,
    /// `true` when executed inside a helper `fn` call frame (`has_active_calls`).
    pub in_helper_call: bool,
}

impl GizmoSourceProvenance {
    pub fn new(
        script_path: impl Into<String>,
        line: usize,
        span: Option<[usize; 2]>,
        in_helper_call: bool,
    ) -> Self {
        Self {
            script_path: normalize_rel_path(&script_path.into()),
            line,
            span,
            in_helper_call,
        }
    }
}

/// Origin convention for [`GizmoTransform2d::position_norm`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GizmoNormOrigin {
    /// Viewport / screen UV coordinates: `(0, 0)` is top-left, `(1, 1)` is bottom-right.
    ///
    /// Maps to Hiraku `.rel(u * 100, (1 - v) * 100)` and
    /// `.pos((u - 0.5) * width, (0.5 - v) * height)`.
    #[default]
    TopLeft,
    /// Hiraku stage `.rel` normalized coordinates: `(0, 0)` is bottom-left, `(1, 1)` is top-right.
    ///
    /// Maps to Hiraku `.rel(x * 100, y * 100)` and
    /// `.pos((x - 0.5) * width, (y - 0.5) * height)`.
    BottomLeft,
}

/// Desired 2D stage transform produced by a Viewport Gizmo manipulation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GizmoTransform2d {
    /// Normalized `[0..1]` canvas coordinates (values outside `0..=1` are permitted for off-canvas placement).
    pub position_norm: Option<[f32; 2]>,
    /// Relative stage pixel offset `[dx, dy]` (`+X` right, `+Y` up in centered canvas space, matching `Actor.offset(.pos(dx, dy))`).
    pub offset_px: Option<[f32; 2]>,
    /// Uniform scale multiplier (`1.0` = default size; must be `> 0.0`).
    pub scale: Option<f32>,
    /// Rotation angle in degrees (`0.0` = unrotated).
    pub rotation_deg: Option<f32>,
    /// Logical project canvas dimensions `[width, height]` (e.g. `[1920, 1080]`).
    pub canvas_size: [u32; 2],
    /// Coordinate origin used by `position_norm` (defaults to [`GizmoNormOrigin::TopLeft`]).
    pub norm_origin: GizmoNormOrigin,
}

impl GizmoTransform2d {
    pub fn new(canvas_size: [u32; 2]) -> Self {
        Self {
            position_norm: None,
            offset_px: None,
            scale: None,
            rotation_deg: None,
            canvas_size,
            norm_origin: GizmoNormOrigin::TopLeft,
        }
    }

    pub fn with_position_norm(mut self, uv: [f32; 2]) -> Self {
        self.position_norm = Some(uv);
        self
    }

    pub fn with_bottom_left_norm(mut self, norm_bl: [f32; 2]) -> Self {
        self.position_norm = Some(norm_bl);
        self.norm_origin = GizmoNormOrigin::BottomLeft;
        self
    }

    pub fn with_stage_world_pos(mut self, world_xy: [f32; 2]) -> Self {
        let [w, h] = effective_canvas_f32(self.canvas_size);
        let u = world_xy[0] / w + 0.5;
        let v = 0.5 - world_xy[1] / h;
        self.position_norm = Some([u, v]);
        self.norm_origin = GizmoNormOrigin::TopLeft;
        self
    }

    pub fn with_rel_percent(mut self, rel_xy: [f32; 2]) -> Self {
        self.position_norm = Some([rel_xy[0] / 100.0, rel_xy[1] / 100.0]);
        self.norm_origin = GizmoNormOrigin::BottomLeft;
        self
    }

    pub fn with_offset_px(mut self, offset_px: [f32; 2]) -> Self {
        self.offset_px = Some(offset_px);
        self
    }

    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = Some(scale);
        self
    }

    pub fn with_rotation_deg(mut self, rotation_deg: f32) -> Self {
        self.rotation_deg = Some(rotation_deg);
        self
    }

    pub fn with_norm_origin(mut self, origin: GizmoNormOrigin) -> Self {
        self.norm_origin = origin;
        self
    }

    /// Resolves `position_norm` into Hiraku bottom-left canvas percentages `[0..100]` (`.rel(x, y)`).
    pub fn resolved_rel_percent(&self) -> Option<[f32; 2]> {
        self.position_norm
            .map(|norm| norm_to_rel_percent(norm, self.norm_origin))
    }

    /// Resolves `position_norm` into centered Hiraku world coordinates `[wx, wy]` (`.pos(x, y)`).
    pub fn resolved_world_pos(&self) -> Option<[f32; 2]> {
        self.position_norm
            .map(|norm| norm_to_world_pos(norm, self.canvas_size, self.norm_origin))
    }
}

/// Desired 3D transform for `.stage.hson` anchor or camera preset write-back.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GizmoTransform3d {
    pub world_pos: Option<[f32; 3]>,
    pub world_rot_quat: Option<[f32; 4]>,
    pub world_scale: Option<[f32; 3]>,
}

impl GizmoTransform3d {
    pub fn with_pos(mut self, pos: [f32; 3]) -> Self {
        self.world_pos = Some(pos);
        self
    }

    pub fn with_rot_quat(mut self, quat_xyzw: [f32; 4]) -> Self {
        self.world_rot_quat = Some(quat_xyzw);
        self
    }

    pub fn with_euler_xyz_deg(mut self, deg: [f32; 3]) -> Self {
        let q = Quat::from_euler(
            EulerRot::XYZ,
            deg[0].to_radians(),
            deg[1].to_radians(),
            deg[2].to_radians(),
        );
        self.world_rot_quat = Some(q.to_array());
        self
    }

    pub fn with_scale(mut self, scale: [f32; 3]) -> Self {
        self.world_scale = Some(scale);
        self
    }
}

/// Named 3D target inside a `.stage.hson` descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageHsonTarget {
    Anchor { id: String },
    /// Camera preset name (`None` targets `defaultCamera` in the `.stage.hson`).
    Camera { id: Option<String> },
}

/// Why a gizmo edit could not rewrite an `.hks` statement directly in-place and fell back to a
/// standalone override snippet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GizmoFallbackReason {
    MissingProvenance,
    DocumentNotFound {
        script_path: String,
    },
    ParseError {
        script_path: String,
        message: String,
    },
    StatementNotFound {
        script_path: String,
        line: usize,
    },
    InHelperCall {
        script_path: String,
        line: usize,
    },
    InsideLoop {
        script_path: String,
        line: usize,
    },
    InsideMultiCallFunction {
        script_path: String,
        line: usize,
        fn_name: String,
    },
    TargetMismatch {
        expected: String,
        found: String,
    },
    DynamicArguments {
        method: String,
        expr: String,
    },
    UnsupportedStatement {
        description: String,
    },
}

impl fmt::Display for GizmoFallbackReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingProvenance => write!(f, "No source provenance available"),
            Self::DocumentNotFound { script_path } => {
                write!(f, "Script `{script_path}` is not loaded in project")
            }
            Self::ParseError {
                script_path,
                message,
            } => write!(f, "Syntax error in `{script_path}`: {message}"),
            Self::StatementNotFound { script_path, line } => {
                write!(f, "No matching statement at `{script_path}:{line}`")
            }
            Self::InHelperCall { script_path, line } => {
                write!(
                    f,
                    "Command at `{script_path}:{line}` ran inside a helper function call"
                )
            }
            Self::InsideLoop { script_path, line } => {
                write!(f, "Command at `{script_path}:{line}` is inside a loop")
            }
            Self::InsideMultiCallFunction {
                script_path,
                line,
                fn_name,
            } => write!(
                f,
                "Command at `{script_path}:{line}` is inside multi-caller function `{fn_name}`"
            ),
            Self::TargetMismatch { expected, found } => {
                write!(f, "Statement targets `{found}` instead of `{expected}`")
            }
            Self::DynamicArguments { method, expr } => {
                write!(f, "`.{method}({expr})` uses a dynamic expression")
            }
            Self::UnsupportedStatement { description } => write!(f, "{description}"),
        }
    }
}

/// Actionable write-back plan computed by [`analyze_gizmo_source`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GizmoWritebackPlan {
    /// Direct, lossless in-place CST/AST edit of a static `.hks` (or `.stage.hson`) statement.
    InPlaceEdit {
        script_path: String,
        /// 1-based line number of the edited statement.
        line: usize,
        /// Exact UTF-8 byte range in `script_path` to replace.
        replace_range: Range<usize>,
        /// Expected `EditorProject::content_revision` at commit time (`0` when analyzed against an
        /// un-flushed `ScriptEditorState` draft buffer prior to `flush_pending_edits`).
        expected_content_revision: u64,
        /// Exact original UTF-8 slice `&source[replace_range]` expected at commit time.
        expected_original_text: String,
        /// Full-document content digest of the analyzed source string.
        expected_source_digest: u64,
        /// Updated statement text to splice into `replace_range`.
        new_statement_text: String,
        /// Human-readable preview badge (`ch01.hks:18 · alice.at(.rel(62.5, 65))`).
        preview_label: String,
    },
    /// Safe fallback when provenance is missing, inside a helper/loop, or uses dynamic expressions.
    DynamicFallback {
        reason: GizmoFallbackReason,
        /// Valid standalone `.hks` override command ready for **Copy to Clipboard**.
        copy_snippet: String,
        /// `(script_path, after_line_1based, indented_override_line)` ready for
        /// **Insert Override Command** via [`insert_gizmo_override_command`].
        insert_line_after: Option<(String, usize, String)>,
    },
}

impl GizmoWritebackPlan {
    pub fn is_in_place(&self) -> bool {
        matches!(self, Self::InPlaceEdit { .. })
    }
}

// ---------------------------------------------------------------------------
// Coordinate & Clean Number Formatting Helpers
// ---------------------------------------------------------------------------

fn effective_canvas_f32(canvas_size: [u32; 2]) -> [f32; 2] {
    let w = if canvas_size[0] == 0 {
        DEFAULT_CANVAS_SIZE[0]
    } else {
        canvas_size[0] as f32
    };
    let h = if canvas_size[1] == 0 {
        DEFAULT_CANVAS_SIZE[1]
    } else {
        canvas_size[1] as f32
    };
    [w, h]
}

/// Converts normalized `[0..1]` coordinates into Hiraku `.rel(rx, ry)` bottom-left percentages `[0..100]`.
pub fn norm_to_rel_percent(norm: [f32; 2], origin: GizmoNormOrigin) -> [f32; 2] {
    match origin {
        GizmoNormOrigin::TopLeft => [norm[0] * 100.0, (1.0 - norm[1]) * 100.0],
        GizmoNormOrigin::BottomLeft => [norm[0] * 100.0, norm[1] * 100.0],
    }
}

/// Converts normalized `[0..1]` coordinates into centered Hiraku world coordinates `[wx, wy]` (`.pos(wx, wy)`).
pub fn norm_to_world_pos(
    norm: [f32; 2],
    canvas_size: [u32; 2],
    origin: GizmoNormOrigin,
) -> [f32; 2] {
    let [w, h] = effective_canvas_f32(canvas_size);
    match origin {
        GizmoNormOrigin::TopLeft => [(norm[0] - 0.5) * w, (0.5 - norm[1]) * h],
        GizmoNormOrigin::BottomLeft => [(norm[0] - 0.5) * w, (norm[1] - 0.5) * h],
    }
}

/// Converts centered Hiraku world coordinates `[wx, wy]` into normalized `[0..1]` coordinates.
pub fn world_pos_to_norm(
    world_xy: [f32; 2],
    canvas_size: [u32; 2],
    origin: GizmoNormOrigin,
) -> [f32; 2] {
    let [w, h] = effective_canvas_f32(canvas_size);
    match origin {
        GizmoNormOrigin::TopLeft => [world_xy[0] / w + 0.5, 0.5 - world_xy[1] / h],
        GizmoNormOrigin::BottomLeft => [world_xy[0] / w + 0.5, world_xy[1] / h + 0.5],
    }
}

/// Converts Hiraku `.rel(rx, ry)` bottom-left percentages `[0..100]` into normalized `[0..1]` coordinates.
pub fn rel_percent_to_norm(rel_xy: [f32; 2], origin: GizmoNormOrigin) -> [f32; 2] {
    match origin {
        GizmoNormOrigin::TopLeft => [rel_xy[0] / 100.0, 1.0 - rel_xy[1] / 100.0],
        GizmoNormOrigin::BottomLeft => [rel_xy[0] / 100.0, rel_xy[1] / 100.0],
    }
}

/// Converts a top-left screen-space pixel delta `[du_px, dv_px]` (`+Y` down) into stage world
/// offset pixels `[dx, dy]` (`+Y` up) for `Actor.offset(.pos(dx, dy))`.
pub fn screen_delta_to_stage_offset_px(delta_screen_px: [f32; 2]) -> [f32; 2] {
    [delta_screen_px[0], -delta_screen_px[1]]
}

/// Formats a coordinate number (`Point.rel` / `Point.pos` / HSON tuple component) rounded to
/// `decimals` places, stripping noisy float tails (`0.50000006` -> `0.5`, `50.00` -> `50`, `-0.0` -> `0`).
pub fn format_clean_coord(val: f32, decimals: usize) -> String {
    if !val.is_finite() {
        return "0".to_string();
    }
    let factor = 10f64.powi(decimals as i32);
    let mut rounded = ((val as f64) * factor).round() / factor;
    if rounded.abs() < 0.5 / factor {
        rounded = 0.0;
    }
    let raw = format!("{rounded:.decimals$}");
    if decimals == 0 {
        return if raw == "-0" { "0".to_string() } else { raw };
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Formats a `Float` scalar argument (`.scale(...)`, `.rotation(...)`) rounded to `decimals` places,
/// keeping at least `.0` when integral (`1.0`, `0.0`, `15.0`, `1.25`) so its type is unambiguous in every HKS position.
pub fn format_clean_float(val: f32, decimals: usize) -> String {
    if !val.is_finite() {
        return "0.0".to_string();
    }
    let decimals = decimals.max(1);
    let factor = 10f64.powi(decimals as i32);
    let mut rounded = ((val as f64) * factor).round() / factor;
    if rounded.abs() < 0.5 / factor {
        rounded = 0.0;
    }
    let raw = format!("{rounded:.decimals$}");
    let trimmed = raw.trim_end_matches('0');
    let out = if let Some(prefix) = trimmed.strip_suffix('.') {
        format!("{prefix}.0")
    } else {
        trimmed.to_string()
    };
    if out == "-0.0" {
        "0.0".to_string()
    } else {
        out
    }
}

fn format_point_rel(rel_xy: [f32; 2], qualified: bool) -> String {
    let x = format_clean_coord(rel_xy[0], 2);
    let y = format_clean_coord(rel_xy[1], 2);
    if qualified {
        format!("Point.rel({x}, {y})")
    } else {
        format!(".rel({x}, {y})")
    }
}

fn format_point_pos(world_xy: [f32; 2], qualified: bool) -> String {
    let x = format_clean_coord(world_xy[0], 2);
    let y = format_clean_coord(world_xy[1], 2);
    if qualified {
        format!("Point.pos({x}, {y})")
    } else {
        format!(".pos({x}, {y})")
    }
}

fn normalize_rel_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

/// Formats a copyable 3D `.hson` pose literal for preview-only 3D stage targets (such as 3D actors).
pub fn format_3d_placement_snippet(
    world_pos: [f32; 3],
    world_rot_quat: [f32; 4],
    world_scale: [f32; 3],
) -> String {
    let (rx, ry, rz) = Quat::from_array(world_rot_quat)
        .normalize()
        .to_euler(EulerRot::XYZ);
    let px = format_clean_coord(world_pos[0], 3);
    let py = format_clean_coord(world_pos[1], 3);
    let pz = format_clean_coord(world_pos[2], 3);
    let ex = format_clean_coord(rx.to_degrees(), 2);
    let ey = format_clean_coord(ry.to_degrees(), 2);
    let ez = format_clean_coord(rz.to_degrees(), 2);
    let sx = format_clean_coord(world_scale[0], 3);
    let sy = format_clean_coord(world_scale[1], 3);
    let sz = format_clean_coord(world_scale[2], 3);
    format!(
        ".{{ position: ({px}, {py}, {pz}), rotation: ({ex}, {ey}, {ez}), scale: ({sx}, {sy}, {sz}) }}"
    )
}

fn fast_hash_str(text: &str) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut hasher = foldhash::fast::FixedState::with_seed(0x4749_5A4D_4F5F_5742).build_hasher();
    text.len().hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

/// Strictly validates that `raw_path` is a safe, relative project asset path confined inside
/// `project.root` (rejecting empty/NUL strings, absolute paths, drive prefixes, `..` traversal,
/// and any symlink resolving outside `project.root`).
pub fn validate_project_rel_path(project: &EditorProject, raw_path: &str) -> Result<String, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(format!("Invalid empty or NUL project path `{raw_path}`"));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(format!(
            "Path `{raw_path}` must be relative to project root, not absolute"
        ));
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.as_bytes().get(1) == Some(&b':') {
        return Err(format!(
            "Path `{raw_path}` must not contain a drive prefix"
        ));
    }

    let mut clean_segments: Vec<&str> = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                return Err(format!(
                    "Path `{raw_path}` escapes project root via `..` traversal"
                ));
            }
            other => clean_segments.push(other),
        }
    }
    if clean_segments.is_empty() {
        return Err(format!("Invalid empty project path `{raw_path}`"));
    }
    let clean_rel = clean_segments.join("/");

    #[cfg(not(target_arch = "wasm32"))]
    if !project.root.as_os_str().is_empty() && project.root.exists() {
        let canon_root = std::fs::canonicalize(&project.root).map_err(|e| {
            format!(
                "Failed to canonicalize project root `{}`: {e}",
                project.root.display()
            )
        })?;
        let mut probe = project.root.clone();
        for seg in &clean_segments {
            probe.push(seg);
            if std::fs::symlink_metadata(&probe).is_ok() {
                let canon_probe = std::fs::canonicalize(&probe).map_err(|e| {
                    format!(
                        "Path `{clean_rel}` under project root contains an unresolvable symlink or entry: {e}"
                    )
                })?;
                if !canon_probe.starts_with(&canon_root) {
                    return Err(format!(
                        "Path `{clean_rel}` escapes project root (`{}` is outside `{}`)",
                        canon_probe.display(),
                        canon_root.display()
                    ));
                }
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    let _ = project;

    Ok(clean_rel)
}

// ---------------------------------------------------------------------------
// Line Offset Index
// ---------------------------------------------------------------------------

struct LineOffsets {
    line_starts: Vec<usize>,
    len: usize,
}

impl LineOffsets {
    fn new(source: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (idx, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self {
            line_starts,
            len: source.len(),
        }
    }

    fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Converts a UTF-8 byte offset into a 1-based line number.
    fn line_at(&self, byte_offset: usize) -> usize {
        let clamped = byte_offset.min(self.len);
        self.line_starts.partition_point(|&start| start <= clamped).max(1)
    }

    /// Returns the byte range of 1-based `line`, excluding trailing `\r`/`\n`.
    fn line_range(&self, source: &str, line_1based: usize) -> Range<usize> {
        let idx = line_1based
            .saturating_sub(1)
            .min(self.line_starts.len().saturating_sub(1));
        let start = self.line_starts[idx];
        let mut end = self
            .line_starts
            .get(idx + 1)
            .copied()
            .unwrap_or(self.len);
        while end > start && matches!(source.as_bytes()[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        start..end
    }

    fn leading_indent<'a>(&self, source: &'a str, line_1based: usize) -> &'a str {
        let range = self.line_range(source, line_1based);
        let slice = &source[range];
        let ws_bytes = slice
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        &slice[..ws_bytes]
    }
}

// ---------------------------------------------------------------------------
// AST / CST Static Analysis Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaticPointStyle {
    DotPos,
    QualifiedPos,
    DotRel,
    QualifiedRel,
    ActorSlot,
}

impl StaticPointStyle {
    fn format_position(self, transform: &GizmoTransform2d) -> Option<String> {
        let norm = transform.position_norm?;
        match self {
            Self::DotPos => Some(format_point_pos(
                norm_to_world_pos(norm, transform.canvas_size, transform.norm_origin),
                false,
            )),
            Self::QualifiedPos => Some(format_point_pos(
                norm_to_world_pos(norm, transform.canvas_size, transform.norm_origin),
                true,
            )),
            Self::DotRel | Self::ActorSlot => Some(format_point_rel(
                norm_to_rel_percent(norm, transform.norm_origin),
                false,
            )),
            Self::QualifiedRel => Some(format_point_rel(
                norm_to_rel_percent(norm, transform.norm_origin),
                true,
            )),
        }
    }
}

fn parse_static_number(expr: &Expr) -> Option<f64> {
    match &expr.kind {
        ExprKind::Integer(n) => Some(*n as f64),
        ExprKind::Number {
            value,
            unit: NumberUnit::Scalar,
        } => value.is_finite().then_some(*value),
        ExprKind::UnaryMinus(inner) => parse_static_number(inner).map(|v| -v),
        _ => None,
    }
}

fn parse_plain_string_literal(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::String {
            value,
            env,
            interpolations,
        } if env.is_empty() && interpolations.is_empty() => Some(value.as_str()),
        _ => None,
    }
}

fn parse_static_placement(
    expr: &Expr,
    allow_actor_slot: bool,
) -> Option<(StaticPointStyle, Option<[f64; 2]>)> {
    match &expr.kind {
        ExprKind::Symbol(sym)
            if allow_actor_slot && matches!(sym.as_str(), "left" | "center" | "right") =>
        {
            Some((StaticPointStyle::ActorSlot, None))
        }
        ExprKind::Member { object, name }
            if allow_actor_slot
                && matches!(&object.kind, ExprKind::Ident(owner) if owner == "ActorSlot")
                && matches!(name.as_str(), "left" | "center" | "right") =>
        {
            Some((StaticPointStyle::ActorSlot, None))
        }
        ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block: None,
        } if type_arguments.is_empty() && arguments.len() == 2 => {
            if arguments.iter().any(|a| a.label.is_some()) {
                return None;
            }
            let x = parse_static_number(&arguments[0].value)?;
            let y = parse_static_number(&arguments[1].value)?;
            let style = match &callee.kind {
                ExprKind::Symbol(sym) if sym == "pos" => StaticPointStyle::DotPos,
                ExprKind::Symbol(sym) if sym == "rel" => StaticPointStyle::DotRel,
                ExprKind::Member { object, name }
                    if matches!(&object.kind, ExprKind::Ident(owner) if owner == "Point")
                        && name == "pos" =>
                {
                    StaticPointStyle::QualifiedPos
                }
                ExprKind::Member { object, name }
                    if matches!(&object.kind, ExprKind::Ident(owner) if owner == "Point")
                        && name == "rel" =>
                {
                    StaticPointStyle::QualifiedRel
                }
                _ => return None,
            };
            Some((style, Some([x, y])))
        }
        _ => None,
    }
}

fn callee_dotted_name(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { object, name } => {
            let prefix = callee_dotted_name(object)?;
            Some(format!("{prefix}.{name}"))
        }
        _ => None,
    }
}

/// Resolves an `Actor`-producing expression (`char("alice")`, `alice`, `char("alice").alias("A")`,
/// `alice.clone("alice_2")`) to the runtime stage character ID it controls.
fn resolve_actor_expr_id(
    expr: &Expr,
    actor_env: &BTreeMap<String, String>,
) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(var) => actor_env.get(var).cloned(),
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } => {
            if matches!(&callee.kind, ExprKind::Ident(name) if name == "char")
                && arguments.len() == 1
            {
                return parse_plain_string_literal(&arguments[0].value).map(str::to_string);
            }
            if let ExprKind::Member { object, name } = &callee.kind {
                if name == "alias" && arguments.len() == 1 {
                    return resolve_actor_expr_id(object, actor_env);
                }
                if name == "clone" && arguments.len() == 1 {
                    return parse_plain_string_literal(&arguments[0].value).map(str::to_string);
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
std::thread_local! {
    static TEST_CACHE_DOC_PARSE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug)]
struct PerDocGizmoSummary {
    source_generation: u64,
    source_len: usize,
    source_hash: u64,
    globals: Vec<(String, String)>,
    fn_calls: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default)]
struct ProjectGizmoSummary {
    global_actors: BTreeMap<String, String>,
    fn_call_counts: BTreeMap<String, usize>,
}

struct CachedProjectGizmoEntry {
    root: PathBuf,
    last_fast_key: Option<(u64, usize, u64)>,
    per_doc: BTreeMap<String, PerDocGizmoSummary>,
    summary: Arc<ProjectGizmoSummary>,
}

const MAX_CACHED_PROJECTS: usize = 8;

/// Main-world ECS resource caching parsed project-wide `.hks` global actor bindings and
/// function call counts across Viewport Gizmo selections and drag frames without a global mutex.
#[derive(Resource, Default)]
pub struct ProjectGizmoCache {
    entries: Vec<CachedProjectGizmoEntry>,
}

fn summarize_single_hks_source(
    source: &str,
    source_generation: u64,
    source_hash: u64,
) -> PerDocGizmoSummary {
    #[cfg(test)]
    TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.set(c.get() + 1));

    let mut globals = Vec::new();
    let mut fn_calls = BTreeMap::new();
    if let Ok(program) = hiraku_script::parse_program(source) {
        let mut local_env = BTreeMap::new();
        for stmt in &program.statements {
            match stmt {
                Stmt::Let { name, value, .. } => {
                    if let Some(id) = resolve_actor_expr_id(value, &local_env) {
                        local_env.insert(name.clone(), id);
                    }
                }
                Stmt::Global {
                    name,
                    value: Some(value),
                    ..
                } => {
                    if let Some(id) = resolve_actor_expr_id(value, &local_env) {
                        local_env.insert(name.clone(), id.clone());
                        globals.push((name.clone(), id));
                    }
                }
                _ => {}
            }
        }
        count_function_calls_in_program(&program, &mut fn_calls);
    }
    PerDocGizmoSummary {
        source_generation,
        source_len: source.len(),
        source_hash,
        globals,
        fn_calls,
    }
}

fn build_merged_project_summary(
    per_doc: &BTreeMap<String, PerDocGizmoSummary>,
) -> ProjectGizmoSummary {
    let mut global_actors = BTreeMap::new();
    let mut fn_call_counts = BTreeMap::new();
    for doc_sum in per_doc.values() {
        for (name, id) in &doc_sum.globals {
            global_actors.entry(name.clone()).or_insert_with(|| id.clone());
        }
        for (fn_name, count) in &doc_sum.fn_calls {
            *fn_call_counts.entry(fn_name.clone()).or_insert(0) += *count;
        }
    }
    ProjectGizmoSummary {
        global_actors,
        fn_call_counts,
    }
}

fn documents_generation_fingerprint(project: &EditorProject) -> u64 {
    let mut acc = 0x9E37_79B9_7F4A_7C15u64;
    for doc in project.documents.values() {
        let content_digest = fast_hash_str(&doc.source);
        let mixed = doc
            .source_generation
            .wrapping_mul(0x517C_C1B7_2722_0A95)
            ^ (doc.source.len() as u64)
            ^ content_digest;
        acc = acc.rotate_left(7) ^ mixed;
    }
    acc
}

/// Returns cached project-wide `global let <var> = char("<id>")` bindings and function call counts,
/// re-parsing ONLY scripts whose `(source_generation, source_len, source_hash)` actually changed.
fn cached_project_gizmo_summary(
    cache: &mut ProjectGizmoCache,
    project: &EditorProject,
    live_override: Option<(&str, &str)>,
) -> Arc<ProjectGizmoSummary> {
    let fast_key = (
        project.content_revision,
        project.documents.len(),
        documents_generation_fingerprint(project),
    );
    let entries = &mut cache.entries;

    let idx = if let Some(pos) = entries.iter().position(|e| e.root == project.root) {
        pos
    } else {
        if entries.len() >= MAX_CACHED_PROJECTS {
            entries.remove(0);
        }
        entries.push(CachedProjectGizmoEntry {
            root: project.root.clone(),
            last_fast_key: None,
            per_doc: BTreeMap::new(),
            summary: Arc::new(ProjectGizmoSummary::default()),
        });
        entries.len() - 1
    };

    let entry = &mut entries[idx];
    if entry.last_fast_key != Some(fast_key) {
        let mut changed = entry.per_doc.len() != project.documents.len();
        entry
            .per_doc
            .retain(|path, _| project.documents.contains_key(path));

        for (path, doc) in &project.documents {
            let hash = fast_hash_str(&doc.source);
            let needs_reparse = match entry.per_doc.get(path) {
                None => true,
                Some(prev) => {
                    prev.source_generation != doc.source_generation
                        || prev.source_len != doc.source.len()
                        || prev.source_hash != hash
                }
            };
            if needs_reparse {
                let sum = summarize_single_hks_source(&doc.source, doc.source_generation, hash);
                entry.per_doc.insert(path.clone(), sum);
                changed = true;
            }
        }

        if changed || entry.last_fast_key.is_none() {
            entry.summary = Arc::new(build_merged_project_summary(&entry.per_doc));
        }
        entry.last_fast_key = Some(fast_key);
    }

    if let Some((ov_path, ov_source)) = live_override {
        let mut cloned_docs = entry.per_doc.clone();
        let ov_hash = fast_hash_str(ov_source);
        cloned_docs.insert(
            ov_path.to_string(),
            summarize_single_hks_source(ov_source, 0, ov_hash),
        );
        return Arc::new(build_merged_project_summary(&cloned_docs));
    }

    Arc::clone(&entry.summary)
}

/// Counts total call occurrences of local and global functions so we can statically detect
/// helper `fn` bodies that are called multiple times even if `in_helper_call` was not set.
fn count_function_calls_in_program(program: &Program, counts: &mut BTreeMap<String, usize>) {
    fn visit_expr(expr: &Expr, counts: &mut BTreeMap<String, usize>) {
        if let ExprKind::Call { callee, .. } = &expr.kind {
            match &callee.kind {
                ExprKind::Ident(name) => {
                    *counts.entry(name.clone()).or_insert(0) += 1;
                }
                ExprKind::Member { name, .. } => {
                    *counts.entry(name.clone()).or_insert(0) += 1;
                }
                _ => {}
            }
        }
        expr.visit_operands(|op| visit_expr(op, counts));
        visit_expr_blocks(expr, counts);
    }

    fn visit_expr_blocks(expr: &Expr, counts: &mut BTreeMap<String, usize>) {
        match &expr.kind {
            ExprKind::If {
                then_block,
                else_block,
                ..
            }
            | ExprKind::IfLet {
                then_block,
                else_block,
                ..
            } => {
                for s in &then_block.statements {
                    visit_stmt(s, counts);
                }
                if let Some(eb) = else_block {
                    for s in &eb.statements {
                        visit_stmt(s, counts);
                    }
                }
            }
            ExprKind::When { arms, .. } => {
                for arm in arms {
                    for s in &arm.body.statements {
                        visit_stmt(s, counts);
                    }
                }
            }
            ExprKind::Lambda { body, .. }
            | ExprKind::Block(body)
            | ExprKind::Call {
                trailing_block: Some(body),
                ..
            } => {
                for s in &body.statements {
                    visit_stmt(s, counts);
                }
            }
            _ => {}
        }
    }

    fn visit_stmt(stmt: &Stmt, counts: &mut BTreeMap<String, usize>) {
        stmt.visit_expressions(|e| visit_expr(e, counts));
        stmt.visit_blocks(|block, _| {
            for child in &block.statements {
                visit_stmt(child, counts);
            }
        });
    }

    for stmt in &program.statements {
        visit_stmt(stmt, counts);
    }
}

fn is_safe_story_block_callee(callee_name: &str) -> bool {
    matches!(callee_name, "choice" | "option" | "par" | "seq")
        || callee_name.starts_with("story.with")
        || callee_name.starts_with("scene.with")
        || callee_name.starts_with("audio.with")
}

// ---------------------------------------------------------------------------
// Located Statement Candidate
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LocatedStmt<'a> {
    stmt: &'a Stmt,
    span: Span,
    start_line: usize,
    end_line: usize,
    in_loop: bool,
    outer_loop_end_line: Option<usize>,
    enclosing_fn: Option<String>,
    actor_env: BTreeMap<String, String>,
}

struct WalkContext<'a> {
    line_offsets: &'a LineOffsets,
    global_actors: &'a BTreeMap<String, String>,
    in_loop: bool,
    outer_loop_end_line: Option<usize>,
    enclosing_fn: Option<String>,
}

fn collect_leaf_statements<'a>(
    stmts: &'a [Stmt],
    ctx: &WalkContext<'_>,
    actor_env: &mut BTreeMap<String, String>,
    out: &mut Vec<LocatedStmt<'a>>,
) {
    for stmt in stmts {
        let sp = statement_span(stmt);
        let start_line = ctx.line_offsets.line_at(sp.start);
        let end_byte = sp.end.saturating_sub(1).max(sp.start);
        let end_line = ctx.line_offsets.line_at(end_byte);

        match stmt {
            Stmt::While {
                condition: _,
                body,
                ..
            }
            | Stmt::WhileLet {
                clauses: _,
                body,
                ..
            } => {
                let loop_ctx = WalkContext {
                    line_offsets: ctx.line_offsets,
                    global_actors: ctx.global_actors,
                    in_loop: true,
                    outer_loop_end_line: Some(ctx.outer_loop_end_line.unwrap_or(end_line)),
                    enclosing_fn: ctx.enclosing_fn.clone(),
                };
                let mut inner_env = actor_env.clone();
                collect_leaf_statements(&body.statements, &loop_ctx, &mut inner_env, out);
            }
            Stmt::Function {
                name,
                parameters,
                body,
                ..
            } => {
                let fn_ctx = WalkContext {
                    line_offsets: ctx.line_offsets,
                    global_actors: ctx.global_actors,
                    in_loop: ctx.in_loop,
                    outer_loop_end_line: ctx.outer_loop_end_line,
                    enclosing_fn: Some(name.clone()),
                };
                let mut fn_env = actor_env.clone();
                bind_fn_actor_params(parameters, &mut fn_env);
                collect_leaf_statements(&body.statements, &fn_ctx, &mut fn_env, out);
            }
            Stmt::Let { name, value, .. } => {
                if let Some(actor_id) = resolve_actor_expr_id(value, actor_env) {
                    actor_env.insert(name.clone(), actor_id);
                }
                out.push(LocatedStmt {
                    stmt,
                    span: sp,
                    start_line,
                    end_line,
                    in_loop: ctx.in_loop,
                    outer_loop_end_line: ctx.outer_loop_end_line,
                    enclosing_fn: ctx.enclosing_fn.clone(),
                    actor_env: actor_env.clone(),
                });
                collect_expr_nested_blocks(value, ctx, actor_env, out);
            }
            Stmt::Global { name, value, .. } => {
                if let Some(val) = value
                    && let Some(actor_id) = resolve_actor_expr_id(val, actor_env)
                {
                    actor_env.insert(name.clone(), actor_id);
                }
                out.push(LocatedStmt {
                    stmt,
                    span: sp,
                    start_line,
                    end_line,
                    in_loop: ctx.in_loop,
                    outer_loop_end_line: ctx.outer_loop_end_line,
                    enclosing_fn: ctx.enclosing_fn.clone(),
                    actor_env: actor_env.clone(),
                });
            }
            Stmt::LetDestructure { names, .. } => {
                for (imported_name, _) in names {
                    if let Some(global_id) = ctx.global_actors.get(imported_name) {
                        actor_env.insert(imported_name.clone(), global_id.clone());
                    }
                }
                out.push(LocatedStmt {
                    stmt,
                    span: sp,
                    start_line,
                    end_line,
                    in_loop: ctx.in_loop,
                    outer_loop_end_line: ctx.outer_loop_end_line,
                    enclosing_fn: ctx.enclosing_fn.clone(),
                    actor_env: actor_env.clone(),
                });
            }
            Stmt::Assign { target, value, .. } => {
                if let ExprKind::Ident(var_name) = &target.kind
                    && let Some(actor_id) = resolve_actor_expr_id(value, actor_env)
                {
                    actor_env.insert(var_name.clone(), actor_id);
                }
                out.push(LocatedStmt {
                    stmt,
                    span: sp,
                    start_line,
                    end_line,
                    in_loop: ctx.in_loop,
                    outer_loop_end_line: ctx.outer_loop_end_line,
                    enclosing_fn: ctx.enclosing_fn.clone(),
                    actor_env: actor_env.clone(),
                });
            }
            Stmt::Expr(expr) => {
                if is_pure_container_expr(expr) {
                    collect_expr_nested_blocks(expr, ctx, actor_env, out);
                } else {
                    out.push(LocatedStmt {
                        stmt,
                        span: sp,
                        start_line,
                        end_line,
                        in_loop: ctx.in_loop,
                        outer_loop_end_line: ctx.outer_loop_end_line,
                        enclosing_fn: ctx.enclosing_fn.clone(),
                        actor_env: actor_env.clone(),
                    });
                    collect_expr_nested_blocks(expr, ctx, actor_env, out);
                }
            }
            _ => {
                out.push(LocatedStmt {
                    stmt,
                    span: sp,
                    start_line,
                    end_line,
                    in_loop: ctx.in_loop,
                    outer_loop_end_line: ctx.outer_loop_end_line,
                    enclosing_fn: ctx.enclosing_fn.clone(),
                    actor_env: actor_env.clone(),
                });
            }
        }
    }
}

fn bind_fn_actor_params(params: &[FunctionParameter], env: &mut BTreeMap<String, String>) {
    for p in params {
        // Function parameters of type `Actor` are dynamic unknown character handles; ensure any
        // outer binding with the same name is shadowed rather than misattributed to a static actor!
        env.remove(&p.name);
    }
}

fn is_pure_container_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::If { .. }
        | ExprKind::IfLet { .. }
        | ExprKind::When { .. }
        | ExprKind::Block(_) => true,
        ExprKind::Call {
            trailing_block: Some(_),
            ..
        } => true,
        _ => false,
    }
}

fn collect_expr_nested_blocks<'a>(
    expr: &'a Expr,
    ctx: &WalkContext<'_>,
    actor_env: &BTreeMap<String, String>,
    out: &mut Vec<LocatedStmt<'a>>,
) {
    match &expr.kind {
        ExprKind::If {
            then_block,
            else_block,
            ..
        } => {
            let mut then_env = actor_env.clone();
            collect_leaf_statements(&then_block.statements, ctx, &mut then_env, out);
            if let Some(eb) = else_block {
                let mut else_env = actor_env.clone();
                collect_leaf_statements(&eb.statements, ctx, &mut else_env, out);
            }
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            let mut then_env = actor_env.clone();
            for clause in clauses {
                if let hiraku_script::IfLetClause::Let { pattern, .. } = clause {
                    pattern.for_each_binding(|name, _, _| {
                        then_env.remove(name);
                    });
                }
            }
            collect_leaf_statements(&then_block.statements, ctx, &mut then_env, out);
            if let Some(eb) = else_block {
                let mut else_env = actor_env.clone();
                collect_leaf_statements(&eb.statements, ctx, &mut else_env, out);
            }
        }
        ExprKind::When { arms, .. } => {
            for arm in arms {
                let mut arm_env = actor_env.clone();
                arm.for_each_binding(|name, _, _| {
                    arm_env.remove(name);
                });
                collect_leaf_statements(&arm.body.statements, ctx, &mut arm_env, out);
            }
        }
        ExprKind::Block(block) => {
            let mut blk_env = actor_env.clone();
            collect_leaf_statements(&block.statements, ctx, &mut blk_env, out);
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            // Recurse into chained receiver blocks (e.g. `par { ... }.await()` or `option("A") { ... }`)
            collect_expr_nested_blocks(callee, ctx, actor_env, out);
            for arg in arguments {
                collect_expr_nested_blocks(&arg.value, ctx, actor_env, out);
            }
            if let Some(block) = trailing_block {
                let base_callee = root_callee_of_chain(callee);
                let safe_block = base_callee
                    .as_deref()
                    .is_some_and(is_safe_story_block_callee);
                let end_byte = expr.span.end.saturating_sub(1).max(expr.span.start);
                let end_line = ctx.line_offsets.line_at(end_byte);
                let sub_ctx = WalkContext {
                    line_offsets: ctx.line_offsets,
                    global_actors: ctx.global_actors,
                    in_loop: ctx.in_loop || !safe_block,
                    outer_loop_end_line: if ctx.in_loop || !safe_block {
                        Some(ctx.outer_loop_end_line.unwrap_or(end_line))
                    } else {
                        ctx.outer_loop_end_line
                    },
                    enclosing_fn: ctx.enclosing_fn.clone(),
                };
                let mut sub_env = actor_env.clone();
                collect_leaf_statements(&block.statements, &sub_ctx, &mut sub_env, out);
            }
        }
        ExprKind::Lambda { parameters, body } => {
            let end_byte = expr.span.end.saturating_sub(1).max(expr.span.start);
            let end_line = ctx.line_offsets.line_at(end_byte);
            let sub_ctx = WalkContext {
                line_offsets: ctx.line_offsets,
                global_actors: ctx.global_actors,
                in_loop: true,
                outer_loop_end_line: Some(ctx.outer_loop_end_line.unwrap_or(end_line)),
                enclosing_fn: ctx.enclosing_fn.clone(),
            };
            let mut sub_env = actor_env.clone();
            bind_fn_actor_params(parameters, &mut sub_env);
            collect_leaf_statements(&body.statements, &sub_ctx, &mut sub_env, out);
        }
        ExprKind::Member { object, .. } => {
            collect_expr_nested_blocks(object, ctx, actor_env, out);
        }
        _ => {}
    }
}

fn root_callee_of_chain(callee: &Expr) -> Option<String> {
    if let Some(dotted) = callee_dotted_name(callee) {
        return Some(dotted);
    }
    match &callee.kind {
        ExprKind::Member { object, .. } => root_callee_of_chain(object),
        ExprKind::Call { callee: inner, .. } => root_callee_of_chain(inner),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Fluent Builder Chain Decomposition & Classification
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ModifierLink<'a> {
    method: &'a str,
    arguments: &'a [Argument],
    /// Byte offset where `.method(...)` starts (right at `prev_object.span.end`, including any leading whitespace/newline before `.`).
    prefix_start: usize,
    /// Byte offset right at the `.` token (excluding leading whitespace/newline).
    dot_offset: usize,
    /// Byte offset where `.method(...)` ends (`call.span.end`).
    call_end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChainDomain {
    Actor,
    PictureShow,
    PictureTransform,
    PictureMove,
}

#[derive(Clone, Debug)]
struct ParsedBuilderChain<'a> {
    domain: ChainDomain,
    target_desc: GizmoWritebackTarget,
    chain_span: Span,
    root_args: &'a [Argument],
    modifiers: Vec<ModifierLink<'a>>,
}

/// Extracts the editable fluent chain expression from a leaf statement, if any.
fn extract_chain_expr_from_stmt<'a>(
    stmt: &'a Stmt,
    actor_env: &BTreeMap<String, String>,
) -> Result<&'a Expr, GizmoFallbackReason> {
    match stmt {
        Stmt::Expr(expr) => {
            if let ExprKind::Binary {
                left,
                op: BinaryOp::Colon,
                ..
            } = &expr.kind
            {
                // `char("alice").pose("smile").at(.center): "Hello"` -> `left` is an ActorBuilder chain!
                // Bare `alice: "Hello"` or `char("alice"): "Hello"` is pure dialogue (`Actor: Colon`), not a placement builder.
                if is_actor_builder_chain(left, actor_env) {
                    return Ok(left);
                }
                return Err(GizmoFallbackReason::UnsupportedStatement {
                    description: "Dialogue line does not carry an ActorBuilder modifier chain"
                        .to_string(),
                });
            }
            Ok(expr)
        }
        Stmt::Let {
            mutable: false,
            value,
            ..
        } => {
            // Guard: NEVER rewrite `let alice = char("alice")` / `alias` / `clone` cast declarations!
            if resolve_actor_expr_id(value, actor_env).is_some() {
                return Err(GizmoFallbackReason::UnsupportedStatement {
                    description: "Cast handle declaration (`let actor = char(...)`) cannot be mutated into an ActorBuilder"
                        .to_string(),
                });
            }
            Ok(value)
        }
        _ => Err(GizmoFallbackReason::UnsupportedStatement {
            description: "Statement is not a direct stage command".to_string(),
        }),
    }
}

fn is_actor_builder_chain(expr: &Expr, actor_env: &BTreeMap<String, String>) -> bool {
    let ExprKind::Call {
        callee,
        trailing_block: None,
        ..
    } = &expr.kind
    else {
        return false;
    };
    if resolve_actor_expr_id(expr, actor_env).is_some() {
        // Bare `char("alice")`, `.alias(...)`, or `.clone(...)` produces `Actor`, not `ActorBuilder`.
        return false;
    }
    let ExprKind::Member { object, name } = &callee.kind else {
        return false;
    };
    if matches!(name.as_str(), "voice" | "startJitter") {
        return false;
    }
    resolve_actor_expr_id(object, actor_env).is_some() || is_actor_builder_chain(object, actor_env)
}

fn parse_builder_chain<'a>(
    source: &str,
    chain_expr: &'a Expr,
    actor_env: &BTreeMap<String, String>,
    expected_target: &GizmoWritebackTarget,
) -> Result<ParsedBuilderChain<'a>, GizmoFallbackReason> {
    let mut rev_mods: Vec<ModifierLink<'a>> = Vec::new();
    let mut cur = chain_expr;

    loop {
        // Stop unwrapping if `cur` itself is an `Actor`-producing root (`char("alice")`, `alice.alias(...)`, `alice.clone(...)`).
        if let Some(actor_id) = resolve_actor_expr_id(cur, actor_env) {
            let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
            validate_actor_modifiers(&modifiers)?;
            return Ok(ParsedBuilderChain {
                domain: ChainDomain::Actor,
                target_desc: GizmoWritebackTarget::Character { id: actor_id },
                chain_span: chain_expr.span,
                root_args: &[],
                modifiers,
            });
        }

        let ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block,
        } = &cur.kind
        else {
            break;
        };
        if trailing_block.is_some() || !type_arguments.is_empty() {
            return Err(GizmoFallbackReason::UnsupportedStatement {
                description: "Block or generic call cannot be edited as a 2D stage builder"
                    .to_string(),
            });
        }

        if let Some(dotted) = callee_dotted_name(callee) {
            match dotted.as_str() {
                "char" => {
                    if arguments.len() != 1 {
                        return Err(GizmoFallbackReason::UnsupportedStatement {
                            description: "Invalid `char(...)` arity".to_string(),
                        });
                    }
                    let Some(id) = parse_plain_string_literal(&arguments[0].value) else {
                        let raw = slice_span(source, arguments[0].value.span);
                        return Err(GizmoFallbackReason::DynamicArguments {
                            method: "char".to_string(),
                            expr: raw.to_string(),
                        });
                    };
                    let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
                    validate_actor_modifiers(&modifiers)?;
                    return Ok(ParsedBuilderChain {
                        domain: ChainDomain::Actor,
                        target_desc: GizmoWritebackTarget::Character { id: id.to_string() },
                        chain_span: chain_expr.span,
                        root_args: arguments,
                        modifiers,
                    });
                }
                "bg" => {
                    if arguments.len() != 1 {
                        return Err(GizmoFallbackReason::UnsupportedStatement {
                            description: "Invalid `bg(...)` arity".to_string(),
                        });
                    }
                    let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
                    validate_picture_modifiers(ChainDomain::PictureShow, &modifiers)?;
                    return Ok(ParsedBuilderChain {
                        domain: ChainDomain::PictureShow,
                        target_desc: GizmoWritebackTarget::Background,
                        chain_span: chain_expr.span,
                        root_args: arguments,
                        modifiers,
                    });
                }
                "cg" => {
                    if arguments.len() != 1 {
                        return Err(GizmoFallbackReason::UnsupportedStatement {
                            description: "Invalid `cg(...)` arity".to_string(),
                        });
                    }
                    let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
                    validate_picture_modifiers(ChainDomain::PictureShow, &modifiers)?;
                    return Ok(ParsedBuilderChain {
                        domain: ChainDomain::PictureShow,
                        target_desc: GizmoWritebackTarget::Picture {
                            id: "Stills".to_string(),
                        },
                        chain_span: chain_expr.span,
                        root_args: arguments,
                        modifiers,
                    });
                }
                "scene.picture" | "scene.video" => {
                    if arguments.len() != 2 {
                        return Err(GizmoFallbackReason::UnsupportedStatement {
                            description: format!("Invalid `{dotted}(...)` arity"),
                        });
                    }
                    let Some(id) = parse_plain_string_literal(&arguments[0].value) else {
                        let raw = slice_span(source, arguments[0].value.span);
                        return Err(GizmoFallbackReason::DynamicArguments {
                            method: dotted,
                            expr: raw.to_string(),
                        });
                    };
                    let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
                    validate_picture_modifiers(ChainDomain::PictureShow, &modifiers)?;
                    let target_desc = if id == "Backgrounds"
                        && matches!(expected_target, GizmoWritebackTarget::Background)
                    {
                        GizmoWritebackTarget::Background
                    } else {
                        GizmoWritebackTarget::Picture { id: id.to_string() }
                    };
                    return Ok(ParsedBuilderChain {
                        domain: ChainDomain::PictureShow,
                        target_desc,
                        chain_span: chain_expr.span,
                        root_args: arguments,
                        modifiers,
                    });
                }
                "scene.transformPicture" => {
                    if arguments.len() != 1 {
                        return Err(GizmoFallbackReason::UnsupportedStatement {
                            description: "Invalid `scene.transformPicture(...)` arity".to_string(),
                        });
                    }
                    let Some(id) = parse_plain_string_literal(&arguments[0].value) else {
                        let raw = slice_span(source, arguments[0].value.span);
                        return Err(GizmoFallbackReason::DynamicArguments {
                            method: dotted,
                            expr: raw.to_string(),
                        });
                    };
                    let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
                    validate_picture_modifiers(ChainDomain::PictureTransform, &modifiers)?;
                    let target_desc = if id == "Backgrounds"
                        && matches!(expected_target, GizmoWritebackTarget::Background)
                    {
                        GizmoWritebackTarget::Background
                    } else {
                        GizmoWritebackTarget::Picture { id: id.to_string() }
                    };
                    return Ok(ParsedBuilderChain {
                        domain: ChainDomain::PictureTransform,
                        target_desc,
                        chain_span: chain_expr.span,
                        root_args: arguments,
                        modifiers,
                    });
                }
                "scene.movePicture" => {
                    if arguments.len() != 3 {
                        return Err(GizmoFallbackReason::UnsupportedStatement {
                            description: "Invalid `scene.movePicture(...)` arity".to_string(),
                        });
                    }
                    let Some(id) = parse_plain_string_literal(&arguments[0].value) else {
                        let raw = slice_span(source, arguments[0].value.span);
                        return Err(GizmoFallbackReason::DynamicArguments {
                            method: dotted,
                            expr: raw.to_string(),
                        });
                    };
                    let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
                    validate_picture_modifiers(ChainDomain::PictureMove, &modifiers)?;
                    let target_desc = if id == "Backgrounds"
                        && matches!(expected_target, GizmoWritebackTarget::Background)
                    {
                        GizmoWritebackTarget::Background
                    } else {
                        GizmoWritebackTarget::Picture { id: id.to_string() }
                    };
                    return Ok(ParsedBuilderChain {
                        domain: ChainDomain::PictureMove,
                        target_desc,
                        chain_span: chain_expr.span,
                        root_args: arguments,
                        modifiers,
                    });
                }
                other if story_fluent_schema().constructor(other).is_some() => {
                    return Err(GizmoFallbackReason::UnsupportedStatement {
                        description: format!(
                            "`{other}(...)` does not support 2D placement/scale/rotation modifiers"
                        ),
                    });
                }
                _ => {}
            }
        }

        if let ExprKind::Member { object, name } = &callee.kind {
            let prefix_start = object.span.end;
            let between = slice_range(source, prefix_start..cur.span.end);
            let dot_rel = between.find('.').unwrap_or(0);
            rev_mods.push(ModifierLink {
                method: name.as_str(),
                arguments,
                prefix_start,
                dot_offset: prefix_start + dot_rel,
                call_end: cur.span.end,
            });
            cur = object;
        } else {
            return Err(GizmoFallbackReason::UnsupportedStatement {
                description: format!(
                    "Call `{}` is not a supported stage builder chain",
                    slice_span(source, chain_expr.span).trim()
                ),
            });
        }
    }

    // Fallback when root is an identifier not locally declared via `let`, e.g. an imported Actor handle
    if let ExprKind::Ident(var_name) = &cur.kind
        && !rev_mods.is_empty()
    {
        let modifiers: Vec<ModifierLink<'a>> = rev_mods.into_iter().rev().collect();
        if validate_actor_modifiers(&modifiers).is_ok() {
            let inferred_id = match expected_target {
                GizmoWritebackTarget::Character { id } if var_name == id => id.clone(),
                _ => var_name.clone(),
            };
            return Ok(ParsedBuilderChain {
                domain: ChainDomain::Actor,
                target_desc: GizmoWritebackTarget::Character { id: inferred_id },
                chain_span: chain_expr.span,
                root_args: &[],
                modifiers,
            });
        }
    }

    Err(GizmoFallbackReason::UnsupportedStatement {
        description: format!(
            "Statement `{}` is not a direct actor, picture, or background builder",
            slice_span(source, chain_expr.span).trim()
        ),
    })
}

fn validate_actor_modifiers(modifiers: &[ModifierLink<'_>]) -> Result<(), GizmoFallbackReason> {
    let schema = story_fluent_schema();
    let mut cur_ty = "ActorBuilder";
    for m in modifiers {
        if matches!(m.method, "voice" | "startJitter") {
            return Err(GizmoFallbackReason::UnsupportedStatement {
                description: format!("`Actor.{}` does not produce an `ActorBuilder`", m.method),
            });
        }
        if let Some(builder) = schema.builder(cur_ty)
            && let Some(ms) = builder.methods.iter().find(|entry| entry.name == m.method)
        {
            cur_ty = ms.return_type.as_str();
        } else if matches!(m.method, "commit" | "await") {
            cur_ty = "Unit";
        } else {
            return Err(GizmoFallbackReason::UnsupportedStatement {
                description: format!("Unsupported modifier `.{}(...)` on `{cur_ty}`", m.method),
            });
        }
    }
    Ok(())
}

fn validate_picture_modifiers(
    domain: ChainDomain,
    modifiers: &[ModifierLink<'_>],
) -> Result<(), GizmoFallbackReason> {
    let schema = story_fluent_schema();
    let mut cur_ty = match domain {
        ChainDomain::PictureShow => "PictureShowBuilder",
        ChainDomain::PictureTransform | ChainDomain::PictureMove => "PictureTransformBuilder",
        ChainDomain::Actor => "ActorBuilder",
    };
    for m in modifiers {
        if m.method == "looped" && cur_ty == "PictureShowBuilder" {
            // `scene.video(...).looped(true)` returns `PictureShowBuilder`.
            continue;
        }
        if let Some(builder) = schema.builder(cur_ty)
            && let Some(ms) = builder.methods.iter().find(|entry| entry.name == m.method)
        {
            cur_ty = ms.return_type.as_str();
        } else if matches!(m.method, "commit" | "await") {
            cur_ty = "Unit";
        } else {
            return Err(GizmoFallbackReason::UnsupportedStatement {
                description: format!("Unsupported modifier `.{}(...)` on `{cur_ty}`", m.method),
            });
        }
    }
    Ok(())
}

fn targets_match(expected: &GizmoWritebackTarget, actual: &GizmoWritebackTarget) -> bool {
    match (expected, actual) {
        (GizmoWritebackTarget::Background, GizmoWritebackTarget::Background) => true,
        (
            GizmoWritebackTarget::Background,
            GizmoWritebackTarget::Picture { id },
        ) if id == "Backgrounds" => true,
        (
            GizmoWritebackTarget::Picture { id },
            GizmoWritebackTarget::Background,
        ) if id == "Backgrounds" => true,
        (
            GizmoWritebackTarget::Character { id: a },
            GizmoWritebackTarget::Character { id: b },
        ) => a == b,
        (
            GizmoWritebackTarget::Picture { id: a },
            GizmoWritebackTarget::Picture { id: b },
        ) => a == b,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Surgical Span Rewriting for Direct Static Builders
// ---------------------------------------------------------------------------

fn is_trailing_terminal_or_timing_modifier(method: &str) -> bool {
    matches!(
        method,
        "show" | "hide" | "time" | "easing" | "transition" | "dissolve" | "commit" | "await"
    )
}

fn find_fluent_insertion_point(
    source: &str,
    chain: &ParsedBuilderChain<'_>,
) -> (usize, String) {
    let mut split_idx = chain.modifiers.len();
    while split_idx > 0
        && is_trailing_terminal_or_timing_modifier(chain.modifiers[split_idx - 1].method)
    {
        split_idx -= 1;
    }
    if split_idx < chain.modifiers.len() {
        let link = &chain.modifiers[split_idx];
        // Preserve multi-line fluent separator (e.g. `\n    `) when inserting before a wrapped `.show()`!
        let sep = slice_range(source, link.prefix_start..link.dot_offset).to_string();
        (link.prefix_start, sep)
    } else {
        // Appending at the end of the chain: mirror multi-line separator if the existing chain wraps lines.
        let sep = chain
            .modifiers
            .last()
            .map(|last| slice_range(source, last.prefix_start..last.dot_offset))
            .filter(|s| s.contains('\n'))
            .unwrap_or("")
            .to_string();
        (chain.chain_span.end, sep)
    }
}

/// Fold `offset_px` into a picture's effective target transform (since `Picture*Builder` uses `.at(...)`,
/// whereas only `Actor` / `ActorBuilder` supports `.offset(.pos(dx, dy))`).
fn effective_picture_transform(
    transform: &GizmoTransform2d,
    existing_rel: Option<[f64; 2]>,
) -> GizmoTransform2d {
    let Some([dx, dy]) = transform.offset_px else {
        return *transform;
    };
    if dx.abs() < 1e-2 && dy.abs() < 1e-2 {
        return *transform;
    }
    let [w, h] = effective_canvas_f32(transform.canvas_size);
    let d_rel_x = (dx / w) * 100.0;
    let d_rel_y = (dy / h) * 100.0;
    let base_rel = transform
        .resolved_rel_percent()
        .or_else(|| existing_rel.map(|[rx, ry]| [rx as f32, ry as f32]))
        .unwrap_or([50.0, 50.0]);
    let mut adjusted = *transform;
    adjusted.position_norm = Some([
        (base_rel[0] + d_rel_x) / 100.0,
        (base_rel[1] + d_rel_y) / 100.0,
    ]);
    adjusted.norm_origin = GizmoNormOrigin::BottomLeft;
    adjusted.offset_px = None;
    adjusted
}

fn rewrite_static_builder_chain(
    source: &str,
    chain: &ParsedBuilderChain<'_>,
    desired: &GizmoTransform2d,
) -> Result<String, GizmoFallbackReason> {
    let allow_slot = chain.domain == ChainDomain::Actor;

    // 1. Validate that ALL existing transform arguments on this chain are static literals.
    let mut last_at: Option<(usize, StaticPointStyle, Option<[f64; 2]>)> = None;
    let mut last_offset: Option<(usize, StaticPointStyle)> = None;
    let mut last_scale: Option<usize> = None;
    let mut last_scale_axes: Option<usize> = None;
    let mut last_rotation: Option<usize> = None;
    let mut last_x: Option<(usize, f64)> = None;
    let mut last_y: Option<(usize, f64)> = None;
    let mut last_frame: Option<(usize, [f64; 5])> = None;

    if chain.domain == ChainDomain::PictureMove {
        // `scene.movePicture("id", x, y)`
        for arg_idx in [1usize, 2usize] {
            if parse_static_number(&chain.root_args[arg_idx].value).is_none() {
                return Err(GizmoFallbackReason::DynamicArguments {
                    method: "scene.movePicture".to_string(),
                    expr: slice_span(source, chain.root_args[arg_idx].value.span).to_string(),
                });
            }
        }
    }

    for (idx, m) in chain.modifiers.iter().enumerate() {
        match m.method {
            "at" => {
                if m.arguments.len() != 1 {
                    return Err(GizmoFallbackReason::UnsupportedStatement {
                        description: "Invalid `.at(...)` arity".to_string(),
                    });
                }
                let Some((style, coords)) =
                    parse_static_placement(&m.arguments[0].value, allow_slot)
                else {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "at".to_string(),
                        expr: slice_span(source, m.arguments[0].value.span).to_string(),
                    });
                };
                last_at = Some((idx, style, coords));
            }
            "offset" if chain.domain == ChainDomain::Actor => {
                if m.arguments.len() != 1 {
                    return Err(GizmoFallbackReason::UnsupportedStatement {
                        description: "Invalid `.offset(...)` arity".to_string(),
                    });
                }
                let Some((style, _)) = parse_static_placement(&m.arguments[0].value, false) else {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "offset".to_string(),
                        expr: slice_span(source, m.arguments[0].value.span).to_string(),
                    });
                };
                if !matches!(
                    style,
                    StaticPointStyle::DotPos | StaticPointStyle::QualifiedPos
                ) {
                    return Err(GizmoFallbackReason::UnsupportedStatement {
                        description: "`Actor.offset` requires `.pos(x, y)` coordinates".to_string(),
                    });
                }
                last_offset = Some((idx, style));
            }
            "scale" => {
                if m.arguments.len() != 1 || parse_static_number(&m.arguments[0].value).is_none() {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "scale".to_string(),
                        expr: m
                            .arguments
                            .first()
                            .map(|a| slice_span(source, a.value.span).to_string())
                            .unwrap_or_default(),
                    });
                }
                last_scale = Some(idx);
            }
            "scaleAxes" if chain.domain != ChainDomain::Actor => {
                if m.arguments.len() != 2
                    || parse_static_number(&m.arguments[0].value).is_none()
                    || parse_static_number(&m.arguments[1].value).is_none()
                {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "scaleAxes".to_string(),
                        expr: m
                            .arguments
                            .iter()
                            .map(|a| slice_span(source, a.value.span))
                            .collect::<Vec<_>>()
                            .join(", "),
                    });
                }
                last_scale_axes = Some(idx);
            }
            "rotation" => {
                if m.arguments.len() != 1 || parse_static_number(&m.arguments[0].value).is_none() {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "rotation".to_string(),
                        expr: m
                            .arguments
                            .first()
                            .map(|a| slice_span(source, a.value.span).to_string())
                            .unwrap_or_default(),
                    });
                }
                last_rotation = Some(idx);
            }
            "x" if chain.domain != ChainDomain::Actor => {
                let Some(val) = m
                    .arguments
                    .first()
                    .filter(|_| m.arguments.len() == 1)
                    .and_then(|a| parse_static_number(&a.value))
                else {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "x".to_string(),
                        expr: m
                            .arguments
                            .first()
                            .map(|a| slice_span(source, a.value.span).to_string())
                            .unwrap_or_default(),
                    });
                };
                last_x = Some((idx, val));
            }
            "y" if chain.domain != ChainDomain::Actor => {
                let Some(val) = m
                    .arguments
                    .first()
                    .filter(|_| m.arguments.len() == 1)
                    .and_then(|a| parse_static_number(&a.value))
                else {
                    return Err(GizmoFallbackReason::DynamicArguments {
                        method: "y".to_string(),
                        expr: m
                            .arguments
                            .first()
                            .map(|a| slice_span(source, a.value.span).to_string())
                            .unwrap_or_default(),
                    });
                };
                last_y = Some((idx, val));
            }
            "frame" if chain.domain == ChainDomain::PictureShow => {
                if m.arguments.len() != 5 {
                    return Err(GizmoFallbackReason::UnsupportedStatement {
                        description: "Invalid `.frame(...)` arity".to_string(),
                    });
                }
                let mut vals = [0.0f64; 5];
                for (i, arg) in m.arguments.iter().enumerate() {
                    let Some(v) = parse_static_number(&arg.value) else {
                        return Err(GizmoFallbackReason::DynamicArguments {
                            method: "frame".to_string(),
                            expr: slice_span(source, arg.value.span).to_string(),
                        });
                    };
                    vals[i] = v;
                }
                last_frame = Some((idx, vals));
            }
            _ => {}
        }
    }

    let existing_rel_hint = if chain.domain != ChainDomain::Actor {
        if let Some((_, style, Some([cx, cy]))) = last_at {
            match style {
                StaticPointStyle::DotRel | StaticPointStyle::QualifiedRel => Some([cx, cy]),
                StaticPointStyle::DotPos | StaticPointStyle::QualifiedPos => {
                    let [w, h] = effective_canvas_f32(desired.canvas_size);
                    Some([
                        (cx / f64::from(w) + 0.5) * 100.0,
                        (cy / f64::from(h) + 0.5) * 100.0,
                    ])
                }
                StaticPointStyle::ActorSlot => None,
            }
        } else if let Some((_, vals)) = last_frame {
            Some([vals[0], vals[1]])
        } else if last_x.is_some() || last_y.is_some() {
            Some([
                last_x.map_or(50.0, |(_, v)| v),
                last_y.map_or(50.0, |(_, v)| v),
            ])
        } else if chain.domain == ChainDomain::PictureMove {
            Some([
                parse_static_number(&chain.root_args[1].value).unwrap_or(50.0),
                parse_static_number(&chain.root_args[2].value).unwrap_or(50.0),
            ])
        } else {
            None
        }
    } else {
        None
    };

    let eff = if chain.domain == ChainDomain::Actor {
        *desired
    } else {
        effective_picture_transform(desired, existing_rel_hint)
    };

    // 2. Collect non-overlapping byte-range edits inside `source` (within `chain.chain_span`).
    let mut patches: Vec<(Range<usize>, String)> = Vec::new();
    let mut new_modifiers: Vec<String> = Vec::new();

    // --- Position ---
    if let Some([rx, ry]) = eff.resolved_rel_percent() {
        if let Some((mod_idx, style, _)) = last_at {
            if let Some(formatted) = style.format_position(&eff) {
                let arg_span = chain.modifiers[mod_idx].arguments[0].value.span;
                patches.push((arg_span.range(), formatted));
            }
        } else if let Some((mod_idx, _)) = last_frame {
            let args = chain.modifiers[mod_idx].arguments;
            patches.push((args[0].value.span.range(), format_clean_coord(rx, 2)));
            patches.push((args[1].value.span.range(), format_clean_coord(ry, 2)));
        } else if chain.domain == ChainDomain::PictureMove {
            patches.push((
                chain.root_args[1].value.span.range(),
                format_clean_coord(rx, 2),
            ));
            patches.push((
                chain.root_args[2].value.span.range(),
                format_clean_coord(ry, 2),
            ));
        } else if last_x.is_some() || last_y.is_some() {
            let rx_str = format_clean_coord(rx, 2);
            let ry_str = format_clean_coord(ry, 2);
            match (last_x, last_y) {
                (Some((xi, _)), Some((yi, _))) => {
                    patches.push((chain.modifiers[xi].arguments[0].value.span.range(), rx_str));
                    patches.push((chain.modifiers[yi].arguments[0].value.span.range(), ry_str));
                }
                (Some((xi, _)), None) => {
                    patches.push((chain.modifiers[xi].arguments[0].value.span.range(), rx_str));
                    let end = chain.modifiers[xi].call_end;
                    patches.push((end..end, format!(".y({ry_str})")));
                }
                (None, Some((yi, _))) => {
                    let start = chain.modifiers[yi].prefix_start;
                    patches.push((start..start, format!(".x({rx_str})")));
                    patches.push((chain.modifiers[yi].arguments[0].value.span.range(), ry_str));
                }
                (None, None) => unreachable!(),
            }
        } else {
            new_modifiers.push(format!(".at({})", format_point_rel([rx, ry], false)));
        }
    }

    // --- Offset (Actor only) ---
    if chain.domain == ChainDomain::Actor
        && let Some([dx, dy]) = eff.offset_px
    {
        if let Some((mod_idx, style)) = last_offset {
            let qualified = style == StaticPointStyle::QualifiedPos;
            let arg_span = chain.modifiers[mod_idx].arguments[0].value.span;
            patches.push((arg_span.range(), format_point_pos([dx, dy], qualified)));
        } else if dx.abs() >= 1e-2 || dy.abs() >= 1e-2 {
            new_modifiers.push(format!(".offset({})", format_point_pos([dx, dy], false)));
        }
    }

    // --- Scale ---
    if let Some(raw_scale) = eff.scale {
        let clamped_scale = raw_scale.max(0.001);
        let scale_str = format_clean_float(clamped_scale, 3);
        if let Some(mod_idx) = last_scale {
            let arg_span = chain.modifiers[mod_idx].arguments[0].value.span;
            patches.push((arg_span.range(), scale_str));
        } else if let Some(mod_idx) = last_scale_axes {
            let args = chain.modifiers[mod_idx].arguments;
            patches.push((args[0].value.span.range(), scale_str.clone()));
            patches.push((args[1].value.span.range(), scale_str));
        } else if let Some((mod_idx, _)) = last_frame
            && last_scale.is_none()
        {
            let arg_span = chain.modifiers[mod_idx].arguments[2].value.span;
            patches.push((arg_span.range(), scale_str));
        } else if (clamped_scale - 1.0).abs() >= 1e-4 {
            new_modifiers.push(format!(".scale({scale_str})"));
        }
    }

    // --- Rotation ---
    if let Some(rot_deg) = eff.rotation_deg {
        let rot_str = format_clean_float(rot_deg, 2);
        if let Some(mod_idx) = last_rotation {
            let arg_span = chain.modifiers[mod_idx].arguments[0].value.span;
            patches.push((arg_span.range(), rot_str));
        } else if let Some((mod_idx, _)) = last_frame
            && last_rotation.is_none()
        {
            let arg_span = chain.modifiers[mod_idx].arguments[3].value.span;
            patches.push((arg_span.range(), rot_str));
        } else if rot_deg.abs() >= 1e-3 {
            new_modifiers.push(format!(".rotation({rot_str})"));
        }
    }

    if !new_modifiers.is_empty() {
        let (insert_offset, sep) = find_fluent_insertion_point(source, chain);
        let mut combined = String::new();
        for m in new_modifiers {
            combined.push_str(&sep);
            combined.push_str(&m);
        }
        patches.push((insert_offset..insert_offset, combined));
    }

    Ok(apply_relative_patches(
        source,
        chain.chain_span.range(),
        patches,
    ))
}

fn apply_relative_patches(
    source: &str,
    outer: Range<usize>,
    mut patches: Vec<(Range<usize>, String)>,
) -> String {
    if patches.is_empty() {
        return source[outer].to_string();
    }
    patches.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(
        (outer.end - outer.start) + patches.iter().map(|(_, s)| s.len()).sum::<usize>(),
    );
    let mut cursor = outer.start;
    for (range, replacement) in patches {
        let s = range.start.clamp(cursor, outer.end);
        let e = range.end.clamp(s, outer.end);
        out.push_str(&source[cursor..s]);
        out.push_str(&replacement);
        cursor = e;
    }
    out.push_str(&source[cursor..outer.end]);
    out
}

fn slice_span(source: &str, span: Span) -> &str {
    slice_range(source, span.range())
}

fn slice_range(source: &str, range: Range<usize>) -> &str {
    let s = range.start.min(source.len());
    let e = range.end.min(source.len()).max(s);
    &source[s..e]
}

// ---------------------------------------------------------------------------
// Standalone Override Snippet Builder (`DynamicFallback`)
// ---------------------------------------------------------------------------

/// Builds a 100% valid standalone `.hks` override command for `target` and `desired`
/// (used for **Copy to Clipboard** and **Insert Override Command**).
pub fn build_standalone_override_snippet(
    target: &GizmoWritebackTarget,
    actor_binding_in_scope: Option<&str>,
    desired: &GizmoTransform2d,
) -> String {
    match target {
        GizmoWritebackTarget::Character { id } => {
            let receiver = match actor_binding_in_scope {
                Some(var) if is_valid_hks_ident(var) => var.to_string(),
                _ => format!("char(\"{}\")", escape_hks_string(id)),
            };
            let mut mods = Vec::new();
            if let Some(rel) = desired.resolved_rel_percent() {
                mods.push(format!(".at({})", format_point_rel(rel, false)));
            }
            if let Some([dx, dy]) = desired.offset_px
                && (dx.abs() >= 1e-2 || dy.abs() >= 1e-2)
            {
                mods.push(format!(".offset({})", format_point_pos([dx, dy], false)));
            }
            if let Some(s) = desired.scale {
                let clamped = s.max(0.001);
                if (clamped - 1.0).abs() >= 1e-4 {
                    mods.push(format!(".scale({})", format_clean_float(clamped, 3)));
                }
            }
            if let Some(r) = desired.rotation_deg
                && r.abs() >= 1e-3
            {
                mods.push(format!(".rotation({})", format_clean_float(r, 2)));
            }
            if mods.is_empty() {
                if let Some(s) = desired.scale {
                    mods.push(format!(
                        ".scale({})",
                        format_clean_float(s.max(0.001), 3)
                    ));
                } else if let Some(r) = desired.rotation_deg {
                    mods.push(format!(".rotation({})", format_clean_float(r, 2)));
                } else if let Some([dx, dy]) = desired.offset_px {
                    mods.push(format!(".offset({})", format_point_pos([dx, dy], false)));
                } else {
                    mods.push(".at(.rel(50, 50))".to_string());
                }
            }
            format!("{receiver}{}", mods.join(""))
        }
        GizmoWritebackTarget::Picture { id } => {
            build_picture_override_snippet(id, desired)
        }
        GizmoWritebackTarget::Background => {
            build_picture_override_snippet("Backgrounds", desired)
        }
        GizmoWritebackTarget::StageAnchor { id } => {
            let [wx, wy] = desired.resolved_world_pos().unwrap_or([0.0, 0.0]);
            format!(
                "// Stage anchor `{}` override: position ({}, {}, 0)",
                id.replace('\n', " "),
                format_clean_coord(wx, 3),
                format_clean_coord(wy, 3)
            )
        }
        GizmoWritebackTarget::StageCamera { id } => {
            let cam_name = id.as_deref().unwrap_or("default");
            format!(
                "// Stage camera `{}` transform updated in .stage.hson",
                cam_name.replace('\n', " ")
            )
        }
    }
}

fn build_picture_override_snippet(picture_id: &str, desired: &GizmoTransform2d) -> String {
    let eff = effective_picture_transform(desired, None);
    let receiver = format!("scene.transformPicture(\"{}\")", escape_hks_string(picture_id));
    let mut mods = Vec::new();
    if let Some(rel) = eff.resolved_rel_percent() {
        mods.push(format!(".at({})", format_point_rel(rel, false)));
    }
    if let Some(s) = eff.scale {
        let clamped = s.max(0.001);
        if (clamped - 1.0).abs() >= 1e-4 {
            mods.push(format!(".scale({})", format_clean_float(clamped, 3)));
        }
    }
    if let Some(r) = eff.rotation_deg
        && r.abs() >= 1e-3
    {
        mods.push(format!(".rotation({})", format_clean_float(r, 2)));
    }
    if mods.is_empty() {
        if let Some(s) = eff.scale {
            mods.push(format!(
                ".scale({})",
                format_clean_float(s.max(0.001), 3)
            ));
        } else if let Some(r) = eff.rotation_deg {
            mods.push(format!(".rotation({})", format_clean_float(r, 2)));
        } else {
            mods.push(".at(.rel(50, 50))".to_string());
        }
    }
    format!("{receiver}{}", mods.join(""))
}

fn is_valid_hks_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Finds a top-level `let <name> = char("<id>")` / `global let <name> = char("<id>")` binding
/// declared at or before `before_line` in `program` so standalone `copy_snippet` can emit
/// `alice.at(...)` safely when `alice` is guaranteed in scope.
fn find_top_level_actor_binding_before_line(
    program: &Program,
    line_offsets: &LineOffsets,
    global_actors: &BTreeMap<String, String>,
    character_id: &str,
    before_line: usize,
) -> Option<String> {
    let mut env = BTreeMap::new();
    let mut matched_var: Option<String> = None;
    for stmt in &program.statements {
        let sp = statement_span(stmt);
        let end_line = line_offsets.line_at(sp.end.saturating_sub(1).max(sp.start));
        if end_line > before_line {
            break;
        }
        match stmt {
            Stmt::Let { name, value, .. } => {
                if let Some(id) = resolve_actor_expr_id(value, &env) {
                    if id == character_id {
                        matched_var = Some(name.clone());
                    } else if matched_var.as_deref() == Some(name.as_str()) {
                        matched_var = None;
                    }
                    env.insert(name.clone(), id);
                }
            }
            Stmt::Global {
                name,
                value: Some(value),
                ..
            } => {
                if let Some(id) = resolve_actor_expr_id(value, &env) {
                    if id == character_id {
                        matched_var = Some(name.clone());
                    } else if matched_var.as_deref() == Some(name.as_str()) {
                        matched_var = None;
                    }
                    env.insert(name.clone(), id);
                }
            }
            Stmt::LetDestructure { names, .. } => {
                for (imported, _) in names {
                    if let Some(id) = global_actors.get(imported) {
                        if id == character_id {
                            matched_var = Some(imported.clone());
                        }
                        env.insert(imported.clone(), id.clone());
                    }
                }
            }
            _ => {}
        }
    }
    matched_var
}

// ---------------------------------------------------------------------------
// Primary Entry Point: `analyze_gizmo_source`
// ---------------------------------------------------------------------------

/// Analyzes the provenance of a Viewport Gizmo edit against the live `.hks` CST/AST in
/// [`EditorProject`] (and optional [`ScriptEditorState`]), returning either:
/// - [`GizmoWritebackPlan::InPlaceEdit`] for direct, static-literal builder statements, or
/// - [`GizmoWritebackPlan::DynamicFallback`] for helper calls, loops, dynamic expressions, or
///   missing provenance, complete with a valid standalone `copy_snippet` and `insert_line_after`.
pub fn analyze_gizmo_source(
    project: &EditorProject,
    script_editor: Option<&ScriptEditorState>,
    target: &GizmoWritebackTarget,
    provenance: Option<&GizmoSourceProvenance>,
    desired: &GizmoTransform2d,
) -> GizmoWritebackPlan {
    let mut cache = ProjectGizmoCache::default();
    analyze_gizmo_source_with_cache(
        project,
        script_editor,
        target,
        provenance,
        desired,
        &mut cache,
    )
}

/// Analyzes the provenance of a Viewport Gizmo edit using the ECS [`ProjectGizmoCache`] resource
/// so untouched project `.hks` files are never re-parsed across frames or drags.
pub fn analyze_gizmo_source_with_cache(
    project: &EditorProject,
    script_editor: Option<&ScriptEditorState>,
    target: &GizmoWritebackTarget,
    provenance: Option<&GizmoSourceProvenance>,
    desired: &GizmoTransform2d,
    cache: &mut ProjectGizmoCache,
) -> GizmoWritebackPlan {
    let Some(prov) = provenance else {
        let snippet = build_standalone_override_snippet(target, None, desired);
        return GizmoWritebackPlan::DynamicFallback {
            reason: GizmoFallbackReason::MissingProvenance,
            copy_snippet: snippet,
            insert_line_after: None,
        };
    };

    let Ok(script_path) = validate_project_rel_path(project, &prov.script_path) else {
        let snippet = build_standalone_override_snippet(target, None, desired);
        return GizmoWritebackPlan::DynamicFallback {
            reason: GizmoFallbackReason::DocumentNotFound {
                script_path: normalize_rel_path(&prov.script_path),
            },
            copy_snippet: snippet,
            insert_line_after: None,
        };
    };
    let Some(doc) = project.documents.get(&script_path) else {
        let snippet = build_standalone_override_snippet(target, None, desired);
        return GizmoWritebackPlan::DynamicFallback {
            reason: GizmoFallbackReason::DocumentNotFound { script_path },
            copy_snippet: snippet,
            insert_line_after: None,
        };
    };

    let live_unflushed = script_editor
        .filter(|se| se.is_bound_to_project(project))
        .and_then(|se| se.live_hks_buffer_source(&script_path))
        .and_then(|(buf_text, project_synced)| {
            (!project_synced && buf_text != doc.source).then_some(buf_text)
        });
    let source = live_unflushed.unwrap_or(doc.source.as_str());
    let expected_content_revision = if live_unflushed.is_some() {
        0
    } else {
        project.content_revision
    };
    let expected_source_digest = fast_hash_str(source);

    let line_offsets = LineOffsets::new(source);
    let tree = SyntaxTree::parse(source);
    let Some(program) = tree.ast.as_ref() else {
        let err_msg = tree
            .errors
            .first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "Unable to parse script".to_string());
        let snippet = build_standalone_override_snippet(target, None, desired);
        let insert_after = (prov.line >= 1 && prov.line <= line_offsets.line_count()).then(|| {
            let indent = line_offsets.leading_indent(source, prov.line);
            (
                script_path.clone(),
                prov.line,
                format!("{indent}{snippet}"),
            )
        });
        return GizmoWritebackPlan::DynamicFallback {
            reason: GizmoFallbackReason::ParseError {
                script_path,
                message: err_msg,
            },
            copy_snippet: snippet,
            insert_line_after: insert_after,
        };
    };

    let project_summary = cached_project_gizmo_summary(
        cache,
        project,
        live_unflushed.map(|live_src| (script_path.as_str(), live_src)),
    );
    let global_actors = &project_summary.global_actors;
    let fn_call_counts = &project_summary.fn_call_counts;

    let walk_ctx = WalkContext {
        line_offsets: &line_offsets,
        global_actors,
        in_loop: false,
        outer_loop_end_line: None,
        enclosing_fn: None,
    };
    let mut root_actor_env = BTreeMap::new();
    let mut leaves = Vec::new();
    collect_leaf_statements(&program.statements, &walk_ctx, &mut root_actor_env, &mut leaves);

    // Select the best matching leaf statement for `(prov.line, prov.span, target)`.
    let located = select_target_statement(source, &leaves, prov, target);

    let make_fallback = |reason: GizmoFallbackReason,
                         candidate: Option<&LocatedStmt<'_>>|
     -> GizmoWritebackPlan {
        let after_line = candidate
            .map(|c| c.outer_loop_end_line.unwrap_or(c.end_line))
            .unwrap_or_else(|| prov.line.clamp(1, line_offsets.line_count().max(1)));

        let scoped_binding = if let GizmoWritebackTarget::Character { id } = target {
            if let Some(cand) = candidate
                && cand.outer_loop_end_line.is_none()
                && cand.enclosing_fn.is_none()
            {
                cand.actor_env
                    .iter()
                    .find(|(_, v)| v.as_str() == id.as_str())
                    .map(|(k, _)| k.clone())
            } else {
                find_top_level_actor_binding_before_line(
                    program,
                    &line_offsets,
                    global_actors,
                    id,
                    after_line,
                )
            }
        } else {
            None
        };

        let copy_snippet =
            build_standalone_override_snippet(target, scoped_binding.as_deref(), desired);

        let insert_line_after = (!source.is_empty() || prov.line <= 1).then(|| {
            let indent = if source.is_empty() {
                ""
            } else {
                line_offsets.leading_indent(source, after_line)
            };
            (
                script_path.clone(),
                after_line,
                format!("{indent}{copy_snippet}"),
            )
        });

        GizmoWritebackPlan::DynamicFallback {
            reason,
            copy_snippet,
            insert_line_after,
        }
    };

    let Some(cand) = located else {
        return make_fallback(
            GizmoFallbackReason::StatementNotFound {
                script_path: script_path.clone(),
                line: prov.line,
            },
            None,
        );
    };

    // Guard 1: Runtime helper call frame (`in_helper_call == true`).
    if prov.in_helper_call {
        return make_fallback(
            GizmoFallbackReason::InHelperCall {
                script_path: script_path.clone(),
                line: cand.start_line,
            },
            Some(cand),
        );
    }

    // Guard 2: Enclosing `while` or closure/iterator loop.
    if cand.in_loop {
        return make_fallback(
            GizmoFallbackReason::InsideLoop {
                script_path: script_path.clone(),
                line: cand.start_line,
            },
            Some(cand),
        );
    }

    // Guard 3: Enclosing helper `fn` called multiple times across the script/project.
    if let Some(fn_name) = &cand.enclosing_fn
        && fn_call_counts.get(fn_name).copied().unwrap_or(0) > 1
    {
        return make_fallback(
            GizmoFallbackReason::InsideMultiCallFunction {
                script_path: script_path.clone(),
                line: cand.start_line,
                fn_name: fn_name.clone(),
            },
            Some(cand),
        );
    }

    // Guard 4: Statement must expose a direct fluent builder chain matching `target`.
    let chain_expr = match extract_chain_expr_from_stmt(cand.stmt, &cand.actor_env) {
        Ok(expr) => expr,
        Err(reason) => return make_fallback(reason, Some(cand)),
    };

    let parsed_chain = match parse_builder_chain(source, chain_expr, &cand.actor_env, target) {
        Ok(chain) => chain,
        Err(reason) => return make_fallback(reason, Some(cand)),
    };

    if !targets_match(target, &parsed_chain.target_desc) {
        return make_fallback(
            GizmoFallbackReason::TargetMismatch {
                expected: target.summary_label(),
                found: parsed_chain.target_desc.summary_label(),
            },
            Some(cand),
        );
    }

    // Guard 5: Existing transform arguments must all be static literals.
    let new_chain_text = match rewrite_static_builder_chain(source, &parsed_chain, desired) {
        Ok(rewritten) => rewritten,
        Err(reason) => return make_fallback(reason, Some(cand)),
    };

    let first_line_preview = new_chain_text.lines().next().unwrap_or("").trim();
    let preview_label = format!("{}:{}: {first_line_preview}", script_path, cand.start_line);
    let replace_range = parsed_chain.chain_span.range();
    let expected_original_text = slice_range(source, replace_range.clone()).to_string();

    GizmoWritebackPlan::InPlaceEdit {
        script_path,
        line: cand.start_line,
        replace_range,
        expected_content_revision,
        expected_original_text,
        expected_source_digest,
        new_statement_text: new_chain_text,
        preview_label,
    }
}

fn select_target_statement<'a, 'b>(
    source: &str,
    leaves: &'b [LocatedStmt<'a>],
    prov: &GizmoSourceProvenance,
    target: &GizmoWritebackTarget,
) -> Option<&'b LocatedStmt<'a>> {
    // 1. Exact or overlapping byte span match when `prov.span` is provided and still valid.
    if let Some([s, e]) = prov.span
        && s <= e
        && e <= source.len()
    {
        if let Some(exact) = leaves
            .iter()
            .filter(|c| c.span.start == s && c.span.end == e)
            .min_by_key(|c| c.span.end - c.span.start)
        {
            return Some(exact);
        }
        let overlapping: Vec<&LocatedStmt<'a>> = leaves
            .iter()
            .filter(|c| c.span.start <= s && c.span.end >= e)
            .collect();
        if let Some(matched) = pick_target_matching_candidate(source, &overlapping, target) {
            return Some(matched);
        }
    }

    // 2. Match by 1-based line (`start_line == prov.line` first, then multi-line statements covering `prov.line`).
    if prov.line >= 1 {
        let on_start_line: Vec<&LocatedStmt<'a>> = leaves
            .iter()
            .filter(|c| c.start_line == prov.line)
            .collect();
        if let Some(matched) = pick_target_matching_candidate(source, &on_start_line, target) {
            return Some(matched);
        }

        let covering_line: Vec<&LocatedStmt<'a>> = leaves
            .iter()
            .filter(|c| prov.line >= c.start_line && prov.line <= c.end_line)
            .collect();
        if let Some(matched) = pick_target_matching_candidate(source, &covering_line, target) {
            return Some(matched);
        }
    }

    None
}

fn pick_target_matching_candidate<'a, 'b>(
    source: &str,
    candidates: &[&'b LocatedStmt<'a>],
    target: &GizmoWritebackTarget,
) -> Option<&'b LocatedStmt<'a>> {
    if candidates.is_empty() {
        return None;
    }
    // Prefer a candidate whose builder target matches `target` (disambiguates `bg("x"); alice.show()` on one line!).
    for &cand in candidates {
        if let Ok(expr) = extract_chain_expr_from_stmt(cand.stmt, &cand.actor_env)
            && let Ok(parsed) = parse_builder_chain(source, expr, &cand.actor_env, target)
            && targets_match(target, &parsed.target_desc)
        {
            return Some(cand);
        }
    }
    // Otherwise return the innermost (smallest-span) statement so the caller produces a precise fallback reason.
    candidates
        .iter()
        .copied()
        .min_by_key(|c| c.span.end.saturating_sub(c.span.start))
}

// ---------------------------------------------------------------------------
// Atomic Undo-Safe Commit Helpers (`commit_gizmo_plan`, `insert_gizmo_override_command`)
// ---------------------------------------------------------------------------

fn sync_hks_mutation_to_script_editor(
    project: &EditorProject,
    script_editor: Option<&mut ScriptEditorState>,
    script_path: &str,
    _next_source: &str,
) {
    let Some(se) = script_editor else {
        return;
    };
    se.sync_hks_buffer_from_project(project, script_path);
}

fn commit_new_hks_source_atomic(
    project: &mut EditorProject,
    script_editor: Option<&mut ScriptEditorState>,
    script_path: &str,
    focus_line_1based: usize,
    next_source: String,
) -> Result<bool, String> {
    if let Err(errors) = hiraku_script::parse_program(&next_source) {
        let msg = errors
            .first()
            .map(|e| e.message.clone())
            .unwrap_or_else(|| "generated invalid HKS syntax".to_string());
        return Err(format!("Refusing to commit invalid `.hks` edit in `{script_path}`: {msg}"));
    }

    {
        let Some(doc) = project.documents.get_mut(script_path) else {
            return Err(format!("Script `{script_path}` is not loaded in project"));
        };
        if doc.source == next_source {
            return Ok(false);
        }
        // `apply_new_source` records exactly ONE atomic Undo snapshot on `doc.undo_stack`,
        // clears `doc.redo_stack`, bumps `doc.source_generation`, and updates `doc.commands`.
        doc.apply_new_source(next_source.clone());

        if project.active_tab.as_deref() == Some(script_path) {
            if let Some(sel) = project.selected_command {
                if sel >= doc.commands.len() {
                    project.selected_command =
                        (!doc.commands.is_empty()).then_some(doc.commands.len() - 1);
                }
            } else if focus_line_1based >= 1 {
                project.selected_command = doc
                    .commands
                    .iter()
                    .filter(|c| c.line <= focus_line_1based)
                    .max_by_key(|c| c.line)
                    .map(|c| c.id);
            }
        }
    }

    // Record `script_path` on `EditorProject`'s unified cross-document Undo stack so immediate
    // `Cmd+Z` undoes this exact provenance script EVEN WHEN `script_path` is NOT `active_tab` (§6.4)!
    project.record_hks_undo_push(script_path);
    // Clear Inspector keystroke-coalescing target so each completed gizmo drag / Apply click
    // remains its own discrete Undo step.
    project.last_inline_edit_target = None;
    project.refresh_script_cache(script_path);
    project.sync_authoring_index();
    project.mark_draft_dirty();
    if matches!(&project.graph_scope, crate::model::GraphScope::Script(p) if p == script_path) {
        project.graph_revision = project.graph_revision.wrapping_add(1);
    }
    project.revision = project.revision.wrapping_add(1);
    project.content_revision = project.content_revision.wrapping_add(1);

    sync_hks_mutation_to_script_editor(project, script_editor, script_path, &next_source);
    Ok(true)
}

/// Atomically commits a [`GizmoWritebackPlan::InPlaceEdit`] into [`EditorProject`] +
/// [`ScriptEditorState`] as a single Undo entry (updating the in-memory document and
/// `EditorProject::build_vfs_overlay()` without resetting code-editor scroll or cursor state).
///
/// Returns:
/// - `Ok(true)` if the document changed and an Undo entry was recorded,
/// - `Ok(false)` if `plan` is `DynamicFallback` or the replacement produced identical source text,
/// - `Err(msg)` if the target document is missing, byte range is stale, or validation failed.
pub fn commit_gizmo_plan(
    project: &mut EditorProject,
    mut script_editor: Option<&mut ScriptEditorState>,
    plan: &GizmoWritebackPlan,
) -> Result<bool, String> {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(project);
    }

    let GizmoWritebackPlan::InPlaceEdit {
        script_path,
        line,
        replace_range,
        expected_content_revision,
        expected_original_text,
        expected_source_digest,
        new_statement_text,
        ..
    } = plan
    else {
        return Ok(false);
    };

    let rel_path = validate_project_rel_path(project, script_path)?;
    if rel_path.ends_with(".stage.hson") {
        let current = read_project_stage_hson(project, script_editor.as_deref(), &rel_path)?;
        if *expected_content_revision != 0 && project.content_revision != *expected_content_revision
        {
            return Err(format!(
                "Stale `.stage.hson` revision in `{rel_path}` (expected {}, current {})",
                expected_content_revision, project.content_revision
            ));
        }
        if replace_range.start > replace_range.end
            || replace_range.end > current.len()
            || !current.is_char_boundary(replace_range.start)
            || !current.is_char_boundary(replace_range.end)
        {
            return Err(format!("Stale byte range `{replace_range:?}` in `{rel_path}`"));
        }
        if *expected_source_digest != 0 && fast_hash_str(&current) != *expected_source_digest {
            return Err(format!(
                "Stale `.stage.hson` source digest in `{rel_path}`"
            ));
        }
        if &current[replace_range.clone()] != expected_original_text.as_str() {
            return Err(format!(
                "Stale `.stage.hson` slice at `{replace_range:?}` in `{rel_path}`: expected `{}`, found `{}`",
                expected_original_text,
                &current[replace_range.clone()]
            ));
        }
        let mut next = String::with_capacity(
            current.len() - (replace_range.end - replace_range.start) + new_statement_text.len(),
        );
        next.push_str(&current[..replace_range.start]);
        next.push_str(new_statement_text);
        next.push_str(&current[replace_range.end..]);
        if next == current {
            return Ok(false);
        }
        validate_stage_hson_source(&next)?;
        write_project_stage_hson(project, script_editor, &rel_path, &current, &next)?;
        return Ok(true);
    }

    let next_source = {
        let Some(doc) = project.documents.get(&rel_path) else {
            return Err(format!("Script `{rel_path}` is not loaded in project"));
        };
        if *expected_content_revision != 0 && project.content_revision != *expected_content_revision
        {
            return Err(format!(
                "Stale gizmo write-back revision in `{rel_path}` (expected {}, current {})",
                expected_content_revision, project.content_revision
            ));
        }
        if replace_range.start > replace_range.end
            || replace_range.end > doc.source.len()
            || !doc.source.is_char_boundary(replace_range.start)
            || !doc.source.is_char_boundary(replace_range.end)
        {
            return Err(format!(
                "Stale byte range `{}..{}` in `{rel_path}` (len {})",
                replace_range.start,
                replace_range.end,
                doc.source.len()
            ));
        }
        if *expected_source_digest != 0 && fast_hash_str(&doc.source) != *expected_source_digest {
            return Err(format!(
                "Stale document digest in `{rel_path}`: document changed after write-back analysis"
            ));
        }
        if &doc.source[replace_range.clone()] != expected_original_text.as_str() {
            return Err(format!(
                "Stale byte range `{}..{}` in `{rel_path}`: expected `{}`, found `{}`",
                replace_range.start,
                replace_range.end,
                expected_original_text,
                &doc.source[replace_range.clone()]
            ));
        }
        let mut out = String::with_capacity(
            doc.source.len() - (replace_range.end - replace_range.start) + new_statement_text.len(),
        );
        out.push_str(&doc.source[..replace_range.start]);
        out.push_str(new_statement_text);
        out.push_str(&doc.source[replace_range.end..]);
        out
    };

    commit_new_hks_source_atomic(project, script_editor, &rel_path, *line, next_source)
}

/// Inserts the standalone override command from a [`GizmoWritebackPlan::DynamicFallback`] onto the
/// line following the dynamic/helper/loop statement as a single atomic Undo entry.
///
/// Returns `Ok(inserted_line_1based)` on success.
pub fn insert_gizmo_override_command(
    project: &mut EditorProject,
    script_editor: Option<&mut ScriptEditorState>,
    plan: &GizmoWritebackPlan,
) -> Result<usize, String> {
    match plan {
        GizmoWritebackPlan::DynamicFallback {
            insert_line_after: Some((script_path, after_line, command_line)),
            ..
        } => insert_gizmo_override_at_line(
            project,
            script_editor,
            script_path,
            *after_line,
            command_line,
        ),
        GizmoWritebackPlan::DynamicFallback {
            copy_snippet,
            insert_line_after: None,
            ..
        } => {
            let Some(active_path) = project.active_tab.clone() else {
                return Err("No target script provenance or active script tab available".to_string());
            };
            let after_line = project
                .documents
                .get(&active_path)
                .map(|d| {
                    project
                        .selected_command
                        .and_then(|idx| d.commands.get(idx))
                        .map(|c| c.line)
                        .unwrap_or_else(|| LineOffsets::new(&d.source).line_count())
                })
                .unwrap_or(1);
            insert_gizmo_override_at_line(
                project,
                script_editor,
                &active_path,
                after_line,
                copy_snippet,
            )
        }
        GizmoWritebackPlan::InPlaceEdit { line, .. } => {
            commit_gizmo_plan(project, script_editor, plan)?;
            Ok(*line)
        }
    }
}

/// Atomically inserts an override `.hks` statement immediately after 1-based `after_line_1based`
/// in `script_path`, recording a single Undo entry in [`EditorProject`] and syncing [`ScriptEditorState`].
pub fn insert_gizmo_override_at_line(
    project: &mut EditorProject,
    mut script_editor: Option<&mut ScriptEditorState>,
    script_path: &str,
    after_line_1based: usize,
    command_snippet: &str,
) -> Result<usize, String> {
    if let Some(se) = script_editor.as_deref_mut() {
        se.flush_pending_edits(project);
    }

    let rel_path = validate_project_rel_path(project, script_path)?;
    let clean_line = command_snippet.trim_matches(['\r', '\n']);
    if clean_line.trim().is_empty() {
        return Err("Override command snippet must not be empty".to_string());
    }

    let (next_source, inserted_line) = {
        let Some(doc) = project.documents.get(&rel_path) else {
            return Err(format!("Script `{rel_path}` is not loaded in project"));
        };
        if doc.source.is_empty() {
            (format!("{}\n", clean_line.trim()), 1usize)
        } else {
            let offsets = LineOffsets::new(&doc.source);
            let target_after = after_line_1based.clamp(1, offsets.line_count());
            let line_r = offsets.line_range(&doc.source, target_after);
            let has_own_indent = clean_line.starts_with(' ') || clean_line.starts_with('\t');
            let formatted_line = if has_own_indent {
                clean_line.to_string()
            } else {
                let indent = offsets.leading_indent(&doc.source, target_after);
                format!("{indent}{clean_line}")
            };

            // Splice right after `target_after` (preserving `\r\n` or `\n` if present).
            let mut insert_pos = line_r.end;
            let mut had_crlf = false;
            if insert_pos < doc.source.len() && doc.source.as_bytes()[insert_pos] == b'\r' {
                insert_pos += 1;
                had_crlf = true;
            }
            let had_nl = insert_pos < doc.source.len() && doc.source.as_bytes()[insert_pos] == b'\n';
            if had_nl {
                insert_pos += 1;
            }
            let nl = if had_crlf { "\r\n" } else { "\n" };

            let mut out = String::with_capacity(doc.source.len() + formatted_line.len() + 4);
            out.push_str(&doc.source[..insert_pos]);
            if !had_nl {
                out.push_str(nl);
            }
            out.push_str(&formatted_line);
            out.push_str(nl);
            out.push_str(&doc.source[insert_pos..]);
            (out, target_after + 1)
        }
    };

    commit_new_hks_source_atomic(project, script_editor, &rel_path, inserted_line, next_source)?;

    // Select the newly inserted command row if `rel_path` is currently active in Story view.
    if project.active_tab.as_deref() == Some(rel_path.as_str())
        && let Some(doc) = project.documents.get(&rel_path)
        && let Some(cmd) = doc.commands.iter().find(|c| c.line == inserted_line)
    {
        project.selected_command = Some(cmd.id);
    }

    Ok(inserted_line)
}

// ---------------------------------------------------------------------------
// 3D Stage `.stage.hson` Lossless CST/AST Write-Back
// ---------------------------------------------------------------------------

fn validate_stage_hson_source(hson_source: &str) -> Result<StageDefinition, String> {
    let stage: StageDefinition = hiraku_script::hson::from_str(hson_source)
        .map_err(|e| format!("Invalid `.stage.hson` syntax: {e}"))?;
    stage
        .validate()
        .map_err(|e| format!("Invalid `.stage.hson` definition: {e}"))?;
    Ok(stage)
}

fn format_vec3_like_existing(source: &str, existing_expr: Option<&Expr>, vals: [f32; 3]) -> String {
    let x = format_clean_coord(vals[0], 3);
    let y = format_clean_coord(vals[1], 3);
    let z = format_clean_coord(vals[2], 3);
    let use_brackets = existing_expr.is_some_and(|e| {
        matches!(e.kind, ExprKind::List(_)) || slice_span(source, e.span).trim_start().starts_with('[')
    });
    if use_brackets {
        format!("[{x}, {y}, {z}]")
    } else {
        format!("({x}, {y}, {z})")
    }
}

fn find_map_field<'a>(fields: &'a [MapField], key: &str) -> Option<&'a MapField> {
    fields.iter().find(|f| f.name == key)
}

fn patch_pose_struct_literal(
    source: &str,
    pose_expr: &Expr,
    pos: Option<[f32; 3]>,
    rot_deg: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
    allow_scale: bool,
) -> Result<String, String> {
    let ExprKind::StructLiteral(fields) = &pose_expr.kind else {
        return Err("Expected `.{ ... }` struct literal for stage pose".to_string());
    };

    let mut patches: Vec<(Range<usize>, String)> = Vec::new();
    let mut insertions: Vec<String> = Vec::new();

    if let Some(p) = pos {
        if let Some(field) = find_map_field(fields, "position") {
            let formatted = format_vec3_like_existing(source, Some(&field.value), p);
            patches.push((field.value.span.range(), formatted));
        } else {
            insertions.push(format!("position: {}", format_vec3_like_existing(source, None, p)));
        }
    }

    if let Some(r) = rot_deg {
        if let Some(field) = find_map_field(fields, "rotation") {
            let formatted = format_vec3_like_existing(source, Some(&field.value), r);
            patches.push((field.value.span.range(), formatted));
        } else if r.iter().any(|v| v.abs() >= 1e-3) {
            insertions.push(format!("rotation: {}", format_vec3_like_existing(source, None, r)));
        }
    }

    if allow_scale && let Some(s) = scale {
        let safe_s = s.map(|v| v.max(0.001));
        if let Some(field) = find_map_field(fields, "scale") {
            let formatted = format_vec3_like_existing(source, Some(&field.value), safe_s);
            patches.push((field.value.span.range(), formatted));
        } else if safe_s.iter().any(|v| (*v - 1.0).abs() >= 1e-4) {
            insertions.push(format!(
                "scale: {}",
                format_vec3_like_existing(source, None, safe_s)
            ));
        }
    }

    if !insertions.is_empty() {
        let raw_pose = slice_span(source, pose_expr.span);
        let close_rel = raw_pose
            .rfind('}')
            .ok_or_else(|| "Malformed `.{ ... }` pose literal".to_string())?;
        let close_abs = pose_expr.span.start + close_rel;
        if let Some(last_field) = fields.last() {
            let after_last = slice_range(source, last_field.span.end..close_abs);
            let has_comma = after_last.contains(',');
            let is_multiline = raw_pose.contains('\n');
            let sep = if is_multiline {
                let offsets = LineOffsets::new(source);
                let field_line = offsets.line_at(last_field.span.start);
                let indent = offsets.leading_indent(source, field_line);
                format!("\n{indent}")
            } else {
                " ".to_string()
            };
            let prefix_comma = if has_comma { "" } else { "," };
            let insert_pos = if let Some(comma_rel) = after_last.find(',') {
                last_field.span.end + comma_rel + 1
            } else {
                last_field.span.end
            };
            let mut joined = String::from(prefix_comma);
            for item in insertions {
                joined.push_str(&sep);
                joined.push_str(&item);
                if has_comma {
                    joined.push(',');
                }
            }
            patches.push((insert_pos..insert_pos, joined));
        } else {
            let body = format!(" {} ", insertions.join(", "));
            patches.push((close_abs..close_abs, body));
        }
    }

    Ok(apply_relative_patches(source, pose_expr.span.range(), patches))
}

/// Losslessly rewrites a named anchor or camera transform inside a `.stage.hson` source string,
/// preserving comments, formatting, and untouched keys, and validating the result against
/// [`hiraku_engine::stage::StageDefinition`].
pub fn rewrite_stage_hson_transform(
    hson_source: &str,
    target: &StageHsonTarget,
    transform: &GizmoTransform3d,
) -> Result<String, String> {
    let parsed_def = validate_stage_hson_source(hson_source)?;
    let tree = SyntaxTree::parse_literal(hson_source);
    let Some(program) = tree.ast.as_ref() else {
        return Err("Failed to parse `.stage.hson` CST".to_string());
    };
    let Some(Stmt::Expr(root_expr)) = program.statements.first() else {
        return Err("Empty `.stage.hson` literal".to_string());
    };
    let ExprKind::StructLiteral(root_fields) = &root_expr.kind else {
        return Err("Root of `.stage.hson` must be a `.{ ... }` record".to_string());
    };

    let (target_span, replacement) = match target {
        StageHsonTarget::Anchor { id } => {
            let anchors_field = find_map_field(root_fields, "anchors")
                .ok_or_else(|| format!("Stage does not define `anchors` (looking for `{id}`)"))?;
            let ExprKind::StructLiteral(anchor_entries) = &anchors_field.value.kind else {
                return Err("`anchors` in `.stage.hson` must be a `.{ ... }` map".to_string());
            };
            let entry = find_map_field(anchor_entries, id)
                .ok_or_else(|| format!("Stage does not define anchor `{id}`"))?;
            let euler_deg = transform.world_rot_quat.map(|q| {
                let (rx, ry, rz) = Quat::from_array(q).normalize().to_euler(EulerRot::XYZ);
                [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]
            });
            let patched = patch_pose_struct_literal(
                hson_source,
                &entry.value,
                transform.world_pos,
                euler_deg,
                transform.world_scale,
                true,
            )?;
            (entry.value.span.range(), patched)
        }
        StageHsonTarget::Camera { id } => {
            let cam_id = id.as_deref().unwrap_or(parsed_def.default_camera.as_str());
            let cameras_field = find_map_field(root_fields, "cameras")
                .ok_or_else(|| "Stage does not define `cameras`".to_string())?;
            let ExprKind::StructLiteral(camera_entries) = &cameras_field.value.kind else {
                return Err("`cameras` in `.stage.hson` must be a `.{ ... }` map".to_string());
            };
            let cam_entry = find_map_field(camera_entries, cam_id)
                .ok_or_else(|| format!("Stage does not define camera `{cam_id}`"))?;
            let ExprKind::StructLiteral(cam_fields) = &cam_entry.value.kind else {
                return Err(format!("Camera `{cam_id}` must be a `.{{ ... }}` record"));
            };
            let pose_field = find_map_field(cam_fields, "pose")
                .ok_or_else(|| format!("Camera `{cam_id}` is missing `pose`"))?;
            let cam_def = parsed_def
                .cameras
                .get(cam_id)
                .ok_or_else(|| format!("Camera `{cam_id}` missing from parsed stage"))?;

            match &cam_def.pose {
                StageCameraPose::Fixed(_) => {
                    let euler_deg = transform.world_rot_quat.map(|q| {
                        let (rx, ry, rz) =
                            Quat::from_array(q).normalize().to_euler(EulerRot::XYZ);
                        [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()]
                    });
                    // Note: `StageCameraPose::Fixed` strictly requires unit scale `(1, 1, 1)`.
                    let patched = patch_pose_struct_literal(
                        hson_source,
                        &pose_field.value,
                        transform.world_pos,
                        euler_deg,
                        None,
                        false,
                    )?;
                    (pose_field.value.span.range(), patched)
                }
                StageCameraPose::Orbit(orbit) => {
                    let ExprKind::StructLiteral(orbit_fields) = &pose_field.value.kind else {
                        return Err(format!("Orbit camera `{cam_id}` pose must be `.{{ ... }}`"));
                    };
                    let cur_tf = cam_def.pose.transform();
                    let next_rot_quat = transform
                        .world_rot_quat
                        .map(|q| Quat::from_array(q).normalize())
                        .unwrap_or(cur_tf.rotation);
                    let orbit_rot_quat = if orbit.outward {
                        next_rot_quat * Quat::from_rotation_y(-std::f32::consts::PI)
                    } else {
                        next_rot_quat
                    };
                    let next_world_pos = transform
                        .world_pos
                        .map(Vec3::from_array)
                        .unwrap_or(cur_tf.translation);
                    let next_pivot =
                        (next_world_pos - orbit_rot_quat * Vec3::Z * orbit.distance).to_array();
                    let (ry, rx, rz) = orbit_rot_quat.to_euler(EulerRot::YXZ);
                    let next_rot_deg = [rx.to_degrees(), ry.to_degrees(), rz.to_degrees()];

                    let mut sub_patches = Vec::new();
                    if transform.world_pos.is_some() || transform.world_rot_quat.is_some() {
                        if let Some(pf) = find_map_field(orbit_fields, "pivot") {
                            sub_patches.push((
                                pf.value.span.range(),
                                format_vec3_like_existing(hson_source, Some(&pf.value), next_pivot),
                            ));
                        }
                    }
                    if transform.world_rot_quat.is_some()
                        && let Some(rf) = find_map_field(orbit_fields, "rotation")
                    {
                        sub_patches.push((
                            rf.value.span.range(),
                            format_vec3_like_existing(hson_source, Some(&rf.value), next_rot_deg),
                        ));
                    }
                    let patched = apply_relative_patches(
                        hson_source,
                        pose_field.value.span.range(),
                        sub_patches,
                    );
                    (pose_field.value.span.range(), patched)
                }
            }
        }
    };

    let mut next_hson = String::with_capacity(
        hson_source.len() - (target_span.end - target_span.start) + replacement.len(),
    );
    next_hson.push_str(&hson_source[..target_span.start]);
    next_hson.push_str(&replacement);
    next_hson.push_str(&hson_source[target_span.end..]);

    validate_stage_hson_source(&next_hson)?;
    Ok(next_hson)
}

#[cfg(not(target_arch = "wasm32"))]
const MAX_STAGE_DISCOVERY_DEPTH: usize = 16;

fn read_project_stage_hson(
    project: &EditorProject,
    script_editor: Option<&ScriptEditorState>,
    rel_path: &str,
) -> Result<String, String> {
    let valid_rel = validate_project_rel_path(project, rel_path)?;

    // 1. Prefer any open/retained dirty HSON buffer in `ScriptEditorState` (when bound to this
    //    project!) so unsaved user edits are never overwritten or lost!
    if let Some(se) = script_editor.filter(|se| se.is_bound_to_project(project))
        && let Some((buf_text, is_dirty)) = se.hson_buffer_source(&valid_rel)
        && is_dirty
    {
        return Ok(buf_text.to_string());
    }

    // 2. Next check `EditorProject`'s Undo-backed in-memory HSON documents / overlay / disk.
    if let Ok(text) = project.read_hson_text(&valid_rel) {
        return Ok(text);
    }

    // 3. Check clean open `ScriptEditorState` HSON buffer if loaded purely in editor memory.
    if let Some(se) = script_editor.filter(|se| se.is_bound_to_project(project))
        && let Some((buf_text, _)) = se.hson_buffer_source(&valid_rel)
    {
        return Ok(buf_text.to_string());
    }

    Err(format!("Stage file `{valid_rel}` not found in project"))
}

fn write_project_stage_hson(
    project: &mut EditorProject,
    script_editor: Option<&mut ScriptEditorState>,
    rel_path: &str,
    _previous_hson: &str,
    next_hson: &str,
) -> Result<(), String> {
    let valid_rel = validate_project_rel_path(project, rel_path)?;
    // Validate BEFORE mutating any in-memory buffer or overlay so failed edits are 100% no-op.
    validate_stage_hson_source(next_hson)?;

    // Capture any open/retained dirty HSON draft in `ScriptEditorState` (ONLY if bound to this
    // project!) so `EditorProject`'s Undo entry restores the user's unsaved draft rather than
    // clobbering it with disk contents!
    let dirty_editor_base = script_editor
        .as_deref()
        .filter(|se| se.is_bound_to_project(project))
        .and_then(|se| se.hson_buffer_source(&valid_rel))
        .and_then(|(buf_text, is_dirty)| is_dirty.then(|| buf_text.to_string()));

    // NEVER write directly to disk from Gizmo edits! Commit one atomic Undo-backed edit into
    // `EditorProject::hson_documents` (+ VFS overlay), leaving disk untouched until explicit Save.
    project.apply_hson_edit(
        &valid_rel,
        dirty_editor_base.as_deref(),
        next_hson.to_string(),
    )?;

    if let Some(se) = script_editor
        && se.is_bound_to_project(project)
    {
        se.apply_external_hson_edit(&valid_rel, next_hson, true);
    }

    Ok(())
}

fn discover_stage_hson_files(
    project: &EditorProject,
    script_editor: Option<&ScriptEditorState>,
) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut push_valid = |candidate: &str| {
        if candidate.ends_with(".stage.hson")
            && let Ok(valid) = validate_project_rel_path(project, candidate)
            && !paths.contains(&valid)
        {
            paths.push(valid);
        }
    };

    if let Some(se) = script_editor.filter(|se| se.is_bound_to_project(project)) {
        for open_hson in se.open_hson_paths() {
            push_valid(&open_hson);
        }
    }

    for key in project.hson_documents.keys() {
        push_valid(key);
    }

    for key in project.psd_overlay.files.keys() {
        push_valid(key);
    }

    #[cfg(not(target_arch = "wasm32"))]
    if !project.root.as_os_str().is_empty()
        && project.root.is_dir()
        && let Ok(canon_root) = std::fs::canonicalize(&project.root)
    {
        #[allow(clippy::too_many_arguments)]
        fn walk(
            root: &std::path::Path,
            canon_root: &std::path::Path,
            dir: &std::path::Path,
            depth: usize,
            visited: &mut std::collections::HashSet<PathBuf>,
            out: &mut Vec<String>,
            project: &EditorProject,
        ) {
            if depth > MAX_STAGE_DISCOVERY_DEPTH {
                return;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.')
                    || matches!(name_str.as_ref(), "temp" | "target" | "build")
                {
                    continue;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() || ft.is_dir() {
                    let Ok(canon_entry) = std::fs::canonicalize(&p) else {
                        continue;
                    };
                    if !canon_entry.starts_with(canon_root) {
                        continue;
                    }
                    if canon_entry.is_dir() {
                        if depth < MAX_STAGE_DISCOVERY_DEPTH && visited.insert(canon_entry) {
                            walk(root, canon_root, &p, depth + 1, visited, out, project);
                        }
                    } else if canon_entry.is_file()
                        && name_str.ends_with(".stage.hson")
                        && let Ok(rel) = p.strip_prefix(root)
                    {
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        if let Ok(valid) = validate_project_rel_path(project, &rel_str)
                            && !out.contains(&valid)
                        {
                            out.push(valid);
                        }
                    }
                } else if ft.is_file()
                    && name_str.ends_with(".stage.hson")
                    && let Ok(rel) = p.strip_prefix(root)
                {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if let Ok(valid) = validate_project_rel_path(project, &rel_str)
                        && !out.contains(&valid)
                    {
                        out.push(valid);
                    }
                }
            }
        }

        let mut visited = std::collections::HashSet::new();
        visited.insert(canon_root.clone());
        walk(
            &project.root,
            &canon_root,
            &project.root,
            0,
            &mut visited,
            &mut paths,
            project,
        );
    }

    paths.sort();
    paths
}

/// Applies a 3D gizmo transform (`StageAnchor` or `StageCamera`) losslessly to a project
/// `.stage.hson` file purely in memory (updating [`EditorProject`] overlay/undo and any open
/// [`ScriptEditorState`] buffer in-place without silently overwriting disk files!).
///
/// When `stage_rel_path` is `None`, automatically locates the unique `.stage.hson` inside
/// `project.root` defining the requested anchor or camera preset.
///
/// Returns `Ok(resolved_stage_rel_path)` on success.
pub fn apply_stage_hson_transform(
    project: &mut EditorProject,
    script_editor: Option<&mut ScriptEditorState>,
    stage_rel_path: Option<&str>,
    target: &StageHsonTarget,
    transform: &GizmoTransform3d,
) -> Result<String, String> {
    let resolved_path = if let Some(explicit) = stage_rel_path {
        validate_project_rel_path(project, explicit)?
    } else {
        let candidates = discover_stage_hson_files(project, script_editor.as_deref());
        let mut matching = Vec::new();
        for cand in candidates {
            let Ok(src) = read_project_stage_hson(project, script_editor.as_deref(), &cand) else {
                continue;
            };
            let Ok(def) = validate_stage_hson_source(&src) else {
                continue;
            };
            let has_target = match target {
                StageHsonTarget::Anchor { id } => def.anchors.contains_key(id),
                StageHsonTarget::Camera { id: Some(id) } => def.cameras.contains_key(id),
                StageHsonTarget::Camera { id: None } => {
                    def.cameras.contains_key(&def.default_camera)
                }
            };
            if has_target {
                matching.push(cand);
            }
        }
        match matching.len() {
            1 => matching.remove(0),
            0 => {
                return Err(format!(
                    "No `.stage.hson` in project defines `{target:?}`"
                ));
            }
            _ => {
                return Err(format!(
                    "Multiple `.stage.hson` files define `{target:?}` ({}); specify `stage_rel_path`",
                    matching.join(", ")
                ));
            }
        }
    };

    let current = read_project_stage_hson(project, script_editor.as_deref(), &resolved_path)?;
    let next = rewrite_stage_hson_transform(&current, target, transform)?;
    if next != current {
        write_project_stage_hson(project, script_editor, &resolved_path, &current, &next)?;
    }
    Ok(resolved_path)
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_engine::authoring::check_story_sources;
    use hiraku_script::ScriptSource;
    use std::path::PathBuf;

    fn assert_valid_story_hks(path: &str, source: &str) {
        let diags = check_story_sources(vec![ScriptSource {
            path: path.into(),
            namespace: None,
            source: source.into(),
        }]);
        assert!(
            diags.is_empty(),
            "Expected 0 HKS diagnostics for `{path}`:\n--- SOURCE ---\n{source}\n--- DIAGNOSTICS ---\n{diags:#?}"
        );
    }

    struct TempTestProject {
        dir: PathBuf,
        project: EditorProject,
    }

    impl TempTestProject {
        fn new(files: &[(&str, &str)]) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "hiraku_gizmo_writeback_test_{}_{}",
                std::process::id(),
                id
            ));
            let assets = dir.join("project");
            std::fs::create_dir_all(&assets).expect("create temp project dir");
            std::fs::write(
                assets.join("settings.hson"),
                ".{ name: \"GizmoTest\", canvasSize: (1920, 1080), startup: \"startup.hks\" }\n",
            )
            .expect("write settings.hson");
            for &(rel, content) in files {
                let full = assets.join(rel);
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent).expect("create parent");
                }
                std::fs::write(&full, content).expect("write test file");
            }
            let project = EditorProject::load_directory(&dir);
            Self { dir, project }
        }

        fn source(&self, path: &str) -> &str {
            &self.project.documents[path].source
        }
    }

    impl Drop for TempTestProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn replaces_actor_slot_and_preserves_existing_pos_and_rel_styles() {
        let initial = "\
let alice = char(\"alice\")
// Slot placement
alice.pose(\"smile\").at(.center).show() // trailing slot comment
// Pixel placement
alice.at(.pos(100, -200)).offset(.pos(10, 20)).show()
// Qualified Point.rel placement
char(\"bob\").at(Point.rel(25, 50)).scale(0.8).show()
";
        assert_valid_story_hks("startup.hks", initial);
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);

        // 1. Replace `.at(.center)` -> `.at(.rel(62.5, 65))` while preserving leading/trailing comments.
        let plan_slot = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 3, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_position_norm([0.625, 0.35]),
        );
        assert!(plan_slot.is_in_place(), "expected InPlaceEdit, got {plan_slot:?}");
        assert!(commit_gizmo_plan(&mut fixture.project, None, &plan_slot).unwrap());
        let after_slot = fixture.source("startup.hks");
        assert!(
            after_slot.contains("alice.pose(\"smile\").at(.rel(62.5, 65)).show() // trailing slot comment"),
            "got:\n{after_slot}"
        );
        assert!(after_slot.contains("// Slot placement"));
        assert_valid_story_hks("startup.hks", after_slot);

        // 2. Preserve `.pos(x, y)` coordinate style and update `.offset(.pos(dx, dy))` on line 5.
        let plan_pos = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 5, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_stage_world_pos([320.0, -180.0])
                .with_offset_px([45.5, -12.25]),
        );
        assert!(plan_pos.is_in_place(), "expected InPlaceEdit, got {plan_pos:?}");
        assert!(commit_gizmo_plan(&mut fixture.project, None, &plan_pos).unwrap());
        let after_pos = fixture.source("startup.hks");
        assert!(
            after_pos.contains("alice.at(.pos(320, -180)).offset(.pos(45.5, -12.25)).show()"),
            "got:\n{after_pos}"
        );
        assert_valid_story_hks("startup.hks", after_pos);

        // 3. Preserve `Point.rel(x, y)` coordinate style and update existing `.scale(0.8)` -> `.scale(1.0)`.
        let plan_qual = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("bob"),
            Some(&GizmoSourceProvenance::new("startup.hks", 7, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([75.0, 40.0])
                .with_scale(1.0),
        );
        assert!(plan_qual.is_in_place());
        assert!(commit_gizmo_plan(&mut fixture.project, None, &plan_qual).unwrap());
        let after_qual = fixture.source("startup.hks");
        assert!(
            after_qual.contains("char(\"bob\").at(Point.rel(75, 40)).scale(1.0).show()"),
            "got:\n{after_qual}"
        );
        assert_valid_story_hks("startup.hks", after_qual);
    }

    #[test]
    fn inserts_at_scale_rotation_before_show_time_await_and_omits_defaults() {
        let initial = "\
    char(\"alice\").pose(\"happy\").show().time(300ms).await() // entrance
    bg(\"bg/room\").transition(.fade).time(500ms).await()
    scene.picture(\"card\", \"cg/card\").layer(5).time(200ms)
";
        assert_valid_story_hks("startup.hks", initial);
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);

        // 1. Insert `.at(...)`, `.scale(...)`, `.rotation(...)` before `.show().time(300ms).await()`,
        //    preserving 4-space leading indentation and trailing `// entrance` comment!
        let plan_actor = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 1, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([55.000004, 33.333336])
                .with_scale(1.2500001)
                .with_rotation_deg(-15.000002),
        );
        assert!(plan_actor.is_in_place(), "got {plan_actor:?}");
        assert!(commit_gizmo_plan(&mut fixture.project, None, &plan_actor).unwrap());

        // 2. Insert `.at(...)` on `bg(...)` before `.transition(.fade).time(500ms).await()`,
        //    and verify default `scale = 1.0` & `rotation_deg = 0.0` are NOT inserted!
        let plan_bg = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::background(),
            Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([48.5, 52.0])
                .with_scale(1.0)
                .with_rotation_deg(0.0),
        );
        assert!(plan_bg.is_in_place(), "got {plan_bg:?}");
        assert!(commit_gizmo_plan(&mut fixture.project, None, &plan_bg).unwrap());

        // 3. Insert `.at(...)` and `.rotation(...)` on `scene.picture` after `.layer(5)` and before `.time(200ms)`.
        let plan_pic = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::picture("card"),
            Some(&GizmoSourceProvenance::new("startup.hks", 3, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([70.0, 60.0])
                .with_rotation_deg(22.5),
        );
        assert!(plan_pic.is_in_place(), "got {plan_pic:?}");
        assert!(commit_gizmo_plan(&mut fixture.project, None, &plan_pic).unwrap());

        let final_src = fixture.source("startup.hks");
        assert_eq!(
            final_src,
            "\
    char(\"alice\").pose(\"happy\").at(.rel(55, 33.33)).scale(1.25).rotation(-15.0).show().time(300ms).await() // entrance
    bg(\"bg/room\").at(.rel(48.5, 52)).transition(.fade).time(500ms).await()
    scene.picture(\"card\", \"cg/card\").layer(5).at(.rel(70, 60)).rotation(22.5).time(200ms)
"
        );
        assert_valid_story_hks("startup.hks", final_src);
    }

    #[test]
    fn detects_dynamic_exprs_loops_and_helper_calls_and_inserts_valid_override() {
        let initial = "\
global let alice = char(\"alice\")
fn nextPos(step: Float) -> Point {
    .pos(step * 100.0, -200.0)
}
fn placeHero() {
    alice.at(.center).show()
}
placeHero()
placeHero()
var i = 0
while i < 2 {
    alice.at(.left).show()
    i = i + 1
}
alice.at(nextPos(1.0)).show()
scene.picture(\"badge\", \"ui/badge\").at(nextPos(2.0))
";
        assert_valid_story_hks("startup.hks", initial);
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);
        let desired_actor = GizmoTransform2d::new([1920, 1080])
            .with_rel_percent([60.0, 40.0])
            .with_scale(1.15);

        // Case A: Dynamic `.at(nextPos(1))` on line 15 -> DynamicFallback using `alice` handle in scope!
        let plan_dyn = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 15, None, false)),
            &desired_actor,
        );
        match &plan_dyn {
            GizmoWritebackPlan::DynamicFallback {
                reason,
                copy_snippet,
                insert_line_after,
            } => {
                assert!(
                    matches!(reason, GizmoFallbackReason::DynamicArguments { method, .. } if method == "at"),
                    "unexpected reason: {reason:?}"
                );
                assert_eq!(copy_snippet, "alice.at(.rel(60, 40)).scale(1.15)");
                assert_eq!(
                    insert_line_after.as_ref(),
                    Some(&(
                        "startup.hks".to_string(),
                        15,
                        "alice.at(.rel(60, 40)).scale(1.15)".to_string()
                    ))
                );
            }
            other => panic!("expected DynamicFallback, got {other:?}"),
        }

        // Case B: Inside `while` loop on line 12 -> DynamicFallback inserting AFTER loop closing `}` (line 14)!
        let plan_loop = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 12, None, false)),
            &desired_actor,
        );
        match &plan_loop {
            GizmoWritebackPlan::DynamicFallback {
                reason,
                copy_snippet,
                insert_line_after,
            } => {
                assert!(matches!(reason, GizmoFallbackReason::InsideLoop { line: 12, .. }));
                assert_eq!(copy_snippet, "alice.at(.rel(60, 40)).scale(1.15)");
                assert_eq!(insert_line_after.as_ref().map(|t| t.1), Some(14));
            }
            other => panic!("expected DynamicFallback for loop, got {other:?}"),
        }

        // Case C: `in_helper_call = true` on line 6 -> DynamicFallback!
        let plan_helper = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 6, None, true)),
            &desired_actor,
        );
        assert!(matches!(
            plan_helper,
            GizmoWritebackPlan::DynamicFallback {
                reason: GizmoFallbackReason::InHelperCall { line: 6, .. },
                ..
            }
        ));

        // Case D: Even if `in_helper_call = false` statically, line 6 is inside `placeHero()` called twice!
        let plan_multifn = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 6, None, false)),
            &desired_actor,
        );
        assert!(matches!(
            plan_multifn,
            GizmoWritebackPlan::DynamicFallback {
                reason: GizmoFallbackReason::InsideMultiCallFunction { ref fn_name, .. },
                ..
            } if fn_name == "placeHero"
        ));

        // Case E: Dynamic picture `.at(nextPos(2))` on line 16 -> standalone `scene.transformPicture(...)`!
        let plan_pic_dyn = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::picture("badge"),
            Some(&GizmoSourceProvenance::new("startup.hks", 16, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([80.0, 20.0])
                .with_rotation_deg(10.0),
        );
        match &plan_pic_dyn {
            GizmoWritebackPlan::DynamicFallback { copy_snippet, .. } => {
                assert_eq!(
                    copy_snippet,
                    "scene.transformPicture(\"badge\").at(.rel(80, 20)).rotation(10.0)"
                );
            }
            other => panic!("expected DynamicFallback, got {other:?}"),
        }

        // Commit both `plan_dyn` and `plan_pic_dyn` via `insert_gizmo_override_command` and verify full HKS compilation!
        let inserted_actor_line =
            insert_gizmo_override_command(&mut fixture.project, None, &plan_dyn).unwrap();
        assert_eq!(inserted_actor_line, 16);
        assert_valid_story_hks("startup.hks", fixture.source("startup.hks"));

        // Re-analyze picture on shifted line 17 and insert its override too:
        let plan_pic_dyn2 = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::picture("badge"),
            Some(&GizmoSourceProvenance::new("startup.hks", 17, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([80.0, 20.0])
                .with_rotation_deg(10.0),
        );
        let inserted_pic_line =
            insert_gizmo_override_command(&mut fixture.project, None, &plan_pic_dyn2).unwrap();
        assert_eq!(inserted_pic_line, 18);
        assert_valid_story_hks("startup.hks", fixture.source("startup.hks"));
    }

    #[test]
    fn atomic_undo_redo_and_vfs_overlay_round_trip_cleanly() {
        let initial = "char(\"alice\").at(.center).show()\n";
        assert_valid_story_hks("startup.hks", initial);
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);
        let mut script_editor = ScriptEditorState::default();
        script_editor.load_host_catalog();
        script_editor.open_file(&fixture.project, "startup.hks", Some(1));

        // Drag #1 commit -> 1 atomic undo entry
        let plan1 = analyze_gizmo_source(
            &fixture.project,
            Some(&script_editor),
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 1, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([40.0, 35.0]),
        );
        assert!(
            commit_gizmo_plan(&mut fixture.project, Some(&mut script_editor), &plan1).unwrap()
        );
        let after_drag1 = fixture.source("startup.hks").to_string();
        assert_eq!(after_drag1, "char(\"alice\").at(.rel(40, 35)).show()\n");
        assert_valid_story_hks("startup.hks", &after_drag1);

        // Verify `VfsOverlay` immediately contains the dirty script for live preview!
        let overlay = fixture.project.build_vfs_overlay();
        assert_eq!(
            std::str::from_utf8(&overlay.files["startup.hks"]).unwrap(),
            after_drag1
        );

        // Drag #2 commit -> distinct 2nd atomic undo entry (NOT coalesced into Drag #1!)
        let plan2 = analyze_gizmo_source(
            &fixture.project,
            Some(&script_editor),
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 1, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([72.5, 45.0])
                .with_scale(1.2),
        );
        assert!(
            commit_gizmo_plan(&mut fixture.project, Some(&mut script_editor), &plan2).unwrap()
        );
        let after_drag2 = fixture.source("startup.hks").to_string();
        assert_eq!(
            after_drag2,
            "char(\"alice\").at(.rel(72.5, 45)).scale(1.2).show()\n"
        );
        assert_valid_story_hks("startup.hks", &after_drag2);

        // Undo #1 -> reverts Drag #2 back to Drag #1
        assert!(fixture.project.undo_active());
        assert_eq!(fixture.source("startup.hks"), after_drag1);

        // Undo #2 -> reverts Drag #1 back to initial source
        assert!(fixture.project.undo_active());
        assert_eq!(fixture.source("startup.hks"), initial);

        // Redo #1 & Redo #2 -> restores Drag #1 then Drag #2
        assert!(fixture.project.redo_active());
        assert_eq!(fixture.source("startup.hks"), after_drag1);
        assert!(fixture.project.redo_active());
        assert_eq!(fixture.source("startup.hks"), after_drag2);
    }

    #[test]
    fn rewrites_actor_builder_colon_dialogue_and_picture_frame_and_move_variants() {
        let initial = "\
char(\"alice\").pose(\"smile\").at(.left): \"Good morning!\" // inline speak
bg(\"bg/hall\").frame(50, 50, 1.0, 0.0, 0).time(250ms)
scene.movePicture(\"card\", 20, 30).time(150ms)
";
        assert_valid_story_hks("startup.hks", initial);
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);

        // 1. `ActorBuilder: "dialogue"` line preserves `: "Good morning!" // inline speak`
        let p1 = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 1, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([65.0, 32.0])
                .with_scale(1.1),
        );
        assert!(commit_gizmo_plan(&mut fixture.project, None, &p1).unwrap());

        // 2. `bg(...).frame(x, y, scale, rotation, layer)` updates x, y, scale, rotation in-place while keeping layer `0`
        let p2 = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::background(),
            Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([52.5, 48.0])
                .with_scale(1.3)
                .with_rotation_deg(5.0),
        );
        assert!(commit_gizmo_plan(&mut fixture.project, None, &p2).unwrap());

        // 3. `scene.movePicture("card", x, y)` updates x, y and inserts `.rotation(...)` before `.time(150ms)`
        let p3 = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::picture("card"),
            Some(&GizmoSourceProvenance::new("startup.hks", 3, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([75.0, 60.0])
                .with_rotation_deg(-12.5),
        );
        assert!(commit_gizmo_plan(&mut fixture.project, None, &p3).unwrap());

        let out = fixture.source("startup.hks");
        assert_eq!(
            out,
            "\
char(\"alice\").pose(\"smile\").at(.rel(65, 32)).scale(1.1): \"Good morning!\" // inline speak
bg(\"bg/hall\").frame(52.5, 48, 1.3, 5.0, 0).time(250ms)
scene.movePicture(\"card\", 75, 60).rotation(-12.5).time(150ms)
"
        );
        assert_valid_story_hks("startup.hks", out);
    }

    #[test]
    fn stage_hson_losslessly_updates_anchor_and_camera_and_validates() {
        let stage_hson = "\
.{
    // Courtroom stage descriptor
    scene: null,
    defaultCamera: \"wide\",
    anchors: .{
        desk: .{ position: (1, 0, -2), rotation: (0, 45, 0) }, // witness desk
    },
    cameras: .{
        wide: .{
            pose: .{ position: (0, 1.8, 6) },
            projection: .{ kind: \"perspective\", fov: 50, near: 0.1, far: 100 },
        },
    },
}
";
        let mut fixture = TempTestProject::new(&[
            ("startup.hks", "let room = stage.open(\"stages/room.stage.hson\").await()\n"),
            ("stages/room.stage.hson", stage_hson),
        ]);

        // 1. Update anchor `desk` with auto-discovery (`stage_rel_path: None`)
        let path = apply_stage_hson_transform(
            &mut fixture.project,
            None,
            None,
            &StageHsonTarget::Anchor {
                id: "desk".to_string(),
            },
            &GizmoTransform3d::default()
                .with_pos([2.5, 0.25, -1.75])
                .with_euler_xyz_deg([0.0, 90.0, 0.0])
                .with_scale([1.2, 1.2, 1.2]),
        )
        .expect("anchor write-back succeeds");
        assert_eq!(path, "stages/room.stage.hson");

        // 2. Update default camera `wide`
        apply_stage_hson_transform(
            &mut fixture.project,
            None,
            Some("stages/room.stage.hson"),
            &StageHsonTarget::Camera { id: None },
            &GizmoTransform3d::default()
                .with_pos([0.5, 2.2, 5.5])
                .with_euler_xyz_deg([-10.0, 15.0, 0.0])
                .with_scale([2.0, 2.0, 2.0]), // camera scale must be ignored so StageDefinition stays valid!
        )
        .expect("camera write-back succeeds");

        let overlay = fixture.project.build_vfs_overlay();
        let updated_hson =
            std::str::from_utf8(&overlay.files["stages/room.stage.hson"]).expect("utf8 hson");
        assert!(updated_hson.contains("// Courtroom stage descriptor"));
        assert!(updated_hson.contains("// witness desk"));
        let parsed = validate_stage_hson_source(updated_hson).expect("valid StageDefinition");
        let desk_tf = parsed.anchor("desk").expect("desk anchor");
        assert!((desk_tf.translation - Vec3::new(2.5, 0.25, -1.75)).length() < 1e-3);
        assert!((desk_tf.scale - Vec3::splat(1.2)).length() < 1e-3);
        let cam_tf = parsed.camera("wide").expect("wide camera").pose.transform();
        assert!((cam_tf.translation - Vec3::new(0.5, 2.2, 5.5)).length() < 1e-3);
    }

    #[test]
    fn preserves_multiline_chain_formatting_and_disambiguates_semicolon_lines_and_cast_handles() {
        let initial = "\
let alice = char(\"alice\")
bg(\"bg/room\"); alice.at(.center).show()
char(\"bob\")
    .pose(\"calm\")
    .show()
    .time(300ms)
";
        assert_valid_story_hks("startup.hks", initial);
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);

        // 1. Guard: targeting `let alice = char("alice")` cast handle declaration returns `DynamicFallback`
        //    so `alice` remains an `Actor` handle rather than turning into an `ActorOperation`!
        let cast_plan = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 1, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([45.0, 35.0]),
        );
        match &cast_plan {
            GizmoWritebackPlan::DynamicFallback { copy_snippet, .. } => {
                assert_eq!(copy_snippet, "alice.at(.rel(45, 35))");
            }
            other => panic!("cast declaration must return DynamicFallback, got {other:?}"),
        }

        // 2. Missing provenance (`None`) produces a valid standalone `copy_snippet`
        let missing_plan = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            None,
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([50.0, 40.0])
                .with_offset_px([12.0, -8.0])
                .with_scale(1.1)
                .with_rotation_deg(5.0),
        );
        match &missing_plan {
            GizmoWritebackPlan::DynamicFallback {
                reason: GizmoFallbackReason::MissingProvenance,
                copy_snippet,
                insert_line_after: None,
            } => {
                assert_eq!(
                    copy_snippet,
                    "char(\"alice\").at(.rel(50, 40)).offset(.pos(12, -8)).scale(1.1).rotation(5.0)"
                );
                assert_valid_story_hks("snippet.hks", &format!("{copy_snippet}\n"));
            }
            other => panic!("expected MissingProvenance fallback, got {other:?}"),
        }

        // 3. Semicolon-separated line 2 disambiguates `Background` vs `Character("alice")` cleanly!
        let semi_actor_plan = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([64.0, 32.0]),
        );
        assert!(commit_gizmo_plan(&mut fixture.project, None, &semi_actor_plan).unwrap());
        assert!(
            fixture
                .source("startup.hks")
                .contains("bg(\"bg/room\"); alice.at(.rel(64, 32)).show()")
        );

        // 4. Multi-line builder chain (lines 3..=6) preserves `\n    ` separator when inserting `.at(...)` & `.scale(...)`
        let multiline_plan = analyze_gizmo_source(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("bob"),
            Some(&GizmoSourceProvenance::new("startup.hks", 5, None, false)),
            &GizmoTransform2d::new([1920, 1080])
                .with_rel_percent([30.0, 35.0])
                .with_scale(0.9),
        );
        assert!(commit_gizmo_plan(&mut fixture.project, None, &multiline_plan).unwrap());

        let final_src = fixture.source("startup.hks");
        assert_eq!(
            final_src,
            "\
let alice = char(\"alice\")
bg(\"bg/room\"); alice.at(.rel(64, 32)).show()
char(\"bob\")
    .pose(\"calm\")
    .at(.rel(30, 35))
    .scale(0.9)
    .show()
    .time(300ms)
"
        );
        assert_valid_story_hks("startup.hks", final_src);
    }

    #[test]
    fn gizmo_dirty_hson_preserves_buffer() {
        let initial_disk_hson = "\
.{
    // Initial on-disk stage
    scene: null,
    defaultCamera: \"wide\",
    anchors: .{
        desk: .{ position: (1, 0, -2), rotation: (0, 45, 0) },
    },
    cameras: .{
        wide: .{
            pose: .{ position: (0, 1.8, 6) },
            projection: .{ kind: \"perspective\", fov: 50, near: 0.1, far: 100 },
        },
    },
}
";
        let mut fixture = TempTestProject::new(&[
            ("startup.hks", "\"Narrator\": \"Stage scene\"\n"),
            ("stages/room.stage.hson", initial_disk_hson),
        ]);
        let mut script_editor = ScriptEditorState::default();
        script_editor.load_host_catalog();

        // 1. User opens `stages/room.stage.hson` in ScriptEditorState and makes unsaved edits
        //    (adding a custom comment + podium anchor), then even closes the tab while dirty!
        let user_dirty_hson = "\
.{
    // User unsaved HSON comment — MUST NOT BE LOST!
    scene: null,
    defaultCamera: \"wide\",
    anchors: .{
        desk: .{ position: (1, 0, -2), rotation: (0, 45, 0) },
        podium: .{ position: (-3, 0, -1), rotation: (0, 15, 0) },
    },
    cameras: .{
        wide: .{
            pose: .{ position: (0, 1.8, 6) },
            projection: .{ kind: \"perspective\", fov: 50, near: 0.1, far: 100 },
        },
    },
}
";
        script_editor.edit_file_for_test(
            &mut fixture.project,
            "stages/room.stage.hson",
            user_dirty_hson,
        );
        assert!(script_editor.has_dirty_hson_buffers());
        script_editor.close_tab("stages/room.stage.hson");
        // Dirty HSON buffer remains retained in ScriptEditorState.
        assert!(script_editor.has_dirty_hson_buffers());

        // 2. User applies a 3D Gizmo transform to `desk` anchor.
        let resolved = apply_stage_hson_transform(
            &mut fixture.project,
            Some(&mut script_editor),
            Some("stages/room.stage.hson"),
            &StageHsonTarget::Anchor {
                id: "desk".to_string(),
            },
            &GizmoTransform3d::default()
                .with_pos([4.5, 0.5, -3.25])
                .with_scale([1.5, 1.5, 1.5]),
        )
        .expect("3D gizmo HSON write-back must succeed in memory");
        assert_eq!(resolved, "stages/room.stage.hson");

        // 3. CRITICAL P0 (§6.1): Disk file MUST remain 100% untouched before explicit Save!
        let disk_now =
            std::fs::read_to_string(fixture.project.root.join("stages/room.stage.hson")).unwrap();
        assert_eq!(
            disk_now, initial_disk_hson,
            "3D Gizmo write-back must NEVER silently overwrite disk files!"
        );

        // 4. Both `EditorProject` in-memory HSON / VFS overlay AND `ScriptEditorState` dirty buffer
        //    contain BOTH the user's unsaved comment/podium AND the Gizmo `desk` transform!
        let merged_proj = fixture
            .project
            .read_hson_text("stages/room.stage.hson")
            .unwrap();
        let (merged_editor, editor_dirty) = script_editor
            .hson_buffer_source("stages/room.stage.hson")
            .expect("dirty HSON buffer tracked in ScriptEditorState");
        assert!(editor_dirty);
        assert_eq!(merged_editor, merged_proj);
        assert!(merged_proj.contains("// User unsaved HSON comment — MUST NOT BE LOST!"));
        assert!(merged_proj.contains("podium:"));
        let parsed_merged = validate_stage_hson_source(&merged_proj).unwrap();
        assert!(parsed_merged.anchor("podium").is_ok());
        assert!(
            (parsed_merged.anchor("desk").unwrap().translation - Vec3::new(4.5, 0.5, -3.25))
                .length()
                < 1e-3
        );
        let vfs_overlay = fixture.project.build_vfs_overlay();
        assert_eq!(
            std::str::from_utf8(&vfs_overlay.files["stages/room.stage.hson"]).unwrap(),
            merged_proj
        );

        // 5. Undo (`Cmd+Z`) reverts the Gizmo edit BACK to the user's unsaved `user_dirty_hson`
        //    (NOT clobbering it with stale `initial_disk_hson`!) and syncs `ScriptEditorState`!
        assert!(fixture.project.undo_active());
        script_editor.sync_open_hson_from_project(&fixture.project);
        assert_eq!(
            fixture
                .project
                .read_hson_text("stages/room.stage.hson")
                .unwrap(),
            user_dirty_hson
        );
        let (after_undo_editor, after_undo_dirty) = script_editor
            .hson_buffer_source("stages/room.stage.hson")
            .unwrap();
        assert_eq!(after_undo_editor, user_dirty_hson);
        assert!(after_undo_dirty, "user's pre-gizmo HSON edits must stay dirty");

        // 6. Redo + explicit Save atomically writes the merged content to disk and clears dirty flags!
        assert!(fixture.project.redo_active());
        script_editor.sync_open_hson_from_project(&fixture.project);
        script_editor
            .flush_dirty_hson_to_project(&mut fixture.project)
            .expect("flush dirty HSON");
        script_editor
            .save_dirty_hson_buffers(&mut fixture.project)
            .expect("atomic HSON save");
        fixture.project.save_all_dirty().expect("save_all_dirty");
        script_editor.sync_all_hson_saved_state_from_project(&fixture.project);

        let disk_after_save =
            std::fs::read_to_string(fixture.project.root.join("stages/room.stage.hson")).unwrap();
        assert_eq!(disk_after_save, merged_proj);
        assert!(!script_editor.has_dirty_hson_buffers());
        assert!(!fixture.project.has_unsaved_changes());

        // 7. P0-D: Newer manual HSON edits MUST NEVER be overwritten when an unrelated Undo runs!
        let newer_manual_hson = merged_proj.replace(
            "podium: .{ position: (-3, 0, -1), rotation: (0, 15, 0) },",
            "podium: .{ position: (-9, 1, -2), rotation: (0, 30, 0) },",
        );
        script_editor.edit_file_for_test(
            &mut fixture.project,
            "stages/room.stage.hson",
            &newer_manual_hson,
        );
        assert!(
            fixture.project.has_dirty_documents() && fixture.project.has_unsaved_changes(),
            "manual HSON typing must immediately mark EditorProject dirty for Hub leave-guard & Leave-and-Save"
        );
        // Perform an unrelated `.hks` edit on `startup.hks`, then invoke targeted Undo!
        fixture.project.open_script("startup.hks");
        let prev_startup = fixture.source("startup.hks").to_string();
        fixture
            .project
            .replace_active_source("\"Narrator\": \"Edited startup\"\n".to_string());
        script_editor.flush_pending_edits(&mut fixture.project);
        let undone_target = fixture
            .project
            .undo_active_with_target()
            .expect("must undo recent startup.hks edit");
        assert_eq!(
            undone_target,
            crate::model::project::UndoTargetDoc::Hks("startup.hks".to_string())
        );
        script_editor.sync_undo_target_from_project(&fixture.project, &undone_target);
        assert_eq!(fixture.source("startup.hks"), prev_startup);
        assert_eq!(
            script_editor
                .hson_buffer_source("stages/room.stage.hson")
                .unwrap()
                .0,
            newer_manual_hson,
            "unrelated Undo must NEVER overwrite newer manual HSON edits in ScriptEditorState!"
        );
        assert_eq!(
            fixture
                .project
                .read_hson_text("stages/room.stage.hson")
                .unwrap(),
            newer_manual_hson,
            "unrelated Undo must preserve newer manual HSON working copy in EditorProject!"
        );

        // 8. P0-C: Switching to Project B with a dirty retained HSON buffer from Project A MUST
        //    rebind `ScriptEditorState` cleanly and NEVER leak or write Project A's HSON into Project B!
        script_editor.close_tab("stages/room.stage.hson");
        assert!(script_editor.has_dirty_hson_buffers());
        let project_b_disk_hson = "\
.{
    // Clean Project B stage — MUST NEVER receive Project A's dirty HSON!
    scene: null,
    defaultCamera: \"wide\",
    anchors: .{
        bench: .{ position: (0, 0, -5) },
    },
    cameras: .{
        wide: .{
            pose: .{ position: (0, 2, 8) },
            projection: .{ kind: \"perspective\", fov: 45, near: 0.1, far: 100 },
        },
    },
}
";
        let mut fixture_b = TempTestProject::new(&[
            ("startup.hks", "\"Narrator\": \"Project B\"\n"),
            ("stages/room.stage.hson", project_b_disk_hson),
        ]);
        // Even before explicit `rebind_to_project`, attempting to flush or save against Project B
        // detects `bound_project_root != fixture_b.project.root` and clears Project A's buffers!
        assert_eq!(
            script_editor
                .save_dirty_hson_buffers(&mut fixture_b.project)
                .unwrap(),
            0
        );
        assert!(!script_editor.has_dirty_hson_buffers());
        assert_eq!(script_editor.bound_project_root, fixture_b.project.root);
        assert_eq!(
            std::fs::read_to_string(fixture_b.project.root.join("stages/room.stage.hson")).unwrap(),
            project_b_disk_hson,
            "Project B's disk file must NEVER be contaminated by Project A's dirty HSON buffer!"
        );
        assert_eq!(
            fixture_b
                .project
                .read_hson_text("stages/room.stage.hson")
                .unwrap(),
            project_b_disk_hson
        );
    }

    #[test]
    fn path_boundary_rejects_traversal_absolute_and_out_of_root_symlinks() {
        let stage_hson = "\
.{
    scene: null,
    defaultCamera: \"wide\",
    anchors: .{
        spot: .{ position: (0, 0, 0) },
    },
    cameras: .{
        wide: .{
            pose: .{ position: (0, 1.5, 5) },
            projection: .{ kind: \"perspective\", fov: 50, near: 0.1, far: 100 },
        },
    },
}
";
        // `.hks` intentionally contains a malicious traversal literal — discovery must NEVER scan `.hks` literals!
        let mut fixture = TempTestProject::new(&[
            (
                "startup.hks",
                "// stage.open(\"../outside_evil.stage.hson\")\n\"Narrator\": \"Hi\"\n",
            ),
            ("stages/safe.stage.hson", stage_hson),
        ]);
        let outside_file = fixture.dir.join("outside_evil.stage.hson");
        std::fs::write(&outside_file, stage_hson).unwrap();

        // 1. Reject `..` traversal, absolute paths, and drive-prefixed paths.
        assert!(validate_project_rel_path(&fixture.project, "../outside_evil.stage.hson").is_err());
        assert!(validate_project_rel_path(&fixture.project, "stages/../../outside_evil.stage.hson").is_err());
        assert!(
            validate_project_rel_path(&fixture.project, outside_file.to_str().unwrap()).is_err()
        );
        assert!(validate_project_rel_path(&fixture.project, "C:/evil.stage.hson").is_err());
        assert!(
            apply_stage_hson_transform(
                &mut fixture.project,
                None,
                Some("../outside_evil.stage.hson"),
                &StageHsonTarget::Anchor {
                    id: "spot".to_string()
                },
                &GizmoTransform3d::default().with_pos([9.0, 9.0, 9.0]),
            )
            .is_err()
        );

        // 2. Unix symlink escape & directory cycle guards.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_out_file = fixture.project.root.join("stages/escaped.stage.hson");
            symlink(&outside_file, &link_out_file).unwrap();
            assert!(
                validate_project_rel_path(&fixture.project, "stages/escaped.stage.hson").is_err(),
                "symlink resolving outside project.root must be rejected"
            );

            let link_cycle = fixture.project.root.join("stages/cycle_loop");
            symlink(fixture.project.root.join("stages"), &link_cycle).unwrap();
        }

        // Discovery terminates cleanly despite symlink cycle and ignores out-of-root symlinks & `.hks` strings!
        let discovered = discover_stage_hson_files(&fixture.project, None);
        assert_eq!(discovered, vec!["stages/safe.stage.hson".to_string()]);
        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), stage_hson);
    }

    #[test]
    fn flush_before_analyze_and_stale_byte_range_guard_prevent_corruption() {
        let initial = "\
let alice = char(\"alice\")
alice.at(.center).show()
";
        let mut fixture = TempTestProject::new(&[("startup.hks", initial)]);
        let mut script_editor = ScriptEditorState::default();
        script_editor.load_host_catalog();

        // 1. User types a multi-line prefix in ScriptEditorState WITHOUT flushing yet, shifting `alice.at(.center)` to line 4.
        let edited_in_code_editor = "\
// Header line 1 added in code editor
// Header line 2 added in code editor
let alice = char(\"alice\")
alice.at(.center).show()
";
        script_editor.edit_file_for_test(&mut fixture.project, "startup.hks", edited_in_code_editor);
        assert_eq!(fixture.source("startup.hks"), initial, "still debounced / un-flushed");

        // `analyze_gizmo_source` reads the live un-flushed ScriptEditorState buffer on line 4 and commits cleanly!
        let live_plan = analyze_gizmo_source(
            &fixture.project,
            Some(&script_editor),
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 4, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([65.0, 40.0]),
        );
        assert!(live_plan.is_in_place(), "expected InPlaceEdit, got {live_plan:?}");
        assert!(
            commit_gizmo_plan(&mut fixture.project, Some(&mut script_editor), &live_plan).unwrap()
        );
        assert!(
            fixture
                .source("startup.hks")
                .contains("alice.at(.rel(65, 40)).show()"),
            "got:\n{}",
            fixture.source("startup.hks")
        );
        assert_valid_story_hks("startup.hks", fixture.source("startup.hks"));

        // 2. Stale plan guard: compute a plan, then perform an EQUAL-LENGTH edit before commit!
        let stale_plan = analyze_gizmo_source(
            &fixture.project,
            Some(&script_editor),
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 4, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([20.0, 30.0]),
        );
        assert!(stale_plan.is_in_place());

        let equal_len_modified = fixture
            .source("startup.hks")
            .replace("alice.at(.rel(65, 40)).show()", "alice.at(.rel(88, 77)).show()");
        assert_eq!(equal_len_modified.len(), fixture.source("startup.hks").len());
        fixture.project.update_raw_source("startup.hks", equal_len_modified.clone());

        let err = commit_gizmo_plan(&mut fixture.project, Some(&mut script_editor), &stale_plan)
            .expect_err("stale byte-range / content_revision plan must be rejected");
        assert!(err.contains("Stale"), "unexpected error: {err}");
        assert_eq!(
            fixture.source("startup.hks"),
            equal_len_modified,
            "rejected stale plan must leave modified source completely uncorrupted"
        );
    }

    #[test]
    fn project_analysis_cache_parses_untouched_scripts_only_once() {
        let mut files: Vec<(String, String)> = Vec::with_capacity(122);
        files.push((
            "scripts/cast.hks".to_string(),
            "global let hero = char(\"alice\")\n".to_string(),
        ));
        files.push((
            "startup.hks".to_string(),
            "let .{ hero } = @scripts.cast\nhero.at(.center).show()\n".to_string(),
        ));
        for i in 0..120 {
            files.push((
                format!("scripts/ch_{i:03}.hks"),
                format!("\"Narrator\": \"Chapter {i}\"\n"),
            ));
        }
        let borrowed: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect();
        let mut fixture = TempTestProject::new(&borrowed);
        let mut cache = ProjectGizmoCache::default();

        TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.set(0));

        // 1. Initial analysis indexes all 122 documents once.
        let p1 = analyze_gizmo_source_with_cache(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([55.0, 45.0]),
            &mut cache,
        );
        assert!(p1.is_in_place());
        let initial_parses = TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.get());
        assert_eq!(initial_parses, 122);

        // 2. 40 consecutive drag/selection analyses at the same `content_revision` do 0 project-cache parses!
        TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.set(0));
        for step in 0..40 {
            let plan = analyze_gizmo_source_with_cache(
                &fixture.project,
                None,
                &GizmoWritebackTarget::character("alice"),
                Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
                &GizmoTransform2d::new([1920, 1080]).with_rel_percent([40.0 + step as f32 * 0.5, 50.0]),
                &mut cache,
            );
            assert!(plan.is_in_place());
        }
        assert_eq!(
            TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.get()),
            0,
            "selecting/dragging must never re-parse untouched project scripts"
        );

        // 3. Committing an edit to `startup.hks` bumps `content_revision` and re-parses ONLY `startup.hks` (1 doc, not 122!).
        assert!(commit_gizmo_plan(&mut fixture.project, None, &p1).unwrap());
        TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.set(0));
        let p2 = analyze_gizmo_source_with_cache(
            &fixture.project,
            None,
            &GizmoWritebackTarget::character("alice"),
            Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([70.0, 45.0]),
            &mut cache,
        );
        assert!(p2.is_in_place());
        assert_eq!(
            TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.get()),
            1,
            "editing 1 script in a 122-script project must re-index only that 1 changed script"
        );

        // 4. A same-length manual edit to `scripts/cast.hks` (changing `"alice"` -> `"clara"`) MUST
        //    invalidate ONLY `scripts/cast.hks` in the AST cache so `hero` resolves to `"clara"`!
        let old_cast = fixture.source("scripts/cast.hks").to_string();
        let same_len_cast = old_cast.replace("\"alice\"", "\"clara\"");
        assert_eq!(same_len_cast.len(), old_cast.len());
        let mut se = ScriptEditorState::default();
        se.edit_file_for_test(&mut fixture.project, "scripts/cast.hks", &same_len_cast);
        se.flush_pending_edits(&mut fixture.project);

        TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.set(0));
        let p_clara = analyze_gizmo_source_with_cache(
            &fixture.project,
            Some(&se),
            &GizmoWritebackTarget::character("clara"),
            Some(&GizmoSourceProvenance::new("startup.hks", 2, None, false)),
            &GizmoTransform2d::new([1920, 1080]).with_rel_percent([60.0, 50.0]),
            &mut cache,
        );
        assert!(
            p_clara.is_in_place(),
            "same-length edit in scripts/cast.hks must invalidate cache and bind `hero` to `clara`: {p_clara:?}"
        );
        assert_eq!(TEST_CACHE_DOC_PARSE_COUNT.with(|c| c.get()), 1);
    }
}
