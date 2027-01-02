use std::{
    ffi::CString,
    io,
    os::fd::{BorrowedFd, OwnedFd},
    os::unix::fs::FileExt,
    path::{Component, Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use bevy::{
    asset::{
        AssetApp,
        io::{
            AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceId, PathStream, Reader,
            VecReader,
        },
    },
    prelude::App,
};
use event_listener::Event;
use futures_lite::stream;
use hiraku_hdp::Archive;

#[derive(Debug)]
pub struct AndroidPickedPackage {
    pub display_name: String,
    pub files: Vec<std::fs::File>,
}

type LauncherPickerHandler =
    std::sync::Arc<dyn Fn(Result<AndroidPickedPackage, String>) + Send + Sync>;

struct PickerHandlerSlot(LauncherPickerHandler);

static LAUNCHER_PICKER_SLOT: arc_swap::ArcSwapOption<PickerHandlerSlot> =
    arc_swap::ArcSwapOption::const_empty();

pub fn set_android_picker_handler(
    handler: Option<std::sync::Arc<dyn Fn(Result<AndroidPickedPackage, String>) + Send + Sync>>,
) {
    LAUNCHER_PICKER_SLOT.store(handler.map(|h| std::sync::Arc::new(PickerHandlerSlot(h))));
}

pub fn open_android_hdp_picker() -> Result<(), String> {
    let application = app().map_err(|error| error.to_string())?;
    let vm = unsafe { jni::JavaVM::from_raw(application.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let activity = unsafe {
            jni::objects::JObject::from_raw(env, application.activity_as_ptr().cast())
        };
        env.call_method(
            &activity,
            jni::jni_str!("selectHdpPackage"),
            jni::jni_sig!("()V"),
            &[],
        )?;
        Ok(())
    })
    .map_err(|error| format!("failed to open Android HDP picker: {error}"))
}

fn dispatch_launcher_picker(result: Result<AndroidPickedPackage, String>) -> bool {
    let Some(slot) = LAUNCHER_PICKER_SLOT.load_full() else {
        return false;
    };
    (slot.0)(result);
    true
}

struct SelectedPackage {
    archive: Archive,
    main: std::fs::File,
}

#[derive(Default)]
struct PackageSelection {
    requested: AtomicBool,
    result: OnceLock<Result<SelectedPackage, String>>,
    changed: Event,
}

fn selection() -> &'static PackageSelection {
    static SELECTION: OnceLock<PackageSelection> = OnceLock::new();
    SELECTION.get_or_init(PackageSelection::default)
}

fn request_selection() {
    let state = selection();
    if state.requested.swap(true, Ordering::AcqRel) {
        return;
    }
    let result = (|| -> io::Result<()> {
        let application = app()?;
        let vm = unsafe { jni::JavaVM::from_raw(application.vm_as_ptr().cast()) };
        vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            let activity = unsafe {
                jni::objects::JObject::from_raw(env, application.activity_as_ptr().cast())
            };
            env.call_method(
                &activity,
                jni::jni_str!("selectHdpPackage"),
                jni::jni_sig!("()V"),
                &[],
            )?;
            Ok(())
        })
        .map_err(io::Error::other)
    })();
    if let Err(error) = result {
        let _ = state
            .result
            .set(Err(format!("failed to open Android HDP picker: {error}")));
        state.changed.notify(usize::MAX);
    }
}

async fn wait_for_selection() -> io::Result<&'static SelectedPackage> {
    request_selection();
    loop {
        let listener = selection().changed.listen();
        if let Some(result) = selection().result.get() {
            return result
                .as_ref()
                .map_err(|message| io::Error::other(message.clone()));
        }
        listener.await;
    }
}

pub(super) fn selected_archive(path: &Path) -> Option<Archive> {
    if path != Path::new("main.hdp") {
        return None;
    }
    selection()
        .result
        .get()?
        .as_ref()
        .ok()
        .map(|package| package.archive.clone())
}

fn asset_path(path: &Path) -> io::Result<CString> {
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "asset paths must be relative and cannot traverse parent directories",
        ));
    }
    CString::new(
        path.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "asset path is not UTF-8")
        })?,
    )
    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "asset path contains NUL"))
}

fn app() -> io::Result<&'static bevy::android::android_activity::AndroidApp> {
    bevy::android::ANDROID_APP
        .get()
        .ok_or_else(|| io::Error::other("Android application context is unavailable"))
}

