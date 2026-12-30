use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use bevy::{math::Vec2, prelude::Resource};
use hiraku_script::hson::{self, HsonValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;

use crate::{
    texture::{TextureCatalog, TextureCatalogError, load_texture_catalog},
    vfs::{HdpVfs, VfsError},
};

pub(crate) const DEFAULT_CHARACTER_FADE: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CharacterKind {
    #[default]
    #[serde(alias = "layered_2d", alias = "layered-2d")]
    Layered2d,
    Video,
    #[serde(alias = "3d", alias = "gltf3d")]
    Gltf,
}

impl CharacterKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Layered2d => "layered2d",
            Self::Video => "video",
            Self::Gltf => "gltf",
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CharacterMotionDefinition {
    /// Backing clip identifier:
    /// - `Layered2d`: procedural preset name (e.g. `"breathe"`, `"bob"`) or motion ID.
    /// - `Video`: resolved VFS video path or `MovieCatalog` identifier.
    /// - `Gltf`: glTF `AnimationClip` name inside the `.glb` / `.gltf` asset.
    pub(crate) clip: String,
    pub(crate) looped: bool,
    pub(crate) speed: f32,
    /// Optional expression/pose frame sequence for `Layered2d` frame-based motions.
    pub(crate) frames: Vec<String>,
    pub(crate) fps: f32,
    /// Optional packed-alpha layout override for `Video` clips.
    pub(crate) layout: Option<hiraku_video::AlphaLayout>,
}

impl Default for CharacterMotionDefinition {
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

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CharacterTransitionRule {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) clip: String,
    pub(crate) entry_fade: Option<Duration>,
    pub(crate) exit_fade: Option<Duration>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CharacterVideoPoseDefinition {
    pub(crate) slot: Option<usize>,
    pub(crate) clip: Option<String>,
    pub(crate) motion: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CharacterVideoConfig {
    pub(crate) scale: f32,
    pub(crate) offset: Vec2,
    pub(crate) size: Option<[f32; 2]>,
    pub(crate) poses: BTreeMap<String, CharacterVideoPoseDefinition>,
}

impl Default for CharacterVideoConfig {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset: Vec2::ZERO,
            size: None,
            poses: BTreeMap::new(),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CharacterGltfCamera {
    pub(crate) distance: f32,
    pub(crate) fov_deg: f32,
    pub(crate) look_at: [f32; 3],
    pub(crate) offset: [f32; 2],
    pub(crate) resolution: [u32; 2],
    pub(crate) light_intensity: f32,
}

impl Default for CharacterGltfCamera {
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

#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CharacterGltfPoseDefinition {
    pub(crate) slot: Option<usize>,
    pub(crate) morphs: BTreeMap<String, f32>,
    pub(crate) show_nodes: Vec<String>,
    pub(crate) hide_nodes: Vec<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ResolvedGltfPose {
    pub(crate) morphs: BTreeMap<String, f32>,
    pub(crate) show_nodes: Vec<String>,
    pub(crate) hide_nodes: Vec<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CharacterGltfConfig {
    pub(crate) model: String,
    pub(crate) camera: CharacterGltfCamera,
    pub(crate) poses: BTreeMap<String, CharacterGltfPoseDefinition>,
    pub(crate) scale: f32,
    pub(crate) offset: Vec2,
    pub(crate) shading: crate::toon::GltfShadingConfig,
}

#[derive(Clone, Debug, Default, Resource)]
pub(crate) struct CharacterCatalog {
    pub(crate) characters: BTreeMap<String, CharacterDefinition>,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct CharacterDefinition {
    pub(crate) name: String,
    pub(crate) kind: CharacterKind,
    /// Named slots are assigned in declaration order so authored state changes
    /// have stable internal identities instead of relying on part names.
    pub(crate) slots: BTreeMap<String, usize>,
    pub(crate) parts: Vec<CharacterPartDefinition>,
    /// Original texture catalog identifier per part id (when authored via `texture: "..."`).
    pub(crate) part_texture_ids: BTreeMap<String, String>,
    pub(crate) expressions: BTreeMap<String, CharacterExpressionDefinition>,
    pub(crate) basis: Vec<String>,
    pub(crate) default_expression: Option<String>,
    pub(crate) motions: BTreeMap<String, CharacterMotionDefinition>,
    pub(crate) transitions: Vec<CharacterTransitionRule>,
    pub(crate) default_motion: Option<String>,
    pub(crate) default_fade: Duration,
    pub(crate) video: Option<CharacterVideoConfig>,
    pub(crate) gltf: Option<CharacterGltfConfig>,
}

#[derive(Clone, Debug)]
pub(crate) struct CharacterPartDefinition {
    pub(crate) id: String,
    pub(crate) slot: Option<usize>,
    pub(crate) path: String,
    /// Loose multi-image characters are decoded only for CPU atlas assembly.
    pub(crate) pack_source: bool,
    pub(crate) offset: Vec2,
    pub(crate) layer: f32,
    pub(crate) rect: Option<[f32; 4]>,
    pub(crate) mask: Option<CharacterMaskDefinition>,
    pub(crate) blend: CharacterBlendMode,
    pub(crate) color: [u8; 4],
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CharacterMaskKind {
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub(crate) struct CharacterMaskDefinition {
    pub(crate) kind: CharacterMaskKind,
    #[serde(rename = "ref")]
    pub(crate) reference: u8,
    #[serde(default = "mask_visible")]
    /// Whether a writer also contributes its own color to the composition.
    pub(crate) visible: bool,
    #[serde(default)]
    /// Stencil tests source alpha; alpha coverage preserves soft mask edges.
    pub(crate) coverage: CharacterMaskCoverage,
}

fn mask_visible() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CharacterMaskCoverage {
    #[default]
    Stencil,
    Alpha,
}

impl Default for CharacterMaskDefinition {
    fn default() -> Self {
        Self {
            kind: CharacterMaskKind::Write,
            reference: 1,
            visible: true,
            coverage: CharacterMaskCoverage::Stencil,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CharacterBlendMode {
    #[default]
    Normal,
    Multiply,
}

#[derive(Clone, Debug)]
pub(crate) struct CharacterExpressionDefinition {
    pub(crate) slot: Option<usize>,
    pub(crate) parts: Vec<String>,
    pub(crate) expressions: Vec<String>,
}

impl CharacterDefinition {
    /// Resolves a data-driven transition clip when switching from motion `from` to `to`.
    ///
    /// - Priority 1: exact match (`rule.from == from && rule.to == to`)
    /// - Priority 2: single-ended wildcard (`rule.from == from && rule.to == "*"` or `rule.from == "*" && rule.to == to`)
    /// - Priority 3: `None` (runtime falls back to `FirstFrameReady` + opacity/skeletal fade)
    #[allow(dead_code)]
    pub(crate) fn resolve_transition(
        &self,
        from: &str,
        to: &str,
    ) -> Option<&CharacterTransitionRule> {
        if let Some(exact) = self.transitions.iter().find(|rule| {
            rule.from != "*" && rule.to != "*" && rule.from == from && rule.to == to
        }) {
            return Some(exact);
        }
        self.transitions.iter().find(|rule| {
            (rule.from != "*" && rule.from == from && rule.to == "*")
                || (rule.from == "*" && rule.to != "*" && rule.to == to)
        })
    }

    /// Returns all public (non-`__` prefixed) pose/expression names declared on this character.
    pub(crate) fn public_pose_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for name in self.expressions.keys() {
            if !name.starts_with("__") {
                names.insert(name.clone());
            }
        }
        if let Some(video) = &self.video {
            for name in video.poses.keys() {
                if !name.starts_with("__") {
                    names.insert(name.clone());
                }
            }
        }
        if let Some(gltf) = &self.gltf {
            for name in gltf.poses.keys() {
                if !name.starts_with("__") {
                    names.insert(name.clone());
                }
            }
        }
        names.into_iter().collect()
    }

    /// Resolves composed morph target weights and node visibility toggles for a `Gltf` character.
    ///
    /// Applies `basis` (or `default_expression`) followed by `expressions`; poses sharing a slot
    /// replace earlier poses in that slot while preserving independent slots.
    pub(crate) fn resolve_gltf_poses(
        &self,
        expressions: &[String],
    ) -> Result<ResolvedGltfPose, String> {
        let Some(gltf) = &self.gltf else {
            return Err(format!("character `{}` is not a gltf actor", self.name));
        };
        let basis = if self.basis.is_empty() {
            self.default_expression.iter().cloned().collect::<Vec<_>>()
        } else {
            self.basis.clone()
        };
        let mut ordered: Vec<(Option<usize>, &CharacterGltfPoseDefinition)> = Vec::new();
        for pose_name in basis.iter().chain(expressions) {
            let pose = gltf.poses.get(pose_name).ok_or_else(|| {
                format!(
                    "character `{}` has no pose named `{pose_name}`",
                    self.name
                )
            })?;
            if let Some(slot) = pose.slot {
                ordered.retain(|(existing_slot, _)| *existing_slot != Some(slot));
            }
            ordered.push((pose.slot, pose));
        }

        let mut morphs = BTreeMap::new();
        let mut shown = BTreeSet::new();
        let mut hidden = BTreeSet::new();
        for (_, pose) in ordered {
            for (target, &weight) in &pose.morphs {
                morphs.insert(target.clone(), weight);
            }
            for node in &pose.show_nodes {
                hidden.remove(node);
                shown.insert(node.clone());
            }
            for node in &pose.hide_nodes {
                shown.remove(node);
                hidden.insert(node.clone());
            }
        }
        Ok(ResolvedGltfPose {
            morphs,
            show_nodes: shown.into_iter().collect(),
            hide_nodes: hidden.into_iter().collect(),
        })
    }

    pub(crate) fn parts_for_expressions(
        &self,
        expressions: &[String],
    ) -> Result<Vec<CharacterPartDefinition>, String> {
        match self.kind {
            CharacterKind::Gltf if self.parts.is_empty() => {
                let _ = self.resolve_gltf_poses(expressions)?;
                return Ok(Vec::new());
            }
            CharacterKind::Video if self.parts.is_empty() => {
                if let Some(video) = &self.video {
                    let basis = if self.basis.is_empty() {
                        self.default_expression.iter().cloned().collect::<Vec<_>>()
                    } else {
                        self.basis.clone()
                    };
                    for pose_name in basis.iter().chain(expressions) {
                        if !video.poses.contains_key(pose_name)
                            && !self.expressions.contains_key(pose_name)
                        {
                            return Err(format!(
                                "character `{}` has no pose named `{pose_name}`",
                                self.name
                            ));
                        }
                    }
                }
                return Ok(Vec::new());
            }
            _ => {}
        }

        let mut selected = BTreeMap::<SelectionKey<'_>, Vec<&str>>::new();
        let basis: &[String] = if !self.basis.is_empty() {
            &self.basis
        } else if let Some(default_expr) = &self.default_expression {
            std::slice::from_ref(default_expr)
        } else {
            &[]
        };
        if basis.is_empty() && expressions.is_empty() {
            return Ok(self.parts.clone());
        }

        let mut resolving = Vec::new();
        for expression in basis.iter().chain(expressions) {
            self.apply_expression(expression.as_str(), &mut selected, &mut resolving)?;
        }

        let selected_ids = selected
            .into_iter()
            .flat_map(|(slot, ids)| ids.into_iter().map(move |id| (slot, id)))
            .collect::<Vec<_>>();
        Ok(self
            .parts
            .iter()
            .filter_map(|part| {
                let slot = selected_ids
                    .iter()
                    .find_map(|(slot, id)| (*id == part.id.as_str()).then_some(slot))?;
                let mut part = part.clone();
                if let SelectionKey::Slot(index) = slot {
                    part.slot = Some(*index);
                }
                Some(part)
            })
            .collect())
    }

    fn apply_expression<'a>(
        &'a self,
        name: &'a str,
        selected: &mut BTreeMap<SelectionKey<'a>, Vec<&'a str>>,
        resolving: &mut Vec<&'a str>,
    ) -> Result<(), String> {
        if resolving.contains(&name) {
            return Err(format!(
                "character `{}` has a circular expression reference at `{name}`",
                self.name
            ));
        }
        let Some(expression) = self.expressions.get(name) else {
            if let Some(part) = self.parts.iter().find(|part| part.id == name) {
                let key = part
                    .slot
                    .map(SelectionKey::Slot)
                    .unwrap_or(SelectionKey::Expression(name));
                selected.insert(key, vec![name]);
                return Ok(());
            }
            return Err(format!(
                "character `{}` has no expression or part named `{name}`",
                self.name
            ));
        };
        resolving.push(name);
        for nested in &expression.expressions {
            self.apply_expression(nested.as_str(), selected, resolving)?;
        }
        resolving.pop();

        if let Some(slot) = expression.slot {
            // An explicitly slotted expression with no parts clears that slot.
            // This is required by presets such as `Pale1-Off`.
            selected.insert(
                SelectionKey::Slot(slot),
                expression.parts.iter().map(String::as_str).collect(),
            );
        } else {
            // Parts are the source of truth for slot ownership. Grouping is
            // important because one expression may intentionally contain
            // several layers in the same slot (for example an arm and shadow).
            let mut grouped = BTreeMap::<SelectionKey<'a>, Vec<&'a str>>::new();
            for part_id in &expression.parts {
                let part = self.parts.iter().find(|part| &part.id == part_id).ok_or_else(|| {
                    format!(
                        "character `{}` expression `{name}` references missing part `{part_id}`",
                        self.name
                    )
                })?;
                let key = part
                    .slot
                    .map(SelectionKey::Slot)
                    .unwrap_or(SelectionKey::Expression(part_id.as_str()));
                grouped.entry(key).or_default().push(part_id.as_str());
            }
            selected.extend(grouped);
        }
        Ok(())
    }

    /// Returns declared slot names ordered by their internal slot index.
    pub(crate) fn ordered_slot_names(&self) -> Vec<String> {
        let mut pairs: Vec<(usize, String)> = self
            .slots
            .iter()
            .map(|(name, &index)| (index, name.clone()))
            .collect();
        pairs.sort_by_key(|(index, _)| *index);
        pairs.into_iter().map(|(_, name)| name).collect()
    }

    /// Returns the slot name corresponding to a resolved slot index.
    pub(crate) fn slot_name(&self, index: usize) -> Option<&str> {
        self.slots
            .iter()
            .find_map(|(name, &idx)| (idx == index).then_some(name.as_str()))
    }

    /// Groups public (non-`__` prefixed) expressions by the slots they affect,
    /// placing multi-slot presets first, followed by single-slot overrides in slot order.
    pub(crate) fn grouped_poses(&self) -> Vec<(String, Vec<String>)> {
        if self.expressions.is_empty() {
            if let Some(gltf) = &self.gltf
                && !gltf.poses.is_empty()
            {
                return self.grouped_slotted_poses(
                    gltf.poses
                        .iter()
                        .map(|(name, pose)| (name.as_str(), pose.slot)),
                );
            }
            if let Some(video) = &self.video
                && !video.poses.is_empty()
            {
                return self.grouped_slotted_poses(
                    video
                        .poses
                        .iter()
                        .map(|(name, pose)| (name.as_str(), pose.slot)),
                );
            }
        }

        let slot_names = self.ordered_slot_names();
        let mut presets = Vec::new();
        let mut by_slot: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let mut other = Vec::new();

        for name in self.expressions.keys() {
            if name.starts_with("__") {
                continue;
            }
            let mut populated = BTreeSet::new();
            let mut cleared = BTreeSet::new();
            let mut visiting = Vec::new();
            self.collect_expression_slots(name, &mut populated, &mut cleared, &mut visiting);

            if populated.len() > 1 {
                presets.push(name.clone());
            } else if let Some(&slot_idx) = populated.iter().next() {
                by_slot.entry(slot_idx).or_default().push(name.clone());
            } else if cleared.len() == 1 {
                let slot_idx = *cleared.iter().next().unwrap();
                by_slot.entry(slot_idx).or_default().push(name.clone());
            } else if cleared.len() > 1 {
                presets.push(name.clone());
            } else {
                other.push(name.clone());
            }
        }

        let mut groups = Vec::new();
        if !presets.is_empty() {
            presets.sort_by(|a, b| natural_cmp(a, b));
            groups.push(("Presets".to_string(), presets));
        }
        for (slot_idx, slot_name) in slot_names.into_iter().enumerate() {
            if let Some(mut poses) = by_slot.remove(&slot_idx) {
                poses.sort_by(|a, b| natural_cmp(a, b));
                groups.push((slot_name, poses));
            }
        }
        if !other.is_empty() {
            other.sort_by(|a, b| natural_cmp(a, b));
            groups.push(("Other".to_string(), other));
        }
        groups
    }

    fn grouped_slotted_poses<'a>(
        &self,
        entries: impl Iterator<Item = (&'a str, Option<usize>)>,
    ) -> Vec<(String, Vec<String>)> {
        let slot_names = self.ordered_slot_names();
        let mut by_slot: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let mut unslotted = Vec::new();
        for (name, slot) in entries {
            if name.starts_with("__") {
                continue;
            }
            if let Some(slot_idx) = slot {
                by_slot.entry(slot_idx).or_default().push(name.to_string());
            } else {
                unslotted.push(name.to_string());
            }
        }
        let mut groups = Vec::new();
        for (slot_idx, slot_name) in slot_names.into_iter().enumerate() {
            if let Some(mut poses) = by_slot.remove(&slot_idx) {
                poses.sort_by(|a, b| natural_cmp(a, b));
                groups.push((slot_name, poses));
            }
        }
        for (_, mut poses) in by_slot {
            poses.sort_by(|a, b| natural_cmp(a, b));
            unslotted.extend(poses);
        }
        if !unslotted.is_empty() {
            unslotted.sort_by(|a, b| natural_cmp(a, b));
            groups.push(("Poses".to_string(), unslotted));
        }
        groups
    }

    fn collect_expression_slots<'a>(
        &'a self,
        name: &'a str,
        populated: &mut std::collections::BTreeSet<usize>,
        cleared: &mut std::collections::BTreeSet<usize>,
        visiting: &mut Vec<&'a str>,
    ) {
        if visiting.contains(&name) {
            return;
        }
        let Some(expr) = self.expressions.get(name) else {
            if let Some(part) = self.parts.iter().find(|p| p.id == name)
                && let Some(slot) = part.slot
            {
                populated.insert(slot);
            }
            return;
        };
        visiting.push(name);
        for nested in &expr.expressions {
            self.collect_expression_slots(nested, populated, cleared, visiting);
        }
        visiting.pop();

        if let Some(slot) = expr.slot {
            if expr.parts.is_empty() {
                cleared.insert(slot);
            } else {
                populated.insert(slot);
            }
        } else {
            for part_id in &expr.parts {
                if let Some(part) = self.parts.iter().find(|p| &p.id == part_id)
                    && let Some(slot) = part.slot
                {
                    populated.insert(slot);
                }
            }
        }
    }
}

fn natural_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    let mut li = left.chars().peekable();
    let mut ri = right.chars().peekable();
    loop {
        match (li.peek(), ri.peek()) {
            (None, None) => return left.cmp(right),
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(&lc), Some(&rc)) if lc.is_ascii_digit() && rc.is_ascii_digit() => {
                let mut ln = 0u64;
                let mut ldigits = 0usize;
                while let Some(&c) = li.peek() {
                    if let Some(d) = c.to_digit(10) {
                        ln = ln.saturating_mul(10).saturating_add(d as u64);
                        ldigits += 1;
                        li.next();
                    } else {
                        break;
                    }
                }
                let mut rn = 0u64;
                let mut rdigits = 0usize;
                while let Some(&c) = ri.peek() {
                    if let Some(d) = c.to_digit(10) {
                        rn = rn.saturating_mul(10).saturating_add(d as u64);
                        rdigits += 1;
                        ri.next();
                    } else {
                        break;
                    }
                }
                match ln.cmp(&rn).then_with(|| ldigits.cmp(&rdigits)) {
                    std::cmp::Ordering::Equal => continue,
                    ord => return ord,
                }
            }
            (Some(&lc), Some(&rc)) => {
                let ord = lc
                    .to_ascii_lowercase()
                    .cmp(&rc.to_ascii_lowercase())
                    .then_with(|| lc.cmp(&rc));
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                li.next();
                ri.next();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SelectionKey<'a> {
    Slot(usize),
    Expression(&'a str),
}

#[derive(Debug, Error)]
pub(crate) enum CharacterCatalogError {
    #[error("failed to read character data: {0}")]
    Read(#[from] VfsError),
    #[error("failed to load texture data: {0}")]
    Texture(#[from] TextureCatalogError),
    #[error("failed to load character data `{path}`: {message}")]
    Data { path: String, message: String },
}

#[derive(Debug, Deserialize, Default)]
struct CharacterCatalogFile {
    #[serde(default)]
    characters: Vec<CharacterCatalogEntryFile>,
}

#[derive(Debug, Deserialize)]
struct CharacterCatalogEntryFile {
    name: String,
    dir: String,
    #[serde(default)]
    config: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct CharacterConfigFile {
    #[serde(default)]
    kind: CharacterKind,
    #[serde(default)]
    slots: Vec<String>,
    #[serde(default)]
    parts: BTreeMap<String, CharacterPartFile>,
    #[serde(default)]
    expressions: BTreeMap<String, CharacterExpressionFile>,
    #[serde(default)]
    basis: Vec<String>,
    #[serde(default, alias = "defaultExpression")]
    default_expression: Option<String>,
    #[serde(default)]
    motions: Option<CharacterMotionsFile>,
    #[serde(default)]
    transitions: Vec<CharacterTransitionRuleFile>,
    #[serde(default, alias = "defaultMotion")]
    default_motion: Option<String>,
    #[serde(default, alias = "defaultFade")]
    default_fade: Option<HsonValue>,
    #[serde(default, alias = "defaultFadeMs")]
    default_fade_ms: Option<f64>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    camera: Option<CharacterGltfCameraFile>,
    #[serde(default)]
    poses: BTreeMap<String, CharacterPoseFile>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    offset: Option<[f64; 2]>,
    #[serde(default)]
    size: Option<[f64; 2]>,
    #[serde(default)]
    video: Option<CharacterVideoSectionFile>,
    #[serde(default)]
    gltf: Option<CharacterGltfSectionFile>,
    #[serde(default)]
    shading: Option<crate::toon::GltfShadingConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CharacterMotionsFile {
    Map(BTreeMap<String, CharacterMotionEntryFile>),
    List(Vec<CharacterNamedMotionFile>),
}

#[derive(Debug, Deserialize)]
struct CharacterNamedMotionFile {
    id: String,
    #[serde(flatten)]
    entry: CharacterMotionDefinitionFile,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CharacterMotionEntryFile {
    Clip(String),
    Definition(CharacterMotionDefinitionFile),
}

#[derive(Debug, Deserialize, Default)]
struct CharacterMotionDefinitionFile {
    #[serde(default, alias = "preset")]
    clip: Option<String>,
    #[serde(default = "default_motion_looped")]
    looped: bool,
    #[serde(default = "default_motion_speed")]
    speed: f64,
    #[serde(default)]
    frames: Vec<String>,
    #[serde(default = "default_motion_fps")]
    fps: f64,
    #[serde(default)]
    layout: Option<hiraku_video::AlphaLayout>,
}

const fn default_motion_looped() -> bool {
    true
}

const fn default_motion_speed() -> f64 {
    1.0
}

const fn default_motion_fps() -> f64 {
    12.0
}

#[derive(Debug, Deserialize)]
struct CharacterTransitionRuleFile {
    from: String,
    to: String,
    clip: String,
    #[serde(default, alias = "entryFade")]
    entry_fade: Option<HsonValue>,
    #[serde(default, alias = "entryFadeMs")]
    entry_fade_ms: Option<f64>,
    #[serde(default, alias = "exitFade")]
    exit_fade: Option<HsonValue>,
    #[serde(default, alias = "exitFadeMs")]
    exit_fade_ms: Option<f64>,
}

#[derive(Debug, Deserialize, Default)]
struct CharacterGltfCameraFile {
    #[serde(default)]
    distance: Option<f64>,
    #[serde(default, alias = "fovDeg", alias = "fov")]
    fov_deg: Option<f64>,
    #[serde(default, alias = "lookAt")]
    look_at: Option<[f64; 3]>,
    #[serde(default)]
    offset: Option<[f64; 2]>,
    #[serde(default)]
    resolution: Option<[u32; 2]>,
    #[serde(default, alias = "lightIntensity")]
    light_intensity: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CharacterPoseFile {
    ClipOrMotion(String),
    Definition(CharacterPoseDefinitionFile),
}

#[derive(Debug, Deserialize, Default)]
struct CharacterPoseDefinitionFile {
    #[serde(default)]
    slot: Option<String>,
    #[serde(default)]
    clip: Option<String>,
    #[serde(default)]
    motion: Option<String>,
    #[serde(default)]
    morphs: BTreeMap<String, f64>,
    #[serde(default, alias = "showNodes")]
    show_nodes: Vec<String>,
    #[serde(default, alias = "hideNodes")]
    hide_nodes: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
struct CharacterVideoSectionFile {
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    offset: Option<[f64; 2]>,
    #[serde(default)]
    size: Option<[f64; 2]>,
    #[serde(default)]
    poses: BTreeMap<String, CharacterPoseFile>,
}

#[derive(Debug, Deserialize, Default)]
struct CharacterGltfSectionFile {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    camera: Option<CharacterGltfCameraFile>,
    #[serde(default)]
    poses: BTreeMap<String, CharacterPoseFile>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    offset: Option<[f64; 2]>,
    #[serde(default)]
    shading: Option<crate::toon::GltfShadingConfig>,
}

#[derive(Debug, Deserialize)]
struct CharacterDataFile {
    name: String,
    #[serde(flatten)]
    config: CharacterConfigFile,
}

#[derive(Debug, Deserialize)]
struct CharacterPartFile {
    #[serde(default)]
    slot: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    texture: Option<String>,
    #[serde(default)]
    offset: Option<[f64; 2]>,
    #[serde(default)]
    layer: Option<f64>,
    #[serde(default)]
    rect: Option<[f64; 4]>,
    #[serde(default)]
    mask: Option<CharacterMaskDefinition>,
    #[serde(default)]
    blend: CharacterBlendMode,
    #[serde(default = "default_part_color")]
    color: [u8; 4],
}

const fn default_part_color() -> [u8; 4] {
    [255, 255, 255, 255]
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CharacterExpressionFile {
    Parts(Vec<String>),
    Definition {
        #[serde(default)]
        slot: Option<String>,
        #[serde(default)]
        parts: Vec<String>,
        #[serde(default)]
        expressions: Vec<String>,
    },
}

pub(crate) fn load_character_catalog(vfs: &HdpVfs) -> Result<CharacterCatalog, CharacterCatalogError> {
    let Some(directory) = vfs.load_characters_dir_path()? else {
        return Ok(CharacterCatalog::default());
    };

    let textures = load_texture_catalog(vfs)?;
    let catalog_path = vfs.resolve_path(
        Some(vfs.settings_path()),
        &format!("{directory}/characters.hson"),
    );
    let catalog_text = match vfs.read_text(&catalog_path) {
        Ok(catalog_text) => catalog_text,
        Err(VfsError::NotFound(_)) => {
            return load_character_data_files(vfs, &textures, directory);
        }
        Err(error) => return Err(error.into()),
    };
    let file: CharacterCatalogFile = parse_hks_data(&catalog_path, &catalog_text)?;

    let mut characters = BTreeMap::new();
    for entry in file.characters {
        let character_directory = vfs.resolve_path(Some(&catalog_path), &entry.dir);
        let config_relative = entry.config.unwrap_or_else(|| "character.hson".to_string());
        let config_path = vfs.resolve_path(
            Some(&format!("{character_directory}/__dir__")),
            &config_relative,
        );
        let config_text = vfs.read_text(&config_path)?;
        let config: CharacterConfigFile = parse_hks_data(&config_path, &config_text)?;

        let definition = character_definition_from_config(
            vfs,
            &textures,
            entry.name.clone(),
            config_path,
            config,
        )?;
        characters.insert(entry.name, definition);
    }

    Ok(CharacterCatalog {
        characters,
    })
}

fn load_character_data_files(
    vfs: &HdpVfs,
    textures: &TextureCatalog,
    directory: String,
) -> Result<CharacterCatalog, CharacterCatalogError> {
    let mut paths = match vfs.list_files_recursive(&directory) {
        Ok(paths) => paths,
        Err(VfsError::NotFound(_)) => {
            return Ok(CharacterCatalog {
                characters: BTreeMap::new(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    paths.retain(|path| path.ends_with(".char.hson"));
    paths.sort();

    let mut characters = BTreeMap::new();
    for path in paths {
        let source = vfs.read_text(&path)?;
        let data: CharacterDataFile = parse_hks_data(&path, &source)?;
        let definition = character_definition_from_config(
            vfs,
            textures,
            data.name.clone(),
            path,
            data.config,
        )?;
        if characters.insert(data.name.clone(), definition).is_some() {
            return Err(CharacterCatalogError::Data {
                path: data.name,
                message: "character is defined more than once".to_string(),
            });
        }
    }

    Ok(CharacterCatalog {
        characters,
    })
}

fn character_definition_from_config(
    vfs: &HdpVfs,
    textures: &TextureCatalog,
    name: String,
    config_path: String,
    mut config: CharacterConfigFile,
) -> Result<CharacterDefinition, CharacterCatalogError> {
    let slots = build_slot_indices(&config, &config_path)?;
    let mut part_texture_ids = BTreeMap::new();
    let mut parts = std::mem::take(&mut config.parts)
        .into_iter()
        .map(|(id, part)| {
            let (path, texture_rect) = if let Some(texture_name) = part.texture.as_deref() {
                part_texture_ids.insert(id.clone(), texture_name.to_string());
                let texture =
                    textures
                        .resolve(texture_name)
                        .ok_or_else(|| CharacterCatalogError::Data {
                            path: config_path.clone(),
                            message: format!(
                                "part `{id}` references undefined texture `{texture_name}`"
                            ),
                        })?;
                (texture.path.clone(), texture.rect)
            } else {
                let path = part
                    .path
                    .as_deref()
                    .ok_or_else(|| CharacterCatalogError::Data {
                        path: config_path.clone(),
                        message: format!("part `{id}` requires `texture` or `path`"),
                    })?;
                (vfs.resolve_path(Some(&config_path), path), None)
            };
            let rect = part
                .rect
                .map(|rect| {
                    let left = rect[0] as f32;
                    let top = rect[1] as f32;
                    [left, top, left + rect[2] as f32, top + rect[3] as f32]
                })
                .or_else(|| {
                    texture_rect
                        .map(|rect| [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]])
                });
            Ok(CharacterPartDefinition {
                id,
                slot: part
                    .slot
                    .as_deref()
                    .and_then(|name| slots.get(name).copied()),
                path,
                pack_source: false,
                offset: part
                    .offset
                    .map(|offset| Vec2::new(offset[0] as f32, offset[1] as f32))
                    .unwrap_or(Vec2::ZERO),
                layer: part.layer.unwrap_or(0.0) as f32,
                rect,
                mask: part.mask,
                blend: part.blend,
                color: part.color,
            })
        })
        .collect::<Result<Vec<_>, CharacterCatalogError>>()?;
    let pack_source = parts
        .iter()
        .any(|p| parts.first().is_some_and(|first| first.path != p.path));
    for part in &mut parts {
        part.pack_source = pack_source;
    }
    parts.sort_by(|left, right| {
        left.layer
            .partial_cmp(&right.layer)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.id.cmp(&right.id))
    });
    let expressions = std::mem::take(&mut config.expressions)
        .into_iter()
        .map(|(name, expression)| {
            let expression = match expression {
                CharacterExpressionFile::Parts(parts) => CharacterExpressionDefinition {
                    slot: None,
                    parts,
                    expressions: Vec::new(),
                },
                CharacterExpressionFile::Definition {
                    slot,
                    parts,
                    expressions,
                } => CharacterExpressionDefinition {
                    slot: slot.as_deref().and_then(|name| slots.get(name).copied()),
                    parts,
                    expressions,
                },
            };
            (name, expression)
        })
        .collect::<BTreeMap<_, _>>();
    let kind = config.kind;
    let default_fade = resolve_optional_fade_duration(
        config.default_fade.as_ref(),
        config.default_fade_ms,
        &config_path,
        "default_fade",
    )?
    .unwrap_or(DEFAULT_CHARACTER_FADE);

    let motions = parse_character_motions(vfs, kind, &config_path, config.motions.take())?;
    let transitions = parse_character_transitions(
        vfs,
        kind,
        &config_path,
        std::mem::take(&mut config.transitions),
    )?;

    let (video, gltf) = match kind {
        CharacterKind::Layered2d => {
            validate_expressions(
                &expressions,
                &config.basis,
                config.default_expression.as_deref(),
                &parts,
                &config_path,
            )?;
            validate_layered2d_motions(
                &motions,
                &expressions,
                &parts,
                config.default_motion.as_deref(),
                &config_path,
            )?;
            (None, None)
        }
        CharacterKind::Video => {
            let video = build_video_config(vfs, &slots, &config_path, &config)?;
            if !parts.is_empty() || !expressions.is_empty() {
                validate_expressions(
                    &expressions,
                    &[],
                    None,
                    &parts,
                    &config_path,
                )?;
            }
            validate_video_config(
                &video,
                &expressions,
                &motions,
                &config.basis,
                config.default_expression.as_deref(),
                config.default_motion.as_deref(),
                &config_path,
            )?;
            (Some(video), None)
        }
        CharacterKind::Gltf => {
            let gltf = build_gltf_config(vfs, &slots, &config_path, &config)?;
            validate_gltf_config(
                &gltf,
                &expressions,
                &motions,
                &config.basis,
                config.default_expression.as_deref(),
                config.default_motion.as_deref(),
                &config_path,
            )?;
            (None, Some(gltf))
        }
    };

    Ok(CharacterDefinition {
        name,
        kind,
        slots,
        parts,
        part_texture_ids,
        expressions,
        basis: config.basis,
        default_expression: config.default_expression,
        motions,
        transitions,
        default_motion: config.default_motion,
        default_fade,
        video,
        gltf,
    })
}

fn resolve_character_asset_path(vfs: &HdpVfs, config_path: &str, requested: &str) -> String {
    let trimmed = requested.trim();
    if trimmed.starts_with("hdp://")
        || trimmed.starts_with("res:/")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
    {
        return vfs.resolve_path(Some(config_path), trimmed);
    }
    let from_config = vfs.resolve_path(Some(config_path), trimmed);
    if vfs.exists(&from_config) {
        return from_config;
    }
    let root_base = if let Some((archive, _)) = crate::vfs::split_hdp_asset_path(config_path) {
        format!("hdp://{archive}/settings.hson")
    } else {
        vfs.settings_path().to_string()
    };
    let from_root = vfs.resolve_path(Some(&root_base), trimmed);
    if vfs.exists(&from_root)
        || trimmed.starts_with("models/")
        || trimmed.starts_with("movies/")
        || trimmed.starts_with("videos/")
        || trimmed.starts_with("textures/")
        || trimmed.starts_with("characters/")
    {
        return from_root;
    }
    from_config
}

fn is_video_file_path(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    [".mkv", ".webm", ".mkva", ".webma", ".mp4", ".mov", ".m4v"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn resolve_video_clip_reference(vfs: &HdpVfs, config_path: &str, clip: &str) -> String {
    let trimmed = clip.trim();
    if is_video_file_path(trimmed) {
        resolve_character_asset_path(vfs, config_path, trimmed)
    } else {
        trimmed.to_string()
    }
}

fn parse_fade_hson_value(
    value: &HsonValue,
    path: &str,
    field: &str,
) -> Result<Duration, CharacterCatalogError> {
    let err = |msg: String| CharacterCatalogError::Data {
        path: path.to_string(),
        message: format!("invalid `{field}`: {msg}"),
    };
    match value {
        HsonValue::Unsigned(ms) => Ok(Duration::from_millis(*ms)),
        HsonValue::Integer(ms) => {
            let ms = u64::try_from(*ms)
                .map_err(|_| err("duration milliseconds must be non-negative".into()))?;
            Ok(Duration::from_millis(ms))
        }
        HsonValue::Float(seconds) => {
            if !seconds.is_finite() || *seconds < 0.0 || *seconds > 3600.0 {
                return Err(err("duration seconds must be finite and in 0..=3600".into()));
            }
            Ok(Duration::from_secs_f64(*seconds))
        }
        HsonValue::String(raw) => {
            let s = raw.trim();
            if let Some(ms_str) = s.strip_suffix("ms") {
                let ms: f64 = ms_str
                    .trim()
                    .parse()
                    .map_err(|_| err(format!("cannot parse `{s}`")))?;
                if !ms.is_finite() || ms < 0.0 || ms > 3_600_000.0 {
                    return Err(err("duration must be finite and non-negative".into()));
                }
                Ok(Duration::from_secs_f64(ms / 1000.0))
            } else if let Some(sec_str) = s.strip_suffix('s') {
                let secs: f64 = sec_str
                    .trim()
                    .parse()
                    .map_err(|_| err(format!("cannot parse `{s}`")))?;
                if !secs.is_finite() || secs < 0.0 || secs > 3600.0 {
                    return Err(err("duration must be finite and non-negative".into()));
                }
                Ok(Duration::from_secs_f64(secs))
            } else {
                let ms: f64 = s
                    .parse()
                    .map_err(|_| err(format!("expected `<number>ms`, `<number>s`, or integer ms, got `{s}`")))?;
                if !ms.is_finite() || ms < 0.0 || ms > 3_600_000.0 {
                    return Err(err("duration must be finite and non-negative".into()));
                }
                Ok(Duration::from_secs_f64(ms / 1000.0))
            }
        }
        HsonValue::Map(map) => {
            let secs = map
                .get("secs")
                .and_then(HsonValue::as_u64)
                .ok_or_else(|| err("duration map requires non-negative `secs`".into()))?;
            let nanos = map
                .get("nanos")
                .and_then(HsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n < 1_000_000_000)
                .ok_or_else(|| err("duration map `nanos` must be in 0..1_000_000_000".into()))?;
            Ok(Duration::new(secs, nanos))
        }
        _ => Err(err(
            "expected integer milliseconds, float seconds, `\"180ms\"`/`\"0.18s\"`, or `.{ secs, nanos }`".into(),
        )),
    }
}

fn resolve_optional_fade_duration(
    raw_value: Option<&HsonValue>,
    raw_ms: Option<f64>,
    path: &str,
    field: &str,
) -> Result<Option<Duration>, CharacterCatalogError> {
    if let Some(ms) = raw_ms {
        if !ms.is_finite() || ms < 0.0 || ms > 3_600_000.0 {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!("`{field}_ms` must be finite and in 0..=3600000"),
            });
        }
        return Ok(Some(Duration::from_secs_f64(ms / 1000.0)));
    }
    match raw_value {
        None | Some(HsonValue::Null) => Ok(None),
        Some(value) => parse_fade_hson_value(value, path, field).map(Some),
    }
}

fn parse_character_motions(
    vfs: &HdpVfs,
    kind: CharacterKind,
    config_path: &str,
    raw: Option<CharacterMotionsFile>,
) -> Result<BTreeMap<String, CharacterMotionDefinition>, CharacterCatalogError> {
    let Some(raw) = raw else {
        return Ok(BTreeMap::new());
    };
    let entries: Vec<(String, CharacterMotionDefinitionFile)> = match raw {
        CharacterMotionsFile::Map(map) => map
            .into_iter()
            .map(|(id, entry)| match entry {
                CharacterMotionEntryFile::Clip(clip) => (
                    id,
                    CharacterMotionDefinitionFile {
                        clip: Some(clip),
                        looped: true,
                        speed: 1.0,
                        frames: Vec::new(),
                        fps: 12.0,
                        layout: None,
                    },
                ),
                CharacterMotionEntryFile::Definition(def) => (id, def),
            })
            .collect(),
        CharacterMotionsFile::List(list) => {
            list.into_iter().map(|item| (item.id, item.entry)).collect()
        }
    };

    let mut out = BTreeMap::new();
    for (id, entry) in entries {
        let trimmed_id = id.trim();
        if trimmed_id.is_empty() || trimmed_id == "*" {
            return Err(CharacterCatalogError::Data {
                path: config_path.to_string(),
                message: format!("invalid motion identifier `{id}`"),
            });
        }
        let speed = entry.speed as f32;
        if !speed.is_finite() || speed <= 0.0 {
            return Err(CharacterCatalogError::Data {
                path: config_path.to_string(),
                message: format!("motion `{trimmed_id}` speed must be finite and positive"),
            });
        }
        let fps = entry.fps as f32;
        if !fps.is_finite() || fps <= 0.0 {
            return Err(CharacterCatalogError::Data {
                path: config_path.to_string(),
                message: format!("motion `{trimmed_id}` fps must be finite and positive"),
            });
        }
        let raw_clip = entry
            .clip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let clip = match (kind, raw_clip) {
            (CharacterKind::Video, Some(c)) => resolve_video_clip_reference(vfs, config_path, &c),
            (CharacterKind::Video, None) => {
                return Err(CharacterCatalogError::Data {
                    path: config_path.to_string(),
                    message: format!("video motion `{trimmed_id}` requires a `clip` path or movie ID"),
                });
            }
            (CharacterKind::Gltf, Some(c)) => c,
            (CharacterKind::Gltf, None) => trimmed_id.to_string(),
            (CharacterKind::Layered2d, Some(c)) => c,
            (CharacterKind::Layered2d, None) => trimmed_id.to_string(),
        };

        if out
            .insert(
                trimmed_id.to_string(),
                CharacterMotionDefinition {
                    clip,
                    looped: entry.looped,
                    speed,
                    frames: entry.frames,
                    fps,
                    layout: entry.layout,
                },
            )
            .is_some()
        {
            return Err(CharacterCatalogError::Data {
                path: config_path.to_string(),
                message: format!("motion `{trimmed_id}` is declared more than once"),
            });
        }
    }
    Ok(out)
}

fn parse_character_transitions(
    vfs: &HdpVfs,
    kind: CharacterKind,
    config_path: &str,
    raw: Vec<CharacterTransitionRuleFile>,
) -> Result<Vec<CharacterTransitionRule>, CharacterCatalogError> {
    let mut rules = Vec::with_capacity(raw.len());
    for item in raw {
        let from = item.from.trim().to_string();
        let to = item.to.trim().to_string();
        let clip_trimmed = item.clip.trim();
        if from.is_empty() || to.is_empty() || clip_trimmed.is_empty() {
            return Err(CharacterCatalogError::Data {
                path: config_path.to_string(),
                message: "transition rules require non-empty `from`, `to`, and `clip`".to_string(),
            });
        }
        let clip = if kind == CharacterKind::Video {
            resolve_video_clip_reference(vfs, config_path, clip_trimmed)
        } else {
            clip_trimmed.to_string()
        };
        let entry_fade = resolve_optional_fade_duration(
            item.entry_fade.as_ref(),
            item.entry_fade_ms,
            config_path,
            "entry_fade",
        )?;
        let exit_fade = resolve_optional_fade_duration(
            item.exit_fade.as_ref(),
            item.exit_fade_ms,
            config_path,
            "exit_fade",
        )?;
        rules.push(CharacterTransitionRule {
            from,
            to,
            clip,
            entry_fade,
            exit_fade,
        });
    }
    Ok(rules)
}

fn build_video_config(
    vfs: &HdpVfs,
    slots: &BTreeMap<String, usize>,
    config_path: &str,
    config: &CharacterConfigFile,
) -> Result<CharacterVideoConfig, CharacterCatalogError> {
    let section = config.video.as_ref();
    let scale = config
        .scale
        .or_else(|| section.and_then(|s| s.scale))
        .unwrap_or(1.0) as f32;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "video character `scale` must be finite and positive".to_string(),
        });
    }
    let raw_offset = config
        .offset
        .or_else(|| section.and_then(|s| s.offset))
        .unwrap_or([0.0, 0.0]);
    let offset = Vec2::new(raw_offset[0] as f32, raw_offset[1] as f32);
    if !offset.is_finite() {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "video character `offset` must be finite".to_string(),
        });
    }
    let size = match config.size.or_else(|| section.and_then(|s| s.size)) {
        Some([w, h]) => {
            let (w, h) = (w as f32, h as f32);
            if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
                return Err(CharacterCatalogError::Data {
                    path: config_path.to_string(),
                    message: "video character `size` must have finite positive dimensions"
                        .to_string(),
                });
            }
            Some([w, h])
        }
        None => None,
    };

    let mut poses = BTreeMap::new();
    let pose_iter = section
        .into_iter()
        .flat_map(|s| s.poses.iter())
        .chain(config.poses.iter());
    for (pose_name, pose_file) in pose_iter {
        let def = match pose_file {
            CharacterPoseFile::ClipOrMotion(target) => {
                let trimmed = target.trim();
                if is_video_file_path(trimmed) {
                    CharacterVideoPoseDefinition {
                        slot: None,
                        clip: Some(resolve_character_asset_path(vfs, config_path, trimmed)),
                        motion: None,
                    }
                } else {
                    CharacterVideoPoseDefinition {
                        slot: None,
                        clip: None,
                        motion: (!trimmed.is_empty()).then(|| trimmed.to_string()),
                    }
                }
            }
            CharacterPoseFile::Definition(d) => CharacterVideoPoseDefinition {
                slot: d.slot.as_deref().and_then(|s| slots.get(s).copied()),
                clip: d
                    .clip
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|c| resolve_video_clip_reference(vfs, config_path, c)),
                motion: d
                    .motion
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            },
        };
        poses.insert(pose_name.clone(), def);
    }

    Ok(CharacterVideoConfig {
        scale,
        offset,
        size,
        poses,
    })
}

fn build_gltf_config(
    vfs: &HdpVfs,
    slots: &BTreeMap<String, usize>,
    config_path: &str,
    config: &CharacterConfigFile,
) -> Result<CharacterGltfConfig, CharacterCatalogError> {
    let section = config.gltf.as_ref();
    let raw_model = config
        .model
        .as_deref()
        .or_else(|| section.and_then(|s| s.model.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf character requires a non-empty `model` path".to_string(),
        })?;
    let model = resolve_character_asset_path(vfs, config_path, raw_model);

    let cam_file = config.camera.as_ref().or_else(|| section.and_then(|s| s.camera.as_ref()));
    let defaults = CharacterGltfCamera::default();
    let camera = CharacterGltfCamera {
        distance: cam_file
            .and_then(|c| c.distance)
            .map_or(defaults.distance, |v| v as f32),
        fov_deg: cam_file
            .and_then(|c| c.fov_deg)
            .map_or(defaults.fov_deg, |v| v as f32),
        look_at: cam_file.and_then(|c| c.look_at).map_or(defaults.look_at, |v| {
            [v[0] as f32, v[1] as f32, v[2] as f32]
        }),
        offset: cam_file.and_then(|c| c.offset).map_or(defaults.offset, |v| {
            [v[0] as f32, v[1] as f32]
        }),
        resolution: cam_file
            .and_then(|c| c.resolution)
            .unwrap_or(defaults.resolution),
        light_intensity: cam_file
            .and_then(|c| c.light_intensity)
            .map_or(defaults.light_intensity, |v| v as f32),
    };
    if !camera.distance.is_finite() || camera.distance <= 0.0 {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf camera `distance` must be finite and positive".to_string(),
        });
    }
    if !camera.fov_deg.is_finite() || camera.fov_deg <= 0.0 || camera.fov_deg >= 180.0 {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf camera `fov_deg` must be in 0..180 degrees".to_string(),
        });
    }
    if !camera.look_at.into_iter().all(f32::is_finite)
        || !camera.offset.into_iter().all(f32::is_finite)
    {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf camera `look_at` and `offset` must be finite".to_string(),
        });
    }
    if camera.resolution[0] == 0
        || camera.resolution[1] == 0
        || camera.resolution[0] > 8192
        || camera.resolution[1] > 8192
    {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf camera `resolution` dimensions must be in 1..=8192".to_string(),
        });
    }
    if !camera.light_intensity.is_finite() || camera.light_intensity < 0.0 {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf camera `light_intensity` must be finite and non-negative".to_string(),
        });
    }

    let scale = config
        .scale
        .or_else(|| section.and_then(|s| s.scale))
        .unwrap_or(1.0) as f32;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf character `scale` must be finite and positive".to_string(),
        });
    }
    let raw_offset = config
        .offset
        .or_else(|| section.and_then(|s| s.offset))
        .unwrap_or([0.0, 0.0]);
    let offset = Vec2::new(raw_offset[0] as f32, raw_offset[1] as f32);
    if !offset.is_finite() {
        return Err(CharacterCatalogError::Data {
            path: config_path.to_string(),
            message: "gltf character `offset` must be finite".to_string(),
        });
    }

    let mut poses = BTreeMap::new();
    let pose_iter = section
        .into_iter()
        .flat_map(|s| s.poses.iter())
        .chain(config.poses.iter());
    for (pose_name, pose_file) in pose_iter {
        let def = match pose_file {
            CharacterPoseFile::ClipOrMotion(morph_name) => {
                let mut morphs = BTreeMap::new();
                let trimmed = morph_name.trim();
                if !trimmed.is_empty() {
                    morphs.insert(trimmed.to_string(), 1.0);
                }
                CharacterGltfPoseDefinition {
                    slot: None,
                    morphs,
                    show_nodes: Vec::new(),
                    hide_nodes: Vec::new(),
                }
            }
            CharacterPoseFile::Definition(d) => {
                let mut morphs = BTreeMap::new();
                for (target, &weight) in &d.morphs {
                    let w = weight as f32;
                    if !w.is_finite() {
                        return Err(CharacterCatalogError::Data {
                            path: config_path.to_string(),
                            message: format!(
                                "gltf pose `{pose_name}` morph `{target}` weight must be finite"
                            ),
                        });
                    }
                    morphs.insert(target.clone(), w);
                }
                CharacterGltfPoseDefinition {
                    slot: d.slot.as_deref().and_then(|s| slots.get(s).copied()),
                    morphs,
                    show_nodes: d.show_nodes.clone(),
                    hide_nodes: d.hide_nodes.clone(),
                }
            }
        };
        poses.insert(pose_name.clone(), def);
    }

    let shading = config
        .shading
        .clone()
        .or_else(|| section.and_then(|s| s.shading.clone()))
        .unwrap_or_default();
    if let crate::toon::GltfShadingConfig::Toon(toon) = &shading {
        toon.validate()
            .map_err(|message| CharacterCatalogError::Data {
                path: config_path.to_string(),
                message: format!("invalid gltf `shading`: {message}"),
            })?;
    }

    Ok(CharacterGltfConfig {
        model,
        camera,
        poses,
        scale,
        offset,
        shading,
    })
}

fn validate_layered2d_motions(
    motions: &BTreeMap<String, CharacterMotionDefinition>,
    expressions: &BTreeMap<String, CharacterExpressionDefinition>,
    parts: &[CharacterPartDefinition],
    default_motion: Option<&str>,
    path: &str,
) -> Result<(), CharacterCatalogError> {
    if let Some(default_motion) = default_motion
        && default_motion.trim().is_empty()
    {
        return Err(CharacterCatalogError::Data {
            path: path.to_string(),
            message: "default_motion must not be empty".to_string(),
        });
    }
    let has_reference =
        |name: &str| expressions.contains_key(name) || parts.iter().any(|part| part.id == name);
    for (motion_name, motion) in motions {
        for frame in &motion.frames {
            if !has_reference(frame) {
                return Err(CharacterCatalogError::Data {
                    path: path.to_string(),
                    message: format!(
                        "motion `{motion_name}` frame `{frame}` is not a defined expression or part"
                    ),
                });
            }
        }
    }
    Ok(())
}

fn validate_video_config(
    video: &CharacterVideoConfig,
    expressions: &BTreeMap<String, CharacterExpressionDefinition>,
    motions: &BTreeMap<String, CharacterMotionDefinition>,
    basis: &[String],
    default_expression: Option<&str>,
    default_motion: Option<&str>,
    path: &str,
) -> Result<(), CharacterCatalogError> {
    if let Some(default_motion) = default_motion
        && !motions.contains_key(default_motion)
    {
        return Err(CharacterCatalogError::Data {
            path: path.to_string(),
            message: format!("default_motion `{default_motion}` is not defined in `motions`"),
        });
    }
    let has_pose = |name: &str| video.poses.contains_key(name) || expressions.contains_key(name);
    if let Some(default_expression) = default_expression
        && !has_pose(default_expression)
    {
        return Err(CharacterCatalogError::Data {
            path: path.to_string(),
            message: format!("default_expression `{default_expression}` is not defined in `poses`"),
        });
    }
    for pose in basis {
        if !has_pose(pose) {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!("basis references undefined pose `{pose}`"),
            });
        }
    }
    for (pose_name, pose) in &video.poses {
        if let Some(motion_ref) = &pose.motion
            && !motions.is_empty()
            && !motions.contains_key(motion_ref)
        {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!(
                    "video pose `{pose_name}` references undefined motion `{motion_ref}`"
                ),
            });
        }
    }
    Ok(())
}

