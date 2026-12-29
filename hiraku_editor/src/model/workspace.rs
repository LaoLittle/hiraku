//! Editor workspace metadata (`project.hson`, `temp/workspace.hson`), global Hub registry
//! (`hub.hson`), and new Hiraku project scaffolding.
//!
//! Standard Hiraku Editor project layout:
//! ```text
//! <project_name>/
//! ├── project.hson          # Team-shared editor metadata & per-scope node graph positions
//! ├── .gitignore            # Ignores temp/ and build/
//! ├── project/              # Runtime assets root (= HDP pack input & asset browser root)
//! │   ├── settings.hson     # Game runtime settings (name, icon, canvasSize, startup, ...)
//! │   ├── startup.hks
//! │   ├── scripts/
//! │   └── ui/
//! ├── temp/                 # Local session state, preview saves, caches, logs (gitignored)
//! │   └── workspace.hson
//! └── build/                # Exported HDP / packaged outputs (gitignored)
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{self, Sender};
#[cfg(not(target_arch = "wasm32"))]
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use bevy::math::Vec2;
use hiraku_script::hson::{self, HsonMap, HsonValue};

use super::project::GraphScope;

pub const PROJECT_MANIFEST_FILE: &str = "project.hson";
pub const WORKSPACE_SESSION_FILE: &str = "workspace.hson";
pub const HUB_CONFIG_FILE: &str = "hub.hson";

/// Resolved directories of a standard Hiraku Editor project (`<root>/project.hson` + `project/`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectStructure {
    pub workspace_root: PathBuf,
    pub assets_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub build_dir: PathBuf,
}

/// Strips Windows' `\\?\` extended-length verbatim prefix from a path string
/// (mapping `\\?\UNC\server\share` to `\\server\share`) while leaving normal paths unchanged.
#[cfg_attr(not(windows), allow(dead_code))]
fn strip_windows_verbatim_prefix_str(s: &str) -> PathBuf {
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(stripped);
    }
    PathBuf::from(s)
}

/// Canonicalizes `path` while removing Windows' `\\?\` verbatim prefix so paths remain
/// clean in Hub UI, `hub.hson`, Bevy's asset server, and cross-platform assertions.
pub fn canonicalize_clean(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        if let Some(s) = resolved.to_str() {
            return strip_windows_verbatim_prefix_str(s);
        }
    }
    resolved
}

impl ProjectStructure {
    /// Detects a valid Hiraku Editor workspace at `dir` (must contain `project.hson`
    /// and a runtime assets directory with `settings.hson`).
    pub fn detect(dir: &Path) -> Option<Self> {
        let canonical = canonicalize_clean(dir);
        let manifest_path = canonical.join(PROJECT_MANIFEST_FILE);
        if !manifest_path.is_file() {
            return None;
        }
        let meta = load_project_metadata(&manifest_path)?;
        let assets_dir = canonical.join(&meta.assets_dir);
        let temp_dir = canonical.join(&meta.temp_dir);
        let build_dir = canonical.join(&meta.build_dir);
        if !assets_dir.join("settings.hson").is_file() {
            return None;
        }
        Some(Self {
            workspace_root: canonical,
            assets_dir,
            temp_dir,
            build_dir,
        })
    }

    pub fn display_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn assets_dir(&self) -> &Path {
        &self.assets_dir
    }

    pub fn project_manifest_path(&self) -> PathBuf {
        self.workspace_root.join(PROJECT_MANIFEST_FILE)
    }

    pub fn workspace_session_path(&self) -> PathBuf {
        self.temp_dir.join(WORKSPACE_SESSION_FILE)
    }

    pub fn drafts_dir(&self) -> PathBuf {
        self.temp_dir.join("drafts")
    }
}

/// Snapshot of unsaved in-memory edits persisted asynchronously under `temp/drafts/`
/// for crash recovery while keeping `project/` untouched until explicit user save.
#[derive(Clone, Debug, Default)]
pub struct DraftSnapshot {
    pub saved_at: u64,
    pub dirty_files: BTreeMap<String, String>,
    pub pending_deletes: BTreeSet<String>,
    pub project_metadata: Option<ProjectMetadata>,
}

impl DraftSnapshot {
    pub fn is_empty(&self) -> bool {
        self.dirty_files.is_empty()
            && self.pending_deletes.is_empty()
            && self.project_metadata.is_none()
    }

    pub fn change_count(&self) -> usize {
        self.dirty_files.len()
            + self.pending_deletes.len()
            + usize::from(self.project_metadata.is_some())
    }
}

