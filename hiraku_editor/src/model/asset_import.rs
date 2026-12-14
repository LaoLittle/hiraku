//! Game-agnostic asset import pipeline for Hiraku Editor projects.
//!
//! Supports importing:
//! - Textures: raw image files (`.png`, `.jpg`, `.jpeg`, `.webp`, `.bmp`, `.tga`) with
//!   auto-generated `.texture.hson` descriptors, OR existing `.texture.hson` descriptors
//!   alongside their referenced image(s) (including atlas `regions` and composite `layers`).
//! - Characters: `.char.hson` bundles with automatic resolution and copying of all referenced
//!   part `.texture.hson` descriptors (both atlas-region and loose-part layouts) + image files
//!   from the source project's textures directory while preserving relative directory structure.
//! - Audio: `.music.hson` / `.sfx.hson` / `.voice.hson` / `.voices.hson` descriptors + their
//!   referenced `audio` / `prelude` / collection files, OR raw audio files (`.ogg`, `.wav`,
//!   `.flac`, `.mp3`, `.opus`) with auto-generated descriptors.
//! - Fonts: `.font.hson` descriptors + referenced font files, OR raw `.ttf` / `.otf` / `.ttc`
//!   files with auto-generated `.font.hson` descriptors so `hiraku_engine` loads them immediately.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use hiraku_script::hson::{self, HsonMap, HsonValue};

use super::project::EditorProject;

const DEFAULT_TEXTURES_DIR: &str = "textures";
const DEFAULT_CHARACTERS_DIR: &str = "characters";
const DEFAULT_BGM_DIR: &str = "bgm";
const DEFAULT_SOUNDEFFECTS_DIR: &str = "soundeffects";
const DEFAULT_VOICE_DIR: &str = "voice";
const DEFAULT_FONTS_DIR: &str = "fonts";

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tga"];
const AUDIO_EXTENSIONS: &[&str] = &["ogg", "wav", "flac", "mp3", "opus"];
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc"];

/// Resolved asset subdirectories configured in a project's `settings.hson`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectAssetDirs {
    pub textures: String,
    pub characters: String,
    pub bgm: String,
    pub sfx: String,
    pub voice: String,
    pub fonts: String,
}

impl Default for ProjectAssetDirs {
    fn default() -> Self {
        Self {
            textures: DEFAULT_TEXTURES_DIR.to_string(),
            characters: DEFAULT_CHARACTERS_DIR.to_string(),
            bgm: DEFAULT_BGM_DIR.to_string(),
            sfx: DEFAULT_SOUNDEFFECTS_DIR.to_string(),
            voice: DEFAULT_VOICE_DIR.to_string(),
            fonts: DEFAULT_FONTS_DIR.to_string(),
        }
    }
}

/// Logical texture destination category used when importing raw image files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextureCategory {
    #[default]
    Background,
    Transition,
    Character,
    Still,
    Ui,
    Custom,
}

impl TextureCategory {
    pub fn default_subdir(self) -> &'static str {
        match self {
            Self::Background => "backgrounds",
            Self::Transition => "transitions",
            Self::Character => "characters",
            Self::Still => "stills",
            Self::Ui => "ui",
            Self::Custom => "",
        }
    }

    pub fn default_id_prefix(self) -> &'static str {
        match self {
            Self::Background => "bg",
            Self::Transition => "transition",
            Self::Character => "char",
            Self::Still => "still",
            Self::Ui => "ui",
            Self::Custom => "",
        }
    }
}

/// Logical audio channel category for audio imports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioCategory {
    Music,
    Sfx,
    Voice,
}

impl AudioCategory {
    pub fn descriptor_suffix(self) -> &'static str {
        match self {
            Self::Music => ".music.hson",
            Self::Sfx => ".sfx.hson",
            Self::Voice => ".voice.hson",
        }
    }

    pub fn default_id_prefix(self) -> &'static str {
        match self {
            Self::Music => "bgm",
            Self::Sfx => "sfx",
            Self::Voice => "voice",
        }
    }

    pub fn target_dir(self, dirs: &ProjectAssetDirs) -> &str {
        match self {
            Self::Music => &dirs.bgm,
            Self::Sfx => &dirs.sfx,
            Self::Voice => &dirs.voice,
        }
    }
}

/// High-level asset category reported by [`ImportReport`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetImportKind {
    Texture,
    Character,
    Music,
    Sfx,
    Voice,
    Font,
    Movie,
    Psd,
}

impl AssetImportKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Texture => "texture",
            Self::Character => "character",
            Self::Music => "music",
            Self::Sfx => "sfx",
            Self::Voice => "voice",
            Self::Font => "font",
            Self::Movie => "movie",
            Self::Psd => "psd",
        }
    }
}

/// Options controlling raw/descriptor texture import destination and ID naming.
#[derive(Clone, Debug, Default)]
pub struct TextureImportOptions {
    /// Category used for raw images (and fallback subdir for standalone descriptors).
    pub category: TextureCategory,
    /// Optional explicit subdirectory under `texturesDir` (overrides preserved/category subdir).
    pub target_subdir: Option<String>,
    /// Optional explicit texture ID when importing a raw image file.
    pub custom_id: Option<String>,
}

/// Options controlling audio import destination and ID naming.
#[derive(Clone, Debug, Default)]
pub struct AudioImportOptions {
    /// Explicit channel category (required for raw audio files; auto-detected for descriptors).
    pub category: Option<AudioCategory>,
    /// Optional explicit subdirectory under the channel's directory.
    pub target_subdir: Option<String>,
    /// Optional explicit audio ID when importing a raw audio file.
    pub custom_id: Option<String>,
}

/// Summary returned after an asset import operation succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportReport {
    pub kind: AssetImportKind,
    /// Engine-resolved asset IDs (e.g. `bg/forest`, `hero`, `bgm/theme`, font filename).
    pub asset_ids: Vec<String>,
    /// Files written inside the target project's `project/` directory (forward-slash relative paths).
    pub written_files: Vec<String>,
    /// Non-fatal warnings encountered during import.
    pub warnings: Vec<String>,
}

impl ImportReport {
    pub fn summary_line(&self) -> String {
        let ids_preview = if self.asset_ids.is_empty() {
            "(unnamed)".to_string()
        } else if self.asset_ids.len() <= 3 {
            self.asset_ids.join(", ")
        } else {
            format!(
                "{}, {} (+{} more)",
                self.asset_ids[0],
                self.asset_ids[1],
                self.asset_ids.len() - 2
            )
        };
        format!(
            "Imported {} [{}] ({} file(s))",
            self.kind.label(),
            ids_preview,
            self.written_files.len()
        )
    }
}

/// Reads asset directory settings from `<assets_root>/settings.hson`, matching `hiraku_engine::vfs` defaults.
pub fn resolve_project_asset_dirs(assets_root: &Path) -> ProjectAssetDirs {
    let mut dirs = ProjectAssetDirs::default();
    let settings_path = assets_root.join("settings.hson");
    let Ok(raw) = fs::read_to_string(&settings_path) else {
        return dirs;
    };
    let Ok(map) = hson::from_str::<HsonMap>(&raw) else {
        return dirs;
    };
    if let Some(s) = map_str(&map, "texturesDir") {
        dirs.textures = normalize_dir_setting(&s, DEFAULT_TEXTURES_DIR);
    }
    if let Some(s) = map_str(&map, "charactersDir") {
        dirs.characters = normalize_dir_setting(&s, DEFAULT_CHARACTERS_DIR);
    }
    if let Some(s) = map_str(&map, "bgmDir") {
        dirs.bgm = normalize_dir_setting(&s, DEFAULT_BGM_DIR);
    }
    if let Some(s) = map_str(&map, "soundeffectsDir") {
        dirs.sfx = normalize_dir_setting(&s, DEFAULT_SOUNDEFFECTS_DIR);
    }
    if let Some(s) = map_str(&map, "voiceDir") {
        dirs.voice = normalize_dir_setting(&s, DEFAULT_VOICE_DIR);
    }
    if let Some(HsonValue::Map(fonts_map)) = map.get("fonts")
        && let Some(s) = map_str(fonts_map, "path")
    {
        dirs.fonts = normalize_dir_setting(&s, DEFAULT_FONTS_DIR);
    }
    dirs
}

