use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use bevy::{
    asset::io::{AssetReader, AssetReaderError, AssetSourceBuilder, PathStream, VecReader},
    prelude::*,
};
use event_listener::Event;
use futures_lite::stream;
use hiraku_hdp::{Archive, HdpError};
use thiserror::Error;

use crate::data::evaluate_hson_map;

mod platform;
mod localization;
pub(crate) mod settings;
#[cfg(target_os = "android")]
pub(crate) use platform::android_archive;
#[cfg(target_os = "android")]
pub use platform::{AndroidPickedPackage, open_android_hdp_picker, set_android_picker_handler};
#[cfg(not(target_os = "android"))]
pub(crate) use platform::DynamicAssetRoot;
pub(crate) use platform::register_asset_source as register_platform_asset_source;
pub(crate) use settings::LocalizationSettings;
use settings::{SettingsFile, ensure_empty_data_map, settings_from_data, take_data_string};

#[derive(Default)]
pub(crate) struct PresentationSettings {
    pub canvas_size: Option<[u32; 2]>,
    pub keyboard_focus: bool,
    pub gamepad_navigation: Option<crate::input::HirakuGamepadNavigation>,
    pub blend_space: settings::BlendSpace,
    pub rendering: settings::RenderingSettings,
}

pub(crate) const DEFAULT_ASSET_ROOT: &str = "assets";
pub(crate) const DEFAULT_SETTINGS_PATH: &str = "hdp://main.hdp/settings.hson";
pub(crate) const DEFAULT_STARTUP_SCRIPT: &str = "hdp://main.hdp/startup.hks";
pub(crate) const RESOURCE_ROOT_PREFIX: &str = "res:/";
pub(crate) const DEFAULT_RESOURCE_ROOT: &str = "hdp://main.hdp/";
pub(crate) const HDP_SOURCE_ID: &str = "hdp";
pub(crate) const DEFAULT_BGM_DIR: &str = "bgm";
pub(crate) const DEFAULT_SOUNDEFFECTS_DIR: &str = "soundeffects";
pub(crate) const DEFAULT_VOICE_DIR: &str = "voice";
pub(crate) const DEFAULT_MOVIES_DIR: &str = "movies";
pub(crate) const DEFAULT_CHARACTERS_DIR: &str = "characters";
pub(crate) const DEFAULT_FONTS_DIR: &str = "fonts";
pub(crate) const DEFAULT_TEXTURES_DIR: &str = "textures";
pub(crate) const DEFAULT_EFFECTS_DIR: &str = "effects";

pub(crate) fn workspace_base_path() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        bevy::android::ANDROID_APP
            .get()
            .expect("Android context must be initialized")
            .internal_data_path()
            .expect("Android internal data directory is unavailable")
    }

    #[cfg(not(target_os = "android"))]
    {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    }
}

/// Reads optional launcher metadata (`name`, `icon`, `id`) from `settings.hson` inside an archive.
pub fn read_hdp_metadata(archive: &Archive) -> settings::HdpMetadata {
    let Ok(bytes) = archive.read_file("settings.hson") else {
        return settings::HdpMetadata::default();
    };
    let Ok(source) = String::from_utf8(bytes) else {
        return settings::HdpMetadata::default();
    };
    settings::parse_metadata(&source)
}

/// Reads an icon file declared in `settings.hson` from an archive, returning `None` if absent.
pub fn read_hdp_icon(archive: &Archive, icon_path: &str) -> Option<Vec<u8>> {
    let normalized = normalize_relative_path(Path::new(icon_path))
        .to_string_lossy()
        .replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    archive.read_file(&normalized).ok()
}

#[derive(Resource, Clone)]
pub(crate) struct VfsResource(pub(crate) Arc<HdpVfs>);

/// Parsed archive published by Bevy's asynchronous `HdpArchiveLoader`.
#[derive(Debug)]
struct HdpArchiveState {
    archive: Arc<Archive>,
    archive_path: PathBuf,
    requested: Vec<AtomicBool>,
    available: Vec<Event>,
    failures: Vec<OnceLock<String>>,
}

#[derive(Resource, Clone, Debug, Default)]
pub(crate) struct HdpArchiveStore(Arc<arc_swap::ArcSwapOption<HdpArchiveState>>);

impl HdpArchiveStore {
    fn state(&self) -> Option<Arc<HdpArchiveState>> {
        self.0.load_full()
    }

    pub(crate) fn resident_bytes(&self) -> usize {
        self.0
            .load()
            .as_ref()
            .map_or(0, |state| state.archive.resident_bytes())
    }

    pub(crate) fn publish(
        &self,
        archive: Arc<Archive>,
        archive_path: PathBuf,
    ) -> Result<(), Arc<Archive>> {
        if self.0.load().is_some() {
            return Err(archive);
        }
        let volume_count = archive.index().volume_count as usize;
        let new_state = Arc::new(HdpArchiveState {
            archive: Arc::clone(&archive),
            archive_path,
            requested: (0..volume_count).map(|_| AtomicBool::new(false)).collect(),
            available: (0..volume_count).map(|_| Event::new()).collect(),
            failures: (0..volume_count).map(|_| OnceLock::new()).collect(),
        });
        if self
            .0
            .compare_and_swap(&None::<Arc<HdpArchiveState>>, Some(new_state))
            .is_some()
        {
            return Err(archive);
        }
        Ok(())
    }

    pub(crate) fn clear(&self) {
        if let Some(state) = self.0.swap(None) {
            for (volume, failure) in state.failures.iter().enumerate() {
                let _ = failure.set("HDP archive unloaded".to_string());
                if let Some(event) = state.available.get(volume) {
                    event.notify(usize::MAX);
                }
            }
        }
    }

    fn archive(&self) -> Option<Arc<Archive>> {
        self.0.load_full().map(|state| Arc::clone(&state.archive))
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.0.load().is_some()
    }

    pub(crate) fn requested_volumes(&self) -> Vec<(u32, PathBuf)> {
        let Some(state) = self.state() else {
            return Vec::new();
        };
        state
            .requested
            .iter()
            .enumerate()
            .filter(|(volume, requested)| {
                *volume != 0
                    && requested.load(Ordering::Acquire)
                    && !state.archive.is_volume_available(*volume as u32)
            })
            .map(|(volume, _)| {
                let mut path = state.archive_path.as_os_str().to_os_string();
                path.push(format!(".{volume:03}"));
                (volume as u32, PathBuf::from(path))
            })
            .collect()
    }

    pub(crate) fn provide_volume(&self, volume: u32, bytes: Arc<[u8]>) -> Result<(), HdpError> {
        let state = self.state().ok_or(HdpError::MissingVolume(volume))?;
        state.archive.provide_volume(volume, bytes)?;
        if let Some(event) = state.available.get(volume as usize) {
            event.notify(usize::MAX);
        }
        Ok(())
    }

    pub(crate) fn fail_volume(&self, volume: u32, message: String) {
        let Some(state) = self.state() else {
            return;
        };
        if let Some(failure) = state.failures.get(volume as usize) {
            let _ = failure.set(message);
        }
        if let Some(event) = state.available.get(volume as usize) {
            event.notify(usize::MAX);
        }
    }

