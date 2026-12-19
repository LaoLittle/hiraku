//! Content-addressed on-disk cache for encoded UASTC KTX2 textures.
use crate::{Result, UastcEncodeOptions};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const CACHE_SCHEMA_VERSION: &str = "v1";
const CACHE_KEY_DOMAIN: &[u8] = b"hiraku-uastc-cache-v1\0basis-universal=0.3.1\0srgb:nomips:ktx2-raw\0";
const KTX2_MAGIC: &[u8; 12] = b"\xabKTX 20\xbb\r\n\x1a\n";
const KTX2_HEADER_BYTES: usize = 160;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Default shared intermediate build root (`target/hiraku_build`).
///
/// Resolution order:
/// 1. `HIRAKU_BUILD_DIR` environment variable
/// 2. `CARGO_TARGET_DIR` + `/hiraku_build`
/// 3. Cargo `OUT_DIR` ancestor `target/` + `/hiraku_build` (for `build.rs`)
/// 4. Nearest workspace/project root containing `target/` or `Cargo.toml` + `/target/hiraku_build`
/// 5. Current directory (or `source` parent) + `/target/hiraku_build`
pub fn default_build_dir(source: &Path) -> PathBuf {
    if let Some(dir) = non_empty_env("HIRAKU_BUILD_DIR") {
        return dir;
    }
    if let Some(target_dir) = non_empty_env("CARGO_TARGET_DIR") {
        return target_dir.join("hiraku_build");
    }
    if let Some(out_dir) = non_empty_env("OUT_DIR")
        && let Some(target_dir) = find_cargo_target_ancestor(&out_dir)
    {
        return target_dir.join("hiraku_build");
    }
    let cwd = std::env::current_dir().ok();
    let canonical_source = source.canonicalize().ok();
    let candidate = cwd
        .as_deref()
        .and_then(find_project_root)
        .or_else(|| {
            canonical_source
                .as_deref()
                .and_then(Path::parent)
                .and_then(find_project_root)
        })
        .map(|root| root.join("target").join("hiraku_build"))
        .or_else(|| cwd.map(|dir| dir.join("target").join("hiraku_build")))
        .unwrap_or_else(|| PathBuf::from("target").join("hiraku_build"));

    if let Some(source_root) = canonical_source.as_deref()
        && path_is_within(&candidate, source_root)
        && let Some(parent) = source_root.parent()
    {
        return parent.join("target").join("hiraku_build");
    }
    candidate
}

/// Default UASTC texture cache directory (`target/hiraku_build/uastc`).
pub fn default_uastc_cache_dir(source: &Path) -> PathBuf {
    default_build_dir(source).join("uastc")
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn find_cargo_target_ancestor(out_dir: &Path) -> Option<PathBuf> {
    for ancestor in out_dir.ancestors() {
        if ancestor.join("CACHEDIR.TAG").is_file()
            || ancestor.file_name().is_some_and(|name| name == "target")
        {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn find_project_root(start: &Path) -> Option<PathBuf> {
    // Prefer the outermost Cargo workspace/package root; fall back to nearest existing `target/`.
    let mut cargo_root = None;
    let mut target_root = None;
    for ancestor in start.ancestors() {
        if ancestor.join("Cargo.toml").is_file() {
            cargo_root = Some(ancestor.to_path_buf());
        }
        if target_root.is_none() && ancestor.join("target").is_dir() {
            target_root = Some(ancestor.to_path_buf());
        }
    }
    cargo_root.or(target_root)
}

pub(crate) fn path_is_within(candidate: &Path, root: &Path) -> bool {
    let mut probe = candidate.to_path_buf();
    let mut suffix = Vec::new();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            return candidate.starts_with(root);
        };
        suffix.push(name.to_os_string());
        if !probe.pop() {
            return candidate.starts_with(root);
        }
    }
    let Ok(mut resolved) = probe.canonicalize() else {
        return candidate.starts_with(root);
    };
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    resolved.starts_with(root)
}

#[derive(Clone, Debug)]
pub(crate) struct UastcCache {
    root: PathBuf,
}

impl UastcCache {
    pub(crate) fn open(cache_dir: &Path, source_root: &Path) -> Result<Self> {
        if path_is_within(cache_dir, source_root) {
            return Err(format!(
                "UASTC cache directory `{}` must be outside the source directory `{}`",
                cache_dir.display(),
                source_root.display()
            )
            .into());
        }
        fs::create_dir_all(cache_dir.join(CACHE_SCHEMA_VERSION))?;
        Ok(Self {
            root: cache_dir.to_path_buf(),
        })
    }

    #[cfg(test)]
    pub(crate) fn key_for_content_hash(&self, content_hash: &str) -> String {
        self.key_for_content_hash_with_options(content_hash, UastcEncodeOptions::default())
    }

    pub(crate) fn key_for_content_hash_with_options(
        &self,
        content_hash: &str,
        options: UastcEncodeOptions,
    ) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(CACHE_KEY_DOMAIN);
        hasher.update(&options.level.to_le_bytes());
        if options.rdo {
            hasher.update(b"\0rdo=1.0");
        }
        hasher.update(content_hash.as_bytes());
        hasher.finalize().to_hex().to_string()
    }

    pub(crate) fn entry_path(&self, key: &str) -> PathBuf {
        self.root
            .join(CACHE_SCHEMA_VERSION)
            .join(&key[..2])
            .join(format!("{key}.uastc.ktx2"))
    }

    pub(crate) fn lookup(&self, key: &str) -> Option<PathBuf> {
        let path = self.entry_path(key);
        is_valid_ktx2_file(&path).then_some(path)
    }

    pub(crate) fn store(&self, key: &str, bytes: &[u8]) -> Result<PathBuf> {
        let dest = self.entry_path(key);
        let parent = dest
            .parent()
            .ok_or("UASTC cache entry path has no parent directory")?;
        fs::create_dir_all(parent)?;
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".{key}.{}.{seq}.tmp", std::process::id()));
        if let Err(error) = fs::write(&temp, bytes) {
            let _ = fs::remove_file(&temp);
            return Err(error.into());
        }
        match fs::rename(&temp, &dest) {
            Ok(()) => Ok(dest),
            Err(error) => {
                let _ = fs::remove_file(&temp);
                if is_valid_ktx2_file(&dest) {
                    Ok(dest)
                } else {
                    Err(error.into())
                }
            }
        }
    }
}

fn is_valid_ktx2_file(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    let file_len = metadata.len();
    if file_len < KTX2_HEADER_BYTES as u64 {
        return false;
    }
    let mut header = [0u8; KTX2_HEADER_BYTES];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    if &header[..12] != KTX2_MAGIC {
        return false;
    }
    let read_u32 = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    let read_u64 = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap());
    let width = read_u32(20);
    let height = read_u32(24);
    let level_count = read_u32(40);
    let supercompression = read_u32(44);
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return false;
    }
    if level_count != 1 || supercompression != 0 {
        return false;
    }
    let level_offset = read_u64(80);
    let level_len = read_u64(88);
    let expected_blocks = (width.div_ceil(4) as u64) * (height.div_ceil(4) as u64) * 16;
    level_offset == KTX2_HEADER_BYTES as u64
        && level_len == expected_blocks
        && file_len == KTX2_HEADER_BYTES as u64 + expected_blocks
}
