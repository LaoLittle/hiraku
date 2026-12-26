//! Structured `.char.hson` character & expression document model for the Characters Composer GUI.
//!
//! Parses existing `.char.hson` files via `hiraku_script::hson`, provides structured mutations
//! for slots, parts (texture/path, slot, offset, layer, blend, color, rect, mask), expressions
//! (part composition, nested sub-expressions, slot clears), `basis`, and `default_expression`,
//! and serializes clean engine-valid `.char.hson` files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hiraku_engine::toon::{GltfShadingConfig, ToonConfig, ToonMaterialOverride};
use hiraku_schema::{
    ColorEncoding, EnumSchemaRef, NumericContract, NumericPolicy, NumericRange,
    PreviewCapability, PropertyLiteral, PropertySchema, PropertySubType, PropertyUnit, ScalarKind,
    StructSchemaRef, ValueDomain,
};
use hiraku_script::hson::{
    self, HsonKeyStyle, HsonMap, HsonSeqStyle, HsonValue, SpannedHsonDocument, SpannedHsonKind,
    SpannedHsonMap,
};

use crate::model::EditorProject;
use crate::model::asset_import::{normalize_asset_slug, resolve_project_asset_dirs};
use crate::model::command_list::{EditPlan, SourcePatch};
use crate::model::universal_inspector::{
    HsonSourceBackend, LeafWrite, PathSegment, PreviewMessage, PreviewPayload, PreviewSink,
    PropertyAddress, PropertyPath, PropertySession, SessionError, SessionId, TargetId,
};

/// Multi-mode actor backend matching `hiraku_engine::character::CharacterKind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActorKind {
    #[default]
    Layered2d,
    Video,
    Gltf,
}

impl ActorKind {
    pub const ALL: [Self; 3] = [Self::Layered2d, Self::Video, Self::Gltf];

    pub fn as_hson_str(self) -> &'static str {
        match self {
            Self::Layered2d => "layered2d",
            Self::Video => "video",
            Self::Gltf => "gltf",
        }
    }

    pub fn from_hson_str(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "video" => Self::Video,
            "gltf" | "gltf3d" | "3d" => Self::Gltf,
            _ => Self::Layered2d,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Layered2d => "Layered 2D",
            Self::Video => "Video",
            Self::Gltf => "3D glTF",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::Layered2d => "2D",
            Self::Video => "VID",
            Self::Gltf => "3D",
        }
    }
}

/// Named motion entry matching `hiraku_engine::character::CharacterMotionDefinition`.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterMotionDoc {
    /// Layered2d: procedural preset (`"breathe"`, `"bob"`, etc.) or id;
    /// Video: VFS clip path or movie catalog ID;
    /// Gltf: skeletal `AnimationClip` name.
    pub clip: String,
    pub looped: bool,
    pub speed: f32,
    /// Optional Layered2d expression/part frame sequence.
    pub frames: Vec<String>,
    pub fps: f32,
    /// Optional packed alpha-matte video layout (`"vertical"` | `"horizontal"`).
    pub layout: Option<String>,
}

impl Default for CharacterMotionDoc {
    fn default() -> Self {
        Self {
            clip: String::new(),
            looped: true,
            speed: 1.0,
            frames: Vec::new(),
            fps: 12.0,
            layout: None,
        }
    }
}

/// Data-driven transition clip rule matching `hiraku_engine::character::CharacterTransitionRule`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharacterTransitionDoc {
    pub from: String,
    pub to: String,
    pub clip: String,
    pub entry_fade_ms: Option<u32>,
    pub exit_fade_ms: Option<u32>,
}

/// Video actor pose variant matching `hiraku_engine::character::CharacterVideoPoseDefinition`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharacterVideoPoseDoc {
    pub slot: Option<String>,
    pub clip: Option<String>,
    pub motion: Option<String>,
}

/// Video actor configuration matching `hiraku_engine::character::CharacterVideoConfig`.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterVideoDoc {
    pub scale: f32,
    pub offset: [f32; 2],
    pub size: Option<[f32; 2]>,
    pub poses: BTreeMap<String, CharacterVideoPoseDoc>,
}

impl Default for CharacterVideoDoc {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset: [0.0, 0.0],
            size: None,
            poses: BTreeMap::new(),
        }
    }
}

/// 3D glTF camera framing settings matching `hiraku_engine::character::CharacterGltfCamera`.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterGltfCameraDoc {
    pub distance: f32,
    pub fov_deg: f32,
    pub look_at: [f32; 3],
    pub offset: [f32; 2],
    pub resolution: [u32; 2],
    pub light_intensity: f32,
}

impl Default for CharacterGltfCameraDoc {
    fn default() -> Self {
        Self {
            distance: 2.2,
            fov_deg: 35.0,
            look_at: [0.0, 1.0, 0.0],
            offset: [0.0, 0.0],
            resolution: [1024, 1024],
            light_intensity: 1.0,
        }
    }
}

/// 3D glTF morph-target & node-visibility pose matching `hiraku_engine::character::CharacterGltfPoseDefinition`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharacterGltfPoseDoc {
    pub slot: Option<String>,
    pub morphs: BTreeMap<String, f32>,
    pub show_nodes: Vec<String>,
    pub hide_nodes: Vec<String>,
}

/// 3D glTF actor configuration matching `hiraku_engine::character::CharacterGltfConfig`.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterGltfDoc {
    pub model: String,
    pub camera: CharacterGltfCameraDoc,
    pub poses: BTreeMap<String, CharacterGltfPoseDoc>,
    pub scale: f32,
    pub offset: [f32; 2],
    pub shading: GltfShadingConfig,
}

impl Default for CharacterGltfDoc {
    fn default() -> Self {
        Self {
            model: String::new(),
            camera: CharacterGltfCameraDoc::default(),
            poses: BTreeMap::new(),
            scale: 1.0,
            offset: [0.0, 0.0],
            shading: GltfShadingConfig::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartBlendMode {
    #[default]
    Normal,
    Multiply,
}

impl PartBlendMode {
    pub fn as_hson_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Multiply => "multiply",
        }
    }

    pub fn from_hson_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("multiply") {
            Self::Multiply
        } else {
            Self::Normal
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Multiply => "Multiply",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Normal => Self::Multiply,
            Self::Multiply => Self::Normal,
        }
    }
}

/// Mask operation kind matching `hiraku_engine::character::CharacterMaskKind` (`"read"` | `"write"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartMaskKind {
    #[default]
    Write,
    Read,
}

impl PartMaskKind {
    pub fn as_hson_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Read => "read",
        }
    }

    pub fn from_hson_str(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("write") {
            Some(Self::Write)
        } else if s.eq_ignore_ascii_case("read") {
            Some(Self::Read)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Write => "Write",
            Self::Read => "Read",
        }
    }
}

/// Mask coverage mode matching `hiraku_engine::character::CharacterMaskCoverage` (`"stencil"` | `"alpha"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartMaskCoverage {
    #[default]
    Stencil,
    Alpha,
}

impl PartMaskCoverage {
    pub fn as_hson_str(self) -> &'static str {
        match self {
            Self::Stencil => "stencil",
            Self::Alpha => "alpha",
        }
    }

    pub fn from_hson_str(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("stencil") {
            Some(Self::Stencil)
        } else if s.eq_ignore_ascii_case("alpha") {
            Some(Self::Alpha)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stencil => "Stencil",
            Self::Alpha => "Alpha",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Stencil => Self::Alpha,
            Self::Alpha => Self::Stencil,
        }
    }
}

/// Structured stencil/alpha mask descriptor matching `hiraku_engine::character::CharacterMaskDefinition`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartMaskDoc {
    pub kind: PartMaskKind,
    pub reference: u8,
    /// Whether a mask writer also draws its own color (`None` omits field, engine default `true`).
    pub visible: Option<bool>,
    /// Mask coverage mode (`None` omits field, engine default `"stencil"`).
    pub coverage: Option<PartMaskCoverage>,
}

impl Default for PartMaskDoc {
    fn default() -> Self {
        Self {
            kind: PartMaskKind::Write,
            reference: 1,
            visible: None,
            coverage: None,
        }
    }
}

impl PartMaskDoc {
    pub fn from_hson(value: &HsonValue) -> Option<Self> {
        let map = value.as_map()?;
        let kind = map
            .get("kind")
            .and_then(HsonValue::as_str)
            .and_then(PartMaskKind::from_hson_str)?;
        let reference = map.get("ref").and_then(as_u8).unwrap_or(1);
        let visible = map.get("visible").and_then(HsonValue::as_bool);
        let coverage = map
            .get("coverage")
            .and_then(HsonValue::as_str)
            .and_then(PartMaskCoverage::from_hson_str);
        Some(Self {
            kind,
            reference,
            visible,
            coverage,
        })
    }

