use std::collections::BTreeMap;

use bevy::{math::Vec2, prelude::Resource};
use hiraku_script::hson;
use serde::{Deserialize, de::DeserializeOwned};
use thiserror::Error;

use crate::{
    texture::{TextureCatalog, TextureCatalogError, load_texture_catalog},
    vfs::{HdpVfs, VfsError},
};

#[derive(Clone, Debug, Default, Resource)]
pub(crate) struct CharacterCatalog {
    pub(crate) characters: BTreeMap<String, CharacterDefinition>,
}

#[derive(Clone, Debug)]
pub(crate) struct CharacterDefinition {
    pub(crate) name: String,
    /// Named slots are assigned in declaration order so authored state changes
    /// have stable internal identities instead of relying on part names.
    pub(crate) slots: BTreeMap<String, usize>,
    pub(crate) parts: Vec<CharacterPartDefinition>,
    /// Original texture catalog identifier per part id (when authored via `texture: "..."`).
    pub(crate) part_texture_ids: BTreeMap<String, String>,
    pub(crate) expressions: BTreeMap<String, CharacterExpressionDefinition>,
    pub(crate) basis: Vec<String>,
    pub(crate) default_expression: Option<String>,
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
    pub(crate) fn parts_for_expressions(
        &self,
        expressions: &[String],
    ) -> Result<Vec<CharacterPartDefinition>, String> {
        let mut selected = BTreeMap::<SelectionKey, Vec<String>>::new();
        let basis = if self.basis.is_empty() {
            self.default_expression.iter().cloned().collect::<Vec<_>>()
        } else {
            self.basis.clone()
        };
        if basis.is_empty() && expressions.is_empty() {
            return Ok(self.parts.clone());
        }

        for expression in basis.iter().chain(expressions) {
            self.apply_expression(expression, &mut selected, &mut Vec::new())?;
        }

        let selected_ids = selected
            .into_iter()
            .flat_map(|(slot, ids)| ids.into_iter().map(move |id| (slot.clone(), id)))
            .collect::<Vec<_>>();
        Ok(self
            .parts
            .iter()
            .filter_map(|part| {
                let slot = selected_ids
                    .iter()
                    .find_map(|(slot, id)| (id == &part.id).then_some(slot))?;
                let mut part = part.clone();
                if let SelectionKey::Slot(index) = slot {
                    part.slot = Some(*index);
                }
                Some(part)
            })
            .collect())
    }

    fn apply_expression(
        &self,
        name: &str,
        selected: &mut BTreeMap<SelectionKey, Vec<String>>,
        resolving: &mut Vec<String>,
    ) -> Result<(), String> {
        if resolving.iter().any(|expression| expression == name) {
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
                    .unwrap_or_else(|| SelectionKey::Expression(name.to_string()));
                selected.insert(key, vec![name.to_string()]);
                return Ok(());
            }
            return Err(format!(
                "character `{}` has no expression or part named `{name}`",
                self.name
            ));
        };
        resolving.push(name.to_string());
        for nested in &expression.expressions {
            self.apply_expression(nested, selected, resolving)?;
        }
        resolving.pop();

        if let Some(slot) = expression.slot {
            // An explicitly slotted expression with no parts clears that slot.
            // This is required by presets such as `Pale1-Off`.
            selected.insert(SelectionKey::Slot(slot), expression.parts.clone());
        } else {
            // Parts are the source of truth for slot ownership. Grouping is
            // important because one expression may intentionally contain
            // several layers in the same slot (for example an arm and shadow).
            let mut grouped = BTreeMap::<SelectionKey, Vec<String>>::new();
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
                    .unwrap_or_else(|| SelectionKey::Expression(part_id.clone()));
                grouped.entry(key).or_default().push(part_id.clone());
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
        use std::collections::BTreeSet;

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

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SelectionKey {
    Slot(usize),
    Expression(String),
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
    slots: Vec<String>,
    #[serde(default)]
    parts: BTreeMap<String, CharacterPartFile>,
    #[serde(default)]
    expressions: BTreeMap<String, CharacterExpressionFile>,
    #[serde(default)]
    basis: Vec<String>,
    #[serde(default)]
    default_expression: Option<String>,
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
    config: CharacterConfigFile,
) -> Result<CharacterDefinition, CharacterCatalogError> {
    let slots = build_slot_indices(&config, &config_path)?;
    let mut part_texture_ids = BTreeMap::new();
    let mut parts = config
        .parts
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
    let expressions = config
        .expressions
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
    validate_expressions(
        &expressions,
        &config.basis,
        config.default_expression.as_deref(),
        &parts,
        &config_path,
    )?;

    Ok(CharacterDefinition {
        name,
        slots,
        parts,
        part_texture_ids,
        expressions,
        basis: config.basis,
        default_expression: config.default_expression,
    })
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
}
