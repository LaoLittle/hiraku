//! Cross-platform per-run file logging for `hiraku_app` (desktop, iOS, Android).
//!
//! Each application run creates a fresh timestamped `.log` file under
//! `<app_storage_dir>/logs/` and attaches a `tracing_subscriber` layer via
//! Bevy's [`LogPlugin::custom_layer`], so `stderr` / Android `logcat` / iOS
//! `oslog` remain intact while every run is also persisted to disk.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use bevy::{
    log::{BoxedLayer, DEFAULT_FILTER, Level, LogPlugin, tracing_subscriber},
    prelude::*,
};

use crate::launcher::library::app_storage_dir;

const LOGS_SUBDIR: &str = "logs";
const LOG_FILE_PREFIX: &str = "hiraku-";
const LOG_FILE_EXT: &str = ".log";

/// Maximum bytes loaded into the in-app log viewer at once (keeps mobile UI responsive).
pub(crate) const MAX_LOG_PREVIEW_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogFileEntry {
    pub(crate) path: PathBuf,
    pub(crate) file_name: String,
    pub(crate) size_bytes: u64,
    pub(crate) modified_secs: u64,
    pub(crate) is_current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogFileContent {
    pub(crate) text: String,
    pub(crate) total_bytes: u64,
    pub(crate) truncated_head_bytes: u64,
}

/// Shared writable handle to the current run's log file.
#[derive(Clone)]
struct SharedLogFile(Arc<Mutex<File>>);

struct LockedLogWriter<'a>(std::sync::MutexGuard<'a, File>);

impl Write for LockedLogWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.0.write(buf)?;
        let _ = self.0.flush();
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedLogFile {
    type Writer = LockedLogWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        let guard = match self.0.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        LockedLogWriter(guard)
    }
}

static ACTIVE_LOG_FILE: OnceLock<(PathBuf, SharedLogFile)> = OnceLock::new();
static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

/// Directory where per-run log files are stored on the current platform.
pub(crate) fn logs_dir() -> PathBuf {
    app_storage_dir().join(LOGS_SUBDIR)
}

/// Returns the active session's log file path, if initialized.
pub(crate) fn current_log_file() -> Option<PathBuf> {
    ACTIVE_LOG_FILE.get().map(|(path, _)| path.clone())
}

/// Builds a configured Bevy [`LogPlugin`] that mirrors logs into a fresh per-run file.
pub(crate) fn log_plugin() -> LogPlugin {
    LogPlugin {
        custom_layer: file_log_layer,
        ..default()
    }
}

/// Custom tracing layer installed by [`LogPlugin::custom_layer`].
///
/// Works across desktop, Android, and iOS (`fmt_layer` is skipped on iOS by Bevy,
/// whereas `custom_layer` runs on every platform).
pub(crate) fn file_log_layer(_app: &mut App) -> Option<BoxedLayer> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        use tracing_subscriber::Layer;

        let (_path, writer) = get_or_create_session_log_file()?;
        install_panic_log_hook(writer.clone());

        let filter = build_file_env_filter();
        let layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_target(true)
            .with_writer(writer)
            .with_filter(filter);
        Some(Box::new(layer))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn build_file_env_filter() -> tracing_subscriber::EnvFilter {
    use tracing_subscriber::EnvFilter;

    let default_filters =
        EnvFilter::builder().parse_lossy(format!("{},{}", Level::INFO, DEFAULT_FILTER));
    let env_filters = std::env::var(EnvFilter::DEFAULT_ENV).unwrap_or_default();
    env_filters
        .split(',')
        .filter(|s| !s.is_empty())
        .try_fold(default_filters.clone(), |filters, directive| {
            directive.parse().map(|d| filters.add_directive(d))
        })
        .unwrap_or(default_filters)
}

#[cfg(not(target_arch = "wasm32"))]
fn get_or_create_session_log_file() -> Option<(PathBuf, SharedLogFile)> {
    if let Some((path, writer)) = ACTIVE_LOG_FILE.get() {
        return Some((path.clone(), writer.clone()));
    }
    let dir = logs_dir();
    let (path, file) = create_run_log_file_in(&dir).ok()?;
    let shared = SharedLogFile(Arc::new(Mutex::new(file)));
    let _ = ACTIVE_LOG_FILE.set((path, shared));
    ACTIVE_LOG_FILE
        .get()
        .map(|(p, w)| (p.clone(), w.clone()))
}

#[cfg(not(target_arch = "wasm32"))]
fn install_panic_log_hook(writer: SharedLogFile) {
    PANIC_HOOK_INSTALLED.get_or_init(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let timestamp = format_utc_timestamp(SystemTime::now());
            let mut guard = match writer.0.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let _ = writeln!(guard, "{timestamp} PANIC {info}");
            let _ = guard.flush();
            drop(guard);
            previous(info);
        }));
    });
}

/// Creates a guaranteed-unique `.log` file for a single run inside `dir` and writes
/// a compact session header.
pub(crate) fn create_run_log_file_in(dir: &Path) -> io::Result<(PathBuf, File)> {
    fs::create_dir_all(dir)?;
    let now = SystemTime::now();
    let stamp = format_filename_timestamp(now);
    let pid = std::process::id();

    for attempt in 0u32..1000 {
        let file_name = if attempt == 0 {
            format!("{LOG_FILE_PREFIX}{stamp}-{pid}{LOG_FILE_EXT}")
        } else {
            format!("{LOG_FILE_PREFIX}{stamp}-{pid}-{attempt}{LOG_FILE_EXT}")
        };
        let path = dir.join(&file_name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let header_time = format_utc_timestamp(now);
                let _ = writeln!(
                    file,
                    "=== Hiraku session started {header_time} (v{}, {}/{}, pid={pid}) ===",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                );
                let _ = file.flush();
                return Ok((path, file));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not allocate unique log filename",
    ))
}

