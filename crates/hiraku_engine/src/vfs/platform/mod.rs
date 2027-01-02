#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bevy::asset::io::Reader;
#[cfg(not(target_os = "android"))]
use bevy::asset::{
    AssetApp,
    io::{
        AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, VecReader,
    },
};
#[cfg(not(target_arch = "wasm32"))]
use bevy::asset::io::{ReaderNotSeekableError, SeekableReader};
use bevy::prelude::*;
#[cfg(not(target_os = "android"))]
use futures_lite::stream;

#[cfg(target_os = "android")]
mod android;

#[cfg(not(target_os = "android"))]
#[derive(Clone, Debug)]
struct DynamicAssetState {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    root: PathBuf,
    overlay: Arc<super::VfsOverlay>,
}

/// Shared active asset directory (and optional in-memory [`super::VfsOverlay`]) for
/// `RuntimeAssetMode::Directory` hosts that switch or live-edit projects at runtime
/// (including in-memory projects on `wasm32`) without recreating the Bevy `App`.
#[derive(Resource, Clone)]
#[cfg(not(target_os = "android"))]
pub(crate) struct DynamicAssetRoot {
    state: Arc<arc_swap::ArcSwap<DynamicAssetState>>,
}

#[cfg(not(target_os = "android"))]
impl DynamicAssetRoot {
    fn new(root: PathBuf, overlay: Arc<super::VfsOverlay>) -> Self {
        Self {
            state: Arc::new(arc_swap::ArcSwap::from_pointee(DynamicAssetState {
                root,
                overlay,
            })),
        }
    }

    pub(crate) fn set(&self, root: PathBuf) {
        self.state.rcu(|current| DynamicAssetState {
            root: root.clone(),
            overlay: Arc::clone(&current.overlay),
        });
    }

    pub(crate) fn set_overlay(&self, overlay: Arc<super::VfsOverlay>) {
        self.state.rcu(|current| DynamicAssetState {
            root: current.root.clone(),
            overlay: Arc::clone(&overlay),
        });
    }
}

#[cfg(not(target_os = "android"))]
struct DynamicDirectoryAssetReader {
    state: Arc<arc_swap::ArcSwap<DynamicAssetState>>,
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn map_io_error(error: std::io::Error, path: &Path) -> AssetReaderError {
    if error.kind() == std::io::ErrorKind::NotFound {
        AssetReaderError::NotFound(path.to_path_buf())
    } else {
        error.into()
    }
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn resolve_contained_path_with_root(
    canonical_root: &Path,
    root: &Path,
    rel: &Path,
) -> std::io::Result<PathBuf> {
    if rel
        .components()
        .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "path `{}` must be relative to asset root `{}`",
                rel.display(),
                root.display()
            ),
        ));
    }
    let candidate = root.join(rel);
    let canonical_candidate = std::fs::canonicalize(&candidate)?;
    if !canonical_candidate.starts_with(canonical_root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "path `{}` resolves outside asset root `{}`",
                rel.display(),
                root.display()
            ),
        ));
    }
    Ok(canonical_candidate)
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn resolve_contained_path(root: &Path, rel: &Path) -> std::io::Result<PathBuf> {
    let canonical_root = std::fs::canonicalize(root)?;
    resolve_contained_path_with_root(&canonical_root, root, rel)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn file_too_large_io_error(path: &Path, size: u64, limit: usize) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "asset `{}` size {size} bytes exceeds maximum allowed {limit} bytes",
            path.display()
        ),
    )
}

/// Shared bounded stream materializer used by both native file reads and Android APK asset reads.
/// Validates `known_len` BEFORE allocating or reading, caps initial buffer reservation, and stops
/// streaming after `max_bytes + 1` bytes even if `known_len` was unavailable or under-reported.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_stream_bounded<R: std::io::Read>(
    reader: R,
    path: &Path,
    known_len: Option<u64>,
    max_bytes: usize,
) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    if let Some(len) = known_len
        && len > max_bytes as u64
    {
        return Err(file_too_large_io_error(path, len, max_bytes));
    }
    let cap = known_len
        .and_then(|l| usize::try_from(l).ok())
        .unwrap_or(0)
        .min(max_bytes)
        .min(1024 * 1024);
    let mut buf = Vec::with_capacity(cap);
    let limit = (max_bytes as u64).saturating_add(1);
    reader.take(limit).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(file_too_large_io_error(path, buf.len() as u64, max_bytes));
    }
    Ok(buf)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_bounded_file(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    let known_len = meta.is_file().then(|| meta.len());
    read_stream_bounded(file, path, known_len, max_bytes)
}

