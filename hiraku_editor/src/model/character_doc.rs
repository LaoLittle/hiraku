//! Structured `.char.hson` character & expression document model for the Characters Composer GUI.
//!
//! Parses existing `.char.hson` files via `hiraku_script::hson`, provides structured mutations
//! for slots, parts (texture, slot, offset, layer, blend), expressions (part composition & slot
//! clears), and `basis`, and serializes clean engine-valid `.char.hson` files.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use hiraku_script::hson::{self, HsonValue};

use crate::model::asset_import::normalize_asset_slug;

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
    pub mask: Option<HsonValue>,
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
                let blend = match pm.get("blend").and_then(HsonValue::as_str) {
                    Some(s) if s.eq_ignore_ascii_case("multiply") => PartBlendMode::Multiply,
                    _ => PartBlendMode::Normal,
                };
                let color = parse_rgba_u8(pm.get("color")).unwrap_or([255, 255, 255, 255]);
                let rect = parse_vec4(pm.get("rect"));
                let mask = pm.get("mask").cloned();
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
            if let Some(ref tex) = part.texture {
                fields.push(format!("texture: {}", quote(tex)));
            } else if let Some(ref path) = part.path {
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
            if let Some(ref mask) = part.mask {
                fields.push(format!("mask: {}", format_hson_value(mask)));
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
        for expr in self.expressions.values_mut() {
            expr.parts.retain(|p| p != id);
        }
        true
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
        if !self.expressions.contains_key(expr_name) {
            return false;
        }
        if let Some(pos) = self.basis.iter().position(|b| b == expr_name) {
            self.basis.remove(pos);
        } else {
            self.basis.push(expr_name.to_string());
        }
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

    /// Finds the existing `.char.hson` file on disk for `character_id`, if any.
    pub fn find_character_file(project_root: &Path, character_id: &str) -> Option<String> {
        let chars_dir = project_root.join("characters");
        let Ok(entries) = fs::read_dir(&chars_dir) else {
            return None;
        };
        let mut fallback: Option<String> = None;
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name_str = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name_str.ends_with(".char.hson") {
                continue;
            }
            let rel = format!("characters/{name_str}");
            if let Ok(text) = fs::read_to_string(&p)
                && let Ok(doc) = Self::parse(&text)
                && doc.name == character_id
            {
                return Some(rel);
            }
            let stem = name_str.strip_suffix(".char.hson").unwrap_or(name_str);
            if stem.eq_ignore_ascii_case(character_id) {
                fallback = Some(rel);
            }
        }
        fallback
    }

    /// Writes this `.char.hson` into `<project_root>/characters/<slug>.char.hson` (or overwrites
    /// `existing_rel` when editing an existing character). Returns the project-relative path.
    pub fn save_to_project(
        &self,
        project_root: &Path,
        existing_rel: Option<&str>,
    ) -> Result<String, String> {
        let rel = existing_rel
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("characters/{}.char.hson", normalize_asset_slug(&self.name)));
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

fn format_hson_value(v: &HsonValue) -> String {
    match v {
        HsonValue::Null => "null".to_string(),
        HsonValue::Bool(b) => b.to_string(),
        HsonValue::Integer(i) => i.to_string(),
        HsonValue::Unsigned(u) => u.to_string(),
        HsonValue::Float(f) => fmt_num(*f as f32),
        HsonValue::String(s) => quote(s),
        HsonValue::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(format_hson_value)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        HsonValue::Map(m) => {
            let fields = m
                .iter()
                .map(|(k, val)| format!("{}: {}", quote(k), format_hson_value(val)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(".{{ {fields} }}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        // Create two tiny valid PNG textures and descriptors.
        let mut img = image::RgbaImage::new(4, 4);
        for p in img.pixels_mut() {
            *p = image::Rgba([255, 200, 180, 255]);
        }
        img.save(tmp.join("textures/body.png")).unwrap();
        img.save(tmp.join("textures/smile.png")).unwrap();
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
}