fn apk_files(path: &Path, recursive: bool) -> io::Result<Vec<PathBuf>> {
    use jni::{
        JavaVM,
        objects::{IntoAuto, JObject, JObjectArray, JString, JValue},
    };
    let name = asset_path(path)?;
    let application = app()?;
    if !recursive {
        let manager = application.asset_manager();
        return manager.open_dir(&name).map_or(Ok(Vec::new()), |directory| {
            directory
                .map(|name| {
                    name.to_str().map(|name| path.join(name)).map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "APK asset name is not UTF-8")
                    })
                })
                .collect()
        });
    }
    // Android owns the VM and the Activity global reference for the app lifetime.
    let vm = unsafe { JavaVM::from_raw(application.vm_as_ptr().cast()) };
    vm.attach_current_thread(|env| -> jni::errors::Result<Vec<PathBuf>> {
        let activity = unsafe { JObject::from_raw(env, application.activity_as_ptr().cast()) };
        let manager = env
            .call_method(
                &activity,
                jni::jni_str!("getAssets"),
                jni::jni_sig!("()Landroid/content/res/AssetManager;"),
                &[],
            )?
            .l()?;
        let manager = manager.auto();
        let mut pending = vec![path.to_path_buf()];
        let mut files = Vec::new();
        let native_manager = application.asset_manager();
        while let Some(directory) = pending.pop() {
            let name = env.new_string(directory.to_string_lossy())?;
            let name = name.auto();
            let children = env
                .call_method(
                    &manager,
                    jni::jni_str!("list"),
                    jni::jni_sig!("(Ljava/lang/String;)[Ljava/lang/String;"),
                    &[JValue::Object(name.as_ref())],
                )?
                .l()?;
            let children = env.cast_local::<JObjectArray<JString>>(children)?;
            let children = children.auto();
            for index in 0..children.len(env)? {
                let name = children.get_element(env, index)?;
                let name = name.auto();
                let name = name.try_to_string(env)?;
                let child = directory.join(name);
                let child_name = asset_path(&child)
                    .map_err(|_| jni::errors::Error::NullPtr("invalid APK asset path"))?;
                if native_manager.open(&child_name).is_some() {
                    files.push(child);
                } else if recursive {
                    pending.push(child);
                }
            }
        }
        Ok(files)
    })
    .map_err(io::Error::other)
}

pub(super) fn exists(_root: &Path, path: &Path) -> bool {
    let Ok(name) = asset_path(path) else {
        return false;
    };
    let Ok(application) = app() else {
        return false;
    };
    application.asset_manager().open(&name).is_some()
}

pub(super) fn read(_root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let name = asset_path(path)?;
    let manager = app()?.asset_manager();
    let mut asset = manager
        .open(&name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.display().to_string()))?;
    let cap = asset.length().min(1024 * 1024);
    let mut buf = Vec::with_capacity(cap);
    asset.read_to_end(&mut buf)?;
    Ok(buf)
}

pub(super) fn read_bounded(_root: &Path, path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let name = asset_path(path)?;
    let manager = app()?.asset_manager();
    let asset = manager
        .open(&name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.display().to_string()))?;
    let known_len = asset.length() as u64;
    super::read_stream_bounded(asset, path, Some(known_len), max_bytes)
}

pub(super) fn list_files(_root: &Path, path: &Path, recursive: bool) -> io::Result<Vec<PathBuf>> {
    apk_files(path, recursive)
}

struct SendApkAsset(bevy::android::android_activity::ndk::asset::Asset);

// SAFETY: Android's `AAsset` has no thread-local affinity; NDK marks it non-thread-safe only
// against unsynchronized concurrent access, which `Mutex<SendApkAsset>` serializes.
unsafe impl Send for SendApkAsset {}

enum ApkAssetStream {
    Fd {
        file: std::fs::File,
        base_offset: u64,
        pos: u64,
        len: u64,
    },
    Compressed(Mutex<SendApkAsset>),
}