/// Writes `bytes` to `path` atomically via a sibling `.tmp` file + rename.
fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("draft")
    ));
    fs::write(&tmp, bytes).map_err(|e| format!("Failed writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("Failed renaming {}: {e}", path.display()))
}

/// Persists a `DraftSnapshot` atomically under `<temp>/drafts/`.
pub fn save_draft_snapshot(drafts_dir: &Path, snapshot: &DraftSnapshot) -> Result<(), String> {
    if snapshot.is_empty() {
        clear_draft_snapshot(drafts_dir);
        return Ok(());
    }
    let files_root = drafts_dir.join("files");
    fs::create_dir_all(&files_root)
        .map_err(|e| format!("Failed creating {}: {e}", files_root.display()))?;

    // Write each dirty script atomically into `temp/drafts/files/<rel>` (never virtual builtin:// files).
    for (rel, source) in &snapshot.dirty_files {
        if hiraku_lsp::is_builtin_uri(rel) {
            continue;
        }
        let target = files_root.join(rel);
        write_file_atomic(&target, source.as_bytes())?;
    }

    // Write unsaved `project.hson` metadata draft if present.
    let meta_draft_path = drafts_dir.join(PROJECT_MANIFEST_FILE);
    if let Some(meta) = &snapshot.project_metadata {
        save_project_metadata(&meta_draft_path, meta)?;
    } else if meta_draft_path.is_file() {
        let _ = fs::remove_file(&meta_draft_path);
    }

    // Write manifest last so a partial write never produces a corrupt recovery point.
    let mut out = String::new();
    out.push_str(".{\n");
    out.push_str(&format!("    savedAt: {},\n", snapshot.saved_at));
    out.push_str(&format!(
        "    hasProjectMetadata: {},\n",
        snapshot.project_metadata.is_some()
    ));
    out.push_str("    dirtyFiles: [\n");
    for rel in snapshot.dirty_files.keys() {
        if hiraku_lsp::is_builtin_uri(rel) {
            continue;
        }
        out.push_str(&format!("        \"{}\",\n", escape_hson_str(rel)));
    }
    out.push_str("    ],\n");
    out.push_str("    pendingDeletes: [\n");
    for rel in &snapshot.pending_deletes {
        out.push_str(&format!("        \"{}\",\n", escape_hson_str(rel)));
    }
    out.push_str("    ],\n");
    out.push_str("}\n");
    write_file_atomic(&drafts_dir.join("manifest.hson"), out.as_bytes())
}

/// Loads any crash-recovery `DraftSnapshot` left under `<temp>/drafts/`.
pub fn load_draft_snapshot(drafts_dir: &Path) -> Option<DraftSnapshot> {
    let manifest_path = drafts_dir.join("manifest.hson");
    let raw = fs::read_to_string(&manifest_path).ok()?;
    let HsonValue::Map(map) = hson::parse(&raw).ok()? else {
        return None;
    };
    let saved_at = map.get("savedAt").and_then(hson_as_u64).unwrap_or(0);
    let files_root = drafts_dir.join("files");
    let mut dirty_files = BTreeMap::new();
    if let Some(HsonValue::Array(arr)) = map.get("dirtyFiles") {
        for item in arr {
            if let Some(rel) = hson_as_nonempty_str(item)
                && let Ok(src) = fs::read_to_string(files_root.join(&rel))
            {
                dirty_files.insert(rel, src);
            }
        }
    }
    let mut pending_deletes = BTreeSet::new();
    if let Some(HsonValue::Array(arr)) = map.get("pendingDeletes") {
        for item in arr {
            if let Some(rel) = hson_as_nonempty_str(item) {
                pending_deletes.insert(rel);
            }
        }
    }
    let has_meta = matches!(map.get("hasProjectMetadata"), Some(HsonValue::Bool(true)));
    let project_metadata = if has_meta {
        load_project_metadata(&drafts_dir.join(PROJECT_MANIFEST_FILE))
    } else {
        None
    };
    let snap = DraftSnapshot {
        saved_at,
        dirty_files,
        pending_deletes,
        project_metadata,
    };
    (!snap.is_empty()).then_some(snap)
}

/// Clears all temporary draft files once the user saves or discards drafts.
pub fn clear_draft_snapshot(drafts_dir: &Path) {
    if drafts_dir.exists() {
        let _ = fs::remove_dir_all(drafts_dir);
    }
}

pub enum AsyncDraftJob {
    Write {
        drafts_dir: PathBuf,
        snapshot: DraftSnapshot,
    },
    Clear {
        drafts_dir: PathBuf,
    },
}

/// Non-blocking background thread handling all debounced `temp/drafts/` disk I/O off the UI thread.
/// On `wasm32`, disk draft persistence is a no-op (working edits stay in memory).
pub struct AsyncDraftWorker {
    #[cfg(not(target_arch = "wasm32"))]
    tx: Sender<AsyncDraftJob>,
}

impl Default for AsyncDraftWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl AsyncDraftWorker {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<AsyncDraftJob>();
        let _ = std::thread::Builder::new()
            .name("hiraku-draft-autosave".to_string())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    // Drain queued jobs so rapid bursts only write the latest snapshot.
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    match job {
                        AsyncDraftJob::Write {
                            drafts_dir,
                            snapshot,
                        } => {
                            let _ = save_draft_snapshot(&drafts_dir, &snapshot);
                        }
                        AsyncDraftJob::Clear { drafts_dir } => {
                            clear_draft_snapshot(&drafts_dir);
                        }
                    }
                }
            });
        Self { tx }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn new() -> Self {
        Self {}
    }

    pub fn enqueue_write(&self, drafts_dir: PathBuf, snapshot: DraftSnapshot) {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.tx.send(AsyncDraftJob::Write {
            drafts_dir,
            snapshot,
        });
        #[cfg(target_arch = "wasm32")]
        let _ = (drafts_dir, snapshot);
    }

    pub fn enqueue_clear(&self, drafts_dir: PathBuf) {
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.tx.send(AsyncDraftJob::Clear { drafts_dir });
        #[cfg(target_arch = "wasm32")]
        let _ = drafts_dir;
    }
}

/// Team-shared editor metadata stored in `<project_root>/project.hson`.
#[derive(Clone, Debug)]
pub struct ProjectMetadata {
    pub schema_version: u32,
    pub assets_dir: String,
    pub temp_dir: String,
    pub build_dir: String,
    pub author: String,
    pub description: String,
    /// Per-scope manually arranged node positions (`"root"`, `"folder:..."`, `"script:..."`).
    pub graph_positions: BTreeMap<String, BTreeMap<String, Vec2>>,
}

impl Default for ProjectMetadata {
    fn default() -> Self {
        Self {
            schema_version: 1,
            assets_dir: "project".to_string(),
            temp_dir: "temp".to_string(),
            build_dir: "build".to_string(),
            author: String::new(),
            description: String::new(),
            graph_positions: BTreeMap::new(),
        }
    }
}

/// Personal local session state stored in `<project_root>/temp/workspace.hson` (gitignored).
#[derive(Clone, Debug)]
pub struct WorkspaceSession {
    pub open_tabs: Vec<String>,
    pub active_tab: Option<String>,
    pub graph_scope: GraphScope,
    pub show_call_wires: bool,
    pub expand_all_if_blocks: bool,
    pub show_line_numbers: bool,
    pub left_width: f32,
    pub right_width: f32,
    pub viewport_ratio: f32,
}

impl Default for WorkspaceSession {
    fn default() -> Self {
        Self {
            open_tabs: Vec::new(),
            active_tab: None,
            graph_scope: GraphScope::Root,
            show_call_wires: false,
            expand_all_if_blocks: false,
            show_line_numbers: true,
            left_width: 340.0,
            right_width: 330.0,
            viewport_ratio: 0.50,
        }
    }
}

/// One registered project entry in the global Hiraku Hub Start Screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubProjectEntry {
    pub path: PathBuf,
    pub starred: bool,
    pub last_opened: u64,
}