    pub fn to_hson(self) -> String {
        let mut fields = vec![
            format!("kind: {}", quote(self.kind.as_hson_str())),
            format!("ref: {}", self.reference),
        ];
        if let Some(visible) = self.visible {
            fields.push(format!("visible: {visible}"));
        }
        if let Some(coverage) = self.coverage {
            fields.push(format!("coverage: {}", quote(coverage.as_hson_str())));
        }
        format!(".{{ {} }}", fields.join(", "))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CharacterPartDoc {
    pub texture: Option<String>,
    pub path: Option<String>,
    pub slot: Option<String>,
    pub offset: [f32; 2],
    pub scale: f32,
    pub pivot: [f32; 2],
    pub layer: f32,
    pub blend: PartBlendMode,
    pub color: [u8; 4],
    pub rect: Option<[f32; 4]>,
    pub mask: Option<PartMaskDoc>,
}

impl Default for CharacterPartDoc {
    fn default() -> Self {
        Self {
            texture: None,
            path: None,
            slot: Some("body".to_string()),
            offset: [0.0, 0.0],
            scale: 1.0,
            pivot: [0.0, 0.0],
            layer: 0.0,
            blend: PartBlendMode::Normal,
            color: [255, 255, 255, 255],
            rect: None,
            mask: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharacterExpressionDoc {
    /// Optional slot to clear when `parts` and `expressions` are empty (e.g. `Sweat-Off`).
    pub slot: Option<String>,
    pub parts: Vec<String>,
    pub expressions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CharacterDocument {
    pub name: String,
    pub kind: ActorKind,
    pub scale: f32,
    pub offset: [f32; 2],
    pub slots: Vec<String>,
    pub parts: BTreeMap<String, CharacterPartDoc>,
    pub expressions: BTreeMap<String, CharacterExpressionDoc>,
    pub basis: Vec<String>,
    pub default_expression: Option<String>,
    pub motions: BTreeMap<String, CharacterMotionDoc>,
    pub transitions: Vec<CharacterTransitionDoc>,
    pub default_motion: Option<String>,
    pub default_fade_ms: Option<u32>,
    pub video: CharacterVideoDoc,
    pub gltf: CharacterGltfDoc,
}

impl Default for CharacterDocument {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: ActorKind::Layered2d,
            scale: 1.0,
            offset: [0.0, 0.0],
            slots: Vec::new(),
            parts: BTreeMap::new(),
            expressions: BTreeMap::new(),
            basis: Vec::new(),
            default_expression: None,
            motions: BTreeMap::new(),
            transitions: Vec::new(),
            default_motion: None,
            default_fade_ms: None,
            video: CharacterVideoDoc::default(),
            gltf: CharacterGltfDoc::default(),
        }
    }
}

impl CharacterDocument {
    /// Creates a new blank character definition ready for GUI composition.
    pub fn new_empty(name: impl Into<String>) -> Self {
        Self::new_with_kind(name, ActorKind::Layered2d)
    }

    /// Creates a new blank character definition for a specific actor mode.
    pub fn new_with_kind(name: impl Into<String>, kind: ActorKind) -> Self {
        let slots = match kind {
            ActorKind::Layered2d => vec![
                "body".to_string(),
                "face".to_string(),
                "eyes".to_string(),
                "mouth".to_string(),
            ],
            ActorKind::Video => Vec::new(),
            ActorKind::Gltf => vec!["face".to_string(), "outfit".to_string()],
        };
        Self {
            name: name.into(),
            kind,
            scale: 1.0,
            offset: [0.0, 0.0],
            slots,
            parts: BTreeMap::new(),
            expressions: BTreeMap::new(),
            basis: Vec::new(),
            default_expression: None,
            motions: BTreeMap::new(),
            transitions: Vec::new(),
            default_motion: None,
            default_fade_ms: None,
            video: CharacterVideoDoc::default(),
            gltf: CharacterGltfDoc::default(),
        }
    }

    /// Returns public (non-`__` prefixed) pose/expression names across all actor modes.
    pub fn public_pose_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for key in self.expressions.keys() {
            if !key.starts_with("__") {
                names.insert(key.clone());
            }
        }
        match self.kind {
            ActorKind::Layered2d => {}
            ActorKind::Video => {
                for key in self.video.poses.keys() {
                    if !key.starts_with("__") {
                        names.insert(key.clone());
                    }
                }
            }
            ActorKind::Gltf => {
                for key in self.gltf.poses.keys() {
                    if !key.starts_with("__") {
                        names.insert(key.clone());
                    }
                }
            }
        }
        names.into_iter().collect()
    }

    /// Returns declared motion IDs sorted alphabetically.
    pub fn motion_names(&self) -> Vec<String> {
        self.motions.keys().cloned().collect()
    }

    /// Returns the VFS model path when `kind == ActorKind::Gltf` and non-empty.
    pub fn model_path(&self) -> Option<String> {
        (self.kind == ActorKind::Gltf)
            .then(|| self.gltf.model.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    }

    /// Parses a `.char.hson` file into a structured `CharacterDocument`.
    pub fn parse(source: &str) -> Result<Self, String> {
        let root = hson::parse(source).map_err(|e| format!("HSON parse error: {e}"))?;
        let map = root
            .as_map()
            .ok_or_else(|| "character file root must be a map".to_string())?;

        let name = map
            .get("name")
            .and_then(HsonValue::as_str)
            .unwrap_or("character")
            .to_string();

        let kind = map
            .get("kind")
            .and_then(HsonValue::as_str)
            .map(ActorKind::from_hson_str)
            .unwrap_or(ActorKind::Layered2d);

        let mut slots = Vec::new();
        if let Some(HsonValue::Array(arr)) = map.get("slots") {
            for v in arr {
                if let Some(s) = v.as_str()
                    && !slots.iter().any(|existing| existing == s)
                {
                    slots.push(s.to_string());
                }
            }
        }

        let mut parts = BTreeMap::new();
        if let Some(HsonValue::Map(pmap)) = map.get("parts") {
            for (part_id, pval) in pmap {
                let Some(pm) = pval.as_map() else {
                    continue;
                };
                let texture = pm.get("texture").and_then(HsonValue::as_str).map(ToString::to_string);
                let path = pm.get("path").and_then(HsonValue::as_str).map(ToString::to_string);
                let slot = pm.get("slot").and_then(HsonValue::as_str).map(ToString::to_string);
                if let Some(ref s) = slot
                    && !slots.iter().any(|existing| existing == s)
                {
                    slots.push(s.clone());
                }
                let offset = parse_vec2(pm.get("offset")).unwrap_or([0.0, 0.0]);
                let scale = pm
                    .get("scale")
                    .and_then(|v| as_f32(v).or_else(|| parse_vec2(Some(v)).map(|xy| xy[0])))
                    .unwrap_or(1.0);
                let pivot = parse_vec2(pm.get("pivot")).unwrap_or([0.0, 0.0]);
                let layer = pm
                    .get("layer")
                    .and_then(as_f32)
                    .unwrap_or(0.0);
                let blend = pm
                    .get("blend")
                    .and_then(HsonValue::as_str)
                    .map(PartBlendMode::from_hson_str)
                    .unwrap_or_default();
                let color = parse_rgba_u8(pm.get("color")).unwrap_or([255, 255, 255, 255]);
                let rect = parse_vec4(pm.get("rect"));
                let mask = pm.get("mask").and_then(PartMaskDoc::from_hson);
                parts.insert(
                    part_id.clone(),
                    CharacterPartDoc {
                        texture,
                        path,
                        slot,
                        offset,
                        scale,
                        pivot,
                        layer,
                        blend,
                        color,
                        rect,
                        mask,
                    },
                );
            }
        }

        let mut expressions = BTreeMap::new();
        if let Some(HsonValue::Map(emap)) = map.get("expressions") {
            for (expr_name, eval) in emap {
                let doc = match eval {
                    HsonValue::Array(arr) => CharacterExpressionDoc {
                        slot: None,
                        parts: arr
                            .iter()
                            .filter_map(HsonValue::as_str)
                            .map(ToString::to_string)
                            .collect(),
                        expressions: Vec::new(),
                    },
                    HsonValue::Map(em) => {
                        let slot = em.get("slot").and_then(HsonValue::as_str).map(ToString::to_string);
                        if let Some(ref s) = slot
                            && !slots.iter().any(|existing| existing == s)
                        {
                            slots.push(s.clone());
                        }
                        let expr_parts = em
                            .get("parts")
                            .and_then(|v| match v {
                                HsonValue::Array(a) => Some(
                                    a.iter()
                                        .filter_map(HsonValue::as_str)
                                        .map(ToString::to_string)
                                        .collect(),
                                ),
                                _ => None,
                            })
                            .unwrap_or_default();
                        let nested = em
                            .get("expressions")
                            .and_then(|v| match v {
                                HsonValue::Array(a) => Some(
                                    a.iter()
                                        .filter_map(HsonValue::as_str)
                                        .map(ToString::to_string)
                                        .collect(),
                                ),
                                _ => None,
                            })
                            .unwrap_or_default();
                        CharacterExpressionDoc {
                            slot,
                            parts: expr_parts,
                            expressions: nested,
                        }
                    }
                    _ => continue,
                };
                expressions.insert(expr_name.clone(), doc);
            }
        }

        let basis = match map.get("basis") {
            Some(HsonValue::Array(arr)) => arr
                .iter()
                .filter_map(HsonValue::as_str)
                .map(ToString::to_string)
                .collect(),
            _ => Vec::new(),
        };
        let default_expression = map
            .get("default_expression")
            .or_else(|| map.get("defaultExpression"))
            .and_then(HsonValue::as_str)
            .map(ToString::to_string);

        let default_motion = map
            .get("default_motion")
            .or_else(|| map.get("defaultMotion"))
            .and_then(HsonValue::as_str)
            .map(ToString::to_string);

        let default_fade_ms = parse_optional_fade_ms(
            map.get("default_fade").or_else(|| map.get("defaultFade")),
            map.get("default_fade_ms")
                .or_else(|| map.get("defaultFadeMs")),
        );

        let motions = parse_motions(map.get("motions"));
        let transitions = parse_transitions(map.get("transitions"));
        let video = parse_video_doc(map, kind, &mut slots);
        let gltf = parse_gltf_doc(map, kind, &mut slots);
        let root_scale = map
            .get("scale")
            .and_then(as_f32)
            .unwrap_or_else(|| match kind {
                ActorKind::Video => video.scale,
                ActorKind::Gltf => gltf.scale,
                ActorKind::Layered2d => 1.0,
            });
        let root_offset = parse_vec2(map.get("offset")).unwrap_or_else(|| match kind {
            ActorKind::Video => video.offset,
            ActorKind::Gltf => gltf.offset,
            ActorKind::Layered2d => [0.0, 0.0],
        });

        Ok(Self {
            name,
            kind,
            scale: root_scale,
            offset: root_offset,
            slots,
            parts,
            expressions,
            basis,
            default_expression,
            motions,
            transitions,
            default_motion,
            default_fade_ms,
            video,
            gltf,
        })
    }

    /// Scaffolds a brand-new `CharacterDocument` into clean, deterministic `.char.hson`.
    ///
    /// NOTE: Use `to_hson()` **only** when scaffolding a brand-new character file from scratch;
    /// all edits to existing `*.char.hson` documents must go through lossless [`PropertySession`]
    /// / [`HsonSourceBackend`] span patching to preserve comments, CRLF, formatting, and extension fields.
    pub fn to_hson(&self) -> String {
        let mut out = String::new();
        out.push_str(".{\n");
        out.push_str(&format!("    name: {},\n", quote(&self.name)));

        match self.kind {
            ActorKind::Layered2d => {
                if !self.slots.is_empty() {
                    let slots_str = self
                        .slots
                        .iter()
                        .map(|s| quote(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("    slots: [{slots_str}],\n"));
                }

                out.push_str("    parts: .{\n");
                for (id, part) in &self.parts {
                    let mut fields = Vec::new();
                    if let Some(ref tex) = part.texture
                        && !tex.is_empty()
                    {
                        fields.push(format!("texture: {}", quote(tex)));
                    } else if let Some(ref path) = part.path
                        && !path.is_empty()
                    {
                        fields.push(format!("path: {}", quote(path)));
                    }
                    if let Some(ref slot) = part.slot {
                        fields.push(format!("slot: {}", quote(slot)));
                    }
                    fields.push(format!(
                        "offset: ({}, {})",
                        fmt_num(part.offset[0]),
                        fmt_num(part.offset[1])
                    ));
                    if (part.scale - 1.0).abs() > 1e-4 {
                        fields.push(format!("scale: {}", fmt_num(part.scale)));
                    }
                    if part.pivot[0].abs() > 1e-4 || part.pivot[1].abs() > 1e-4 {
                        fields.push(format!(
                            "pivot: ({}, {})",
                            fmt_num(part.pivot[0]),
                            fmt_num(part.pivot[1])
                        ));
                    }
                    fields.push(format!("layer: {}", fmt_num(part.layer)));
                    if part.blend != PartBlendMode::Normal {
                        fields.push(format!("blend: {}", quote(part.blend.as_hson_str())));
                    }
                    if part.color != [255, 255, 255, 255] {
                        fields.push(format!(
                            "color: [{}, {}, {}, {}]",
                            part.color[0], part.color[1], part.color[2], part.color[3]
                        ));
                    }
                    if let Some(r) = part.rect {
                        fields.push(format!(
                            "rect: [{}, {}, {}, {}]",
                            fmt_num(r[0]),
                            fmt_num(r[1]),
                            fmt_num(r[2]),
                            fmt_num(r[3])
                        ));
                    }
                    if let Some(mask) = part.mask {
                        fields.push(format!("mask: {}", mask.to_hson()));
                    }
                    out.push_str(&format!("        {}: .{{ {} }},\n", quote(id), fields.join(", ")));
                }
                out.push_str("    },\n");

                out.push_str("    expressions: .{\n");
                for (name, expr) in &self.expressions {
                    let mut fields = Vec::new();
                    if let Some(ref slot) = expr.slot {
                        fields.push(format!("slot: {}", quote(slot)));
                    }
                    if !expr.parts.is_empty() || expr.slot.is_some() {
                        let list = expr
                            .parts
                            .iter()
                            .map(|p| quote(p))
                            .collect::<Vec<_>>()
                            .join(", ");
                        fields.push(format!("parts: [{list}]"));
                    }
                    if !expr.expressions.is_empty() {
                        let list = expr
                            .expressions
                            .iter()
                            .map(|e| quote(e))
                            .collect::<Vec<_>>()
                            .join(", ");
                        fields.push(format!("expressions: [{list}]"));
                    }
                    out.push_str(&format!(
                        "        {}: .{{ {} }},\n",
                        quote(name),
                        fields.join(", ")
                    ));
                }
                out.push_str("    },\n");

                if !self.basis.is_empty() {
                    let basis_str = self
                        .basis
                        .iter()
                        .map(|b| quote(b))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("    basis: [{basis_str}],\n"));
                }
                if let Some(ref def_expr) = self.default_expression {
                    out.push_str(&format!("    default_expression: {},\n", quote(def_expr)));
                }
                self.write_motions_and_transitions(&mut out);
            }
            ActorKind::Video => {
                out.push_str(&format!("    kind: {},\n", quote(self.kind.as_hson_str())));
                if !self.slots.is_empty() {
                    let slots_str = self
                        .slots
                        .iter()
                        .map(|s| quote(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("    slots: [{slots_str}],\n"));
                }
                if (self.video.scale - 1.0).abs() > 1e-4 {
                    out.push_str(&format!("    scale: {},\n", fmt_num(self.video.scale)));
                }
                if self.video.offset[0].abs() > 1e-4 || self.video.offset[1].abs() > 1e-4 {
                    out.push_str(&format!(
                        "    offset: ({}, {}),\n",
                        fmt_num(self.video.offset[0]),
                        fmt_num(self.video.offset[1])
                    ));
                }
                if let Some(sz) = self.video.size {
                    out.push_str(&format!(
                        "    size: ({}, {}),\n",
                        fmt_num(sz[0]),
                        fmt_num(sz[1])
                    ));
                }
                if !self.video.poses.is_empty() {
                    out.push_str("    poses: .{\n");
                    for (pose_name, pose) in &self.video.poses {
                        let mut fields = Vec::new();
                        if let Some(ref slot) = pose.slot
                            && !slot.trim().is_empty()
                        {
                            fields.push(format!("slot: {}", quote(slot)));
                        }
                        if let Some(ref clip) = pose.clip
                            && !clip.trim().is_empty()
                        {
                            fields.push(format!("clip: {}", quote(clip)));
                        }
                        if let Some(ref motion) = pose.motion
                            && !motion.trim().is_empty()
                        {
                            fields.push(format!("motion: {}", quote(motion)));
                        }
                        out.push_str(&format!(
                            "        {}: .{{ {} }},\n",
                            quote(pose_name),
                            fields.join(", ")
                        ));
                    }
                    out.push_str("    },\n");
                }
                self.write_motions_and_transitions(&mut out);
                if !self.basis.is_empty() {
                    let basis_str = self
                        .basis
                        .iter()
                        .map(|b| quote(b))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("    basis: [{basis_str}],\n"));
                }
                if let Some(ref def_expr) = self.default_expression {
                    out.push_str(&format!("    default_expression: {},\n", quote(def_expr)));
                }
            }
            ActorKind::Gltf => {
                out.push_str(&format!("    kind: {},\n", quote(self.kind.as_hson_str())));
                out.push_str(&format!("    model: {},\n", quote(&self.gltf.model)));
                let cam = &self.gltf.camera;
                out.push_str("    camera: .{\n");
                out.push_str(&format!("        distance: {},\n", fmt_num(cam.distance)));
                out.push_str(&format!("        fov_deg: {},\n", fmt_num(cam.fov_deg)));
                out.push_str(&format!(
                    "        look_at: [{}, {}, {}],\n",
                    fmt_num(cam.look_at[0]),
                    fmt_num(cam.look_at[1]),
                    fmt_num(cam.look_at[2])
                ));
                if cam.offset[0].abs() > 1e-4 || cam.offset[1].abs() > 1e-4 {
                    out.push_str(&format!(
                        "        offset: ({}, {}),\n",
                        fmt_num(cam.offset[0]),
                        fmt_num(cam.offset[1])
                    ));
                }
                out.push_str(&format!(
                    "        resolution: [{}, {}],\n",
                    cam.resolution[0], cam.resolution[1]
                ));
                if (cam.light_intensity - 1.0).abs() > 1e-4 {
                    out.push_str(&format!(
                        "        light_intensity: {},\n",
                        fmt_num(cam.light_intensity)
                    ));
                }
                out.push_str("    },\n");
                if (self.gltf.scale - 1.0).abs() > 1e-4 {
                    out.push_str(&format!("    scale: {},\n", fmt_num(self.gltf.scale)));
                }
                if self.gltf.offset[0].abs() > 1e-4 || self.gltf.offset[1].abs() > 1e-4 {
                    out.push_str(&format!(
                        "    offset: ({}, {}),\n",
                        fmt_num(self.gltf.offset[0]),
                        fmt_num(self.gltf.offset[1])
                    ));
                }
                write_gltf_shading_hson(&mut out, &self.gltf.shading);
                if !self.slots.is_empty() {
                    let slots_str = self
                        .slots
                        .iter()
                        .map(|s| quote(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("    slots: [{slots_str}],\n"));
                }
                if !self.gltf.poses.is_empty() {
                    out.push_str("    poses: .{\n");
                    for (pose_name, pose) in &self.gltf.poses {
                        let mut fields = Vec::new();
                        if let Some(ref slot) = pose.slot
                            && !slot.trim().is_empty()
                        {
                            fields.push(format!("slot: {}", quote(slot)));
                        }
                        if !pose.morphs.is_empty() {
                            let morph_entries = pose
                                .morphs
                                .iter()
                                .map(|(k, v)| format!("{}: {}", quote(k), fmt_num(v.clamp(0.0, 1.0))))
                                .collect::<Vec<_>>()
                                .join(", ");
                            fields.push(format!("morphs: .{{ {morph_entries} }}"));
                        }
                        if !pose.show_nodes.is_empty() {
                            let list = pose
                                .show_nodes
                                .iter()
                                .map(|n| quote(n))
                                .collect::<Vec<_>>()
                                .join(", ");
                            fields.push(format!("show_nodes: [{list}]"));
                        }
                        if !pose.hide_nodes.is_empty() {
                            let list = pose
                                .hide_nodes
                                .iter()
                                .map(|n| quote(n))
                                .collect::<Vec<_>>()
                                .join(", ");
                            fields.push(format!("hide_nodes: [{list}]"));
                        }
                        out.push_str(&format!(
                            "        {}: .{{ {} }},\n",
                            quote(pose_name),
                            fields.join(", ")
                        ));
                    }
                    out.push_str("    },\n");
                }
                self.write_motions_and_transitions(&mut out);
                if !self.basis.is_empty() {
                    let basis_str = self
                        .basis
                        .iter()
                        .map(|b| quote(b))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("    basis: [{basis_str}],\n"));
                }
                if let Some(ref def_expr) = self.default_expression {
                    out.push_str(&format!("    default_expression: {},\n", quote(def_expr)));
                }
            }
        }

        out.push_str("}\n");
        out
    }

    fn write_motions_and_transitions(&self, out: &mut String) {
        if !self.motions.is_empty() {
            out.push_str("    motions: .{\n");
            for (id, m) in &self.motions {
                let mut fields = Vec::new();
                if !m.clip.trim().is_empty() {
                    fields.push(format!("clip: {}", quote(&m.clip)));
                }
                fields.push(format!("looped: {}", m.looped));
                if (m.speed - 1.0).abs() > 1e-4 {
                    fields.push(format!("speed: {}", fmt_num(m.speed)));
                }
                if !m.frames.is_empty() {
                    let list = m
                        .frames
                        .iter()
                        .map(|f| quote(f))
                        .collect::<Vec<_>>()
                        .join(", ");
                    fields.push(format!("frames: [{list}]"));
                    if (m.fps - 12.0).abs() > 1e-4 {
                        fields.push(format!("fps: {}", fmt_num(m.fps)));
                    }
                }
                if let Some(ref layout) = m.layout
                    && !layout.trim().is_empty()
                {
                    fields.push(format!("layout: {}", quote(layout)));
                }
                out.push_str(&format!(
                    "        {}: .{{ {} }},\n",
                    quote(id),
                    fields.join(", ")
                ));
            }
            out.push_str("    },\n");
        }
        if !self.transitions.is_empty() {
            out.push_str("    transitions: [\n");
            for t in &self.transitions {
                let mut fields = vec![
                    format!("from: {}", quote(&t.from)),
                    format!("to: {}", quote(&t.to)),
                    format!("clip: {}", quote(&t.clip)),
                ];
                if let Some(ms) = t.entry_fade_ms {
                    fields.push(format!("entry_fade_ms: {ms}"));
                }
                if let Some(ms) = t.exit_fade_ms {
                    fields.push(format!("exit_fade_ms: {ms}"));
                }
                out.push_str(&format!("        .{{ {} }},\n", fields.join(", ")));
            }
            out.push_str("    ],\n");
        }
        if let Some(ref def_motion) = self.default_motion
            && !def_motion.trim().is_empty()
        {
            out.push_str(&format!("    default_motion: {},\n", quote(def_motion)));
        }
        if let Some(ms) = self.default_fade_ms {
            out.push_str(&format!("    default_fade_ms: {ms},\n"));
        }
    }

    pub fn upsert_motion(&mut self, id: String, motion: CharacterMotionDoc) {
        self.motions.insert(id, motion);
    }

    pub fn remove_motion(&mut self, id: &str) -> bool {
        if self.motions.remove(id).is_none() {
            return false;
        }
        if self.default_motion.as_deref() == Some(id) {
            self.default_motion = None;
        }
        true
    }

    pub fn toggle_default_motion(&mut self, id: &str) -> bool {
        if self.default_motion.as_deref() == Some(id) {
            self.default_motion = None;
            return true;
        }
        if !self.motions.contains_key(id) {
            return false;
        }
        self.default_motion = Some(id.to_string());
        true
    }

    pub fn add_transition(&mut self, rule: CharacterTransitionDoc) -> bool {
        let from = rule.from.trim();
        let to = rule.to.trim();
        let clip = rule.clip.trim();
        if from.is_empty() || to.is_empty() || clip.is_empty() {
            return false;
        }
        let cleaned = CharacterTransitionDoc {
            from: from.to_string(),
            to: to.to_string(),
            clip: clip.to_string(),
            entry_fade_ms: rule.entry_fade_ms,
            exit_fade_ms: rule.exit_fade_ms,
        };
        if let Some(existing) = self
            .transitions
            .iter_mut()
            .find(|t| t.from == cleaned.from && t.to == cleaned.to)
        {
            *existing = cleaned;
        } else {
            self.transitions.push(cleaned);
        }
        true
    }

    pub fn remove_transition(&mut self, index: usize) -> bool {
        if index < self.transitions.len() {
            self.transitions.remove(index);
            true
        } else {
            false
        }
    }

    pub fn upsert_video_pose(&mut self, name: String, pose: CharacterVideoPoseDoc) {
        if let Some(ref slot) = pose.slot
            && !slot.trim().is_empty()
            && !self.slots.iter().any(|s| s == slot)
        {
            self.slots.push(slot.clone());
        }
        self.video.poses.insert(name, pose);
    }

    pub fn remove_video_pose(&mut self, name: &str) -> bool {
        if self.video.poses.remove(name).is_none() {
            return false;
        }
        self.basis.retain(|b| b != name);
        if self.default_expression.as_deref() == Some(name) {
            self.default_expression = None;
        }
        true
    }

    pub fn upsert_gltf_pose(&mut self, name: String, pose: CharacterGltfPoseDoc) {
        if let Some(ref slot) = pose.slot
            && !slot.trim().is_empty()
            && !self.slots.iter().any(|s| s == slot)
        {
            self.slots.push(slot.clone());
        }
        self.gltf.poses.insert(name, pose);
    }

    pub fn remove_gltf_pose(&mut self, name: &str) -> bool {
        if self.gltf.poses.remove(name).is_none() {
            return false;
        }
        self.basis.retain(|b| b != name);
        if self.default_expression.as_deref() == Some(name) {
            self.default_expression = None;
        }
        true
    }

    pub fn set_gltf_pose_morph(&mut self, pose_name: &str, morph_name: &str, weight: f32) -> bool {
        let Some(pose) = self.gltf.poses.get_mut(pose_name) else {
            return false;
        };
        let clamped = weight.clamp(0.0, 1.0);
        if clamped <= 0.0005 {
            pose.morphs.remove(morph_name);
        } else {
            pose.morphs.insert(morph_name.to_string(), clamped);
        }
        true
    }

    pub fn toggle_gltf_pose_node(&mut self, pose_name: &str, node_name: &str, hide: bool) -> bool {
        let Some(pose) = self.gltf.poses.get_mut(pose_name) else {
            return false;
        };
        if hide {
            if let Some(pos) = pose.hide_nodes.iter().position(|n| n == node_name) {
                pose.hide_nodes.remove(pos);
            } else {
                pose.show_nodes.retain(|n| n != node_name);
                pose.hide_nodes.push(node_name.to_string());
            }
        } else if let Some(pos) = pose.show_nodes.iter().position(|n| n == node_name) {
            pose.show_nodes.remove(pos);
        } else {
            pose.hide_nodes.retain(|n| n != node_name);
            pose.show_nodes.push(node_name.to_string());
        }
        true
    }

    /// Validates this character inside `project_root` via `hiraku_engine::authoring` so GUI-authored
    /// `.char.hson` files are guaranteed to load cleanly at runtime.
    pub fn validate_in_project(&self, project_root: &Path) -> Result<(), String> {
        let catalog = hiraku_engine::authoring::project_asset_catalog(project_root);
        if let Some(err) = catalog
            .warnings
            .iter()
            .find(|w| w.starts_with("characters:"))
        {
            return Err(err.clone());
        }
        if !catalog.characters.iter().any(|c| c.id == self.name) {
            return Err(format!(
                "character `{}` was not found in engine catalog after save",
                self.name
            ));
        }
        Ok(())
    }

    pub fn add_slot(&mut self, slot: &str) -> bool {
        let trimmed = slot.trim();
        if trimmed.is_empty() || self.slots.iter().any(|s| s == trimmed) {
            return false;
        }
        self.slots.push(trimmed.to_string());
        true
    }

    pub fn remove_slot(&mut self, slot: &str) -> bool {
        let before = self.slots.len();
        self.slots.retain(|s| s != slot);
        self.slots.len() != before
    }

    pub fn upsert_part(&mut self, id: String, part: CharacterPartDoc) {
        if let Some(ref slot) = part.slot
            && !slot.trim().is_empty()
            && !self.slots.iter().any(|s| s == slot)
        {
            self.slots.push(slot.clone());
        }
        self.parts.insert(id, part);
    }

    pub fn remove_part(&mut self, id: &str) -> bool {
        if self.parts.remove(id).is_none() {
            return false;
        }
        self.basis.retain(|b| b != id);
        if self.default_expression.as_deref() == Some(id) {
            self.default_expression = None;
        }
        for expr in self.expressions.values_mut() {
            expr.parts.retain(|p| p != id);
            expr.expressions.retain(|e| e != id);
        }
        true
    }

    /// Renames an existing part and updates every expression, `basis`, and `default_expression`
    /// reference pointing at `old_id`.
    pub fn rename_part(&mut self, old_id: &str, new_id: &str) -> bool {
        let trimmed = new_id.trim();
        if trimmed.is_empty()
            || trimmed == old_id
            || !self.parts.contains_key(old_id)
            || self.parts.contains_key(trimmed)
        {
            return false;
        }
        let Some(part) = self.parts.remove(old_id) else {
            return false;
        };
        let target = trimmed.to_string();
        self.parts.insert(target.clone(), part);
        for expr in self.expressions.values_mut() {
            for p in &mut expr.parts {
                if p == old_id {
                    *p = target.clone();
                }
            }
            for nested in &mut expr.expressions {
                if nested == old_id {
                    *nested = target.clone();
                }
            }
        }
        for b in &mut self.basis {
            if b == old_id {
                *b = target.clone();
            }
        }
        if self.default_expression.as_deref() == Some(old_id) {
            self.default_expression = Some(target);
        }
        true
    }

    /// Duplicates an existing part under `new_id` (or an auto-suffixed unique ID).
    pub fn duplicate_part(&mut self, source_id: &str, new_id: Option<&str>) -> Option<String> {
        let cloned = self.parts.get(source_id)?.clone();
        let target = match new_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) if !self.parts.contains_key(name) => name.to_string(),
            _ => unique_suffixed_name(source_id, "_copy", |cand| self.parts.contains_key(cand)),
        };
        self.parts.insert(target.clone(), cloned);
        Some(target)
    }

    pub fn upsert_expression(&mut self, name: String, expr: CharacterExpressionDoc) {
        if let Some(ref slot) = expr.slot
            && !slot.trim().is_empty()
            && !self.slots.iter().any(|s| s == slot)
        {
            self.slots.push(slot.clone());
        }
        self.expressions.insert(name, expr);
    }

    pub fn toggle_part_in_expression(&mut self, expr_name: &str, part_id: &str) -> bool {
        let Some(expr) = self.expressions.get_mut(expr_name) else {
            return false;
        };
        if let Some(pos) = expr.parts.iter().position(|p| p == part_id) {
            expr.parts.remove(pos);
        } else {
            expr.slot = None;
            expr.parts.push(part_id.to_string());
        }
        true
    }

    fn has_pose_key(&self, name: &str) -> bool {
        self.expressions.contains_key(name)
            || self.parts.contains_key(name)
            || self.video.poses.contains_key(name)
            || self.gltf.poses.contains_key(name)
    }

    pub fn toggle_basis_expression(&mut self, expr_name: &str) -> bool {
        if !self.has_pose_key(expr_name) {
            return false;
        }
        if let Some(pos) = self.basis.iter().position(|b| b == expr_name) {
            self.basis.remove(pos);
        } else {
            self.basis.push(expr_name.to_string());
        }
        true
    }

    /// Toggles `default_expression` to `Some(expr_name)` (or `None` if already set to `expr_name`).
    pub fn toggle_default_expression(&mut self, expr_name: &str) -> bool {
        if self.default_expression.as_deref() == Some(expr_name) {
            self.default_expression = None;
            return true;
        }
        if !self.has_pose_key(expr_name) {
            return false;
        }
        self.default_expression = Some(expr_name.to_string());
        true
    }

    pub fn remove_expression(&mut self, name: &str) -> bool {
        if self.expressions.remove(name).is_none() {
            return false;
        }
        self.basis.retain(|b| b != name);
        if self.default_expression.as_deref() == Some(name) {
            self.default_expression = None;
        }
        for expr in self.expressions.values_mut() {
            expr.expressions.retain(|e| e != name);
        }
        true
    }

    /// Renames an existing expression and updates every nested expression, `basis`, and
    /// `default_expression` reference pointing at `old_name`.
    pub fn rename_expression(&mut self, old_name: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty()
            || trimmed == old_name
            || !self.expressions.contains_key(old_name)
            || self.expressions.contains_key(trimmed)
        {
            return false;
        }
        let Some(expr) = self.expressions.remove(old_name) else {
            return false;
        };
        let target = trimmed.to_string();
        self.expressions.insert(target.clone(), expr);
        for other in self.expressions.values_mut() {
            for nested in &mut other.expressions {
                if nested == old_name {
                    *nested = target.clone();
                }
            }
        }
        for b in &mut self.basis {
            if b == old_name {
                *b = target.clone();
            }
        }
        if self.default_expression.as_deref() == Some(old_name) {
            self.default_expression = Some(target);
        }
        true
    }

    /// Duplicates an existing expression under `new_name` (or an auto-suffixed unique name).
    pub fn duplicate_expression(
        &mut self,
        source_name: &str,
        new_name: Option<&str>,
    ) -> Option<String> {
        let cloned = self.expressions.get(source_name)?.clone();
        let target = match new_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) if !self.expressions.contains_key(name) => name.to_string(),
            _ => unique_suffixed_name(source_name, "_copy", |cand| {
                self.expressions.contains_key(cand)
            }),
        };
        self.expressions.insert(target.clone(), cloned);
        Some(target)
    }