    async fn wait_for_volume(&self, volume: u32) -> Result<(), VfsError> {
        let state = self
            .state()
            .ok_or_else(|| VfsError::NotFound("HDP archive".into()))?;
        let requested = state
            .requested
            .get(volume as usize)
            .ok_or(HdpError::MissingVolume(volume))?;
        let available = state
            .available
            .get(volume as usize)
            .ok_or(HdpError::MissingVolume(volume))?;
        loop {
            if state.archive.is_volume_available(volume) {
                return Ok(());
            }
            if let Some(message) = state.failures[volume as usize].get() {
                return Err(VfsError::Hdp(HdpError::InvalidFormat(format!(
                    "failed to load volume {volume}: {message}"
                ))));
            }
            let listener = available.listen();
            requested.store(true, Ordering::Release);
            if state.archive.is_volume_available(volume) {
                return Ok(());
            }
            if let Some(message) = state.failures[volume as usize].get() {
                return Err(VfsError::Hdp(HdpError::InvalidFormat(format!(
                    "failed to load volume {volume}: {message}"
                ))));
            }
            listener.await;
        }
    }
}

/// In-memory file overlay and path redirection table layered on top of [`HdpVfs`].
///
/// Lookup priority for project-relative paths:
/// 1. [`Self::deleted`] — hides the path from `exists`, `read_*`, and `list_files_*`
/// 2. [`Self::files`] — serves virtual/unsaved file contents directly from memory
/// 3. [`Self::redirects`] — redirects reads to an alternate host file path on disk
/// 4. underlying project directory or HDP archive
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VfsOverlay {
    pub files: BTreeMap<String, Vec<u8>>,
    pub redirects: BTreeMap<String, PathBuf>,
    pub deleted: BTreeSet<String>,
}

impl VfsOverlay {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.redirects.is_empty() && self.deleted.is_empty()
    }

    pub fn insert_bytes(&mut self, path: impl AsRef<str>, bytes: Vec<u8>) {
        let key = normalize_overlay_key(path.as_ref());
        if !key.is_empty() {
            self.deleted.remove(&key);
            self.redirects.remove(&key);
            self.files.insert(key, bytes);
        }
    }

    pub fn insert_text(&mut self, path: impl AsRef<str>, text: impl Into<String>) {
        self.insert_bytes(path, text.into().into_bytes());
    }

    pub fn redirect_file(&mut self, path: impl AsRef<str>, target: PathBuf) {
        let key = normalize_overlay_key(path.as_ref());
        if !key.is_empty() {
            self.deleted.remove(&key);
            self.files.remove(&key);
            self.redirects.insert(key, target);
        }
    }

    pub fn hide_path(&mut self, path: impl AsRef<str>) {
        let key = normalize_overlay_key(path.as_ref());
        if !key.is_empty() {
            self.files.remove(&key);
            self.redirects.remove(&key);
            self.deleted.insert(key);
        }
    }

    pub(crate) fn normalized(mut self) -> Self {
        let files = std::mem::take(&mut self.files)
            .into_iter()
            .filter_map(|(k, v)| {
                let norm = normalize_overlay_key(&k);
                (!norm.is_empty()).then_some((norm, v))
            })
            .collect();
        let redirects = std::mem::take(&mut self.redirects)
            .into_iter()
            .filter_map(|(k, v)| {
                let norm = normalize_overlay_key(&k);
                (!norm.is_empty()).then_some((norm, v))
            })
            .collect();
        let deleted = std::mem::take(&mut self.deleted)
            .into_iter()
            .filter_map(|k| {
                let norm = normalize_overlay_key(&k);
                (!norm.is_empty()).then_some(norm)
            })
            .collect();
        Self {
            files,
            redirects,
            deleted,
        }
    }
}

fn normalize_overlay_key(raw: &str) -> String {
    let cleaned = raw.trim().replace('\\', "/");
    let trimmed = cleaned.trim_start_matches('/');
    normalize_relative_path(Path::new(trimmed))
        .to_string_lossy()
        .replace('\\', "/")
}