fn validate_gltf_config(
    gltf: &CharacterGltfConfig,
    expressions: &BTreeMap<String, CharacterExpressionDefinition>,
    motions: &BTreeMap<String, CharacterMotionDefinition>,
    basis: &[String],
    default_expression: Option<&str>,
    default_motion: Option<&str>,
    path: &str,
) -> Result<(), CharacterCatalogError> {
    if let Some(default_motion) = default_motion {
        if default_motion.trim().is_empty() {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: "default_motion must not be empty".to_string(),
            });
        }
        if !motions.is_empty() && !motions.contains_key(default_motion) {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!("default_motion `{default_motion}` is not defined in `motions`"),
            });
        }
    }
    let has_pose = |name: &str| gltf.poses.contains_key(name) || expressions.contains_key(name);
    if let Some(default_expression) = default_expression
        && !has_pose(default_expression)
    {
        return Err(CharacterCatalogError::Data {
            path: path.to_string(),
            message: format!("default_expression `{default_expression}` is not defined in `poses`"),
        });
    }
    for pose in basis {
        if !has_pose(pose) {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!("basis references undefined pose `{pose}`"),
            });
        }
    }
    Ok(())
}

fn build_slot_indices(
    config: &CharacterConfigFile,
    path: &str,
) -> Result<BTreeMap<String, usize>, CharacterCatalogError> {
    let mut slots = BTreeMap::new();
    for name in &config.slots {
        let index = slots.len();
        if slots.insert(name.clone(), index).is_some() {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!("slot `{name}` is declared more than once"),
            });
        }
    }

    // Older files only name slots inside parts/expressions. Keep accepting
    // those files while assigning their extra slots deterministically.
    let pose_slots = config
        .poses
        .values()
        .chain(config.video.iter().flat_map(|v| v.poses.values()))
        .chain(config.gltf.iter().flat_map(|g| g.poses.values()))
        .filter_map(|pose| match pose {
            CharacterPoseFile::ClipOrMotion(_) => None,
            CharacterPoseFile::Definition(def) => def.slot.clone(),
        });

    let mut implicit = config
        .parts
        .values()
        .filter_map(|part| part.slot.clone())
        .chain(
            config
                .expressions
                .values()
                .filter_map(|expression| match expression {
                    CharacterExpressionFile::Parts(_) => None,
                    CharacterExpressionFile::Definition { slot, .. } => slot.clone(),
                }),
        )
        .chain(pose_slots)
        .collect::<Vec<_>>();
    implicit.sort();
    implicit.dedup();
    for name in implicit {
        if !slots.contains_key(&name) {
            let index = slots.len();
            slots.insert(name, index);
        }
    }
    Ok(slots)
}

