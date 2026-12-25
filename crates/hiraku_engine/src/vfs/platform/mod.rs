use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(not(target_os = "android"))]
use bevy::asset::{
    AssetApp,
    io::{AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, VecReader},
};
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

#[cfg(not(target_os = "android"))]
impl AssetReader for DynamicDirectoryAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        let snapshot = self.state.load_full();
        let overlay = &snapshot.overlay;
        if !overlay.is_empty() {
            let key = super::normalize_overlay_key(&path.to_string_lossy());
            if overlay.deleted.contains(&key) {
                return Err(AssetReaderError::NotFound(path.to_path_buf()));
            }
            if let Some(bytes) = overlay.files.get(&key) {
                return Ok(VecReader::new(bytes.clone()));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(target) = overlay.redirects.get(&key) {
                let bytes = std::fs::read(target).map_err(|err| map_io_error(err, path))?;
                return Ok(VecReader::new(bytes));
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Err(AssetReaderError::NotFound(path.to_path_buf()))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let full = snapshot.root.join(path);
            let bytes = std::fs::read(&full).map_err(|err| map_io_error(err, path))?;
            Ok(VecReader::new(bytes))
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
            let mut meta_os = snapshot.root.join(path).into_os_string();
            meta_os.push(".meta");
            let meta_full = PathBuf::from(meta_os);
            let bytes = std::fs::read(&meta_full).map_err(|err| map_io_error(err, path))?;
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
            let full = snapshot.root.join(path);
            if let Ok(dir) = std::fs::read_dir(&full) {
                for entry in dir.flatten() {
                    let child = path.join(entry.file_name());
                    let key = super::normalize_overlay_key(&child.to_string_lossy());
                    if !overlay.deleted.contains(&key) {
                        entries.insert(child);
                    }
                }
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
            Ok(snapshot.root.join(path).is_dir())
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
    return android::read(root, path).is_ok();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (root, path);
        false
    }
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    root.join(path).is_file()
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
    std::fs::read(root.join(path))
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
        let mut files = Vec::new();
        collect_files(root, path, recursive, &mut files)?;
        Ok(files)
    }
}

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn collect_files(
    root: &Path,
    path: &Path,
    recursive: bool,
    files: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(root.join(path))? {
        let entry = entry?;
        let child = path.join(entry.file_name());
        if entry.file_type()?.is_file() {
            files.push(child);
        } else if recursive && entry.file_type()?.is_dir() {
            collect_files(root, &child, true, files)?;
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
}
