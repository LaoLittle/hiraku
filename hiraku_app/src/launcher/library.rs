//! Persistent HDP game library storage, metadata scanning, and streaming import.
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use hiraku_hdp::Archive;

use super::PickedHdp;

const LIBRARY_SUBDIR: &str = "library";
const GAMES_DATA_SUBDIR: &str = "games";
const IMPORT_TMP_PREFIX: &str = ".importing-";
const COPY_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct LibraryEntry {
    pub(crate) entry_id: String,
    pub(crate) hdp_path: PathBuf,
    pub(crate) file_name: String,
    pub(crate) display_name: String,
    pub(crate) storage_namespace: String,
    pub(crate) icon_bytes: Option<Vec<u8>>,
    pub(crate) total_bytes: u64,
    pub(crate) volume_count: u32,
}

#[derive(Debug)]
pub(crate) struct ImportProgress {
    pub(crate) display_name: String,
    pub(crate) copied_bytes: AtomicU64,
    pub(crate) total_bytes: AtomicU64,
    pub(crate) result: Mutex<Option<Result<LibraryEntry, String>>>,
}

impl ImportProgress {
    pub(crate) fn fraction(&self) -> f32 {
        let total = self.total_bytes.load(Ordering::Acquire);
        if total == 0 {
            return 0.0;
        }
        let copied = self.copied_bytes.load(Ordering::Acquire).min(total);
        (copied as f64 / total as f64) as f32
    }

    pub(crate) fn copied(&self) -> u64 {
        self.copied_bytes.load(Ordering::Acquire)
    }

    pub(crate) fn total(&self) -> u64 {
        self.total_bytes.load(Ordering::Acquire)
    }

    pub(crate) fn take_result(&self) -> Option<Result<LibraryEntry, String>> {
        self.result.lock().ok()?.take()
    }
}

/// Resolves Hiraku's own persistent storage root for imported packages and per-game saves.
pub(crate) fn app_storage_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(dir) = bevy::android::ANDROID_APP
            .get()
            .and_then(|app| app.internal_data_path())
        {
            return dir;
        }
        return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    }

    #[cfg(target_os = "ios")]
    {
        // `hiraku_ios_create` sets current_dir to the app's persistent data directory.
        return std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Hiraku");
        }
        return std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".hiraku");
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .filter(|v| !v.is_empty())
        {
            return PathBuf::from(appdata).join("Hiraku");
        }
        return std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".hiraku");
    }

    #[cfg(all(
        not(target_os = "android"),
        not(target_os = "ios"),
        not(target_os = "macos"),
        not(target_os = "windows"),
        not(target_arch = "wasm32")
    ))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("hiraku");
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("hiraku");
        }
        return std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".hiraku");
    }

    #[cfg(target_arch = "wasm32")]
    {
        PathBuf::from(".")
    }
}

pub(crate) fn library_dir() -> PathBuf {
    app_storage_dir().join(LIBRARY_SUBDIR)
}

pub(crate) fn game_data_dir(storage_namespace: &str) -> PathBuf {
    let safe = sanitize_identifier(storage_namespace);
    app_storage_dir().join(GAMES_DATA_SUBDIR).join(safe)
}

