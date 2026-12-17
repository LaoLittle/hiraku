//! Fixed-pitch family names from the collection Bevy actually uses for layout.
use bevy::{prelude::*, text::FontCx};
use fontique::{Collection, FontInfo, SourceId, SourceKind};
use read_fonts::{FontRef, TableProvider};
use std::{collections::HashMap, sync::Arc};

use crate::{redraw::Redraw, storage::StorageTask, ui::UiModels};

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
            width += f64::from(advance) * scale;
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

fn discover(mut collection: Collection, cache: &mut SystemFaces) -> FamilyCatalog {
    // family_names includes embedded and system families. Resolving by name,
    // not by iterating faces, respects embedded families shadowing OS names.
    let mut names: Vec<_> = collection.family_names()
        .filter(|name| !name.trim().is_empty() && !name.starts_with('@') && !name.starts_with("asset_id:"))
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names.dedup();
    names.into_iter().filter_map(|name| {
        let family = collection.family_by_name(&name)?;
        if family.name() != name || family.fonts().is_empty() { return None; }
        let mut faces = family.fonts().iter().map(|font| face_coverage(font, cache))
            .collect::<Option<Vec<_>>>()?;
        faces.dedup();
        Some(FixedPitchFamily { name, faces: faces.into_boxed_slice() })
    }).collect()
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
    mut events: MessageReader<AssetEvent<Font>>,
    mut scan: Local<FontScan>,
    mut models: ResMut<UiModels>,
    mut redraw: Redraw,
) {
    // Bevy rebuilds/extends the collection for removals/additions. FontCx's
    // change tick is not a suitable signal: text layout mutates it every frame.
    for event in events.read() {
        if matches!(event, AssetEvent::Added { .. } | AssetEvent::Removed { .. }) {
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
        models.font_collection = FontCollection::new(collection.clone());
        models.invalidate_service("fonts");
        let mut cache = std::mem::take(&mut scan.cache);
        scan.task = Some(StorageTask::spawn(async move {
            Ok((discover(collection, &mut cache), cache))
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
}
