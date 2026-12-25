//! Fixed-pitch family names, OpenType family alias registration, and font variation helpers.
use bevy::{
    asset::AssetId,
    prelude::*,
    text::{FontCx, FontSource, FontVariationTag, FontVariations},
};
use fontique::{Collection, FallbackKey, FamilyId, FontInfo, FontInfoOverride, Script, SourceId, SourceKind};
use read_fonts::{
    FileRef, FontRef, TableProvider,
    tables::name::{Name, NameRecord},
    types::{F2Dot14, Fixed, NameId, Tag},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use crate::{redraw::Redraw, storage::StorageTask, ui::UiModels};

/// Populate `TextFont.font_variations` with an explicit `wght` axis coordinate
/// matching `font.weight`. Static fonts without an `fvar` table safely ignore
/// variation coordinates in `harfrust`, while variable fonts whose `fvar`
/// default master differs from `OS/2.usWeightClass` (e.g. Thin 100 vs Regular
/// 400) render at the exact requested weight instead of their default master.
pub(crate) fn with_explicit_weight_variation(mut font: TextFont) -> TextFont {
    let weight = font.weight.clamp().0 as f32;
    font.font_variations = FontVariations::builder()
        .set(FontVariationTag::WEIGHT, weight)
        .build();
    font
}

/// Apply an explicit family name to `font` while preserving any bundled
/// `FontSource::Handle` fallback already attached to `font`.
pub(crate) fn with_family_fallback(mut font: TextFont, family: &str) -> TextFont {
    let mut handles: Vec<FontSource> = Vec::new();
    for source in font.font.flatten() {
        if matches!(source, FontSource::Handle(_)) && !handles.contains(source) {
            handles.push(source.clone());
        }
    }
    if handles.is_empty() {
        font.font = FontSource::family(family);
    } else {
        let mut sources = Vec::with_capacity(1 + handles.len());
        sources.push(FontSource::family(family));
        sources.extend(handles);
        font.font = FontSource::List(sources);
    }
    font
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ExtractedFamilyNames {
    primary: Option<String>,
    aliases: Vec<String>,
}

fn english_or_first_name(names: &Name<'_>, id: NameId) -> Option<String> {
    let mut best_rank = -1;
    let mut best_record: Option<&NameRecord> = None;
    for (i, record) in names
        .name_record()
        .iter()
        .enumerate()
        .filter(|(_, record)| record.name_id() == id)
    {
        let rank = match (i, record.language_id()) {
            (_, 0x0409) => {
                best_record = Some(record);
                break;
            }
            (_, 0) => 2,
            (0, _) => 1,
            _ => continue,
        };
        if rank > best_rank {
            best_rank = rank;
            best_record = Some(record);
        }
    }
    let value: String = best_record?
        .string(names.string_data())
        .ok()?
        .chars()
        .collect();
    (!value.is_empty()).then_some(value)
}

fn extract_family_names(font_bytes: &[u8]) -> ExtractedFamilyNames {
    let face = match FileRef::new(font_bytes) {
        Ok(FileRef::Font(face)) => face,
        Ok(FileRef::Collection(col)) if col.len() == 1 => match col.get(0) {
            Ok(face) => face,
            Err(_) => return ExtractedFamilyNames::default(),
        },
        // Skip multi-face `.ttc`/`.otc` collections because `Collection::register_fonts`
        // applies a single `FontInfoOverride.family_name` to every face in the blob.
        _ => return ExtractedFamilyNames::default(),
    };
    let Ok(name_table) = face.name() else {
        return ExtractedFamilyNames::default();
    };
    let primary = english_or_first_name(&name_table, NameId::TYPOGRAPHIC_FAMILY_NAME)
        .or_else(|| english_or_first_name(&name_table, NameId::FAMILY_NAME));

    let mut seen_lower = HashSet::new();
    if let Some(ref primary_name) = primary {
        seen_lower.insert(primary_name.to_lowercase());
    }

    let mut aliases = Vec::new();
    for target_id in [NameId::TYPOGRAPHIC_FAMILY_NAME, NameId::FAMILY_NAME] {
        for record in name_table
            .name_record()
            .iter()
            .filter(|record| record.name_id() == target_id)
        {
            let Ok(name_str) = record.string(name_table.string_data()) else {
                continue;
            };
            let value: String = name_str.chars().collect();
            if value.trim().is_empty()
                || value.starts_with('@')
                || value.starts_with("asset_id:")
            {
                continue;
            }
            if seen_lower.insert(value.to_lowercase()) {
                aliases.push(value);
            }
        }
    }
    ExtractedFamilyNames { primary, aliases }
}

fn face_has_cjk_coverage(font_bytes: &[u8]) -> bool {
    const PROBE_CHARS: [char; 8] = ['一', '的', '中', '文', '人', '日', '字', '漢'];
    let check_face = |face: FontRef<'_>| -> bool {
        let Ok(maxp) = face.maxp() else {
            return false;
        };
        let glyph_count = u32::from(maxp.num_glyphs());
        let Ok(cmap) = face.cmap() else {
            return false;
        };
        let Some((_, _, map)) = cmap.best_subtable() else {
            return false;
        };
        PROBE_CHARS.into_iter().any(|ch| {
            map.map_codepoint(ch)
                .is_some_and(|gid| (1..glyph_count).contains(&gid.to_u32()))
        })
    };
    match FileRef::new(font_bytes) {
        Ok(FileRef::Font(face)) => check_face(face),
        Ok(FileRef::Collection(col)) => (0..col.len()).any(|i| col.get(i).is_ok_and(check_face)),
        Err(_) => false,
    }
}

#[derive(Resource, Default)]
pub(crate) struct FontAliasRegistry {
    /// Lowercase synthetic alias names registered for loaded `Assets<Font>`,
    /// excluding any name that is also a primary family name of a loaded font.
    alias_keys: HashSet<String>,
}

#[derive(Default)]
pub(crate) struct FontAliasState {
    tracked: HashMap<AssetId<Font>, u64>,
    regular_font: Option<AssetId<Font>>,
    system_hani_fallbacks: Option<Vec<FamilyId>>,
}

fn hani_fallback_key() -> FallbackKey {
    FallbackKey::new(Script::from_bytes(*b"Hani"), None)
}

fn primary_or_alias_family_id(
    collection: &mut Collection,
    font: &Font,
    extracted: &ExtractedFamilyNames,
) -> Option<FamilyId> {
    extracted
        .primary
        .as_deref()
        .and_then(|name| collection.family_id(name))
        .or_else(|| {
            extracted
                .aliases
                .first()
                .and_then(|name| collection.family_id(name))
        })
        .or_else(|| {
            (!font.alias.is_empty())
                .then(|| collection.family_id(&font.alias))
                .flatten()
        })
}

/// Registers `nameID 1` (Legacy Family) and localized OpenType family aliases
/// (e.g. `zh-CN` `0x0804`) that `fontique 0.11.1` drops during default font
/// registration, and keeps bundled project fonts at the front of `Hani` (CJK)
/// script fallbacks so Simplified Chinese never degrades to tofu `□`.
pub(crate) fn sync_font_aliases_and_fallbacks(
    fonts: Res<Assets<Font>>,
    mut events: MessageReader<AssetEvent<Font>>,
    mut font_cx: ResMut<FontCx>,
    mut state: Local<FontAliasState>,
    mut registry: Option<ResMut<FontAliasRegistry>>,
    ui_fonts: Option<Res<crate::scene::UiFonts>>,
    mut text_font_query: Query<&mut TextFont>,
) {
    let mut event_removed = false;
    let mut event_modified = HashSet::new();
    for event in events.read() {
        match event {
            AssetEvent::Removed { .. } => event_removed = true,
            AssetEvent::Modified { id } => {
                event_modified.insert(*id);
            }
            AssetEvent::Added { .. } | AssetEvent::LoadedWithDependencies { .. } | AssetEvent::Unused { .. } => {}
        }
    }

    let font_removed = event_removed || state.tracked.keys().any(|id| !fonts.contains(*id));
    let current_regular = ui_fonts
        .as_ref()
        .map(|u| u.regular.id())
        .filter(|id| *id != AssetId::default());
    let regular_changed = current_regular != state.regular_font;

    let ids_to_register: Vec<AssetId<Font>> = if font_removed {
        state.tracked.clear();
        state.system_hani_fallbacks = None;
        fonts.ids().collect()
    } else {
        fonts
            .iter()
            .filter_map(|(id, font)| {
                let blob_id = font.data.id();
                let changed = state.tracked.get(&id).copied() != Some(blob_id)
                    || event_modified.contains(&id);
                changed.then_some(id)
            })
            .collect()
    };

    if ids_to_register.is_empty() && !font_removed && !regular_changed {
        return;
    }

    let mut new_family_ids: HashSet<FamilyId> = HashSet::new();
    for asset_id in &ids_to_register {
        let Some(font) = fonts.get(*asset_id) else {
            continue;
        };
        let blob_id = font.data.id();
        let was_same_blob = state.tracked.get(asset_id).copied() == Some(blob_id);
        state.tracked.insert(*asset_id, blob_id);
        if was_same_blob && !font_removed {
            continue;
        }
        let extracted = extract_family_names(font.data.as_ref());
        for alias in &extracted.aliases {
            let registered = font_cx.collection.register_fonts(
                font.data.clone(),
                Some(FontInfoOverride {
                    family_name: Some(alias.as_str()),
                    ..Default::default()
                }),
            );
            new_family_ids.extend(registered.into_iter().map(|(family_id, _)| family_id));
        }
    }

    // Recompute synthetic alias keys (all extracted aliases minus any primary name
    // of a currently loaded font) and update `Hani` script fallbacks.
    let mut primary_keys = HashSet::new();
    let mut alias_keys = HashSet::new();
    let mut regular_candidates = Vec::new();
    let mut cjk_candidates = Vec::new();
    let mut other_candidates = Vec::new();

    for (asset_id, font) in fonts.iter() {
        let extracted = extract_family_names(font.data.as_ref());
        if let Some(ref primary) = extracted.primary {
            primary_keys.insert(primary.to_lowercase());
        }
        for alias in &extracted.aliases {
            alias_keys.insert(alias.to_lowercase());
        }
        if asset_id == AssetId::default() {
            continue;
        }
        if let Some(family_id) = primary_or_alias_family_id(&mut font_cx.collection, font, &extracted) {
            if Some(asset_id) == current_regular {
                regular_candidates.push(family_id);
            } else if face_has_cjk_coverage(font.data.as_ref()) {
                cjk_candidates.push(family_id);
            } else {
                other_candidates.push(family_id);
            }
        }
    }
    alias_keys.retain(|key| !primary_keys.contains(key));
    if let Some(reg) = registry.as_deref_mut() {
        reg.alias_keys = alias_keys;
    }

    let hani_key = hani_fallback_key();
    let system_fallbacks = state
        .system_hani_fallbacks
        .get_or_insert_with(|| font_cx.collection.fallback_families(hani_key).collect())
        .clone();

    let mut ordered_fallbacks = Vec::new();
    for id in regular_candidates
        .into_iter()
        .chain(cjk_candidates)
        .chain(other_candidates)
    {
        if !ordered_fallbacks.contains(&id) {
            ordered_fallbacks.push(id);
        }
    }

    let fallbacks_updated = if !ordered_fallbacks.is_empty() {
        for id in system_fallbacks {
            if !ordered_fallbacks.contains(&id) {
                ordered_fallbacks.push(id);
            }
        }
        let current: Vec<FamilyId> = font_cx.collection.fallback_families(hani_key).collect();
        if current != ordered_fallbacks {
            font_cx.collection.set_fallbacks(hani_key, std::iter::empty());
            font_cx
                .collection
                .append_fallbacks(hani_key, ordered_fallbacks.into_iter());
            true
        } else {
            false
        }
    } else {
        false
    };
    state.regular_font = current_regular;

    if font_removed || fallbacks_updated || !new_family_ids.is_empty() {
        for mut text_font in text_font_query.iter_mut() {
            if font_removed
                || fallbacks_updated
                || text_font.font.flatten().into_iter().any(|source| match source {
                    FontSource::Family(name) => font_cx
                        .collection
                        .family_id(name.as_str())
                        .is_some_and(|id| new_family_ids.contains(&id)),
                    FontSource::Families(source) => source
                        .split(',')
                        .map(|entry| entry.trim().trim_matches(|c| c == '"' || c == '\''))
                        .any(|name| {
                            font_cx
                                .collection
                                .family_id(name)
                                .is_some_and(|id| new_family_ids.contains(&id))
                        }),
                    FontSource::Handle(_) | FontSource::Generic(_) | FontSource::List(_) => false,
                })
            {
                text_font.set_changed();
            }
        }
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<FontAliasRegistry>().add_systems(
        PostUpdate,
        (
            sync_font_aliases_and_fallbacks
                .after(bevy::text::load_font_assets_into_font_collection)
                .before(bevy::text::detect_text_needs_rerender)
                .run_if(resource_exists::<FontCx>)
                .run_if(resource_exists::<Assets<Font>>),
            publish
                .after(bevy::asset::AssetEventSystems)
                .after(bevy::text::load_font_assets_into_font_collection)
                .after(sync_font_aliases_and_fallbacks)
                .run_if(resource_exists::<FontCx>),
        ),
    );
}

// System source IDs belong to this FontCx, not to the process. Bevy asset
// sources are memory blobs; never retain their data or IDs after a scan.
type Coverage = Arc<[(u32, u32)]>;
type SystemFaces = HashMap<(SourceId, u32), Option<Coverage>>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FixedPitchFamily {
    name: String,
    faces: Box<[Coverage]>,
}

pub(crate) type FamilyCatalog = Arc<[FixedPitchFamily]>;

/// Cloneable handle to the active font collection for read-only glyph metric queries.
#[derive(Clone, Default)]
pub(crate) struct FontCollection(Option<Collection>);

impl std::fmt::Debug for FontCollection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FontCollection")
            .field(&self.0.is_some())
            .finish()
    }
}

