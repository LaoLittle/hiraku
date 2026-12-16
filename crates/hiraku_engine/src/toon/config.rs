//! Configuration types for built-in cel/toon shading on 3D glTF actors and 3D stages.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const DEFAULT_SHADE_COLOR: [f32; 3] = [0.78, 0.70, 0.76];
const DEFAULT_THRESHOLD: f32 = 0.0;
const DEFAULT_SOFTNESS: f32 = 0.04;
const DEFAULT_SHADING_WEIGHT: f32 = 1.0;
const DEFAULT_SPECULAR_STRENGTH: f32 = 0.15;
const DEFAULT_SPECULAR_THRESHOLD: f32 = 0.90;
const DEFAULT_RIM_STRENGTH: f32 = 0.22;
const DEFAULT_RIM_WIDTH: f32 = 0.38;
const DEFAULT_RIM_COLOR: [f32; 3] = [1.0, 0.98, 0.96];
const DEFAULT_OUTLINE_WIDTH: f32 = 1.25;
const DEFAULT_OUTLINE_COLOR: [f32; 3] = [0.34, 0.26, 0.30];
const DEFAULT_FACE_FORWARD: [f32; 3] = [0.0, 0.0, 1.0];
const DEFAULT_FACE_UP: [f32; 3] = [0.0, 1.0, 0.0];
const DEFAULT_FACE_NORMAL_BLEND: f32 = 0.85;

fn default_shade_color() -> [f32; 3] {
    DEFAULT_SHADE_COLOR
}
fn default_threshold() -> f32 {
    DEFAULT_THRESHOLD
}
fn default_softness() -> f32 {
    DEFAULT_SOFTNESS
}
fn default_shading_weight() -> f32 {
    DEFAULT_SHADING_WEIGHT
}
fn default_specular_strength() -> f32 {
    DEFAULT_SPECULAR_STRENGTH
}
fn default_specular_threshold() -> f32 {
    DEFAULT_SPECULAR_THRESHOLD
}
fn default_rim_strength() -> f32 {
    DEFAULT_RIM_STRENGTH
}
fn default_rim_width() -> f32 {
    DEFAULT_RIM_WIDTH
}
fn default_rim_color() -> [f32; 3] {
    DEFAULT_RIM_COLOR
}
fn default_outline_width() -> f32 {
    DEFAULT_OUTLINE_WIDTH
}
fn default_outline_color() -> [f32; 3] {
    DEFAULT_OUTLINE_COLOR
}
fn default_face_forward() -> [f32; 3] {
    DEFAULT_FACE_FORWARD
}
fn default_face_up() -> [f32; 3] {
    DEFAULT_FACE_UP
}
fn default_face_normal_blend() -> f32 {
    DEFAULT_FACE_NORMAL_BLEND
}