    /// Bulk-generates `clear/<slot>` slot-clearing expressions for every declared slot that does
    /// not yet have one. Returns the number of newly generated expressions.
    pub fn generate_slot_clear_expressions(&mut self) -> usize {
        let slots = self.slots.clone();
        let mut added = 0usize;
        for slot in slots {
            let trimmed = slot.trim();
            if trimmed.is_empty() {
                continue;
            }
            let expr_name = format!("clear/{trimmed}");
            if self.expressions.contains_key(&expr_name) {
                continue;
            }
            self.expressions.insert(
                expr_name,
                CharacterExpressionDoc {
                    slot: Some(trimmed.to_string()),
                    parts: Vec::new(),
                    expressions: Vec::new(),
                },
            );
            added += 1;
        }
        added
    }

    /// Bulk-adds parts referencing each texture ID in `texture_ids` under `slot` and `base_layer`.
    /// Skips textures already referenced by an existing part and returns the number of parts added.
    pub fn bulk_add_parts_from_textures(
        &mut self,
        texture_ids: &[String],
        slot: Option<&str>,
        base_layer: f32,
    ) -> usize {
        let slot_owned = slot
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Some(ref s) = slot_owned
            && !self.slots.iter().any(|existing| existing == s)
        {
            self.slots.push(s.clone());
        }
        let mut added = 0usize;
        for raw_tex in texture_ids {
            let tex = raw_tex.trim();
            if tex.is_empty() {
                continue;
            }
            if self
                .parts
                .values()
                .any(|p| p.texture.as_deref() == Some(tex))
            {
                continue;
            }
            let base_id = tex.rsplit('/').next().unwrap_or(tex).trim();
            if base_id.is_empty() {
                continue;
            }
            let part_id = if !self.parts.contains_key(base_id) {
                base_id.to_string()
            } else {
                unique_suffixed_name(base_id, "_", |cand| self.parts.contains_key(cand))
            };
            self.parts.insert(
                part_id,
                CharacterPartDoc {
                    texture: Some(tex.to_string()),
                    path: None,
                    slot: slot_owned.clone(),
                    offset: [0.0, 0.0],
                    scale: 1.0,
                    pivot: [0.0, 0.0],
                    layer: base_layer,
                    blend: PartBlendMode::Normal,
                    color: [255, 255, 255, 255],
                    rect: None,
                    mask: None,
                },
            );
            added += 1;
        }
        added
    }

    /// Creates (or overwrites) a composed expression capturing an ordered preview pose stack.
    /// Items matching existing expressions are stored in `expressions`; items matching only parts
    /// are stored in `parts`. Returns the created expression name.
    pub fn create_expression_from_pose_stack(
        &mut self,
        expr_name: &str,
        pose_stack: &[String],
    ) -> Result<String, String> {
        let target = {
            let trimmed = expr_name.trim();
            if trimmed.is_empty() {
                unique_suffixed_name("pose_stack", "_", |cand| {
                    self.expressions.contains_key(cand)
                })
            } else {
                trimmed.to_string()
            }
        };

        let mut nested_exprs = Vec::new();
        let mut direct_parts = Vec::new();
        for item in pose_stack {
            let name = item.trim();
            if name.is_empty() || name == target {
                continue;
            }
            if self.expressions.contains_key(name) {
                if !nested_exprs.iter().any(|e| e == name) {
                    nested_exprs.push(name.to_string());
                }
            } else if self.parts.contains_key(name) {
                if !direct_parts.iter().any(|p| p == name) {
                    direct_parts.push(name.to_string());
                }
            }
        }
        if nested_exprs.is_empty() && direct_parts.is_empty() {
            return Err("pose stack has no valid expressions or parts to save".to_string());
        }
        self.expressions.insert(
            target.clone(),
            CharacterExpressionDoc {
                slot: None,
                parts: direct_parts,
                expressions: nested_exprs,
            },
        );
        Ok(target)
    }

    /// Recursively finds the existing `.char.hson` file on disk for `character_id`,
    /// respecting `charactersDir` from `settings.hson`.
    pub fn find_character_file(project_root: &Path, character_id: &str) -> Option<String> {
        let chars_dir_rel = resolve_project_asset_dirs(project_root).characters;
        let chars_dir = project_root.join(&chars_dir_rel);
        let mut files = Vec::new();
        collect_char_files_recursive(&chars_dir, &mut files);
        files.sort();

        let mut fallback: Option<String> = None;
        for abs_path in files {
            let Ok(rel_path) = abs_path.strip_prefix(project_root) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if let Ok(text) = fs::read_to_string(&abs_path)
                && let Ok(doc) = Self::parse(&text)
                && doc.name == character_id
            {
                return Some(rel);
            }
            if fallback.is_none() {
                let file_name = abs_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let stem = file_name.strip_suffix(".char.hson").unwrap_or(file_name);
                if stem.eq_ignore_ascii_case(character_id) {
                    fallback = Some(rel);
                }
            }
        }
        fallback
    }

    /// Resolves the canonical project-relative `.char.hson` path for a newly created character.
    pub fn default_character_rel_path(project_root: &Path, character_name: &str) -> String {
        let chars_dir = resolve_project_asset_dirs(project_root).characters;
        format!(
            "{}/{}.char.hson",
            chars_dir.trim_end_matches('/'),
            normalize_asset_slug(character_name)
        )
    }

    /// Finds the `.char.hson` path for `character_id` consulting [`EditorProject`]'s in-memory
    /// `hson_documents` working copies and `psd_overlay` before falling back to on-disk scan.
    pub fn find_character_file_in_project(
        project: &EditorProject,
        character_id: &str,
    ) -> Option<String> {
        for (rel, hdoc) in &project.hson_documents {
            if rel.ends_with(".char.hson")
                && let Ok(doc) = Self::parse(&hdoc.source)
                && doc.name == character_id
            {
                return Some(rel.clone());
            }
        }
        for (rel, bytes) in &project.psd_overlay.files {
            if rel.ends_with(".char.hson")
                && !project.hson_documents.contains_key(rel)
                && let Ok(text) = std::str::from_utf8(bytes)
                && let Ok(doc) = Self::parse(text)
                && doc.name == character_id
            {
                return Some(rel.clone());
            }
        }
        for rel in &project.assets.characters {
            if rel.ends_with(".char.hson")
                && let Ok(text) = project.read_hson_text(rel)
                && let Ok(doc) = Self::parse(&text)
                && doc.name == character_id
            {
                return Some(rel.clone());
            }
        }
        if let Some(disk_rel) = Self::find_character_file(&project.root, character_id)
            && let Ok(text) = project.read_hson_text(&disk_rel)
            && let Ok(doc) = Self::parse(&text)
            && doc.name == character_id
        {
            return Some(disk_rel);
        }
        Self::find_character_file(&project.root, character_id)
    }

    /// Validates create-only uniqueness for a requested new character name before any scaffolding
    /// or `to_hson()` working-copy registration occurs (Astra Review P0-01).
    ///
    /// Checks for collisions across:
    /// (a) on-disk `*.char.hson` files in `charactersDir` (exact/case-insensitive relative path,
    ///     file stem, normalized slug, and parsed `name`),
    /// (b) `project.hson_documents` unsaved working copies (case-insensitive path, stem/slug, and
    ///     parsed `name`),
    /// (c) `project.assets` catalog (`has_character_id`, `engine_catalog.characters`, and
    ///     `assets.characters`), and
    /// (d) `project.psd_overlay` virtual overlay files.
    ///
    /// Returns `Ok((trimmed_name, canonical_rel_path))` when unique, or `Err(reason)` on collision.
    pub fn check_create_character_collision(
        project: &EditorProject,
        requested_name: &str,
    ) -> Result<(String, String), String> {
        let trimmed = requested_name.trim();
        if trimmed.is_empty() {
            return Err("character name must not be empty".to_string());
        }
        if !trimmed.chars().any(char::is_alphanumeric) {
            return Err(format!(
                "character name `{trimmed}` must contain at least one letter or digit"
            ));
        }

        let slug = normalize_asset_slug(trimmed);
        let target_rel = Self::default_character_rel_path(&project.root, trimmed);

        let char_stem_of = |rel_path: &str| -> Option<String> {
            let norm = rel_path.replace('\\', "/");
            let file_name = norm.rsplit('/').next()?;
            let lower = file_name.to_ascii_lowercase();
            if !lower.ends_with(".char.hson") {
                return None;
            }
            let stem_len = file_name.len().saturating_sub(".char.hson".len());
            Some(file_name[..stem_len].to_string())
        };

        let matches_id_or_slug = |existing_id: &str| -> bool {
            let existing_trimmed = existing_id.trim();
            existing_trimmed == trimmed
                || existing_trimmed.eq_ignore_ascii_case(trimmed)
                || normalize_asset_slug(existing_trimmed).eq_ignore_ascii_case(&slug)
        };

        let matches_rel_or_stem = |existing_rel: &str| -> bool {
            let norm = existing_rel.replace('\\', "/");
            let clean = norm.trim_start_matches('/');
            if clean.eq_ignore_ascii_case(&target_rel) {
                return true;
            }
            if let Some(stem) = char_stem_of(clean) {
                return stem.eq_ignore_ascii_case(trimmed)
                    || stem.eq_ignore_ascii_case(&slug)
                    || normalize_asset_slug(&stem).eq_ignore_ascii_case(&slug);
            }
            false
        };

        // (b) Unsaved & tracked `project.hson_documents` working copies.
        for (rel, hdoc) in &project.hson_documents {
            if char_stem_of(rel).is_none() {
                continue;
            }
            if matches_rel_or_stem(rel) {
                return Err(format!(
                    "character `{trimmed}` already exists in working copy `{rel}`"
                ));
            }
            if let Ok(doc) = Self::parse(&hdoc.source)
                && matches_id_or_slug(&doc.name)
            {
                return Err(format!(
                    "character `{trimmed}` conflicts with existing character `{}` in working copy `{rel}`",
                    doc.name
                ));
            }
        }

        // (d) Virtual `project.psd_overlay` entries.
        for (rel, bytes) in &project.psd_overlay.files {
            if char_stem_of(rel).is_none() {
                continue;
            }
            if matches_rel_or_stem(rel) {
                return Err(format!(
                    "character `{trimmed}` already exists in overlay `{rel}`"
                ));
            }
            if let Ok(text) = std::str::from_utf8(bytes)
                && let Ok(doc) = Self::parse(text)
                && matches_id_or_slug(&doc.name)
            {
                return Err(format!(
                    "character `{trimmed}` conflicts with existing overlay character `{}` (`{rel}`)",
                    doc.name
                ));
            }
        }

        // (c) `project.assets` catalog (`has_character_id`, `engine_catalog`, `assets.characters`).
        if project.assets.has_character_id(trimmed) || project.assets.has_character_id(&slug) {
            return Err(format!(
                "character `{trimmed}` already exists in the project character catalog"
            ));
        }
        for entry in &project.assets.engine_catalog.characters {
            if matches_id_or_slug(&entry.id) {
                return Err(format!(
                    "character `{trimmed}` conflicts with existing catalog character `{}`",
                    entry.id
                ));
            }
        }
        for rel in &project.assets.characters {
            if matches_rel_or_stem(rel) {
                return Err(format!(
                    "character `{trimmed}` conflicts with existing character file `{rel}`"
                ));
            }
        }

        // (a) On-disk `*.char.hson` files under `project.root` / `charactersDir`.
        if project.root.join(&target_rel).exists() {
            return Err(format!(
                "character file `{target_rel}` already exists on disk"
            ));
        }
        let chars_dir_rel = resolve_project_asset_dirs(&project.root).characters;
        let chars_dir = project.root.join(&chars_dir_rel);
        let mut disk_files = Vec::new();
        collect_char_files_recursive(&chars_dir, &mut disk_files);
        disk_files.sort();
        for abs_path in disk_files {
            let Ok(rel_path) = abs_path.strip_prefix(&project.root) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if matches_rel_or_stem(&rel) {
                return Err(format!(
                    "character `{trimmed}` conflicts with existing character file `{rel}` on disk"
                ));
            }
            if let Ok(text) = fs::read_to_string(&abs_path)
                && let Ok(doc) = Self::parse(&text)
                && matches_id_or_slug(&doc.name)
            {
                return Err(format!(
                    "character `{trimmed}` conflicts with existing character `{}` in `{rel}`",
                    doc.name
                ));
            }
        }

        Ok((trimmed.to_string(), target_rel))
    }

    /// Flushes the dirty in-memory `.char.hson` working copy in `project.hson_documents` to disk
    /// verbatim and atomically **without** re-serializing via `to_hson()`, preserving 100% of
    /// comments, CRLF, formatting, and custom extension fields.
    ///
    /// Uses `HsonDocument::create_only_until_saved` as the single authoritative source of truth for
    /// first-save create-only persistence across both Composer Save and `EditorProject::save_all_dirty`
    /// (`P0-03`, `P1-01`).
    pub fn flush_working_copy_to_disk(
        project: &mut EditorProject,
        rel_path: &str,
    ) -> Result<bool, String> {
        let Some(hdoc) = project.hson_document(rel_path) else {
            return Ok(false);
        };
        if !hdoc.dirty {
            return Ok(false);
        }
        let source = hdoc.source.clone();
        let canonical_rel = hdoc.path.clone();
        let create_only = hdoc.create_only_until_saved;

        #[cfg(not(target_arch = "wasm32"))]
        {
            let safe_rel = project.validate_project_rel_path(&canonical_rel)?;
            let abs = project.root.join(&safe_rel);
            write_character_file_atomic(&project.root, &abs, &source, create_only)?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = create_only;
        }

        project.mark_hson_saved(&canonical_rel, &source);
        Ok(true)
    }

    /// Writes this `.char.hson` into `<project_root>/<charactersDir>/<slug>.char.hson` (enforcing
    /// create-only non-overwriting persistence when `existing_rel.is_none()`, or atomically
    /// replacing `existing_rel` when updating an existing path). Returns the project-relative
    /// forward-slash path.
    pub fn save_to_project(
        &self,
        project_root: &Path,
        existing_rel: Option<&str>,
    ) -> Result<String, String> {
        let create_only = existing_rel.is_none();
        let rel = existing_rel
            .map(ToString::to_string)
            .unwrap_or_else(|| Self::default_character_rel_path(project_root, &self.name));
        let abs = project_root.join(&rel);
        #[cfg(not(target_arch = "wasm32"))]
        {
            write_character_file_atomic(project_root, &abs, &self.to_hson(), create_only)?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (abs, create_only);
        }
        Ok(rel)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn canonical_character_dir_within_root(root: &Path, dir: &Path) -> Result<PathBuf, String> {
    let canon_root = fs::canonicalize(root)
        .map_err(|e| format!("failed to canonicalize project root {}: {e}", root.display()))?;
    let canon_dir = fs::canonicalize(dir)
        .map_err(|e| format!("failed to canonicalize {}: {e}", dir.display()))?;
    if !canon_dir.is_dir() {
        return Err(format!("{} is not a directory", canon_dir.display()));
    }
    if !canon_dir.starts_with(&canon_root) {
        return Err(format!(
            "refusing to write outside project root: {} resolves to {}",
            dir.display(),
            canon_dir.display()
        ));
    }
    Ok(canon_dir)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn check_create_only_character_disk_collision(
    project_root: &Path,
    canon_parent: &Path,
    file_name: &str,
    contents: &str,
) -> Result<(), String> {
    let dest_stem = {
        let lower = file_name.to_ascii_lowercase();
        if lower.ends_with(".char.hson") {
            &file_name[..file_name.len() - ".char.hson".len()]
        } else {
            file_name
        }
    };
    let parsed_name = CharacterDocument::parse(contents).ok().map(|d| d.name);
    let requested_name = parsed_name.as_deref().unwrap_or(dest_stem).trim();
    let slug = normalize_asset_slug(requested_name);
    let dest_slug = normalize_asset_slug(dest_stem);

    let dest = canon_parent.join(file_name);
    if fs::symlink_metadata(&dest).is_ok() {
        return Err(format!(
            "Refusing to overwrite externally created file `{}` on first save",
            dest.display()
        ));
    }

    let mut candidate_files = Vec::new();
    collect_char_files_recursive(canon_parent, &mut candidate_files);
    let chars_dir_rel = resolve_project_asset_dirs(project_root).characters;
    let chars_dir = project_root.join(&chars_dir_rel);
    if chars_dir.is_dir() {
        collect_char_files_recursive(&chars_dir, &mut candidate_files);
    }
    candidate_files.sort();
    candidate_files.dedup();

    for abs_path in candidate_files {
        let Some(existing_fname) = abs_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if existing_fname.starts_with(".hiraku_char_tmp_")
            || existing_fname.starts_with(".hiraku_tmp_")
        {
            continue;
        }
        let lower_fname = existing_fname.to_ascii_lowercase();
        if !lower_fname.ends_with(".char.hson") {
            continue;
        }
        let existing_stem = &existing_fname[..existing_fname.len() - ".char.hson".len()];
        let existing_stem_slug = normalize_asset_slug(existing_stem);
        let rel_display = abs_path
            .strip_prefix(project_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| abs_path.display().to_string());

        if existing_fname.eq_ignore_ascii_case(file_name)
            || existing_stem.eq_ignore_ascii_case(dest_stem)
            || existing_stem.eq_ignore_ascii_case(requested_name)
            || existing_stem_slug.eq_ignore_ascii_case(&slug)
            || existing_stem_slug.eq_ignore_ascii_case(&dest_slug)
        {
            return Err(format!(
                "Refusing to overwrite externally created file `{rel_display}` on first save"
            ));
        }

        if let Ok(existing_src) = fs::read_to_string(&abs_path)
            && let Ok(existing_doc) = CharacterDocument::parse(&existing_src)
        {
            let existing_id = existing_doc.name.trim();
            if existing_id.eq_ignore_ascii_case(requested_name)
                || normalize_asset_slug(existing_id).eq_ignore_ascii_case(&slug)
            {
                return Err(format!(
                    "Refusing to overwrite externally created file `{rel_display}` (character `{existing_id}` conflicts with `{requested_name}`)"
                ));
            }
        }
    }
    Ok(())
}

/// Atomically writes `full` (verified inside `project_root`) via an exclusively created sibling
/// temporary file + `sync_all`.
///
/// - When `create_only` is `true` (first persistence of a newly created character, Astra `P0-D`),
///   re-checks `canon_parent` and `charactersDir` for any colliding on-disk `*.char.hson` file and
///   commits `tmp_path -> dest` via `fs::hard_link` (`EEXIST` / `AlreadyExists` on any race, never
///   replacing an existing file; `create_new(true)` fallback only on `ErrorKind::Unsupported`).
/// - When `create_only` is `false` (subsequent saves of an already-persisted character), atomically
///   replaces `dest` via `fs::rename`.
#[cfg(not(target_arch = "wasm32"))]
fn write_character_file_atomic(
    project_root: &Path,
    full: &Path,
    contents: &str,
    create_only: bool,
) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static CHAR_ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = full.parent().ok_or_else(|| {
        format!(
            "refusing to write {} without a parent directory",
            full.display()
        )
    })?;
    let file_name = full
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .ok_or_else(|| format!("invalid destination file name: {}", full.display()))?
        .to_string();

    let mut probe = parent;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => break,
        }
    }
    canonical_character_dir_within_root(project_root, probe)?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create characters dir {}: {e}", parent.display()))?;
    let canon_parent = canonical_character_dir_within_root(project_root, parent)?;