/// Live-inspected summary of a registered project for rendering Start Screen rows.
#[derive(Clone, Debug)]
pub struct HubProjectSummary {
    pub path: PathBuf,
    pub name: String,
    pub icon_path: Option<PathBuf>,
    pub canvas_size: (u32, u32),
    pub starred: bool,
    pub last_opened: u64,
    pub modified_secs: u64,
    pub exists: bool,
}

/// Persistent user preferences & recent project list stored in `hub.hson`.
#[derive(Clone, Debug)]
pub struct HubConfig {
    pub default_projects_dir: PathBuf,
    pub language: String,
    pub theme: crate::theme::ThemePreference,
    pub default_canvas_size: (u32, u32),
    pub show_line_numbers: bool,
    pub show_call_wires: bool,
    pub expand_all_if_blocks: bool,
    pub code_word_wrap: bool,
    pub code_inlay_hints: bool,
    pub code_inlay_type_hints: bool,
    pub code_inlay_parameter_hints: bool,
    pub projects: Vec<HubProjectEntry>,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            default_projects_dir: default_projects_root(),
            language: "en".to_string(),
            theme: crate::theme::ThemePreference::Dark,
            default_canvas_size: (1920, 1080),
            show_line_numbers: true,
            show_call_wires: false,
            expand_all_if_blocks: false,
            code_word_wrap: true,
            code_inlay_hints: true,
            code_inlay_type_hints: true,
            code_inlay_parameter_hints: true,
            projects: Vec::new(),
        }
    }
}

impl HubConfig {
    pub fn load() -> Self {
        let path = hub_config_file();
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };
        parse_hub_config(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = hub_config_file();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
        }
        let body = format_hub_config(self);
        fs::write(&path, body).map_err(|e| format!("Failed writing {}: {e}", path.display()))
    }

    /// Registers or touches a project directory in the Hub list (deduplicating canonical paths).
    pub fn register_project(&mut self, dir: &Path) {
        let canonical = canonicalize_clean(dir);
        let now = unix_now_secs();
        if let Some(existing) = self.projects.iter_mut().find(|p| p.path == canonical) {
            existing.last_opened = now;
        } else {
            self.projects.push(HubProjectEntry {
                path: canonical,
                starred: false,
                last_opened: now,
            });
        }
        self.sort_projects();
    }

    pub fn remove_project(&mut self, dir: &Path) {
        self.projects.retain(|p| p.path != dir);
    }

    pub fn toggle_star(&mut self, dir: &Path) {
        if let Some(entry) = self.projects.iter_mut().find(|p| p.path == dir) {
            entry.starred = !entry.starred;
        }
        self.sort_projects();
    }

    fn sort_projects(&mut self) {
        self.projects.sort_by(|a, b| {
            b.starred
                .cmp(&a.starred)
                .then_with(|| b.last_opened.cmp(&a.last_opened))
                .then_with(|| a.path.cmp(&b.path))
        });
    }

    pub fn inspect_projects(&self) -> Vec<HubProjectSummary> {
        self.projects
            .iter()
            .map(|entry| inspect_hub_project(entry))
            .collect()
    }
}

pub fn scope_key(scope: &GraphScope) -> String {
    match scope {
        GraphScope::Root => "root".to_string(),
        GraphScope::Folder(f) => format!("folder:{f}"),
        GraphScope::Script(s) => format!("script:{s}"),
    }
}

pub fn parse_scope_key(raw: &str) -> GraphScope {
    if let Some(f) = raw.strip_prefix("folder:")
        && !f.is_empty()
    {
        GraphScope::Folder(f.to_string())
    } else if let Some(s) = raw.strip_prefix("script:")
        && !s.is_empty()
    {
        GraphScope::Script(s.to_string())
    } else {
        GraphScope::Root
    }
}

pub fn hub_config_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("HIRAKU_EDITOR_CONFIG_DIR")
        && !override_dir.trim().is_empty()
    {
        return PathBuf::from(override_dir);
    }
    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("APPDATA")
        && !appdata.trim().is_empty()
    {
        return PathBuf::from(appdata).join("hiraku_editor");
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("hiraku_editor");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".config").join("hiraku_editor");
    }
    PathBuf::from(".hiraku_editor")
}

pub fn hub_config_file() -> PathBuf {
    hub_config_dir().join(HUB_CONFIG_FILE)
}

fn default_projects_root() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join("HirakuProjects");
    }
    #[cfg(target_os = "windows")]
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return PathBuf::from(profile).join("HirakuProjects");
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn unix_now_secs() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        (js_sys::Date::now() / 1000.0).max(0.0) as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

pub fn format_relative_time(epoch_secs: u64) -> String {
    if epoch_secs == 0 {
        return "—".to_string();
    }
    let now = unix_now_secs();
    let diff = now.saturating_sub(epoch_secs);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 86_400 * 30 {
        format!("{}d ago", diff / 86_400)
    } else {
        format!("{}mo ago", (diff / (86_400 * 30)).max(1))
    }
}

