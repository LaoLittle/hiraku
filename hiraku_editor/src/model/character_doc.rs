//! Structured `.char.hson` character & expression document model for the Characters Composer GUI.
//!
//! Parses existing `.char.hson` files via `hiraku_script::hson`, provides structured mutations
//! for slots, parts (texture/path, slot, offset, layer, blend, color, rect, mask), expressions
//! (part composition, nested sub-expressions, slot clears), `basis`, and `default_expression`,
//! and serializes clean engine-valid `.char.hson` files.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hiraku_script::hson::{self, HsonValue};

use crate::model::asset_import::{normalize_asset_slug, resolve_project_asset_dirs};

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
    pub slots: Vec<String>,
    pub parts: BTreeMap<String, CharacterPartDoc>,
    pub expressions: BTreeMap<String, CharacterExpressionDoc>,
    pub basis: Vec<String>,
    pub default_expression: Option<String>,
}

impl CharacterDocument {
    /// Creates a new blank character definition ready for GUI part & expression composition.
    pub fn new_empty(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            slots: vec![
                "body".to_string(),
                "face".to_string(),
                "eyes".to_string(),
                "mouth".to_string(),
            ],
            parts: BTreeMap::new(),
            expressions: BTreeMap::new(),
            basis: Vec::new(),
            default_expression: None,
        }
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
            .and_then(HsonValue::as_str)
            .map(ToString::to_string);

        Ok(Self {
            name,
            slots,
            parts,
            expressions,
            basis,
            default_expression,
        })
    }

    /// Serializes this `CharacterDocument` back into clean, deterministic `.char.hson`.
    pub fn to_hson(&self) -> String {
        let mut out = String::new();
        out.push_str(".{\n");
        out.push_str(&format!("    name: {},\n", quote(&self.name)));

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
            out.push_str(&format!("        {}: .{{ {} }},\n", quote(name), fields.join(", ")));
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

        out.push_str("}\n");
        out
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

    pub fn toggle_basis_expression(&mut self, expr_name: &str) -> bool {
        if !self.expressions.contains_key(expr_name) && !self.parts.contains_key(expr_name) {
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
        if !self.expressions.contains_key(expr_name) && !self.parts.contains_key(expr_name) {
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
}