/// Cel/toon shading parameters applied to a 3D glTF actor or 3D stage.
///
/// Colors are authored in sRGB (`0.0..=1.0`) and converted to linear light
/// space on upload. Defaults produce crisp anime/cel lighting out of the box
/// on both anime characters and stylized 3D environments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToonConfig {
    /// sRGB shadow tint multiplied onto albedo in the shaded band (`0..=1`).
    #[serde(default = "default_shade_color", alias = "shade_color")]
    pub shade_color: [f32; 3],
    /// Half-Lambert cel terminator threshold in `-1.0..=1.0` (`0.0` = terminator at `N·L = 0`).
    #[serde(default = "default_threshold")]
    pub threshold: f32,
    /// Anti-aliased cel transition band width in `0.001..=1.0`.
    #[serde(default = "default_softness")]
    pub softness: f32,
    /// Overall cel shading weight in `0.0..=1.0` (`1.0` = full cel, `0.0` = flat lit).
    #[serde(default = "default_shading_weight", alias = "shading_weight")]
    pub shading_weight: f32,
    /// Stepped Blinn-Phong specular highlight intensity (`>= 0.0`).
    #[serde(default = "default_specular_strength", alias = "specular_strength")]
    pub specular_strength: f32,
    /// Blinn-Phong `N·H` threshold for the stepped specular highlight (`0.0..=0.999`).
    #[serde(default = "default_specular_threshold", alias = "specular_threshold")]
    pub specular_threshold: f32,
    /// Fresnel silhouette rim highlight intensity (`>= 0.0`).
    #[serde(default = "default_rim_strength", alias = "rim_strength")]
    pub rim_strength: f32,
    /// Fresnel rim edge width in `0.001..=1.0` (smaller = tighter rim).
    #[serde(default = "default_rim_width", alias = "rim_width")]
    pub rim_width: f32,
    /// sRGB Fresnel rim highlight tint (`0..=1`).
    #[serde(default = "default_rim_color", alias = "rim_color")]
    pub rim_color: [f32; 3],
    /// Inverted-hull outline width in pixels at 1080p (`0.0` disables outlines).
    #[serde(default = "default_outline_width", alias = "outline_width")]
    pub outline_width: f32,
    /// sRGB outline tint multiplied onto the surface albedo (`0..=1`).
    #[serde(default = "default_outline_color", alias = "outline_color")]
    pub outline_color: [f32; 3],
    /// Optional bone/node name used as the head-ellipsoid anchor for face materials (e.g. `"Head"`).
    #[serde(default, alias = "face_anchor")]
    pub face_anchor: Option<String>,
    /// Local forward axis of the `face_anchor` bone (defaults to `+Z`).
    #[serde(default = "default_face_forward", alias = "face_forward")]
    pub face_forward: [f32; 3],
    /// Local up axis of the `face_anchor` bone (defaults to `+Y`).
    #[serde(default = "default_face_up", alias = "face_up")]
    pub face_up: [f32; 3],
    /// Optional head center offset in `face_anchor` local space (defaults to `+0.075` along up).
    #[serde(default, alias = "face_center")]
    pub face_center: Option<[f32; 3]>,
    /// Blend between geometric and head-ellipsoid normals on face materials (`0.0..=1.0`).
    #[serde(default = "default_face_normal_blend", alias = "face_normal_blend")]
    pub face_normal_blend: f32,
    /// Per-material overrides keyed by exact material/node name or case-insensitive substring.
    #[serde(default)]
    pub materials: BTreeMap<String, ToonMaterialOverride>,
}

impl Default for ToonConfig {
    fn default() -> Self {
        Self {
            shade_color: DEFAULT_SHADE_COLOR,
            threshold: DEFAULT_THRESHOLD,
            softness: DEFAULT_SOFTNESS,
            shading_weight: DEFAULT_SHADING_WEIGHT,
            specular_strength: DEFAULT_SPECULAR_STRENGTH,
            specular_threshold: DEFAULT_SPECULAR_THRESHOLD,
            rim_strength: DEFAULT_RIM_STRENGTH,
            rim_width: DEFAULT_RIM_WIDTH,
            rim_color: DEFAULT_RIM_COLOR,
            outline_width: DEFAULT_OUTLINE_WIDTH,
            outline_color: DEFAULT_OUTLINE_COLOR,
            face_anchor: None,
            face_forward: DEFAULT_FACE_FORWARD,
            face_up: DEFAULT_FACE_UP,
            face_center: None,
            face_normal_blend: DEFAULT_FACE_NORMAL_BLEND,
            materials: BTreeMap::new(),
        }
    }
}

/// Optional per-material overrides inside [`ToonConfig::materials`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToonMaterialOverride {
    #[serde(default, alias = "shade_color")]
    pub shade_color: Option<[f32; 3]>,
    #[serde(default)]
    pub threshold: Option<f32>,
    #[serde(default)]
    pub softness: Option<f32>,
    #[serde(default, alias = "shading_weight")]
    pub shading_weight: Option<f32>,
    #[serde(default, alias = "specular_strength")]
    pub specular_strength: Option<f32>,
    #[serde(default, alias = "specular_threshold")]
    pub specular_threshold: Option<f32>,
    #[serde(default, alias = "rim_strength")]
    pub rim_strength: Option<f32>,
    #[serde(default, alias = "rim_width")]
    pub rim_width: Option<f32>,
    #[serde(default, alias = "rim_color")]
    pub rim_color: Option<[f32; 3]>,
    #[serde(default, alias = "outline_width")]
    pub outline_width: Option<f32>,
    #[serde(default, alias = "outline_color")]
    pub outline_color: Option<[f32; 3]>,
    /// Opt this material into smooth head-ellipsoid face normal blending.
    #[serde(default, alias = "is_face", alias = "face")]
    pub is_face: Option<bool>,
    #[serde(default, alias = "face_normal_blend")]
    pub face_normal_blend: Option<f32>,
}