impl io::Read for ApkAssetStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match self {
            Self::Fd {
                file,
                base_offset,
                pos,
                len,
            } => {
                let remaining = len.saturating_sub(*pos);
                if remaining == 0 {
                    return Ok(0);
                }
                let max_chunk = usize::try_from(remaining).unwrap_or(usize::MAX);
                let slice = if buf.len() > max_chunk {
                    &mut buf[..max_chunk]
                } else {
                    buf
                };
                let file_offset = base_offset.checked_add(*pos).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "APK asset offset overflow")
                })?;
                loop {
                    match file.read_at(slice, file_offset) {
                        Ok(n) => {
                            *pos = pos.saturating_add(n as u64);
                            return Ok(n);
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => return Err(err),
                    }
                }
            }
            Self::Compressed(mutex) => {
                let mut guard = mutex
                    .lock()
                    .map_err(|_| io::Error::other("APK asset stream lock poisoned"))?;
                io::Read::read(&mut guard.0, buf)
            }
        }
    }
}

fn open_apk_bounded_reader(
    path: &Path,
    max_bytes: usize,
) -> io::Result<super::BoundedStreamReader<ApkAssetStream>> {
    let name = asset_path(path)?;
    let manager = app()?.asset_manager();
    let asset = manager
        .open(&name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.display().to_string()))?;
    let total_len = asset.length() as u64;
    if total_len > max_bytes as u64 {
        return Err(super::file_too_large_io_error(path, total_len, max_bytes));
    }
    let stream = match asset.open_file_descriptor() {
        Ok(desc) => {
            let desc_len = desc.size as u64;
            if desc_len > max_bytes as u64 {
                return Err(super::file_too_large_io_error(path, desc_len, max_bytes));
            }
            ApkAssetStream::Fd {
                file: std::fs::File::from(desc.fd),
                base_offset: desc.offset as u64,
                pos: 0,
                len: desc_len,
            }
        }
        Err(_) => ApkAssetStream::Compressed(Mutex::new(SendApkAsset(asset))),
    };
    super::BoundedStreamReader::new(stream, Some(total_len), max_bytes, path.to_path_buf())
}

struct AndroidAssetReader;

struct DocumentStream {
    file: std::fs::File,
    offset: u64,
}

impl io::Read for DocumentStream {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.file.read_at(bytes, self.offset) {
                Ok(count) => {
                    self.offset += count as u64;
                    return Ok(count);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl AssetReader for AndroidAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader + 'a>, AssetReaderError> {
        let max_bytes = super::super::asset_byte_limit_for_path(path);
        match open_apk_bounded_reader(path, max_bytes) {
            Ok(reader) => return Ok(Box::new(reader)),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && path == Path::new("main.hdp") => {}
            Err(error) => return Err(reader_error(error, path)),
        }
        let package = wait_for_selection().await?;
        let doc_reader = super::BoundedStreamReader::new(
            DocumentStream {
                file: package.main.try_clone()?,
                offset: 0,
            },
            None,
            max_bytes,
            path.to_path_buf(),
        )
        .map_err(|error| reader_error(error, path))?;
        Ok(Box::new(doc_reader))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<VecReader, AssetReaderError> {
        let mut name = path.as_os_str().to_os_string();
        name.push(".meta");
        let meta = PathBuf::from(name);
        read_bounded(
            Path::new(""),
            &meta,
            crate::texture::composite::MAX_DESCRIPTOR_BYTES,
        )
        .map(VecReader::new)
        .map_err(|error| reader_error(error, &meta))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let files =
            list_files(Path::new(""), path, false).map_err(|error| reader_error(error, path))?;
        Ok(Box::new(stream::iter(files.into_iter().filter(|path| {
            path.extension().is_none_or(|extension| extension != "meta")
        }))))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        let manager = app()?.asset_manager();
        let name = asset_path(path)?;
        if manager.open(&name).is_some() {
            return Ok(false);
        }
        Ok(!list_files(Path::new(""), path, false)?.is_empty())
    }
}

fn reader_error(error: io::Error, path: &Path) -> AssetReaderError {
    if error.kind() == io::ErrorKind::NotFound {
        AssetReaderError::NotFound(path.to_path_buf())
    } else {
        error.into()
    }
}

pub(super) fn register_asset_source(app: &mut App, _root: &str) {
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::new(|| Box::new(AndroidAssetReader)),
    );
}

fn duplicate_descriptor(fd: i32) -> io::Result<OwnedFd> {
    if fd < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid document descriptor",
        ));
    }
    // The picker owns this descriptor until the synchronous native callback returns.
    unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()
}

