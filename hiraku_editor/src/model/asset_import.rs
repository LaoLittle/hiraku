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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use hiraku_script::hson::{self, HsonMap, HsonValue};

use super::project::EditorProject;

const DEFAULT_TEXTURES_DIR: &str = "textures";
const DEFAULT_CHARACTERS_DIR: &str = "characters";
const DEFAULT_BGM_DIR: &str = "bgm";
const DEFAULT_SOUNDEFFECTS_DIR: &str = "soundeffects";
const DEFAULT_VOICE_DIR: &str = "voice";
const DEFAULT_MOVIES_DIR: &str = "movies";
const DEFAULT_FONTS_DIR: &str = "fonts";
const DEFAULT_MODELS_DIR: &str = "models";

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tga"];
const ICON_EXTENSIONS: &[&str] = &["png", "ico", "icns", "webp", "jpg", "jpeg"];
const AUDIO_EXTENSIONS: &[&str] = &["ogg", "wav", "flac", "mp3", "opus"];
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc"];
const MODEL_3D_EXTENSIONS: &[&str] = &["glb", "gltf"];

/// Resolved asset subdirectories configured in a project's `settings.hson`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectAssetDirs {
    pub textures: String,
    pub characters: String,
    pub bgm: String,
    pub sfx: String,
    pub voice: String,
    pub movies: String,
    pub fonts: String,
    pub models: String,
}

