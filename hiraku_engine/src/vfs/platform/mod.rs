use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::sync::{Arc, RwLock};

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

/// Shared active asset directory for `RuntimeAssetMode::Directory` hosts that
/// switch projects at runtime without recreating the Bevy `App`.
#[derive(Resource, Clone)]
#[cfg(not(target_os = "android"))]
pub(crate) struct DynamicAssetRoot(pub(crate) Arc<RwLock<PathBuf>>);

#[cfg(not(target_os = "android"))]
impl DynamicAssetRoot {
    pub(crate) fn set(&self, root: PathBuf) {
        let mut guard = self.0.write().unwrap_or_else(|e| e.into_inner());
        *guard = root;
    }
}

#[cfg(not(target_os = "android"))]
struct DynamicDirectoryAssetReader {
    root: Arc<RwLock<PathBuf>>,
}

#[cfg(not(target_os = "android"))]
impl DynamicDirectoryAssetReader {
    fn full_path(&self, path: &Path) -> PathBuf {
        let root = self.root.read().unwrap_or_else(|e| e.into_inner());
        root.join(path)
    }
}

#[cfg(not(target_os = "android"))]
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
        let full = self.full_path(path);
        let bytes = std::fs::read(&full).map_err(|err| map_io_error(err, path))?;
        Ok(VecReader::new(bytes))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        let mut meta_os = self.full_path(path).into_os_string();
        meta_os.push(".meta");
        let meta_full = PathBuf::from(meta_os);
        let bytes = std::fs::read(&meta_full).map_err(|err| map_io_error(err, path))?;
        Ok(VecReader::new(bytes))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let full = self.full_path(path);
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&full).map_err(|err| map_io_error(err, path))? {
            let entry = entry.map_err(|err| map_io_error(err, path))?;
            entries.push(path.join(entry.file_name()));
        }
        Ok(Box::new(stream::iter(entries)))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(self.full_path(path).is_dir())
    }
}

pub(crate) fn register_asset_source(app: &mut App, root: &str, directory_mode: bool) {
    #[cfg(target_os = "android")]
    {
        let _ = directory_mode;
        android::register_asset_source(app, root);
    }
    #[cfg(not(target_os = "android"))]
    {
        if directory_mode {
            let shared = Arc::new(RwLock::new(PathBuf::from(root)));
            app.insert_resource(DynamicAssetRoot(shared.clone()));
            app.register_asset_source(
                AssetSourceId::Default,
                AssetSourceBuilder::new(move || {
                    Box::new(DynamicDirectoryAssetReader {
                        root: shared.clone(),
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
    #[cfg(not(target_os = "android"))]
    root.join(path).is_file()
}

pub(super) fn read(root: &Path, path: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(target_os = "android")]
    return android::read(root, path);
    #[cfg(not(target_os = "android"))]
    std::fs::read(root.join(path))
}

pub(super) fn list_files(
    root: &Path,
    path: &Path,
    recursive: bool,
) -> std::io::Result<Vec<PathBuf>> {
    #[cfg(target_os = "android")]
    return android::list_files(root, path, recursive);
    #[cfg(not(target_os = "android"))]
    {
        let mut files = Vec::new();
        collect_files(root, path, recursive, &mut files)?;
        Ok(files)
    }
}

#[cfg(not(target_os = "android"))]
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
