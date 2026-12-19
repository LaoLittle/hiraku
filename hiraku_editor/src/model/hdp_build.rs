//! HDP package builder for Hiraku Editor.
//!
//! Packs project assets into `.hdp` archives under `<workspace>/build/`, automatically
//! merging cached PSD exports and converting non-standard videos via `ffmpeg` when needed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use bevy::platform::time::Instant;

use hiraku_hdp::PackOptions;
#[cfg(target_arch = "wasm32")]
use hiraku_hdp::PackageBuilder;
use hiraku_video::container::MediaBytes;

use crate::model::asset_import::normalize_asset_slug;
use crate::model::psd::sync_project_psd_caches;

/// UASTC quality level preset exposed by the editor's Build HDP popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UastcQualityPreset {
    Fast,
    Balanced,
    #[default]
    Quality,
}

impl UastcQualityPreset {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
        }
    }
}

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
    /// HDP archive packing options (compression method/level, volume split size, chunk size).
    pub pack: PackOptions,
    /// Encode referenced textures into UASTC KTX2 and rewrite packaged descriptors.
    pub uastc: bool,
    /// UASTC encoding quality preset (`Fast`, `Balanced`, `Quality`).
    pub uastc_quality: UastcQualityPreset,
    /// Enable UASTC RDO post-processing for smaller compressed archives.
    pub uastc_rdo: bool,
    /// Reuse on-disk content-addressed UASTC cache under `<temp_dir>/uastc_cache/`.
    pub uastc_cache: bool,
    /// Precompile `.hks` scripts into `.hiraku/bytecode.bhson` and omit source files.
    pub bytecode: bool,
}