    if create_only {
        check_create_only_character_disk_collision(
            project_root,
            &canon_parent,
            &file_name,
            contents,
        )?;
    }

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = CHAR_ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = canon_parent.join(format!(
        ".hiraku_char_tmp_{}_{}_{}_{}",
        file_name,
        std::process::id(),
        nonce,
        seq
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed writing temporary character file {}: {e}",
            tmp_path.display()
        ));
    }

    match canonical_character_dir_within_root(project_root, &canon_parent) {
        Ok(again) if again == canon_parent => {}
        Ok(again) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "refusing to replace {}: parent directory changed to {} during save",
                full.display(),
                again.display()
            ));
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    let dest = canon_parent.join(&file_name);
    if create_only {
        if let Err(err) = check_create_only_character_disk_collision(
            project_root,
            &canon_parent,
            &file_name,
            contents,
        ) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        match fs::hard_link(&tmp_path, &dest) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp_path);
            }
            Err(link_err) if link_err.kind() == std::io::ErrorKind::Unsupported => {
                let mut created_dest = false;
                let direct_res = (|| -> std::io::Result<()> {
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&dest)?;
                    created_dest = true;
                    file.write_all(contents.as_bytes())?;
                    file.sync_all()
                })();
                let _ = fs::remove_file(&tmp_path);
                if let Err(create_err) = direct_res {
                    if created_dest {
                        let _ = fs::remove_file(&dest);
                    }
                    return Err(format!(
                        "refusing to overwrite existing `{}` on first save: {create_err}",
                        full.display()
                    ));
                }
            }
            Err(link_err) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!(
                    "refusing to overwrite existing `{}` on first save: {link_err}",
                    full.display()
                ));
            }
        }
    } else if let Err(rename_err) = fs::rename(&tmp_path, &dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed atomically replacing {}: {rename_err}",
            full.display()
        ));
    }
    Ok(())
}

fn collect_char_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_char_files_recursive(&path, out);
        } else if path.is_file() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.to_ascii_lowercase().ends_with(".char.hson") {
                out.push(path);
            }
        }
    }
}

fn unique_suffixed_name<F>(base: &str, suffix: &str, exists: F) -> String
where
    F: Fn(&str) -> bool,
{
    let first = if suffix == "_" {
        format!("{base}_2")
    } else {
        format!("{base}{suffix}")
    };
    if !exists(&first) {
        return first;
    }
    let mut n = 2usize;
    loop {
        let cand = if suffix == "_" {
            format!("{base}_{n}")
        } else {
            format!("{base}{suffix}_{n}")
        };
        if !exists(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn fmt_num(v: f32) -> String {
    if (v - v.round()).abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn as_f32(v: &HsonValue) -> Option<f32> {
    match v {
        HsonValue::Integer(i) => Some(*i as f32),
        HsonValue::Unsigned(u) => Some(*u as f32),
        HsonValue::Float(f) => Some(*f as f32),
        _ => None,
    }
}

fn as_u8(v: &HsonValue) -> Option<u8> {
    match v {
        HsonValue::Integer(i) => Some((*i).clamp(0, 255) as u8),
        HsonValue::Unsigned(u) => Some((*u).min(255) as u8),
        HsonValue::Float(f) => Some(f.clamp(0.0, 255.0) as u8),
        _ => None,
    }
}

fn parse_vec2(v: Option<&HsonValue>) -> Option<[f32; 2]> {
    let items = match v? {
        HsonValue::Array(a) if a.len() == 2 => a,
        _ => return None,
    };
    Some([as_f32(&items[0])?, as_f32(&items[1])?])
}

fn parse_vec3(v: Option<&HsonValue>) -> Option<[f32; 3]> {
    let items = match v? {
        HsonValue::Array(a) if a.len() == 3 => a,
        _ => return None,
    };
    Some([as_f32(&items[0])?, as_f32(&items[1])?, as_f32(&items[2])?])
}

fn parse_uvec2(v: Option<&HsonValue>) -> Option<[u32; 2]> {
    let items = match v? {
        HsonValue::Array(a) if a.len() == 2 => a,
        _ => return None,
    };
    let x = as_f32(&items[0])?.round().max(1.0) as u32;
    let y = as_f32(&items[1])?.round().max(1.0) as u32;
    Some([x, y])
}

fn parse_duration_ms_value(v: &HsonValue) -> Option<u32> {
    match v {
        HsonValue::Integer(i) => Some((*i).max(0) as u32),
        HsonValue::Unsigned(u) => Some((*u).min(u32::MAX as u64) as u32),
        HsonValue::Float(f) => Some(((*f).max(0.0) * 1000.0).round() as u32),
        HsonValue::String(s) => {
            let trimmed = s.trim();
            if let Some(ms) = trimmed.strip_suffix("ms") {
                ms.trim().parse::<f64>().ok().map(|v| v.max(0.0).round() as u32)
            } else if let Some(sec) = trimmed.strip_suffix('s') {
                sec.trim()
                    .parse::<f64>()
                    .ok()
                    .map(|v| (v.max(0.0) * 1000.0).round() as u32)
            } else {
                trimmed.parse::<f64>().ok().map(|v| v.max(0.0).round() as u32)
            }
        }
        _ => None,
    }
}

fn parse_optional_fade_ms(fade: Option<&HsonValue>, fade_ms: Option<&HsonValue>) -> Option<u32> {
    if let Some(v) = fade_ms
        && let Some(ms) = as_f32(v)
    {
        return Some(ms.max(0.0).round() as u32);
    }
    fade.and_then(parse_duration_ms_value)
}

fn parse_motion_entry(val: &HsonValue, fallback_id: &str) -> CharacterMotionDoc {
    match val {
        HsonValue::String(s) => CharacterMotionDoc {
            clip: s.clone(),
            ..Default::default()
        },
        HsonValue::Map(m) => {
            let clip = m
                .get("clip")
                .or_else(|| m.get("preset"))
                .and_then(HsonValue::as_str)
                .unwrap_or(fallback_id)
                .to_string();
            let looped = m
                .get("looped")
                .and_then(HsonValue::as_bool)
                .unwrap_or(true);
            let speed = m.get("speed").and_then(as_f32).unwrap_or(1.0);
            let frames = match m.get("frames") {
                Some(HsonValue::Array(arr)) => arr
                    .iter()
                    .filter_map(HsonValue::as_str)
                    .map(ToString::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            let fps = m.get("fps").and_then(as_f32).unwrap_or(12.0);
            let layout = m
                .get("layout")
                .and_then(HsonValue::as_str)
                .map(ToString::to_string);
            CharacterMotionDoc {
                clip,
                looped,
                speed,
                frames,
                fps,
                layout,
            }
        }
        _ => CharacterMotionDoc {
            clip: fallback_id.to_string(),
            ..Default::default()
        },
    }
}

fn parse_motions(val: Option<&HsonValue>) -> BTreeMap<String, CharacterMotionDoc> {
    let mut out = BTreeMap::new();
    match val {
        Some(HsonValue::Map(mm)) => {
            for (id, entry) in mm {
                out.insert(id.clone(), parse_motion_entry(entry, id));
            }
        }
        Some(HsonValue::Array(arr)) => {
            for entry in arr {
                if let Some(m) = entry.as_map()
                    && let Some(id) = m.get("id").and_then(HsonValue::as_str)
                {
                    out.insert(id.to_string(), parse_motion_entry(entry, id));
                }
            }
        }
        _ => {}
    }
    out
}

fn parse_transitions(val: Option<&HsonValue>) -> Vec<CharacterTransitionDoc> {
    let mut out = Vec::new();
    let Some(HsonValue::Array(arr)) = val else {
        return out;
    };
    for item in arr {
        let Some(m) = item.as_map() else {
            continue;
        };
        let Some(from) = m.get("from").and_then(HsonValue::as_str) else {
            continue;
        };
        let Some(to) = m.get("to").and_then(HsonValue::as_str) else {
            continue;
        };
        let Some(clip) = m.get("clip").and_then(HsonValue::as_str) else {
            continue;
        };
        let entry_fade_ms = parse_optional_fade_ms(
            m.get("entry_fade").or_else(|| m.get("entryFade")),
            m.get("entry_fade_ms").or_else(|| m.get("entryFadeMs")),
        );
        let exit_fade_ms = parse_optional_fade_ms(
            m.get("exit_fade").or_else(|| m.get("exitFade")),
            m.get("exit_fade_ms").or_else(|| m.get("exitFadeMs")),
        );
        out.push(CharacterTransitionDoc {
            from: from.to_string(),
            to: to.to_string(),
            clip: clip.to_string(),
            entry_fade_ms,
            exit_fade_ms,
        });
    }
    out
}

fn parse_video_doc(map: &HsonMap, kind: ActorKind, slots: &mut Vec<String>) -> CharacterVideoDoc {
    let mut doc = CharacterVideoDoc::default();
    let section = map.get("video").and_then(HsonValue::as_map);

    if let Some(s) = section
        .and_then(|v| v.get("scale"))
        .or_else(|| (kind == ActorKind::Video).then(|| map.get("scale")).flatten())
        .and_then(as_f32)
    {
        doc.scale = s;
    }
    if let Some(off) = parse_vec2(
        section
            .and_then(|v| v.get("offset"))
            .or_else(|| (kind == ActorKind::Video).then(|| map.get("offset")).flatten()),
    ) {
        doc.offset = off;
    }
    doc.size = parse_vec2(
        section
            .and_then(|v| v.get("size"))
            .or_else(|| (kind == ActorKind::Video).then(|| map.get("size")).flatten()),
    );

    let mut parse_poses_map = |poses_map: &HsonMap| {
        for (pose_name, pval) in poses_map {
            let entry = match pval {
                HsonValue::String(s) => CharacterVideoPoseDoc {
                    slot: None,
                    clip: Some(s.clone()),
                    motion: None,
                },
                HsonValue::Map(pm) => {
                    let slot = pm.get("slot").and_then(HsonValue::as_str).map(ToString::to_string);
                    if let Some(ref s) = slot
                        && !slots.iter().any(|existing| existing == s)
                    {
                        slots.push(s.clone());
                    }
                    CharacterVideoPoseDoc {
                        slot,
                        clip: pm.get("clip").and_then(HsonValue::as_str).map(ToString::to_string),
                        motion: pm.get("motion").and_then(HsonValue::as_str).map(ToString::to_string),
                    }
                }
                _ => continue,
            };
            doc.poses.insert(pose_name.clone(), entry);
        }
    };
    if kind == ActorKind::Video
        && let Some(HsonValue::Map(top_poses)) = map.get("poses")
    {
        parse_poses_map(top_poses);
    }
    if let Some(HsonValue::Map(sec_poses)) = section.and_then(|v| v.get("poses")) {
        parse_poses_map(sec_poses);
    }
    doc
}

fn parse_gltf_doc(map: &HsonMap, kind: ActorKind, slots: &mut Vec<String>) -> CharacterGltfDoc {
    let mut doc = CharacterGltfDoc::default();
    let section = map.get("gltf").and_then(HsonValue::as_map);

    if let Some(model) = section
        .and_then(|g| g.get("model"))
        .or_else(|| map.get("model"))
        .and_then(HsonValue::as_str)
    {
        doc.model = model.to_string();
    }
    if let Some(s) = section
        .and_then(|g| g.get("scale"))
        .or_else(|| (kind == ActorKind::Gltf).then(|| map.get("scale")).flatten())
        .and_then(as_f32)
    {
        doc.scale = s;
    }
    if let Some(off) = parse_vec2(
        section
            .and_then(|g| g.get("offset"))
            .or_else(|| (kind == ActorKind::Gltf).then(|| map.get("offset")).flatten()),
    ) {
        doc.offset = off;
    }
    if let Some(cam_map) = section
        .and_then(|g| g.get("camera"))
        .or_else(|| map.get("camera"))
        .and_then(HsonValue::as_map)
    {
        if let Some(d) = cam_map.get("distance").and_then(as_f32) {
            doc.camera.distance = d;
        }
        if let Some(fov) = cam_map
            .get("fov_deg")
            .or_else(|| cam_map.get("fovDeg"))
            .or_else(|| cam_map.get("fov"))
            .and_then(as_f32)
        {
            doc.camera.fov_deg = fov;
        }
        if let Some(la) = parse_vec3(cam_map.get("look_at").or_else(|| cam_map.get("lookAt"))) {
            doc.camera.look_at = la;
        }
        if let Some(off) = parse_vec2(cam_map.get("offset")) {
            doc.camera.offset = off;
        }
        if let Some(res) = parse_uvec2(cam_map.get("resolution")) {
            doc.camera.resolution = res;
        }
        if let Some(li) = cam_map
            .get("light_intensity")
            .or_else(|| cam_map.get("lightIntensity"))
            .and_then(as_f32)
        {
            doc.camera.light_intensity = li;
        }
    }

    if let Some(shading_val) = section
        .and_then(|g| g.get("shading"))
        .or_else(|| (kind == ActorKind::Gltf).then(|| map.get("shading")).flatten())
        && let Ok(parsed_shading) = hson::from_value::<GltfShadingConfig>(shading_val.clone())
    {
        doc.shading = parsed_shading;
    }

    let mut parse_poses_map = |poses_map: &HsonMap| {
        for (pose_name, pval) in poses_map {
            let Some(pm) = pval.as_map() else {
                continue;
            };
            let slot = pm.get("slot").and_then(HsonValue::as_str).map(ToString::to_string);
            if let Some(ref s) = slot
                && !slots.iter().any(|existing| existing == s)
            {
                slots.push(s.clone());
            }
            let mut morphs = BTreeMap::new();
            if let Some(HsonValue::Map(mmap)) = pm.get("morphs") {
                for (mname, mval) in mmap {
                    if let Some(w) = as_f32(mval) {
                        morphs.insert(mname.clone(), w.clamp(0.0, 1.0));
                    }
                }
            }
            let show_nodes = match pm.get("show_nodes").or_else(|| pm.get("showNodes")) {
                Some(HsonValue::Array(arr)) => arr
                    .iter()
                    .filter_map(HsonValue::as_str)
                    .map(ToString::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            let hide_nodes = match pm.get("hide_nodes").or_else(|| pm.get("hideNodes")) {
                Some(HsonValue::Array(arr)) => arr
                    .iter()
                    .filter_map(HsonValue::as_str)
                    .map(ToString::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            doc.poses.insert(
                pose_name.clone(),
                CharacterGltfPoseDoc {
                    slot,
                    morphs,
                    show_nodes,
                    hide_nodes,
                },
            );
        }
    };
    if kind == ActorKind::Gltf
        && let Some(HsonValue::Map(top_poses)) = map.get("poses")
    {
        parse_poses_map(top_poses);
    }
    if let Some(HsonValue::Map(sec_poses)) = section.and_then(|g| g.get("poses")) {
        parse_poses_map(sec_poses);
    }
    doc
}

fn fmt_vec3_hson(v: [f32; 3]) -> String {
    format!("[{}, {}, {}]", fmt_num(v[0]), fmt_num(v[1]), fmt_num(v[2]))
}

fn vec3_ne(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() > 1e-4 || (a[1] - b[1]).abs() > 1e-4 || (a[2] - b[2]).abs() > 1e-4
}

fn format_toon_material_override(ov: &ToonMaterialOverride) -> String {
    let mut fields = Vec::new();
    if let Some(c) = ov.shade_color {
        fields.push(format!("shadeColor: {}", fmt_vec3_hson(c)));
    }
    if let Some(v) = ov.threshold {
        fields.push(format!("threshold: {}", fmt_num(v)));
    }
    if let Some(v) = ov.softness {
        fields.push(format!("softness: {}", fmt_num(v)));
    }
    if let Some(v) = ov.shading_weight {
        fields.push(format!("shadingWeight: {}", fmt_num(v)));
    }
    if let Some(v) = ov.specular_strength {
        fields.push(format!("specularStrength: {}", fmt_num(v)));
    }
    if let Some(v) = ov.specular_threshold {
        fields.push(format!("specularThreshold: {}", fmt_num(v)));
    }
    if let Some(v) = ov.rim_strength {
        fields.push(format!("rimStrength: {}", fmt_num(v)));
    }
    if let Some(v) = ov.rim_width {
        fields.push(format!("rimWidth: {}", fmt_num(v)));
    }
    if let Some(c) = ov.rim_color {
        fields.push(format!("rimColor: {}", fmt_vec3_hson(c)));
    }
    if let Some(v) = ov.outline_width {
        fields.push(format!("outlineWidth: {}", fmt_num(v)));
    }
    if let Some(c) = ov.outline_color {
        fields.push(format!("outlineColor: {}", fmt_vec3_hson(c)));
    }
    if let Some(v) = ov.is_face {
        fields.push(format!("isFace: {v}"));
    }
    if let Some(v) = ov.face_normal_blend {
        fields.push(format!("faceNormalBlend: {}", fmt_num(v)));
    }
    if fields.is_empty() {
        ".{}".to_string()
    } else {
        format!(".{{ {} }}", fields.join(", "))
    }
}

fn write_gltf_shading_hson(out: &mut String, shading: &GltfShadingConfig) {
    let GltfShadingConfig::Toon(cfg) = shading else {
        return;
    };
    let def = ToonConfig::default();
    if *cfg == def {
        out.push_str("    shading: \"toon\",\n");
        return;
    }

    out.push_str("    shading: .{\n");
    out.push_str("        kind: \"toon\",\n");
    if vec3_ne(cfg.shade_color, def.shade_color) {
        out.push_str(&format!(
            "        shadeColor: {},\n",
            fmt_vec3_hson(cfg.shade_color)
        ));
    }
    if (cfg.threshold - def.threshold).abs() > 1e-4 {
        out.push_str(&format!("        threshold: {},\n", fmt_num(cfg.threshold)));
    }
    if (cfg.softness - def.softness).abs() > 1e-4 {
        out.push_str(&format!("        softness: {},\n", fmt_num(cfg.softness)));
    }
    if (cfg.shading_weight - def.shading_weight).abs() > 1e-4 {
        out.push_str(&format!(
            "        shadingWeight: {},\n",
            fmt_num(cfg.shading_weight)
        ));
    }
    if (cfg.specular_strength - def.specular_strength).abs() > 1e-4 {
        out.push_str(&format!(
            "        specularStrength: {},\n",
            fmt_num(cfg.specular_strength)
        ));
    }
    if (cfg.specular_threshold - def.specular_threshold).abs() > 1e-4 {
        out.push_str(&format!(
            "        specularThreshold: {},\n",
            fmt_num(cfg.specular_threshold)
        ));
    }
    if (cfg.rim_strength - def.rim_strength).abs() > 1e-4 {
        out.push_str(&format!(
            "        rimStrength: {},\n",
            fmt_num(cfg.rim_strength)
        ));
    }
    if (cfg.rim_width - def.rim_width).abs() > 1e-4 {
        out.push_str(&format!("        rimWidth: {},\n", fmt_num(cfg.rim_width)));
    }
    if vec3_ne(cfg.rim_color, def.rim_color) {
        out.push_str(&format!(
            "        rimColor: {},\n",
            fmt_vec3_hson(cfg.rim_color)
        ));
    }
    if (cfg.outline_width - def.outline_width).abs() > 1e-4 {
        out.push_str(&format!(
            "        outlineWidth: {},\n",
            fmt_num(cfg.outline_width)
        ));
    }
    if vec3_ne(cfg.outline_color, def.outline_color) {
        out.push_str(&format!(
            "        outlineColor: {},\n",
            fmt_vec3_hson(cfg.outline_color)
        ));
    }
    if let Some(ref anchor) = cfg.face_anchor {
        out.push_str(&format!("        faceAnchor: {},\n", quote(anchor)));
    }
    if vec3_ne(cfg.face_forward, def.face_forward) {
        out.push_str(&format!(
            "        faceForward: {},\n",
            fmt_vec3_hson(cfg.face_forward)
        ));
    }
    if vec3_ne(cfg.face_up, def.face_up) {
        out.push_str(&format!("        faceUp: {},\n", fmt_vec3_hson(cfg.face_up)));
    }
    if let Some(center) = cfg.face_center {
        out.push_str(&format!(
            "        faceCenter: {},\n",
            fmt_vec3_hson(center)
        ));
    }
    if (cfg.face_normal_blend - def.face_normal_blend).abs() > 1e-4 {
        out.push_str(&format!(
            "        faceNormalBlend: {},\n",
            fmt_num(cfg.face_normal_blend)
        ));
    }
    if !cfg.materials.is_empty() {
        out.push_str("        materials: .{\n");
        for (mat_name, ov) in &cfg.materials {
            out.push_str(&format!(
                "            {}: {},\n",
                quote(mat_name),
                format_toon_material_override(ov)
            ));
        }
        out.push_str("        },\n");
    }
    out.push_str("    },\n");
}

fn parse_vec4(v: Option<&HsonValue>) -> Option<[f32; 4]> {
    let items = match v? {
        HsonValue::Array(a) if a.len() == 4 => a,
        _ => return None,
    };
    Some([
        as_f32(&items[0])?,
        as_f32(&items[1])?,
        as_f32(&items[2])?,
        as_f32(&items[3])?,
    ])
}

fn parse_rgba_u8(v: Option<&HsonValue>) -> Option<[u8; 4]> {
    let items = match v? {
        HsonValue::Array(a) if a.len() == 4 => a,
        _ => return None,
    };
    Some([
        as_f32(&items[0])?.clamp(0.0, 255.0) as u8,
        as_f32(&items[1])?.clamp(0.0, 255.0) as u8,
        as_f32(&items[2])?.clamp(0.0, 255.0) as u8,
        as_f32(&items[3])?.clamp(0.0, 255.0) as u8,
    ])
}

// ===========================================================================
// Lossless `HsonSourceBackend`, `PropertySession` & `CharacterPreviewSink`
// ===========================================================================

const MAX_RECORDED_CHAR_PREVIEW_MESSAGES: usize = 128;

/// Shared state updated by [`CharacterPreviewSink`] during 60Hz `PropertySession` scrubs,
/// commits, and cancellations (Astra Review §8).
#[derive(Clone, Debug, Default)]
pub struct CharacterPreviewSinkState {
    pub last_sequence: u64,
    pub last_project_generation: u64,
    pub pending_refresh: bool,
    pub last_was_cancel: bool,
    pub messages: Vec<PreviewMessage>,
}

impl CharacterPreviewSinkState {
    pub fn take_pending_refresh(&mut self) -> bool {
        std::mem::replace(&mut self.pending_refresh, false)
    }
}

pub type CharacterPreviewSinkHandle = Arc<Mutex<CharacterPreviewSinkState>>;

/// Orthogonal character canvas preview adapter implementing [`PreviewSink`] (Astra Review §8).
#[derive(Clone, Debug)]
pub struct CharacterPreviewSink {
    state: CharacterPreviewSinkHandle,
}

impl CharacterPreviewSink {
    pub fn new() -> (Self, CharacterPreviewSinkHandle) {
        let handle = Arc::new(Mutex::new(CharacterPreviewSinkState::default()));
        (
            Self {
                state: Arc::clone(&handle),
            },
            handle,
        )
    }
}

impl PreviewSink for CharacterPreviewSink {
    fn supports(&self, capability: PreviewCapability) -> bool {
        matches!(
            capability,
            PreviewCapability::LocalOnly
                | PreviewCapability::LiveOverride
                | PreviewCapability::DebouncedReload
        )
    }

    fn push_preview(&mut self, message: PreviewMessage) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        if message.sequence < guard.last_sequence {
            return;
        }
        guard.last_sequence = message.sequence;
        guard.last_project_generation = message.project_generation;
        guard.pending_refresh = true;
        guard.last_was_cancel = matches!(message.kind, PreviewPayload::Cancel { .. });
        if guard.messages.len() >= MAX_RECORDED_CHAR_PREVIEW_MESSAGES {
            let excess = guard.messages.len() + 1 - MAX_RECORDED_CHAR_PREVIEW_MESSAGES;
            guard.messages.drain(..excess);
        }
        guard.messages.push(message);
    }

    fn clear_session(&mut self, session_id: SessionId) {
        if let Ok(mut guard) = self.state.lock() {
            guard.messages.retain(|m| m.session_id != session_id);
        }
    }
}

/// Authoritative domain decoder validator registered for `CharacterDefinition` (`*.char.hson`)
/// on [`HsonSourceBackend`] (Astra Review §7.5).
pub fn validate_character_hson_source(source: &str) -> Result<(), String> {
    let doc = CharacterDocument::parse(source)?;
    if doc.name.trim().is_empty() {
        return Err("character `name` must not be empty".to_string());
    }
    if !doc.scale.is_finite() || doc.scale <= 0.0 {
        return Err("character `scale` must be finite and positive".to_string());
    }
    if !doc.offset.into_iter().all(f32::is_finite) {
        return Err("character `offset` must be finite".to_string());
    }
    if !doc.video.scale.is_finite() || doc.video.scale <= 0.0 {
        return Err("video character `scale` must be finite and positive".to_string());
    }
    if !doc.video.offset.into_iter().all(f32::is_finite) {
        return Err("video character `offset` must be finite".to_string());
    }
    if !doc.gltf.scale.is_finite() || doc.gltf.scale <= 0.0 {
        return Err("gltf character `scale` must be finite and positive".to_string());
    }
    if !doc.gltf.offset.into_iter().all(f32::is_finite) {
        return Err("gltf character `offset` must be finite".to_string());
    }
    for (part_id, part) in &doc.parts {
        if !part.offset.into_iter().all(f32::is_finite) {
            return Err(format!("part `{part_id}` offset must be finite"));
        }
        if !part.scale.is_finite() || !(0.0..=16.0).contains(&part.scale) {
            return Err(format!("part `{part_id}` scale must be in 0.0..=16.0"));
        }
        if !part.pivot.into_iter().all(f32::is_finite) {
            return Err(format!("part `{part_id}` pivot must be finite"));
        }
        if !part.layer.is_finite() {
            return Err(format!("part `{part_id}` layer must be finite"));
        }
        if let Some(rect) = part.rect
            && !rect.into_iter().all(f32::is_finite)
        {
            return Err(format!("part `{part_id}` rect must be finite"));
        }
    }
    let cam = &doc.gltf.camera;
    if !cam.distance.is_finite() || cam.distance <= 0.0 {
        return Err("gltf camera `distance` must be finite and positive".to_string());
    }
    if !cam.fov_deg.is_finite() || !(1.0..=179.0).contains(&cam.fov_deg) {
        return Err("gltf camera `fov_deg` must be in 1.0..=179.0".to_string());
    }
    if !cam.look_at.into_iter().all(f32::is_finite) || !cam.offset.into_iter().all(f32::is_finite) {
        return Err("gltf camera `look_at` and `offset` must be finite".to_string());
    }
    if !cam.light_intensity.is_finite() || cam.light_intensity < 0.0 {
        return Err("gltf camera `light_intensity` must be finite and non-negative".to_string());
    }
    for (motion_id, motion) in &doc.motions {
        if !motion.speed.is_finite() || motion.speed <= 0.0 {
            return Err(format!("motion `{motion_id}` speed must be positive"));
        }
    }
    if let GltfShadingConfig::Toon(cfg) = &doc.gltf.shading {
        cfg.validate()?;
    }
    Ok(())
}

/// Builds a [`PropertySession`] configured with `hiraku_engine::authoring::data_schema_bundle()`,
/// the `CharacterDefinition` lossless HSON validator, and a live [`CharacterPreviewSink`].
pub fn build_character_property_session() -> (PropertySession, CharacterPreviewSinkHandle) {
    let mut session = PropertySession::new()
        .with_schema_bundles(vec![hiraku_engine::authoring::data_schema_bundle()]);
    session
        .hson_backend
        .register_validator("CharacterDefinition", validate_character_hson_source);
    let (sink, handle) = CharacterPreviewSink::new();
    session.set_preview_sink(Box::new(sink));
    (session, handle)
}

pub fn character_root_target() -> TargetId {
    TargetId::hson_root(StructSchemaRef::from("CharacterDefinition"))
}

pub fn character_property_address(rel_path: &str, path: PropertyPath) -> PropertyAddress {
    PropertyAddress::new(rel_path, character_root_target(), path)
}

fn live_char_schema(id: &str, label: &str, domain: ValueDomain) -> PropertySchema {
    let mut prop = PropertySchema::new(id, domain);
    prop.meta.label = label.to_owned();
    prop.meta.preview = PreviewCapability::LiveOverride;
    prop
}

pub fn char_name_schema() -> PropertySchema {
    live_char_schema("name", "Character ID", ValueDomain::String)
}

pub fn char_kind_schema() -> PropertySchema {
    live_char_schema(
        "kind",
        "Actor Mode",
        ValueDomain::Enum(EnumSchemaRef::from("CharacterKind")),
    )
}

pub fn char_scale_schema() -> PropertySchema {
    let mut prop = live_char_schema("scale", "Scale", ValueDomain::Float);
    prop.subtype = PropertySubType::Multiplier;
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.1),
            soft_max: Some(3.0),
            hard_min: Some(0.01),
            hard_max: Some(16.0),
            step: 0.01,
            precision: Some(3),
            unit: PropertyUnit::Multiplier,
        },
        NumericContract {
            min: Some(0.0001),
            max: Some(100.0),
            allow_nan: false,
        },
    ));
    prop
}

pub fn char_offset_schema() -> PropertySchema {
    let mut prop = live_char_schema(
        "offset",
        "Offset",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    prop.subtype = PropertySubType::Vec2Position;
    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(-2048.0),
        soft_max: Some(2048.0),
        hard_min: None,
        hard_max: None,
        step: 1.0,
        precision: Some(3),
        unit: PropertyUnit::Pixels,
    }));
    prop
}

pub fn char_default_fade_schema() -> PropertySchema {
    let mut prop = live_char_schema("defaultFadeMs", "Default Fade (ms)", ValueDomain::Int);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(2_000.0),
            hard_min: Some(0.0),
            hard_max: Some(60_000.0),
            step: 10.0,
            precision: Some(0),
            unit: PropertyUnit::Milliseconds,
        },
        NumericContract::bounded(0.0, 3_600_000.0),
    ));
    prop
}

