//! HDP Release Package builder for Hiraku Editor.
//!
//! Builds standard `.hdp` archives under `<workspace>/build/` with:
//! 1. Automatic exclusion of raw `.psd` source files (replacing them with `temp/psd_cache/`
//!    exported PNGs and `.texture.hson` / `.char.hson` descriptors).
//! 2. Automatic detection of non-standard video assets (`.mp4`, `.mov`, `.m4v`, or non-AV1/Opus
//!    streams) and external CLI transcoding via the system `ffmpeg` binary (no GPL/LGPL linkage)
//!    into standard Hiraku `webm` (AV1 + Opus), cached under `temp/video_cache/` and rewritten in
//!    packaged `.movie.hson` descriptors.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use bevy::platform::time::Instant;

use hiraku_hdp::{PackOptions, PackageBuilder};
use hiraku_video::container::MediaBytes;

use crate::model::asset_import::normalize_asset_slug;
use crate::model::psd::sync_project_psd_caches;

#[derive(Clone, Debug)]
pub struct HdpBuildOptions {
    /// Optional explicit path to the `ffmpeg` binary; defaults to `"ffmpeg"` on `PATH`.
    pub ffmpeg_bin: Option<PathBuf>,
    /// SVT-AV1 / libaom CRF quality (lower = higher quality; default 32).
    pub av1_crf: u8,
    /// SVT-AV1 speed preset (0..=13; default 8 for balanced speed & quality).
    pub av1_preset: u8,
    /// Optional explicit output `.hdp` path; defaults to `<build_dir>/<slug>.hdp`.
    pub output_path: Option<PathBuf>,
}