impl Default for ProjectAssetDirs {
    fn default() -> Self {
        Self {
            textures: DEFAULT_TEXTURES_DIR.to_string(),
            characters: DEFAULT_CHARACTERS_DIR.to_string(),
            bgm: DEFAULT_BGM_DIR.to_string(),
            sfx: DEFAULT_SOUNDEFFECTS_DIR.to_string(),
            voice: DEFAULT_VOICE_DIR.to_string(),
            movies: DEFAULT_MOVIES_DIR.to_string(),
            fonts: DEFAULT_FONTS_DIR.to_string(),
            models: DEFAULT_MODELS_DIR.to_string(),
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssetImportKind {
    Texture,
    Character,
    Music,
    Sfx,
    Voice,
    Font,
    Movie,
    Model3d,
    Psd,
    Localization,
    Icon,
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
            Self::Model3d => "model",
            Self::Psd => "psd",
            Self::Localization => "localization",
            Self::Icon => "icon",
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
    if let Some(s) = map_str(&map, "moviesDir") {
        dirs.movies = normalize_dir_setting(&s, DEFAULT_MOVIES_DIR);
    }
    if let Some(HsonValue::Map(fonts_map)) = map.get("fonts")
        && let Some(s) = map_str(fonts_map, "path")
    {
        dirs.fonts = normalize_dir_setting(&s, DEFAULT_FONTS_DIR);
    }
    if let Some(s) = map_str(&map, "modelsDir") {
        dirs.models = normalize_dir_setting(&s, DEFAULT_MODELS_DIR);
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
    if lower.ends_with(".movie.hson") || has_extension_in(source_path, VIDEO_EXTENSIONS) {
        return import_movie(target_assets_root, source_path);
    }
    if has_extension_in(source_path, MODEL_3D_EXTENSIONS) {
        return import_gltf_model(target_assets_root, source_path, None);
    }
    if has_extension_in(source_path, &["psd"]) {
        return import_psd(
            target_assets_root,
            source_path,
            infer_psd_as_character(source_path),
        );
    }
    if has_extension_in(source_path, &["csv"]) {
        return import_localization_csv(target_assets_root, source_path);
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
        "Unsupported asset format `{file_name}` (expected .texture.hson, .char.hson, .music.hson, .sfx.hson, .voice.hson, .movie.hson, .font.hson, image, audio, video, font, .psd, or .csv)"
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

/// Options controlling recursive folder / batch asset import.
#[derive(Clone, Debug)]
pub struct FolderImportOptions {
    /// Category assigned to unreferenced raw images without a detected `textures/` root.
    pub default_texture_category: TextureCategory,
    /// Fallback audio category for unreferenced raw audio files when folder path has no hint.
    pub default_audio_category: Option<AudioCategory>,
    /// Whether `.psd` files without a `characters/` path hint import as characters.
    pub import_psd_as_character: bool,
    /// Whether root `icon.*` and `localization.csv` files are included in unfiltered folder imports.
    pub include_icon_and_localization: bool,
    /// Whether importing a root `icon.*` directly patches `settings.hson` on disk (`true` for
    /// headless CLI / standalone folder imports; `false` for live editor imports that commit `icon`
    /// through the in-memory `settings.hson` working copy and Undo stack).
    pub patch_settings_on_disk: bool,
}

impl Default for FolderImportOptions {
    fn default() -> Self {
        Self {
            default_texture_category: TextureCategory::Background,
            default_audio_category: None,
            import_psd_as_character: false,
            include_icon_and_localization: true,
            patch_settings_on_disk: true,
        }
    }
}

/// Aggregated summary returned by [`import_folder_recursive`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchImportReport {
    pub imported_files: usize,
    pub skipped_files: usize,
    pub counts_by_kind: BTreeMap<String, usize>,
    pub written_files: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    /// Project-relative icon filename copied during this batch, if any.
    pub imported_icon: Option<String>,
}

impl BatchImportReport {
    pub fn summary_line(&self) -> String {
        if self.imported_files == 0 && !self.errors.is_empty() {
            return format!("Import failed ({} error(s))", self.errors.len());
        }
        let breakdown = self
            .counts_by_kind
            .iter()
            .map(|(k, v)| format!("{v} {k}"))
            .collect::<Vec<_>>()
            .join(", ");
        if breakdown.is_empty() {
            format!("Imported {} asset(s)", self.imported_files)
        } else {
            format!("Imported {} asset(s) ({breakdown})", self.imported_files)
        }
    }
}

/// Reusable O(1)-lookup batch import cache avoiding O(N^2) catalog and texture-index rebuilds
/// when importing dozens of `.char.hson` bundles or thousands of textures in one batch.
pub struct BatchImportContext {
    target_assets_root: PathBuf,
    target_dirs: ProjectAssetDirs,
    target_texture_ids: HashSet<String>,
    source_texture_indices: HashMap<PathBuf, BTreeMap<String, PathBuf>>,
    source_project_cache: HashMap<PathBuf, Option<(PathBuf, ProjectAssetDirs)>>,
    copied_descriptors: HashSet<PathBuf>,
    /// Number of times a source `textures/` descriptor index was built (useful for telemetry/tests).
    pub source_index_builds: usize,
}

impl BatchImportContext {
    /// Initializes a batch context by resolving `settings.hson` dirs and snapshotting target
    /// texture IDs exactly once.
    pub fn new(target_assets_root: &Path) -> Self {
        let target_dirs = resolve_project_asset_dirs(target_assets_root);
        let catalog = hiraku_engine::authoring::project_asset_catalog(target_assets_root);
        let target_texture_ids: HashSet<String> =
            catalog.textures.into_iter().map(|e| e.id).collect();
        Self {
            target_assets_root: target_assets_root.to_path_buf(),
            target_dirs,
            target_texture_ids,
            source_texture_indices: HashMap::new(),
            source_project_cache: HashMap::new(),
            copied_descriptors: HashSet::new(),
            source_index_builds: 0,
        }
    }

    pub fn target_dirs(&self) -> &ProjectAssetDirs {
        &self.target_dirs
    }

    pub fn target_assets_root(&self) -> &Path {
        &self.target_assets_root
    }

    pub fn has_target_texture(&self, id: &str) -> bool {
        self.target_texture_ids.contains(id)
    }

    pub fn register_texture_ids(&mut self, ids: &[String]) {
        for id in ids {
            self.target_texture_ids.insert(id.clone());
        }
    }

    fn mark_descriptor_copied(&mut self, source_desc: &Path) {
        self.copied_descriptors.insert(normalize_lexical(source_desc));
    }

    fn is_descriptor_copied(&self, source_desc: &Path) -> bool {
        self.copied_descriptors
            .contains(&normalize_lexical(source_desc))
    }

    fn detect_source_project_root_cached(
        &mut self,
        source_file: &Path,
    ) -> Option<(PathBuf, ProjectAssetDirs)> {
        let parent = source_file.parent()?.to_path_buf();
        if let Some(cached) = self.source_project_cache.get(&parent) {
            return cached.clone();
        }
        let detected = detect_source_project_root(source_file);
        self.source_project_cache.insert(parent, detected.clone());
        detected
    }

    fn get_or_build_source_index(&mut self, textures_root: &Path) -> &BTreeMap<String, PathBuf> {
        let key = normalize_lexical(textures_root);
        if !self.source_texture_indices.contains_key(&key) {
            let built = build_texture_descriptor_index(textures_root);
            self.source_texture_indices.insert(key.clone(), built);
            self.source_index_builds += 1;
        }
        self.source_texture_indices
            .get(&key)
            .expect("source texture index just inserted")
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
    let mut ctx = BatchImportContext::new(target_assets_root);
    import_character_bundle_with_ctx(&mut ctx, source_char_hson, true)
}

/// Batch-optimized character importer reusing [`BatchImportContext`]'s cached source texture index
/// and target texture set across multiple characters.
///
/// When `verify_catalog` is `false` (recommended inside multi-file batches), skips the per-file
/// `hiraku_engine::authoring::project_asset_catalog` scan so importing N characters stays O(N).
pub fn import_character_bundle_with_ctx(
    ctx: &mut BatchImportContext,
    source_char_hson: &Path,
    verify_catalog: bool,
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

    let target_assets_root = ctx.target_assets_root.clone();
    let target_dirs = ctx.target_dirs.clone();
    let mut written_files = BTreeSet::<String>::new();
    let mut warnings = Vec::<String>::new();

    // Locate source project textures root & consult cached index.
    let source_ctx = ctx.detect_source_project_root_cached(source_char_hson);
    let source_textures_root = source_ctx
        .as_ref()
        .map(|(root, dirs)| join_asset_dir(root, &dirs.textures))
        .filter(|p| p.is_dir())
        .or_else(|| find_ancestor_dir_named(source_char_hson, "textures"));

    if !required_texture_ids.is_empty() {
        let mut descriptors_to_copy = BTreeSet::<PathBuf>::new();
        let mut missing_ids = Vec::<String>::new();

        if let Some(tex_root) = &source_textures_root {
            let _ = ctx.get_or_build_source_index(tex_root);
        }
        let source_index_key = source_textures_root.as_deref().map(normalize_lexical);

        for tex_id in &required_texture_ids {
            let found_desc = source_index_key
                .as_ref()
                .and_then(|k| ctx.source_texture_indices.get(k))
                .and_then(|idx| idx.get(tex_id))
                .cloned();
            if let Some(desc_path) = found_desc {
                if !ctx.is_descriptor_copied(&desc_path) {
                    descriptors_to_copy.insert(desc_path);
                }
            } else if ctx.has_target_texture(tex_id) {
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
                import_texture_descriptor(&target_assets_root, &target_dirs, &desc_path, &opts)?;
            ctx.register_texture_ids(&tex_report.asset_ids);
            ctx.mark_descriptor_copied(&desc_path);
            for f in tex_report.written_files {
                written_files.insert(f);
            }
            warnings.extend(tex_report.warnings);
        }
    }

    // Copy character descriptor itself, preserving relative subdirectory inside source `charactersDir` when present.
    let char_dest_dir = {
        let base = join_asset_dir(&target_assets_root, &target_dirs.characters);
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
            ensure_within_root(&target_assets_root, &dest_img)?;
            copy_file_checked(&src_img, &dest_img)?;
            written_files.insert(rel_to_root(&target_assets_root, &dest_img)?);
        }
    }

    // Copy any 3D glTF `model` or `video` `clip` files referenced by multi-mode `.char.hson`.
    let char_aux_paths = collect_character_aux_asset_paths(&map);
    if !char_aux_paths.is_empty() {
        let src_char_dir = source_char_hson
            .parent()
            .ok_or_else(|| "Source character has no parent directory".to_string())?;
        let src_proj_root = source_ctx.as_ref().map(|(r, _)| r.as_path());
        for rel_aux in char_aux_paths {
            let resolved_root = src_proj_root
                .map(|r| normalize_lexical(&r.join(&rel_aux)))
                .filter(|p| p.is_file());
            let resolved_char_rel = normalize_lexical(&src_char_dir.join(&rel_aux));
            if let Some(src_aux) = resolved_root {
                let dest_aux = normalize_lexical(&target_assets_root.join(&rel_aux));
                ensure_within_root(&target_assets_root, &dest_aux)?;
                copy_file_checked(&src_aux, &dest_aux)?;
                written_files.insert(rel_to_root(&target_assets_root, &dest_aux)?);
                if has_extension_in(&src_aux, &["gltf"]) {
                    copy_gltf_external_sidecars(
                        &src_aux,
                        dest_aux.parent().unwrap_or(&target_assets_root),
                        &target_assets_root,
                        &mut written_files,
                    )?;
                }
            } else if resolved_char_rel.is_file() {
                let dest_aux = normalize_lexical(&char_dest_dir.join(&rel_aux));
                ensure_within_root(&target_assets_root, &dest_aux)?;
                copy_file_checked(&resolved_char_rel, &dest_aux)?;
                written_files.insert(rel_to_root(&target_assets_root, &dest_aux)?);
                if has_extension_in(&resolved_char_rel, &["gltf"]) {
                    copy_gltf_external_sidecars(
                        &resolved_char_rel,
                        dest_aux.parent().unwrap_or(&target_assets_root),
                        &target_assets_root,
                        &mut written_files,
                    )?;
                }
            }
        }
    }

    let dest_char_path = char_dest_dir.join(file_name);
    copy_file_checked(source_char_hson, &dest_char_path)?;
    written_files.insert(rel_to_root(&target_assets_root, &dest_char_path)?);

    if verify_catalog {
        // Verify with hiraku_engine that the character loads with zero broken texture references.
        let catalog = hiraku_engine::authoring::project_asset_catalog(&target_assets_root);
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
    }

    Ok(ImportReport {
        kind: AssetImportKind::Character,
        asset_ids: vec![char_id],
        written_files: written_files.into_iter().collect(),
        warnings,
    })
}

/// Batch-aware texture importer updating [`BatchImportContext`]'s texture ID cache and copied
/// descriptor set so subsequent characters in the same batch see newly imported textures.
pub fn import_texture_with_ctx(
    ctx: &mut BatchImportContext,
    source_path: &Path,
    options: &TextureImportOptions,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    let lower = file_name.to_ascii_lowercase();
    let root = ctx.target_assets_root.clone();
    let dirs = ctx.target_dirs.clone();

    let report = if lower.ends_with(".texture.hson") {
        let rep = import_texture_descriptor(&root, &dirs, source_path, options)?;
        ctx.mark_descriptor_copied(source_path);
        rep
    } else if has_extension_in(source_path, IMAGE_EXTENSIONS) {
        import_raw_texture_image(&root, &dirs, source_path, options)?
    } else {
        return Err(format!(
            "Unsupported texture file `{file_name}` (expected .texture.hson or png/jpg/webp/bmp/tga)"
        ));
    };

    ctx.register_texture_ids(&report.asset_ids);
    Ok(report)
}

/// Imports either an audio descriptor (`.music.hson`, `.sfx.hson`, `.voice.hson`, `.voices.hson`)
/// together with its referenced audio / prelude files, OR a raw audio file with an auto-generated descriptor.
pub fn import_audio(
    target_assets_root: &Path,
    source_path: &Path,
    options: &AudioImportOptions,
) -> Result<ImportReport, String> {
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    import_audio_with_dirs(target_assets_root, &target_dirs, source_path, options)
}

fn import_audio_with_dirs(
    target_assets_root: &Path,
    target_dirs: &ProjectAssetDirs,
    source_path: &Path,
    options: &AudioImportOptions,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    let lower = file_name.to_ascii_lowercase();

    if lower.ends_with(".music.hson") {
        return import_audio_descriptor(
            target_assets_root,
            target_dirs,
            source_path,
            AudioCategory::Music,
            options.target_subdir.as_deref(),
        );
    }
    if lower.ends_with(".sfx.hson") {
        return import_audio_descriptor(
            target_assets_root,
            target_dirs,
            source_path,
            AudioCategory::Sfx,
            options.target_subdir.as_deref(),
        );
    }
    if lower.ends_with(".voice.hson") || lower.ends_with(".voices.hson") {
        return import_audio_descriptor(
            target_assets_root,
            target_dirs,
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
            target_dirs,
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
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    import_movie_with_dirs(target_assets_root, &target_dirs, source_path, None)
}

fn import_movie_with_dirs(
    target_assets_root: &Path,
    target_dirs: &ProjectAssetDirs,
    source_path: &Path,
    explicit_subdir: Option<&str>,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let target_movies_root = join_asset_dir(target_assets_root, &target_dirs.movies);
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

        let rel_sub = explicit_subdir
            .map(clean_rel_subdir)
            .or_else(|| detect_source_subdir(source_path, &[target_dirs.movies.as_str(), "movies"]))
            .unwrap_or_default();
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

    let rel_sub = explicit_subdir
        .map(clean_rel_subdir)
        .or_else(|| detect_source_subdir(source_path, &[target_dirs.movies.as_str(), "movies"]))
        .unwrap_or_default();
    let dest_dir = if rel_sub.is_empty() {
        target_movies_root
    } else {
        target_movies_root.join(&rel_sub)
    };
    let dest_video = dest_dir.join(file_name);
    copy_file_checked(source_path, &dest_video)?;
    written_files.insert(rel_to_root(target_assets_root, &dest_video)?);

    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("movie");
    let slug = normalize_asset_slug(stem);
    let movie_id = if rel_sub.is_empty() {
        format!("movie/{slug}")
    } else {
        format!("movie/{rel_sub}/{slug}")
    };
    let desc_name = format!("{slug}.movie.hson");
    let dest_desc = dest_dir.join(&desc_name);
    let is_alpha_matte = has_extension_in(source_path, &["webma", "mkva"]);
    let desc_body = if is_alpha_matte {
        format!(
            ".{{ name: \"{}\", video: \"{}\", layout: \"vertical\" }}\n",
            escape_hson_str(&movie_id),
            escape_hson_str(file_name)
        )
    } else {
        format!(
            ".{{ name: \"{}\", video: \"{}\" }}\n",
            escape_hson_str(&movie_id),
            escape_hson_str(file_name)
        )
    };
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

/// Imports a 3D `.glb` or `.gltf` asset into `<target_assets_root>/<modelsDir>/` (along with any
/// external `.bin` buffers or texture images referenced by a `.gltf` JSON file).
/// Returns the project-relative VFS path (e.g. `"models/hero.glb"`) as `asset_ids[0]`.
pub fn import_gltf_model(
    target_assets_root: &Path,
    source_path: &Path,
    target_subdir: Option<&str>,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    if !has_extension_in(source_path, MODEL_3D_EXTENSIONS) {
        return Err(format!(
            "Unsupported 3D model file `{file_name}` (expected .glb or .gltf)"
        ));
    }
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let models_root = join_asset_dir(target_assets_root, &target_dirs.models);
    let subdir = target_subdir
        .map(clean_rel_subdir)
        .or_else(|| detect_source_subdir(source_path, &[target_dirs.models.as_str(), "models"]))
        .unwrap_or_default();
    let dest_dir = if subdir.is_empty() {
        models_root
    } else {
        models_root.join(&subdir)
    };

    let dest_model = dest_dir.join(file_name);
    ensure_within_root(target_assets_root, &dest_model)?;
    copy_file_checked(source_path, &dest_model)?;

    let mut written_files = BTreeSet::<String>::new();
    let model_virt = rel_to_root(target_assets_root, &dest_model)?;
    written_files.insert(model_virt.clone());

    if has_extension_in(source_path, &["gltf"]) {
        copy_gltf_external_sidecars(source_path, &dest_dir, target_assets_root, &mut written_files)?;
    }

    Ok(ImportReport {
        kind: AssetImportKind::Model3d,
        asset_ids: vec![model_virt],
        written_files: written_files.into_iter().collect(),
        warnings: Vec::new(),
    })
}

/// Imports a character motion/transition video clip (`.webm`, `.mp4`, `.mkv`, `.mov`, `.m4v`,
/// `.webma`, `.mkva`) into `<target_assets_root>/<moviesDir>/actors/[<character_slug>/]` without
/// creating a separate standalone fullscreen `.movie.hson` descriptor.
/// Returns the project-relative VFS clip path (e.g. `"movies/actors/hero/idle.webm"`) in `asset_ids[0]`.
pub fn import_character_video_clip(
    target_assets_root: &Path,
    source_path: &Path,
    character_slug: Option<&str>,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    if !has_extension_in(source_path, VIDEO_EXTENSIONS) {
        return Err(format!(
            "Unsupported character video clip `{file_name}` (expected .webm, .mp4, .mkv, .mov, .m4v, .webma, or .mkva)"
        ));
    }
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let movies_root = join_asset_dir(target_assets_root, &target_dirs.movies);
    let slug = character_slug
        .map(normalize_asset_slug)
        .filter(|s| !s.is_empty());
    let dest_dir = match slug {
        Some(s) => movies_root.join("actors").join(s),
        None => movies_root.join("actors"),
    };
    let dest_video = dest_dir.join(file_name);
    ensure_within_root(target_assets_root, &dest_video)?;
    copy_file_checked(source_path, &dest_video)?;

    let mut warnings = Vec::new();
    inspect_imported_video_warning(&dest_video, &mut warnings);
    let virt_path = rel_to_root(target_assets_root, &dest_video)?;

    Ok(ImportReport {
        kind: AssetImportKind::Movie,
        asset_ids: vec![virt_path.clone()],
        written_files: vec![virt_path],
        warnings,
    })
}

/// Lists all `.glb` and `.gltf` files inside `<target_assets_root>` (prioritizing `models/`)
/// as sorted project-relative forward-slash VFS paths.
pub fn list_project_gltf_models(target_assets_root: &Path) -> Vec<String> {
    let dirs = resolve_project_asset_dirs(target_assets_root);
    let mut files = Vec::new();
    let models_dir = join_asset_dir(target_assets_root, &dirs.models);
    collect_files_recursive(&models_dir, &mut files);
    if dirs.models != DEFAULT_MODELS_DIR {
        collect_files_recursive(&target_assets_root.join(DEFAULT_MODELS_DIR), &mut files);
    }
    let mut out = BTreeSet::new();
    for path in files {
        if has_extension_in(&path, MODEL_3D_EXTENSIONS)
            && let Ok(rel) = rel_to_root(target_assets_root, &path)
        {
            out.insert(rel);
        }
    }
    out.into_iter().collect()
}

/// Lists all video clip files (`.webm`, `.mp4`, `.mkv`, `.mov`, `.m4v`, `.webma`, `.mkva`) inside
/// the project's `movies` and `characters` directories as sorted project-relative VFS paths.
pub fn list_project_video_clips(target_assets_root: &Path) -> Vec<String> {
    let dirs = resolve_project_asset_dirs(target_assets_root);
    let mut files = Vec::new();
    collect_files_recursive(&join_asset_dir(target_assets_root, &dirs.movies), &mut files);
    collect_files_recursive(
        &join_asset_dir(target_assets_root, &dirs.characters),
        &mut files,
    );
    let mut out = BTreeSet::new();
    for path in files {
        if has_extension_in(&path, VIDEO_EXTENSIONS)
            && let Ok(rel) = rel_to_root(target_assets_root, &path)
        {
            out.insert(rel);
        }
    }
    out.into_iter().collect()
}

fn copy_gltf_external_sidecars(
    source_gltf: &Path,
    dest_dir: &Path,
    target_assets_root: &Path,
    written_files: &mut BTreeSet<String>,
) -> Result<(), String> {
    let Some(src_dir) = source_gltf.parent() else {
        return Ok(());
    };
    let Ok(raw_json) = fs::read_to_string(source_gltf) else {
        return Ok(());
    };
    let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&raw_json) else {
        return Ok(());
    };
    for key in ["buffers", "images"] {
        let Some(arr) = json_val.get(key).and_then(serde_json::Value::as_array) else {
            continue;
        };
        for item in arr {
            let Some(uri) = item.get("uri").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let trimmed = uri.trim();
            if trimmed.is_empty() || trimmed.starts_with("data:") || trimmed.contains("://") {
                continue;
            }
            let src_sidecar = normalize_lexical(&src_dir.join(trimmed));
            if !src_sidecar.is_file() {
                return Err(format!(
                    "glTF file `{}` references missing external `{key}` URI `{trimmed}` (resolved `{}`)",
                    source_gltf.display(),
                    src_sidecar.display()
                ));
            }
            let dest_sidecar = normalize_lexical(&dest_dir.join(trimmed));
            ensure_within_root(target_assets_root, &dest_sidecar)?;
            copy_file_checked(&src_sidecar, &dest_sidecar)?;
            written_files.insert(rel_to_root(target_assets_root, &dest_sidecar)?);
        }
    }
    Ok(())
}

fn collect_character_aux_asset_paths(map: &HsonMap) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut consider = |s: String| {
        let t = s.trim();
        let lower = t.to_ascii_lowercase();
        let has_file_ext = MODEL_3D_EXTENSIONS
            .iter()
            .chain(VIDEO_EXTENSIONS.iter())
            .any(|ext| lower.ends_with(&format!(".{ext}")));
        if has_file_ext {
            out.insert(t.to_string());
        }
    };
    if let Some(model) = map_str(map, "model") {
        consider(model);
    }
    if let Some(HsonValue::Map(motions)) = map.get("motions") {
        for val in motions.values() {
            if let Some(s) = val.as_str() {
                consider(s.to_string());
            } else if let HsonValue::Map(mm) = val
                && let Some(clip) = map_str(mm, "clip").or_else(|| map_str(mm, "video"))
            {
                consider(clip);
            }
        }
    }
    if let Some(HsonValue::Array(transitions)) = map.get("transitions") {
        for item in transitions {
            if let HsonValue::Map(tm) = item
                && let Some(clip) = map_str(tm, "clip")
            {
                consider(clip);
            }
        }
    }
    if let Some(HsonValue::Map(poses)) = map.get("poses") {
        for val in poses.values() {
            if let Some(s) = val.as_str() {
                consider(s.to_string());
            } else if let HsonValue::Map(pm) = val
                && let Some(clip) = map_str(pm, "clip").or_else(|| map_str(pm, "video"))
            {
                consider(clip);
            }
        }
    }
    out
}

fn find_movie_descriptor_path(target_assets_root: &Path, movie_id: &str) -> Option<(PathBuf, HsonMap)> {
    let dirs = resolve_project_asset_dirs(target_assets_root);
    let movies_root = join_asset_dir(target_assets_root, &dirs.movies);
    let mut files = Vec::new();
    collect_files_recursive(&movies_root, &mut files);
    files.sort();
    for path in files {
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fname.to_ascii_lowercase().ends_with(".movie.hson") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(map) = hson::from_str::<HsonMap>(&raw) else {
            continue;
        };
        if map_str(&map, "name").as_deref() == Some(movie_id) {
            return Some((path, map));
        }
    }
    None
}

/// Reads the alpha-matte `layout` (`"vertical"` or `"horizontal"`) of a `.movie.hson` descriptor,
/// returning `None` if no descriptor is found or if `layout` is omitted.
pub fn find_movie_alpha_layout(target_assets_root: &Path, movie_id: &str) -> Option<String> {
    let (_, map) = find_movie_descriptor_path(target_assets_root, movie_id)?;
    map_str(&map, "layout")
}

/// Toggles the packed alpha-matte `layout` field (`"vertical"` <-> `"horizontal"`) on a movie's
/// `.movie.hson` descriptor while preserving all other fields.
pub fn toggle_movie_alpha_layout(
    target_assets_root: &Path,
    movie_id: &str,
) -> Result<String, String> {
    let (desc_path, map) = find_movie_descriptor_path(target_assets_root, movie_id)
        .ok_or_else(|| format!("Movie descriptor for `{movie_id}` not found"))?;
    let current = map_str(&map, "layout").unwrap_or_else(|| "vertical".to_string());
    let next = if current.eq_ignore_ascii_case("horizontal") {
        "vertical"
    } else {
        "horizontal"
    };

    let name = map_str(&map, "name").unwrap_or_else(|| movie_id.to_string());
    let video = map_str(&map, "video")
        .ok_or_else(|| format!("Movie descriptor `{}` is missing `video`", desc_path.display()))?;
    let mut fields = vec![
        format!("name: \"{}\"", escape_hson_str(&name)),
        format!("video: \"{}\"", escape_hson_str(&video)),
        format!("layout: \"{next}\""),
    ];
    if let Some(variant_of) = map_str(&map, "variantOf") {
        fields.push(format!("variantOf: \"{}\"", escape_hson_str(&variant_of)));
    }
    if let Some(language) = map_str(&map, "language") {
        fields.push(format!("language: \"{}\"", escape_hson_str(&language)));
    }
    let body = format!(".{{ {} }}\n", fields.join(", "));
    write_text_checked(&desc_path, &body)?;
    Ok(next.to_string())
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

/// Imports a localization catalog `.csv` file into `<target_assets_root>/localization.csv`.
pub fn import_localization_csv(
    target_assets_root: &Path,
    source_path: &Path,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    if !has_extension_in(source_path, &["csv"]) {
        return Err(format!(
            "Unsupported localization file `{file_name}` (expected .csv)"
        ));
    }

    let text = fs::read_to_string(source_path)
        .map_err(|e| format!("Failed reading UTF-8 CSV {}: {e}", source_path.display()))?;
    let mut warnings = Vec::new();
    if text.trim().is_empty() {
        warnings.push("Imported localization CSV is empty.".to_string());
    } else if !file_name.eq_ignore_ascii_case("localization.csv") {
        warnings.push(format!(
            "Renamed `{file_name}` to `localization.csv` at project root for runtime loading."
        ));
    }

    let dest_csv = target_assets_root.join("localization.csv");
    copy_file_checked(source_path, &dest_csv)?;

    Ok(ImportReport {
        kind: AssetImportKind::Localization,
        asset_ids: vec!["localization.csv".to_string()],
        written_files: vec![rel_to_root(target_assets_root, &dest_csv)?],
        warnings,
    })
}

/// Validates and copies a project icon image into `<target_assets_root>/<file_name>` **without**
/// reading or modifying `<target_assets_root>/settings.hson` on disk.
///
/// Live editor sessions call this on the background import worker and then commit the `icon` field
/// exclusively through `EditorProject`'s in-memory `settings.hson` working copy (`PropertySession`
/// / `HsonSourceBackend`) so disk `settings.hson` is never touched before explicit Save.
pub fn copy_project_icon_file(
    target_assets_root: &Path,
    source_path: &Path,
) -> Result<ImportReport, String> {
    ensure_source_file(source_path)?;
    let file_name = file_name_str(source_path)?;
    if !has_extension_in(source_path, ICON_EXTENSIONS) {
        return Err(format!(
            "Unsupported icon file `{file_name}` (expected png, ico, icns, webp, or jpg)"
        ));
    }

    let dest_icon = target_assets_root.join(file_name);
    copy_file_checked(source_path, &dest_icon)?;

    Ok(ImportReport {
        kind: AssetImportKind::Icon,
        asset_ids: vec![file_name.to_string()],
        written_files: vec![rel_to_root(target_assets_root, &dest_icon)?],
        warnings: Vec::new(),
    })
}

/// Imports a project icon image into `<target_assets_root>/<file_name>` and losslessly updates
/// `icon` in `<target_assets_root>/settings.hson` on disk (used by headless CLI `--import`).
pub fn import_project_icon(
    target_assets_root: &Path,
    source_path: &Path,
) -> Result<ImportReport, String> {
    let mut report = copy_project_icon_file(target_assets_root, source_path)?;
    let file_name = report.asset_ids[0].clone();

    let settings_path = target_assets_root.join("settings.hson");
    if settings_path.is_file() {
        let existing = fs::read_to_string(&settings_path)
            .map_err(|e| format!("Failed reading settings.hson: {e}"))?;
        let patched = patch_settings_top_level_string(&existing, "icon", &file_name);
        write_text_checked(&settings_path, &patched)?;
        report.written_files.push("settings.hson".to_string());
    } else {
        report
            .warnings
            .push("`settings.hson` not found; icon copied without updating settings.".into());
    }

    Ok(report)
}

/// Creates a multi-region atlas `.texture.hson` descriptor under `texturesDir`.
pub fn create_atlas_texture_descriptor(
    target_assets_root: &Path,
    rel_subdir: Option<&str>,
    file_stem: &str,
    image_rel: &str,
    regions: &[(String, [u32; 4])],
) -> Result<ImportReport, String> {
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let tex_root = join_asset_dir(target_assets_root, &target_dirs.textures);
    let subdir = rel_subdir.map(clean_rel_subdir).unwrap_or_default();
    let dest_dir = if subdir.is_empty() {
        tex_root
    } else {
        tex_root.join(&subdir)
    };
    let slug = normalize_asset_slug(file_stem);
    let dest_desc = dest_dir.join(format!("{slug}.texture.hson"));

    let mut body = String::new();
    body.push_str(".{\n");
    body.push_str(&format!("    image: \"{}\",\n", escape_hson_str(image_rel)));
    body.push_str("    regions: .{\n");
    let mut asset_ids = Vec::with_capacity(regions.len());
    for (id, rect) in regions {
        asset_ids.push(id.clone());
        body.push_str(&format!(
            "        \"{}\": ({}, {}, {}, {}),\n",
            escape_hson_str(id),
            rect[0],
            rect[1],
            rect[2],
            rect[3]
        ));
    }
    body.push_str("    },\n}\n");
    write_text_checked(&dest_desc, &body)?;

    Ok(ImportReport {
        kind: AssetImportKind::Texture,
        asset_ids,
        written_files: vec![rel_to_root(target_assets_root, &dest_desc)?],
        warnings: Vec::new(),
    })
}

/// Creates a layered composite `.texture.hson` descriptor under `texturesDir`.
pub fn create_composite_texture_descriptor(
    target_assets_root: &Path,
    rel_subdir: Option<&str>,
    file_stem: &str,
    texture_id: &str,
    layers: &[(String, [i32; 2])],
) -> Result<ImportReport, String> {
    let target_dirs = resolve_project_asset_dirs(target_assets_root);
    let tex_root = join_asset_dir(target_assets_root, &target_dirs.textures);
    let subdir = rel_subdir.map(clean_rel_subdir).unwrap_or_default();
    let dest_dir = if subdir.is_empty() {
        tex_root
    } else {
        tex_root.join(&subdir)
    };
    let slug = normalize_asset_slug(file_stem);
    let dest_desc = dest_dir.join(format!("{slug}.texture.hson"));

    let mut body = String::new();
    body.push_str(".{\n");
    body.push_str(&format!("    name: \"{}\",\n", escape_hson_str(texture_id)));
    body.push_str("    layers: [\n");
    for (img, offset) in layers {
        body.push_str(&format!(
            "        .{{ image: \"{}\", offset: ({}, {}) }},\n",
            escape_hson_str(img),
            offset[0],
            offset[1]
        ));
    }
    body.push_str("    ],\n}\n");
    write_text_checked(&dest_desc, &body)?;

    Ok(ImportReport {
        kind: AssetImportKind::Texture,
        asset_ids: vec![texture_id.to_string()],
        written_files: vec![rel_to_root(target_assets_root, &dest_desc)?],
        warnings: Vec::new(),
    })
}

/// Walks `source_folder` recursively and imports all supported descriptors and raw assets
/// (`.texture.hson`/images, `.char.hson`, `.music.hson`/`.sfx.hson`/`.voice.hson`/`.voices.hson`/
/// raw audio, `.movie.hson`/video, `.font.hson`/fonts, `.psd`, `localization.csv`, and root
/// `icon.*`), using a shared [`BatchImportContext`] for O(N) performance and skipping raw media
/// files already owned by a descriptor in the same folder tree.
pub fn import_folder_recursive(
    target_assets_root: &Path,
    source_folder: &Path,
    filter_kind: Option<AssetImportKind>,
    options: &FolderImportOptions,
) -> Result<BatchImportReport, String> {
    import_folder_recursive_with_progress(
        target_assets_root,
        source_folder,
        filter_kind,
        options,
        |_, _, _| {},
    )
}

/// Same as [`import_folder_recursive`], invoking `on_progress(completed, total, current_label)`
/// before each item so a background UI worker can stream live progress updates.
pub fn import_folder_recursive_with_progress<F>(
    target_assets_root: &Path,
    source_folder: &Path,
    filter_kind: Option<AssetImportKind>,
    options: &FolderImportOptions,
    mut on_progress: F,
) -> Result<BatchImportReport, String>
where
    F: FnMut(usize, usize, &str),
{
    if !source_folder.is_dir() {
        return Err(format!(
            "Source folder does not exist: {}",
            source_folder.display()
        ));
    }

    let mut all_files = Vec::<PathBuf>::new();
    collect_files_recursive(source_folder, &mut all_files);
    all_files.sort();

    // Pass 1: Collect media paths already referenced by descriptors so we never duplicate raw
    // files that are already imported alongside their `.texture.hson` / `.music.hson` / `.movie.hson`
    // / `.font.hson` / `.voices.hson` / `.char.hson` descriptor.
    let mut referenced_media = HashSet::<PathBuf>::new();
    for path in &all_files {
        collect_descriptor_referenced_media(path, &mut referenced_media);
    }

    // Pass 2: Classify files into ordered work items (textures & audio/movies/fonts first, then
    // `.char.hson` bundles so target texture cache is already warm).
    #[derive(Clone)]
    struct PlannedItem {
        priority: u8,
        kind: AssetImportKind,
        path: PathBuf,
        is_descriptor: bool,
    }

    let mut items = Vec::<PlannedItem>::new();
    let mut skipped_files = 0usize;
    let norm_folder = normalize_lexical(source_folder);

    for path in all_files {
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            skipped_files += 1;
            continue;
        };
        let lower = fname.to_ascii_lowercase();
        let norm_path = normalize_lexical(&path);

        // Skip non-asset project/script files.
        if matches!(
            lower.as_str(),
            "settings.hson" | "project.hson" | "workspace.hson" | "manifest.hson"
        ) || lower.ends_with(".hks")
        {
            skipped_files += 1;
            continue;
        }

        // Descriptors first.
        if lower.ends_with(".texture.hson") {
            items.push(PlannedItem {
                priority: 0,
                kind: AssetImportKind::Texture,
                path,
                is_descriptor: true,
            });
            continue;
        }
        if lower.ends_with(".music.hson") {
            items.push(PlannedItem {
                priority: 1,
                kind: AssetImportKind::Music,
                path,
                is_descriptor: true,
            });
            continue;
        }
        if lower.ends_with(".sfx.hson") {
            items.push(PlannedItem {
                priority: 1,
                kind: AssetImportKind::Sfx,
                path,
                is_descriptor: true,
            });
            continue;
        }
        if lower.ends_with(".voice.hson") || lower.ends_with(".voices.hson") {
            items.push(PlannedItem {
                priority: 1,
                kind: AssetImportKind::Voice,
                path,
                is_descriptor: true,
            });
            continue;
        }
        if lower.ends_with(".movie.hson") {
            items.push(PlannedItem {
                priority: 2,
                kind: AssetImportKind::Movie,
                path,
                is_descriptor: true,
            });
            continue;
        }
        if lower.ends_with(".font.hson") {
            items.push(PlannedItem {
                priority: 2,
                kind: AssetImportKind::Font,
                path,
                is_descriptor: true,
            });
            continue;
        }
        if lower.ends_with(".char.hson") {
            items.push(PlannedItem {
                priority: 5,
                kind: AssetImportKind::Character,
                path,
                is_descriptor: true,
            });
            continue;
        }

        // Localization CSV & root project icon.
        if lower.ends_with(".csv") {
            let include = lower == "localization.csv"
                || filter_kind == Some(AssetImportKind::Localization);
            if include && (options.include_icon_and_localization || filter_kind.is_some()) {
                items.push(PlannedItem {
                    priority: 6,
                    kind: AssetImportKind::Localization,
                    path,
                    is_descriptor: false,
                });
            } else {
                skipped_files += 1;
            }
            continue;
        }

        let is_root_icon = path
            .parent()
            .is_some_and(|p| normalize_lexical(p) == norm_folder)
            && matches!(lower.as_str(), "icon.png" | "icon.ico" | "icon.icns");
        if (is_root_icon && options.include_icon_and_localization)
            || (filter_kind == Some(AssetImportKind::Icon) && has_extension_in(&path, ICON_EXTENSIONS))
        {
            items.push(PlannedItem {
                priority: 6,
                kind: AssetImportKind::Icon,
                path,
                is_descriptor: false,
            });
            continue;
        }

        // Skip raw media files already referenced by a descriptor in the same source tree.
        if referenced_media.contains(&norm_path) {
            skipped_files += 1;
            continue;
        }

        if has_extension_in(&path, IMAGE_EXTENSIONS) {
            items.push(PlannedItem {
                priority: 3,
                kind: AssetImportKind::Texture,
                path,
                is_descriptor: false,
            });
        } else if has_extension_in(&path, AUDIO_EXTENSIONS) {
            let cat = infer_audio_category_from_path(&path)
                .or(options.default_audio_category)
                .unwrap_or(AudioCategory::Sfx);
            let kind = match cat {
                AudioCategory::Music => AssetImportKind::Music,
                AudioCategory::Sfx => AssetImportKind::Sfx,
                AudioCategory::Voice => AssetImportKind::Voice,
            };
            items.push(PlannedItem {
                priority: 3,
                kind,
                path,
                is_descriptor: false,
            });
        } else if has_extension_in(&path, VIDEO_EXTENSIONS) {
            items.push(PlannedItem {
                priority: 3,
                kind: AssetImportKind::Movie,
                path,
                is_descriptor: false,
            });
        } else if has_extension_in(&path, FONT_EXTENSIONS) {
            items.push(PlannedItem {
                priority: 3,
                kind: AssetImportKind::Font,
                path,
                is_descriptor: false,
            });
        } else if has_extension_in(&path, MODEL_3D_EXTENSIONS) {
            items.push(PlannedItem {
                priority: 3,
                kind: AssetImportKind::Model3d,
                path,
                is_descriptor: false,
            });
        } else if has_extension_in(&path, &["psd"]) {
            items.push(PlannedItem {
                priority: 4,
                kind: AssetImportKind::Psd,
                path,
                is_descriptor: false,
            });
        } else {
            skipped_files += 1;
        }
    }

    if let Some(wanted) = filter_kind {
        let before = items.len();
        items.retain(|item| item.kind == wanted);
        skipped_files += before - items.len();
    }

    items.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.path.cmp(&b.path)));

    let mut ctx = BatchImportContext::new(target_assets_root);
    let mut report = BatchImportReport {
        skipped_files,
        ..Default::default()
    };
    let mut written_set = BTreeSet::<String>::new();
    let total = items.len();

    for (idx, item) in items.iter().enumerate() {
        let label = item
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("asset");
        on_progress(idx, total, label);

        let rel_dir_from_folder = item
            .path
            .parent()
            .and_then(|p| p.strip_prefix(source_folder).ok())
            .map(path_to_forward_slashes)
            .filter(|s| !s.is_empty());

        let result = match item.kind {
            AssetImportKind::Texture => {
                let target_subdir = if item.is_descriptor {
                    if detect_source_subdir(&item.path, &[ctx.target_dirs.textures.as_str(), "textures"]).is_some() {
                        None
                    } else {
                        rel_dir_from_folder
                    }
                } else if detect_source_subdir(&item.path, &[ctx.target_dirs.textures.as_str(), "textures"]).is_some() {
                    None
                } else {
                    rel_dir_from_folder.map(|sub| {
                        let base = options.default_texture_category.default_subdir();
                        if base.is_empty() {
                            sub
                        } else {
                            format!("{base}/{sub}")
                        }
                    })
                };
                let opts = TextureImportOptions {
                    category: options.default_texture_category,
                    target_subdir,
                    custom_id: None,
                };
                import_texture_with_ctx(&mut ctx, &item.path, &opts)
            }
            AssetImportKind::Character => import_character_bundle_with_ctx(&mut ctx, &item.path, false),
            AssetImportKind::Music | AssetImportKind::Sfx | AssetImportKind::Voice => {
                let category = match item.kind {
                    AssetImportKind::Music => AudioCategory::Music,
                    AssetImportKind::Sfx => AudioCategory::Sfx,
                    AssetImportKind::Voice => AudioCategory::Voice,
                    _ => unreachable!(),
                };
                let target_subdir = if detect_source_audio_subdir(&item.path, category).is_some() {
                    None
                } else {
                    rel_dir_from_folder
                };
                let opts = AudioImportOptions {
                    category: Some(category),
                    target_subdir,
                    custom_id: None,
                };
                import_audio_with_dirs(
                    target_assets_root,
                    ctx.target_dirs(),
                    &item.path,
                    &opts,
                )
            }
            AssetImportKind::Movie => {
                let explicit_subdir = if detect_source_subdir(
                    &item.path,
                    &[ctx.target_dirs.movies.as_str(), "movies"],
                )
                .is_some()
                {
                    None
                } else {
                    rel_dir_from_folder
                };
                import_movie_with_dirs(
                    target_assets_root,
                    ctx.target_dirs(),
                    &item.path,
                    explicit_subdir.as_deref(),
                )
            }
            AssetImportKind::Font => import_font(target_assets_root, &item.path),
            AssetImportKind::Model3d => {
                let explicit_subdir = if detect_source_subdir(
                    &item.path,
                    &[ctx.target_dirs.models.as_str(), "models"],
                )
                .is_some()
                {
                    None
                } else {
                    rel_dir_from_folder
                };
                import_gltf_model(target_assets_root, &item.path, explicit_subdir.as_deref())
            }
            AssetImportKind::Psd => {
                let as_char = options.import_psd_as_character || infer_psd_as_character(&item.path);
                import_psd(target_assets_root, &item.path, as_char)
            }
            AssetImportKind::Localization => import_localization_csv(target_assets_root, &item.path),
            AssetImportKind::Icon => {
                if options.patch_settings_on_disk {
                    import_project_icon(target_assets_root, &item.path)
                } else {
                    copy_project_icon_file(target_assets_root, &item.path)
                }
            }
        };

        match result {
            Ok(rep) => {
                if rep.kind == AssetImportKind::Icon
                    && let Some(first_id) = rep.asset_ids.first()
                {
                    report.imported_icon = Some(first_id.clone());
                }
                report.imported_files += 1;
                *report
                    .counts_by_kind
                    .entry(rep.kind.label().to_string())
                    .or_insert(0) += 1;
                for f in rep.written_files {
                    written_set.insert(f);
                }
                report.warnings.extend(rep.warnings);
            }
            Err(err) => {
                report.errors.push(err);
            }
        }
    }

    on_progress(total, total, "Done");
    report.written_files = written_set.into_iter().collect();
    Ok(report)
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

fn infer_psd_as_character(source_file: &Path) -> bool {
    for ancestor in source_file.ancestors().skip(1).take(6) {
        if let Some(name) = ancestor.file_name().and_then(|s| s.to_str())
            && matches!(name.to_ascii_lowercase().as_str(), "characters" | "char" | "chars")
        {
            return true;
        }
    }
    false
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            let lower = name_str.to_ascii_lowercase();
            if matches!(lower.as_str(), "temp" | "build" | "node_modules" | "target") {
                continue;
            }
            collect_files_recursive(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn collect_descriptor_referenced_media(desc_path: &Path, out: &mut HashSet<PathBuf>) {
    let Some(fname) = desc_path.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    let lower = fname.to_ascii_lowercase();
    let is_desc = lower.ends_with(".texture.hson")
        || lower.ends_with(".char.hson")
        || lower.ends_with(".music.hson")
        || lower.ends_with(".sfx.hson")
        || lower.ends_with(".voice.hson")
        || lower.ends_with(".voices.hson")
        || lower.ends_with(".movie.hson")
        || lower.ends_with(".font.hson")
        || lower.ends_with(".gltf");
    if !is_desc {
        return;
    }
    let Some(parent) = desc_path.parent() else {
        return;
    };
    if lower.ends_with(".gltf") {
        if let Ok(raw_json) = fs::read_to_string(desc_path)
            && let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&raw_json)
        {
            for key in ["buffers", "images"] {
                if let Some(arr) = json_val.get(key).and_then(serde_json::Value::as_array) {
                    for item in arr {
                        if let Some(uri) = item.get("uri").and_then(serde_json::Value::as_str) {
                            let t = uri.trim();
                            if !t.is_empty() && !t.starts_with("data:") && !t.contains("://") {
                                out.insert(normalize_lexical(&parent.join(t)));
                            }
                        }
                    }
                }
            }
        }
        return;
    }
    let Ok(raw) = fs::read_to_string(desc_path) else {
        return;
    };
    let Ok(map) = hson::from_str::<HsonMap>(&raw) else {
        return;
    };

    let mut push_rel = |rel: &str| {
        out.insert(normalize_lexical(&parent.join(rel)));
    };

    if lower.ends_with(".texture.hson") {
        if let Some(img) = map_str(&map, "image") {
            push_rel(&img);
        }
        if let Some(HsonValue::Array(layers)) = map.get("layers") {
            for layer in layers {
                if let HsonValue::Map(lm) = layer
                    && let Some(img) = map_str(lm, "image")
                {
                    push_rel(&img);
                }
            }
        }
    } else if lower.ends_with(".char.hson") {
        if let Some(HsonValue::Map(parts)) = map.get("parts") {
            for part_val in parts.values() {
                if let HsonValue::Map(pm) = part_val
                    && let Some(rel) = map_str(pm, "path")
                {
                    push_rel(&rel);
                }
            }
        }
        let source_root = detect_source_project_root(desc_path).map(|(r, _)| r);
        for aux in collect_character_aux_asset_paths(&map) {
            out.insert(normalize_lexical(&parent.join(&aux)));
            if let Some(ref root) = source_root {
                out.insert(normalize_lexical(&root.join(&aux)));
            }
        }
    } else if lower.ends_with(".music.hson")
        || lower.ends_with(".sfx.hson")
        || lower.ends_with(".voice.hson")
        || lower.ends_with(".voices.hson")
    {
        if let Some(a) = map_str(&map, "audio") {
            push_rel(&a);
        }
        if let Some(p) = map_str(&map, "prelude") {
            push_rel(&p);
        }
        if let Some(HsonValue::Array(voices)) = map.get("voices") {
            for entry in voices {
                if let HsonValue::Map(vm) = entry
                    && let Some(f) = map_str(vm, "file")
                {
                    push_rel(&f);
                }
            }
        }
    } else if lower.ends_with(".movie.hson") {
        if let Some(v) = map_str(&map, "video") {
            push_rel(&v);
        }
    } else if lower.ends_with(".font.hson")
        && let Some(f) = map_str(&map, "font")
    {
        push_rel(&f);
    }
}

/// Losslessly replaces or inserts a top-level string field (e.g. `icon: "icon.png"`) in
/// `settings.hson` via `hiraku_hson::parse_spanned`, preserving same-line sibling keys
/// (`icon: "old.png", name: "Keep", // 重要`), standalone/inline comments, CRLF line endings,
/// tuple syntax, symbols, and trailing commas byte-for-byte.
fn patch_settings_top_level_string(source: &str, key: &str, raw_value: &str) -> String {
    fn format_hson_string_lit(
        value: &str,
        preferred_style: Option<hson::HsonStringStyle>,
    ) -> String {
        if preferred_style == Some(hson::HsonStringStyle::SingleQuoted)
            && !value.contains(['\'', '\\', '\n', '\r', '\t'])
        {
            return format!("'{value}'");
        }
        format!("\"{}\"", escape_hson_str(value))
    }

    fn format_hson_ident_or_quoted_key(key: &str) -> String {
        let is_ident = {
            let mut chars = key.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !matches!(key, "true" | "false" | "null")
        };
        if is_ident {
            key.to_string()
        } else {
            format!("\"{}\"", escape_hson_str(key))
        }
    }

    fn line_indent_at(source: &str, offset: usize) -> String {
        let clamped = offset.min(source.len());
        let line_start = source[..clamped].rfind('\n').map_or(0, |pos| pos + 1);
        source[line_start..clamped]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    }

    fn end_of_line_before_nl(source: &str, from: usize, limit: usize) -> usize {
        let bytes = source.as_bytes();
        let mut pos = from.min(bytes.len());
        let lim = limit.min(bytes.len());
        while pos < lim && !matches!(bytes[pos], b'\r' | b'\n') {
            pos += 1;
        }
        pos
    }

    let nl = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };

    if let Ok(spanned) = hson::parse_spanned(source)
        && let Some(root_map) = spanned.as_map()
    {
        if let Some(entry) = root_map.get(key) {
            let existing_style = match &entry.value.kind {
                hson::SpannedHsonKind::String { style, .. } => Some(*style),
                _ => None,
            };
            let lit = format_hson_string_lit(raw_value, existing_style);
            let candidate = format!(
                "{}{}{}",
                &source[..entry.value_span.start],
                lit,
                &source[entry.value_span.end..],
            );
            if hson::parse_spanned(&candidate).is_ok() {
                return candidate;
            }
        } else {
            let formatted_key = format_hson_ident_or_quoted_key(key);
            let lit = format_hson_string_lit(raw_value, None);
            let is_multiline =
                source[root_map.open_brace_span.end..root_map.close_brace_span.start]
                    .contains('\n');

            let candidate = if root_map.entries.is_empty() {
                let has_inner_comments = spanned.comments.iter().any(|c| {
                    c.span.start >= root_map.inner_span.start
                        && c.span.end <= root_map.inner_span.end
                });
                let parent_indent = line_indent_at(source, root_map.span.start);
                let entry_indent = format!("{parent_indent}    ");
                if has_inner_comments {
                    if is_multiline {
                        let before_close =
                            &source[root_map.open_brace_span.end..root_map.close_brace_span.start];
                        if before_close.trim_end_matches([' ', '\t']).ends_with('\n') {
                            let close_indent_start = root_map.close_brace_span.start
                                - line_indent_at(source, root_map.close_brace_span.start).len();
                            format!(
                                "{}{entry_indent}{formatted_key}: {lit},{nl}{}",
                                &source[..close_indent_start],
                                &source[close_indent_start..],
                            )
                        } else {
                            format!(
                                "{}{nl}{entry_indent}{formatted_key}: {lit},{nl}{parent_indent}{}",
                                &source[..root_map.close_brace_span.start],
                                &source[root_map.close_brace_span.start..],
                            )
                        }
                    } else {
                        format!(
                            "{} {formatted_key}: {lit} {}",
                            &source[..root_map.close_brace_span.start],
                            &source[root_map.close_brace_span.start..],
                        )
                    }
                } else if is_multiline {
                    format!(
                        "{}{nl}{entry_indent}{formatted_key}: {lit},{nl}{parent_indent}{}",
                        &source[..root_map.inner_span.start],
                        &source[root_map.inner_span.end..],
                    )
                } else {
                    format!(
                        "{} {formatted_key}: {lit} {}",
                        &source[..root_map.inner_span.start],
                        &source[root_map.inner_span.end..],
                    )
                }
            } else if let Some((_, last_entry)) = root_map.entries.last() {
                let any_trailing_comma = root_map
                    .entries
                    .values()
                    .any(|e| e.trailing_comma_span.is_some());
                if is_multiline {
                    let entry_indent = root_map
                        .entries
                        .first()
                        .map(|(_, first)| line_indent_at(source, first.entry_span.start))
                        .filter(|ind| !ind.is_empty())
                        .unwrap_or_else(|| {
                            format!("{}    ", line_indent_at(source, root_map.span.start))
                        });
                    let trailing = if any_trailing_comma { "," } else { "" };
                    let line_end = end_of_line_before_nl(
                        source,
                        last_entry.entry_span.end,
                        root_map.close_brace_span.start,
                    );
                    if last_entry.trailing_comma_span.is_none() {
                        // Insert `,` directly after `last_entry.value_span.end` (before any
                        // same-line trailing `//` comment!) and the new line after `line_end`.
                        format!(
                            "{},{}{nl}{entry_indent}{formatted_key}: {lit}{trailing}{}",
                            &source[..last_entry.value_span.end],
                            &source[last_entry.value_span.end..line_end],
                            &source[line_end..],
                        )
                    } else {
                        format!(
                            "{}{nl}{entry_indent}{formatted_key}: {lit}{trailing}{}",
                            &source[..line_end],
                            &source[line_end..],
                        )
                    }
                } else if last_entry.trailing_comma_span.is_some() {
                    format!(
                        "{} {formatted_key}: {lit},{}",
                        &source[..last_entry.entry_span.end],
                        &source[last_entry.entry_span.end..],
                    )
                } else {
                    format!(
                        "{}, {formatted_key}: {lit}{}",
                        &source[..last_entry.value_span.end],
                        &source[last_entry.value_span.end..],
                    )
                }
            } else {
                source.to_string()
            };

            if hson::parse_spanned(&candidate).is_ok() {
                return candidate;
            }
        }
    }

    let formatted_key = format_hson_ident_or_quoted_key(key);
    let lit = format_hson_string_lit(raw_value, None);
    if let Some(pos) = source.rfind('}') {
        let before = source[..pos].trim_end();
        let needs_comma = !before.ends_with('{') && !before.ends_with(',');
        let comma = if needs_comma { "," } else { "" };
        let after = &source[pos..];
        format!("{before}{comma}{nl}    {formatted_key}: {lit},{nl}{after}")
    } else {
        format!(".{{{nl}    {formatted_key}: {lit},{nl}}}{nl}")
    }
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

    #[test]
    fn import_movie_respects_movies_dir_and_preserves_extra_descriptor_fields() {
        let tmp = unique_temp_dir("movie_dir");
        let ws = scaffold_new_project(&tmp, "MovieDirProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");
        fs::write(
            assets.join("settings.hson"),
            ".{\n    name: \"MovieDirProj\",\n    canvasSize: (1920, 1080),\n    startup: \"startup.hks\",\n    moviesDir: \"custom_movies\",\n}\n",
        )
        .unwrap();

        let src_movies = tmp.join("pack/movies/openings");
        fs::create_dir_all(&src_movies).unwrap();
        fs::write(src_movies.join("opening.webm"), b"fake-webm-bytes").unwrap();
        let src_desc = src_movies.join("opening.movie.hson");
        fs::write(
            &src_desc,
            ".{\n    name: \"movie/opening\",\n    video: \"opening.webm\",\n    layout: \"vertical\",\n}\n",
        )
        .unwrap();

        let report = import_asset_auto(&assets, &src_desc).expect("auto movie import");
        assert_eq!(report.kind, AssetImportKind::Movie);
        assert_eq!(report.asset_ids, vec!["movie/opening"]);
        let dest_desc = assets.join("custom_movies/openings/opening.movie.hson");
        assert!(dest_desc.is_file());
        assert!(assets.join("custom_movies/openings/opening.webm").is_file());
        let written = fs::read_to_string(&dest_desc).unwrap();
        assert!(written.contains("layout: \"vertical\""), "{written}");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn import_localization_csv_and_project_icon_update_project_root_and_settings() {
        let tmp = unique_temp_dir("loc_icon");
        let ws = scaffold_new_project(&tmp, "LocIconProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");

        let src_csv = tmp.join("strings.csv");
        fs::write(&src_csv, "id,ja,en\ngreeting,こんにちは,Hello\n").unwrap();
        let csv_report = import_asset_auto(&assets, &src_csv).expect("auto csv import");
        assert_eq!(csv_report.kind, AssetImportKind::Localization);
        assert_eq!(csv_report.asset_ids, vec!["localization.csv"]);
        assert!(assets.join("localization.csv").is_file());
        assert!(
            fs::read_to_string(assets.join("localization.csv"))
                .unwrap()
                .contains("greeting")
        );

        let src_icon = tmp.join("app_icon.png");
        fs::write(&src_icon, TINY_PNG).unwrap();
        let icon_report = import_project_icon(&assets, &src_icon).expect("icon import");
        assert_eq!(icon_report.kind, AssetImportKind::Icon);
        assert_eq!(icon_report.asset_ids, vec!["app_icon.png"]);
        assert!(assets.join("app_icon.png").is_file());
        let settings_text = fs::read_to_string(assets.join("settings.hson")).unwrap();
        assert!(
            settings_text.contains("icon: \"app_icon.png\""),
            "settings.hson should contain updated icon field: {settings_text}"
        );
        // Ensure settings.hson remains valid HSON after patching.
        let parsed = hson::from_str::<HsonMap>(&settings_text).expect("valid settings.hson");
        assert_eq!(map_str(&parsed, "icon").as_deref(), Some("app_icon.png"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn batch_import_context_caches_source_texture_index_across_characters() {
        let tmp = unique_temp_dir("batch_ctx");
        let ws = scaffold_new_project(&tmp, "BatchCtxProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        let src = tmp.join("src_pack");
        fs::create_dir_all(src.join("characters")).unwrap();
        fs::create_dir_all(src.join("textures/characters")).unwrap();
        fs::write(
            src.join("settings.hson"),
            ".{ texturesDir: \"textures\", charactersDir: \"characters\" }\n",
        )
        .unwrap();
        fs::write(src.join("textures/characters/SharedAtlas.png"), TINY_PNG).unwrap();
        fs::write(
            src.join("textures/characters/shared.texture.hson"),
            ".{\n    image: \"SharedAtlas.png\",\n    regions: .{\n        \"shared/a_body\": (0, 0, 1, 1),\n        \"shared/b_body\": (0, 0, 1, 1),\n        \"shared/c_body\": (0, 0, 1, 1),\n    },\n}\n",
        )
        .unwrap();

        let mut char_paths = Vec::new();
        for (id, tex) in [
            ("actor_a", "shared/a_body"),
            ("actor_b", "shared/b_body"),
            ("actor_c", "shared/c_body"),
        ] {
            let p = src.join(format!("characters/{id}.char.hson"));
            fs::write(
                &p,
                format!(
                    ".{{\n    name: \"{id}\",\n    parts: .{{ \"body\": .{{ texture: \"{tex}\", offset: (0, 0), layer: 1 }} }},\n    expressions: .{{ \"Default\": .{{ parts: [\"body\"] }} }},\n}}\n"
                ),
            )
            .unwrap();
            char_paths.push(p);
        }

        let mut ctx = BatchImportContext::new(&target_assets);
        for p in &char_paths {
            let rep = import_character_bundle_with_ctx(&mut ctx, p, false).expect("batch char");
            assert_eq!(rep.kind, AssetImportKind::Character);
        }
        assert_eq!(
            ctx.source_index_builds, 1,
            "source texture descriptor index should be built exactly once for the whole batch"
        );

        let catalog = hiraku_engine::authoring::project_asset_catalog(&target_assets);
        assert_eq!(catalog.characters.len(), 3);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn import_folder_recursive_imports_mixed_pack_without_duplicating_referenced_media() {
        let tmp = unique_temp_dir("folder_recursive");
        let ws = scaffold_new_project(&tmp, "FolderRecProj", (1920, 1080)).unwrap();
        let target_assets = ws.join("project");

        let pack = tmp.join("asset_pack");
        fs::create_dir_all(pack.join("textures/backgrounds")).unwrap();
        fs::create_dir_all(pack.join("textures/characters")).unwrap();
        fs::create_dir_all(pack.join("characters")).unwrap();
        fs::create_dir_all(pack.join("bgm")).unwrap();
        fs::create_dir_all(pack.join("voice/ch01")).unwrap();
        fs::create_dir_all(pack.join("movies")).unwrap();
        fs::create_dir_all(pack.join("fonts")).unwrap();
        fs::write(
            pack.join("settings.hson"),
            ".{ texturesDir: \"textures\", charactersDir: \"characters\", bgmDir: \"bgm\", voiceDir: \"voice\", moviesDir: \"movies\" }\n",
        )
        .unwrap();

        // 1. Descriptor texture + its PNG (PNG must NOT get a duplicate auto descriptor).
        fs::write(pack.join("textures/backgrounds/plaza.png"), TINY_PNG).unwrap();
        fs::write(
            pack.join("textures/backgrounds/plaza.texture.hson"),
            ".{ name: \"bg/plaza\", image: \"plaza.png\" }\n",
        )
        .unwrap();

        // 2. Character + atlas texture.
        fs::write(pack.join("textures/characters/HeroAtlas.png"), TINY_PNG).unwrap();
        fs::write(
            pack.join("textures/characters/hero.texture.hson"),
            ".{ image: \"HeroAtlas.png\", regions: .{ \"hero/base\": (0, 0, 1, 1) } }\n",
        )
        .unwrap();
        fs::write(
            pack.join("characters/Hero.char.hson"),
            ".{ name: \"hero\", parts: .{ \"base\": .{ texture: \"hero/base\", offset: (0, 0), layer: 1 } }, expressions: .{ \"Default\": .{ parts: [\"base\"] } } }\n",
        )
        .unwrap();

        // 3. Music + Voice collection.
        fs::write(pack.join("bgm/main.ogg"), b"ogg").unwrap();
        fs::write(
            pack.join("bgm/main.music.hson"),
            ".{ name: \"bgm/main\", audio: \"main.ogg\" }\n",
        )
        .unwrap();
        fs::write(pack.join("voice/ch01/v001.ogg"), b"vogg").unwrap();
        fs::write(
            pack.join("voice/ch01/ep1.voices.hson"),
            ".{ voices: [ .{ name: \"voice/ep1_001\", file: \"v001.ogg\" } ] }\n",
        )
        .unwrap();

        // 4. Movie with `layout: "vertical"`.
        fs::write(pack.join("movies/op.webm"), b"webm").unwrap();
        fs::write(
            pack.join("movies/op.movie.hson"),
            ".{ name: \"movie/op\", video: \"op.webm\", layout: \"vertical\" }\n",
        )
        .unwrap();

        // 5. Font descriptor + TTF.
        fs::write(pack.join("fonts/Body.ttf"), b"ttf").unwrap();
        fs::write(
            pack.join("fonts/body.font.hson"),
            ".{ font: \"Body.ttf\" }\n",
        )
        .unwrap();

        // 6. Localization CSV + root icon.
        fs::write(pack.join("localization.csv"), "id,en\nhi,Hello\n").unwrap();
        fs::write(pack.join("icon.png"), TINY_PNG).unwrap();

        let report = import_folder_recursive(
            &target_assets,
            &pack,
            None,
            &FolderImportOptions::default(),
        )
        .expect("recursive folder import should succeed");

        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.counts_by_kind.get("texture"), Some(&2));
        assert_eq!(report.counts_by_kind.get("character"), Some(&1));
        assert_eq!(report.counts_by_kind.get("music"), Some(&1));
        assert_eq!(report.counts_by_kind.get("voice"), Some(&1));
        assert_eq!(report.counts_by_kind.get("movie"), Some(&1));
        assert_eq!(report.counts_by_kind.get("font"), Some(&1));
        assert_eq!(report.counts_by_kind.get("localization"), Some(&1));
        assert_eq!(report.counts_by_kind.get("icon"), Some(&1));

        assert!(target_assets.join("localization.csv").is_file());
        assert!(target_assets.join("icon.png").is_file());
        assert!(
            fs::read_to_string(target_assets.join("movies/op.movie.hson"))
                .unwrap()
                .contains("layout: \"vertical\"")
        );

        let catalog = hiraku_engine::authoring::project_asset_catalog(&target_assets);
        assert!(catalog.textures.iter().any(|t| t.id == "bg/plaza"));
        assert!(catalog.characters.iter().any(|c| c.id == "hero"));
        assert!(catalog.music.iter().any(|m| m.id == "bgm/main"));
        assert!(catalog.voices.iter().any(|v| v.id == "voice/ep1_001"));
        assert!(catalog.movies.iter().any(|m| m.id == "movie/op"));

        // Filtered folder import test: only Voice files.
        let ws2 = scaffold_new_project(&tmp, "FilteredVoiceProj", (1920, 1080)).unwrap();
        let filtered = import_folder_recursive(
            &ws2.join("project"),
            &pack,
            Some(AssetImportKind::Voice),
            &FolderImportOptions::default(),
        )
        .expect("filtered voice folder import");
        assert_eq!(filtered.imported_files, 1);
        assert_eq!(filtered.counts_by_kind.get("voice"), Some(&1));
        assert!(!ws2.join("project/localization.csv").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn import_raw_alpha_matte_movie_emits_vertical_layout_and_toggles_cleanly() {
        let tmp = unique_temp_dir("alpha_matte_movie_layout");
        let ws = scaffold_new_project(&tmp, "AlphaMovieProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");

        let src_dir = tmp.join("source/movies/fx");
        fs::create_dir_all(&src_dir).unwrap();
        let webma = src_dir.join("bubbles.webma");
        let webm = src_dir.join("opening.webm");
        fs::write(&webma, b"stub-webma").unwrap();
        fs::write(&webm, b"stub-webm").unwrap();

        let alpha_report = import_movie(&assets, &webma).expect("import webma");
        let alpha_id = alpha_report.asset_ids[0].clone();
        assert_eq!(alpha_id, "movie/fx/bubbles");
        let alpha_desc = fs::read_to_string(assets.join("movies/fx/bubbles.movie.hson")).unwrap();
        assert!(alpha_desc.contains("layout: \"vertical\""), "got: {alpha_desc}");
        assert_eq!(
            find_movie_alpha_layout(&assets, &alpha_id).as_deref(),
            Some("vertical")
        );

        let toggled = toggle_movie_alpha_layout(&assets, &alpha_id).expect("toggle to horizontal");
        assert_eq!(toggled, "horizontal");
        assert_eq!(
            find_movie_alpha_layout(&assets, &alpha_id).as_deref(),
            Some("horizontal")
        );
        let toggled_back = toggle_movie_alpha_layout(&assets, &alpha_id).expect("toggle back");
        assert_eq!(toggled_back, "vertical");

        let plain_report = import_movie(&assets, &webm).expect("import webm");
        assert_eq!(plain_report.asset_ids[0], "movie/fx/opening");
        let plain_desc = fs::read_to_string(assets.join("movies/fx/opening.movie.hson")).unwrap();
        assert!(!plain_desc.contains("layout:"), "plain webm should omit layout: {plain_desc}");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn imports_gltf_models_with_sidecars_and_character_video_clips() {
        let tmp = unique_temp_dir("gltf_and_char_video");
        let ws = scaffold_new_project(&tmp, "MultiActorAssets", (1920, 1080)).unwrap();
        let assets = ws.join("project");

        let src_dir = tmp.join("external_assets");
        fs::create_dir_all(&src_dir).unwrap();

        // 1. Standalone .glb
        let glb_src = src_dir.join("hero_rig.glb");
        fs::write(&glb_src, b"glTF\x02\x00\x00\x00\x0C\x00\x00\x00").unwrap();
        let glb_rep = import_gltf_model(&assets, &glb_src, None).expect("import glb");
        assert_eq!(glb_rep.kind, AssetImportKind::Model3d);
        assert_eq!(glb_rep.asset_ids, vec!["models/hero_rig.glb"]);
        assert!(assets.join("models/hero_rig.glb").is_file());

        // 2. .gltf with external .bin buffer and .png texture sidecar
        let gltf_src = src_dir.join("npc.gltf");
        fs::write(src_dir.join("npc.bin"), [10u8, 20, 30, 40]).unwrap();
        fs::write(src_dir.join("npc_albedo.png"), TINY_PNG).unwrap();
        fs::write(
            &gltf_src,
            r#"{"asset":{"version":"2.0"},"buffers":[{"uri":"npc.bin","byteLength":4}],"images":[{"uri":"npc_albedo.png"}]}"#,
        )
        .unwrap();
        let gltf_rep = import_gltf_model(&assets, &gltf_src, Some("cast")).expect("import gltf");
        assert_eq!(gltf_rep.asset_ids, vec!["models/cast/npc.gltf"]);
        assert!(assets.join("models/cast/npc.gltf").is_file());
        assert!(assets.join("models/cast/npc.bin").is_file());
        assert!(assets.join("models/cast/npc_albedo.png").is_file());

        let models = list_project_gltf_models(&assets);
        assert_eq!(
            models,
            vec![
                "models/cast/npc.gltf".to_string(),
                "models/hero_rig.glb".to_string()
            ]
        );

        // 3. Character video clip import
        let clip_src = src_dir.join("idle_loop.webm");
        fs::write(&clip_src, b"stub-webm-clip").unwrap();
        let clip_rep =
            import_character_video_clip(&assets, &clip_src, Some("Hero")).expect("import clip");
        assert_eq!(clip_rep.asset_ids, vec!["movies/actors/hero/idle_loop.webm"]);
        assert!(assets.join("movies/actors/hero/idle_loop.webm").is_file());
        assert!(
            !assets.join("movies/actors/hero/idle_loop.movie.hson").exists(),
            "character video clips must not pollute standalone movie catalog descriptors"
        );
        let clips = list_project_video_clips(&assets);
        assert_eq!(clips, vec!["movies/actors/hero/idle_loop.webm".to_string()]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn copy_project_icon_file_leaves_disk_settings_untouched_and_cli_icon_patch_is_lossless() {
        let tmp = unique_temp_dir("lossless_icon_patch");
        let ws = scaffold_new_project(&tmp, "IconLosslessProj", (1920, 1080)).unwrap();
        let assets = ws.join("project");
        let settings_path = assets.join("settings.hson");

        let handcrafted = ".{\r\n    icon: \"old.png\", name: \"Keep\", // 重要\r\n}\r\n";
        fs::write(&settings_path, handcrafted).unwrap();

        let src_icon = tmp.join("new_icon.png");
        fs::write(&src_icon, TINY_PNG).unwrap();

        // 1. Live worker helper `copy_project_icon_file` copies ONLY the image file and NEVER
        //    reads or mutates `settings.hson` on disk!
        let copy_rep =
            copy_project_icon_file(&assets, &src_icon).expect("copy_project_icon_file");
        assert_eq!(copy_rep.kind, AssetImportKind::Icon);
        assert_eq!(copy_rep.asset_ids, vec!["new_icon.png"]);
        assert_eq!(copy_rep.written_files, vec!["new_icon.png"]);
        assert!(assets.join("new_icon.png").is_file());
        assert_eq!(
            fs::read_to_string(&settings_path).unwrap(),
            handcrafted,
            "copy_project_icon_file must never touch settings.hson on disk"
        );

        // 2. Headless CLI `import_project_icon` patches `settings.hson` losslessly via
        //    `hiraku_hson::parse_spanned`, preserving same-line `name: "Keep"`, `// 重要`, and CRLF!
        let cli_src_icon = tmp.join("cli_icon.png");
        fs::write(&cli_src_icon, TINY_PNG).unwrap();
        let cli_rep = import_project_icon(&assets, &cli_src_icon).expect("import_project_icon");
        assert_eq!(cli_rep.asset_ids, vec!["cli_icon.png"]);
        assert_eq!(
            fs::read_to_string(&settings_path).unwrap(),
            ".{\r\n    icon: \"cli_icon.png\", name: \"Keep\", // 重要\r\n}\r\n",
            "CLI icon import must preserve same-line sibling fields, Chinese comments, and CRLF"
        );

        // 3. Absent `icon` insertion into a CRLF document without trailing comma before inline comment.
        let absent_icon = ".{\r\n    name: \"Keep\" // 重要\r\n}\r\n";
        let inserted = patch_settings_top_level_string(absent_icon, "icon", "added.png");
        assert_eq!(
            inserted,
            ".{\r\n    name: \"Keep\", // 重要\r\n    icon: \"added.png\"\r\n}\r\n"
        );
        let parsed = hson::from_str::<HsonMap>(&inserted).expect("valid HSON after insertion");
        assert_eq!(map_str(&parsed, "name").as_deref(), Some("Keep"));
        assert_eq!(map_str(&parsed, "icon").as_deref(), Some("added.png"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