fn overlay_key_matches_dir(key: &str, norm_dir: &str) -> bool {
    if norm_dir.is_empty() {
        return true;
    }
    key == norm_dir
        || key
            .strip_prefix(norm_dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Immutable point-in-time byte snapshot of `settings.hson`, `.hiraku/bytecode.bhson`, and all
/// `.hks` sources under a project/archive script root so settings resolution, dependency freshness
/// digests, and HKS/bundle compilation read the exact same bytes once per compile request.
#[derive(Clone, Debug, Default)]
pub(crate) struct VfsCompileSnapshot {
    pub(crate) root_prefix: String,
    pub(crate) settings_path: String,
    pub(crate) settings_bytes: Option<Arc<[u8]>>,
    pub(crate) bundle_path: String,
    pub(crate) bundle_bytes: Option<Arc<[u8]>>,
    pub(crate) hks_files: BTreeMap<String, Arc<[u8]>>,
}

impl VfsCompileSnapshot {
    /// Computes deterministic `blake3` digests over the exact snapshotted bytes without re-reading disk.
    pub(crate) fn source_digests(&self) -> BTreeMap<String, Option<[u8; 32]>> {
        let mut digests = BTreeMap::new();
        if !self.settings_path.is_empty() {
            let digest = self
                .settings_bytes
                .as_deref()
                .map(|b| *blake3::hash(b).as_bytes());
            digests.insert(self.settings_path.clone(), digest);
        }
        if let Some(bundle) = self.bundle_bytes.as_deref() {
            digests.insert(
                self.bundle_path.clone(),
                Some(*blake3::hash(bundle).as_bytes()),
            );
        }
        for (path, bytes) in &self.hks_files {
            digests.insert(path.clone(), Some(*blake3::hash(bytes).as_bytes()));
        }
        digests
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HdpVfs {
    root: PathBuf,
    settings_path: String,
    default_startup_script: String,
    archive_store: HdpArchiveStore,
    overlay: Arc<VfsOverlay>,
    pinned_settings: Option<Option<Arc<[u8]>>>,
    custom_modules: crate::script::custom_modules::CustomNativeModules,
    pub(crate) scripts: Arc<crate::script::project::ProjectCatalogs>,
}

#[derive(Debug, Error)]
pub(crate) enum VfsError {
    #[error("path not found: {0}")]
    NotFound(String),
    #[error("file `{path}` size ({size} bytes) exceeds maximum allowed {limit} bytes")]
    FileTooLarge {
        path: String,
        size: u64,
        limit: usize,
    },
    #[error("failed to read file: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to read HDP archive: {0}")]
    Hdp(#[from] HdpError),
    #[error("file is not valid UTF-8: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),
    #[error("failed to load settings data `{path}`: {message}")]
    SettingsData { path: String, message: String },
}

pub(crate) const MAX_VIDEO_ASSET_READ_BYTES: usize = 256 * 1024 * 1024; // 256 MiB
pub(crate) const MAX_ARCHIVE_STREAM_READ_BYTES: usize = 512 * 1024 * 1024; // 512 MiB

fn is_top_level_hdp_archive_or_volume(lower: &str) -> bool {
    if let Some((_, entry)) = split_hdp_asset_path(lower) {
        return entry.is_empty();
    }
    if lower.ends_with(".hdp") {
        return true;
    }
    if let Some((stem, ext)) = lower.rsplit_once('.')
        && stem.ends_with(".hdp")
        && ext.len() == 3
        && ext.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    false
}

/// Returns the hard maximum encoded byte size permitted when reading `path` through an
/// [`AssetReader`]. Unknown or arbitrary extensions remain strictly capped at
/// [`crate::texture::composite::MAX_ENCODED_LAYER_BYTES`] (never uncapped).
pub(crate) fn asset_byte_limit_for_path(path: &Path) -> usize {
    let lower = path.to_string_lossy().trim().to_ascii_lowercase();
    if lower.ends_with(".texture.hson") {
        return crate::texture::composite::MAX_DESCRIPTOR_BYTES;
    }
    if is_top_level_hdp_archive_or_volume(&lower) {
        return MAX_ARCHIVE_STREAM_READ_BYTES;
    }
    let ext = Path::new(&lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if matches!(
        ext,
        "mkv" | "webm" | "mkva" | "webma" | "mp4" | "mov" | "m4v"
    ) {
        return MAX_VIDEO_ASSET_READ_BYTES;
    }
    crate::texture::composite::MAX_ENCODED_LAYER_BYTES
}

/// Looks up a `settings.hson` override, deletion, or redirect inside `overlay` by reference
/// without cloning the overlay's multi-megabyte file map.
///
/// Returns:
/// - `None` when `overlay` has no entry matching `settings_key` (caller should read from disk).
/// - `Some(Ok(None))` when `settings_key` is hidden/deleted in `overlay` or redirected to a missing file.
/// - `Some(Ok(Some(bytes)))` when `settings_key` is overridden in memory or redirected to an existing file.
/// - `Some(Err(()))` when reading a redirected `settings_key` fails with a non-`NotFound` error.
pub(crate) fn lookup_overlay_settings_override(
    overlay: &VfsOverlay,
    settings_key: &str,
) -> Option<Result<Option<Arc<[u8]>>, ()>> {
    if overlay.is_empty() {
        return None;
    }
    let norm_target = normalize_overlay_key(settings_key);
    if norm_target.is_empty() {
        return None;
    }
    let file_name = Path::new(&norm_target)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&norm_target);
    let key_could_match = |raw: &str| -> bool {
        raw == norm_target
            || (raw.len() >= file_name.len()
                && raw.to_ascii_lowercase().contains(file_name)
                && normalize_overlay_key(raw) == norm_target)
    };

    if overlay.deleted.contains(&norm_target) || overlay.deleted.iter().any(|k| key_could_match(k))
    {
        return Some(Ok(None));
    }
    if let Some(bytes) = overlay.files.get(&norm_target) {
        return Some(Ok(Some(Arc::<[u8]>::from(bytes.as_slice()))));
    }
    if let Some((_, bytes)) = overlay.files.iter().find(|(k, _)| key_could_match(k)) {
        return Some(Ok(Some(Arc::<[u8]>::from(bytes.as_slice()))));
    }
    let redirect_target = overlay.redirects.get(&norm_target).or_else(|| {
        overlay
            .redirects
            .iter()
            .find(|(k, _)| key_could_match(k))
            .map(|(_, v)| v)
    });
    if let Some(target) = redirect_target {
        return Some(
            match platform::read_redirect_bounded(
                target,
                crate::texture::composite::MAX_DESCRIPTOR_BYTES,
            ) {
                Ok(bytes) => Ok(Some(Arc::<[u8]>::from(bytes))),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(_) => Err(()),
            },
        );
    }
    None
}

fn invalid_settings_data(path: &str, message: String) -> VfsError {
    VfsError::SettingsData {
        path: path.to_string(),
        message,
    }
}

impl HdpVfs {
    #[cfg(test)]
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self::new_with_config(root, DEFAULT_SETTINGS_PATH, DEFAULT_STARTUP_SCRIPT)
    }

    pub(crate) fn new_with_config(
        root: impl Into<PathBuf>,
        settings_path: impl Into<String>,
        default_startup_script: impl Into<String>,
    ) -> Self {
        Self {
            root: root.into(),
            settings_path: settings_path.into(),
            default_startup_script: default_startup_script.into(),
            archive_store: HdpArchiveStore::default(),
            overlay: Arc::default(),
            pinned_settings: None,
            custom_modules: Default::default(),
            scripts: Default::default(),
        }
    }

    pub(crate) fn new_with_config_and_store(
        root: impl Into<PathBuf>,
        settings_path: impl Into<String>,
        default_startup_script: impl Into<String>,
        archive_store: HdpArchiveStore,
    ) -> Self {
        Self {
            root: root.into(),
            settings_path: settings_path.into(),
            default_startup_script: default_startup_script.into(),
            archive_store,
            overlay: Arc::default(),
            pinned_settings: None,
            custom_modules: Default::default(),
            scripts: Default::default(),
        }
    }

    pub(crate) fn with_root(&self, root: PathBuf) -> Self {
        Self {
            root,
            settings_path: self.settings_path.clone(),
            default_startup_script: self.default_startup_script.clone(),
            archive_store: self.archive_store.clone(),
            overlay: Arc::default(),
            pinned_settings: None,
            custom_modules: self.custom_modules.clone(),
            scripts: Default::default(),
        }
    }

    pub(crate) fn with_overlay(&self, overlay: VfsOverlay) -> Self {
        Self {
            root: self.root.clone(),
            settings_path: self.settings_path.clone(),
            default_startup_script: self.default_startup_script.clone(),
            archive_store: self.archive_store.clone(),
            overlay: Arc::new(overlay.normalized()),
            pinned_settings: None,
            custom_modules: self.custom_modules.clone(),
            scripts: Default::default(),
        }
    }

    pub(crate) fn with_custom_modules(
        &self,
        custom_modules: crate::script::custom_modules::CustomNativeModules,
    ) -> Self {
        Self {
            root: self.root.clone(),
            settings_path: self.settings_path.clone(),
            default_startup_script: self.default_startup_script.clone(),
            archive_store: self.archive_store.clone(),
            overlay: Arc::clone(&self.overlay),
            pinned_settings: self.pinned_settings.clone(),
            custom_modules,
            scripts: Default::default(),
        }
    }

    pub(crate) fn custom_modules(&self) -> &crate::script::custom_modules::CustomNativeModules {
        &self.custom_modules
    }

    /// Returns a shallow clone pinning `self.settings_path` reads to `settings_bytes` during a
    /// single-snapshot compile pass, sharing `self.scripts` (`ProjectCatalogs`).
    pub(crate) fn with_pinned_settings_bytes(&self, settings_bytes: Option<Arc<[u8]>>) -> Self {
        Self {
            root: self.root.clone(),
            settings_path: self.settings_path.clone(),
            default_startup_script: self.default_startup_script.clone(),
            archive_store: self.archive_store.clone(),
            overlay: Arc::clone(&self.overlay),
            pinned_settings: Some(settings_bytes),
            custom_modules: self.custom_modules.clone(),
            scripts: Arc::clone(&self.scripts),
        }
    }

    pub(crate) fn overlay(&self) -> Arc<VfsOverlay> {
        Arc::clone(&self.overlay)
    }

    pub(crate) fn root_path(&self) -> &Path {
        &self.root
    }

    pub(crate) fn settings_path(&self) -> &str {
        &self.settings_path
    }

    pub(crate) fn file_content_digest(&self, virtual_path: &str) -> Option<[u8; 32]> {
        if virtual_path.is_empty() {
            return None;
        }
        let bytes = self.read_bytes(virtual_path).ok()?;
        Some(*blake3::hash(&bytes).as_bytes())
    }

    pub(crate) fn script_root_prefix(path: &str) -> &str {
        path.strip_prefix("hdp://")
            .and_then(|rest| rest.find('/'))
            .map_or("", |slash| &path[.."hdp://".len() + slash + 1])
    }

    /// Computes `blake3` content digests for `settings.hson` and every `.hks` source file under
    /// the package/directory root containing `script_path`, honoring any active [`VfsOverlay`].
    pub(crate) fn project_script_and_settings_digests(
        &self,
        script_path: &str,
    ) -> BTreeMap<String, Option<[u8; 32]>> {
        let mut digests = BTreeMap::new();
        let settings = self.settings_path().to_owned();
        if !settings.is_empty() {
            let digest = self.file_content_digest(&settings);
            digests.insert(settings, digest);
        }
        let root = Self::script_root_prefix(script_path);
        let bundle_path = format!(
            "{root}{}",
            crate::script::bytecode_bundle::BYTECODE_BUNDLE_PATH
        );
        if self.exists(&bundle_path) {
            let digest = self.file_content_digest(&bundle_path);
            digests.insert(bundle_path, digest);
        }
        if let Ok(files) = self.list_files_with_suffix(root, ".hks") {
            for file in files {
                let digest = self.file_content_digest(&file);
                digests.insert(file, digest);
            }
        }
        digests
    }

    /// Captures a single immutable point-in-time snapshot of `settings.hson`, the resolved entry
    /// script path, `.hiraku/bytecode.bhson` (if present), and all `.hks` files under the entry's
    /// script root so settings resolution, digest hashing, and compilation share identical bytes.
    pub(crate) fn capture_compile_snapshot(
        &self,
        target_override: Option<&str>,
    ) -> Result<(String, VfsCompileSnapshot), VfsError> {
        let settings_path = self.settings_path().to_owned();
        let settings_bytes = if settings_path.is_empty() {
            None
        } else {
            match self.read_bytes(&settings_path) {
                Ok(bytes) => Some(Arc::<[u8]>::from(bytes)),
                Err(VfsError::NotFound(_)) => None,
                Err(err) => return Err(err),
            }
        };
        let pinned = self.with_pinned_settings_bytes(settings_bytes.clone());
        let resolved_entry = match target_override {
            Some(target) => pinned.resolve_path(Some(""), target),
            None => pinned.load_startup_script_path()?,
        };
        let root_prefix = Self::script_root_prefix(&resolved_entry).to_owned();
        let bundle_path = format!(
            "{root_prefix}{}",
            crate::script::bytecode_bundle::BYTECODE_BUNDLE_PATH
        );
        let bundle_bytes = match self.read_bytes(&bundle_path) {
            Ok(bytes) => Some(Arc::<[u8]>::from(bytes)),
            Err(VfsError::NotFound(_)) => None,
            Err(err) => return Err(err),
        };
        let mut hks_files = BTreeMap::new();
        match self.list_files_with_suffix(&root_prefix, ".hks") {
            Ok(files) => {
                for file in files {
                    match self.read_bytes(&file) {
                        Ok(bytes) => {
                            hks_files.insert(file, Arc::<[u8]>::from(bytes));
                        }
                        Err(VfsError::NotFound(_)) => {}
                        Err(err) => return Err(err),
                    }
                }
            }
            Err(VfsError::NotFound(_)) => {}
            Err(err) => return Err(err),
        }
        Ok((
            resolved_entry,
            VfsCompileSnapshot {
                root_prefix,
                settings_path,
                settings_bytes,
                bundle_path,
                bundle_bytes,
                hks_files,
            },
        ))
    }

    /// Host presentation settings loaded together before the canvas is exposed.
    pub(crate) fn presentation_settings(&self) -> Result<PresentationSettings, VfsError> {
        match self.load_settings_file() {
            Ok(s) => Ok(PresentationSettings {
                canvas_size: s.canvas_size,
                keyboard_focus: s.keyboard_focus,
                gamepad_navigation: s.gamepad_navigation,
                blend_space: s.blend_space,
                rendering: s.rendering,
            }),
            Err(VfsError::NotFound(_)) => Ok(PresentationSettings::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn user_preferences(&self) -> Result<hiraku_script::hson::HsonMap, VfsError> {
        match self.load_settings_file() {
            Ok(settings) => Ok(settings.user_preferences),
            Err(VfsError::NotFound(_)) => Ok(Default::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn localization_settings(&self) -> Result<Option<LocalizationSettings>, VfsError> {
        match self.load_settings_file() {
            Ok(settings) => Ok(settings.localization),
            Err(VfsError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn printer_settings(&self) -> Result<settings::PrinterSettings, VfsError> {
        match self.load_settings_file() {
            Ok(settings) => Ok(settings.printer),
            Err(VfsError::NotFound(_)) => Ok(settings::PrinterSettings::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn load_startup_script_path(&self) -> Result<String, VfsError> {
        match self.load_settings_file() {
            Ok(settings) => {
                let startup = settings
                    .startup
                    .or(settings.boot.startup)
                    .unwrap_or_else(|| self.default_startup_script.clone());

                Ok(self.resolve_path(Some(&self.settings_path), &startup))
            }
            Err(VfsError::NotFound(_)) => Ok(self.default_startup_script.clone()),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn load_fonts_dir_path(&self) -> Result<String, VfsError> {
        let settings = match self.load_settings_file() {
            Ok(settings) => settings,
            Err(VfsError::NotFound(_)) => SettingsFile::default(),
            Err(err) => return Err(err),
        };
        let path = settings
            .fonts
            .path
            .unwrap_or_else(|| DEFAULT_FONTS_DIR.to_string());
        Ok(self.resolve_path(Some(&self.settings_path), &path))
    }

    pub(crate) fn load_font_paths(&self) -> Result<Vec<String>, VfsError> {
        let directory = self.load_fonts_dir_path()?;
        let mut paths = self
            .list_files_recursive(&directory)?
            .into_iter()
            .filter(|path| path.ends_with(".font.hson"))
            .map(|descriptor_path| {
                let source = self.read_text(&descriptor_path)?;
                let mut data = evaluate_hson_map(&descriptor_path, &source)
                    .map_err(|error| invalid_settings_data(&descriptor_path, error.to_string()))?;
                let font =
                    take_data_string(&mut data, "font", &descriptor_path)?.ok_or_else(|| {
                        invalid_settings_data(
                            &descriptor_path,
                            "font descriptor requires `font`".to_string(),
                        )
                    })?;
                ensure_empty_data_map(data, &descriptor_path, "font descriptor")?;
                Ok(self.resolve_path(Some(&descriptor_path), &font))
            })
            .collect::<Result<Vec<_>, VfsError>>()?;
        paths.sort_by_key(|path| {
            let lower = path.to_ascii_lowercase();
            let priority = if lower.contains("sourcehanserifsc") {
                0
            } else if lower.contains("sourcehansanssc") {
                1
            } else if lower.contains("sourcehansansjp") {
                2
            } else if lower.contains("regular") {
                3
            } else {
                4
            };
            (priority, lower)
        });
        Ok(paths)
    }

    pub(crate) fn load_characters_dir_path(&self) -> Result<Option<String>, VfsError> {
        Ok(Some(self.load_directory_path(
            None,
            |settings| settings.characters_dir.clone(),
            DEFAULT_CHARACTERS_DIR,
        )?))
    }

    pub(crate) fn load_textures_dir_path(&self) -> Result<String, VfsError> {
        self.load_directory_path(
            None,
            |settings| settings.textures_dir.clone(),
            DEFAULT_TEXTURES_DIR,
        )
    }

    pub(crate) fn load_effects_dir_path(&self) -> Result<String, VfsError> {
        self.load_directory_path(
            None,
            |settings| settings.effects_dir.clone(),
            DEFAULT_EFFECTS_DIR,
        )
    }

    pub(crate) fn load_bgm_dir_path(&self, base: Option<&str>) -> Result<String, VfsError> {
        self.load_directory_path(base, |settings| settings.bgm_dir.clone(), DEFAULT_BGM_DIR)
    }

    pub(crate) fn load_soundeffects_dir_path(&self, base: Option<&str>) -> Result<String, VfsError> {
        self.load_directory_path(
            base,
            |settings| settings.soundeffects_dir.clone(),
            DEFAULT_SOUNDEFFECTS_DIR,
        )
    }

    pub(crate) fn load_voice_dir_path(&self, base: Option<&str>) -> Result<String, VfsError> {
        self.load_directory_path(
            base,
            |settings| settings.voice_dir.clone(),
            DEFAULT_VOICE_DIR,
        )
    }

    pub(crate) fn load_movies_dir_path(&self, base: Option<&str>) -> Result<String, VfsError> {
        self.load_directory_path(
            base,
            |settings| settings.movies_dir.clone(),
            DEFAULT_MOVIES_DIR,
        )
    }

    pub(crate) fn load_resource_root_path(&self) -> Result<Option<String>, VfsError> {
        match self.load_settings_file() {
            Ok(settings) => Ok(settings
                .res_root
                .map(|path| self.resolve_resource_root_path(Some(&self.settings_path), &path))),
            Err(VfsError::NotFound(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn load_settings_file(&self) -> Result<SettingsFile, VfsError> {
        self.load_settings_file_at(None)
    }

    fn load_settings_file_at(&self, base: Option<&str>) -> Result<SettingsFile, VfsError> {
        let settings_path = self.settings_path_for_base(base);
        let settings_text = self.read_text(&settings_path)?;
        let data = evaluate_hson_map(&settings_path, &settings_text).map_err(|error| {
            VfsError::SettingsData {
                path: settings_path.clone(),
                message: error.to_string(),
            }
        })?;
        settings_from_data(data, &settings_path)
    }

    fn settings_path_for_base(&self, base: Option<&str>) -> String {
        if let Some(base) = base
            && let Some((archive, _)) = split_hdp_asset_path(base)
        {
            return format!("hdp://{archive}/{}", self.settings_file_name());
        }

        self.settings_path.clone()
    }

    fn settings_file_name(&self) -> &str {
        Path::new(&self.settings_path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("settings.hson")
    }

    fn load_directory_path(
        &self,
        base: Option<&str>,
        configured: impl FnOnce(&SettingsFile) -> Option<String>,
        default: &str,
    ) -> Result<String, VfsError> {
        let settings_path = self.settings_path_for_base(base);
        let settings = match self.load_settings_file_at(base) {
            Ok(settings) => settings,
            Err(VfsError::NotFound(_)) => SettingsFile::default(),
            Err(err) => return Err(err),
        };
        let directory = configured(&settings).unwrap_or_else(|| default.to_string());
        Ok(self.resolve_path(Some(&settings_path), &directory))
    }

    pub(crate) fn resolve_path(&self, base: Option<&str>, requested: &str) -> String {
        if requested.starts_with("hdp://") {
            return normalize_virtual_asset_path(requested);
        }

        if let Some(stripped) = requested.strip_prefix(RESOURCE_ROOT_PREFIX) {
            let root = self
                .load_resource_root_path()
                .ok()
                .flatten()
                .unwrap_or_else(|| DEFAULT_RESOURCE_ROOT.to_string());
            return join_virtual_root(&root, stripped);
        }

        if split_hdp_asset_path(requested).is_some() {
            return normalize_virtual_asset_path(requested);
        }

        let requested_path = Path::new(requested);

        if let Some(base) = base
            && let Some((archive, entry)) = split_hdp_asset_path(base)
        {
            let mut internal = PathBuf::new();
            if let Some(parent) = Path::new(&entry).parent() {
                internal.push(parent);
            }
            internal.push(requested_path);

            let normalized = normalize_relative_path(&internal);
            let entry = normalized.to_string_lossy().replace('\\', "/");

            if entry.is_empty() {
                return archive;
            }

            return format!("hdp://{archive}/{entry}");
        }

        if let Some(base) = base {
            let mut joined = PathBuf::new();
            if let Some(parent) = Path::new(base).parent() {
                joined.push(parent);
            }
            joined.push(requested_path);
            return normalize_relative_path(&joined)
                .to_string_lossy()
                .replace('\\', "/");
        }

        normalize_virtual_asset_path(requested)
    }

    fn resolve_resource_root_path(&self, base: Option<&str>, requested: &str) -> String {
        if split_hdp_asset_path(requested).is_some() {
            return normalize_resource_root_path(requested);
        }

        let resolved = self.resolve_path(base, requested);
        normalize_resource_root_path(&resolved)
    }

    pub(crate) fn exists(&self, path: &str) -> bool {
        if !self.overlay.is_empty() && split_hdp_asset_path(path).is_none() {
            let key = normalize_overlay_key(path);
            if self.overlay.deleted.contains(&key) {
                return false;
            }
            if self.overlay.files.contains_key(&key) {
                return true;
            }
            if let Some(target) = self.overlay.redirects.get(&key) {
                return target.is_file();
            }
        }
        if let Some((_, entry)) = split_hdp_asset_path(path) {
            return self
                .archive_store
                .archive()
                .is_some_and(|archive| archive.contains(&entry));
        }
        platform::exists(&self.root, Path::new(path))
    }

    pub(crate) fn read_text(&self, path: &str) -> Result<String, VfsError> {
        Ok(String::from_utf8(self.read_bytes(path)?)?)
    }

    pub(crate) fn read_text_bounded(&self, path: &str, max_bytes: usize) -> Result<String, VfsError> {
        Ok(String::from_utf8(self.read_bytes_bounded(path, max_bytes)?)?)
    }

    pub(crate) fn read_bytes_bounded(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, VfsError> {
        if let Some(ref pinned) = self.pinned_settings
            && path == self.settings_path
        {
            return match pinned {
                Some(bytes) => {
                    if bytes.len() > max_bytes {
                        return Err(VfsError::FileTooLarge {
                            path: path.to_string(),
                            size: bytes.len() as u64,
                            limit: max_bytes,
                        });
                    }
                    Ok(bytes.to_vec())
                }
                None => Err(VfsError::NotFound(path.to_string())),
            };
        }
        if !self.overlay.is_empty() && split_hdp_asset_path(path).is_none() {
            let key = normalize_overlay_key(path);
            if self.overlay.deleted.contains(&key) {
                return Err(VfsError::NotFound(path.to_string()));
            }
            if let Some(bytes) = self.overlay.files.get(&key) {
                if bytes.len() > max_bytes {
                    return Err(VfsError::FileTooLarge {
                        path: path.to_string(),
                        size: bytes.len() as u64,
                        limit: max_bytes,
                    });
                }
                return Ok(bytes.clone());
            }
            if let Some(target) = self.overlay.redirects.get(&key) {
                return platform::read_redirect_bounded(target, max_bytes)
                    .map_err(|err| map_fs_not_found(err, target.display().to_string()));
            }
        }
        if let Some((archive_name, entry)) = split_hdp_asset_path(path) {
            if let Some(archive) = self.archive_store.archive() {
                if let Some(meta) = archive.index().files.get(&entry)
                    && meta.decoded_size > max_bytes as u64
                {
                    return Err(VfsError::FileTooLarge {
                        path: format!("{archive_name}!{entry}"),
                        size: meta.decoded_size,
                        limit: max_bytes,
                    });
                }
                let bytes = archive
                    .read_file(&entry)
                    .map_err(|error| map_hdp_not_found(error, format!("{archive_name}!{entry}")))?;
                if bytes.len() > max_bytes {
                    return Err(VfsError::FileTooLarge {
                        path: format!("{archive_name}!{entry}"),
                        size: bytes.len() as u64,
                        limit: max_bytes,
                    });
                }
                return Ok(bytes);
            }
            return Err(VfsError::NotFound(archive_name));
        }

        let full_path = self.root.join(path);
        platform::read_bounded(&self.root, Path::new(path), max_bytes)
            .map_err(|err| map_fs_not_found(err, full_path.display().to_string()))
    }

    pub(crate) fn read_bytes(&self, path: &str) -> Result<Vec<u8>, VfsError> {
        if let Some(ref pinned) = self.pinned_settings
            && path == self.settings_path
        {
            return match pinned {
                Some(bytes) => Ok(bytes.to_vec()),
                None => Err(VfsError::NotFound(path.to_string())),
            };
        }
        if !self.overlay.is_empty() && split_hdp_asset_path(path).is_none() {
            let key = normalize_overlay_key(path);
            if self.overlay.deleted.contains(&key) {
                return Err(VfsError::NotFound(path.to_string()));
            }
            if let Some(bytes) = self.overlay.files.get(&key) {
                return Ok(bytes.clone());
            }
            if let Some(target) = self.overlay.redirects.get(&key) {
                return std::fs::read(target)
                    .map_err(|err| map_fs_not_found(err, target.display().to_string()));
            }
        }
        if let Some((archive_name, entry)) = split_hdp_asset_path(path) {
            if let Some(archive) = self.archive_store.archive() {
                return archive
                    .read_file(&entry)
                    .map_err(|error| map_hdp_not_found(error, format!("{archive_name}!{entry}")));
            }
            return Err(VfsError::NotFound(archive_name));
        }

        let full_path = self.root.join(path);
        platform::read(&self.root, Path::new(path))
            .map_err(|err| map_fs_not_found(err, full_path.display().to_string()))
    }

    #[cfg(test)]
    async fn read_bytes_async(&self, path: &str) -> Result<Vec<u8>, VfsError> {
        self.read_bytes_async_with_limit(path, None).await
    }

    async fn read_bytes_async_with_limit(
        &self,
        path: &str,
        max_bytes: Option<usize>,
    ) -> Result<Vec<u8>, VfsError> {
        let Some((archive_name, entry)) = split_hdp_asset_path(path) else {
            return match max_bytes {
                Some(limit) => self.read_bytes_bounded(path, limit),
                None => self.read_bytes(path),
            };
        };
        loop {
            let Some(archive) = self.archive_store.archive() else {
                return Err(VfsError::NotFound(archive_name));
            };
            if let Some(limit) = max_bytes
                && let Some(meta) = archive.index().files.get(&entry)
                && meta.decoded_size > limit as u64
            {
                return Err(VfsError::FileTooLarge {
                    path: format!("{archive_name}!{entry}"),
                    size: meta.decoded_size,
                    limit,
                });
            }
            match archive.read_file(&entry) {
                Ok(bytes) => {
                    if let Some(limit) = max_bytes
                        && bytes.len() > limit
                    {
                        return Err(VfsError::FileTooLarge {
                            path: format!("{archive_name}!{entry}"),
                            size: bytes.len() as u64,
                            limit,
                        });
                    }
                    return Ok(bytes);
                }
                Err(HdpError::MissingVolume(volume)) => {
                    self.archive_store.wait_for_volume(volume).await?;
                }
                Err(error) => {
                    return Err(map_hdp_not_found(error, format!("{archive_name}!{entry}")));
                }
            }
        }
    }


    pub(crate) fn list_files_recursive(&self, path: &str) -> Result<Vec<String>, VfsError> {
        self.list_files_with_suffix(path, "")
    }

    pub(crate) fn list_files_with_suffix(&self, path: &str, suffix: &str) -> Result<Vec<String>, VfsError> {
        if let Some((archive_name, entry)) = split_hdp_asset_path(path) {
            if let Some(archive) = self.archive_store.archive() {
                return Ok(list_archive_files(&archive, &archive_name, &entry, suffix));
            }
            return Err(VfsError::NotFound(archive_name));
        }

        let disk_res = platform::list_files(&self.root, Path::new(path), true)
            .map(|paths| {
                paths
                    .into_iter()
                    .filter(|p| p.as_os_str().as_encoded_bytes().ends_with(suffix.as_bytes()))
                    .map(|p| normalize_overlay_key(&p.to_string_lossy()))
                    .collect::<Vec<_>>()
            })
            .map_err(|err| map_fs_not_found(err, self.root.join(path).display().to_string()));

        if self.overlay.is_empty() {
            return disk_res;
        }

        let norm_dir = normalize_overlay_key(path);
        let mut merged: BTreeSet<String> = match disk_res {
            Ok(paths) => paths
                .into_iter()
                .filter(|p| !self.overlay.deleted.contains(p))
                .collect(),
            Err(VfsError::NotFound(_)) => BTreeSet::new(),
            Err(err) => return Err(err),
        };
        for key in self
            .overlay
            .files
            .keys()
            .chain(self.overlay.redirects.keys())
        {
            if overlay_key_matches_dir(key, &norm_dir)
                && key.as_bytes().ends_with(suffix.as_bytes())
                && !self.overlay.deleted.contains(key)
            {
                merged.insert(key.clone());
            }
        }
        Ok(merged.into_iter().collect())
    }

    fn list_virtual_directory(&self, path: &Path) -> Result<Vec<PathBuf>, AssetReaderError> {
        let Some((archive, entry)) = split_hdp_asset_path(&path.to_string_lossy()) else {
            return Err(AssetReaderError::NotFound(path.to_path_buf()));
        };

        let items = if let Some(package) = self.archive_store.archive() {
            list_archive_directory(&package, &archive, &entry)
        } else {
            return Err(AssetReaderError::NotFound(PathBuf::from(archive)));
        };
        if items.is_empty() {
            Err(AssetReaderError::NotFound(path.to_path_buf()))
        } else {
            Ok(items)
        }
    }

    fn is_virtual_directory(&self, path: &Path) -> Result<bool, AssetReaderError> {
        match self.list_virtual_directory(path) {
            Ok(entries) => Ok(!entries.is_empty()),
            Err(AssetReaderError::NotFound(_)) => Ok(false),
            Err(err) => Err(err),
        }
    }
}

fn list_archive_files(package: &Archive, archive: &str, entry: &str, suffix: &str) -> Vec<String> {
    let prefix = normalize_entry_prefix(entry);
    package
        .files()
        .filter(|name| name.starts_with(&prefix) && name.ends_with(suffix))
        .map(|name| format!("hdp://{archive}/{name}"))
        .collect()
}

fn list_archive_directory(package: &Archive, archive: &str, entry: &str) -> Vec<PathBuf> {
    let directory_prefix = normalize_entry_prefix(entry);
    let mut items = Vec::new();

    for name in package.files() {
        if !name.starts_with(&directory_prefix) {
            continue;
        }

        let remainder = &name[directory_prefix.len()..];
        if remainder.is_empty() {
            continue;
        }

        let child_name = remainder.split('/').next().unwrap_or_default();
        if child_name.is_empty() {
            continue;
        }

        let child_path = if entry.is_empty() {
            format!("{archive}/{child_name}")
        } else {
            format!("{archive}/{entry}/{child_name}")
        };
        let child_path = PathBuf::from(normalize_reader_path(&child_path));
        if !items.contains(&child_path) {
            items.push(child_path);
        }
    }

    items
}

pub(crate) fn hdp_asset_source_builder(
    root: impl Into<String>,
    archive_store: HdpArchiveStore,
) -> AssetSourceBuilder {
    let root = root.into();
    AssetSourceBuilder::new(move || {
        Box::new(HdpAssetReader::new(root.clone(), archive_store.clone()))
    })
}

pub(crate) struct HdpAssetReader {
    vfs: HdpVfs,
}

impl HdpAssetReader {
    pub(crate) fn new(root: impl Into<String>, archive_store: HdpArchiveStore) -> Self {
        let root = root.into();
        Self {
            vfs: HdpVfs::new_with_config_and_store(
                PathBuf::from(root),
                DEFAULT_SETTINGS_PATH,
                DEFAULT_STARTUP_SCRIPT,
                archive_store,
            ),
        }
    }

    async fn read_virtual_bytes_async(&self, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
        let limit = asset_byte_limit_for_path(path);
        self.vfs
            .read_bytes_async_with_limit(&path.to_string_lossy(), Some(limit))
            .await
            .map_err(vfs_to_reader_error)
    }
}

impl AssetReader for HdpAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        if split_hdp_asset_path(&path.to_string_lossy()).is_some() {
            let bytes = self.read_virtual_bytes_async(path).await?;
            return Ok(VecReader::new(bytes));
        }

        Err(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        if split_hdp_asset_path(&path.to_string_lossy()).is_some() {
            return Err(AssetReaderError::NotFound(path.to_path_buf()));
        }

        Err(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        if split_hdp_asset_path(&path.to_string_lossy()).is_some() {
            let items = self.vfs.list_virtual_directory(path)?;
            return Ok(Box::new(stream::iter(items)));
        }

        Err(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        if split_hdp_asset_path(&path.to_string_lossy()).is_some() {
            return self.vfs.is_virtual_directory(path);
        }

        Ok(false)
    }
}

pub(crate) fn split_hdp_asset_path(raw: &str) -> Option<(String, String)> {
    let normalized_slashes;
    let raw = if raw.contains('\\') {
        normalized_slashes = raw.replace('\\', "/");
        normalized_slashes.as_str()
    } else {
        raw
    };
    let raw = raw.strip_prefix("hdp://").unwrap_or(raw);
    let marker = ".hdp/";
    let (archive, entry) = if let Some(index) = raw.find(marker) {
        (&raw[..index + 4], &raw[index + marker.len()..])
    } else if raw.ends_with(".hdp") {
        (raw, "")
    } else {
        return None;
    };
    let archive = normalize_relative_path(Path::new(archive))
        .to_string_lossy()
        .replace('\\', "/");
    let entry = normalize_relative_path(Path::new(entry))
        .to_string_lossy()
        .replace('\\', "/");
    Some((archive, entry))
}

pub(crate) fn normalize_virtual_asset_path(path: &str) -> String {
    if let Some((archive, entry)) = split_hdp_asset_path(path) {
        if entry.is_empty() {
            format!("hdp://{archive}/")
        } else {
            format!("hdp://{archive}/{entry}")
        }
    } else {
        normalize_relative_path(Path::new(path))
            .to_string_lossy()
            .replace('\\', "/")
    }
}

pub(crate) fn join_virtual_root(root: &str, requested: &str) -> String {
    let requested_path = Path::new(requested);

    if let Some((archive, entry)) = split_hdp_asset_path(root) {
        let mut internal = PathBuf::from(entry);
        internal.push(requested_path);
        let normalized = normalize_relative_path(&internal);
        let entry = normalized.to_string_lossy().replace('\\', "/");
        if entry.is_empty() {
            format!("hdp://{archive}/")
        } else {
            format!("hdp://{archive}/{entry}")
        }
    } else {
        let mut combined = PathBuf::from(root);
        combined.push(requested_path);
        normalize_virtual_asset_path(&combined.to_string_lossy())
    }
}

fn normalize_resource_root_path(path: &str) -> String {
    if let Some((archive, entry)) = split_hdp_asset_path(path) {
        if entry.is_empty() {
            format!("hdp://{archive}/")
        } else {
            format!("hdp://{archive}/{}", entry.trim_matches('/'))
        }
    } else if path.ends_with(".hdp") {
        normalize_virtual_asset_path(&format!("hdp://{path}/"))
    } else {
        normalize_virtual_asset_path(path)
    }
}

fn normalize_reader_path(path: &str) -> String {
    normalize_relative_path(Path::new(path))
        .to_string_lossy()
        .replace('\\', "/")
}

fn normalize_entry_prefix(entry: &str) -> String {
    if entry.is_empty() {
        String::new()
    } else {
        format!("{}/", entry.trim_matches('/'))
    }
}

pub(crate) fn normalize_relative_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(segment) => normalized.push(segment),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }

    normalized
}

fn map_fs_not_found(error: std::io::Error, path: String) -> VfsError {
    if error.kind() == std::io::ErrorKind::NotFound {
        VfsError::NotFound(path)
    } else {
        VfsError::Io(error)
    }
}

fn map_hdp_not_found(error: HdpError, path: String) -> VfsError {
    match error {
        HdpError::MissingFile(_) => VfsError::NotFound(path),
        other => VfsError::Hdp(other),
    }
}

fn vfs_to_reader_error(error: VfsError) -> AssetReaderError {
    match error {
        VfsError::NotFound(path) => AssetReaderError::NotFound(PathBuf::from(path)),
        VfsError::FileTooLarge { path, size, limit } => AssetReaderError::from(
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("file `{path}` size ({size} bytes) exceeds maximum allowed {limit} bytes"),
            ),
        ),
        VfsError::Io(error) => AssetReaderError::from(error),
        VfsError::Hdp(error) => {
            AssetReaderError::from(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        }
        VfsError::Utf8(error) => {
            AssetReaderError::from(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        }
        VfsError::SettingsData { path, message } => AssetReaderError::from(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("failed to load settings data `{path}`: {message}"),
        )),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_hdp::{
        CompressionMethod, CompressionOptions, FileOptions, PackOptions, PackageBuilder,
    };

    #[test]
    fn normalizes_hdp_asset_source_uris() {
        let vfs = HdpVfs::new("assets");

        assert_eq!(
            vfs.resolve_path(None, "hdp://main.hdp/path/../bg.png"),
            "hdp://main.hdp/bg.png"
        );
    }

    #[test]
    fn loads_configured_font_descriptors_from_settings_directories() {
        let root = std::env::temp_dir().join(format!("hiraku-vfs-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("font-pack")).unwrap();
        std::fs::write(
            root.join("settings.hson"),
            ".{ soundeffectsDir: \"audio/sfx\", fonts: .{ path: \"font-pack\" } }",
        )
        .unwrap();
        std::fs::write(root.join("font-pack/Regular.otf"), b"font").unwrap();
        std::fs::write(
            root.join("font-pack/regular.font.hson"),
            ".{ font: \"Regular.otf\" }",
        )
        .unwrap();
        std::fs::write(root.join("font-pack/readme.txt"), b"ignored").unwrap();

        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        assert_eq!(
            vfs.load_soundeffects_dir_path(None).unwrap(),
            "audio/sfx"
        );
        assert_eq!(
            vfs.load_font_paths().unwrap(),
            vec!["font-pack/Regular.otf".to_string()]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_hdp_uri_through_the_archive_reader() {
        let mut builder = PackageBuilder::new();
        builder
            .add_file("backgrounds/forest.png", b"hdp-test")
            .unwrap();
        let package = builder.build(PackOptions::default()).unwrap();
        let archive = Archive::from_bytes(Arc::<[u8]>::from(package.volumes[0].clone())).unwrap();

        let store = HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("main.hdp"))
            .expect("test archive must only be published once");
        let vfs = HdpVfs::new_with_config_and_store(
            "assets",
            DEFAULT_SETTINGS_PATH,
            DEFAULT_STARTUP_SCRIPT,
            store,
        );
        assert_eq!(
            vfs.read_bytes("hdp://main.hdp/backgrounds/forest.png")
                .unwrap(),
            b"hdp-test"
        );
    }

    #[test]
    fn async_reader_requests_and_resumes_streamed_volumes() {
        let mut builder = PackageBuilder::new();
        builder
            .add_file_with_options(
                "startup.hks",
                vec![b's'; 128],
                FileOptions {
                    bootstrap: true,
                    compression: Some(CompressionOptions {
                        method: CompressionMethod::STORED,
                        ..Default::default()
                    }),
                },
            )
            .unwrap();
        let voice_payload: Vec<u8> = (0..1500_usize)
            .map(|i| ((i * 73 + (i / 300) * 19) & 0xff) as u8)
            .collect();
        builder
            .add_file_with_options(
                "voice/test.ogg",
                voice_payload.clone(),
                FileOptions {
                    compression: Some(CompressionOptions {
                        method: CompressionMethod::STORED,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let package = builder
            .build(PackOptions {
                chunk_size: 300,
                max_volume_size: Some(800),
                ..Default::default()
            })
            .unwrap();
        assert!(package.volumes.len() > 1);
        let archive = Archive::from_first_volume(Arc::<[u8]>::from(package.volumes[0].clone()))
            .expect("first volume must open");
        let store = HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("main.hdp"))
            .expect("archive store must be empty");
        let vfs = HdpVfs::new_with_config_and_store(
            "assets",
            DEFAULT_SETTINGS_PATH,
            DEFAULT_STARTUP_SCRIPT,
            store.clone(),
        );

        let read = vfs.read_bytes_async("hdp://main.hdp/voice/test.ogg");
        let provide = async {
            for (volume, bytes) in package.volumes.iter().enumerate().skip(1) {
                while !store
                    .requested_volumes()
                    .iter()
                    .any(|(requested, _)| *requested == volume as u32)
                {
                    futures_lite::future::yield_now().await;
                }
                store
                    .provide_volume(volume as u32, Arc::<[u8]>::from(bytes.clone()))
                    .expect("requested volume must validate");
            }
        };
        let (bytes, ()) = futures_lite::future::block_on(futures_lite::future::zip(read, provide));
        assert_eq!(bytes.unwrap(), voice_payload);
    }

    #[test]
    fn split_hdp_asset_path_normalizes_windows_backslashes() {
        assert_eq!(
            split_hdp_asset_path("main.hdp\\effects\\a.wesl"),
            Some(("main.hdp".to_string(), "effects/a.wesl".to_string()))
        );
        assert_eq!(
            split_hdp_asset_path("hdp://dir\\main.hdp\\ui\\b.track"),
            Some(("dir/main.hdp".to_string(), "ui/b.track".to_string()))
        );
        assert_eq!(
            split_hdp_asset_path("hdp://dir\\..\\main.hdp\\effects\\sub\\..\\c.wesl"),
            Some(("main.hdp".to_string(), "effects/c.wesl".to_string()))
        );
    }

    #[test]
    fn archive_store_clear_releases_archive_and_allows_republish() {
        let build_archive = |payload: &[u8]| {
            let mut builder = PackageBuilder::new();
            builder.add_file("data.txt", payload).unwrap();
            let package = builder.build(PackOptions::default()).unwrap();
            Arc::new(Archive::from_bytes(Arc::<[u8]>::from(package.volumes[0].clone())).unwrap())
        };

        let store = HdpArchiveStore::default();
        let vfs = HdpVfs::new_with_config_and_store(
            "assets",
            DEFAULT_SETTINGS_PATH,
            DEFAULT_STARTUP_SCRIPT,
            store.clone(),
        );

        let archive_a = build_archive(b"game-a");
        let weak_a = Arc::downgrade(&archive_a);
        store
            .publish(archive_a, PathBuf::from("game_a.hdp"))
            .expect("initial publish must succeed");
        assert!(store.is_ready());
        assert_eq!(vfs.read_bytes("hdp://main.hdp/data.txt").unwrap(), b"game-a");

        // Double publish must fail while occupied.
        let archive_dup = build_archive(b"dup");
        assert!(store.publish(archive_dup, PathBuf::from("dup.hdp")).is_err());

        // Clear immediately drops the stored archive handle.
        store.clear();
        assert!(!store.is_ready());
        assert!(weak_a.upgrade().is_none(), "clear must drop Arc<Archive>");
        assert!(vfs.read_bytes("hdp://main.hdp/data.txt").is_err());

        // Subsequent publish succeeds and serves the new archive.
        let archive_b = build_archive(b"game-b");
        store
            .publish(archive_b, PathBuf::from("game_b.hdp"))
            .expect("republish after clear must succeed");
        assert!(store.is_ready());
        assert_eq!(vfs.read_bytes("hdp://main.hdp/data.txt").unwrap(), b"game-b");
    }

    #[test]
    fn t1_asset_byte_limit_never_leaves_unknown_extensions_uncapped() {
        assert_eq!(
            asset_byte_limit_for_path(Path::new("textures/cg/ev01.texture.hson")),
            crate::texture::composite::MAX_DESCRIPTOR_BYTES
        );
        assert_eq!(
            asset_byte_limit_for_path(Path::new("textures/huge.png")),
            crate::texture::composite::MAX_ENCODED_LAYER_BYTES
        );
        assert_eq!(
            asset_byte_limit_for_path(Path::new("textures/huge.bin")),
            crate::texture::composite::MAX_ENCODED_LAYER_BYTES
        );
        assert_eq!(
            asset_byte_limit_for_path(Path::new("textures/no_extension_payload")),
            crate::texture::composite::MAX_ENCODED_LAYER_BYTES
        );
        assert_eq!(
            asset_byte_limit_for_path(Path::new("main.hdp/textures/huge.bin")),
            crate::texture::composite::MAX_ENCODED_LAYER_BYTES
        );
        assert_eq!(
            asset_byte_limit_for_path(Path::new("main.hdp")),
            MAX_ARCHIVE_STREAM_READ_BYTES
        );
        assert_eq!(
            asset_byte_limit_for_path(Path::new("main.hdp.001")),
            MAX_ARCHIVE_STREAM_READ_BYTES
        );
    }
}