pub(crate) fn sanitize_identifier(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() || ch == '.' {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "game".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

pub(crate) fn display_stem_from_filename(file_name: &str) -> String {
    let path = Path::new(file_name);
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(file_name)
        .to_string()
}

pub(crate) fn sanitize_hdp_filename(file_name: &str) -> String {
    let base = Path::new(file_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("game.hdp");
    let stem = display_stem_from_filename(base);
    let clean: String = stem
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => ch,
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        "game.hdp".to_string()
    } else {
        format!("{trimmed}.hdp")
    }
}

pub(crate) fn volume_filename(main_name: &str, volume_index: usize) -> String {
    if volume_index == 0 {
        main_name.to_string()
    } else {
        format!("{main_name}.{volume_index:03}")
    }
}

pub(crate) fn resolve_desktop_volumes(main_path: &Path) -> Result<Vec<PathBuf>, String> {
    if !main_path.is_file() {
        return Err(format!("HDP file not found: {}", main_path.display()));
    }
    let mut file = File::open(main_path)
        .map_err(|e| format!("Failed to open {}: {e}", main_path.display()))?;
    let count = Archive::read_volume_count(&mut file)
        .map_err(|e| format!("Invalid HDP package: {e}"))?;
    let mut volumes = Vec::with_capacity(count as usize);
    volumes.push(main_path.to_path_buf());
    for index in 1..count {
        let mut path_os = main_path.as_os_str().to_os_string();
        path_os.push(format!(".{index:03}"));
        let volume = PathBuf::from(path_os);
        if !volume.is_file() {
            let expected = volume
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("continuation volume");
            return Err(format!("Missing continuation volume: {expected}"));
        }
        volumes.push(volume);
    }
    Ok(volumes)
}

pub(crate) fn inspect_entry(entry_id: String, hdp_path: PathBuf) -> Result<LibraryEntry, String> {
    let archive = Archive::open(&hdp_path)
        .map_err(|e| format!("Failed to inspect {}: {e}", hdp_path.display()))?;
    let meta = hiraku_engine::read_hdp_metadata(&archive);
    let file_name = hdp_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("game.hdp")
        .to_string();
    let stem = display_stem_from_filename(&file_name);
    let display_name = meta.name.unwrap_or_else(|| stem.clone());
    let storage_namespace =
        sanitize_identifier(meta.id.as_deref().unwrap_or(&stem));
    let icon_bytes = meta
        .icon
        .as_deref()
        .and_then(|path| hiraku_engine::read_hdp_icon(&archive, path));
    let volume_count = archive.index().volume_count;
    let mut total_bytes = fs::metadata(&hdp_path).map(|m| m.len()).unwrap_or(0);
    for index in 1..volume_count {
        let mut vol = hdp_path.as_os_str().to_os_string();
        vol.push(format!(".{index:03}"));
        total_bytes = total_bytes.saturating_add(
            fs::metadata(PathBuf::from(vol))
                .map(|m| m.len())
                .unwrap_or(0),
        );
    }
    Ok(LibraryEntry {
        entry_id,
        hdp_path,
        file_name,
        display_name,
        storage_namespace,
        icon_bytes,
        total_bytes,
        volume_count,
    })
}

pub(crate) fn scan_library(root: &Path) -> Vec<LibraryEntry> {
    let Ok(read_dir) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for dir_entry in read_dir.flatten() {
        let path = dir_entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(IMPORT_TMP_PREFIX) {
            let _ = fs::remove_dir_all(&path);
            continue;
        }
        if !path.is_dir() {
            continue;
        }
        let Some(hdp_path) = find_main_hdp_in_dir(&path) else {
            continue;
        };
        if let Ok(entry) = inspect_entry(name.to_string(), hdp_path) {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.entry_id.cmp(&b.entry_id))
    });
    entries
}

fn find_main_hdp_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("hdp"))
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

pub(crate) fn delete_library_entry(root: &Path, entry_id: &str) -> Result<(), String> {
    if entry_id.is_empty()
        || entry_id.contains('/')
        || entry_id.contains('\\')
        || entry_id == "."
        || entry_id == ".."
    {
        return Err("Invalid library entry id".to_string());
    }
    let target = root.join(entry_id);
    if !target.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&target).map_err(|e| format!("Failed to delete imported game: {e}"))
}