pub fn char_string_prop_schema(id: &str, label: &str) -> PropertySchema {
    live_char_schema(id, label, ValueDomain::String)
}

pub fn char_bool_prop_schema(id: &str, label: &str) -> PropertySchema {
    live_char_schema(id, label, ValueDomain::Bool)
}

pub fn char_string_list_schema(id: &str, label: &str) -> PropertySchema {
    live_char_schema(
        id,
        label,
        ValueDomain::List {
            item: Box::new(PropertySchema::new("item", ValueDomain::String)),
            min_len: None,
            max_len: None,
        },
    )
}

pub fn part_offset_schema() -> PropertySchema {
    char_offset_schema()
}

pub fn part_scale_schema() -> PropertySchema {
    let mut prop = live_char_schema("scale", "Part Scale", ValueDomain::Float);
    prop.subtype = PropertySubType::Multiplier;
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.1),
            soft_max: Some(3.0),
            hard_min: Some(0.0),
            hard_max: Some(16.0),
            step: 0.01,
            precision: Some(3),
            unit: PropertyUnit::Multiplier,
        },
        NumericContract::bounded(0.0, 16.0),
    ));
    prop
}

pub fn part_pivot_schema() -> PropertySchema {
    let mut prop = live_char_schema(
        "pivot",
        "Pivot",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    prop.subtype = PropertySubType::Vec2Position;
    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(-2048.0),
        soft_max: Some(2048.0),
        hard_min: None,
        hard_max: None,
        step: 1.0,
        precision: Some(3),
        unit: PropertyUnit::Pixels,
    }));
    prop
}

pub fn part_layer_schema() -> PropertySchema {
    let mut prop = live_char_schema("layer", "Layer Order", ValueDomain::Float);
    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(-100.0),
        soft_max: Some(200.0),
        hard_min: None,
        hard_max: None,
        step: 1.0,
        precision: Some(3),
        unit: PropertyUnit::None,
    }));
    prop
}

pub fn part_color_schema() -> PropertySchema {
    let mut prop = live_char_schema("color", "Tint Color", ValueDomain::Color);
    prop.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(255.0),
            hard_min: Some(0.0),
            hard_max: Some(255.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(0.0, 255.0),
    ));
    prop
}

pub fn part_blend_schema() -> PropertySchema {
    live_char_schema(
        "blend",
        "Blend Mode",
        ValueDomain::Enum(EnumSchemaRef::from("CharacterBlendMode")),
    )
}

pub fn part_rect_schema() -> PropertySchema {
    let mut prop = live_char_schema(
        "rect",
        "Atlas Sub-Rect",
        ValueDomain::VecN {
            dim: 4,
            scalar: ScalarKind::Float,
        },
    );
    prop.subtype = PropertySubType::RectEdges4;
    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(0.0),
        soft_max: Some(4096.0),
        hard_min: Some(0.0),
        hard_max: None,
        step: 1.0,
        precision: Some(3),
        unit: PropertyUnit::Pixels,
    }));
    prop
}

pub fn part_mask_ref_schema() -> PropertySchema {
    let mut prop = live_char_schema("ref", "Mask Ref", ValueDomain::Int);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(16.0),
            hard_min: Some(0.0),
            hard_max: Some(255.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(0.0, 255.0),
    ));
    prop
}

pub fn gltf_cam_dist_schema() -> PropertySchema {
    let mut prop = live_char_schema("distance", "Camera Distance", ValueDomain::Float);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.5),
            soft_max: Some(10.0),
            hard_min: Some(0.05),
            hard_max: Some(100.0),
            step: 0.05,
            precision: Some(2),
            unit: PropertyUnit::Meters,
        },
        NumericContract {
            min: Some(0.0001),
            max: None,
            allow_nan: false,
        },
    ));
    prop
}

pub fn gltf_cam_fov_schema() -> PropertySchema {
    let mut prop = live_char_schema("fovDeg", "Vertical FOV", ValueDomain::Float);
    prop.subtype = PropertySubType::AngleDeg;
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(15.0),
            soft_max: Some(90.0),
            hard_min: Some(1.0),
            hard_max: Some(175.0),
            step: 0.5,
            precision: Some(1),
            unit: PropertyUnit::Degrees,
        },
        NumericContract::bounded(1.0, 179.0),
    ));
    prop
}

pub fn gltf_cam_light_schema() -> PropertySchema {
    let mut prop = live_char_schema("lightIntensity", "Light Intensity", ValueDomain::Float);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(5.0),
            hard_min: Some(0.0),
            hard_max: Some(100.0),
            step: 0.05,
            precision: Some(2),
            unit: PropertyUnit::Multiplier,
        },
        NumericContract {
            min: Some(0.0),
            max: None,
            allow_nan: false,
        },
    ));
    prop
}

pub fn gltf_cam_look_at_schema() -> PropertySchema {
    let mut prop = live_char_schema(
        "lookAt",
        "Look-At Target",
        ValueDomain::VecN {
            dim: 3,
            scalar: ScalarKind::Float,
        },
    );
    prop.subtype = PropertySubType::Vec3Position;
    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(-10.0),
        soft_max: Some(10.0),
        hard_min: None,
        hard_max: None,
        step: 0.02,
        precision: Some(3),
        unit: PropertyUnit::Meters,
    }));
    prop
}

pub fn gltf_cam_offset_schema() -> PropertySchema {
    char_offset_schema()
}

pub fn gltf_cam_resolution_schema() -> PropertySchema {
    let mut prop = live_char_schema(
        "resolution",
        "Render Resolution",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::UInt,
        },
    );
    prop.subtype = PropertySubType::Vec2Size;
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(256.0),
            soft_max: Some(4_096.0),
            hard_min: Some(16.0),
            hard_max: Some(8_192.0),
            step: 16.0,
            precision: Some(0),
            unit: PropertyUnit::Pixels,
        },
        NumericContract::bounded(1.0, 16_384.0),
    ));
    prop
}

pub fn gltf_toon_shading_record_schema() -> PropertySchema {
    let mut prop = live_char_schema(
        "shading",
        "Toon Shading",
        ValueDomain::Struct(StructSchemaRef::from("GltfToonShading")),
    );
    prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: None,
        soft_max: None,
        hard_min: None,
        hard_max: None,
        step: 0.01,
        precision: Some(3),
        unit: PropertyUnit::None,
    }));
    prop
}

pub fn gltf_toon_outline_width_schema() -> PropertySchema {
    let mut prop = live_char_schema("outlineWidth", "Outline Width", ValueDomain::Float);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(4.0),
            hard_min: Some(0.0),
            hard_max: Some(32.0),
            step: 0.05,
            precision: Some(2),
            unit: PropertyUnit::Pixels,
        },
        NumericContract {
            min: Some(0.0),
            max: None,
            allow_nan: false,
        },
    ));
    prop
}

pub fn gltf_toon_softness_schema() -> PropertySchema {
    let mut prop = live_char_schema("softness", "Band Softness", ValueDomain::Float);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.001),
            soft_max: Some(0.25),
            hard_min: Some(0.001),
            hard_max: Some(1.0),
            step: 0.005,
            precision: Some(3),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(0.001, 1.0),
    ));
    prop
}

pub fn gltf_toon_rgb_color_schema(id: &str, label: &str) -> PropertySchema {
    let mut prop = live_char_schema(id, label, ValueDomain::Color);
    prop.subtype = PropertySubType::ColorSrgb {
        alpha: false,
        encoding: ColorEncoding::Float01,
    };
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(1.0),
            hard_min: Some(0.0),
            hard_max: Some(1.0),
            step: 0.01,
            precision: Some(3),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(0.0, 1.0),
    ));
    prop
}

pub fn gltf_morph_weight_schema() -> PropertySchema {
    let mut prop = live_char_schema("weight", "Morph Weight", ValueDomain::Float);
    prop.subtype = PropertySubType::Factor;
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(1.0),
            hard_min: Some(0.0),
            hard_max: Some(1.0),
            step: 0.01,
            precision: Some(3),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(-10.0, 10.0),
    ));
    prop
}

pub fn motion_speed_schema() -> PropertySchema {
    let mut prop = live_char_schema("speed", "Motion Speed", ValueDomain::Float);
    prop.subtype = PropertySubType::Multiplier;
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.1),
            soft_max: Some(3.0),
            hard_min: Some(0.01),
            hard_max: Some(16.0),
            step: 0.05,
            precision: Some(2),
            unit: PropertyUnit::Multiplier,
        },
        NumericContract {
            min: Some(0.0001),
            max: None,
            allow_nan: false,
        },
    ));
    prop
}