/// Normalizes a raw file stem into a clean, lowercase asset ID segment (e.g. `"Forest Dawn (01)"` -> `"forest_dawn_01"`).
pub fn normalize_asset_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_sep = false;
        } else if ch == '-' {
            if !out.is_empty() && !prev_sep {
                out.push('-');
                prev_sep = true;
            }
        } else if !out.is_empty() && !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '-');
    if trimmed.is_empty() {
        "asset".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Builds a normalized engine texture ID from category, optional subdirectory, and file stem.
pub fn build_texture_id(
    category: TextureCategory,
    subdir: Option<&str>,
    file_stem: &str,
) -> String {
    let slug = normalize_asset_slug(file_stem);
    let prefix = match subdir.map(clean_rel_subdir).filter(|s| !s.is_empty()) {
        Some(sub) => {
            if sub == category.default_subdir() && !category.default_id_prefix().is_empty() {
                category.default_id_prefix().to_string()
            } else {
                sub
            }
        }
        None => category.default_id_prefix().to_string(),
    };
    if prefix.is_empty() {
        slug
    } else {
        format!("{prefix}/{slug}")
    }
}

/// Builds a normalized engine audio ID from category, optional subdirectory, and file stem.
pub fn build_audio_id(category: AudioCategory, subdir: Option<&str>, file_stem: &str) -> String {
    let slug = normalize_asset_slug(file_stem);
    let prefix = category.default_id_prefix();
    match subdir.map(clean_rel_subdir).filter(|s| !s.is_empty()) {
        Some(sub) => format!("{prefix}/{sub}/{slug}"),
        None => format!("{prefix}/{slug}"),
    }
}

/// Auto-detects asset type from file extension and imports it into `target_assets_root`.
pub fn import_asset_auto(
    target_assets_root: &Path,
    source_path: &Path,
) -> Result<ImportReport, String> {
    let file_name = source_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("Invalid source path: {}", source_path.display()))?;
    let lower = file_name.to_ascii_lowercase();

    if lower.ends_with(".char.hson") {
        return import_character_bundle(target_assets_root, source_path);
    }
    if lower.ends_with(".texture.hson") || has_extension_in(source_path, IMAGE_EXTENSIONS) {
        return import_texture(
            target_assets_root,
            source_path,
            &TextureImportOptions::default(),
        );
    }
    if lower.ends_with(".music.hson") {
        return import_audio(
            target_assets_root,
            source_path,
            &AudioImportOptions {
                category: Some(AudioCategory::Music),
                ..Default::default()
            },
        );
    }
    if lower.ends_with(".sfx.hson") {
        return import_audio(
            target_assets_root,
            source_path,
            &AudioImportOptions {
                category: Some(AudioCategory::Sfx),
                ..Default::default()
            },
        );
    }
    if lower.ends_with(".voice.hson") || lower.ends_with(".voices.hson") {
        return import_audio(
            target_assets_root,
            source_path,
            &AudioImportOptions {
                category: Some(AudioCategory::Voice),
                ..Default::default()
            },
        );
    }
    if lower.ends_with(".font.hson") || has_extension_in(source_path, FONT_EXTENSIONS) {
        return import_font(target_assets_root, source_path);
    }
    if has_extension_in(source_path, AUDIO_EXTENSIONS) {
        let inferred = infer_audio_category_from_path(source_path).unwrap_or(AudioCategory::Sfx);
        return import_audio(
            target_assets_root,
            source_path,
            &AudioImportOptions {
                category: Some(inferred),
                ..Default::default()
            },
        );
    }

    Err(format!(
        "Unsupported asset format `{file_name}` (expected .texture.hson, .char.hson, .music.hson, .sfx.hson, .voice.hson, .font.hson, image, audio, or font file)"
    ))
}

/// Imports either a raw image file (generating a `.texture.hson` descriptor) OR an existing
/// `.texture.hson` descriptor together with its referenced image(s).
pub fn import_texture(
    target_assets_root: &Path,
    source_path: &Path,
    options: &TextureImportOptions,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let file_name = file_name_str(source_path)?;
    let lower = file_name.to_ascii_lowercase();

    if lower.ends_with(".texture.hson") {
        import_texture_descriptor(target_assets_root, &target_dirs, source_path, options)
    } else if has_extension_in(source_path, IMAGE_EXTENSIONS) {
        import_raw_texture_image(target_assets_root, &target_dirs, source_path, options)
    } else {
        Err(format!(
            "Unsupported texture file `{file_name}` (expected .texture.hson or png/jpg/webp/bmp/tga)"
        ))
    }
}