impl Default for HdpBuildOptions {
    fn default() -> Self {
        Self {
            ffmpeg_bin: None,
            av1_crf: 32,
            av1_preset: 8,
            output_path: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HdpBuildReport {
    pub output_path: PathBuf,
    pub total_files: usize,
    pub archive_bytes: u64,
    pub excluded_psd_files: Vec<String>,
    pub included_psd_outputs: usize,
    pub transcoded_videos: Vec<(String, String)>,
    pub warnings: Vec<String>,
    pub elapsed_ms: u128,
}

const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "mkva", "webma"];

fn is_video_path(rel: &str) -> bool {
    Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTENSIONS.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
}

fn is_psd_path(rel: &str) -> bool {
    Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("psd"))
}

/// Pack `project_root` into a standard `.hdp` archive while excluding `.psd` sources, merging
/// `temp/psd_cache/` outputs, and transcoding any non-standard video files via the system `ffmpeg`
/// binary into `webm` (AV1 + Opus).
pub fn build_hdp_package(
    project_root: &Path,
    temp_dir: &Path,
    build_dir: &Path,
    project_name: &str,
    options: &HdpBuildOptions,
) -> Result<HdpBuildReport, String> {
    let start = Instant::now();
    if !project_root.is_dir() {
        return Err(format!(
            "project asset root `{}` does not exist",
            project_root.display()
        ));
    }
    fs::create_dir_all(build_dir).map_err(|e| format!("failed to create build dir: {e}"))?;

    // 1. Refresh PSD caches under `temp/psd_cache/`.
    let psd_sync = sync_project_psd_caches(project_root, temp_dir);
    let mut warnings = psd_sync.warnings.clone();

    // 2. Walk `project_root` recursively.
    let mut all_project_files = Vec::new();
    collect_files_recursive(project_root, project_root, &mut all_project_files);
    all_project_files.sort();

    let mut excluded_psd_files = Vec::new();
    let mut transcoded_videos: Vec<(String, String)> = Vec::new();
    // Map original virtual video path -> replacement virtual `.webm` path for `.movie.hson` rewriting.
    let mut video_rewrites: BTreeMap<String, String> = BTreeMap::new();
    // Final virtual path -> raw bytes to pack.
    let mut staged_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut deferred_movie_descs: Vec<(String, PathBuf)> = Vec::new();

    for rel in all_project_files {
        if is_psd_path(&rel) {
            excluded_psd_files.push(rel);
            continue;
        }
        let abs = project_root.join(&rel);
        if rel.ends_with(".movie.hson") {
            deferred_movie_descs.push((rel, abs));
            continue;
        }
        if is_video_path(&rel) {
            let bytes = fs::read(&abs).map_err(|e| format!("failed to read `{rel}`: {e}"))?;
            let ext = Path::new(&rel)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("mkv");
            let is_standard = hiraku_video::inspect_video_stream(MediaBytes::new(bytes.clone()), ext)
                .map(|info| info.is_standard_hiraku)
                .unwrap_or(false);
            if is_standard {
                staged_files.insert(rel, bytes);
            } else {
                let target_rel = replace_extension_with_webm(&rel);
                let cached = transcode_video_to_av1_opus_cached(
                    &abs,
                    &bytes,
                    temp_dir,
                    options,
                )?;
                let transcoded_bytes = fs::read(&cached)
                    .map_err(|e| format!("failed to read transcoded video `{}`: {e}", cached.display()))?;
                video_rewrites.insert(rel.clone(), target_rel.clone());
                transcoded_videos.push((rel, target_rel.clone()));
                staged_files.insert(target_rel, transcoded_bytes);
            }
            continue;
        }

        let bytes = fs::read(&abs).map_err(|e| format!("failed to read `{rel}`: {e}"))?;
        staged_files.insert(rel, bytes);
    }

    // 3. Rewrite any `.movie.hson` descriptors pointing to transcoded videos.
    for (rel, abs) in deferred_movie_descs {
        let mut text = fs::read_to_string(&abs)
            .map_err(|e| format!("failed to read `{rel}`: {e}"))?;
        let parent_dir = Path::new(&rel)
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        for (old_virt, new_virt) in &video_rewrites {
            let old_name = Path::new(old_virt)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(old_virt);
            let new_name = Path::new(new_virt)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(new_virt);
            let same_dir = Path::new(old_virt)
                .parent()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default()
                == parent_dir;
            if text.contains(old_virt) {
                text = text.replace(old_virt, new_virt);
            } else if same_dir && text.contains(old_name) {
                text = text.replace(old_name, new_name);
            }
        }
        staged_files.insert(rel, text.into_bytes());
    }

    // 4. Merge PSD-derived PNGs & `.hson` descriptors from `temp/psd_cache/` without overwriting explicit files.
    let mut included_psd_outputs = 0usize;
    let mut seen: BTreeSet<String> = staged_files.keys().cloned().collect();
    for (virt, disk) in &psd_sync.virtual_files {
        if !seen.insert(virt.clone()) {
            warnings.push(format!(
                "PSD cache output `{virt}` skipped because project already defines that path"
            ));
            continue;
        }
        let bytes = fs::read(disk)
            .map_err(|e| format!("failed to read PSD cache output `{virt}`: {e}"))?;
        staged_files.insert(virt.clone(), bytes);
        included_psd_outputs += 1;
    }

    // 5. Pack into `.hdp` using `hiraku_hdp::PackageBuilder`.
    let total_files = staged_files.len();
    let mut builder = PackageBuilder::new();
    for (virt, bytes) in staged_files {
        builder
            .add_file(virt, bytes)
            .map_err(|e| format!("HDP add_file failed: {e}"))?;
    }

    let slug = normalize_asset_slug(project_name);
    let output_path = options
        .output_path
        .clone()
        .unwrap_or_else(|| build_dir.join(format!("{slug}.hdp")));
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create output dir: {e}"))?;
    }

    let pkg = builder
        .build(PackOptions::default())
        .map_err(|e| format!("HDP build failed: {e}"))?;
    hiraku_hdp::write_package(&output_path, &pkg)
        .map_err(|e| format!("HDP write failed: {e}"))?;
    let archive_bytes = fs::metadata(&output_path).map(|m| m.len()).unwrap_or(0);