pub fn transition_fade_ms_schema(id: &str, label: &str) -> PropertySchema {
    let mut prop = live_char_schema(id, label, ValueDomain::Int);
    prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(2_000.0),
            hard_min: Some(0.0),
            hard_max: Some(60_000.0),
            step: 10.0,
            precision: Some(0),
            unit: PropertyUnit::Milliseconds,
        },
        NumericContract::bounded(0.0, 3_600_000.0),
    ));
    prop
}

// ---------------------------------------------------------------------------
// Alias-Preserving Path & Spelling Resolution (`hiraku_hson::parse_spanned`)
// ---------------------------------------------------------------------------

fn resolve_map_alias<'a>(
    map: Option<&SpannedHsonMap>,
    preferred: &'a str,
    aliases: &[&'a str],
) -> &'a str {
    let Some(m) = map else {
        return preferred;
    };
    if m.contains_key(preferred) {
        return preferred;
    }
    for &alias in aliases {
        if m.contains_key(alias) {
            return alias;
        }
    }
    preferred
}

pub fn resolve_character_root_alias_path(
    source: &str,
    preferred: &str,
    aliases: &[&str],
) -> PropertyPath {
    let spanned = hson::parse_spanned(source).ok();
    let root_map = spanned.as_ref().and_then(|d| d.root.as_map());
    let key = resolve_map_alias(root_map, preferred, aliases);
    PropertyPath::field(key)
}

pub fn resolve_mode_scoped_field_path(
    source: &str,
    kind: ActorKind,
    preferred: &str,
    aliases: &[&str],
) -> PropertyPath {
    let section_name = match kind {
        ActorKind::Video => Some("video"),
        ActorKind::Gltf => Some("gltf"),
        ActorKind::Layered2d => None,
    };
    let spanned = hson::parse_spanned(source).ok();
    let root_map = spanned.as_ref().and_then(|d| d.root.as_map());
    if let Some(sec) = section_name
        && let Some(sec_map) = root_map
            .and_then(|m| m.get_value(sec))
            .and_then(|v| v.as_map())
    {
        let in_sec = sec_map.contains_key(preferred)
            || aliases.iter().any(|a| sec_map.contains_key(a));
        let in_root = root_map.is_some_and(|m| {
            m.contains_key(preferred) || aliases.iter().any(|a| m.contains_key(a))
        });
        if in_sec || !in_root {
            let key = resolve_map_alias(Some(sec_map), preferred, aliases);
            return PropertyPath::new(vec![
                PathSegment::Field(sec.to_owned()),
                PathSegment::Field(key.to_owned()),
            ]);
        }
    }
    let key = resolve_map_alias(root_map, preferred, aliases);
    PropertyPath::field(key)
}

pub fn resolve_gltf_camera_field_path(
    source: &str,
    preferred: &str,
    aliases: &[&str],
) -> PropertyPath {
    let spanned = hson::parse_spanned(source).ok();
    let root_map = spanned.as_ref().and_then(|d| d.root.as_map());
    if let Some(gltf_map) = root_map
        .and_then(|m| m.get_value("gltf"))
        .and_then(|v| v.as_map())
        && (gltf_map.contains_key("camera") || !root_map.is_some_and(|m| m.contains_key("camera")))
    {
        let cam_map = gltf_map.get_value("camera").and_then(|v| v.as_map());
        let key = resolve_map_alias(cam_map, preferred, aliases);
        return PropertyPath::new(vec![
            PathSegment::Field("gltf".to_owned()),
            PathSegment::Field("camera".to_owned()),
            PathSegment::Field(key.to_owned()),
        ]);
    }
    let cam_map = root_map
        .and_then(|m| m.get_value("camera"))
        .and_then(|v| v.as_map());
    let key = resolve_map_alias(cam_map, preferred, aliases);
    PropertyPath::new(vec![
        PathSegment::Field("camera".to_owned()),
        PathSegment::Field(key.to_owned()),
    ])
}

pub fn resolve_gltf_shading_base_path(source: &str) -> PropertyPath {
    resolve_mode_scoped_field_path(source, ActorKind::Gltf, "shading", &[])
}

pub fn resolve_poses_map_path(source: &str, kind: ActorKind) -> PropertyPath {
    resolve_mode_scoped_field_path(source, kind, "poses", &[])
}

pub fn part_field_path(part_id: &str, field: &str) -> PropertyPath {
    PropertyPath::new(vec![
        PathSegment::Field("parts".to_owned()),
        PathSegment::MapKey(part_id.to_owned()),
        PathSegment::Field(field.to_owned()),
    ])
}

/// Inspects `source` via `parse_spanned` to determine whether `path` is currently present in the
/// `.char.hson` tree (so absent vectors/colors can supply all channels on initial materialization).
pub fn is_character_hson_path_present(source: &str, path: &PropertyPath) -> bool {
    let Ok(spanned) = hson::parse_spanned(source) else {
        return false;
    };
    lookup_spanned_by_path(&spanned.root, path.segments()).is_some()
}

/// Preserves `.symbol` vs `"string"` spelling when updating an enum-like `.char.hson` field.
pub fn enum_write_preserving_style(source: &str, path: &PropertyPath, variant: &str) -> LeafWrite {
    if let Ok(spanned) = hson::parse_spanned(source)
        && let Some(val) = lookup_spanned_by_path(&spanned.root, path.segments())
        && matches!(val.kind, SpannedHsonKind::Symbol(_))
    {
        return LeafWrite::SelectVariant {
            variant: variant.to_owned(),
            payload: Vec::new(),
        };
    }
    LeafWrite::SetLiteral(PropertyLiteral::String(variant.to_owned()))
}

fn lookup_spanned_by_path<'a>(
    root: &'a hiraku_script::hson::SpannedHsonValue,
    segments: &[PathSegment],
) -> Option<&'a hiraku_script::hson::SpannedHsonValue> {
    let mut cur = root;
    for seg in segments {
        match seg {
            PathSegment::Field(k) | PathSegment::RootProp(k) | PathSegment::MapKey(k) => {
                cur = cur.as_map()?.get_value(k)?;
            }
            PathSegment::ListIndex(i) => {
                cur = &cur.as_seq()?.get(*i)?.value;
            }
            PathSegment::Channel(c) => {
                cur = &cur.as_seq()?.get(usize::from(*c))?.value;
            }
            _ => return None,
        }
    }
    Some(cur)
}

// ---------------------------------------------------------------------------
// Lossless Multi-Step & Spanned Key-Rename / Duplicate Operations
// ---------------------------------------------------------------------------

/// Atomic single-file HSON operation step executed sequentially through [`HsonSourceBackend`].
#[derive(Clone, Debug)]
pub enum CharacterBatchOp {
    Write {
        path: PropertyPath,
        schema: PropertySchema,
        write: LeafWrite,
    },
    RevertIfPresent {
        path: PropertyPath,
        schema: PropertySchema,
    },
}

/// Applies a sequence of [`CharacterBatchOp`]s losslessly against `source` using [`HsonSourceBackend`],
/// preserving all `//` and `/* */` comments, CRLF, formatting, and unknown extension fields, and
/// verifying `validate_character_hson_source` on the final output.
pub fn apply_character_hson_ops_to_source(
    source: &str,
    generation: u64,
    backend: &HsonSourceBackend,
    schemas: &[hiraku_schema::PluginSchemaBundle],
    rel_path: &str,
    ops: &[CharacterBatchOp],
) -> Result<String, SessionError> {
    let mut working = source.to_owned();
    for op in ops {
        match op {
            CharacterBatchOp::Write {
                path,
                schema,
                write,
            } => {
                let addr = character_property_address(rel_path, path.clone());
                let prep = backend.plan_write(
                    &working,
                    generation,
                    schemas,
                    &addr,
                    schema,
                    write,
                    None,
                )?;
                if prep.changed && !prep.plan.is_empty() {
                    working = prep
                        .verify_and_apply(&working, generation)
                        .map_err(SessionError::EditPlan)?;
                }
            }
            CharacterBatchOp::RevertIfPresent { path, schema } => {
                if !is_character_hson_path_present(&working, path) {
                    continue;
                }
                let addr = character_property_address(rel_path, path.clone());
                let prep =
                    backend.plan_revert(&working, generation, schemas, &addr, schema, None)?;
                if prep.changed && !prep.plan.is_empty() {
                    working = prep
                        .verify_and_apply(&working, generation)
                        .map_err(SessionError::EditPlan)?;
                }
            }
        }
    }
    if working != source {
        validate_character_hson_source(&working).map_err(SessionError::InvalidWrite)?;
    }
    Ok(working)
}

fn is_valid_hson_ident(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(key, "true" | "false" | "null")
}

fn format_key_preserving_style(key: &str, style: HsonKeyStyle) -> String {
    match style {
        HsonKeyStyle::Ident if is_valid_hson_ident(key) => key.to_owned(),
        HsonKeyStyle::SingleQuoted
            if !key.contains('\'')
                && !key.contains('\n')
                && !key.contains('\r')
                && !key.contains('\\') =>
        {
            format!("'{key}'")
        }
        _ => quote(key),
    }
}

fn format_string_preserving_existing(
    val: &hiraku_script::hson::SpannedHsonValue,
    next: &str,
) -> String {
    if let SpannedHsonKind::String {
        style: hiraku_script::hson::HsonStringStyle::SingleQuoted,
        ..
    } = &val.kind
        && !next.contains('\'')
        && !next.contains('\n')
        && !next.contains('\r')
        && !next.contains('\\')
    {
        return format!("'{next}'");
    }
    quote(next)
}

fn apply_protected_spanned_patches(
    source: &str,
    generation: u64,
    spanned: &SpannedHsonDocument,
    patches: Vec<SourcePatch>,
    allowed_deleted_comments: &[Range<usize>],
) -> Result<String, String> {
    if patches.is_empty() {
        return Ok(source.to_owned());
    }
    let mut plan = EditPlan::new(patches)
        .for_hson()
        .with_expected_generation(generation);
    for comment in &spanned.comments {
        let cr = comment.span.range();
        if !allowed_deleted_comments.contains(&cr) {
            plan = plan
                .protect_span(source, cr)
                .map_err(|e| format!("comment protection failed: {e:?}"))?;
        }
    }
    let next = plan
        .apply_with_postconditions(source, generation, |_orig: &str, patched: &str| {
            validate_character_hson_source(patched)
        })
        .map_err(|e| format!("spanned HSON edit plan failed: {e:?}"))?;
    Ok(next)
}