/// Imports a `.char.hson` character descriptor and automatically resolves & copies all part
/// textures (both atlas-region `.texture.hson` descriptors and loose-part `.texture.hson`
/// descriptors, plus any direct `path` images) from the source project's textures directory
/// into the target project preserving relative structure.
pub fn import_character_bundle(
    target_assets_root: &Path,
    source_char_hson: &Path,
) -> Result<ImportReport, String> {
    ensure_source_file(source_char_hson)?;
    let file_name = file_name_str(source_char_hson)?;
    if !file_name.to_ascii_lowercase().ends_with(".char.hson") {
        return Err(format!(
            "Expected a `.char.hson` character descriptor, got `{file_name}`"
        ));
    }

    let raw = fs::read_to_string(source_char_hson)
        .map_err(|e| format!("Failed reading {}: {e}", source_char_hson.display()))?;
    let map = hson::from_str::<HsonMap>(&raw)
        .map_err(|e| format!("Invalid HSON in {}: {e}", source_char_hson.display()))?;

    let char_id = map_str(&map, "name")
        .ok_or_else(|| format!("Character descriptor `{file_name}` is missing `name`"))?;

    let mut required_texture_ids = BTreeSet::<String>::new();
    let mut direct_image_paths = BTreeSet::<String>::new();

    if let Some(HsonValue::Map(parts_map)) = map.get("parts") {
        for (_part_id, part_val) in parts_map {
            if let HsonValue::Map(pm) = part_val {
                if let Some(tex_id) = map_str(pm, "texture") {
                    required_texture_ids.insert(tex_id);
                } else if let Some(rel_path) = map_str(pm, "path") {
                    direct_image_paths.insert(rel_path);
                }
            }
        }
    }

    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let mut written_files = BTreeSet::<String>::new();
    let mut warnings = Vec::<String>::new();

    // Locate source project textures root & index all texture IDs defined there.
    let source_ctx = detect_source_project_root(source_char_hson);
    let source_textures_root = source_ctx
        .as_ref()
        .map(|(root, dirs)| join_asset_dir(root, &dirs.textures))
        .filter(|p| p.is_dir())
        .or_else(|| find_ancestor_dir_named(source_char_hson, "textures"));

    if !required_texture_ids.is_empty() {
        let existing_target_catalog = hiraku_engine::authoring::project_asset_catalog(target_assets_root);
        let existing_target_ids: BTreeSet<&str> = existing_target_catalog
            .textures
            .iter()
            .map(|e| e.id.as_str())
            .collect();

        let source_index = match &source_textures_root {
            Some(tex_root) => build_texture_descriptor_index(tex_root),
            None => BTreeMap::new(),
        };

        let mut descriptors_to_copy = BTreeSet::<PathBuf>::new();
        let mut missing_ids = Vec::<String>::new();

        for tex_id in &required_texture_ids {
            if let Some(desc_path) = source_index.get(tex_id) {
                descriptors_to_copy.insert(desc_path.clone());
            } else if existing_target_ids.contains(tex_id.as_str()) {
                // Already defined inside target project.
            } else {
                missing_ids.push(tex_id.clone());
            }
        }

        if !missing_ids.is_empty() {
            let preview = if missing_ids.len() <= 5 {
                missing_ids.join(", ")
            } else {
                format!(
                    "{} (+{} more)",
                    missing_ids[..5].join(", "),
                    missing_ids.len() - 5
                )
            };
            let searched = source_textures_root
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<no source textures/ directory found>".to_string());
            return Err(format!(
                "Cannot import character `{char_id}`: missing {} part texture(s) [{preview}] (searched {searched})",
                missing_ids.len()
            ));
        }

        for desc_path in descriptors_to_copy {
            let rel_subdir = source_textures_root
                .as_ref()
                .and_then(|root| desc_path.parent()?.strip_prefix(root).ok())
                .map(path_to_forward_slashes)
                .unwrap_or_default();
            let opts = TextureImportOptions {
                category: TextureCategory::Character,
                target_subdir: Some(rel_subdir),
                custom_id: None,
            };
            let tex_report =
                import_texture_descriptor(target_assets_root, &target_dirs, &desc_path, &opts)?;
            for f in tex_report.written_files {
                written_files.insert(f);
            }
            warnings.extend(tex_report.warnings);
        }
    }

    // Copy character descriptor itself, preserving relative subdirectory inside source `charactersDir` when present.
    let char_dest_dir = {
        let base = join_asset_dir(target_assets_root, &target_dirs.characters);
        let rel_sub = source_ctx
            .as_ref()
            .and_then(|(root, dirs)| {
                let src_chars = join_asset_dir(root, &dirs.characters);
                source_char_hson.parent()?.strip_prefix(&src_chars).ok()
            })
            .map(path_to_forward_slashes)
            .filter(|s| !s.is_empty());
        match rel_sub {
            Some(sub) => base.join(sub),
            None => base,
        }
    };

    // Copy any direct `path:` images referenced relative to `.char.hson`.
    if !direct_image_paths.is_empty() {
        let src_dir = source_char_hson
            .parent()
            .ok_or_else(|| "Source character has no parent directory".to_string())?;
        for rel_img in &direct_image_paths {
            let src_img = normalize_lexical(&src_dir.join(rel_img));
            if !src_img.is_file() {
                return Err(format!(
                    "Character `{char_id}` references missing direct part image `{rel_img}` (resolved `{}`)",
                    src_img.display()
                ));
            }
            let dest_img = normalize_lexical(&char_dest_dir.join(rel_img));
            ensure_within_root(target_assets_root, &dest_img)?;
            copy_file_checked(&src_img, &dest_img)?;
            written_files.insert(rel_to_root(target_assets_root, &dest_img)?);
        }
    }

    let dest_char_path = char_dest_dir.join(file_name);
    copy_file_checked(source_char_hson, &dest_char_path)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_char_path)?);

    // Verify with hiraku_engine that the character loads with zero broken texture references!
    let catalog = hiraku_engine::authoring::project_asset_catalog(target_assets_root);
    if !catalog.characters.iter().any(|c| c.id == char_id) {
        let detail = catalog
            .warnings
            .iter()
            .filter(|w| w.starts_with("characters:") || w.starts_with("textures:"))
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!(
            "Imported `{char_id}` but engine catalog failed to resolve it ({detail})"
        ));
    }

    Ok(ImportReport {
        kind: AssetImportKind::Character,
        asset_ids: vec![char_id],
        written_files: written_files.into_iter().collect(),
        warnings,
    })
}

/// Imports either an audio descriptor (`.music.hson`, `.sfx.hson`, `.voice.hson`, `.voices.hson`)
/// together with its referenced audio / prelude files, OR a raw audio file with an auto-generated descriptor.
pub fn import_audio(
    target_assets_root: &Path,
    source_path: &Path,
    options: &AudioImportOptions,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let file_name = file_name_str(source_path)?;
    let lower = file_name.to_ascii_lowercase();

    if lower.ends_with(".music.hson") {
        return import_audio_descriptor(
            target_assets_root,
            &target_dirs,
            source_path,
            AudioCategory::Music,
            options.target_subdir.as_deref(),
        );
    }
    if lower.ends_with(".sfx.hson") {
        return import_audio_descriptor(
            target_assets_root,
            &target_dirs,
            source_path,
            AudioCategory::Sfx,
            options.target_subdir.as_deref(),
        );
    }
    if lower.ends_with(".voice.hson") || lower.ends_with(".voices.hson") {
        return import_audio_descriptor(
            target_assets_root,
            &target_dirs,
            source_path,
            AudioCategory::Voice,
            options.target_subdir.as_deref(),
        );
    }

    if has_extension_in(source_path, AUDIO_EXTENSIONS) {
        let category = options
            .category
            .or_else(|| infer_audio_category_from_path(source_path))
            .ok_or_else(|| {
                format!(
                    "Audio category (Music, Sfx, or Voice) is required when importing raw audio `{file_name}`"
                )
            })?;
        return import_raw_audio_file(
            target_assets_root,
            &target_dirs,
            source_path,
            category,
            options,
        );
    }

    Err(format!(
        "Unsupported audio file `{file_name}` (expected .music.hson, .sfx.hson, .voice.hson, .voices.hson, or ogg/wav/flac/mp3/opus)"
    ))
}

/// Imports either a `.font.hson` descriptor + its referenced font binary, OR a raw `.ttf`/`.otf`/`.ttc`
/// font file with an auto-generated `.font.hson` descriptor inside the project's `fonts` directory.
pub fn import_font(target_assets_root: &Path, source_path: &Path) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let target_fonts_root = join_asset_dir(target_assets_root, &target_dirs.fonts);
    let file_name = file_name_str(source_path)?;
    let lower = file_name.to_ascii_lowercase();

    let mut written_files = BTreeSet::<String>::new();

    if lower.ends_with(".font.hson") {
        let raw = fs::read_to_string(source_path)
            .map_err(|e| format!("Failed reading {}: {e}", source_path.display()))?;
        let map = hson::from_str::<HsonMap>(&raw)
            .map_err(|e| format!("Invalid HSON in {}: {e}", source_path.display()))?;
        let font_rel = map_str(&map, "font")
            .ok_or_else(|| format!("Font descriptor `{file_name}` is missing `font`"))?;

        let src_dir = source_path
            .parent()
            .ok_or_else(|| "Font descriptor has no parent directory".to_string())?;
        let src_font = normalize_lexical(&src_dir.join(&font_rel));
        if !src_font.is_file() {
            return Err(format!(
                "Font descriptor `{file_name}` references missing font file `{font_rel}` (resolved `{}`)",
                src_font.display()
            ));
        }

        let rel_sub = detect_source_subdir(source_path, &["fonts"])
            .unwrap_or_default();
        let dest_dir = if rel_sub.is_empty() {
            target_fonts_root
        } else {
            target_fonts_root.join(rel_sub)
        };

        let dest_desc = dest_dir.join(file_name);
        let dest_font = normalize_lexical(&dest_dir.join(&font_rel));
        ensure_within_root(target_assets_root, &dest_font)?;

        copy_file_checked(&src_font, &dest_font)?;
        copy_file_checked(source_path, &dest_desc)?;

        written_files.insert(rel_to_root(target_assets_root, &dest_font)?);
        written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);

        return Ok(ImportReport {
            kind: AssetImportKind::Font,
            asset_ids: vec![font_rel],
            written_files: written_files.into_iter().collect(),
            warnings: Vec::new(),
        });
    }

    if !has_extension_in(source_path, FONT_EXTENSIONS) {
        return Err(format!(
            "Unsupported font file `{file_name}` (expected .font.hson, .ttf, .otf, or .ttc)"
        ));
    }

    let dest_font = target_fonts_root.join(file_name);
    copy_file_checked(source_path, &dest_font)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_font)?);

    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("font");
    let desc_name = format!("{}.font.hson", normalize_asset_slug(stem));
    let dest_desc = target_fonts_root.join(&desc_name);
    let desc_body = format!(
        ".{{\n    font: \"{}\",\n}}\n",
        escape_hson_str(file_name)
    );
    write_text_checked(&dest_desc, &desc_body)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);

    Ok(ImportReport {
        kind: AssetImportKind::Font,
        asset_ids: vec![file_name.to_string()],
        written_files: written_files.into_iter().collect(),
        warnings: Vec::new(),
    })
}