fn validate_expressions(
    expressions: &BTreeMap<String, CharacterExpressionDefinition>,
    basis: &[String],
    default_expression: Option<&str>,
    parts: &[CharacterPartDefinition],
    path: &str,
) -> Result<(), CharacterCatalogError> {
    let has_reference =
        |name: &str| expressions.contains_key(name) || parts.iter().any(|part| part.id == name);
    if let Some(default_expression) = default_expression
        && !has_reference(default_expression)
    {
        return Err(CharacterCatalogError::Data {
            path: path.to_string(),
            message: format!("default_expression `{default_expression}` is not defined"),
        });
    }

    for expression in basis {
        if !has_reference(expression) {
            return Err(CharacterCatalogError::Data {
                path: path.to_string(),
                message: format!("basis references undefined expression `{expression}`"),
            });
        }
    }

    for (expression, definition) in expressions {
        for part_id in &definition.parts {
            if !parts.iter().any(|part| &part.id == part_id) {
                return Err(CharacterCatalogError::Data {
                    path: path.to_string(),
                    message: format!(
                        "expression `{expression}` references missing part `{part_id}`"
                    ),
                });
            }
        }
        for nested in &definition.expressions {
            if !has_reference(nested) {
                return Err(CharacterCatalogError::Data {
                    path: path.to_string(),
                    message: format!(
                        "expression `{expression}` references undefined expression `{nested}`"
                    ),
                });
            }
        }
    }

    Ok(())
}