impl Default for HdpBuildOptions {
    fn default() -> Self {
        Self {
            ffmpeg_bin: None,
            av1_crf: 32,
            av1_preset: 8,
            output_path: None,
            pack: PackOptions::default(),
            uastc: false,
            uastc_quality: UastcQualityPreset::default(),
            uastc_rdo: false,
            uastc_cache: true,
            bytecode: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HdpBuildReport {
    pub output_path: PathBuf,
    pub total_files: usize,
    pub archive_bytes: u64,
    pub volume_count: usize,
    pub uastc_enabled: bool,
    pub bytecode_enabled: bool,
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

/// Pack `project_root` into a standard `.hdp` archive, merging cached PSD outputs,
/// converting non-standard videos via `ffmpeg` when present, and optionally encoding
/// textures to UASTC KTX2 via `hiraku-tools`.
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

    // 2. Walk `project_root` recursively to detect PSDs & non-standard videos.
    let mut all_project_files = Vec::new();
    let mut has_skipped_junk = false;
    collect_files_recursive(
        project_root,
        project_root,
        &mut all_project_files,
        &mut has_skipped_junk,
    );
    all_project_files.sort();

    let mut excluded_psd_files = Vec::new();
    let mut transcoded_videos: Vec<(String, String)> = Vec::new();
    let mut video_rewrites: BTreeMap<String, String> = BTreeMap::new();
    let mut video_cache_paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut deferred_video_descs: Vec<(String, PathBuf)> = Vec::new();
    let mut passthrough_files: Vec<(String, PathBuf)> = Vec::new();

    for rel in all_project_files {
        if is_psd_path(&rel) {
            excluded_psd_files.push(rel);
            continue;
        }
        let abs = project_root.join(&rel);
        if is_video_referencing_descriptor(&rel) {
            deferred_video_descs.push((rel, abs));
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
                passthrough_files.push((rel, abs));
            } else {
                let target_rel = replace_extension_with_webm(&rel);
                let cached = transcode_video_to_av1_opus_cached(
                    &abs,
                    &bytes,
                    temp_dir,
                    options,
                )?;
                video_rewrites.insert(rel.clone(), target_rel.clone());
                transcoded_videos.push((rel, target_rel.clone()));
                video_cache_paths.insert(target_rel, cached);
            }
            continue;
        }
        passthrough_files.push((rel, abs));
    }

    let slug = normalize_asset_slug(project_name);
    let output_path = options
        .output_path
        .clone()
        .unwrap_or_else(|| build_dir.join(format!("{slug}.hdp")));
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create output dir: {e}"))?;
    }

    let needs_staging = has_skipped_junk
        || !excluded_psd_files.is_empty()
        || !psd_sync.virtual_files.is_empty()
        || !transcoded_videos.is_empty();

    let mut included_psd_outputs = 0usize;

    #[cfg(not(target_arch = "wasm32"))]
    {
        struct StageCleanup(Option<PathBuf>);
        impl Drop for StageCleanup {
            fn drop(&mut self) {
                if let Some(dir) = self.0.take() {
                    let _ = fs::remove_dir_all(dir);
                }
            }
        }

        let (pack_root, _stage_guard) = if needs_staging {
            let stage_dir = temp_dir.join(format!(
                "build_stage_{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&stage_dir);
            fs::create_dir_all(&stage_dir)
                .map_err(|e| format!("failed to create build staging dir: {e}"))?;

            let mut seen: BTreeSet<String> = BTreeSet::new();
            for (rel, abs) in &passthrough_files {
                seen.insert(rel.clone());
                stage_link_or_copy(abs, &stage_dir.join(rel))?;
            }
            for (rel, abs) in &deferred_video_descs {
                seen.insert(rel.clone());
                let dst = stage_dir.join(rel);
                if video_rewrites.is_empty() {
                    stage_link_or_copy(abs, &dst)?;
                } else {
                    let rewritten = rewrite_video_descriptor(rel, abs, &video_rewrites)?;
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("failed to create staging subdir: {e}"))?;
                    }
                    fs::write(&dst, rewritten)
                        .map_err(|e| format!("failed to write staged `{rel}`: {e}"))?;
                }
            }
            for (target_rel, cached) in &video_cache_paths {
                seen.insert(target_rel.clone());
                stage_link_or_copy(cached, &stage_dir.join(target_rel))?;
            }
            for (virt, disk) in &psd_sync.virtual_files {
                if !seen.insert(virt.clone()) {
                    warnings.push(format!(
                        "PSD cache output `{virt}` skipped because project already defines that path"
                    ));
                    continue;
                }
                stage_link_or_copy(disk, &stage_dir.join(virt))?;
                included_psd_outputs += 1;
            }
            (stage_dir.clone(), StageCleanup(Some(stage_dir)))
        } else {
            (project_root.to_path_buf(), StageCleanup(None))
        };

        let bytecode_bundle = if options.bytecode {
            let bytes = hiraku_engine::compile_project_bytecode_bundle(&pack_root)
                .map_err(|e| format!("Bytecode compilation failed:\n{e}"))?;
            Some((hiraku_engine::BYTECODE_BUNDLE_PATH.to_string(), bytes))
        } else {
            None
        };
        let cache_mode = if options.uastc_cache {
            hiraku_tools::pack::CacheMode::Dir(temp_dir.join("uastc_cache"))
        } else {
            hiraku_tools::pack::CacheMode::Disabled
        };
        let uastc_quality = match options.uastc_quality {
            UastcQualityPreset::Fast => hiraku_tools::pack::UastcQualityPreset::Fast,
            UastcQualityPreset::Balanced => hiraku_tools::pack::UastcQualityPreset::Balanced,
            UastcQualityPreset::Quality => hiraku_tools::pack::UastcQualityPreset::Quality,
        };
        let written = hiraku_tools::pack::directory_with_cache(
            &pack_root,
            &output_path,
            hiraku_tools::pack::Options {
                archive: options.pack.clone(),
                uastc: options.uastc,
                uastc_quality,
                uastc_rdo: options.uastc_rdo,
                bytecode_bundle,
            },
            cache_mode,
        )
        .map_err(|e| format!("HDP build failed: {e}"))?;

        return Ok(HdpBuildReport {
            output_path,
            total_files: written.index.files.len(),
            archive_bytes: written.stored_size(),
            volume_count: written.volume_count(),
            uastc_enabled: options.uastc,
            bytecode_enabled: options.bytecode,
            excluded_psd_files,
            included_psd_outputs,
            transcoded_videos,
            warnings,
            elapsed_ms: start.elapsed().as_millis(),
        });
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _ = needs_staging;
        let mut staged_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (rel, abs) in passthrough_files {
            let bytes = fs::read(&abs).map_err(|e| format!("failed to read `{rel}`: {e}"))?;
            staged_files.insert(rel, bytes);
        }
        for (rel, abs) in deferred_video_descs {
            let text = rewrite_video_descriptor(&rel, &abs, &video_rewrites)?;
            staged_files.insert(rel, text.into_bytes());
        }
        for (target_rel, cached) in video_cache_paths {
            let bytes = fs::read(&cached)
                .map_err(|e| format!("failed to read transcoded video `{}`: {e}", cached.display()))?;
            staged_files.insert(target_rel, bytes);
        }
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
        let total_files = staged_files.len();
        let mut builder = PackageBuilder::new();
        for (virt, bytes) in staged_files {
            builder
                .add_file(virt, bytes)
                .map_err(|e| format!("HDP add_file failed: {e}"))?;
        }
        let pkg = builder
            .build(options.pack.clone())
            .map_err(|e| format!("HDP build failed: {e}"))?;
        let volume_count = pkg.volumes.len();
        let archive_bytes: u64 = pkg.volumes.iter().map(|v| v.len() as u64).sum();
        hiraku_hdp::write_package(&output_path, &pkg)
            .map_err(|e| format!("HDP write failed: {e}"))?;

        Ok(HdpBuildReport {
            output_path,
            total_files,
            archive_bytes,
            volume_count,
            uastc_enabled: false,
            bytecode_enabled: false,
            excluded_psd_files,
            included_psd_outputs,
            transcoded_videos,
            warnings,
            elapsed_ms: start.elapsed().as_millis(),
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn stage_link_or_copy(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create staging subdir: {e}"))?;
    }
    if fs::hard_link(src, dst).is_err() {
        fs::copy(src, dst).map_err(|e| {
            format!(
                "failed to stage `{}` -> `{}`: {e}",
                src.display(),
                dst.display()
            )
        })?;
    }
    Ok(())
}

fn is_video_referencing_descriptor(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".movie.hson")
        || lower.ends_with(".char.hson")
        || lower.ends_with("/character.hson")
        || lower == "character.hson"
}

fn relative_from_dir(base_dir: &str, target_virt: &str) -> Option<String> {
    let base_parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    let target_parts: Vec<&str> = target_virt.split('/').filter(|s| !s.is_empty()).collect();
    if target_parts.is_empty() {
        return None;
    }
    let common = base_parts
        .iter()
        .zip(target_parts.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = Vec::new();
    for _ in common..base_parts.len() {
        out.push("..");
    }
    for seg in &target_parts[common..] {
        out.push(seg);
    }
    (!out.is_empty()).then(|| out.join("/"))
}

fn rewrite_video_descriptor(
    rel: &str,
    abs: &Path,
    video_rewrites: &BTreeMap<String, String>,
) -> Result<String, String> {
    let mut text =
        fs::read_to_string(abs).map_err(|e| format!("failed to read `{rel}`: {e}"))?;
    let parent_dir = Path::new(rel)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    for (old_virt, new_virt) in video_rewrites {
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
        }
        if let (Some(old_rel), Some(new_rel)) = (
            relative_from_dir(&parent_dir, old_virt),
            relative_from_dir(&parent_dir, new_virt),
        ) && old_rel != *old_virt
            && text.contains(&old_rel)
        {
            text = text.replace(&old_rel, &new_rel);
        } else if same_dir && text.contains(old_name) {
            text = text.replace(old_name, new_name);
        }
    }
    Ok(text)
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

    let hash_hex = blake3::hash(src_bytes).to_hex();
    let cached_out = cache_dir.join(format!(
        "{}_crf{}_p{}.webm",
        &hash_hex[..32],
        options.av1_crf,
        options.av1_preset
    ));
    if cached_out.is_file() && fs::metadata(&cached_out).is_ok_and(|m| m.len() > 0) {
        return Ok(cached_out);
    }

    let ffmpeg = options
        .ffmpeg_bin
        .as_deref()
        .unwrap_or_else(|| Path::new("ffmpeg"));

    let tmp_out = cache_dir.join(format!("{}.tmp.webm", &hash_hex[..32]));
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

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
    has_skipped_junk: &mut bool,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".DS_Store" || name_str == "Thumbs.db" || name_str.starts_with('.') {
            if name_str != ".hiraku-editor.hson" && name_str != ".hiraku-editor-recovery" {
                *has_skipped_junk = true;
            }
            continue;
        }
        if path.is_dir() {
            collect_files_recursive(root, &path, out, has_skipped_junk);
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

    #[test]
    fn hdp_build_packs_models_glb_gltf_bin_and_character_video_clips() {
        let tmp = std::env::temp_dir().join(format!(
            "hiraku_hdp_build_models_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let project = tmp.join("project");
        let temp = tmp.join("temp");
        let build = tmp.join("build");
        fs::create_dir_all(project.join("models/rig")).unwrap();
        fs::create_dir_all(project.join("characters/clips")).unwrap();
        fs::write(project.join("startup.hks"), "log(\"ok\")\n").unwrap();

        // Synthetic 3D glTF / GLB / BIN assets under `models/**`
        let minimal_glb = build_minimal_synthetic_glb();
        fs::write(project.join("models/hero.glb"), &minimal_glb).unwrap();
        fs::write(
            project.join("models/rig/prop.gltf"),
            "{\"asset\":{\"version\":\"2.0\"},\"buffers\":[{\"uri\":\"prop.bin\",\"byteLength\":4}]}",
        )
        .unwrap();
        fs::write(project.join("models/rig/prop.bin"), [1u8, 2, 3, 4]).unwrap();
        fs::write(project.join("models/.DS_Store"), b"junk").unwrap();
        fs::write(
            project.join("characters/hero_3d.char.hson"),
            ".{ name: \"hero_3d\", kind: \"gltf\", model: \"models/hero.glb\" }\n",
        )
        .unwrap();

        let clip_mp4 = project.join("characters/clips/idle.mp4");
        let has_ffmpeg = Command::new("ffmpeg")
            .args([
                "-y", "-hide_banner", "-loglevel", "error",
                "-f", "lavfi", "-i", "color=c=green:s=64x64:d=0.2:r=10",
                "-c:v", "libx264", "-pix_fmt", "yuv420p",
                clip_mp4.to_str().unwrap(),
            ])
            .status()
            .is_ok_and(|s| s.success());
        if has_ffmpeg {
            fs::write(
                project.join("characters/hero_vid.char.hson"),
                ".{ name: \"hero_vid\", kind: \"video\", motions: .{ idle: .{ clip: \"characters/clips/idle.mp4\", looped: true } } }\n",
            )
            .unwrap();
        }

        let report =
            build_hdp_package(&project, &temp, &build, "Models VN", &HdpBuildOptions::default())
                .expect("build HDP package with models");
        let reader = hiraku_hdp::Archive::open(&report.output_path).expect("open HDP");
        assert_eq!(
            reader.read_file("models/hero.glb").expect("glb packed"),
            minimal_glb
        );
        assert!(reader.read_file("models/rig/prop.gltf").is_ok(), "gltf packed");
        assert_eq!(
            reader.read_file("models/rig/prop.bin").expect("bin packed"),
            vec![1u8, 2, 3, 4]
        );
        assert!(reader.read_file("models/.DS_Store").is_err(), ".DS_Store excluded");
        if has_ffmpeg {
            assert!(
                reader.read_file("characters/clips/idle.webm").is_ok(),
                "character video clip transcoded & packed"
            );
            let char_desc =
                String::from_utf8(reader.read_file("characters/hero_vid.char.hson").unwrap())
                    .unwrap();
            assert!(
                char_desc.contains("characters/clips/idle.webm"),
                "character descriptor rewritten to transcoded webm: {char_desc}"
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    fn build_minimal_synthetic_glb() -> Vec<u8> {
        let mut json = b"{\"asset\":{\"version\":\"2.0\"}}".to_vec();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }
        let total_len = 12 + 8 + json.len() as u32;
        let mut buf = Vec::with_capacity(total_len as usize);
        buf.extend_from_slice(b"glTF");
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&total_len.to_le_bytes());
        buf.extend_from_slice(&(json.len() as u32).to_le_bytes());
        buf.extend_from_slice(&0x4E4F534Au32.to_le_bytes()); // JSON
        buf.extend_from_slice(&json);
        buf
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
