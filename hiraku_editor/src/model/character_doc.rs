//! Structured `.char.hson` character & expression document model for the Characters Composer GUI.
//!
//! Parses existing `.char.hson` files via `hiraku_script::hson`, provides structured mutations
//! for slots, parts (texture/path, slot, offset, layer, blend, color, rect, mask), expressions
//! (part composition, nested sub-expressions, slot clears), `basis`, and `default_expression`,
//! and serializes clean engine-valid `.char.hson` files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use hiraku_engine::toon::{GltfShadingConfig, ToonConfig, ToonMaterialOverride};
use hiraku_script::hson::{self, HsonMap, HsonValue};

use crate::model::asset_import::{normalize_asset_slug, resolve_project_asset_dirs};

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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharacterDocument {
    pub name: String,
    pub kind: ActorKind,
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

        Ok(Self {
            name,
            kind,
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

    /// Serializes this `CharacterDocument` back into clean, deterministic `.char.hson`.
    ///
    /// For `Layered2d` characters without motions/transitions, omits `kind` and all multi-mode
    /// fields so 100% of existing `.char.hson` files round-trip cleanly.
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

    /// Writes this `.char.hson` into `<project_root>/<charactersDir>/<slug>.char.hson` (or
    /// overwrites `existing_rel` when editing an existing character). Returns the project-relative
    /// forward-slash path.
    pub fn save_to_project(
        &self,
        project_root: &Path,
        existing_rel: Option<&str>,
    ) -> Result<String, String> {
        let rel = existing_rel.map(ToString::to_string).unwrap_or_else(|| {
            let chars_dir = resolve_project_asset_dirs(project_root).characters;
            format!(
                "{}/{}.char.hson",
                chars_dir.trim_end_matches('/'),
                normalize_asset_slug(&self.name)
            )
        });
        let abs = project_root.join(&rel);
        if let Some(parent) = abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create characters dir: {e}"))?;
        }
        fs::write(&abs, self.to_hson())
            .map_err(|e| format!("failed to write `{rel}`: {e}"))?;
        Ok(rel)
    }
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
            if name.ends_with(".char.hson") {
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