#[unsafe(no_mangle)]
pub(crate) extern "system" fn Java_org_hiraku_app_HdpPicker_volumeCount(
    mut env: jni::EnvUnowned<'_>,
    _class: jni::objects::JClass<'_>,
    fd: jni::sys::jint,
) -> jni::sys::jint {
    env.with_env(|_| -> jni::errors::Result<i32> {
        let result = duplicate_descriptor(fd)
            .map(std::fs::File::from)
            .map_err(hiraku_hdp::HdpError::Io)
            .and_then(|mut file| Archive::read_volume_count(&mut file));
        match result {
            Ok(count) => Ok(i32::try_from(count).unwrap_or(-1)),
            Err(error) => {
                bevy::log::error!("invalid selected HDP: {error}");
                Ok(-1)
            }
        }
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

fn install_descriptors<'local>(
    env: &mut jni::Env<'local>,
    display_name: String,
    descriptors: jni::objects::JIntArray<'local>,
) -> jni::errors::Result<jni::objects::JString<'local>> {
    let mut raw = vec![0; descriptors.len(env)?];
    descriptors.get_region(env, 0, &mut raw)?;
    let files_result = raw
        .into_iter()
        .map(duplicate_descriptor)
        .map(|result| result.map(std::fs::File::from))
        .collect::<io::Result<Vec<_>>>();
    let files = match files_result {
        Ok(files) if !files.is_empty() => files,
        Ok(_) => return env.new_string("No HDP volumes provided"),
        Err(error) => return env.new_string(error.to_string()),
    };

    if let Some(slot) = LAUNCHER_PICKER_SLOT.load_full() {
        // Validate the HDP header/volumes before accepting so the picker can display
        // an error toast and let the user retry if a volume is corrupt or mismatched.
        let cloned = files
            .iter()
            .map(std::fs::File::try_clone)
            .collect::<io::Result<Vec<_>>>();
        match cloned
            .map_err(hiraku_hdp::HdpError::Io)
            .and_then(Archive::open_volume_files)
        {
            Ok(_) => {
                (slot.0)(Ok(AndroidPickedPackage {
                    display_name,
                    files,
                }));
                return Ok(jni::objects::JString::null());
            }
            Err(error) => return env.new_string(error.to_string()),
        }
    }

    let result = (|| -> Result<SelectedPackage, hiraku_hdp::HdpError> {
        let main = files
            .first()
            .ok_or(hiraku_hdp::HdpError::MissingVolume(0))?
            .try_clone()?;
        let archive = Archive::open_volume_files(files)?;
        Ok(SelectedPackage { archive, main })
    })();
    match result {
        Ok(package) => {
            if selection().result.set(Ok(package)).is_err() {
                return env.new_string("An HDP package is already selected");
            }
            selection().changed.notify(usize::MAX);
            Ok(jni::objects::JString::null())
        }
        Err(error) => env.new_string(error.to_string()),
    }
}

#[unsafe(no_mangle)]
pub(crate) extern "system" fn Java_org_hiraku_app_HdpPicker_install<'local>(
    mut env: jni::EnvUnowned<'local>,
    _class: jni::objects::JClass<'local>,
    descriptors: jni::objects::JIntArray<'local>,
) -> jni::objects::JString<'local> {
    env.with_env(|env| install_descriptors(env, "main.hdp".to_string(), descriptors))
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub(crate) extern "system" fn Java_org_hiraku_app_HdpPicker_installNamed<'local>(
    mut env: jni::EnvUnowned<'local>,
    _class: jni::objects::JClass<'local>,
    name: jni::objects::JString<'local>,
    descriptors: jni::objects::JIntArray<'local>,
) -> jni::objects::JString<'local> {
    env.with_env(|env| {
        let display_name = name
            .try_to_string(env)
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "main.hdp".to_string());
        install_descriptors(env, display_name, descriptors)
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub(crate) extern "system" fn Java_org_hiraku_app_HdpPicker_cancel(
    mut env: jni::EnvUnowned<'_>,
    _class: jni::objects::JClass<'_>,
) {
    env.with_env(|_| -> jni::errors::Result<()> {
        if dispatch_launcher_picker(Err("cancelled".into())) {
            return Ok(());
        }
        let _ = selection()
            .result
            .set(Err("HDP selection was cancelled".into()));
        selection().changed.notify(usize::MAX);
        Ok(())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}