/// Inspects a project directory on disk to display its live name, icon, format, and resolution.
pub fn inspect_hub_project(entry: &HubProjectEntry) -> HubProjectSummary {
    let Some(structure) = ProjectStructure::detect(&entry.path) else {
        let fallback_name = entry
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Missing Project")
            .to_string();
        return HubProjectSummary {
            path: entry.path.clone(),
            name: fallback_name,
            icon_path: None,
            canvas_size: (1920, 1080),
            starred: entry.starred,
            last_opened: entry.last_opened,
            modified_secs: entry.last_opened,
            exists: false,
        };
    };

    let assets_dir = structure.assets_dir();
    let settings_path = assets_dir.join("settings.hson");
    let settings = read_runtime_settings_summary(&settings_path);
    let name = settings.name.unwrap_or_else(|| {
        structure
            .display_root()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled Project")
            .to_string()
    });
    let icon_path = settings
        .icon
        .map(|rel| assets_dir.join(rel))
        .filter(|p| p.is_file());
    let modified_secs = fs::metadata(&settings_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(entry.last_opened)
        .max(entry.last_opened);

    HubProjectSummary {
        path: entry.path.clone(),
        name,
        icon_path,
        canvas_size: settings.canvas_size.unwrap_or((1920, 1080)),
        starred: entry.starred,
        last_opened: entry.last_opened,
        modified_secs,
        exists: true,
    }
}

#[derive(Default)]
pub struct RuntimeSettingsSummary {
    pub name: Option<String>,
    pub icon: Option<String>,
    pub startup: Option<String>,
    pub canvas_size: Option<(u32, u32)>,
}

pub fn read_runtime_settings_summary(settings_path: &Path) -> RuntimeSettingsSummary {
    let Ok(text) = fs::read_to_string(settings_path) else {
        return RuntimeSettingsSummary::default();
    };
    let Ok(map) = hson::from_str::<HsonMap>(&text) else {
        return RuntimeSettingsSummary::default();
    };
    let take_str = |key: &str| match map.get(key) {
        Some(HsonValue::String(s)) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        _ => None,
    };
    let canvas_size = match map.get("canvasSize") {
        Some(HsonValue::Array(arr)) if arr.len() == 2 => {
            let w = hson_as_u32(&arr[0]);
            let h = hson_as_u32(&arr[1]);
            w.zip(h)
        }
        _ => None,
    };
    RuntimeSettingsSummary {
        name: take_str("name"),
        icon: take_str("icon"),
        startup: take_str("startup"),
        canvas_size,
    }
}

/// Ensures a tiny, completely silent standby workspace exists under `hub_config_dir()/.hub_standby`
/// so `HirakuPluginGroup` can stay initialized while in the Hub without ever loading or running
/// the user's previously opened project.
pub fn ensure_silent_standby_project() -> PathBuf {
    let standby_dir = hub_config_dir().join(".hub_standby");
    let project_dir = standby_dir.join("project");
    let fonts_dir = project_dir.join("fonts");
    let temp_dir = standby_dir.join("temp");
    let build_dir = standby_dir.join("build");
    let manifest_path = standby_dir.join(PROJECT_MANIFEST_FILE);
    let settings_path = project_dir.join("settings.hson");
    let startup_path = project_dir.join("startup.hks");

    let _ = fs::create_dir_all(&fonts_dir);
    let _ = fs::create_dir_all(&temp_dir);
    let _ = fs::create_dir_all(&build_dir);

    if !manifest_path.is_file() {
        let meta = ProjectMetadata::default();
        let _ = save_project_metadata(&manifest_path, &meta);
    }
    if !settings_path.is_file() {
        let _ = fs::write(
            &settings_path,
            ".{\n    startup: \"startup.hks\",\n    canvasSize: (1280, 720),\n    fonts: .{ path: \"fonts\" },\n    texturesDir: \".\",\n    charactersDir: \".\",\n    soundeffectsDir: \".\",\n    bgmDir: \".\",\n    voiceDir: \".\",\n}\n",
        );
    }
    if !startup_path.is_file() {
        let _ = fs::write(&startup_path, "// Silent standby entry for Hiraku Editor Hub.\n");
    }

    canonicalize_clean(&standby_dir)
}

/// Scaffolds a brand-new Hiraku Editor project with the standard workspace layout:
/// `<parent>/<folder_name>/project.hson`, `project/`, `temp/`, `build/`, `.gitignore`.
pub fn scaffold_new_project(
    parent_dir: &Path,
    project_name: &str,
    canvas_size: (u32, u32),
) -> Result<PathBuf, String> {
    let clean_name = project_name.trim();
    if clean_name.is_empty() {
        return Err("Project name cannot be empty".to_string());
    }
    let folder_slug = sanitize_folder_name(clean_name);
    let project_root = parent_dir.join(&folder_slug);
    scaffold_new_project_at(&project_root, clean_name, canvas_size)
}

/// Scaffolds a brand-new Hiraku Editor project directly at `project_root` with display name `project_name`.
pub fn scaffold_new_project_at(
    project_root: &Path,
    project_name: &str,
    canvas_size: (u32, u32),
) -> Result<PathBuf, String> {
    let clean_name = project_name.trim();
    if clean_name.is_empty() {
        return Err("Project name cannot be empty".to_string());
    }
    if project_root.exists() && fs::read_dir(project_root).is_ok_and(|mut it| it.next().is_some()) {
        return Err(format!(
            "Target directory already exists and is not empty: {}",
            project_root.display()
        ));
    }

    let assets_dir = project_root.join("project");
    let scripts_dir = assets_dir.join("scripts");
    let ui_dir = assets_dir.join("ui");
    let temp_dir = project_root.join("temp");
    let build_dir = project_root.join("build");

    for dir in [
        project_root,
        &assets_dir,
        &scripts_dir,
        &ui_dir,
        &assets_dir.join("fonts"),
        &assets_dir.join("textures"),
        &assets_dir.join("textures").join("backgrounds"),
        &assets_dir.join("textures").join("transitions"),
        &assets_dir.join("textures").join("characters"),
        &assets_dir.join("characters"),
        &assets_dir.join("bgm"),
        &assets_dir.join("sfx"),
        &assets_dir.join("voices"),
        &assets_dir.join("movies"),
        &temp_dir,
        &build_dir,
    ] {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed creating {}: {e}", dir.display()))?;
    }

    // 1. project.hson (team-shared editor project metadata)
    let meta = ProjectMetadata {
        description: format!("{clean_name} — created with Hiraku Editor"),
        ..Default::default()
    };
    save_project_metadata(&project_root.join(PROJECT_MANIFEST_FILE), &meta)?;

    // 2. .gitignore (exclude temp/ & build/)
    fs::write(
        project_root.join(".gitignore"),
        "/temp/\n/build/\n.DS_Store\n",
    )
    .map_err(|e| format!("Failed writing .gitignore: {e}"))?;

    // 3. project/settings.hson (game runtime configuration — single source of truth)
    let escaped_name = escape_hson_str(clean_name);
    let settings_body = format!(
        ".{{\n    name: \"{escaped_name}\",\n    canvasSize: ({}, {}),\n    keyboardFocus: true,\n    startup: \"startup.hks\",\n    fonts: .{{ path: \"fonts\" }},\n    texturesDir: \"textures\",\n    charactersDir: \"characters\",\n    bgmDir: \"bgm\",\n    soundeffectsDir: \"sfx\",\n    voiceDir: \"voices\",\n    moviesDir: \"movies\",\n}}\n",
        canvas_size.0, canvas_size.1
    );
    fs::write(assets_dir.join("settings.hson"), settings_body)
        .map_err(|e| format!("Failed writing settings.hson: {e}"))?;

    // 4. Starter scripts (`startup.hks` + `scripts/entry.hks`) & default UI screens
    fs::write(
        assets_dir.join("startup.hks"),
        "// Startup entry script.\nui.set(roles.dialogue, @ui.dialogue.view)\nui.set(roles.choice, @ui.choice.view)\nstory.goto(@scripts.entry)\n",
    )
    .map_err(|e| format!("Failed writing startup.hks: {e}"))?;

    let entry_body = format!(
        "// Opening scene for {clean_name}.\n\"Narrator\": \"Welcome to {escaped_name}!\"\n\"Narrator\": \"Edit this script in the left Command List or double-click nodes in the Story Graph.\"\n\nchoice {{\n    prompt(\"What happens next?\")\n    option(\"Begin Adventure\") {{\n        \"Narrator\": \"Your story begins here.\"\n    }}\n    option(\"Replay Opening\") {{\n        story.goto(@entry)\n    }}\n}}\n"
    );
    fs::write(scripts_dir.join("entry.hks"), entry_body)
        .map_err(|e| format!("Failed writing scripts/entry.hks: {e}"))?;

    fs::write(
        ui_dir.join("dialogue.hks"),
        default_dialogue_ui_hks(canvas_size),
    )
    .map_err(|e| format!("Failed writing ui/dialogue.hks: {e}"))?;
    fs::write(
        ui_dir.join("choice.hks"),
        default_choice_ui_hks(canvas_size),
    )
    .map_err(|e| format!("Failed writing ui/choice.hks: {e}"))?;

    // 5. Initial temp/workspace.hson
    let session = WorkspaceSession {
        open_tabs: vec!["startup.hks".into(), "scripts/entry.hks".into()],
        active_tab: Some("scripts/entry.hks".into()),
        ..Default::default()
    };
    let _ = save_workspace_session(&temp_dir.join(WORKSPACE_SESSION_FILE), &session);

    Ok(canonicalize_clean(project_root))
}

pub fn load_project_metadata(path: &Path) -> Option<ProjectMetadata> {
    let text = fs::read_to_string(path).ok()?;
    let map = hson::from_str::<HsonMap>(&text).ok()?;
    let mut meta = ProjectMetadata::default();
    if let Some(v) = map.get("schemaVersion").and_then(hson_as_u32) {
        meta.schema_version = v;
    }
    if let Some(s) = map.get("assetsDir").and_then(hson_as_nonempty_str) {
        meta.assets_dir = s;
    }
    if let Some(s) = map.get("tempDir").and_then(hson_as_nonempty_str) {
        meta.temp_dir = s;
    }
    if let Some(s) = map.get("buildDir").and_then(hson_as_nonempty_str) {
        meta.build_dir = s;
    }
    if let Some(HsonValue::String(s)) = map.get("author") {
        meta.author = s.clone();
    }
    if let Some(HsonValue::String(s)) = map.get("description") {
        meta.description = s.clone();
    }
    if let Some(HsonValue::Map(graph_map)) = map.get("graph")
        && let Some(HsonValue::Map(scopes_map)) = graph_map.get("positions")
    {
        for (scope_name, scope_val) in scopes_map {
            if let HsonValue::Map(nodes_map) = scope_val {
                let mut per_scope = BTreeMap::new();
                for (node_id, pos_val) in nodes_map {
                    if let Some(pos) = hson_as_vec2(pos_val) {
                        per_scope.insert(node_id.clone(), pos);
                    }
                }
                if !per_scope.is_empty() {
                    meta.graph_positions.insert(scope_name.clone(), per_scope);
                }
            }
        }
    }
    Some(meta)
}

pub fn save_project_metadata(path: &Path, meta: &ProjectMetadata) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let mut out = String::new();
    out.push_str(".{\n");
    out.push_str(&format!("    schemaVersion: {},\n", meta.schema_version));
    out.push_str(&format!(
        "    assetsDir: \"{}\",\n",
        escape_hson_str(&meta.assets_dir)
    ));
    out.push_str(&format!(
        "    tempDir: \"{}\",\n",
        escape_hson_str(&meta.temp_dir)
    ));
    out.push_str(&format!(
        "    buildDir: \"{}\",\n",
        escape_hson_str(&meta.build_dir)
    ));
    if !meta.author.is_empty() {
        out.push_str(&format!(
            "    author: \"{}\",\n",
            escape_hson_str(&meta.author)
        ));
    }
    if !meta.description.is_empty() {
        out.push_str(&format!(
            "    description: \"{}\",\n",
            escape_hson_str(&meta.description)
        ));
    }
    out.push_str("    graph: .{\n");
    out.push_str("        positions: .{\n");
    for (scope_name, nodes) in &meta.graph_positions {
        if nodes.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "            \"{}\": .{{\n",
            escape_hson_str(scope_name)
        ));
        for (node_id, pos) in nodes {
            out.push_str(&format!(
                "                \"{}\": ({:.1}, {:.1}),\n",
                escape_hson_str(node_id),
                pos.x,
                pos.y
            ));
        }
        out.push_str("            },\n");
    }
    out.push_str("        },\n");
    out.push_str("    },\n");
    out.push_str("}\n");
    fs::write(path, out).map_err(|e| format!("Failed writing {}: {e}", path.display()))
}