/// Renames `parts[old_id]` to `new_id` in-place via `hiraku_hson::parse_spanned` (replacing only
/// `key_span` so all comments and custom extension fields inside the part survive byte-for-byte)
/// and updates every reference in `expressions`, `basis`, and `default_expression`/`defaultExpression`.
pub fn rename_character_part_in_hson(
    source: &str,
    generation: u64,
    old_id: &str,
    new_id: &str,
) -> Result<String, String> {
    let trimmed = new_id.trim();
    if trimmed.is_empty() || trimmed == old_id {
        return Err("enter a different non-empty Part ID".to_string());
    }
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let root_map = spanned
        .root
        .as_map()
        .ok_or_else(|| "character root must be a `.{ ... }` map".to_string())?;
    let parts_map = root_map
        .get_value("parts")
        .and_then(|v| v.as_map())
        .ok_or_else(|| "character has no `parts` map".to_string())?;
    let Some(part_entry) = parts_map.get(old_id) else {
        return Err(format!("part `{old_id}` not found"));
    };
    if parts_map.contains_key(trimmed) {
        return Err(format!("part `{trimmed}` already exists"));
    }

    let mut patches = vec![SourcePatch::replace(
        part_entry.key_span.range(),
        format_key_preserving_style(trimmed, part_entry.key_style),
    )];

    if let Some(exprs_map) = root_map.get_value("expressions").and_then(|v| v.as_map()) {
        for (_ename, expr_entry) in &exprs_map.entries {
            if let Some(seq) = expr_entry.value.as_seq() {
                for el in &seq.elements {
                    if el.value.as_str() == Some(old_id) {
                        patches.push(SourcePatch::replace(
                            el.value_span.range(),
                            format_string_preserving_existing(&el.value, trimmed),
                        ));
                    }
                }
            } else if let Some(em) = expr_entry.value.as_map() {
                for list_key in ["parts", "expressions"] {
                    if let Some(seq) = em.get_value(list_key).and_then(|v| v.as_seq()) {
                        for el in &seq.elements {
                            if el.value.as_str() == Some(old_id) {
                                patches.push(SourcePatch::replace(
                                    el.value_span.range(),
                                    format_string_preserving_existing(&el.value, trimmed),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(basis_seq) = root_map.get_value("basis").and_then(|v| v.as_seq()) {
        for el in &basis_seq.elements {
            if el.value.as_str() == Some(old_id) {
                patches.push(SourcePatch::replace(
                    el.value_span.range(),
                    format_string_preserving_existing(&el.value, trimmed),
                ));
            }
        }
    }

    for def_key in ["default_expression", "defaultExpression"] {
        if let Some(def_val) = root_map.get_value(def_key)
            && def_val.as_str() == Some(old_id)
        {
            patches.push(SourcePatch::replace(
                def_val.span.range(),
                format_string_preserving_existing(def_val, trimmed),
            ));
        }
    }

    apply_protected_spanned_patches(source, generation, &spanned, patches, &[])
}

/// Renames `expressions[old_name]` to `new_name` in-place via `hiraku_hson::parse_spanned` and
/// updates every reference in nested `expressions`, `basis`, and `default_expression`/`defaultExpression`.
pub fn rename_character_expression_in_hson(
    source: &str,
    generation: u64,
    old_name: &str,
    new_name: &str,
) -> Result<String, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() || trimmed == old_name {
        return Err("enter a different non-empty expression name".to_string());
    }
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let root_map = spanned
        .root
        .as_map()
        .ok_or_else(|| "character root must be a `.{ ... }` map".to_string())?;
    let exprs_map = root_map
        .get_value("expressions")
        .and_then(|v| v.as_map())
        .ok_or_else(|| "character has no `expressions` map".to_string())?;
    let Some(expr_entry) = exprs_map.get(old_name) else {
        return Err(format!("expression `{old_name}` not found"));
    };
    if exprs_map.contains_key(trimmed) {
        return Err(format!("expression `{trimmed}` already exists"));
    }

    let mut patches = vec![SourcePatch::replace(
        expr_entry.key_span.range(),
        format_key_preserving_style(trimmed, expr_entry.key_style),
    )];

    for (ename, other_entry) in &exprs_map.entries {
        if ename == old_name {
            continue;
        }
        if let Some(em) = other_entry.value.as_map()
            && let Some(seq) = em.get_value("expressions").and_then(|v| v.as_seq())
        {
            for el in &seq.elements {
                if el.value.as_str() == Some(old_name) {
                    patches.push(SourcePatch::replace(
                        el.value_span.range(),
                        format_string_preserving_existing(&el.value, trimmed),
                    ));
                }
            }
        }
    }

    if let Some(basis_seq) = root_map.get_value("basis").and_then(|v| v.as_seq()) {
        for el in &basis_seq.elements {
            if el.value.as_str() == Some(old_name) {
                patches.push(SourcePatch::replace(
                    el.value_span.range(),
                    format_string_preserving_existing(&el.value, trimmed),
                ));
            }
        }
    }

    for def_key in ["default_expression", "defaultExpression"] {
        if let Some(def_val) = root_map.get_value(def_key)
            && def_val.as_str() == Some(old_name)
        {
            patches.push(SourcePatch::replace(
                def_val.span.range(),
                format_string_preserving_existing(def_val, trimmed),
            ));
        }
    }

    apply_protected_spanned_patches(source, generation, &spanned, patches, &[])
}

/// Duplicates `root[map_field][source_key]` verbatim (preserving every inner field, custom
/// extension field, and formatting inside the entry's value span) under a unique target key.
pub fn duplicate_character_map_entry_in_hson(
    source: &str,
    generation: u64,
    map_field: &str,
    source_key: &str,
    explicit_new_key: Option<&str>,
) -> Result<(String, String), String> {
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let root_map = spanned
        .root
        .as_map()
        .ok_or_else(|| "character root must be a `.{ ... }` map".to_string())?;
    let target_map = root_map
        .get_value(map_field)
        .and_then(|v| v.as_map())
        .ok_or_else(|| format!("character has no `{map_field}` map"))?;
    let Some(src_entry) = target_map.get(source_key) else {
        return Err(format!("`{source_key}` not found in `{map_field}`"));
    };

    let new_key = match explicit_new_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) if !target_map.contains_key(k) => k.to_owned(),
        _ => unique_suffixed_name(source_key, "_copy", |cand| target_map.contains_key(cand)),
    };
    let verbatim_value = &source[src_entry.value_span.range()];
    let formatted_key = format_key_preserving_style(&new_key, src_entry.key_style);
    let nl = if source.contains("\r\n") { "\r\n" } else { "\n" };

    let patches = build_spanned_map_append_patches(source, target_map, &formatted_key, verbatim_value, nl);
    let next_source = apply_protected_spanned_patches(source, generation, &spanned, patches, &[])?;
    Ok((next_source, new_key))
}

fn line_indent_at(source: &str, offset: usize) -> String {
    let clamped = offset.min(source.len());
    let line_start = source[..clamped].rfind('\n').map_or(0, |pos| pos + 1);
    source[line_start..clamped]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn build_spanned_map_append_patches(
    source: &str,
    map: &SpannedHsonMap,
    formatted_key: &str,
    value_text: &str,
    nl: &str,
) -> Vec<SourcePatch> {
    let is_multiline = source[map.open_brace_span.end..map.close_brace_span.start].contains('\n');
    let Some((_, last_entry)) = map.entries.last() else {
        if is_multiline {
            let parent_indent = line_indent_at(source, map.span.start);
            let entry_indent = format!("{parent_indent}    ");
            return vec![SourcePatch::insert(
                map.close_brace_span.start - line_indent_at(source, map.close_brace_span.start).len(),
                format!("{entry_indent}{formatted_key}: {value_text},{nl}"),
            )];
        }
        return vec![SourcePatch::replace(
            map.inner_span.range(),
            format!(" {formatted_key}: {value_text} "),
        )];
    };

    let any_trailing_comma = map
        .entries
        .values()
        .any(|e| e.trailing_comma_span.is_some());

    if is_multiline {
        let entry_indent = map
            .entries
            .first()
            .map(|(_, first)| line_indent_at(source, first.entry_span.start))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}    ", line_indent_at(source, map.span.start)));
        let trailing = if any_trailing_comma { "," } else { "" };
        let mut patches = Vec::new();
        if last_entry.trailing_comma_span.is_none() && any_trailing_comma {
            patches.push(SourcePatch::insert(last_entry.value_span.end, ","));
        }
        let bytes = source.as_bytes();
        let mut line_end = last_entry.entry_span.end;
        while line_end < map.close_brace_span.start && !matches!(bytes[line_end], b'\r' | b'\n') {
            line_end += 1;
        }
        patches.push(SourcePatch::insert(
            line_end,
            format!("{nl}{entry_indent}{formatted_key}: {value_text}{trailing}"),
        ));
        patches
    } else if last_entry.trailing_comma_span.is_some() {
        vec![SourcePatch::insert(
            last_entry.entry_span.end,
            format!(" {formatted_key}: {value_text},"),
        )]
    } else {
        vec![SourcePatch::insert(
            last_entry.entry_span.end,
            format!(", {formatted_key}: {value_text}"),
        )]
    }
}

/// Inserts or replaces a verbatim HSON value entry inside `root[map_field][entry_key]` (creating
/// `root[map_field]` first if absent), preserving all comments, CRLF, and sibling fields.
pub fn upsert_raw_hson_map_entry(
    source: &str,
    generation: u64,
    map_path: &[&str],
    entry_key: &str,
    prefer_quoted_key: bool,
    raw_value_hson: &str,
) -> Result<String, String> {
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let nl = if source.contains("\r\n") { "\r\n" } else { "\n" };

    // Walk down `map_path` as far as maps exist.
    let mut cur_map = spanned
        .root
        .as_map()
        .ok_or_else(|| "character root must be a `.{ ... }` map".to_string())?;
    let mut depth = 0usize;
    while depth < map_path.len() {
        if let Some(next_val) = cur_map.get_value(map_path[depth]) {
            let next_map = next_val
                .as_map()
                .ok_or_else(|| format!("expected `.{{ ... }}` map at `{}`", map_path[depth]))?;
            cur_map = next_map;
            depth += 1;
        } else {
            break;
        }
    }

    let formatted_leaf_key = if !prefer_quoted_key && is_valid_hson_ident(entry_key) {
        entry_key.to_owned()
    } else {
        quote(entry_key)
    };

    let patches = if depth == map_path.len() {
        if let Some(existing) = cur_map.get(entry_key) {
            if source[existing.value_span.range()].trim() == raw_value_hson.trim() {
                Vec::new()
            } else {
                vec![SourcePatch::replace(
                    existing.value_span.range(),
                    raw_value_hson.to_owned(),
                )]
            }
        } else {
            let inferred_style = cur_map
                .entries
                .first()
                .map(|(_, e)| e.key_style)
                .unwrap_or(if prefer_quoted_key {
                    HsonKeyStyle::DoubleQuoted
                } else {
                    HsonKeyStyle::Ident
                });
            let fk = format_key_preserving_style(entry_key, inferred_style);
            build_spanned_map_append_patches(source, cur_map, &fk, raw_value_hson, nl)
        }
    } else {
        let base_indent = cur_map
            .entries
            .first()
            .map(|(_, first)| line_indent_at(source, first.entry_span.start))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}    ", line_indent_at(source, cur_map.span.start)));
        let missing_head = map_path[depth];
        let nested_val = wrap_nested_raw_maps(
            &map_path[depth + 1..],
            &formatted_leaf_key,
            raw_value_hson,
            &base_indent,
            nl,
        );
        let head_key = if is_valid_hson_ident(missing_head) {
            missing_head.to_owned()
        } else {
            quote(missing_head)
        };
        build_spanned_map_append_patches(source, cur_map, &head_key, &nested_val, nl)
    };

    apply_protected_spanned_patches(source, generation, &spanned, patches, &[])
}

fn wrap_nested_raw_maps(
    remaining_maps: &[&str],
    leaf_formatted_key: &str,
    leaf_raw_val: &str,
    current_indent: &str,
    nl: &str,
) -> String {
    let child_indent = format!("{current_indent}    ");
    if let Some((first, rest)) = remaining_maps.split_first() {
        let inner =
            wrap_nested_raw_maps(rest, leaf_formatted_key, leaf_raw_val, &child_indent, nl);
        let fk = if is_valid_hson_ident(first) {
            (*first).to_owned()
        } else {
            quote(first)
        };
        format!(".{{{nl}{child_indent}{fk}: {inner},{nl}{current_indent}}}")
    } else {
        format!(".{{{nl}{child_indent}{leaf_formatted_key}: {leaf_raw_val},{nl}{current_indent}}}")
    }
}

/// Formats a brand-new `CharacterPartDoc` entry as a compact inline `.{ ... }` HSON map literal.
pub fn format_new_part_entry_hson(part: &CharacterPartDoc) -> String {
    let mut fields = Vec::new();
    if let Some(ref tex) = part.texture
        && !tex.is_empty()
    {
        fields.push(format!("texture: {}", quote(tex)));
    } else if let Some(ref path) = part.path
        && !path.is_empty()
    {
        fields.push(format!("path: {}", quote(path)));
    }
    if let Some(ref slot) = part.slot
        && !slot.is_empty()
    {
        fields.push(format!("slot: {}", quote(slot)));
    }
    fields.push(format!(
        "offset: ({}, {})",
        fmt_num(part.offset[0]),
        fmt_num(part.offset[1])
    ));
    if (part.scale - 1.0).abs() > 1e-4 {
        fields.push(format!("scale: {}", fmt_num(part.scale)));
    }
    if part.pivot[0].abs() > 1e-4 || part.pivot[1].abs() > 1e-4 {
        fields.push(format!(
            "pivot: ({}, {})",
            fmt_num(part.pivot[0]),
            fmt_num(part.pivot[1])
        ));
    }
    fields.push(format!("layer: {}", fmt_num(part.layer)));
    if part.blend != PartBlendMode::Normal {
        fields.push(format!("blend: {}", quote(part.blend.as_hson_str())));
    }
    if part.color != [255, 255, 255, 255] {
        fields.push(format!(
            "color: [{}, {}, {}, {}]",
            part.color[0], part.color[1], part.color[2], part.color[3]
        ));
    }
    if let Some(r) = part.rect {
        fields.push(format!(
            "rect: [{}, {}, {}, {}]",
            fmt_num(r[0]),
            fmt_num(r[1]),
            fmt_num(r[2]),
            fmt_num(r[3])
        ));
    }
    if let Some(mask) = part.mask {
        fields.push(format!("mask: {}", mask.to_hson()));
    }
    format!(".{{ {} }}", fields.join(", "))
}

/// Formats a brand-new `CharacterExpressionDoc` entry as an inline `.{ ... }` HSON map literal.
pub fn format_new_expression_entry_hson(expr: &CharacterExpressionDoc) -> String {
    let mut fields = Vec::new();
    if let Some(ref slot) = expr.slot
        && !slot.is_empty()
    {
        fields.push(format!("slot: {}", quote(slot)));
    }
    if !expr.parts.is_empty() || expr.slot.is_some() || expr.expressions.is_empty() {
        let list = expr
            .parts
            .iter()
            .map(|p| quote(p))
            .collect::<Vec<_>>()
            .join(", ");
        fields.push(format!("parts: [{list}]"));
    }
    if !expr.expressions.is_empty() {
        let list = expr
            .expressions
            .iter()
            .map(|e| quote(e))
            .collect::<Vec<_>>()
            .join(", ");
        fields.push(format!("expressions: [{list}]"));
    }
    format!(".{{ {} }}", fields.join(", "))
}

/// Formats a brand-new `CharacterMotionDoc` entry as an inline `.{ ... }` HSON map literal.
pub fn format_new_motion_entry_hson(m: &CharacterMotionDoc) -> String {
    let mut fields = Vec::new();
    if !m.clip.trim().is_empty() {
        fields.push(format!("clip: {}", quote(&m.clip)));
    }
    fields.push(format!("looped: {}", m.looped));
    if (m.speed - 1.0).abs() > 1e-4 {
        fields.push(format!("speed: {}", fmt_num(m.speed)));
    }
    if !m.frames.is_empty() {
        let list = m
            .frames
            .iter()
            .map(|f| quote(f))
            .collect::<Vec<_>>()
            .join(", ");
        fields.push(format!("frames: [{list}]"));
        if (m.fps - 12.0).abs() > 1e-4 {
            fields.push(format!("fps: {}", fmt_num(m.fps)));
        }
    }
    if let Some(ref layout) = m.layout
        && !layout.trim().is_empty()
    {
        fields.push(format!("layout: {}", quote(layout)));
    }
    format!(".{{ {} }}", fields.join(", "))
}

/// Formats a brand-new `CharacterTransitionDoc` rule as a `PropertyLiteral::Record` for `InsertListItem`.
pub fn transition_doc_to_literal(rule: &CharacterTransitionDoc, camel_case: bool) -> PropertyLiteral {
    let mut map = hiraku_script::IndexMap::new();
    map.insert("from".to_owned(), PropertyLiteral::String(rule.from.clone()));
    map.insert("to".to_owned(), PropertyLiteral::String(rule.to.clone()));
    map.insert("clip".to_owned(), PropertyLiteral::String(rule.clip.clone()));
    if let Some(ms) = rule.entry_fade_ms {
        let key = if camel_case {
            "entryFadeMs"
        } else {
            "entry_fade_ms"
        };
        map.insert(key.to_owned(), PropertyLiteral::int(i64::from(ms)));
    }
    if let Some(ms) = rule.exit_fade_ms {
        let key = if camel_case {
            "exitFadeMs"
        } else {
            "exit_fade_ms"
        };
        map.insert(key.to_owned(), PropertyLiteral::int(i64::from(ms)));
    }
    PropertyLiteral::Record(map)
}

/// Removes `part_id` from `parts` AND cleans any references in `expressions`, `basis`, and
/// `default_expression`/`defaultExpression` losslessly in one pass via [`HsonSourceBackend`].
pub fn remove_character_part_in_hson(
    source: &str,
    generation: u64,
    backend: &HsonSourceBackend,
    schemas: &[hiraku_schema::PluginSchemaBundle],
    rel_path: &str,
    part_id: &str,
) -> Result<String, String> {
    let mut ops = Vec::new();
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let root_map = spanned
        .root
        .as_map()
        .ok_or_else(|| "character root must be a `.{ ... }` map".to_string())?;
    let parts_map = root_map
        .get_value("parts")
        .and_then(|v| v.as_map())
        .ok_or_else(|| "character has no `parts` map".to_string())?;
    if !parts_map.contains_key(part_id) {
        return Err(format!("part `{part_id}` not found"));
    }

    // 1. Clean references from `expressions` first (so intermediate postconditions never see dangling refs!).
    if let Some(exprs_map) = root_map.get_value("expressions").and_then(|v| v.as_map()) {
        for (ename, expr_entry) in &exprs_map.entries {
            if let Some(seq) = expr_entry.value.as_seq() {
                let idxs: Vec<usize> = seq
                    .elements
                    .iter()
                    .enumerate()
                    .filter_map(|(i, el)| (el.value.as_str() == Some(part_id)).then_some(i))
                    .rev()
                    .collect();
                for idx in idxs {
                    ops.push(CharacterBatchOp::Write {
                        path: PropertyPath::new(vec![
                            PathSegment::Field("expressions".to_owned()),
                            PathSegment::MapKey(ename.clone()),
                        ]),
                        schema: char_string_list_schema("parts", "Parts"),
                        write: LeafWrite::RemoveListItem {
                            index: idx,
                            expected_item_id: None,
                        },
                    });
                }
            } else if let Some(em) = expr_entry.value.as_map() {
                for list_key in ["parts", "expressions"] {
                    if let Some(seq) = em.get_value(list_key).and_then(|v| v.as_seq()) {
                        let idxs: Vec<usize> = seq
                            .elements
                            .iter()
                            .enumerate()
                            .filter_map(|(i, el)| (el.value.as_str() == Some(part_id)).then_some(i))
                            .rev()
                            .collect();
                        for idx in idxs {
                            ops.push(CharacterBatchOp::Write {
                                path: PropertyPath::new(vec![
                                    PathSegment::Field("expressions".to_owned()),
                                    PathSegment::MapKey(ename.clone()),
                                    PathSegment::Field(list_key.to_owned()),
                                ]),
                                schema: char_string_list_schema(list_key, list_key),
                                write: LeafWrite::RemoveListItem {
                                    index: idx,
                                    expected_item_id: None,
                                },
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. Clean `basis` and `default_expression` / `defaultExpression`.
    if let Some(basis_seq) = root_map.get_value("basis").and_then(|v| v.as_seq()) {
        let idxs: Vec<usize> = basis_seq
            .elements
            .iter()
            .enumerate()
            .filter_map(|(i, el)| (el.value.as_str() == Some(part_id)).then_some(i))
            .rev()
            .collect();
        for idx in idxs {
            ops.push(CharacterBatchOp::Write {
                path: PropertyPath::field("basis"),
                schema: char_string_list_schema("basis", "Basis"),
                write: LeafWrite::RemoveListItem {
                    index: idx,
                    expected_item_id: None,
                },
            });
        }
    }
    for def_key in ["default_expression", "defaultExpression"] {
        if let Some(def_val) = root_map.get_value(def_key)
            && def_val.as_str() == Some(part_id)
        {
            ops.push(CharacterBatchOp::RevertIfPresent {
                path: PropertyPath::field(def_key),
                schema: char_string_prop_schema(def_key, "Default Expression"),
            });
        }
    }

    // 3. Remove `parts[part_id]`.
    ops.push(CharacterBatchOp::Write {
        path: PropertyPath::field("parts"),
        schema: PropertySchema::new(
            "parts",
            ValueDomain::Map {
                key_subtype: PropertySubType::None,
                value: Box::new(PropertySchema::new(
                    "part",
                    ValueDomain::Struct(StructSchemaRef::from("CharacterPartDefinition")),
                )),
            },
        ),
        write: LeafWrite::RemoveMapEntry {
            key: part_id.to_owned(),
        },
    });

    apply_character_hson_ops_to_source(source, generation, backend, schemas, rel_path, &ops)
        .map_err(|e| e.to_string())
}

/// Removes `expr_name` from `expressions` AND cleans references in nested `expressions`, `basis`,
/// and `default_expression`/`defaultExpression` losslessly in one pass via [`HsonSourceBackend`].
pub fn remove_character_expression_in_hson(
    source: &str,
    generation: u64,
    backend: &HsonSourceBackend,
    schemas: &[hiraku_schema::PluginSchemaBundle],
    rel_path: &str,
    expr_name: &str,
) -> Result<String, String> {
    let mut ops = Vec::new();
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let root_map = spanned
        .root
        .as_map()
        .ok_or_else(|| "character root must be a `.{ ... }` map".to_string())?;
    let exprs_map = root_map
        .get_value("expressions")
        .and_then(|v| v.as_map())
        .ok_or_else(|| "character has no `expressions` map".to_string())?;
    if !exprs_map.contains_key(expr_name) {
        return Err(format!("expression `{expr_name}` not found"));
    }

    for (ename, expr_entry) in &exprs_map.entries {
        if ename == expr_name {
            continue;
        }
        if let Some(em) = expr_entry.value.as_map()
            && let Some(seq) = em.get_value("expressions").and_then(|v| v.as_seq())
        {
            let idxs: Vec<usize> = seq
                .elements
                .iter()
                .enumerate()
                .filter_map(|(i, el)| (el.value.as_str() == Some(expr_name)).then_some(i))
                .rev()
                .collect();
            for idx in idxs {
                ops.push(CharacterBatchOp::Write {
                    path: PropertyPath::new(vec![
                        PathSegment::Field("expressions".to_owned()),
                        PathSegment::MapKey(ename.clone()),
                        PathSegment::Field("expressions".to_owned()),
                    ]),
                    schema: char_string_list_schema("expressions", "Sub-Expressions"),
                    write: LeafWrite::RemoveListItem {
                        index: idx,
                        expected_item_id: None,
                    },
                });
            }
        }
    }

    if let Some(basis_seq) = root_map.get_value("basis").and_then(|v| v.as_seq()) {
        let idxs: Vec<usize> = basis_seq
            .elements
            .iter()
            .enumerate()
            .filter_map(|(i, el)| (el.value.as_str() == Some(expr_name)).then_some(i))
            .rev()
            .collect();
        for idx in idxs {
            ops.push(CharacterBatchOp::Write {
                path: PropertyPath::field("basis"),
                schema: char_string_list_schema("basis", "Basis"),
                write: LeafWrite::RemoveListItem {
                    index: idx,
                    expected_item_id: None,
                },
            });
        }
    }
    for def_key in ["default_expression", "defaultExpression"] {
        if let Some(def_val) = root_map.get_value(def_key)
            && def_val.as_str() == Some(expr_name)
        {
            ops.push(CharacterBatchOp::RevertIfPresent {
                path: PropertyPath::field(def_key),
                schema: char_string_prop_schema(def_key, "Default Expression"),
            });
        }
    }

    ops.push(CharacterBatchOp::Write {
        path: PropertyPath::field("expressions"),
        schema: PropertySchema::new(
            "expressions",
            ValueDomain::Map {
                key_subtype: PropertySubType::None,
                value: Box::new(PropertySchema::new(
                    "expression",
                    ValueDomain::Struct(StructSchemaRef::from("CharacterExpressionDefinition")),
                )),
            },
        ),
        write: LeafWrite::RemoveMapEntry {
            key: expr_name.to_owned(),
        },
    });

    apply_character_hson_ops_to_source(source, generation, backend, schemas, rel_path, &ops)
        .map_err(|e| e.to_string())
}

/// Ensures `shading` on a 3D glTF character is an expandable `.{ kind: "toon", ... }` map when
/// editing detailed Toon fields (`outlineWidth`, `softness`, `shadeColor`, `outlineColor`),
/// preserving all existing Toon fields and comments if already a map.
pub fn ensure_gltf_toon_table_in_hson(source: &str, generation: u64) -> Result<String, String> {
    let spanned = hson::parse_spanned(source).map_err(|e| format!("HSON parse error: {e}"))?;
    let base_path = resolve_gltf_shading_base_path(source);
    if let Some(existing) = lookup_spanned_by_path(&spanned.root, base_path.segments()) {
        if existing.as_map().is_some() {
            return Ok(source.to_owned());
        }
        let patches = vec![SourcePatch::replace(
            existing.span.range(),
            ".{ kind: \"toon\" }".to_owned(),
        )];
        return apply_protected_spanned_patches(source, generation, &spanned, patches, &[]);
    }
    let map_path: Vec<&str> = if base_path.len() == 2 {
        vec!["gltf"]
    } else {
        Vec::new()
    };
    upsert_raw_hson_map_entry(
        source,
        generation,
        &map_path,
        "shading",
        false,
        ".{ kind: \"toon\" }",
    )
}

/// Returns `true` if `source` uses camelCase keys (e.g. `defaultFadeMs`, `entryFadeMs`, `fovDeg`).
pub fn prefers_camel_case_hson(source: &str) -> bool {
    let Ok(spanned) = hson::parse_spanned(source) else {
        return true;
    };
    let Some(root) = spanned.root.as_map() else {
        return true;
    };
    if root.contains_key("default_expression")
        || root.contains_key("default_motion")
        || root.contains_key("default_fade_ms")
    {
        return false;
    }
    true
}

/// Returns `true` if `seq` in `source` uses `HsonSeqStyle::List` (`[...]`) rather than `Tuple` (`(...)`).
pub fn path_uses_list_brackets(source: &str, path: &PropertyPath) -> bool {
    hson::parse_spanned(source)
        .ok()
        .and_then(|spanned| {
            lookup_spanned_by_path(&spanned.root, path.segments())
                .and_then(|v| v.as_seq())
                .map(|seq| seq.style == HsonSeqStyle::List)
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_tiny_png(path: &Path, rgba: [u8; 4]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut img = image::RgbaImage::new(4, 4);
        for p in img.pixels_mut() {
            *p = image::Rgba(rgba);
        }
        img.save(path).unwrap();
    }

    #[test]
    fn round_trips_character_doc_and_validates_in_engine_catalog() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_char_doc_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("textures")).unwrap();
        fs::create_dir_all(tmp.join("characters")).unwrap();
        fs::write(
            tmp.join("settings.hson"),
            ".{ name: \"CharDocTest\", canvasSize: (1280, 720), startup: \"startup.hks\" }\n",
        )
        .unwrap();
        fs::write(tmp.join("startup.hks"), "log(\"ok\")\n").unwrap();

        write_tiny_png(&tmp.join("textures/body.png"), [255, 200, 180, 255]);
        write_tiny_png(&tmp.join("textures/smile.png"), [255, 220, 200, 255]);
        fs::write(
            tmp.join("textures/body.texture.hson"),
            ".{ name: \"body\", image: \"body.png\" }\n",
        )
        .unwrap();
        fs::write(
            tmp.join("textures/smile.texture.hson"),
            ".{ name: \"smile\", image: \"smile.png\" }\n",
        )
        .unwrap();

        let mut doc = CharacterDocument::new_empty("alice");
        doc.add_slot("sweat");
        doc.upsert_part(
            "body_base".to_string(),
            CharacterPartDoc {
                texture: Some("body".to_string()),
                slot: Some("body".to_string()),
                offset: [0.0, 0.0],
                layer: 1.0,
                ..Default::default()
            },
        );
        doc.upsert_part(
            "face_smile".to_string(),
            CharacterPartDoc {
                texture: Some("smile".to_string()),
                slot: Some("face".to_string()),
                offset: [10.0, 120.5],
                layer: 10.0,
                blend: PartBlendMode::Multiply,
                ..Default::default()
            },
        );
        doc.upsert_expression(
            "Default".to_string(),
            CharacterExpressionDoc {
                slot: None,
                parts: vec!["body_base".to_string(), "face_smile".to_string()],
                expressions: Vec::new(),
            },
        );
        doc.upsert_expression(
            "Sweat-Off".to_string(),
            CharacterExpressionDoc {
                slot: Some("sweat".to_string()),
                parts: Vec::new(),
                expressions: Vec::new(),
            },
        );
        doc.toggle_basis_expression("Default");

        let rel = doc.save_to_project(&tmp, None).expect("save char.hson");
        assert_eq!(rel, "characters/alice.char.hson");

        let saved_text = fs::read_to_string(tmp.join(&rel)).unwrap();
        let parsed = CharacterDocument::parse(&saved_text).expect("re-parse char.hson");
        assert_eq!(parsed.name, "alice");
        assert_eq!(parsed.parts.len(), 2);
        assert_eq!(parsed.parts["face_smile"].offset, [10.0, 120.5]);
        assert_eq!(parsed.parts["face_smile"].blend, PartBlendMode::Multiply);
        assert_eq!(parsed.expressions["Sweat-Off"].slot.as_deref(), Some("sweat"));
        assert_eq!(parsed.basis, vec!["Default".to_string()]);

        let catalog = hiraku_engine::authoring::AuthoringPreviewCatalog::load(&tmp)
            .expect("load preview catalog");
        let spec = catalog
            .compose_character("alice", &[])
            .expect("compose basis");
        assert_eq!(spec.layers.len(), 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn round_trips_mask_color_rect_path_default_expr_and_clear_slots_with_engine_validation() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_char_doc_full_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("textures")).unwrap();
        fs::create_dir_all(tmp.join("actors/sub")).unwrap();
        fs::write(
            tmp.join("settings.hson"),
            ".{ name: \"FullCharTest\", canvasSize: (1280, 720), startup: \"startup.hks\", charactersDir: \"actors\" }\n",
        )
        .unwrap();
        fs::write(tmp.join("startup.hks"), "log(\"ok\")\n").unwrap();

        write_tiny_png(&tmp.join("textures/mask_shape.png"), [255, 255, 255, 255]);
        write_tiny_png(&tmp.join("textures/blush.png"), [255, 100, 120, 200]);
        write_tiny_png(&tmp.join("actors/sub/direct_body.png"), [180, 190, 255, 255]);
        fs::write(
            tmp.join("textures/mask_shape.texture.hson"),
            ".{ name: \"mask_shape\", image: \"mask_shape.png\" }\n",
        )
        .unwrap();
        fs::write(
            tmp.join("textures/blush.texture.hson"),
            ".{ name: \"blush\", image: \"blush.png\" }\n",
        )
        .unwrap();

        let mut doc = CharacterDocument::new_empty("hero");
        doc.slots = vec!["body".into(), "mask_layer".into(), "blush".into()];
        doc.upsert_part(
            "body_direct".to_string(),
            CharacterPartDoc {
                texture: None,
                path: Some("direct_body.png".to_string()),
                slot: Some("body".to_string()),
                offset: [0.0, 0.0],
                layer: 1.0,
                blend: PartBlendMode::Normal,
                color: [255, 255, 255, 255],
                rect: Some([0.0, 0.0, 4.0, 4.0]),
                mask: None,
                ..Default::default()
            },
        );
        doc.upsert_part(
            "face_mask_write".to_string(),
            CharacterPartDoc {
                texture: Some("mask_shape".to_string()),
                path: None,
                slot: Some("mask_layer".to_string()),
                offset: [0.0, 2.0],
                layer: 5.0,
                blend: PartBlendMode::Normal,
                color: [255, 255, 255, 255],
                rect: None,
                mask: Some(PartMaskDoc {
                    kind: PartMaskKind::Write,
                    reference: 1,
                    visible: Some(false),
                    coverage: Some(PartMaskCoverage::Alpha),
                }),
                ..Default::default()
            },
        );
        doc.upsert_part(
            "cheek_blush".to_string(),
            CharacterPartDoc {
                texture: Some("blush".to_string()),
                path: None,
                slot: Some("blush".to_string()),
                offset: [1.0, 3.0],
                layer: 10.0,
                blend: PartBlendMode::Multiply,
                color: [255, 180, 190, 210],
                rect: Some([0.0, 0.0, 2.0, 2.0]),
                mask: Some(PartMaskDoc {
                    kind: PartMaskKind::Read,
                    reference: 1,
                    visible: None,
                    coverage: Some(PartMaskCoverage::Stencil),
                }),
                ..Default::default()
            },
        );
        doc.upsert_expression(
            "base".to_string(),
            CharacterExpressionDoc {
                slot: None,
                parts: vec![
                    "body_direct".into(),
                    "face_mask_write".into(),
                    "cheek_blush".into(),
                ],
                expressions: Vec::new(),
            },
        );
        assert!(doc.toggle_default_expression("base"));
        assert_eq!(doc.generate_slot_clear_expressions(), 3);
        assert_eq!(doc.generate_slot_clear_expressions(), 0);
        assert!(doc.expressions.contains_key("clear/body"));
        assert!(doc.expressions.contains_key("clear/mask_layer"));
        assert!(doc.expressions.contains_key("clear/blush"));

        let rel = doc
            .save_to_project(&tmp, Some("actors/sub/hero.char.hson"))
            .expect("save nested char.hson");
        assert_eq!(rel, "actors/sub/hero.char.hson");

        // Verify recursive find_character_file respecting charactersDir
        let found = CharacterDocument::find_character_file(&tmp, "hero");
        assert_eq!(found.as_deref(), Some("actors/sub/hero.char.hson"));

        // Verify HSON round-trip preserves mask, color, rect, path, default_expression
        let raw = fs::read_to_string(tmp.join(&rel)).unwrap();
        let parsed = CharacterDocument::parse(&raw).expect("parse saved char.hson");
        assert_eq!(parsed.default_expression.as_deref(), Some("base"));
        assert_eq!(
            parsed.parts["body_direct"].path.as_deref(),
            Some("direct_body.png")
        );
        assert_eq!(parsed.parts["body_direct"].texture, None);
        assert_eq!(parsed.parts["body_direct"].rect, Some([0.0, 0.0, 4.0, 4.0]));
        assert_eq!(
            parsed.parts["face_mask_write"].mask,
            Some(PartMaskDoc {
                kind: PartMaskKind::Write,
                reference: 1,
                visible: Some(false),
                coverage: Some(PartMaskCoverage::Alpha),
            })
        );
        assert_eq!(
            parsed.parts["cheek_blush"].mask,
            Some(PartMaskDoc {
                kind: PartMaskKind::Read,
                reference: 1,
                visible: None,
                coverage: Some(PartMaskCoverage::Stencil),
            })
        );
        assert_eq!(parsed.parts["cheek_blush"].color, [255, 180, 190, 210]);
        assert_eq!(parsed.parts["cheek_blush"].rect, Some([0.0, 0.0, 2.0, 2.0]));

        // Validate engine catalog loading & composition
        let catalog = hiraku_engine::authoring::AuthoringPreviewCatalog::load(&tmp)
            .expect("engine preview catalog loads nested masked character");
        let spec = catalog
            .compose_character("hero", &[])
            .expect("compose default_expression");
        assert_eq!(spec.layers.len(), 3);
        let cleared = catalog
            .compose_character("hero", &["clear/blush".to_string()])
            .expect("compose with slot clear");
        assert_eq!(cleared.layers.len(), 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn authoring_helpers_rename_duplicate_bulk_add_and_save_pose_stack() {
        let mut doc = CharacterDocument::new_empty("actor");
        let added = doc.bulk_add_parts_from_textures(
            &[
                "stands/actor/body_01".to_string(),
                "stands/actor/eyes_open".to_string(),
                "stands/actor/eyes_open".to_string(),
            ],
            Some("body"),
            2.0,
        );
        assert_eq!(added, 2);
        assert!(doc.parts.contains_key("body_01"));
        assert!(doc.parts.contains_key("eyes_open"));

        doc.upsert_expression(
            "idle".to_string(),
            CharacterExpressionDoc {
                slot: None,
                parts: vec!["body_01".into(), "eyes_open".into()],
                expressions: Vec::new(),
            },
        );
        doc.toggle_basis_expression("idle");
        doc.toggle_default_expression("idle");

        // Rename part updates expression references
        assert!(doc.rename_part("eyes_open", "eyes_default"));
        assert!(!doc.parts.contains_key("eyes_open"));
        assert_eq!(
            doc.expressions["idle"].parts,
            vec!["body_01".to_string(), "eyes_default".to_string()]
        );

        // Duplicate part
        let dup_part = doc.duplicate_part("body_01", None).expect("dup part");
        assert_eq!(dup_part, "body_01_copy");

        // Duplicate expression & rename expression updates basis/default/nested refs
        let dup_expr = doc
            .duplicate_expression("idle", Some("happy"))
            .expect("dup expr");
        assert_eq!(dup_expr, "happy");
        let stacked = doc
            .create_expression_from_pose_stack(
                "combo_scene",
                &["idle".to_string(), "happy".to_string(), dup_part.clone()],
            )
            .expect("create expression from pose stack");
        assert_eq!(stacked, "combo_scene");
        assert_eq!(
            doc.expressions["combo_scene"].expressions,
            vec!["idle".to_string(), "happy".to_string()]
        );
        assert_eq!(doc.expressions["combo_scene"].parts, vec![dup_part]);

        assert!(doc.rename_expression("idle", "neutral"));
        assert_eq!(doc.basis, vec!["neutral".to_string()]);
        assert_eq!(doc.default_expression.as_deref(), Some("neutral"));
        assert_eq!(
            doc.expressions["combo_scene"].expressions,
            vec!["neutral".to_string(), "happy".to_string()]
        );
    }

    #[test]
    fn round_trips_multi_mode_layered2d_video_and_gltf_with_engine_validation() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_char_doc_multimode_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("characters")).unwrap();
        fs::create_dir_all(tmp.join("models")).unwrap();
        fs::create_dir_all(tmp.join("movies/actors")).unwrap();
        fs::write(
            tmp.join("settings.hson"),
            ".{ name: \"MultiModeTest\", canvasSize: (1280, 720), startup: \"startup.hks\" }\n",
        )
        .unwrap();
        fs::write(tmp.join("startup.hks"), "log(\"ok\")\n").unwrap();

        // Synthetic GLB with morph targets & animations
        let json_str = r#"{"asset":{"version":"2.0"},"nodes":[{"name":"Head","mesh":0},{"name":"Cape","mesh":0}],"meshes":[{"name":"Face","extras":{"targetNames":["expr_smile","expr_blink"]},"primitives":[{"attributes":{"POSITION":0}}]}],"animations":[{"name":"idle_breathe"},{"name":"wave"}]}"#;
        let mut json_bytes = json_str.as_bytes().to_vec();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }
        let total = 20 + json_bytes.len() as u32;
        let mut glb = Vec::with_capacity(total as usize);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&total.to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        fs::write(tmp.join("models/hero.glb"), &glb).unwrap();

        let summary = hiraku_engine::authoring::inspect_gltf_asset(&glb).expect("inspect glb");
        assert_eq!(summary.animation_clips, vec!["idle_breathe", "wave"]);
        assert_eq!(summary.morph_target_names, vec!["expr_smile", "expr_blink"]);
        assert_eq!(summary.mesh_nodes, vec!["Head", "Cape"]);

        // 1. Plain Layered2d omits `kind` for 100% backward compatibility
        let plain_2d = CharacterDocument::new_empty("legacy_2d");
        let plain_hson = plain_2d.to_hson();
        assert!(!plain_hson.contains("kind:"), "plain Layered2d must omit kind: {plain_hson}");
        assert!(!plain_hson.contains("motions:"));

        // 2. 3D glTF character round-trip + engine catalog validation
        let mut gltf_doc = CharacterDocument::new_with_kind("hero_3d", ActorKind::Gltf);
        gltf_doc.gltf.model = "models/hero.glb".to_string();
        gltf_doc.gltf.camera = CharacterGltfCameraDoc {
            distance: 1.8,
            fov_deg: 32.0,
            look_at: [0.0, 0.95, 0.0],
            offset: [0.0, 12.0],
            resolution: [1024, 1024],
            light_intensity: 1.2,
        };
        gltf_doc.upsert_gltf_pose(
            "smile".to_string(),
            CharacterGltfPoseDoc {
                slot: Some("face".to_string()),
                morphs: BTreeMap::from([("expr_smile".to_string(), 0.85)]),
                show_nodes: vec!["Head".to_string()],
                hide_nodes: vec!["Cape".to_string()],
            },
        );
        gltf_doc.upsert_motion(
            "idle".to_string(),
            CharacterMotionDoc {
                clip: "idle_breathe".to_string(),
                looped: true,
                speed: 1.0,
                ..Default::default()
            },
        );
        gltf_doc.upsert_motion(
            "wave".to_string(),
            CharacterMotionDoc {
                clip: "wave".to_string(),
                looped: false,
                speed: 1.1,
                ..Default::default()
            },
        );
        gltf_doc.add_transition(CharacterTransitionDoc {
            from: "idle".to_string(),
            to: "wave".to_string(),
            clip: "wave".to_string(),
            entry_fade_ms: Some(90),
            exit_fade_ms: Some(120),
        });
        gltf_doc.default_motion = Some("idle".to_string());
        gltf_doc.default_fade_ms = Some(150);
        let gltf_rel = gltf_doc.save_to_project(&tmp, None).expect("save gltf char");
        let gltf_parsed =
            CharacterDocument::parse(&fs::read_to_string(tmp.join(&gltf_rel)).unwrap())
                .expect("re-parse gltf");
        assert_eq!(gltf_parsed.kind, ActorKind::Gltf);
        assert_eq!(gltf_parsed.gltf.model, "models/hero.glb");
        assert_eq!(gltf_parsed.gltf.camera.fov_deg, 32.0);
        assert_eq!(gltf_parsed.gltf.poses["smile"].morphs["expr_smile"], 0.85);
        assert_eq!(gltf_parsed.gltf.poses["smile"].hide_nodes, vec!["Cape"]);
        assert_eq!(gltf_parsed.transitions.len(), 1);
        assert_eq!(gltf_parsed.transitions[0].entry_fade_ms, Some(90));
        assert_eq!(gltf_parsed.default_fade_ms, Some(150));

        // 3. Video character round-trip + engine catalog validation
        fs::write(tmp.join("movies/actors/idle.webm"), b"stub").unwrap();
        fs::write(tmp.join("movies/actors/turn.webm"), b"stub").unwrap();
        let mut vid_doc = CharacterDocument::new_with_kind("holo_vid", ActorKind::Video);
        vid_doc.upsert_motion(
            "idle".to_string(),
            CharacterMotionDoc {
                clip: "movies/actors/idle.webm".to_string(),
                looped: true,
                speed: 1.0,
                layout: Some("vertical".to_string()),
                ..Default::default()
            },
        );
        vid_doc.add_transition(CharacterTransitionDoc {
            from: "idle".to_string(),
            to: "*".to_string(),
            clip: "movies/actors/turn.webm".to_string(),
            entry_fade_ms: Some(80),
            exit_fade_ms: None,
        });
        vid_doc.upsert_video_pose(
            "alt".to_string(),
            CharacterVideoPoseDoc {
                slot: None,
                clip: Some("movies/actors/idle.webm".to_string()),
                motion: Some("idle".to_string()),
            },
        );
        vid_doc.default_motion = Some("idle".to_string());
        vid_doc.default_fade_ms = Some(200);
        let vid_rel = vid_doc.save_to_project(&tmp, None).expect("save video char");
        let vid_parsed =
            CharacterDocument::parse(&fs::read_to_string(tmp.join(&vid_rel)).unwrap())
                .expect("re-parse video");
        assert_eq!(vid_parsed.kind, ActorKind::Video);
        assert_eq!(vid_parsed.motions["idle"].clip, "movies/actors/idle.webm");
        assert_eq!(vid_parsed.motions["idle"].layout.as_deref(), Some("vertical"));
        assert_eq!(vid_parsed.transitions[0].to, "*");

        // Validate BOTH characters in hiraku_engine catalog!
        gltf_doc.validate_in_project(&tmp).expect("gltf valid in engine");
        vid_doc.validate_in_project(&tmp).expect("video valid in engine");
        let catalog = hiraku_engine::authoring::project_asset_catalog(&tmp);
        let g = catalog.characters.iter().find(|c| c.id == "hero_3d").unwrap();
        assert_eq!(g.kind, "gltf");
        assert_eq!(g.model_path.as_deref(), Some("models/hero.glb"));
        assert_eq!(g.poses, vec!["smile".to_string()]);
        assert_eq!(g.motions, vec!["idle".to_string(), "wave".to_string()]);
        let v = catalog.characters.iter().find(|c| c.id == "holo_vid").unwrap();
        assert_eq!(v.kind, "video");
        assert_eq!(v.motions, vec!["idle".to_string()]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gltf_shading_shorthand_and_table_round_trip() {
        // 1. Default PBR omits `shading:` and parses back as Pbr.
        let pbr_doc = CharacterDocument::new_with_kind("pbr_actor", ActorKind::Gltf);
        let pbr_hson = pbr_doc.to_hson();
        assert!(!pbr_hson.contains("shading:"), "default PBR should omit shading: {pbr_hson}");
        let pbr_parsed = CharacterDocument::parse(&pbr_hson).expect("parse PBR");
        assert_eq!(pbr_parsed.gltf.shading, GltfShadingConfig::Pbr);

        // 2. Shorthand `"toon"` / `"cel"` round-trips as default ToonConfig shorthand.
        let mut toon_short = CharacterDocument::new_with_kind("toon_short", ActorKind::Gltf);
        toon_short.gltf.model = "models/shinano.glb".to_string();
        toon_short.gltf.shading = GltfShadingConfig::Toon(ToonConfig::default());
        let short_hson = toon_short.to_hson();
        assert!(short_hson.contains("shading: \"toon\""));
        let short_parsed = CharacterDocument::parse(&short_hson).expect("parse toon shorthand");
        assert_eq!(
            short_parsed.gltf.shading,
            GltfShadingConfig::Toon(ToonConfig::default())
        );

        let cel_parsed = CharacterDocument::parse(
            r#".{ name: "cel_actor", kind: "gltf", model: "models/a.glb", shading: "cel" }"#,
        )
        .expect("parse cel alias");
        assert_eq!(
            cel_parsed.gltf.shading,
            GltfShadingConfig::Toon(ToonConfig::default())
        );

        // 3. Full structured table with custom fields + per-material overrides round-trips losslessly.
        let mut custom = ToonConfig {
            shade_color: [0.72, 0.64, 0.74],
            threshold: 0.08,
            softness: 0.06,
            shading_weight: 0.9,
            specular_strength: 0.25,
            specular_threshold: 0.88,
            rim_strength: 0.3,
            rim_width: 0.42,
            rim_color: [0.95, 0.92, 1.0],
            outline_width: 1.5,
            outline_color: [0.28, 0.22, 0.26],
            face_anchor: Some("Head".to_string()),
            face_forward: [0.0, 0.0, -1.0],
            face_up: [0.0, 1.0, 0.0],
            face_center: Some([0.0, 0.08, 0.01]),
            face_normal_blend: 0.75,
            materials: BTreeMap::new(),
        };
        custom.materials.insert(
            "Shinano_face".to_string(),
            ToonMaterialOverride {
                shade_color: Some([0.9, 0.8, 0.82]),
                threshold: Some(-0.05),
                softness: Some(0.08),
                shading_weight: Some(0.55),
                specular_strength: Some(0.0),
                specular_threshold: Some(0.95),
                rim_strength: Some(0.1),
                rim_width: Some(0.3),
                rim_color: Some([1.0, 0.95, 0.9]),
                outline_width: Some(0.8),
                outline_color: Some([0.4, 0.3, 0.32]),
                is_face: Some(true),
                face_normal_blend: Some(0.9),
            },
        );
        custom.materials.insert(
            "Shinano_face_alpha".to_string(),
            ToonMaterialOverride {
                outline_width: Some(0.0),
                ..Default::default()
            },
        );

        let mut custom_doc = CharacterDocument::new_with_kind("shinano", ActorKind::Gltf);
        custom_doc.gltf.model = "models/shinano.glb".to_string();
        custom_doc.gltf.shading = GltfShadingConfig::Toon(custom.clone());
        let custom_hson = custom_doc.to_hson();
        assert!(custom_hson.contains("kind: \"toon\""));
        assert!(custom_hson.contains("Shinano_face"));
        let custom_parsed = CharacterDocument::parse(&custom_hson).expect("parse custom toon table");
        assert_eq!(custom_parsed.gltf.shading, GltfShadingConfig::Toon(custom));
    }
}