/// Lists all `.log` files in `dir`, sorted newest first.
pub(crate) fn list_log_files_in(dir: &Path, current: Option<&Path>) -> Vec<LogFileEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if !file_name.ends_with(LOG_FILE_EXT) {
            continue;
        }
        let metadata = item.metadata().ok();
        let size_bytes = metadata.as_ref().map_or(0, fs::Metadata::len);
        let modified_secs = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let is_current = current.is_some_and(|cur| cur == path);
        entries.push(LogFileEntry {
            path,
            file_name,
            size_bytes,
            modified_secs,
            is_current,
        });
    }
    entries.sort_by(|a, b| {
        b.is_current
            .cmp(&a.is_current)
            .then_with(|| b.modified_secs.cmp(&a.modified_secs))
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    entries
}

/// Reads a log file for in-app viewing. If the file exceeds `max_bytes`, reads the
/// trailing `max_bytes` starting at the next UTF-8 line boundary.
pub(crate) fn read_log_file_preview(path: &Path, max_bytes: usize) -> Result<LogFileContent, String> {
    let mut file = File::open(path).map_err(|e| format!("Failed to open log file: {e}"))?;
    let total_bytes = file
        .metadata()
        .map_err(|e| format!("Failed to read log metadata: {e}"))?
        .len();

    let mut truncated_head_bytes = 0u64;
    let mut buf = Vec::new();
    if total_bytes > max_bytes as u64 {
        let start = total_bytes - max_bytes as u64;
        file.seek(SeekFrom::Start(start))
            .map_err(|e| format!("Failed to seek log file: {e}"))?;
        file.read_to_end(&mut buf)
            .map_err(|e| format!("Failed to read log file: {e}"))?;
        // Advance past any partial leading line so UTF-8 and line boundaries stay clean.
        if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            truncated_head_bytes = start + (nl as u64) + 1;
            buf.drain(..=nl);
        } else {
            truncated_head_bytes = start;
        }
    } else {
        file.read_to_end(&mut buf)
            .map_err(|e| format!("Failed to read log file: {e}"))?;
    }

    let text = String::from_utf8_lossy(&buf).into_owned();
    Ok(LogFileContent {
        text,
        total_bytes,
        truncated_head_bytes,
    })
}

/// Deletes a single log file (refusing to delete the currently active session's file).
pub(crate) fn delete_log_file(path: &Path, current: Option<&Path>) -> Result<(), String> {
    if current.is_some_and(|cur| cur == path) {
        return Err("Cannot delete the active session's log file".to_string());
    }
    fs::remove_file(path).map_err(|e| format!("Failed to delete log file: {e}"))
}

/// Deletes all `.log` files in `dir` except `keep_current`. Returns how many were removed.
pub(crate) fn clear_old_log_files_in(dir: &Path, keep_current: Option<&Path>) -> usize {
    let entries = list_log_files_in(dir, keep_current);
    let mut removed = 0usize;
    for entry in entries {
        if entry.is_current {
            continue;
        }
        if fs::remove_file(&entry.path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn utc_components(time: SystemTime) -> (i32, u32, u32, u32, u32, u32) {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC, zero external dependencies).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(month <= 2)) as i32;
    (year, month, day, hour, minute, second)
}

fn format_filename_timestamp(time: SystemTime) -> String {
    let (y, m, d, hh, mm, ss) = utc_components(time);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

fn format_utc_timestamp(time: SystemTime) -> String {
    let (y, m, d, hh, mm, ss) = utc_components(time);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "hiraku_log_test_{tag}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp log dir");
        dir
    }

    #[test]
    fn each_run_creates_a_distinct_log_file_and_lists_newest_first() {
        let dir = temp_log_dir("distinct");
        let (first_path, mut first_file) = create_run_log_file_in(&dir).expect("first log");
        writeln!(first_file, "first line").unwrap();
        drop(first_file);

        let (second_path, mut second_file) = create_run_log_file_in(&dir).expect("second log");
        writeln!(second_file, "second line").unwrap();
        drop(second_file);

        assert_ne!(first_path, second_path);
        let listed = list_log_files_in(&dir, Some(&second_path));
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].path, second_path);
        assert!(listed[0].is_current);
        assert_eq!(listed[1].path, first_path);
        assert!(!listed[1].is_current);

        let preview = read_log_file_preview(&first_path, 4096).expect("read preview");
        assert!(preview.text.contains("Hiraku session started"));
        assert!(preview.text.contains("first line"));
        assert_eq!(preview.truncated_head_bytes, 0);

        // Clearing old logs preserves the active run's file.
        let removed = clear_old_log_files_in(&dir, Some(&second_path));
        assert_eq!(removed, 1);
        let remaining = list_log_files_in(&dir, Some(&second_path));
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].path, second_path);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_truncates_large_files_at_line_boundary() {
        let dir = temp_log_dir("truncate");
        let path = dir.join("hiraku-large.log");
        let mut content = String::new();
        for i in 0..500 {
            content.push_str(&format!("line-{i:04}: some log payload text\n"));
        }
        fs::write(&path, &content).unwrap();

        let preview = read_log_file_preview(&path, 256).expect("truncated preview");
        assert!(preview.truncated_head_bytes > 0);
        assert!(preview.text.contains("line-0499"));
        assert!(!preview.text.contains("line-0000"));
        assert!(preview.text.starts_with("line-"));

        let _ = fs::remove_dir_all(&dir);
    }
}