const VIDEO_EXTENSIONS: &[&str] = &["webm", "mkv", "webma", "mkva", "mp4", "mov", "m4v"];

/// Import a movie descriptor (`.movie.hson` + referenced video file) OR a raw video file
/// (`.webm`/`.mkv`/`.mp4`/`.mov`/`.m4v`). Non-standard videos play in real time via `wcodecs`
/// hardware decoding during editing and automatically transcode to AV1+Opus via `ffmpeg` on HDP build.
pub fn import_movie(target_assets_root: &Path, source_path: &Path) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let target_movies_root = target_assets_root.join("movies");
    let file_name = file_name_str(source_path)?;
    let lower = file_name.to_ascii_lowercase();
    let mut written_files = BTreeSet::<String>::new();
    let mut warnings = Vec::new();

    if lower.ends_with(".movie.hson") {
        let raw = fs::read_to_string(source_path)
            .map_err(|e| format!("Failed reading {}: {e}", source_path.display()))?;
        let map = hson::from_str::<HsonMap>(&raw)
            .map_err(|e| format!("Invalid HSON in {}: {e}", source_path.display()))?;
        let movie_id = map_str(&map, "name")
            .ok_or_else(|| format!("Movie descriptor `{file_name}` is missing `name`"))?;
        let video_rel = map_str(&map, "video")
            .ok_or_else(|| format!("Movie descriptor `{file_name}` is missing `video`"))?;
        let src_dir = source_path
            .parent()
            .ok_or_else(|| "Movie descriptor has no parent directory".to_string())?;
        let src_video = normalize_lexical(&src_dir.join(&video_rel));
        if !src_video.is_file() {
            return Err(format!(
                "Movie descriptor `{file_name}` references missing video `{video_rel}` (resolved `{}`)",
                src_video.display()
            ));
        }

        let rel_sub = detect_source_subdir(source_path, &["movies"]).unwrap_or_default();
        let dest_dir = if rel_sub.is_empty() {
            target_movies_root
        } else {
            target_movies_root.join(rel_sub)
        };
        let dest_desc = dest_dir.join(file_name);
        let dest_video = normalize_lexical(&dest_dir.join(&video_rel));
        ensure_within_root(target_assets_root, &dest_video)?;

        copy_file_checked(&src_video, &dest_video)?;
        copy_file_checked(source_path, &dest_desc)?;
        written_files.insert(rel_to_root(target_assets_root, &dest_video)?);
        written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);

        inspect_imported_video_warning(&dest_video, &mut warnings);

        return Ok(ImportReport {
            kind: AssetImportKind::Movie,
            asset_ids: vec![movie_id],
            written_files: written_files.into_iter().collect(),
            warnings,
        });
    }

    if !has_extension_in(source_path, VIDEO_EXTENSIONS) {
        return Err(format!(
            "Unsupported video file `{file_name}` (expected .movie.hson, .webm, .mkv, .mp4, .mov, or .m4v)"
        ));
    }

    let dest_video = target_movies_root.join(file_name);
    copy_file_checked(source_path, &dest_video)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_video)?);

    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("movie");
    let slug = normalize_asset_slug(stem);
    let movie_id = format!("movie/{slug}");
    let desc_name = format!("{slug}.movie.hson");
    let dest_desc = target_movies_root.join(&desc_name);
    let desc_body = format!(
        ".{{ name: \"{}\", video: \"{}\" }}\n",
        escape_hson_str(&movie_id),
        escape_hson_str(file_name)
    );
    write_text_checked(&dest_desc, &desc_body)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);

    inspect_imported_video_warning(&dest_video, &mut warnings);

    Ok(ImportReport {
        kind: AssetImportKind::Movie,
        asset_ids: vec![movie_id],
        written_files: written_files.into_iter().collect(),
        warnings,
    })
}

fn inspect_imported_video_warning(video_path: &Path, warnings: &mut Vec<String>) {
    let ext = video_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mkv");
    if let Ok(bytes) = fs::read(video_path) {
        match hiraku_video::inspect_video_stream(hiraku_video::container::MediaBytes::new(bytes), ext) {
            Ok(info) if !info.is_standard_hiraku => {
                warnings.push(format!(
                    "Non-standard video ({}/{}) will play via hardware wcodecs preview and auto-transcode to AV1+Opus WebM on HDP build.",
                    info.video_codec,
                    info.audio_codec.as_deref().unwrap_or("silent")
                ));
            }
            Err(err) => {
                warnings.push(format!("Video inspection warning: {err}"));
            }
            _ => {}
        }
    }
}

/// Import a Photoshop `.psd` file into `project/characters/` (when `as_character == true`) or
/// `project/textures/`. Exported PNGs and `.hson` descriptors are generated into `temp/psd_cache/`
/// when the project refreshes, and raw `.psd` files are automatically excluded from `.hdp` builds.
pub fn import_psd(
    target_assets_root: &Path,
    source_path: &Path,
    as_character: bool,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    if !has_extension_in(source_path, &["psd"]) {
        return Err(format!("Unsupported PSD file `{file_name}` (expected .psd)"));
    }

    // Validate PSD header/structure up front before copying.
    let bytes = fs::read(source_path)
        .map_err(|e| format!("Failed reading {}: {e}", source_path.display()))?;
    let doc = crate::model::psd::parse_psd(&bytes)?;

    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let dest_dir = if as_character {
        join_asset_dir(target_assets_root, &target_dirs.characters)
    } else {
        join_asset_dir(target_assets_root, &target_dirs.textures)
    };
    let dest_psd = dest_dir.join(file_name);
    copy_file_checked(source_path, &dest_psd)?;

    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("psd_asset");
    let slug = normalize_asset_slug(stem);
    let mut warnings = Vec::new();
    warnings.push(format!(
        "PSD {}x{} ({} layers) cached to temp/psd_cache/ (raw .psd excluded from HDP build).",
        doc.width,
        doc.height,
        doc.layers.len()
    ));

    Ok(ImportReport {
        kind: AssetImportKind::Psd,
        asset_ids: vec![slug],
        written_files: vec![rel_to_root(target_assets_root, &dest_psd)?],
        warnings,
    })
}

/// Immediately refreshes `EditorProject`'s asset catalog & diagnostics after a successful import,
/// logging the import summary and any warnings into the editor log.
pub fn refresh_project_after_import(project: &mut EditorProject, report: &ImportReport) {
    project.refresh_assets();
    project.run_diagnostics();
    project.log_info(report.summary_line());
    for warning in &report.warnings {
        project.log_warn(format!("Import warning: {warning}"));
    }
    project.bump();
}

// ---------------------------------------------------------------------------
// Internal implementation helpers
// ---------------------------------------------------------------------------