/// Shading mode for a 3D glTF character (`.char.hson`).
///
/// Accepts either shorthand strings (`"pbr"`, `"toon"`, `"cel"`) or a structured
/// table (`.{ kind: "toon", shadeColor: ..., outlineWidth: ..., ... }`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum GltfShadingConfig {
    #[default]
    Pbr,
    Toon(ToonConfig),
}

impl GltfShadingConfig {
    pub fn is_toon(&self) -> bool {
        matches!(self, Self::Toon(_))
    }

    pub fn toon_config(&self) -> Option<&ToonConfig> {
        match self {
            Self::Pbr => None,
            Self::Toon(config) => Some(config),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GltfShadingRepr {
    Shorthand(String),
    Table(GltfShadingTable),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum GltfShadingTable {
    Pbr,
    #[serde(alias = "cel")]
    Toon(ToonConfig),
}

impl<'de> Deserialize<'de> for GltfShadingConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match GltfShadingRepr::deserialize(deserializer)? {
            GltfShadingRepr::Shorthand(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "pbr" => Ok(Self::Pbr),
                "toon" | "cel" => Ok(Self::Toon(ToonConfig::default())),
                other => Err(serde::de::Error::custom(format!(
                    "unknown glTF shading preset `{other}` (expected \"pbr\" or \"toon\")"
                ))),
            },
            GltfShadingRepr::Table(GltfShadingTable::Pbr) => Ok(Self::Pbr),
            GltfShadingRepr::Table(GltfShadingTable::Toon(config)) => Ok(Self::Toon(config)),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum GltfShadingSerializeRef<'a> {
    Toon(&'a ToonConfig),
}

impl Serialize for GltfShadingConfig {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Pbr => serializer.serialize_str("pbr"),
            Self::Toon(config) if *config == ToonConfig::default() => {
                serializer.serialize_str("toon")
            }
            Self::Toon(config) => GltfShadingSerializeRef::Toon(config).serialize(serializer),
        }
    }
}

fn valid_srgb(rgb: [f32; 3]) -> bool {
    rgb.into_iter().all(|c| c.is_finite() && (0.0..=1.0).contains(&c))
}

fn valid_nonzero_vec3(v: [f32; 3]) -> bool {
    v.into_iter().all(f32::is_finite) && (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]) > 1e-8
}

impl ToonMaterialOverride {
    pub fn validate(&self) -> Result<(), String> {
        if self.shade_color.is_some_and(|c| !valid_srgb(c)) {
            return Err("shadeColor components must be finite and in 0..=1".into());
        }
        if self
            .threshold
            .is_some_and(|v| !v.is_finite() || !(-1.0..=1.0).contains(&v))
        {
            return Err("threshold must be finite and in -1..=1".into());
        }
        if self
            .softness
            .is_some_and(|v| !v.is_finite() || !(0.001..=1.0).contains(&v))
        {
            return Err("softness must be finite and in 0.001..=1".into());
        }
        if self
            .shading_weight
            .is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v))
        {
            return Err("shadingWeight must be finite and in 0..=1".into());
        }
        if self
            .specular_strength
            .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err("specularStrength must be finite and non-negative".into());
        }
        if self
            .specular_threshold
            .is_some_and(|v| !v.is_finite() || !(0.0..=0.999).contains(&v))
        {
            return Err("specularThreshold must be finite and in 0..=0.999".into());
        }
        if self.rim_strength.is_some_and(|v| !v.is_finite() || v < 0.0) {
            return Err("rimStrength must be finite and non-negative".into());
        }
        if self
            .rim_width
            .is_some_and(|v| !v.is_finite() || !(0.001..=1.0).contains(&v))
        {
            return Err("rimWidth must be finite and in 0.001..=1".into());
        }
        if self.rim_color.is_some_and(|c| !valid_srgb(c)) {
            return Err("rimColor components must be finite and in 0..=1".into());
        }
        if self
            .outline_width
            .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err("outlineWidth must be finite and non-negative".into());
        }
        if self.outline_color.is_some_and(|c| !valid_srgb(c)) {
            return Err("outlineColor components must be finite and in 0..=1".into());
        }
        if self
            .face_normal_blend
            .is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v))
        {
            return Err("faceNormalBlend must be finite and in 0..=1".into());
        }
        Ok(())
    }
}