/// Capped streaming [`Reader`] shared across native filesystem reads and Android APK/document
/// asset streams. Always enforces a concrete `max_bytes` bound (never uncapped).
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct BoundedStreamReader<R> {
    inner: R,
    max_bytes: usize,
    bytes_read: usize,
    path: PathBuf,
}

#[cfg(not(target_arch = "wasm32"))]
impl<R: std::io::Read> BoundedStreamReader<R> {
    pub(super) fn new(
        inner: R,
        known_len: Option<u64>,
        max_bytes: usize,
        path: PathBuf,
    ) -> std::io::Result<Self> {
        if let Some(len) = known_len
            && len > max_bytes as u64
        {
            return Err(file_too_large_io_error(&path, len, max_bytes));
        }
        Ok(Self {
            inner,
            max_bytes,
            bytes_read: 0,
            path,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<R: std::io::Read + Unpin> futures_lite::io::AsyncRead for BoundedStreamReader<R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if buf.is_empty() {
            return std::task::Poll::Ready(Ok(0));
        }
        let limit = self.max_bytes;
        let cap = limit.saturating_add(1);
        let remaining = cap.saturating_sub(self.bytes_read);
        if remaining == 0 {
            return std::task::Poll::Ready(Err(file_too_large_io_error(
                &self.path,
                self.bytes_read as u64,
                limit,
            )));
        }
        let to_read = buf.len().min(remaining);
        let this = self.as_mut().get_mut();
        match this.inner.read(&mut buf[..to_read]) {
            Ok(n) => {
                this.bytes_read = this.bytes_read.saturating_add(n);
                if this.bytes_read > limit {
                    return std::task::Poll::Ready(Err(file_too_large_io_error(
                        &this.path,
                        this.bytes_read as u64,
                        limit,
                    )));
                }
                std::task::Poll::Ready(Ok(n))
            }
            Err(err) => std::task::Poll::Ready(Err(err)),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<R: std::io::Read + Unpin + Send + Sync> Reader for BoundedStreamReader<R> {
    fn seekable(&mut self) -> Result<&mut dyn SeekableReader, ReaderNotSeekableError> {
        Err(ReaderNotSeekableError)
    }
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
type BoundedFileReader = BoundedStreamReader<std::fs::File>;

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn open_bounded_file_reader(path: &Path, max_bytes: usize) -> std::io::Result<BoundedFileReader> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    let known_len = meta.is_file().then(|| meta.len());
    BoundedStreamReader::new(file, known_len, max_bytes, path.to_path_buf())
}

#[cfg(not(target_os = "android"))]
impl AssetReader for DynamicDirectoryAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader + 'a>, AssetReaderError> {
        let snapshot = self.state.load_full();
        let overlay = &snapshot.overlay;
        let max_bytes = super::asset_byte_limit_for_path(path);
        if !overlay.is_empty() {
            let key = super::normalize_overlay_key(&path.to_string_lossy());
            if overlay.deleted.contains(&key) {
                return Err(AssetReaderError::NotFound(path.to_path_buf()));
            }
            if let Some(bytes) = overlay.files.get(&key) {
                if bytes.len() > max_bytes {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "overlay asset `{}` size {} bytes exceeds maximum allowed {max_bytes} bytes",
                            path.display(),
                            bytes.len()
                        ),
                    )
                    .into());
                }
                return Ok(Box::new(VecReader::new(bytes.clone())));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(target) = overlay.redirects.get(&key) {
                let effective_limit = max_bytes.min(super::asset_byte_limit_for_path(target));
                let reader = open_bounded_file_reader(target, effective_limit)
                    .map_err(|err| map_io_error(err, path))?;
                return Ok(Box::new(reader));
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(AssetReaderError::NotFound(path.to_path_buf()))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let canonical = resolve_contained_path(&snapshot.root, path)
                .map_err(|err| map_io_error(err, path))?;
            let reader = open_bounded_file_reader(&canonical, max_bytes)
                .map_err(|err| map_io_error(err, path))?;
            Ok(Box::new(reader))
        }
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        #[cfg(target_arch = "wasm32")]
        {
            Err(AssetReaderError::NotFound(path.to_path_buf()))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let snapshot = self.state.load_full();
            let mut meta_os = path.as_os_str().to_os_string();
            meta_os.push(".meta");
            let meta_rel = PathBuf::from(meta_os);
            let canonical = resolve_contained_path(&snapshot.root, &meta_rel)
                .map_err(|err| map_io_error(err, path))?;
            let bytes = read_bounded_file(
                &canonical,
                crate::texture::composite::MAX_DESCRIPTOR_BYTES,
            )
            .map_err(|err| map_io_error(err, path))?;
            Ok(VecReader::new(bytes))
        }
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let snapshot = self.state.load_full();
        let overlay = &snapshot.overlay;
        let norm_dir = super::normalize_overlay_key(&path.to_string_lossy());
        let mut entries = std::collections::BTreeSet::<PathBuf>::new();

        #[cfg(not(target_arch = "wasm32"))]
        {
            match std::fs::canonicalize(&snapshot.root) {
                Ok(canonical_root) => {
                    match resolve_contained_path_with_root(&canonical_root, &snapshot.root, path) {
                        Ok(full) => {
                            if let Ok(dir) = std::fs::read_dir(&full) {
                                for entry in dir.flatten() {
                                    let child = path.join(entry.file_name());
                                    if resolve_contained_path_with_root(
                                        &canonical_root,
                                        &snapshot.root,
                                        &child,
                                    )
                                    .is_err()
                                    {
                                        continue;
                                    }
                                    let key =
                                        super::normalize_overlay_key(&child.to_string_lossy());
                                    if !overlay.deleted.contains(&key) {
                                        entries.insert(child);
                                    }
                                }
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                            return Err(map_io_error(err, path));
                        }
                        Err(_) => {}
                    }
                }
                Err(_) => {}
            }
        }

        for key in overlay.files.keys().chain(overlay.redirects.keys()) {
            if super::overlay_key_matches_dir(key, &norm_dir) {
                let rel = if norm_dir.is_empty() {
                    key.as_str()
                } else {
                    key.strip_prefix(&norm_dir)
                        .and_then(|rest| rest.strip_prefix('/'))
                        .unwrap_or("")
                };
                if let Some(first) = rel.split('/').next().filter(|s| !s.is_empty()) {
                    entries.insert(path.join(first));
                }
            }
        }

        if entries.is_empty() {
            return Err(AssetReaderError::NotFound(path.to_path_buf()));
        }
        Ok(Box::new(stream::iter(entries.into_iter().collect::<Vec<_>>())))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        let snapshot = self.state.load_full();
        let overlay = &snapshot.overlay;
        let norm_dir = super::normalize_overlay_key(&path.to_string_lossy());
        if overlay
            .files
            .keys()
            .chain(overlay.redirects.keys())
            .any(|k| k != &norm_dir && super::overlay_key_matches_dir(k, &norm_dir))
        {
            return Ok(true);
        }
        #[cfg(target_arch = "wasm32")]
        {
            Ok(false)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Ok(resolve_contained_path(&snapshot.root, path).is_ok_and(|p| p.is_dir()))
        }
    }
}

pub(crate) fn register_asset_source(
    app: &mut App,
    root: &str,
    directory_mode: bool,
    initial_overlay: Option<Arc<super::VfsOverlay>>,
) {
    #[cfg(target_os = "android")]
    {
        let _ = (directory_mode, initial_overlay);
        android::register_asset_source(app, root);
    }
    #[cfg(not(target_os = "android"))]
    {
        if directory_mode {
            let dynamic_root =
                DynamicAssetRoot::new(PathBuf::from(root), initial_overlay.unwrap_or_default());
            let shared_state = Arc::clone(&dynamic_root.state);
            app.insert_resource(dynamic_root);
            app.register_asset_source(
                AssetSourceId::Default,
                AssetSourceBuilder::new(move || {
                    Box::new(DynamicDirectoryAssetReader {
                        state: Arc::clone(&shared_state),
                    })
                }),
            );
        }
    }
}
#[cfg(target_os = "android")]
pub(crate) fn android_archive(path: &Path) -> Option<hiraku_hdp::Archive> {
    android::selected_archive(path)
}

#[cfg(target_os = "android")]
pub use android::{AndroidPickedPackage, open_android_hdp_picker, set_android_picker_handler};

pub(super) fn exists(root: &Path, path: &Path) -> bool {
    #[cfg(target_os = "android")]
    return android::exists(root, path);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (root, path);
        false
    }
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    resolve_contained_path(root, path).is_ok_and(|p| p.is_file())
}

pub(super) fn read(root: &Path, path: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(target_os = "android")]
    return android::read(root, path);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = root;
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("host filesystem unavailable on wasm32: {}", path.display()),
        ))
    }
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    {
        let canonical = resolve_contained_path(root, path)?;
        std::fs::read(&canonical)
    }
}