fn parse_hks_data<T>(path: &str, source: &str) -> Result<T, CharacterCatalogError>
where
    T: DeserializeOwned,
{
    hson::from_str(source).map_err(|error| CharacterCatalogError::Data {
        path: path.to_string(),
        message: error.render_with_options(path, source, hiraku_script::RenderOptions::terminal()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_masked_multiply_parts_without_splitting_layers() {
        let source = r#".{
            slots: ["eyes", "shade"],
            parts: .{
                eyes: .{ path: "alice.png", slot: "eyes", rect: (0, 0, 32, 16),
                    mask: .{ kind: "write", ref: 2 } },
                shade: .{ path: "alice.png", slot: "shade", rect: (32, 0, 32, 16),
                    mask: .{ kind: "read", ref: 2 }, blend: "multiply",
                    color: [255, 128, 64, 96] }
            },
            basis: ["eyes", "shade"]
        }"#;
        let config = parse_hks_data("characters/alice.char.hson", source)
            .expect("synthetic character config should deserialize");
        let vfs = HdpVfs::new_with_config(".", "settings.hson", "startup.hks");
        let alice = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "alice".into(),
            "characters/alice.char.hson".into(),
            config,
        )
        .expect("mask coverage and multiply blending must be composable");
        let visible = alice
            .parts_for_expressions(&[])
            .expect("basis should resolve");
        assert_eq!(visible.len(), 2);
        assert!(visible.iter().all(|part| !part.pack_source));
        let shade = visible
            .iter()
            .find(|part| part.id == "shade")
            .expect("shade must exist");
        assert_eq!(
            shade.mask,
            Some(CharacterMaskDefinition {
                kind: CharacterMaskKind::Read,
                reference: 2,
                ..Default::default()
            })
        );
        assert_eq!(shade.blend, CharacterBlendMode::Multiply);
        assert_eq!(shade.color, [255, 128, 64, 96]);

        let loose = source.replace(
            "path: \"alice.png\", slot: \"shade\"",
            "path: \"bob.png\", slot: \"shade\"",
        );
        let config = parse_hks_data("characters/alice.char.hson", &loose).expect("loose config");
        let alice = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "alice".into(),
            "characters/alice.char.hson".into(),
            config,
        )
        .expect("loose character");
        assert!(
            alice.parts.iter().all(|part| part.pack_source),
            "load policy is stable across expression subsets"
        );
    }

    #[test]
    fn loads_hks_character_catalog_and_parts() {
        let root =
            std::env::temp_dir().join(format!("hiraku-character-test-{}", std::process::id()));
        let characters = root.join("characters/alice");
        std::fs::create_dir_all(&characters).unwrap();
        std::fs::write(
            root.join("settings.hson"),
            ".{ charactersDir: \"characters\" }",
        )
        .unwrap();
        std::fs::write(
            root.join("characters/characters.hson"),
            ".{ characters: [.{ name: \"alice\", dir: \"alice\" }] }",
        )
        .unwrap();
        std::fs::write(
            characters.join("character.hson"),
            ".{ slots: [\"body\", \"face\", \"shade\"], parts: .{ body: .{ path: \"body.png\", slot: \"body\", offset: (12.5, -3.0), layer: -1.0, mask: .{ kind: \"write\", ref: 1 } }, face: .{ path: \"face.png\", slot: \"face\", layer: 2.0, mask: .{ kind: \"read\", ref: 1 }, color: [255, 128, 64, 96] }, shade: .{ path: \"shade.png\", slot: \"shade\", layer: 3.0, blend: \"multiply\" } }, expressions: .{ happy: [\"body\", \"face\", \"shade\"] }, default_expression: \"happy\" }",
        )
        .unwrap();

        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let catalog = load_character_catalog(&vfs).unwrap();
        let alice = &catalog.characters["alice"];

        assert_eq!(alice.parts.len(), 3);
        assert_eq!(alice.parts[0].id, "body");
        assert_eq!(alice.parts[0].offset, Vec2::new(12.5, -3.0));
        assert_eq!(alice.parts[1].id, "face");
        assert_eq!(
            alice.parts[0].mask,
            Some(CharacterMaskDefinition {
                kind: CharacterMaskKind::Write,
                reference: 1,
                ..Default::default()
            })
        );
        assert_eq!(
            alice.parts[1].mask,
            Some(CharacterMaskDefinition {
                kind: CharacterMaskKind::Read,
                reference: 1,
                ..Default::default()
            })
        );
        assert_eq!(alice.parts[1].blend, CharacterBlendMode::Normal);
        assert_eq!(alice.parts[1].color, [255, 128, 64, 96]);
        assert_eq!(alice.parts[2].blend, CharacterBlendMode::Multiply);
        assert_eq!(alice.slots["body"], 0);
        assert_eq!(alice.slots["face"], 1);
        assert_eq!(
            alice
                .parts_for_expressions(&["happy".to_string()])
                .unwrap()
                .len(),
            3
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn slot_expressions_preserve_the_other_basis_slots() {
        let definition = CharacterDefinition {
            name: "alice".to_string(),
            kind: CharacterKind::Layered2d,
            slots: BTreeMap::from([("mouth".to_string(), 0), ("face".to_string(), 1)]),
            part_texture_ids: BTreeMap::new(),
            parts: [
                "body",
                "mouth_closed",
                "mouth_open",
                "face_neutral",
                "face_happy",
            ]
            .into_iter()
            .map(|id| CharacterPartDefinition {
                id: id.to_string(),
                slot: (id == "face_happy").then_some(1),
                path: format!("{id}.png"),
                pack_source: false,
                offset: Vec2::ZERO,
                layer: 0.0,
                rect: None,
                mask: None,
                blend: CharacterBlendMode::Normal,
                color: default_part_color(),
            })
            .collect(),
            expressions: BTreeMap::from([
                (
                    "basis".to_string(),
                    CharacterExpressionDefinition {
                        slot: None,
                        parts: vec!["body".to_string()],
                        expressions: vec!["mouth_closed".to_string(), "face_neutral".to_string()],
                    },
                ),
                (
                    "mouth_closed".to_string(),
                    CharacterExpressionDefinition {
                        slot: Some(0),
                        parts: vec!["mouth_closed".to_string()],
                        expressions: Vec::new(),
                    },
                ),
                (
                    "mouth_open".to_string(),
                    CharacterExpressionDefinition {
                        slot: Some(0),
                        parts: vec!["mouth_open".to_string()],
                        expressions: Vec::new(),
                    },
                ),
                (
                    "face_neutral".to_string(),
                    CharacterExpressionDefinition {
                        slot: Some(1),
                        parts: vec!["face_neutral".to_string()],
                        expressions: Vec::new(),
                    },
                ),
                (
                    "face_off".to_string(),
                    CharacterExpressionDefinition {
                        slot: Some(1),
                        parts: Vec::new(),
                        expressions: Vec::new(),
                    },
                ),
            ]),
            basis: vec!["basis".to_string()],
            default_expression: None,
            motions: BTreeMap::new(),
            transitions: Vec::new(),
            default_motion: None,
            default_fade: DEFAULT_CHARACTER_FADE,
            video: None,
            gltf: None,
        };

        let parts = definition
            .parts_for_expressions(&["mouth_open".to_string(), "face_happy".to_string()])
            .unwrap();
        let ids = parts.into_iter().map(|part| part.id).collect::<Vec<_>>();
        assert_eq!(ids, ["body", "mouth_open", "face_happy"]);

        let parts = definition
            .parts_for_expressions(&["face_off".to_string()])
            .expect("an empty slotted expression must clear its slot");
        let ids = parts.into_iter().map(|part| part.id).collect::<Vec<_>>();
        assert_eq!(ids, ["body", "mouth_closed"]);
    }

    #[test]
    fn legacy_character_defaults_to_layered2d_and_resolves_transition_priority() {
        let source = r#".{
            slots: ["body"],
            parts: .{ base: .{ path: "base.png", slot: "body" } },
            basis: ["base"],
            motions: .{
                breathe: .{ clip: "breathe", looped: true },
                wave: .{ clip: "wave", looped: false, frames: ["base"], fps: 8.0 },
                think: "think",
            },
            transitions: [
                .{ from: "breathe", to: "*", clip: "from_breathe_any", entryFade: 80 },
                .{ from: "*", to: "wave", clip: "any_to_wave", exitFadeMs: 120 },
                .{ from: "breathe", to: "wave", clip: "breathe_to_wave_exact", entry_fade: "60ms" },
            ],
            defaultMotion: "breathe",
        }"#;
        let config: CharacterConfigFile =
            parse_hks_data("characters/alice.char.hson", source).expect("parse layered2d motions");
        let vfs = HdpVfs::new_with_config(".", "settings.hson", "startup.hks");
        let alice = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "alice".into(),
            "characters/alice.char.hson".into(),
            config,
        )
        .expect("build layered2d definition");

        assert_eq!(alice.kind, CharacterKind::Layered2d);
        assert_eq!(alice.default_fade, Duration::from_millis(180));
        assert_eq!(alice.default_motion.as_deref(), Some("breathe"));
        assert_eq!(alice.motions.len(), 3);
        assert!(!alice.motions["wave"].looped);
        assert_eq!(alice.motions["wave"].fps, 8.0);

        // Priority 1: exact match beats wildcard declared earlier.
        let exact = alice
            .resolve_transition("breathe", "wave")
            .expect("exact match");
        assert_eq!(exact.clip, "breathe_to_wave_exact");
        assert_eq!(exact.entry_fade, Some(Duration::from_millis(60)));

        // Priority 2: single-ended wildcards (`from -> *` and `* -> to`).
        let from_wild = alice
            .resolve_transition("breathe", "think")
            .expect("from -> * wildcard");
        assert_eq!(from_wild.clip, "from_breathe_any");
        assert_eq!(from_wild.entry_fade, Some(Duration::from_millis(80)));

        let to_wild = alice
            .resolve_transition("think", "wave")
            .expect("* -> to wildcard");
        assert_eq!(to_wild.clip, "any_to_wave");
        assert_eq!(to_wild.exit_fade, Some(Duration::from_millis(120)));

        // Priority 3: unmatched pair falls back to None (FirstFrameReady + fade).
        assert!(alice.resolve_transition("wave", "think").is_none());
    }

    #[test]
    fn video_and_gltf_character_descriptors_parse_and_compose_slotted_poses() {
        let vfs = HdpVfs::new_with_config(".", "settings.hson", "startup.hks");

        let video_source = r#".{
            kind: "video",
            defaultMotion: "idle",
            defaultFade: 200,
            scale: 0.9,
            offset: (10.0, -24.0),
            size: (1080.0, 1440.0),
            motions: .{
                idle: .{ clip: "movies/actor_idle.webm", looped: true },
                salute: .{ clip: "salute.webm", looped: false },
            },
            poses: .{
                calm: .{ motion: "idle" },
                alt_coat: "coat_idle.webm",
            },
            transitions: [
                .{ from: "idle", to: "salute", clip: "idle_to_salute.webm", entryFadeMs: 75 },
            ],
        }"#;
        let video_cfg: CharacterConfigFile =
            parse_hks_data("characters/pilot/character.hson", video_source).expect("video config");
        let video_def = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "pilot".into(),
            "characters/pilot/character.hson".into(),
            video_cfg,
        )
        .expect("valid video character");
        assert_eq!(video_def.kind, CharacterKind::Video);
        assert_eq!(video_def.default_fade, Duration::from_millis(200));
        assert_eq!(video_def.motions["idle"].clip, "movies/actor_idle.webm");
        assert_eq!(
            video_def.motions["salute"].clip,
            "characters/pilot/salute.webm"
        );
        assert_eq!(
            video_def
                .resolve_transition("idle", "salute")
                .expect("video transition")
                .clip,
            "characters/pilot/idle_to_salute.webm"
        );
        assert!(
            video_def
                .parts_for_expressions(&["calm".to_string()])
                .is_ok()
        );
        assert!(
            video_def
                .parts_for_expressions(&["nonexistent".to_string()])
                .is_err()
        );

        let gltf_source = r#".{
            kind: "gltf",
            model: "models/avatar.glb",
            slots: ["eyes", "mouth", "outfit"],
            camera: .{
                distance: 1.85,
                fovDeg: 30.0,
                lookAt: (0.0, 1.35, 0.0),
                offset: (0.0, -10.0),
                resolution: (1024, 1536),
                lightIntensity: 1.25,
            },
            poses: .{
                neutral: .{
                    morphs: .{ "Blink": 0.0, "Smile": 0.0 },
                    showNodes: ["Jacket"],
                    hideNodes: ["Cape"],
                },
                blink: .{ slot: "eyes", morphs: .{ "Blink": 1.0 } },
                wink: .{ slot: "eyes", morphs: .{ "WinkLeft": 1.0 } },
                smile: .{ slot: "mouth", morphs: .{ "Smile": 0.85 } },
                cape_on: .{ slot: "outfit", showNodes: ["Cape"], hideNodes: ["Jacket"] },
            },
            basis: ["neutral"],
            motions: .{
                idle: .{ clip: "Idle_Loop", looped: true, speed: 1.0 },
                nod: .{ clip: "Head_Nod", looped: false, speed: 1.2 },
            },
            transitions: [
                .{ from: "idle", to: "nod", clip: "Idle_To_Nod", entryFade: 0.1 },
            ],
            defaultMotion: "idle",
            defaultFade: "150ms",
        }"#;
        let gltf_cfg: CharacterConfigFile =
            parse_hks_data("characters/avatar.char.hson", gltf_source).expect("gltf config");
        let gltf_def = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "avatar".into(),
            "characters/avatar.char.hson".into(),
            gltf_cfg,
        )
        .expect("valid gltf character");

        assert_eq!(gltf_def.kind, CharacterKind::Gltf);
        assert_eq!(gltf_def.default_fade, Duration::from_millis(150));
        let gltf = gltf_def.gltf.as_ref().expect("gltf payload");
        assert_eq!(gltf.model, "models/avatar.glb");
        assert_eq!(gltf.camera.resolution, [1024, 1536]);
        assert!((gltf.camera.fov_deg - 30.0).abs() < f32::EPSILON);

        // `wink` overrides `blink` in the `eyes` slot while `smile` (mouth) and `cape_on` (outfit) compose!
        let composed = gltf_def
            .resolve_gltf_poses(&[
                "blink".into(),
                "smile".into(),
                "wink".into(),
                "cape_on".into(),
            ])
            .expect("compose gltf slotted poses");
        assert_eq!(composed.morphs.get("WinkLeft"), Some(&1.0));
        assert!(!composed.morphs.contains_key("Blink") || composed.morphs["Blink"] == 0.0);
        assert_eq!(composed.morphs.get("Smile"), Some(&0.85));
        assert_eq!(composed.show_nodes, vec!["Cape".to_string()]);
        assert_eq!(composed.hide_nodes, vec!["Jacket".to_string()]);
        assert_eq!(gltf.shading, crate::toon::GltfShadingConfig::Pbr);
    }

    #[test]
    fn gltf_character_parses_toon_shading_shorthand_and_table() {
        let vfs = HdpVfs::new_with_config(
            std::path::Path::new("."),
            "settings.hson",
            "startup.hks",
        );

        let shorthand_source = r#".{
            kind: "gltf",
            model: "models/shinano.glb",
            shading: "toon",
        }"#;
        let shorthand_cfg: CharacterConfigFile =
            parse_hks_data("characters/shinano.char.hson", shorthand_source)
                .expect("shorthand toon config");
        let shorthand_def = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "shinano".into(),
            "characters/shinano.char.hson".into(),
            shorthand_cfg,
        )
        .expect("valid shorthand toon character");
        assert_eq!(
            shorthand_def.gltf.as_ref().expect("gltf").shading,
            crate::toon::GltfShadingConfig::Toon(crate::toon::ToonConfig::default())
        );

        let table_source = r#".{
            kind: "gltf",
            model: "models/shinano.glb",
            shading: .{
                kind: "toon",
                shadeColor: [0.74, 0.64, 0.72],
                threshold: 0.05,
                softness: 0.03,
                rimStrength: 0.3,
                outlineWidth: 1.5,
                outlineColor: [0.28, 0.20, 0.24],
                faceAnchor: "Head",
                materials: .{
                    Shinano_face: .{ isFace: true, shadingWeight: 0.55, outlineWidth: 0.8 },
                    Shinano_face_alpha: .{ outlineWidth: 0.0 },
                },
            },
        }"#;
        let table_cfg: CharacterConfigFile =
            parse_hks_data("characters/shinano.char.hson", table_source)
                .expect("table toon config");
        let table_def = character_definition_from_config(
            &vfs,
            &TextureCatalog::default(),
            "shinano".into(),
            "characters/shinano.char.hson".into(),
            table_cfg,
        )
        .expect("valid table toon character");
        let crate::toon::GltfShadingConfig::Toon(toon) =
            &table_def.gltf.as_ref().expect("gltf").shading
        else {
            panic!("expected toon shading");
        };
        assert_eq!(toon.shade_color, [0.74, 0.64, 0.72]);
        assert!((toon.threshold - 0.05).abs() < 1e-6);
        assert!((toon.softness - 0.03).abs() < 1e-6);
        assert!((toon.rim_strength - 0.3).abs() < 1e-6);
        assert!((toon.outline_width - 1.5).abs() < 1e-6);
        assert_eq!(toon.outline_color, [0.28, 0.20, 0.24]);
        assert_eq!(toon.face_anchor.as_deref(), Some("Head"));
        let face_ov = toon.materials.get("Shinano_face").expect("face override");
        assert_eq!(face_ov.is_face, Some(true));
        assert_eq!(face_ov.shading_weight, Some(0.55));
        assert_eq!(face_ov.outline_width, Some(0.8));

        let invalid_source = r#".{
            kind: "gltf",
            model: "models/shinano.glb",
            shading: .{ kind: "toon", outlineWidth: -1.0 },
        }"#;
        let invalid_cfg: CharacterConfigFile =
            parse_hks_data("characters/bad.char.hson", invalid_source).expect("parses");
        assert!(
            character_definition_from_config(
                &vfs,
                &TextureCatalog::default(),
                "bad".into(),
                "characters/bad.char.hson".into(),
                invalid_cfg,
            )
            .is_err()
        );
    }
}