fn import_raw_texture_image(
    target_assets_root: &Path,
    target_dirs: &ProjectAssetDirs,
    source_image: &Path,
    options: &TextureImportOptions,
) -> Result<ImportReport, String> {
    let file_name = file_name_str(source_image)?;
    let stem = source_image
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("texture");

    let subdir = options
        .target_subdir
        .as_deref()
        .map(clean_rel_subdir)
        .or_else(|| {
            detect_source_subdir(source_image, &["textures"])
                .map(|s| clean_rel_subdir(&s))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| options.category.default_subdir().to_string());

    let tex_root = join_asset_dir(target_assets_root, &target_dirs.textures);
    let dest_dir = if subdir.is_empty() {
        tex_root
    } else {
        tex_root.join(&subdir)
    };

    let dest_image = dest_dir.join(file_name);
    copy_file_checked(source_image, &dest_image)?;

    let asset_id = options
        .custom_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| build_texture_id(options.category, Some(&subdir), stem));

    let desc_path = dest_dir.join(format!("{stem}.texture.hson"));
    let desc_body = format!(
        ".{{\n    name: \"{}\",\n    image: \"{}\",\n}}\n",
        escape_hson_str(&asset_id),
        escape_hson_str(file_name)
    );
    write_text_checked(&desc_path, &desc_body)?;

    Ok(ImportReport {
        kind: AssetImportKind::Texture,
        asset_ids: vec![asset_id],
        written_files: vec![
            rel_to_root(target_assets_root, &dest_image)?,
            rel_to_root(target_assets_root, &desc_path)?,
        ],
        warnings: Vec::new(),
    })
}

fn import_texture_descriptor(
    target_assets_root: &Path,
    target_dirs: &ProjectAssetDirs,
    source_desc: &Path,
    options: &TextureImportOptions,
) -> Result<ImportReport, String> {
    let file_name = file_name_str(source_desc)?;
    let raw = fs::read_to_string(source_desc)
        .map_err(|e| format!("Failed reading {}: {e}", source_desc.display()))?;
    let map = hson::from_str::<HsonMap>(&raw)
        .map_err(|e| format!("Invalid HSON in {}: {e}", source_desc.display()))?;

    let src_dir = source_desc
        .parent()
        .ok_or_else(|| "Texture descriptor has no parent directory".to_string())?;

    let mut asset_ids = Vec::<String>::new();
    if let Some(name) = map_str(&map, "name") {
        asset_ids.push(name);
    }
    if let Some(HsonValue::Map(regions)) = map.get("regions") {
        for key in regions.keys() {
            if !asset_ids.contains(key) {
                asset_ids.push(key.clone());
            }
        }
    }

    let source_ctx = detect_source_project_root(source_desc);
    let source_textures_root = source_ctx
        .as_ref()
        .map(|(root, dirs)| join_asset_dir(root, &dirs.textures))
        .filter(|p| p.is_dir())
        .or_else(|| find_ancestor_dir_named(source_desc, "textures"));

    let subdir = match &options.target_subdir {
        Some(explicit) => clean_rel_subdir(explicit),
        None => source_textures_root
            .as_ref()
            .and_then(|root| src_dir.strip_prefix(root).ok())
            .map(path_to_forward_slashes)
            .unwrap_or_else(|| options.category.default_subdir().to_string()),
    };

    let target_tex_root = join_asset_dir(target_assets_root, &target_dirs.textures);
    let dest_dir = if subdir.is_empty() {
        target_tex_root.clone()
    } else {
        target_tex_root.join(&subdir)
    };

    let mut written_files = BTreeSet::<String>::new();
    let mut warnings = Vec::<String>::new();

    if let Some(image_rel) = map_str(&map, "image") {
        let src_image = normalize_lexical(&src_dir.join(&image_rel));
        if !src_image.is_file() {
            return Err(format!(
                "Texture descriptor `{file_name}` references missing image `{image_rel}` (resolved `{}`)",
                src_image.display()
            ));
        }

        let candidate_dest_image = normalize_lexical(&dest_dir.join(&image_rel));
        if ensure_within_root(target_assets_root, &candidate_dest_image).is_ok() {
            copy_file_checked(&src_image, &candidate_dest_image)?;
            written_files.insert(rel_to_root(target_assets_root, &candidate_dest_image)?);
            let dest_desc = dest_dir.join(file_name);
            copy_file_checked(source_desc, &dest_desc)?;
            written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);
        } else {
            // Relative `image` escaped target root; flatten beside descriptor and rewrite `image`.
            let img_fname = file_name_str(&src_image)?;
            let dest_image = dest_dir.join(img_fname);
            copy_file_checked(&src_image, &dest_image)?;
            written_files.insert(rel_to_root(target_assets_root, &dest_image)?);

            let rewritten = rewrite_hson_string_field(&raw, "image", &image_rel, img_fname);
            let dest_desc = dest_dir.join(file_name);
            write_text_checked(&dest_desc, &rewritten)?;
            written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);
            warnings.push(format!(
                "Flattened out-of-tree image path `{image_rel}` -> `{img_fname}` for `{file_name}`"
            ));
        }
    } else if let Some(HsonValue::Array(layers)) = map.get("layers") {
        // Composite texture descriptor: copy descriptor plus any layer `image` files.
        for layer in layers {
            if let HsonValue::Map(lm) = layer
                && let Some(img_rel) = map_str(lm, "image")
            {
                let src_img = normalize_lexical(&src_dir.join(&img_rel));
                if !src_img.is_file() {
                    return Err(format!(
                        "Composite texture `{file_name}` references missing layer image `{img_rel}`"
                    ));
                }
                let dest_img = normalize_lexical(&dest_dir.join(&img_rel));
                ensure_within_root(target_assets_root, &dest_img)?;
                copy_file_checked(&src_img, &dest_img)?;
                written_files.insert(rel_to_root(target_assets_root, &dest_img)?);
            }
        }
        let dest_desc = dest_dir.join(file_name);
        copy_file_checked(source_desc, &dest_desc)?;
        written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);
    } else {
        return Err(format!(
            "Texture descriptor `{file_name}` defines neither `image` nor `layers`"
        ));
    }

    Ok(ImportReport {
        kind: AssetImportKind::Texture,
        asset_ids,
        written_files: written_files.into_iter().collect(),
        warnings,
    })
}

fn import_audio_descriptor(
    target_assets_root: &Path,
    target_dirs: &ProjectAssetDirs,
    source_desc: &Path,
    category: AudioCategory,
    explicit_subdir: Option<&str>,
) -> Result<ImportReport, String> {
    let file_name = file_name_str(source_desc)?;
    let raw = fs::read_to_string(source_desc)
        .map_err(|e| format!("Failed reading {}: {e}", source_desc.display()))?;
    let map = hson::from_str::<HsonMap>(&raw)
        .map_err(|e| format!("Invalid HSON in {}: {e}", source_desc.display()))?;

    let src_dir = source_desc
        .parent()
        .ok_or_else(|| "Audio descriptor has no parent directory".to_string())?;

    let subdir = match explicit_subdir {
        Some(sub) => clean_rel_subdir(sub),
        None => detect_source_audio_subdir(source_desc, category).unwrap_or_default(),
    };

    let channel_root = join_asset_dir(target_assets_root, category.target_dir(target_dirs));
    let dest_dir = if subdir.is_empty() {
        channel_root
    } else {
        channel_root.join(&subdir)
    };

    let mut asset_ids = Vec::<String>::new();
    let mut audio_refs = BTreeSet::<String>::new();

    if let Some(HsonValue::Array(voices)) = map.get("voices") {
        // Voice collection (`.voice.hson` / `.voices.hson`).
        for entry in voices {
            if let HsonValue::Map(vm) = entry {
                if let Some(n) = map_str(vm, "name") {
                    asset_ids.push(n);
                }
                if let Some(f) = map_str(vm, "file") {
                    audio_refs.insert(f);
                }
            }
        }
    } else {
        let name = map_str(&map, "name")
            .ok_or_else(|| format!("Audio descriptor `{file_name}` is missing `name`"))?;
        let audio = map_str(&map, "audio")
            .ok_or_else(|| format!("Audio descriptor `{file_name}` is missing `audio`"))?;
        asset_ids.push(name);
        audio_refs.insert(audio);
        if let Some(prelude) = map_str(&map, "prelude") {
            audio_refs.insert(prelude);
        }
    }

    let mut written_files = BTreeSet::<String>::new();
    for rel_audio in &audio_refs {
        let src_audio = normalize_lexical(&src_dir.join(rel_audio));
        if !src_audio.is_file() {
            return Err(format!(
                "Audio descriptor `{file_name}` references missing audio file `{rel_audio}` (resolved `{}`)",
                src_audio.display()
            ));
        }
        let dest_audio = normalize_lexical(&dest_dir.join(rel_audio));
        ensure_within_root(target_assets_root, &dest_audio)?;
        copy_file_checked(&src_audio, &dest_audio)?;
        written_files.insert(rel_to_root(target_assets_root, &dest_audio)?);
    }

    let dest_desc = dest_dir.join(file_name);
    copy_file_checked(source_desc, &dest_desc)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_desc)?);

    let kind = match category {
        AudioCategory::Music => AssetImportKind::Music,
        AudioCategory::Sfx => AssetImportKind::Sfx,
        AudioCategory::Voice => AssetImportKind::Voice,
    };

    Ok(ImportReport {
        kind,
        asset_ids,
        written_files: written_files.into_iter().collect(),
        warnings: Vec::new(),
    })
}