    Ok(HdpBuildReport {
        output_path,
        total_files,
        archive_bytes,
        excluded_psd_files,
        included_psd_outputs,
        transcoded_videos,
        warnings,
        elapsed_ms: start.elapsed().as_millis(),
    })
}

fn replace_extension_with_webm(rel: &str) -> String {
    let p = Path::new(rel);
    let parent = p
        .parent()
        .map(|d| d.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    if parent.is_empty() {
        format!("{stem}.webm")
    } else {
        format!("{parent}/{stem}.webm")
    }
}

/// FNV-1a 64-bit content hash for deterministic `temp/video_cache/` keying.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Transcode a non-standard video into Hiraku's standard `webm` (AV1 + Opus) format by invoking
/// the system `ffmpeg` CLI executable as an external process (zero GPL/LGPL library linkage).
pub fn transcode_video_to_av1_opus_cached(
    src_path: &Path,
    src_bytes: &[u8],
    temp_dir: &Path,
    options: &HdpBuildOptions,
) -> Result<PathBuf, String> {
    let cache_dir = temp_dir.join("video_cache");
    fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("failed to create video_cache dir: {e}"))?;

    let hash = fnv1a_64(src_bytes);
    let cached_out = cache_dir.join(format!(
        "{hash:016x}_crf{}_p{}.webm",
        options.av1_crf, options.av1_preset
    ));
    if cached_out.is_file() && fs::metadata(&cached_out).is_ok_and(|m| m.len() > 0) {
        return Ok(cached_out);
    }

    let ffmpeg = options
        .ffmpeg_bin
        .as_deref()
        .unwrap_or_else(|| Path::new("ffmpeg"));

    let tmp_out = cache_dir.join(format!("{hash:016x}.tmp.webm"));
    let _ = fs::remove_file(&tmp_out);

    // Try fast `libsvtav1` first, falling back to `libaom-av1` if unavailable.
    let encoders: &[(&str, &[&str])] = &[
        ("libsvtav1", &["-preset"]),
        ("libaom-av1", &["-cpu-used"]),
    ];

    let mut last_err = String::new();
    for (vcodec, speed_flag) in encoders {
        let mut cmd = Command::new(ffmpeg);
        cmd.arg("-y")
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-i")
            .arg(src_path)
            .arg("-map")
            .arg("0:v:0")
            .arg("-map")
            .arg("0:a?")
            .arg("-c:v")
            .arg(vcodec)
            .arg("-crf")
            .arg(options.av1_crf.to_string())
            .arg(speed_flag[0])
            .arg(options.av1_preset.to_string())
            .arg("-pix_fmt")
            .arg("yuv420p")
            .arg("-c:a")
            .arg("libopus")
            .arg("-b:a")
            .arg("128k")
            .arg("-f")
            .arg("webm")
            .arg(&tmp_out);

        match cmd.output() {
            Ok(out) if out.status.success() && tmp_out.is_file() => {
                fs::rename(&tmp_out, &cached_out)
                    .map_err(|e| format!("failed to finalize transcoded video: {e}"))?;
                return Ok(cached_out);
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                last_err = format!("ffmpeg ({vcodec}) failed: {stderr}");
                let _ = fs::remove_file(&tmp_out);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(
                    "system `ffmpeg` CLI binary not found on PATH; install ffmpeg to transcode non-standard videos to AV1+Opus during HDP build".to_string(),
                );
            }
            Err(err) => {
                last_err = format!("failed to execute ffmpeg: {err}");
            }
        }
    }

    Err(last_err)
}

