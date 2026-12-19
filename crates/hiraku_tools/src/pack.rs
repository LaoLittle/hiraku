//! Host-side packaging policy shared by build scripts and the command line.
use crate::ToolError;
use hiraku_hdp::{PackOptions, WrittenPackage};
use std::path::{Path, PathBuf};

/// UASTC encoding progress events and an optional stderr renderer for hosts
/// that own a terminal (the library itself never prints).
#[cfg(feature = "uastc")]
pub use hiraku_uastc_build::progress::{PackProgress as Progress, TerminalProgress};

/// UASTC quality level presets shared across host tooling and the editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UastcQualityPreset {
    Fast,
    Balanced,
    #[default]
    Quality,
}

impl UastcQualityPreset {
    pub const fn level(self) -> u32 {
        match self {
            Self::Fast => 1,
            Self::Balanced => 2,
            Self::Quality => 3,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub archive: PackOptions,
    /// Encode referenced textures as UASTC and rewrite packaged descriptors.
    pub uastc: bool,
    /// UASTC encoding quality preset (`Fast` = level 1, `Balanced` = level 2, `Quality` = level 3).
    pub uastc_quality: UastcQualityPreset,
    /// Enable UASTC rate-distortion optimization (RDO) for smaller Zstd-compressed archives.
    pub uastc_rdo: bool,
    /// Optional precompiled bytecode bundle `(archive_path, bytes)` replacing `.hks` files.
    pub bytecode_bundle: Option<(String, Vec<u8>)>,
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
    #[cfg(feature = "uastc")]
    {
        directory_with_progress(source, output, options, cache, |_| {})
    }
    #[cfg(not(feature = "uastc"))]
    {
        let _ = cache;
        let source = checked_source(source, output)?;
        if options.uastc {
            return Err("UASTC requires building hiraku-tools with --features uastc".into());
        }
        let bundle_ref = options
            .bytecode_bundle
            .as_ref()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice()));
        crate::pack_directory_with_bytecode(&source, output, options.archive, bundle_ref)
    }
}

/// Like [`directory_with_cache`], reporting UASTC encoding progress to `report`.
#[cfg(feature = "uastc")]
pub fn directory_with_progress(
    source: &Path,
    output: &Path,
    options: Options,
    cache: CacheMode,
    report: impl FnMut(Progress),
) -> Result<WrittenPackage, ToolError> {
    let source = checked_source(source, output)?;
    let bundle_ref = options
        .bytecode_bundle
        .as_ref()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()));
    if !options.uastc {
        return crate::pack_directory_with_bytecode(&source, output, options.archive, bundle_ref);
    }
    let cache_dir = match cache {
        CacheMode::Auto => Some(hiraku_uastc_build::default_uastc_cache_dir(&source)),
        CacheMode::Dir(dir) => Some(dir),
        CacheMode::Disabled => None,
    };
    let manifest = crate::analyze_directory(&source)?;
    hiraku_uastc_build::pack_directory_with_uastc_options(
        &source,
        output,
        options.archive,
        hiraku_uastc_build::UastcEncodeOptions {
            level: options.uastc_quality.level(),
            rdo: options.uastc_rdo,
        },
        manifest,
        cache_dir.as_deref(),
        bundle_ref,
        report,
    )
}

/// Canonical source root; never ingest a previous output package on subsequent builds.
fn checked_source(source: &Path, output: &Path) -> Result<PathBuf, ToolError> {
    let source = source.canonicalize()?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    if parent.canonicalize()?.starts_with(&source) {
        return Err("package output must be outside the source directory".into());
    }
    Ok(source)
}