fn import_raw_audio_file(
    target_assets_root: &Path,
    target_dirs: &ProjectAssetDirs,
    source_audio: &Path,
    category: AudioCategory,
    options: &AudioImportOptions,
) -> Result<ImportReport, String> {
    let file_name = file_name_str(source_audio)?;
    let stem = source_audio
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("audio");

    let subdir = options
        .target_subdir
        .as_deref()
        .map(clean_rel_subdir)
        .or_else(|| {
            detect_source_audio_subdir(source_audio, category)
                .map(|s| clean_rel_subdir(&s))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let channel_root = join_asset_dir(target_assets_root, category.target_dir(target_dirs));
    let dest_dir = if subdir.is_empty() {
        channel_root
    } else {
        channel_root.join(&subdir)
    };

    let dest_audio = dest_dir.join(file_name);
    copy_file_checked(source_audio, &dest_audio)?;

    let asset_id = options
        .custom_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            build_audio_id(
                category,
                (!subdir.is_empty()).then_some(subdir.as_str()),
                stem,
            )
        });

    let desc_path = dest_dir.join(format!("{stem}{}", category.descriptor_suffix()));
    let desc_body = format!(
        ".{{\n    name: \"{}\",\n    audio: \"{}\",\n}}\n",
        escape_hson_str(&asset_id),
        escape_hson_str(file_name)
    );
    write_text_checked(&desc_path, &desc_body)?;

    let kind = match category {
        AudioCategory::Music => AssetImportKind::Music,
        AudioCategory::Sfx => AssetImportKind::Sfx,
        AudioCategory::Voice => AssetImportKind::Voice,
    };

    Ok(ImportReport {
        kind,
        asset_ids: vec![asset_id],
        written_files: vec![
            rel_to_root(target_assets_root, &dest_audio)?,
            rel_to_root(target_assets_root, &desc_path)?,
        ],
        warnings: Vec::new(),
    })
}

/// Walks `textures_root` recursively and maps every defined texture ID (`name` and `regions` keys)
/// to the `.texture.hson` descriptor path that defines it.
fn build_texture_descriptor_index(textures_root: &Path) -> BTreeMap<String, PathBuf> {
    let mut index = BTreeMap::new();
    let mut stack = vec![textures_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !name_str.to_ascii_lowercase().ends_with(".texture.hson") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(map) = hson::from_str::<HsonMap>(&raw) else {
                continue;
            };
            if let Some(id) = map_str(&map, "name") {
                index.entry(id).or_insert_with(|| path.clone());
            }
            if let Some(HsonValue::Map(regions)) = map.get("regions") {
                for region_id in regions.keys() {
                    index.entry(region_id.clone()).or_insert_with(|| path.clone());
                }
            }
        }
    }
    index
}

fn detect_source_project_root(source_file: &Path) -> Option<(PathBuf, ProjectAssetDirs)> {
    let mut cur = source_file.parent()?;
    for _ in 0..8 {
        if cur.join("settings.hson").is_file() {
            let dirs = resolve_project_asset_dirs(cur);
            return Some((cur.to_path_buf(), dirs));
        }
        cur = cur.parent()?;
    }
    None
}

fn find_ancestor_dir_named(source_file: &Path, target_name: &str) -> Option<PathBuf> {
    let mut cur = source_file.parent()?;
    for _ in 0..8 {
        if cur.file_name().and_then(|s| s.to_str()) == Some(target_name) {
            return Some(cur.to_path_buf());
        }
        let candidate = cur.join(target_name);
        if candidate.is_dir() {
            return Some(candidate);
        }
        cur = cur.parent()?;
    }
    None
}

fn detect_source_subdir(source_file: &Path, known_roots: &[&str]) -> Option<String> {
    let parent = source_file.parent()?;
    let mut cur = parent;
    for _ in 0..8 {
        if let Some(name) = cur.file_name().and_then(|s| s.to_str())
            && known_roots.iter().any(|r| r.eq_ignore_ascii_case(name))
        {
            return parent
                .strip_prefix(cur)
                .ok()
                .map(path_to_forward_slashes);
        }
        cur = cur.parent()?;
    }
    None
}

fn detect_source_audio_subdir(source_file: &Path, category: AudioCategory) -> Option<String> {
    if let Some((root, dirs)) = detect_source_project_root(source_file) {
        let configured = join_asset_dir(&root, category.target_dir(&dirs));
        if let Ok(rel) = source_file.parent()?.strip_prefix(&configured) {
            return Some(path_to_forward_slashes(rel));
        }
    }
    let fallback_names: &[&str] = match category {
        AudioCategory::Music => &["bgm", "music"],
        AudioCategory::Sfx => &["soundeffects", "sfx", "sounds"],
        AudioCategory::Voice => &["voices", "voice"],
    };
    detect_source_subdir(source_file, fallback_names)
}

fn infer_audio_category_from_path(source_file: &Path) -> Option<AudioCategory> {
    for ancestor in source_file.ancestors().skip(1).take(6) {
        let Some(name) = ancestor.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "bgm" | "music") {
            return Some(AudioCategory::Music);
        }
        if matches!(lower.as_str(), "sfx" | "soundeffects" | "sounds") {
            return Some(AudioCategory::Sfx);
        }
        if matches!(lower.as_str(), "voice" | "voices") {
            return Some(AudioCategory::Voice);
        }
    }
    None
}

fn join_asset_dir(assets_root: &Path, dir: &str) -> PathBuf {
    let trimmed = dir.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        assets_root.to_path_buf()
    } else {
        assets_root.join(trimmed)
    }
}

fn normalize_dir_setting(raw: &str, default_val: &str) -> String {
    let cleaned = raw
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    if cleaned.is_empty() {
        default_val.to_string()
    } else {
        cleaned
    }
}

fn clean_rel_subdir(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .collect::<Vec<_>>()
        .join("/")
}

fn map_str(map: &HsonMap, key: &str) -> Option<String> {
    match map.get(key) {
        Some(HsonValue::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

fn ensure_source_file(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!("Source file does not exist: {}", path.display()));
    }
    Ok(())
}

fn file_name_str(path: &Path) -> Result<&str, String> {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Invalid filename: {}", path.display()))
}

fn has_extension_in(path: &Path, allowed: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| allowed.iter().any(|a| a.eq_ignore_ascii_case(ext)))
}