pub fn load_workspace_session(path: &Path) -> Option<WorkspaceSession> {
    let text = fs::read_to_string(path).ok()?;
    let map = hson::from_str::<HsonMap>(&text).ok()?;
    let mut session = WorkspaceSession::default();
    if let Some(HsonValue::Array(arr)) = map.get("openTabs") {
        session.open_tabs = arr
            .iter()
            .filter_map(|v| match v {
                HsonValue::String(s) if !s.is_empty() && !hiraku_lsp::is_builtin_uri(s) => {
                    Some(s.clone())
                }
                _ => None,
            })
            .collect();
    }
    if let Some(s) = map.get("activeTab").and_then(hson_as_nonempty_str)
        && !hiraku_lsp::is_builtin_uri(&s)
    {
        session.active_tab = Some(s);
    }
    if let Some(s) = map.get("graphScope").and_then(hson_as_nonempty_str) {
        session.graph_scope = parse_scope_key(&s);
    }
    if let Some(HsonValue::Bool(b)) = map.get("showCallWires") {
        session.show_call_wires = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("expandAllIfBlocks") {
        session.expand_all_if_blocks = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("showLineNumbers") {
        session.show_line_numbers = *b;
    }
    if let Some(v) = map.get("leftWidth").and_then(hson_as_f32) {
        session.left_width = v.clamp(220.0, 620.0);
    }
    if let Some(v) = map.get("rightWidth").and_then(hson_as_f32) {
        session.right_width = v.clamp(240.0, 620.0);
    }
    if let Some(v) = map.get("viewportRatio").and_then(hson_as_f32) {
        session.viewport_ratio = v.clamp(0.22, 0.78);
    }
    Some(session)
}

pub fn save_workspace_session(path: &Path, session: &WorkspaceSession) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let tabs_str = session
        .open_tabs
        .iter()
        .filter(|t| !hiraku_lsp::is_builtin_uri(t))
        .map(|t| format!("\"{}\"", escape_hson_str(t)))
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = String::new();
    out.push_str(".{\n");
    out.push_str(&format!("    openTabs: [{tabs_str}],\n"));
    if let Some(active) = &session.active_tab
        && !hiraku_lsp::is_builtin_uri(active)
    {
        out.push_str(&format!(
            "    activeTab: \"{}\",\n",
            escape_hson_str(active)
        ));
    }
    out.push_str(&format!(
        "    graphScope: \"{}\",\n",
        escape_hson_str(&scope_key(&session.graph_scope))
    ));
    out.push_str(&format!("    showCallWires: {},\n", session.show_call_wires));
    out.push_str(&format!(
        "    expandAllIfBlocks: {},\n",
        session.expand_all_if_blocks
    ));
    out.push_str(&format!(
        "    showLineNumbers: {},\n",
        session.show_line_numbers
    ));
    out.push_str(&format!("    leftWidth: {:.1},\n", session.left_width));
    out.push_str(&format!("    rightWidth: {:.1},\n", session.right_width));
    out.push_str(&format!(
        "    viewportRatio: {:.3},\n",
        session.viewport_ratio
    ));
    out.push_str("}\n");
    fs::write(path, out).map_err(|e| format!("Failed writing {}: {e}", path.display()))
}

fn parse_hub_config(text: &str) -> Option<HubConfig> {
    let map = hson::from_str::<HsonMap>(text).ok()?;
    let mut cfg = HubConfig::default();
    if let Some(s) = map.get("defaultProjectsDir").and_then(hson_as_nonempty_str) {
        cfg.default_projects_dir = PathBuf::from(s);
    }
    if let Some(s) = map.get("language").and_then(hson_as_nonempty_str) {
        cfg.language = crate::i18n::EditorLanguage::from_code(&s)
            .code()
            .to_string();
    }
    if let Some(s) = map.get("theme").and_then(hson_as_nonempty_str) {
        cfg.theme = crate::theme::ThemePreference::from_str_lossy(&s);
    }
    if let Some(HsonValue::Array(arr)) = map.get("defaultCanvasSize")
        && arr.len() == 2
        && let (Some(w), Some(h)) = (hson_as_u32(&arr[0]), hson_as_u32(&arr[1]))
    {
        cfg.default_canvas_size = (w, h);
    }
    if let Some(HsonValue::Bool(b)) = map.get("showLineNumbers") {
        cfg.show_line_numbers = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("showCallWires") {
        cfg.show_call_wires = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("expandAllIfBlocks") {
        cfg.expand_all_if_blocks = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("codeWordWrap") {
        cfg.code_word_wrap = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("codeInlayHints") {
        cfg.code_inlay_hints = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("codeInlayTypeHints") {
        cfg.code_inlay_type_hints = *b;
    }
    if let Some(HsonValue::Bool(b)) = map.get("codeInlayParameterHints") {
        cfg.code_inlay_parameter_hints = *b;
    }
    if let Some(HsonValue::Array(arr)) = map.get("projects") {
        for item in arr {
            if let HsonValue::Map(pm) = item
                && let Some(p) = pm.get("path").and_then(hson_as_nonempty_str)
            {
                let starred = matches!(pm.get("starred"), Some(HsonValue::Bool(true)));
                let last_opened = pm
                    .get("lastOpened")
                    .and_then(hson_as_u64)
                    .unwrap_or(0);
                cfg.projects.push(HubProjectEntry {
                    path: PathBuf::from(p),
                    starred,
                    last_opened,
                });
            }
        }
    }
    cfg.sort_projects();
    Some(cfg)
}

fn format_hub_config(cfg: &HubConfig) -> String {
    let mut out = String::new();
    out.push_str(".{\n");
    out.push_str(&format!(
        "    defaultProjectsDir: \"{}\",\n",
        escape_hson_str(&cfg.default_projects_dir.to_string_lossy())
    ));
    out.push_str(&format!(
        "    language: \"{}\",\n",
        escape_hson_str(&cfg.language)
    ));
    out.push_str(&format!("    theme: \"{}\",\n", cfg.theme.as_str()));
    out.push_str(&format!(
        "    defaultCanvasSize: ({}, {}),\n",
        cfg.default_canvas_size.0, cfg.default_canvas_size.1
    ));
    out.push_str(&format!("    showLineNumbers: {},\n", cfg.show_line_numbers));
    out.push_str(&format!("    showCallWires: {},\n", cfg.show_call_wires));
    out.push_str(&format!(
        "    expandAllIfBlocks: {},\n",
        cfg.expand_all_if_blocks
    ));
    out.push_str(&format!("    codeWordWrap: {},\n", cfg.code_word_wrap));
    out.push_str(&format!(
        "    codeInlayHints: {},\n",
        cfg.code_inlay_hints
    ));
    out.push_str(&format!(
        "    codeInlayTypeHints: {},\n",
        cfg.code_inlay_type_hints
    ));
    out.push_str(&format!(
        "    codeInlayParameterHints: {},\n",
        cfg.code_inlay_parameter_hints
    ));
    out.push_str("    projects: [\n");
    for p in &cfg.projects {
        out.push_str(&format!(
            "        .{{ path: \"{}\", starred: {}, lastOpened: {} }},\n",
            escape_hson_str(&p.path.to_string_lossy()),
            p.starred,
            p.last_opened
        ));
    }
    out.push_str("    ],\n");
    out.push_str("}\n");
    out
}

fn hson_as_nonempty_str(v: &HsonValue) -> Option<String> {
    match v {
        HsonValue::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

fn hson_as_u32(v: &HsonValue) -> Option<u32> {
    match v {
        HsonValue::Integer(i) if *i >= 0 => u32::try_from(*i).ok(),
        HsonValue::Unsigned(u) => u32::try_from(*u).ok(),
        HsonValue::Float(f) if *f >= 0.0 => Some(*f as u32),
        _ => None,
    }
}

fn hson_as_u64(v: &HsonValue) -> Option<u64> {
    match v {
        HsonValue::Integer(i) if *i >= 0 => u64::try_from(*i).ok(),
        HsonValue::Unsigned(u) => Some(*u),
        HsonValue::Float(f) if *f >= 0.0 => Some(*f as u64),
        _ => None,
    }
}

fn hson_as_f32(v: &HsonValue) -> Option<f32> {
    match v {
        HsonValue::Float(f) => Some(*f as f32),
        HsonValue::Integer(i) => Some(*i as f32),
        HsonValue::Unsigned(u) => Some(*u as f32),
        _ => None,
    }
}

fn hson_as_vec2(v: &HsonValue) -> Option<Vec2> {
    match v {
        HsonValue::Array(arr) if arr.len() == 2 => {
            let x = hson_as_f32(&arr[0])?;
            let y = hson_as_f32(&arr[1])?;
            (x.is_finite() && y.is_finite()).then_some(Vec2::new(x, y))
        }
        _ => None,
    }
}

fn escape_hson_str(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn sanitize_folder_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() && !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "hiraku_project".to_string()
    } else {
        trimmed.to_string()
    }
}

fn default_dialogue_ui_hks(canvas_size: (u32, u32)) -> String {
    let scale = (canvas_size.1.max(720) as f32 / 1080.0).clamp(0.67, 2.0);
    let speaker_size = (34.0 * scale).round() as u32;
    let body_size = (36.0 * scale).round() as u32;
    let pad = (30.0 * scale).round() as u32;
    let gap = (14.0 * scale).round() as u32;
    let min_h = (220.0 * scale).round() as u32;
    let bottom_pad = (36.0 * scale).round() as u32;
    format!(
        "global fn view() -> UiNode {{\n\
             box {{\n\
                 column {{\n\
                     text(dialogue.speaker).fontSize({speaker_size}).color(0.55, 0.80, 1.0, 1.0)\n\
                         .visible(dialogue.speaker != \"\")\n\
                     text(dialogue.text).fillWidth().reveal(dialogue.revealedCharacters)\n\
                         .fontSize({body_size}).color(0.96, 0.97, 0.99, 1.0)\n\
                 }}.width(.pct(88)).minSize(height: {min_h})\n\
                     .padding({pad}).gap({gap}).surface(0.08, 0.09, 0.12, 0.92)\n\
                     .place(.bottomCenter)\n\
                     .visible(dialogue.visible)\n\
             }}.paddingBottom({bottom_pad}).safeArea()\n\
         }}\n"
    )
}

fn default_choice_ui_hks(canvas_size: (u32, u32)) -> String {
    let scale = (canvas_size.1.max(720) as f32 / 1080.0).clamp(0.67, 2.0);
    let prompt_size = (36.0 * scale).round() as u32;
    let option_size = (30.0 * scale).round() as u32;
    let max_w = (720.0 * scale).round() as u32;
    let btn_h = (72.0 * scale).round() as u32;
    let pad_x = (24.0 * scale).round() as u32;
    let pad_y = (14.0 * scale).round() as u32;
    let gap = (18.0 * scale).round() as u32;
    let outer_gap = (28.0 * scale).round() as u32;
    format!(
        "global fn view() -> UiNode {{\n\
             box {{\n\
                 column {{\n\
                     if choice.prompt != \"\" {{\n\
                         text(choice.prompt)\n\
                             .fontSize({prompt_size})\n\
                             .color(0.96, 0.97, 0.99, 0.96)\n\
                     }}\n\
                     choiceOptions {{ index: Int, label: String ->\n\
                         button(index) {{ text(label).fontSize({option_size}).color(0.96, 0.97, 0.99, 1.0) }}\n\
                             .fillWidth().minSize(height: {btn_h}).paddingXY({pad_x}, {pad_y})\n\
                             .surface(0.14, 0.16, 0.21, 0.95)\n\
                     }}.fillWidth().gap({gap})\n\
                 }}.width(.pct(80)).maxSize(width: {max_w}).align(.center).gap({outer_gap}).place(.center)\n\
             }}.surface(0, 0, 0, 0.48).safeArea()\n\
         }}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaffolds_standard_workspace_project_and_roundtrips_metadata() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_test_ws_{}",
            unix_now_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let root = scaffold_new_project(&tmp, "Starlight VN", (1920, 1080)).unwrap();
        assert!(root.join("project.hson").is_file());
        assert!(root.join("project/settings.hson").is_file());
        assert!(root.join("project/startup.hks").is_file());
        assert!(root.join("project/scripts/entry.hks").is_file());
        assert!(root.join("temp").is_dir());
        assert!(root.join("build").is_dir());

        let detected = ProjectStructure::detect(&root).expect("should detect Workspace");
        assert_eq!(detected.assets_dir(), root.join("project"));
        assert!(
            ProjectStructure::detect(&root.join("project")).is_none(),
            "raw runtime assets folder without project.hson must not be treated as an editor project"
        );

        // Save and reload graph positions across scopes.
        let mut meta = load_project_metadata(&root.join("project.hson")).unwrap();
        meta.author = "Studio Hiraku".to_string();
        meta.graph_positions
            .entry("root".into())
            .or_default()
            .insert("script:startup.hks".into(), Vec2::new(120.5, 240.0));
        save_project_metadata(&root.join("project.hson"), &meta).unwrap();

        let reloaded = load_project_metadata(&root.join("project.hson")).unwrap();
        assert_eq!(reloaded.author, "Studio Hiraku");
        assert_eq!(
            reloaded.graph_positions["root"]["script:startup.hks"],
            Vec2::new(120.5, 240.0)
        );

        // Save and reload workspace session in temp/workspace.hson.
        let session = WorkspaceSession {
            open_tabs: vec!["startup.hks".into(), "scripts/entry.hks".into()],
            active_tab: Some("scripts/entry.hks".into()),
            graph_scope: GraphScope::Script("scripts/entry.hks".into()),
            show_call_wires: true,
            expand_all_if_blocks: true,
            show_line_numbers: false,
            left_width: 380.0,
            right_width: 310.0,
            viewport_ratio: 0.42,
        };
        let sess_path = detected.workspace_session_path();
        save_workspace_session(&sess_path, &session).unwrap();
        let sess_reloaded = load_workspace_session(&sess_path).unwrap();
        assert_eq!(sess_reloaded.active_tab.as_deref(), Some("scripts/entry.hks"));
        assert_eq!(
            sess_reloaded.graph_scope,
            GraphScope::Script("scripts/entry.hks".into())
        );
        assert!(sess_reloaded.show_call_wires);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn hub_config_roundtrips_and_orders_starred_projects_first() {
        let mut cfg = HubConfig::default();
        cfg.language = "zh-CN".to_string();
        cfg.theme = crate::theme::ThemePreference::Bright;
        cfg.default_canvas_size = (2560, 1440);
        cfg.projects = vec![
            HubProjectEntry {
                path: PathBuf::from("/tmp/proj_a"),
                starred: false,
                last_opened: 200,
            },
            HubProjectEntry {
                path: PathBuf::from("/tmp/proj_b"),
                starred: true,
                last_opened: 100,
            },
        ];
        cfg.sort_projects();
        let text = format_hub_config(&cfg);
        let parsed = parse_hub_config(&text).expect("parse hub.hson");
        assert_eq!(parsed.language, "zh-CN");
        assert_eq!(parsed.theme, crate::theme::ThemePreference::Bright);
        assert_eq!(parsed.default_canvas_size, (2560, 1440));
        assert_eq!(parsed.projects.len(), 2);
        assert_eq!(parsed.projects[0].path, PathBuf::from("/tmp/proj_b"));
        assert!(parsed.projects[0].starred);
    }

    #[test]
    fn strips_windows_verbatim_prefix_without_affecting_standard_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix_str(r"\\?\D:\a\hiraku_editor\demo_project\project"),
            PathBuf::from(r"D:\a\hiraku_editor\demo_project\project")
        );
        assert_eq!(
            strip_windows_verbatim_prefix_str(r"\\?\UNC\server\share\proj"),
            PathBuf::from(r"\\server\share\proj")
        );
        assert_eq!(
            strip_windows_verbatim_prefix_str("/Users/dev/project"),
            PathBuf::from("/Users/dev/project")
        );
    }

    #[test]
    fn silent_standby_project_is_empty_and_validates_cleanly() {
        let standby = ensure_silent_standby_project();
        let structure = ProjectStructure::detect(&standby).expect("standby structure");
        assert!(structure.assets_dir.join("settings.hson").is_file());
        assert!(structure.assets_dir.join("startup.hks").is_file());
        hiraku_engine::validate_configured_story_project(
            &structure.assets_dir,
            "settings.hson",
            "startup.hks",
        )
        .expect("silent standby project must pass hiraku_engine validation");
    }

    #[test]
    fn choice_scaffolds_and_templates_explicitly_center_choice_options() {
        let scaffold = default_choice_ui_hks((1920, 1080));
        assert!(
            scaffold.contains(".align(.center)") && scaffold.contains(".place(.center)"),
            "default_choice_ui_hks should center choiceOptions:\n{scaffold}"
        );
        let template = crate::model::ui_document::ui_screen_template(
            crate::model::ui_document::UiScreenTemplate::Choice,
            (1920, 1080),
        );
        assert!(
            template.contains(".align(.center)") && template.contains(".place(.center)"),
            "UiScreenTemplate::Choice should center choiceOptions:\n{template}"
        );
    }

    #[test]
    fn hub_config_inlay_hint_preferences_default_true_when_omitted_and_roundtrip() {
        let legacy_hson = r#".{
    defaultProjectsDir: "/tmp/projects",
    language: "en",
    theme: "dark",
    defaultCanvasSize: (1920, 1080),
    showLineNumbers: true,
    showCallWires: false,
    expandAllIfBlocks: false,
    codeWordWrap: false,
    projects: [],
}
"#;
        let parsed_legacy = parse_hub_config(legacy_hson).expect("parse legacy hub.hson");
        assert!(!parsed_legacy.code_word_wrap);
        assert!(parsed_legacy.code_inlay_hints);
        assert!(parsed_legacy.code_inlay_type_hints);
        assert!(parsed_legacy.code_inlay_parameter_hints);

        for (master, types, params) in [
            (true, true, true),
            (false, true, false),
            (true, false, true),
            (false, false, false),
        ] {
            let mut cfg = HubConfig::default();
            cfg.code_inlay_hints = master;
            cfg.code_inlay_type_hints = types;
            cfg.code_inlay_parameter_hints = params;
            let formatted = format_hub_config(&cfg);
            assert!(formatted.contains(&format!("codeInlayHints: {master},")));
            assert!(formatted.contains(&format!("codeInlayTypeHints: {types},")));
            assert!(formatted.contains(&format!("codeInlayParameterHints: {params},")));

            let roundtripped = parse_hub_config(&formatted).expect("roundtrip hub.hson");
            assert_eq!(roundtripped.code_inlay_hints, master);
            assert_eq!(roundtripped.code_inlay_type_hints, types);
            assert_eq!(roundtripped.code_inlay_parameter_hints, params);
        }
    }

    #[test]
    fn workspace_session_never_persists_virtual_builtin_tabs() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_editor_test_builtin_session_{}",
            unix_now_secs()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let sess_path = tmp.join(WORKSPACE_SESSION_FILE);

        let session = WorkspaceSession {
            open_tabs: vec![
                "scripts/entry.hks".into(),
                "builtin://dialogue.hks".into(),
                "builtin://scene.hks".into(),
            ],
            active_tab: Some("builtin://dialogue.hks".into()),
            ..Default::default()
        };
        save_workspace_session(&sess_path, &session).unwrap();
        let reloaded = load_workspace_session(&sess_path).unwrap();
        assert_eq!(reloaded.open_tabs, vec!["scripts/entry.hks".to_string()]);
        assert_eq!(reloaded.active_tab, None);

        let _ = fs::remove_dir_all(&tmp);
    }
}