impl FontCollection {
    pub(crate) fn new(collection: Collection) -> Self {
        Self(Some(collection))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

fn is_wide_fallback_char(ch: char) -> bool {
    matches!(
        u32::from(ch),
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFF
    )
}

fn fallback_char_width(ch: char, font_size: f64) -> f64 {
    if ch == '\t' {
        font_size * 2.0
    } else if is_wide_fallback_char(ch) {
        font_size
    } else if ch == ' ' {
        font_size * 0.33
    } else {
        font_size * 0.56
    }
}

fn measure_line_in_face(face: FontRef<'_>, line: &str, font_size: f64) -> Option<f64> {
    let upem = f64::from(face.head().ok()?.units_per_em());
    if upem <= 0.0 {
        return None;
    }
    let glyph_count = u32::from(face.maxp().ok()?.num_glyphs());
    let (_, _, map) = face.cmap().ok()?.best_subtable()?;
    let metrics = face.hmtx().ok()?;
    let hvar_and_coords = face.fvar().ok().and_then(|fvar| {
        let axis_count = fvar.axes().ok()?.len();
        if axis_count == 0 {
            return None;
        }
        let hvar = face.hvar().ok()?;
        let avar = face.avar().ok();
        let mut coords = vec![F2Dot14::ZERO; axis_count];
        fvar.user_to_normalized(
            avar.as_ref(),
            [(Tag::new(b"wght"), Fixed::from_f64(400.0))],
            &mut coords,
        );
        coords
            .iter()
            .any(|coord| *coord != F2Dot14::ZERO)
            .then_some((hvar, coords))
    });
    let scale = font_size / upem;
    let mut width = 0.0;
    for ch in line.chars() {
        if ch == '\r' {
            continue;
        }
        if let Some(gid) = map.map_codepoint(ch)
            && (1..glyph_count).contains(&gid.to_u32())
            && let Some(advance) = metrics.advance(gid)
        {
            let delta = hvar_and_coords
                .as_ref()
                .and_then(|(hvar, coords)| hvar.advance_width_delta(gid, coords).ok())
                .map_or(0.0, Fixed::to_f64);
            width += (f64::from(advance) + delta).max(0.0) * scale;
        } else {
            width += fallback_char_width(ch, font_size);
        }
    }
    Some(width)
}

/// Measure the widest line of `text` in logical UI pixels at `font_size` using the
/// loaded OpenType face metrics for `family` (or the default face when omitted).
pub(crate) fn measure_width(
    collection: &FontCollection,
    text: &str,
    font_size: f64,
    family: Option<&str>,
) -> f64 {
    if text.is_empty() || font_size <= 0.0 || !font_size.is_finite() {
        return 0.0;
    }
    let plain = hiraku_text::parse(text)
        .map(|doc| doc.text)
        .unwrap_or_else(|_| text.to_owned());
    let loaded = collection.0.as_ref().and_then(|col| {
        let mut col = col.clone();
        let font = family
            .and_then(|name| col.family_by_name(name))
            .and_then(|fam| fam.default_font().cloned())
            .or_else(|| {
                let first = col
                    .family_names()
                    .find(|name| !name.trim().is_empty() && !name.starts_with('@'))?
                    .to_owned();
                col.family_by_name(&first)?.default_font().cloned()
            })?;
        let data = font.load(None)?;
        Some((data, font.index()))
    });
    let face = loaded
        .as_ref()
        .and_then(|(data, index)| FontRef::from_index(data.as_ref(), *index).ok());
    let mut max_width = 0.0_f64;
    for line in plain.split('\n') {
        let w = face
            .as_ref()
            .and_then(|face| measure_line_in_face(face.clone(), line, font_size))
            .unwrap_or_else(|| {
                line.chars()
                    .filter(|&ch| ch != '\r')
                    .map(|ch| fallback_char_width(ch, font_size))
                    .sum()
            });
        if w > max_width {
            max_width = w;
        }
    }
    max_width
}

pub(crate) fn matching(families: &[FixedPitchFamily], sample: &str) -> Vec<String> {
    families.iter().filter(|family| family.faces.iter().all(|ranges| {
        sample.chars().filter(|&ch| !matches!(ch, '\n' | '\r' | '\t')).all(|ch| {
            let code = u32::from(ch);
            ranges.get(ranges.partition_point(|&(_, end)| end < code))
                .is_some_and(|&(start, _)| start <= code)
        })
    })).map(|family| family.name.clone()).collect()
}

// Ignore zero-width marks. Unflagged CJK faces can have two cell widths
// (full and half), but proportional faces with arbitrary advances do not qualify.
fn cell_widths(advances: impl Iterator<Item = u16>) -> Option<(u16, u16)> {
    let mut widths = advances.filter(|&width| width != 0);
    let first = widths.next()?;
    let Some(second) = widths.find(|&width| width != first) else { return Some((first, first)) };
    let (half, full) = (first.min(second), first.max(second));
    (half.checked_mul(2) == Some(full) && widths.all(|width| width == half || width == full))
        .then_some((half, full))
}

fn inspect_face(face: FontRef<'_>) -> Option<Coverage> {
    // OpenType outlines (quadratic or PostScript), not bitmap-only fonts.
    if !(face.glyf().is_ok() && face.loca(None).is_ok())
        && face.cff().is_err() && face.cff2().is_err() { return None; }
    let glyph_count = u32::from(face.maxp().ok()?.num_glyphs());
    let cmap = face.cmap().ok()?;
    let (_, encoding, map) = cmap.best_subtable()?;
    if encoding.is_symbol() || encoding.is_mac_roman() { return None; }
    let metrics = face.hmtx().ok()?;
    if !face.post().is_ok_and(|post| post.is_fixed_pitch() != 0) {
        let (half, full) = cell_widths(metrics.h_metrics().iter().map(|m| m.advance()))?;
        if half != full {
            let advance = |ch: char| {
                let gid = map.map_codepoint(ch)?;
                if !(1..glyph_count).contains(&gid.to_u32()) { return None; }
                metrics.advance(gid)
            };
            if advance('i') != Some(half) || advance('W') != Some(half)
                || !['\u{3000}', 'Ａ'].into_iter().any(|ch| advance(ch) == Some(full)) {
                return None;
            }
        }
    }
    // Store only contiguous nominal Unicode coverage, never all installed
    // font files. The cmap is the same best subtable selected by Fontique.
    let limits = read_fonts::tables::cmap::CmapIterLimits { max_char: char::MAX as u32, glyph_count };
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut record = |code: u32, gid: u32| {
        if gid == 0 || gid >= glyph_count || char::from_u32(code).is_none() { return Some(()); }
        if let Some((_, end)) = ranges.last_mut() {
            if code <= *end { return None; } // malformed, unsorted subtable
            if code == *end + 1 { *end = code; return Some(()); }
        }
        ranges.push((code, code));
        Some(())
    };
    if let read_fonts::tables::cmap::CmapSubtable::Format0(table) = &map {
        // read-fonts' general subtable iterator does not implement format 0.
        for (code, gid) in table.glyph_id_array().iter().enumerate() {
            record(code as u32, u32::from(*gid))?;
        }
    } else {
        for (code, gid) in map.iter_with_limits(limits) {
            record(code, gid.to_u32())?;
        }
    }
    (!ranges.is_empty()).then(|| ranges.into())
}

fn face_coverage(font: &FontInfo, cache: &mut SystemFaces) -> Option<Coverage> {
    let inspect = || {
        // Do not populate Parley's glyph/layout source cache with every OS font.
        // Fontique maps file sources and shares embedded blobs. The index matters
        // for TTCs, where different faces need not have the same metrics.
        let data = font.load(None)?;
        inspect_face(FontRef::from_index(data.as_ref(), font.index()).ok()?)
    };
    match font.source().kind() {
        SourceKind::Path(_) => cache.entry((font.source().id(), font.index())).or_insert_with(inspect).clone(),
        SourceKind::Memory(_) => inspect(),
    }
}

#[cfg(test)]
fn discover(collection: Collection, cache: &mut SystemFaces) -> FamilyCatalog {
    discover_excluding(collection, cache, &HashSet::new())
}

fn discover_excluding(
    mut collection: Collection,
    cache: &mut SystemFaces,
    ignored_alias_keys: &HashSet<String>,
) -> FamilyCatalog {
    // family_names includes embedded and system families. Resolving by name,
    // not by iterating faces, respects embedded families shadowing OS names.
    let mut names: Vec<_> = collection
        .family_names()
        .filter(|name| {
            !name.trim().is_empty()
                && !name.starts_with('@')
                && !name.starts_with("asset_id:")
                && !ignored_alias_keys.contains(&name.to_lowercase())
        })
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .filter_map(|name| {
            let family = collection.family_by_name(&name)?;
            if family.name() != name || family.fonts().is_empty() {
                return None;
            }
            let mut seen_faces = HashSet::new();
            let mut faces = family
                .fonts()
                .iter()
                .filter(|font| seen_faces.insert((font.source().id(), font.index())))
                .map(|font| face_coverage(font, cache))
                .collect::<Option<Vec<_>>>()?;
            faces.dedup();
            Some(FixedPitchFamily {
                name,
                faces: faces.into_boxed_slice(),
            })
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct FontScan {
    started: bool,
    dirty: bool,
    cache: SystemFaces,
    task: Option<StorageTask<(FamilyCatalog, SystemFaces)>>,
}

fn replace(models: &mut UiModels, names: FamilyCatalog) {
    if models.fixed_pitch_families != names {
        models.fixed_pitch_families = names;
        models.invalidate_service("fonts");
    }
}

pub(crate) fn publish(
    cx: Res<FontCx>,
    aliases: Option<Res<FontAliasRegistry>>,
    mut events: MessageReader<AssetEvent<Font>>,
    mut scan: Local<FontScan>,
    mut models: ResMut<UiModels>,
    mut redraw: Redraw,
) {
    // Bevy rebuilds/extends the collection for removals/additions. FontCx's
    // change tick is not a suitable signal: text layout mutates it every frame.
    for event in events.read() {
        if matches!(
            event,
            AssetEvent::Added { .. } | AssetEvent::Modified { .. } | AssetEvent::Removed { .. }
        ) {
            scan.dirty = true;
        }
    }
    if scan.dirty && !models.fixed_pitch_families.is_empty() {
        // A removed or shadowed family is no longer safe to advertise.
        replace(&mut models, Arc::default());
        redraw.request();
    }
    if let Some(task) = &mut scan.task {
        let Some(result) = task.take() else {
            if !hiraku_storage::has_runtime_waker() { redraw.request(); }
            return;
        };
        scan.task = None;
        if let Ok((names, cache)) = result {
            scan.cache = cache;
            if !scan.dirty {
                replace(&mut models, names);
                redraw.request();
            }
        }
    }
    if !scan.started || scan.dirty {
        scan.started = true;
        scan.dirty = false;
        let collection = cx.collection.clone();
        let ignored_aliases = aliases
            .as_ref()
            .map(|registry| registry.alias_keys.clone())
            .unwrap_or_default();
        models.font_collection = FontCollection::new(collection.clone());
        models.invalidate_service("fonts");
        let mut cache = std::mem::take(&mut scan.cache);
        scan.task = Some(StorageTask::spawn(async move {
            Ok((discover_excluding(collection, &mut cache, &ignored_aliases), cache))
        }));
        if !hiraku_storage::has_runtime_waker() { redraw.request(); }
    } else if models.font_collection.is_empty() {
        models.font_collection = FontCollection::new(cx.collection.clone());
        models.invalidate_service("fonts");
    }
}

#[cfg(test)]
pub(crate) fn embedded_test_family(name: &str) -> FamilyCatalog {
    let mut collection = Collection::new(fontique::CollectionOptions { system_fonts: false, ..Default::default() });
    collection.register_fonts(Font::from_bytes(bevy::text::DEFAULT_FONT_DATA.to_vec()).data,
        Some(fontique::FontInfoOverride { family_name: Some(name), ..Default::default() }));
    discover(collection, &mut Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::text::DEFAULT_FONT_DATA;
    use fontique::{CollectionOptions, FontInfoOverride};

    fn isolated() -> Collection {
        Collection::new(CollectionOptions { system_fonts: false, ..Default::default() })
    }

    fn isolated_font_cx() -> FontCx {
        let mut cx = FontCx::default();
        cx.collection = isolated();
        cx
    }

    #[test]
    fn embedded_names_are_resolvable_sorted_and_do_not_include_handle_aliases() {
        let mut collection = isolated();
        let data = Font::from_bytes(DEFAULT_FONT_DATA.to_vec()).data;
        for name in [None, Some("A Different Name"), Some("@Vertical"), Some("asset_id:private")] {
            let registered = collection.register_fonts(data.clone(), Some(FontInfoOverride {
                family_name: name, ..Default::default()
            }));
            assert_eq!(registered.len(), 1);
        }
        let catalog = discover(collection.clone(), &mut Default::default());
        let names = matching(&catalog, "WI\nA");
        assert_eq!(names, ["A Different Name", "Fira Mono"]);
        assert!(matching(&catalog, "Wあ").is_empty(), "Latin subset is not a Japanese face");
        for name in names.iter() {
            assert!(collection.family_by_name(name).unwrap().default_font().unwrap().load(None).is_some());
        }
    }

    #[test]
    fn pitch_comes_from_the_face_not_its_name_and_no_collection_means_no_guesses() {
        let mut collection = isolated();
        assert!(discover(collection.clone(), &mut Default::default()).is_empty());
        // Use the actual registered font, preserving its name and outlines but
        // clearing its pitch declaration and changing a horizontal advance.
        let mut bytes = DEFAULT_FONT_DATA.to_vec();
        let face = FontRef::new(&bytes).unwrap();
        let post = face.table_directory().table_records().iter()
            .find(|record| record.tag() == read_fonts::types::Tag::new(b"post")).unwrap();
        let hmtx = face.table_directory().table_records().iter()
            .find(|record| record.tag() == read_fonts::types::Tag::new(b"hmtx")).unwrap().offset() as usize;
        let start = post.offset() as usize + 12;
        bytes[start..start + 4].fill(0);
        assert!(inspect_face(FontRef::new(&bytes).unwrap()).is_some(), "real fixed advances suffice");
        bytes[hmtx..hmtx + 2].copy_from_slice(&701u16.to_be_bytes());
        assert_eq!(collection.register_fonts(Font::from_bytes(bytes).data, None).len(), 1);
        assert!(collection.family_by_name("Fira Mono").is_some());
        assert!(discover(collection, &mut Default::default()).is_empty());
    }

    #[test]
    fn unflagged_cell_widths_require_one_grid() {
        assert_eq!(cell_widths([1024, 0, 512, 1024].into_iter()), Some((512, 1024)));
        assert_eq!(cell_widths([500, 1000, 700].into_iter()), None);
        assert_eq!(cell_widths([0, 0].into_iter()), None);
    }

    #[test]
    fn measure_width_uses_loaded_font_metrics_and_strips_rich_markup() {
        let mut collection = isolated();
        let data = Font::from_bytes(DEFAULT_FONT_DATA.to_vec()).data;
        collection.register_fonts(
            data,
            Some(FontInfoOverride {
                family_name: Some("Test Mono"),
                ..Default::default()
            }),
        );
        let handle = FontCollection::new(collection);
        let w4 = measure_width(&handle, "ABCD", 36.0, Some("Test Mono"));
        let w8 = measure_width(&handle, "ABCDABCD", 36.0, Some("Test Mono"));
        assert!(w4 > 50.0 && w4 < 150.0, "expected realistic advance width, got {w4}");
        assert!((w8 - w4 * 2.0).abs() < 0.01, "expected linear scaling: {w4} vs {w8}");
        let rich = measure_width(&handle, "#strong[ABCD]", 36.0, Some("Test Mono"));
        assert!((rich - w4).abs() < 0.01, "rich markup should not inflate width: {rich} vs {w4}");
        assert_eq!(measure_width(&handle, "", 36.0, Some("Test Mono")), 0.0);
        // Fallback path when no collection is loaded still produces positive monotonic widths.
        let fallback_short = measure_width(&FontCollection::default(), "你好世界", 36.0, None);
        let fallback_long = measure_width(&FontCollection::default(), "你好世界测试", 36.0, None);
        assert!(fallback_long > fallback_short && fallback_short > 100.0);
    }

    fn build_format0_name_table(entries: &[(u16, u16, &str)]) -> Vec<u8> {
        let mut sorted: Vec<(u16, u16, Vec<u8>)> = entries
            .iter()
            .map(|&(lang_id, name_id, text)| {
                let mut utf16 = Vec::with_capacity(text.len() * 2);
                for unit in text.encode_utf16() {
                    utf16.extend_from_slice(&unit.to_be_bytes());
                }
                (lang_id, name_id, utf16)
            })
            .collect();
        sorted.sort_by_key(|(lang_id, name_id, _)| (*lang_id, *name_id));

        let count = sorted.len() as u16;
        let storage_offset = 6u16 + count * 12;
        let mut table = Vec::new();
        table.extend_from_slice(&0u16.to_be_bytes()); // format 0
        table.extend_from_slice(&count.to_be_bytes());
        table.extend_from_slice(&storage_offset.to_be_bytes());

        let mut string_data = Vec::new();
        for (lang_id, name_id, bytes) in sorted {
            let offset = string_data.len() as u16;
            let length = bytes.len() as u16;
            string_data.extend_from_slice(&bytes);
            table.extend_from_slice(&3u16.to_be_bytes()); // platformID: Windows
            table.extend_from_slice(&1u16.to_be_bytes()); // encodingID: Unicode BMP
            table.extend_from_slice(&lang_id.to_be_bytes());
            table.extend_from_slice(&name_id.to_be_bytes());
            table.extend_from_slice(&length.to_be_bytes());
            table.extend_from_slice(&offset.to_be_bytes());
        }
        table.extend_from_slice(&string_data);
        table
    }

    fn replace_sfnt_table(ttf: &[u8], tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = ttf.to_vec();
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let new_offset = out.len() as u32;
        let new_length = payload.len() as u32;
        out.extend_from_slice(payload);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let checksum = out[new_offset as usize..]
            .chunks_exact(4)
            .fold(0u32, |acc, chunk| {
                acc.wrapping_add(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            });
        let num_tables = u16::from_be_bytes([out[4], out[5]]) as usize;
        let mut updated = false;
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if &out[rec..rec + 4] == tag {
                out[rec + 4..rec + 8].copy_from_slice(&checksum.to_be_bytes());
                out[rec + 8..rec + 12].copy_from_slice(&new_offset.to_be_bytes());
                out[rec + 12..rec + 16].copy_from_slice(&new_length.to_be_bytes());
                updated = true;
                break;
            }
        }
        assert!(updated, "expected table {:?} in sfnt", std::str::from_utf8(tag));
        out
    }

    fn font_with_localized_and_legacy_names() -> Vec<u8> {
        let name_table = build_format0_name_table(&[
            (0x0409, 1, "Source Han Sans SC Regular"),
            (0x0409, 2, "Regular"),
            (0x0409, 16, "Source Han Sans SC"),
            (0x0804, 1, "思源黑体 CN Regular"),
            (0x0804, 16, "思源黑体 CN"),
            (0x0411, 1, "源ノ角ゴシック CN Regular"),
        ]);
        replace_sfnt_table(DEFAULT_FONT_DATA, b"name", &name_table)
    }

    #[test]
    fn extracts_and_registers_legacy_name_id_1_and_localized_zh_cn_aliases() {
        let font_bytes = font_with_localized_and_legacy_names();
        let extracted = extract_family_names(&font_bytes);
        assert_eq!(extracted.primary.as_deref(), Some("Source Han Sans SC"));
        assert_eq!(
            extracted.aliases,
            vec![
                "思源黑体 CN".to_string(),
                "Source Han Sans SC Regular".to_string(),
                "源ノ角ゴシック CN Regular".to_string(),
                "思源黑体 CN Regular".to_string(),
            ]
        );

        let mut app = App::new();
        app.init_resource::<Assets<Font>>()
            .add_message::<AssetEvent<Font>>()
            .init_resource::<FontAliasRegistry>()
            .insert_resource(isolated_font_cx())
            .add_systems(
                PostUpdate,
                (
                    bevy::text::load_font_assets_into_font_collection,
                    sync_font_aliases_and_fallbacks,
                )
                    .chain(),
            );

        let handle = app
            .world_mut()
            .resource_mut::<Assets<Font>>()
            .add(Font::from_bytes(font_bytes));

        // Prove upstream fontique drops nameID 1 and zh-CN when registering directly.
        {
            let mut probe = isolated();
            let blob = app.world().resource::<Assets<Font>>().get(&handle).unwrap().data.clone();
            probe.register_fonts(blob, None);
            assert!(probe.family_id("Source Han Sans SC").is_some());
            assert!(probe.family_id("Source Han Sans SC Regular").is_none());
            assert!(probe.family_id("思源黑体 CN").is_none());
            assert!(probe.family_id("思源黑体 CN Regular").is_none());
        }

        // Spawn a TextFont referencing a localized zh-CN alias before update so we also
        // verify change detection marks affected TextFonts changed.
        let text_entity = app
            .world_mut()
            .spawn(TextFont::default().with_family("思源黑体 CN"))
            .id();
        let before_tick = app
            .world()
            .entity(text_entity)
            .get_ref::<TextFont>()
            .unwrap()
            .last_changed();

        app.update();

        let after_tick = app
            .world()
            .entity(text_entity)
            .get_ref::<TextFont>()
            .unwrap()
            .last_changed();
        assert_ne!(before_tick, after_tick, "affected TextFont should be marked changed");

        let mut col = app.world().resource::<FontCx>().collection.clone();
        for name in [
            "Source Han Sans SC",
            "Source Han Sans SC Regular",
            "思源黑体 CN",
            "思源黑体 CN Regular",
            "源ノ角ゴシック CN Regular",
        ] {
            assert!(
                col.family_id(name).is_some(),
                "expected alias `{name}` to be registered in FontCx"
            );
        }

        // measure_width resolves both nameID 1 and localized zh-CN names identically.
        let handle_col = FontCollection::new(col.clone());
        let w_primary = measure_width(&handle_col, "ABCD", 32.0, Some("Source Han Sans SC"));
        let w_legacy = measure_width(&handle_col, "ABCD", 32.0, Some("Source Han Sans SC Regular"));
        let w_zh = measure_width(&handle_col, "ABCD", 32.0, Some("思源黑体 CN"));
        assert!((w_primary - w_legacy).abs() < 1e-6);
        assert!((w_primary - w_zh).abs() < 1e-6);

        // discover_excluding keeps fixedPitchFamilies free of duplicate alias entries.
        let ignored = app.world().resource::<FontAliasRegistry>().alias_keys.clone();
        let catalog = discover_excluding(col.clone(), &mut Default::default(), &ignored);
        let names = matching(&catalog, "ABCD");
        assert_eq!(names, vec!["Source Han Sans SC".to_string()]);

        // Removing the font clears its aliases cleanly.
        app.world_mut().resource_mut::<Assets<Font>>().remove(handle.id());
        app.update();
        let mut col_after_remove = app.world().resource::<FontCx>().collection.clone();
        assert!(col_after_remove.family_id("思源黑体 CN").is_none());
        assert!(col_after_remove.family_id("Source Han Sans SC Regular").is_none());
    }

    #[test]
    fn hani_fallback_preserves_bundled_project_font_on_family_lookup_miss() {
        let font_bytes = font_with_localized_and_legacy_names();
        let mut app = App::new();
        app.init_resource::<Assets<Font>>()
            .add_message::<AssetEvent<Font>>()
            .init_resource::<FontAliasRegistry>()
            .insert_resource(isolated_font_cx()) // system_fonts: false (simulates WASM / headless)
            .add_systems(
                PostUpdate,
                (
                    bevy::text::load_font_assets_into_font_collection,
                    sync_font_aliases_and_fallbacks,
                )
                    .chain(),
            );

        let project_handle = app
            .world_mut()
            .resource_mut::<Assets<Font>>()
            .add(Font::from_bytes(font_bytes));
        app.insert_resource(crate::scene::UiFonts {
            regular: project_handle.clone(),
            _fonts: vec![project_handle],
        });

        app.update();

        let mut font_cx = app.world_mut().resource_mut::<FontCx>();
        let expected_id = font_cx
            .collection
            .family_id("Source Han Sans SC")
            .expect("project primary family");
        let hani_fallbacks: Vec<FamilyId> = font_cx
            .collection
            .fallback_families(hani_fallback_key())
            .collect();
        assert_eq!(
            hani_fallbacks.first().copied(),
            Some(expected_id),
            "project font must be registered as primary Hani fallback"
        );

        // Even when querying a nonexistent family name with system_fonts disabled,
        // fontique resolves the bundled project font via Hani fallback.
        let mut matched_families = Vec::new();
        {
            let parley_cx = &mut font_cx.context;
            let mut query = parley_cx.collection.query(&mut parley_cx.source_cache);
            query.set_families([fontique::QueryFamily::Named("NonExistentTypoFamily")]);
            query.set_fallbacks(hani_fallback_key());
            query.matches_with(|font| {
                matched_families.push(font.family.0);
                fontique::QueryStatus::Stop
            });
        }
        assert_eq!(matched_families, vec![expected_id]);
    }

    #[test]
    fn explicit_weight_variation_and_family_fallback_helpers_preserve_weight_and_handle() {
        let handle: Handle<Font> = Handle::default();
        let normal = with_explicit_weight_variation(TextFont::from_font_size(28.0).with_font(handle.clone()));
        assert_eq!(
            normal.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 400.0)
                .build()
        );

        let bold = with_explicit_weight_variation(normal.clone().with_font_weight(FontWeight::BOLD));
        assert_eq!(
            bold.font_variations,
            FontVariations::builder()
                .set(FontVariationTag::WEIGHT, 700.0)
                .build()
        );

        let with_fam = with_family_fallback(normal, "思源黑体");
        assert_eq!(
            with_fam.font,
            FontSource::List(vec![
                FontSource::Family("思源黑体".into()),
                FontSource::Handle(handle),
            ])
        );
    }
}