fn copy_file_checked(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    // Skip no-op copy when source and destination point to the exact same file.
    if dst.exists()
        && let (Ok(sc), Ok(dc)) = (fs::canonicalize(src), fs::canonicalize(dst))
        && sc == dc
    {
        return Ok(());
    }
    fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| format!("Failed copying {} -> {}: {e}", src.display(), dst.display()))
}

fn write_text_checked(dst: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    fs::write(dst, content).map_err(|e| format!("Failed writing {}: {e}", dst.display()))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn ensure_within_root(root: &Path, candidate: &Path) -> Result<(), String> {
    let norm_root = normalize_lexical(root);
    let norm_cand = normalize_lexical(candidate);
    if norm_cand.starts_with(&norm_root) {
        Ok(())
    } else {
        Err(format!(
            "Target path `{}` escapes project root `{}`",
            norm_cand.display(),
            norm_root.display()
        ))
    }
}

fn rel_to_root(root: &Path, path: &Path) -> Result<String, String> {
    let norm_root = normalize_lexical(root);
    let norm_path = normalize_lexical(path);
    let rel = norm_path
        .strip_prefix(&norm_root)
        .map_err(|_| format!("Path `{}` is outside `{}`", path.display(), root.display()))?;
    Ok(path_to_forward_slashes(rel))
}

fn path_to_forward_slashes(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn escape_hson_str(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn rewrite_hson_string_field(raw: &str, _field: &str, old_val: &str, new_val: &str) -> String {
    let old_lit = format!("\"{}\"", escape_hson_str(old_val));
    let new_lit = format!("\"{}\"", escape_hson_str(new_val));
    raw.replacen(&old_lit, &new_lit, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::workspace::scaffold_new_project;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hiraku_asset_import_test_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Minimal valid 1x1 transparent PNG payload for test fixtures.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn imports_raw_texture_and_generates_valid_descriptor() {
        let tmp = unique_temp_dir("raw_tex");
        let ws = scaffold_new_project(&tmp, "RawTexProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");

        let src_png = tmp.join("Courtyard Sunset (Alt).png");
        fs::write(&src_png, TINY_PNG).unwrap();

        let report = import_texture(
            &assets,
            &src_png,
            &TextureImportOptions {
                category: TextureCategory::Background,
                target_subdir: None,
                custom_id: None,
            },
        )
        .expect("raw texture import should succeed");

        assert_eq!(report.kind, AssetImportKind::Texture);
        assert_eq!(report.asset_ids, vec!["bg/courtyard_sunset_alt"]);
        assert!(assets
            .join("textures/backgrounds/Courtyard Sunset (Alt).png")
            .is_file());
        assert!(assets
            .join("textures/backgrounds/Courtyard Sunset (Alt).texture.hson")
            .is_file());

        let catalog = hiraku_engine::authoring::project_asset_catalog(&assets);
        assert!(
            catalog
                .textures
                .iter()
                .any(|t| t.id == "bg/courtyard_sunset_alt"),
            "engine catalog should resolve generated texture ID: {:?}",
            catalog.textures
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn imports_existing_texture_descriptor_preserving_subdir_and_id() {
        let tmp = unique_temp_dir("desc_tex");
        let ws = scaffold_new_project(&tmp, "DescTexProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        // Build a synthetic source project with a transition texture descriptor.
        let src_root = tmp.join("source_proj");
        let src_trans = src_root.join("textures/transitions");
        fs::create_dir_all(&src_trans).unwrap();
        fs::write(src_root.join("settings.hson"), ".{ texturesDir: \"textures\" }\n").unwrap();
        fs::write(src_trans.join("FadeMask.png"), TINY_PNG).unwrap();
        let src_desc = src_trans.join("FadeMask.texture.hson");
        fs::write(
            &src_desc,
            ".{\n    name: \"transition/fadeMask\",\n    image: \"FadeMask.png\",\n}\n",
        )
        .unwrap();

        let report = import_asset_auto(&target_assets, &src_desc).expect("descriptor import");
        assert_eq!(report.kind, AssetImportKind::Texture);
        assert_eq!(report.asset_ids, vec!["transition/fadeMask"]);
        assert!(target_assets
            .join("textures/transitions/FadeMask.png")
            .is_file());
        assert!(target_assets
            .join("textures/transitions/FadeMask.texture.hson")
            .is_file());

        let catalog = hiraku_engine::authoring::project_asset_catalog(&target_assets);
        assert!(catalog
            .textures
            .iter()
            .any(|t| t.id == "transition/fadeMask"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn imports_character_bundle_with_both_atlas_and_loose_part_textures() {
        let tmp = unique_temp_dir("char_bundle");
        let ws = scaffold_new_project(&tmp, "CharProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        // Create a synthetic source project containing an atlas character and a loose-part character.
        let src = tmp.join("source_proj");
        fs::create_dir_all(src.join("characters")).unwrap();
        fs::create_dir_all(src.join("textures/characters/loose_actor")).unwrap();
        fs::write(
            src.join("settings.hson"),
            ".{ texturesDir: \"textures\", charactersDir: \"characters\" }\n",
        )
        .unwrap();

        // 1. Atlas-backed character ("alpha")
        fs::write(src.join("textures/characters/AlphaAtlas.png"), TINY_PNG).unwrap();
        fs::write(
            src.join("textures/characters/alpha.texture.hson"),
            ".{\n    image: \"AlphaAtlas.png\",\n    regions: .{\n        \"alpha/body\": (0, 0, 1, 1),\n        \"alpha/face_happy\": (0, 0, 1, 1),\n    },\n}\n",
        )
        .unwrap();
        let alpha_char = src.join("characters/Alpha.char.hson");
        fs::write(
            &alpha_char,
            ".{\n    name: \"alpha\",\n    slots: [\"body\", \"face\"],\n    parts: .{\n        \"body\": .{ texture: \"alpha/body\", slot: \"body\", offset: (0, 0), layer: 1 },\n        \"face_happy\": .{ texture: \"alpha/face_happy\", slot: \"face\", offset: (0, 10), layer: 2 },\n    },\n    expressions: .{\n        \"Default\": .{ parts: [\"body\", \"face_happy\"] },\n    },\n    basis: [\"Default\"],\n}\n",
        )
        .unwrap();

        // 2. Loose-part character ("beta")
        fs::write(src.join("textures/characters/loose_actor/base.png"), TINY_PNG).unwrap();
        fs::write(
            src.join("textures/characters/loose_actor/base.texture.hson"),
            ".{ name: \"beta/base\", image: \"base.png\" }\n",
        )
        .unwrap();
        fs::write(src.join("textures/characters/loose_actor/smile.png"), TINY_PNG).unwrap();
        fs::write(
            src.join("textures/characters/loose_actor/smile.texture.hson"),
            ".{ name: \"beta/smile\", image: \"smile.png\" }\n",
        )
        .unwrap();
        let beta_char = src.join("characters/Beta.char.hson");
        fs::write(
            &beta_char,
            ".{\n    name: \"beta\",\n    slots: [\"body\", \"face\"],\n    parts: .{\n        \"base\": .{ texture: \"beta/base\", slot: \"body\", offset: (0, 0), layer: 1 },\n        \"smile\": .{ texture: \"beta/smile\", slot: \"face\", offset: (0, 0), layer: 2 },\n    },\n    expressions: .{\n        \"Default\": .{ parts: [\"base\", \"smile\"] },\n    },\n}\n",
        )
        .unwrap();

        let r1 = import_character_bundle(&target_assets, &alpha_char).expect("import alpha");
        assert_eq!(r1.asset_ids, vec!["alpha"]);
        assert!(target_assets.join("characters/Alpha.char.hson").is_file());
        assert!(target_assets
            .join("textures/characters/alpha.texture.hson")
            .is_file());
        assert!(target_assets
            .join("textures/characters/AlphaAtlas.png")
            .is_file());

        let r2 = import_character_bundle(&target_assets, &beta_char).expect("import beta");
        assert_eq!(r2.asset_ids, vec!["beta"]);
        assert!(target_assets.join("characters/Beta.char.hson").is_file());
        assert!(target_assets
            .join("textures/characters/loose_actor/base.texture.hson")
            .is_file());
        assert!(target_assets
            .join("textures/characters/loose_actor/smile.png")
            .is_file());

        let catalog = hiraku_engine::authoring::project_asset_catalog(&target_assets);
        assert!(
            catalog.warnings.is_empty(),
            "imported characters must produce zero catalog warnings: {:?}",
            catalog.warnings
        );
        assert!(catalog.characters.iter().any(|c| c.id == "alpha"));
        assert!(catalog.characters.iter().any(|c| c.id == "beta"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn imports_character_fails_cleanly_when_part_texture_is_missing() {
        let tmp = unique_temp_dir("char_missing");
        let ws = scaffold_new_project(&tmp, "BrokenCharProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        let orphan_char = tmp.join("Orphan.char.hson");
        fs::write(
            &orphan_char,
            ".{\n    name: \"orphan\",\n    parts: .{ \"body\": .{ texture: \"orphan/body\", offset: (0, 0), layer: 1 } },\n}\n",
        )
        .unwrap();

        let err = import_character_bundle(&target_assets, &orphan_char)
            .expect_err("missing part texture should return an error");
        assert!(err.contains("orphan/body"), "{err}");
        assert!(!target_assets.join("characters/Orphan.char.hson").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn imports_audio_descriptors_with_prelude_and_raw_audio_files() {
        let tmp = unique_temp_dir("audio");
        let ws = scaffold_new_project(&tmp, "AudioProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        // 1. Music descriptor with prelude.
        let src = tmp.join("src_audio");
        let src_bgm = src.join("bgm/common");
        fs::create_dir_all(&src_bgm).unwrap();
        fs::write(src.join("settings.hson"), ".{ bgmDir: \"bgm\" }\n").unwrap();
        fs::write(src_bgm.join("Theme_Intro.ogg"), b"intro-bytes").unwrap();
        fs::write(src_bgm.join("Theme_Loop.ogg"), b"loop-bytes").unwrap();
        let src_music_desc = src_bgm.join("Theme.music.hson");
        fs::write(
            &src_music_desc,
            ".{\n    name: \"bgm/theme\",\n    audio: \"Theme_Loop.ogg\",\n    prelude: \"Theme_Intro.ogg\",\n}\n",
        )
        .unwrap();

        let r_bgm = import_asset_auto(&target_assets, &src_music_desc).expect("import music");
        assert_eq!(r_bgm.kind, AssetImportKind::Music);
        assert_eq!(r_bgm.asset_ids, vec!["bgm/theme"]);
        assert!(target_assets.join("bgm/common/Theme_Intro.ogg").is_file());
        assert!(target_assets.join("bgm/common/Theme_Loop.ogg").is_file());
        assert!(target_assets.join("bgm/common/Theme.music.hson").is_file());

        // 2. Raw SFX file.
        let raw_sfx = tmp.join("Door Knock.wav");
        fs::write(&raw_sfx, b"wav-bytes").unwrap();
        let r_sfx = import_audio(
            &target_assets,
            &raw_sfx,
            &AudioImportOptions {
                category: Some(AudioCategory::Sfx),
                target_subdir: None,
                custom_id: None,
            },
        )
        .expect("import raw sfx");
        assert_eq!(r_sfx.kind, AssetImportKind::Sfx);
        assert_eq!(r_sfx.asset_ids, vec!["sfx/door_knock"]);

        let catalog = hiraku_engine::authoring::project_asset_catalog(&target_assets);
        assert!(catalog.music.iter().any(|m| m.id == "bgm/theme"));
        assert!(catalog.sfx.iter().any(|s| s.id == "sfx/door_knock"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn imports_raw_font_and_font_descriptor_into_fonts_dir() {
        let tmp = unique_temp_dir("font");
        let ws = scaffold_new_project(&tmp, "FontProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        // 1. Raw OTF font -> generates .font.hson
        let raw_font = tmp.join("CustomSerif.otf");
        fs::write(&raw_font, b"fake-otf-data").unwrap();
        let r1 = import_font(&target_assets, &raw_font).expect("import raw font");
        assert_eq!(r1.kind, AssetImportKind::Font);
        assert!(target_assets.join("fonts/CustomSerif.otf").is_file());
        assert!(target_assets
            .join("fonts/customserif.font.hson")
            .is_file());

        // 2. Existing .font.hson descriptor + referenced font
        let src_fonts = tmp.join("other_proj/fonts");
        fs::create_dir_all(&src_fonts).unwrap();
        fs::write(src_fonts.join("DisplayFont.ttf"), b"fake-ttf-data").unwrap();
        let src_desc = src_fonts.join("display_font.font.hson");
        fs::write(&src_desc, ".{\n    font: \"DisplayFont.ttf\",\n}\n").unwrap();

        let r2 = import_asset_auto(&target_assets, &src_desc).expect("import font descriptor");
        assert_eq!(r2.kind, AssetImportKind::Font);
        assert!(target_assets.join("fonts/DisplayFont.ttf").is_file());
        assert!(target_assets.join("fonts/display_font.font.hson").is_file());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn refresh_project_after_import_clears_missing_asset_diagnostics() {
        let tmp = unique_temp_dir("refresh_diag");
        let ws = scaffold_new_project(&tmp, "DiagRefreshProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");

        // Script references bg("bg/hallway") before it is imported.
        fs::write(
            assets.join("scripts/entry.hks"),
            "bg(\"bg/hallway\").time(300ms)\n\"Narrator\": \"Hello\"\n",
        )
        .unwrap();

        let mut project = EditorProject::load_directory(&ws);
        project.run_diagnostics();
        assert!(
            project
                .diagnostics
                .iter()
                .any(|d| d.message.contains("bg/hallway")),
            "expected missing texture diagnostic before import"
        );

        let src_img = tmp.join("Hallway.png");
        fs::write(&src_img, TINY_PNG).unwrap();
        let report = import_texture(
            &assets,
            &src_img,
            &TextureImportOptions {
                category: TextureCategory::Background,
                target_subdir: None,
                custom_id: None,
            },
        )
        .unwrap();

        refresh_project_after_import(&mut project, &report);
        assert!(
            project.diagnostics.is_empty(),
            "diagnostics should clear immediately after import, got: {:?}",
            project.diagnostics
        );
        assert!(project.assets.has_texture_id("bg/hallway"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn raw_texture_import_preserves_textures_subdir_to_avoid_name_collisions() {
        let tmp = unique_temp_dir("raw_tex_subdir");
        let ws = scaffold_new_project(&tmp, "SubdirProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");

        let panel_png = tmp.join("source_pack/textures/ui/panel/base.png");
        let frame_png = tmp.join("source_pack/textures/ui/frame/base.png");
        fs::create_dir_all(panel_png.parent().unwrap()).unwrap();
        fs::create_dir_all(frame_png.parent().unwrap()).unwrap();
        fs::write(&panel_png, TINY_PNG).unwrap();
        fs::write(&frame_png, TINY_PNG).unwrap();

        let r1 = import_texture(&assets, &panel_png, &TextureImportOptions::default()).unwrap();
        let r2 = import_texture(&assets, &frame_png, &TextureImportOptions::default()).unwrap();

        assert_eq!(r1.asset_ids, vec!["ui/panel/base"]);
        assert_eq!(r2.asset_ids, vec!["ui/frame/base"]);
        assert!(assets.join("textures/ui/panel/base.png").is_file());
        assert!(assets.join("textures/ui/frame/base.png").is_file());

        let _ = fs::remove_dir_all(&tmp);
    }
}