pub(super) fn read_bounded(
    root: &Path,
    path: &Path,
    max_bytes: usize,
) -> std::io::Result<Vec<u8>> {
    #[cfg(target_os = "android")]
    {
        android::read_bounded(root, path, max_bytes)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (root, max_bytes);
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("host filesystem unavailable on wasm32: {}", path.display()),
        ))
    }
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    {
        let canonical = resolve_contained_path(root, path)?;
        read_bounded_file(&canonical, max_bytes)
    }
}

pub(super) fn read_redirect_bounded(target: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = max_bytes;
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("host filesystem unavailable on wasm32: {}", target.display()),
        ))
    }
    #[cfg(not(target_arch = "wasm32"))]
    read_bounded_file(target, max_bytes)
}

pub(super) fn list_files(
    root: &Path,
    path: &Path,
    recursive: bool,
) -> std::io::Result<Vec<PathBuf>> {
    #[cfg(target_os = "android")]
    return android::list_files(root, path, recursive);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (root, recursive);
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("host filesystem unavailable on wasm32: {}", path.display()),
        ))
    }
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    {
        let canonical_root = std::fs::canonicalize(root)?;
        let mut files = Vec::new();
        let mut visited_dirs = std::collections::HashSet::new();
        collect_files_contained(
            &canonical_root,
            root,
            path,
            recursive,
            &mut files,
            &mut visited_dirs,
        )?;
        Ok(files)
    }
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn collect_files_contained(
    canonical_root: &Path,
    root: &Path,
    path: &Path,
    recursive: bool,
    files: &mut Vec<PathBuf>,
    visited_dirs: &mut std::collections::HashSet<PathBuf>,
) -> std::io::Result<()> {
    let canonical_dir = resolve_contained_path_with_root(canonical_root, root, path)?;
    if !visited_dirs.insert(canonical_dir.clone()) {
        return Ok(());
    }
    for entry in std::fs::read_dir(&canonical_dir)? {
        let entry = entry?;
        let child = path.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            match resolve_contained_path_with_root(canonical_root, root, &child) {
                Ok(canonical_child) => {
                    let meta = std::fs::metadata(&canonical_child)?;
                    if meta.is_file() {
                        files.push(child);
                    } else if recursive && meta.is_dir() {
                        collect_files_contained(
                            canonical_root,
                            root,
                            &child,
                            true,
                            files,
                            visited_dirs,
                        )?;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // Dangling symlink cannot expose external files; skip without failing listing.
                }
                Err(err) => return Err(err),
            }
        } else if ft.is_file() {
            files.push(child);
        } else if recursive && ft.is_dir() {
            collect_files_contained(canonical_root, root, &child, true, files, visited_dirs)?;
        }
    }
    Ok(())
}

