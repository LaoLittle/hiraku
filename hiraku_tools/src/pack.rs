//! Host-side packaging policy shared by build scripts and the command line.
use crate::ToolError;
use hiraku_hdp::{PackOptions, WrittenPackage};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub archive: PackOptions,
    /// Encode referenced textures as level-3 UASTC and rewrite packaged descriptors.
    pub uastc: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    /// Store UASTC cache under `target/hiraku_build/uastc` (or `$HIRAKU_BUILD_DIR/uastc`).
    #[default]
    Auto,
    /// Store UASTC cache in an explicit directory outside the source tree.
    Dir(PathBuf),
    /// Disable on-disk UASTC caching.
    Disabled,
}

pub fn directory(
    source: &Path,
    output: &Path,
    options: Options,
) -> Result<WrittenPackage, ToolError> {
    directory_with_cache(source, output, options, CacheMode::Auto)
}

pub fn directory_with_cache(
    source: &Path,
    output: &Path,
    options: Options,
    cache: CacheMode,
) -> Result<WrittenPackage, ToolError> {
    // Never ingest a previous output package on subsequent builds.
    let source = source.canonicalize()?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    if parent.canonicalize()?.starts_with(&source) {
        return Err("package output must be outside the source directory".into());
    }
    if options.uastc {
        #[cfg(feature = "uastc")]
        {
            let cache_dir = match cache {
                CacheMode::Auto => Some(hiraku_uastc_build::default_uastc_cache_dir(&source)),
                CacheMode::Dir(dir) => Some(dir),
                CacheMode::Disabled => None,
            };
            let manifest = crate::analyze_directory(&source)?;
            let progress = hiraku_uastc_build::progress::TerminalProgress::new();
            let result = hiraku_uastc_build::pack_directory_cached_with_progress(
                &source,
                output,
                options.archive,
                manifest,
                cache_dir.as_deref(),
                |event| progress.update(event),
            );
            progress.finish(result.as_ref().err().map(ToString::to_string));
            return result;
        }
        #[cfg(not(feature = "uastc"))]
        {
            let _ = cache;
            return Err("UASTC requires building hiraku-tools with --features uastc".into());
        }
    }
    let _ = cache;
    eprintln!("[HDP] Packing {} -> {}", source.display(), output.display());
    let result = crate::pack_directory(&source, output, options.archive)?;
    eprintln!("[HDP] Complete");
    Ok(result)
}