fn unique_entry_id(root: &Path, base_stem: &str) -> String {
    let base = sanitize_identifier(base_stem);
    if !root.join(&base).exists() {
        return base;
    }
    for suffix in 2..10_000 {
        let candidate = format!("{base}-{suffix}");
        if !root.join(&candidate).exists() {
            return candidate;
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{base}-{stamp}")
}

/// Spawns a background streaming copy into `root`, updating `ImportProgress` and calling `wake`.
pub(crate) fn start_import(
    root: PathBuf,
    package: PickedHdp,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Arc<ImportProgress> {
    let display_name = match &package {
        PickedHdp::Paths { display_name, .. } | PickedHdp::Files { display_name, .. } => {
            display_name.clone()
        }
    };
    let progress = Arc::new(ImportProgress {
        display_name,
        copied_bytes: AtomicU64::new(0),
        total_bytes: AtomicU64::new(0),
        result: Mutex::new(None),
    });
    let progress_bg = progress.clone();
    std::thread::spawn(move || {
        let outcome = run_import_blocking(&root, package, &progress_bg, wake.as_deref());
        if let Ok(mut guard) = progress_bg.result.lock() {
            *guard = Some(outcome);
        }
        if let Some(wake) = wake {
            wake();
        }
    });
    progress
}

fn run_import_blocking(
    root: &Path,
    package: PickedHdp,
    progress: &ImportProgress,
    wake: Option<&(dyn Fn() + Send + Sync)>,
) -> Result<LibraryEntry, String> {
    fs::create_dir_all(root).map_err(|e| format!("Failed to create library directory: {e}"))?;

    let (raw_name, mut sources): (String, Vec<File>) = match package {
        PickedHdp::Paths {
            display_name,
            volumes,
        } => {
            let mut files = Vec::with_capacity(volumes.len());
            for path in volumes {
                files.push(
                    File::open(&path)
                        .map_err(|e| format!("Failed to open {}: {e}", path.display()))?,
                );
            }
            (display_name, files)
        }
        PickedHdp::Files {
            display_name,
            volumes,
        } => (display_name, volumes),
    };

    if sources.is_empty() {
        return Err("No HDP files selected".to_string());
    }

    let total: u64 = sources
        .iter()
        .map(|f| f.metadata().map(|m| m.len()).unwrap_or(0))
        .sum();
    progress.total_bytes.store(total, Ordering::Release);
    if let Some(wake) = wake {
        wake();
    }

    let main_name = sanitize_hdp_filename(&raw_name);
    let stem = display_stem_from_filename(&main_name);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = root.join(format!("{IMPORT_TMP_PREFIX}{stamp}"));
    fs::create_dir_all(&staging)
        .map_err(|e| format!("Failed to prepare import staging folder: {e}"))?;

    let copy_result = (|| -> Result<PathBuf, String> {
        let mut buffer = vec![0u8; COPY_CHUNK_BYTES];
        let mut copied_total = 0u64;
        let mut last_notified = 0u64;
        for (index, source) in sources.iter_mut().enumerate() {
            source
                .seek(SeekFrom::Start(0))
                .map_err(|e| format!("Failed to seek source volume {index}: {e}"))?;
            let dest_path = staging.join(volume_filename(&main_name, index));
            let mut dest = File::create(&dest_path)
                .map_err(|e| format!("Failed to create {}: {e}", dest_path.display()))?;
            loop {
                let n = source
                    .read(&mut buffer)
                    .map_err(|e| format!("Failed to read source volume {index}: {e}"))?;
                if n == 0 {
                    break;
                }
                dest.write_all(&buffer[..n])
                    .map_err(|e| format!("Failed to write {}: {e}", dest_path.display()))?;
                copied_total = copied_total.saturating_add(n as u64);
                progress.copied_bytes.store(copied_total, Ordering::Release);
                if copied_total.saturating_sub(last_notified) >= 4 * 1024 * 1024 {
                    last_notified = copied_total;
                    if let Some(wake) = wake {
                        wake();
                    }
                }
            }
            dest.flush()
                .map_err(|e| format!("Failed to flush {}: {e}", dest_path.display()))?;
        }
        let staged_main = staging.join(&main_name);
        Archive::open(&staged_main)
            .map_err(|e| format!("Imported HDP failed validation: {e}"))?;
        Ok(staged_main)
    })();

    if let Err(error) = copy_result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let entry_id = unique_entry_id(root, &stem);
    let final_dir = root.join(&entry_id);
    if let Err(error) = fs::rename(&staging, &final_dir) {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("Failed to finalize import: {error}"));
    }

    inspect_entry(entry_id, final_dir.join(&main_name))
}

pub(crate) fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_hdp::{PackOptions, PackageBuilder};

    fn temp_root(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("hiraku-launcher-test-{tag}-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn import_scan_and_delete_round_trip_with_settings_metadata() {
        let root = temp_root("roundtrip");
        let src_dir = root.join("src");
        let lib_dir = root.join("library");
        fs::create_dir_all(&src_dir).unwrap();

        let mut builder = PackageBuilder::new();
        builder
            .add_file(
                "settings.hson",
                br#".{ name: "Test Novel", icon: "icon.png", id: "test-novel" }"#,
            )
            .unwrap();
        builder.add_file("icon.png", b"fake-icon-bytes").unwrap();
        let pkg = builder.build(PackOptions::default()).unwrap();
        let src_hdp = src_dir.join("my_game.hdp");
        fs::write(&src_hdp, &pkg.volumes[0]).unwrap();

        let progress = start_import(
            lib_dir.clone(),
            PickedHdp::Paths {
                display_name: "my_game.hdp".into(),
                volumes: vec![src_hdp],
            },
            None,
        );
        let entry = loop {
            if let Some(res) = progress.take_result() {
                break res.expect("import succeeds");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };

        assert_eq!(entry.display_name, "Test Novel");
        assert_eq!(entry.storage_namespace, "test-novel");
        assert_eq!(entry.icon_bytes.as_deref(), Some(b"fake-icon-bytes".as_slice()));
        assert_eq!(entry.volume_count, 1);

        let scanned = scan_library(&lib_dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].display_name, "Test Novel");

        delete_library_entry(&lib_dir, &entry.entry_id).unwrap();
        assert!(scan_library(&lib_dir).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn falls_back_to_filename_when_settings_has_no_name_or_icon() {
        let root = temp_root("fallback");
        let lib_dir = root.join("library");
        let entry_dir = lib_dir.join("demo");
        fs::create_dir_all(&entry_dir).unwrap();

        let mut builder = PackageBuilder::new();
        builder.add_file("settings.hson", br#".{}"#).unwrap();
        let pkg = builder.build(PackOptions::default()).unwrap();
        let hdp_path = entry_dir.join("Summer Story.hdp");
        fs::write(&hdp_path, &pkg.volumes[0]).unwrap();

        let scanned = scan_library(&lib_dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].display_name, "Summer Story");
        assert!(scanned[0].icon_bytes.is_none());

        let _ = fs::remove_dir_all(&root);
    }
}