#[cfg(all(test, not(any(target_os = "android", target_arch = "wasm32"))))]
mod tests {
    use super::*;
    use futures_lite::io::AsyncReadExt;

    #[test]
    fn dynamic_asset_root_updates_root_and_overlay_lock_free() {
        let dir_a = std::env::temp_dir().join(format!("hiraku-dyn-a-{}", uuid::Uuid::new_v4()));
        let dir_b = std::env::temp_dir().join(format!("hiraku-dyn-b-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("scene.txt"), b"from-a").unwrap();
        std::fs::write(dir_b.join("scene.txt"), b"from-b").unwrap();

        let dynamic = DynamicAssetRoot::new(dir_a.clone(), Arc::default());
        let reader = DynamicDirectoryAssetReader {
            state: Arc::clone(&dynamic.state),
        };

        let read_str = |p: &str| -> Result<String, AssetReaderError> {
            futures_lite::future::block_on(async {
                let mut vec_reader = reader.read(Path::new(p)).await?;
                let mut buf = String::new();
                vec_reader.read_to_string(&mut buf).await.unwrap();
                Ok(buf)
            })
        };

        assert_eq!(read_str("scene.txt").unwrap(), "from-a");

        let mut overlay = super::super::VfsOverlay::default();
        overlay.insert_text("scene.txt", "overlay-a");
        dynamic.set_overlay(Arc::new(overlay));
        assert_eq!(read_str("scene.txt").unwrap(), "overlay-a");

        // Switching root preserves active overlay via RCU until overlay is updated.
        dynamic.set(dir_b.clone());
        assert_eq!(read_str("scene.txt").unwrap(), "overlay-a");

        dynamic.set_overlay(Arc::default());
        assert_eq!(read_str("scene.txt").unwrap(), "from-b");

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn t1_dynamic_asset_reader_rejects_oversized_descriptor_and_layer_before_allocation() {
        let root = std::env::temp_dir().join(format!("hiraku-t1-root-{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("hiraku-t1-outside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("textures")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        // Sparse oversized descriptor (MAX_DESCRIPTOR_BYTES + 1) and sparse oversized layer
        // (MAX_ENCODED_LAYER_BYTES + 1) take ~0 RAM on disk; reader MUST reject them upfront.
        let big_desc = root.join("textures/huge.texture.hson");
        std::fs::File::create(&big_desc)
            .unwrap()
            .set_len((crate::texture::composite::MAX_DESCRIPTOR_BYTES + 1) as u64)
            .unwrap();

        let big_layer = root.join("textures/huge.png");
        std::fs::File::create(&big_layer)
            .unwrap()
            .set_len((crate::texture::composite::MAX_ENCODED_LAYER_BYTES + 1) as u64)
            .unwrap();

        let big_redirect = outside.join("huge_redirect.png");
        std::fs::File::create(&big_redirect)
            .unwrap()
            .set_len((crate::texture::composite::MAX_ENCODED_LAYER_BYTES + 1) as u64)
            .unwrap();

        let mut overlay = super::super::VfsOverlay::default();
        overlay.redirect_file("textures/redir_huge.png", big_redirect.clone());
        let dynamic = DynamicAssetRoot::new(root.clone(), Arc::new(overlay));
        let reader = DynamicDirectoryAssetReader {
            state: Arc::clone(&dynamic.state),
        };

        futures_lite::future::block_on(async {
            let desc_err = reader
                .read(Path::new("textures/huge.texture.hson"))
                .await
                .err()
                .expect("oversized descriptor must fail before materialization");
            assert!(
                desc_err.to_string().contains("exceeds maximum"),
                "unexpected descriptor error: {desc_err}"
            );

            let layer_err = reader
                .read(Path::new("textures/huge.png"))
                .await
                .err()
                .expect("oversized layer must fail before materialization");
            assert!(
                layer_err.to_string().contains("exceeds maximum"),
                "unexpected layer error: {layer_err}"
            );

            let redir_err = reader
                .read(Path::new("textures/redir_huge.png"))
                .await
                .err()
                .expect("oversized redirected layer must fail before materialization");
            assert!(
                redir_err.to_string().contains("exceeds maximum"),
                "unexpected redirect error: {redir_err}"
            );
        });

        // BoundedStreamReader also enforces `limit + 1` on streaming reads even without metadata check.
        let small = root.join("textures/small.bin");
        std::fs::write(&small, vec![7u8; 32]).unwrap();
        let mut bounded = BoundedFileReader {
            inner: std::fs::File::open(&small).unwrap(),
            max_bytes: 16,
            bytes_read: 0,
            path: small.clone(),
        };
        let err = futures_lite::future::block_on(async {
            let mut out = Vec::new();
            AsyncReadExt::read_to_end(&mut bounded, &mut out).await
        })
        .expect_err("streaming reader must reject once bytes_read exceeds limit");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(bounded.bytes_read, 17, "must stop at limit + 1 bytes");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn p0_1_p1_1_unknown_extension_layers_and_shared_stream_reader_reject_before_reading() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. P1-1: Shared `read_stream_bounded` and `BoundedStreamReader` (used by Android APK
        // assets & native files) reject `known_len > max_bytes` BEFORE calling `Read::read` once!
        struct CountingStream {
            reads: Arc<AtomicUsize>,
            bytes_emitted: Arc<AtomicUsize>,
        }
        impl std::io::Read for CountingStream {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                buf.fill(0xAA);
                self.bytes_emitted.fetch_add(buf.len(), Ordering::SeqCst);
                Ok(buf.len())
            }
        }

        let reads = Arc::new(AtomicUsize::new(0));
        let emitted = Arc::new(AtomicUsize::new(0));
        let err = read_stream_bounded(
            CountingStream {
                reads: Arc::clone(&reads),
                bytes_emitted: Arc::clone(&emitted),
            },
            Path::new("textures/apk_huge.png"),
            Some(1025),
            1024,
        )
        .expect_err("known_len > max_bytes must fail before reading");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(reads.load(Ordering::SeqCst), 0, "must not read a single byte");

        let reader_res = BoundedStreamReader::new(
            CountingStream {
                reads: Arc::clone(&reads),
                bytes_emitted: Arc::clone(&emitted),
            },
            Some(1025),
            1024,
            PathBuf::from("textures/apk_huge.png"),
        );
        assert!(reader_res.is_err(), "BoundedStreamReader::new must reject upfront");
        assert_eq!(reads.load(Ordering::SeqCst), 0);

        // Even if known_len is None (or under-reported), streaming stops at max_bytes + 1!
        let mut capped_stream = BoundedStreamReader::new(
            CountingStream {
                reads: Arc::clone(&reads),
                bytes_emitted: Arc::clone(&emitted),
            },
            None,
            64,
            PathBuf::from("textures/stream.bin"),
        )
        .unwrap();
        let stream_err = futures_lite::future::block_on(async {
            let mut out = Vec::new();
            AsyncReadExt::read_to_end(&mut capped_stream, &mut out).await
        })
        .expect_err("unbounded source must be capped by BoundedStreamReader");
        assert_eq!(stream_err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(emitted.load(Ordering::SeqCst), 65);

        // 2. P0-1: Oversized unsupported-extension `huge.bin` both on disk and via
        // `VfsOverlay::redirects` is rejected BEFORE reading/allocating!
        let root = std::env::temp_dir().join(format!("hiraku-p01-root-{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("hiraku-p01-outside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("textures")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let disk_huge_bin = root.join("textures/huge.bin");
        std::fs::File::create(&disk_huge_bin)
            .unwrap()
            .set_len((crate::texture::composite::MAX_ENCODED_LAYER_BYTES + 1) as u64)
            .unwrap();

        let redir_huge_bin = outside.join("huge_redirect.bin");
        std::fs::File::create(&redir_huge_bin)
            .unwrap()
            .set_len((crate::texture::composite::MAX_ENCODED_LAYER_BYTES + 1) as u64)
            .unwrap();

        std::fs::write(
            root.join("textures/bad_disk.texture.hson"),
            br#".{ name: "bad_disk", layers: [ .{ image: "huge.bin" } ] }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("textures/bad_redir.texture.hson"),
            br#".{ name: "bad_redir", layers: [ .{ image: "redir_huge.bin" } ] }"#,
        )
        .unwrap();

        let mut overlay = super::super::VfsOverlay::default();
        overlay.redirect_file("textures/redir_huge.bin", redir_huge_bin.clone());

        // Direct VFS / DynamicDirectoryAssetReader check: both `huge.bin` and `redir_huge.bin`
        // fail upfront before returning a Reader!
        let dynamic = DynamicAssetRoot::new(root.clone(), Arc::new(overlay.clone()));
        let reader = DynamicDirectoryAssetReader {
            state: Arc::clone(&dynamic.state),
        };
        futures_lite::future::block_on(async {
            let disk_err = reader
                .read(Path::new("textures/huge.bin"))
                .await
                .err()
                .expect("oversized unknown-extension disk file must be rejected upfront");
            assert!(disk_err.to_string().contains("exceeds maximum"));

            let redir_err = reader
                .read(Path::new("textures/redir_huge.bin"))
                .await
                .err()
                .expect("oversized unknown-extension redirected file must be rejected upfront");
            assert!(redir_err.to_string().contains("exceeds maximum"));
        });

        // End-to-end CompositeTextureLoader + DynamicDirectoryAssetReader check: both descriptors
        // fail immediately without allocating the sparse oversized payloads!
        let mut app = App::new();
        register_asset_source(
            &mut app,
            &root.to_string_lossy(),
            true,
            Some(Arc::new(overlay)),
        );
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .register_asset_loader(crate::texture::composite::CompositeTextureLoader);

        let h_disk: Handle<Image> = app
            .world()
            .resource::<AssetServer>()
            .load("textures/bad_disk.texture.hson");
        let h_redir: Handle<Image> = app
            .world()
            .resource::<AssetServer>()
            .load("textures/bad_redir.texture.hson");

        let mut disk_failed = false;
        let mut redir_failed = false;
        for _ in 0..200 {
            app.update();
            let server = app.world().resource::<AssetServer>();
            if matches!(
                server.get_load_state(&h_disk),
                Some(bevy::asset::LoadState::Failed(_))
            ) {
                disk_failed = true;
            }
            if matches!(
                server.get_load_state(&h_redir),
                Some(bevy::asset::LoadState::Failed(_))
            ) {
                redir_failed = true;
            }
            if disk_failed && redir_failed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            disk_failed,
            "composite referencing disk huge.bin must fail promptly without reading payload"
        );
        assert!(
            redir_failed,
            "composite referencing redirected redir_huge.bin must fail promptly without reading payload"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn t4_native_vfs_and_dynamic_reader_reject_symlinks_outside_root_while_allowing_redirects() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("hiraku-t4-root-{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("hiraku-t4-outside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("textures")).unwrap();
        std::fs::create_dir_all(outside.join("ext_dir")).unwrap();
        std::fs::write(outside.join("secret.png"), b"external-secret").unwrap();
        std::fs::write(outside.join("ext_dir/leak.png"), b"external-dir-leak").unwrap();
        std::fs::write(outside.join("redirected.png"), b"authorized-redirect").unwrap();

        // Symlinked file inside project/textures pointing outside root
        symlink(outside.join("secret.png"), root.join("textures/link.png")).unwrap();
        // Symlinked subdirectory inside project/textures pointing outside root
        symlink(outside.join("ext_dir"), root.join("textures/linked_dir")).unwrap();

        // Direct native VFS reads & directory listings reject both symlinks
        assert!(
            read(&root, Path::new("textures/link.png")).is_err(),
            "native VFS read must reject symlinked file outside root"
        );
        assert!(
            !exists(&root, Path::new("textures/link.png")),
            "native VFS exists must reject symlinked file outside root"
        );
        assert!(
            read(&root, Path::new("textures/linked_dir/leak.png")).is_err(),
            "native VFS read must reject file under symlinked dir outside root"
        );
        assert!(
            list_files(&root, Path::new("textures"), true).is_err(),
            "native VFS list_files must reject escaping symlinks inside textures dir"
        );

        // DynamicDirectoryAssetReader rejects symlink reads while preserving explicit redirects
        let mut overlay = super::super::VfsOverlay::default();
        overlay.redirect_file("textures/authorized.png", outside.join("redirected.png"));
        let dynamic = DynamicAssetRoot::new(root.clone(), Arc::new(overlay));
        let reader = DynamicDirectoryAssetReader {
            state: Arc::clone(&dynamic.state),
        };
        futures_lite::future::block_on(async {
            assert!(
                reader.read(Path::new("textures/link.png")).await.is_err(),
                "DynamicDirectoryAssetReader must reject symlinked file"
            );
            assert!(
                reader
                    .read(Path::new("textures/linked_dir/leak.png"))
                    .await
                    .is_err(),
                "DynamicDirectoryAssetReader must reject symlinked dir"
            );
            let mut r = reader
                .read(Path::new("textures/authorized.png"))
                .await
                .expect("explicit VfsOverlay redirect must remain authorized");
            let mut buf = Vec::new();
            AsyncReadExt::read_to_end(&mut r, &mut buf).await.unwrap();
            assert_eq!(buf, b"authorized-redirect");
        });

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