impl ToonConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !valid_srgb(self.shade_color) {
            return Err("shadeColor components must be finite and in 0..=1".into());
        }
        if !self.threshold.is_finite() || !(-1.0..=1.0).contains(&self.threshold) {
            return Err("threshold must be finite and in -1..=1".into());
        }
        if !self.softness.is_finite() || !(0.001..=1.0).contains(&self.softness) {
            return Err("softness must be finite and in 0.001..=1".into());
        }
        if !self.shading_weight.is_finite() || !(0.0..=1.0).contains(&self.shading_weight) {
            return Err("shadingWeight must be finite and in 0..=1".into());
        }
        if !self.specular_strength.is_finite() || self.specular_strength < 0.0 {
            return Err("specularStrength must be finite and non-negative".into());
        }
        if !self.specular_threshold.is_finite() || !(0.0..=0.999).contains(&self.specular_threshold)
        {
            return Err("specularThreshold must be finite and in 0..=0.999".into());
        }
        if !self.rim_strength.is_finite() || self.rim_strength < 0.0 {
            return Err("rimStrength must be finite and non-negative".into());
        }
        if !self.rim_width.is_finite() || !(0.001..=1.0).contains(&self.rim_width) {
            return Err("rimWidth must be finite and in 0.001..=1".into());
        }
        if !valid_srgb(self.rim_color) {
            return Err("rimColor components must be finite and in 0..=1".into());
        }
        if !self.outline_width.is_finite() || self.outline_width < 0.0 {
            return Err("outlineWidth must be finite and non-negative".into());
        }
        if !valid_srgb(self.outline_color) {
            return Err("outlineColor components must be finite and in 0..=1".into());
        }
        if self
            .face_anchor
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Err("faceAnchor must not be empty".into());
        }
        if !valid_nonzero_vec3(self.face_forward) {
            return Err("faceForward must be a finite non-zero vector".into());
        }
        if !valid_nonzero_vec3(self.face_up) {
            return Err("faceUp must be a finite non-zero vector".into());
        }
        if self
            .face_center
            .is_some_and(|c| !c.into_iter().all(f32::is_finite))
        {
            return Err("faceCenter must be finite".into());
        }
        if !self.face_normal_blend.is_finite() || !(0.0..=1.0).contains(&self.face_normal_blend) {
            return Err("faceNormalBlend must be finite and in 0..=1".into());
        }
        for (name, ov) in &self.materials {
            if name.trim().is_empty() {
                return Err("toon material override key must not be empty".into());
            }
            ov.validate()
                .map_err(|err| format!("toon material `{name}`: {err}"))?;
        }
        Ok(())
    }

    /// Finds the best matching per-material override for a mesh's glTF material name
    /// and/or entity node name.
    ///
    /// Priority:
    /// 1. Exact match on `material_name`
    /// 2. Exact match on `node_name`
    /// 3. Longest case-insensitive substring match against `material_name` or `node_name`
    pub(crate) fn match_override(
        &self,
        material_name: Option<&str>,
        node_name: Option<&str>,
    ) -> Option<&ToonMaterialOverride> {
        if self.materials.is_empty() {
            return None;
        }
        if let Some(mat) = material_name
            && let Some(ov) = self.materials.get(mat)
        {
            return Some(ov);
        }
        if let Some(node) = node_name
            && let Some(ov) = self.materials.get(node)
        {
            return Some(ov);
        }
        let mat_lower = material_name.map(str::to_ascii_lowercase);
        let node_lower = node_name.map(str::to_ascii_lowercase);
        let mut best: Option<(usize, &ToonMaterialOverride)> = None;
        for (pattern, ov) in &self.materials {
            let pat_lower = pattern.to_ascii_lowercase();
            let matched = mat_lower
                .as_deref()
                .is_some_and(|m| m.contains(&pat_lower))
                || node_lower
                    .as_deref()
                    .is_some_and(|n| n.contains(&pat_lower));
            if matched && best.is_none_or(|(len, _)| pattern.len() > len) {
                best = Some((pattern.len(), ov));
            }
        }
        best.map(|(_, ov)| ov)
    }
}