fn collect_files_recursive(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".DS_Store" || name_str == "Thumbs.db" || name_str.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_files_recursive(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdp_build_excludes_psd_includes_temp_cache_and_transcodes_mp4_via_ffmpeg() {
        let tmp = std::env::temp_dir().join(format!("hiraku_hdp_build_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let project = tmp.join("project");
        let temp = tmp.join("temp");
        let build = tmp.join("build");
        fs::create_dir_all(project.join("textures")).unwrap();
        fs::create_dir_all(project.join("movies")).unwrap();
        fs::write(project.join("startup.hks"), "log(\"hi\")\n").unwrap();

        // Add a minimal synthetic 4x4 PSD file.
        let minimal_psd = build_minimal_flat_psd();
        fs::write(project.join("textures/ui_frame.psd"), &minimal_psd).unwrap();

        // Generate a tiny 0.3s H.264 + AAC `.mp4` via system `ffmpeg` if available.
        let mp4_path = project.join("movies/op_raw.mp4");
        let has_ffmpeg = Command::new("ffmpeg")
            .args([
                "-y", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "color=c=blue:s=64x64:d=0.3:r=15",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.3",
                "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-b:a", "64k",
                mp4_path.to_str().unwrap(),
            ])
            .status()
            .is_ok_and(|s| s.success());
        if has_ffmpeg {
            fs::write(
                project.join("movies/op.movie.hson"),
                ".{ name: \"op\", video: \"op_raw.mp4\" }\n",
            )
            .unwrap();
        }

        let report = build_hdp_package(&project, &temp, &build, "Test VN", &HdpBuildOptions::default())
            .expect("build HDP package");

        assert!(report.output_path.is_file());
        assert_eq!(report.excluded_psd_files, vec!["textures/ui_frame.psd"]);
        assert!(report.included_psd_outputs >= 2); // PNG + .texture.hson

        // Read back the HDP archive and verify contents!
        let reader = hiraku_hdp::Archive::open(&report.output_path).expect("open HDP");
        assert!(reader.read_file("textures/ui_frame.psd").is_err(), "PSD must be excluded from HDP");
        assert!(reader.read_file("textures/ui_frame.png").is_ok(), "PSD exported PNG must be packed");
        assert!(reader.read_file("textures/ui_frame.texture.hson").is_ok(), "PSD exported descriptor must be packed");

        if has_ffmpeg {
            assert_eq!(
                report.transcoded_videos,
                vec![("movies/op_raw.mp4".to_string(), "movies/op_raw.webm".to_string())]
            );
            assert!(reader.read_file("movies/op_raw.mp4").is_err(), "raw mp4 excluded after transcode");
            let webm_bytes = reader.read_file("movies/op_raw.webm").expect("transcoded webm packed");
            let info = hiraku_video::inspect_video_stream(MediaBytes::new(webm_bytes), "webm")
                .expect("inspect transcoded webm");
            assert!(info.is_standard_hiraku, "transcoded video must be standard AV1+Opus WebM: {info:?}");
            let desc = String::from_utf8(reader.read_file("movies/op.movie.hson").unwrap()).unwrap();
            assert!(desc.contains("op_raw.webm"), "movie descriptor should be rewritten: {desc}");
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    fn build_minimal_flat_psd() -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"8BPS");
        buf.extend_from_slice(&1u16.to_be_bytes());
        buf.extend_from_slice(&[0u8; 6]);
        buf.extend_from_slice(&4u16.to_be_bytes());
        buf.extend_from_slice(&4u32.to_be_bytes());
        buf.extend_from_slice(&4u32.to_be_bytes());
        buf.extend_from_slice(&8u16.to_be_bytes());
        buf.extend_from_slice(&3u16.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes()); // color mode
        buf.extend_from_slice(&0u32.to_be_bytes()); // resources
        buf.extend_from_slice(&0u32.to_be_bytes()); // layer/mask
        buf.extend_from_slice(&0u16.to_be_bytes()); // raw merged image
        buf.extend_from_slice(&vec![200u8; 4 * 4 * 4]);
        buf
    }
}
