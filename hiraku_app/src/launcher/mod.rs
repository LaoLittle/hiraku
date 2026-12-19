//! Cross-platform Bevy UI launcher for opening and importing HDP packages.
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
};

use bevy::{
    prelude::*,
    window::{FileDragAndDrop, RequestRedraw},
};
use hiraku_hdp::Archive;

use crate::platform::redraw::HostWaker;

pub(crate) mod icons;
pub(crate) mod library;
mod ui;

#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppStage {
    Launcher,
    Game,
}

pub(crate) fn in_launcher(stage: Option<Res<AppStage>>) -> bool {
    stage.is_some_and(|stage| *stage == AppStage::Launcher)
}

pub(crate) fn in_game(stage: Option<Res<AppStage>>) -> bool {
    stage.is_none_or(|stage| *stage == AppStage::Game)
}

/// Safe-area insets (in logical points) reported by mobile hosts (iOS notch / home indicator, etc.).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeAreaInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerIntent {
    Open,
    Import,
}

pub enum PickedHdp {
    Paths {
        display_name: String,
        volumes: Vec<PathBuf>,
    },
    Files {
        display_name: String,
        volumes: Vec<std::fs::File>,
    },
}

pub enum PickerResult {
    Selected {
        intent: PickerIntent,
        package: PickedHdp,
    },
    Cancelled,
    Error(String),
}

pub type PlatformPickerFn = Arc<dyn Fn(PickerIntent) -> Result<(), String> + Send + Sync>;

/// Connects platform-native file pickers (desktop `rfd`, Android SAF, iOS `UIDocumentPicker`)
/// with the Bevy UI launcher.
#[derive(Resource)]
pub struct LauncherBridge {
    tx: mpsc::Sender<PickerResult>,
    rx: Mutex<mpsc::Receiver<PickerResult>>,
    pending_intent: Arc<Mutex<Option<PickerIntent>>>,
    platform_picker: Option<PlatformPickerFn>,
}

impl Default for LauncherBridge {
    fn default() -> Self {
        Self::new(None)
    }
}

impl LauncherBridge {
    pub fn new(platform_picker: Option<PlatformPickerFn>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx: Mutex::new(rx),
            pending_intent: Arc::new(Mutex::new(None)),
            platform_picker,
        }
    }

    pub fn sender(&self) -> mpsc::Sender<PickerResult> {
        self.tx.clone()
    }

    pub fn pending_intent_slot(&self) -> Arc<Mutex<Option<PickerIntent>>> {
        self.pending_intent.clone()
    }

    pub fn push_result(&self, result: PickerResult) {
        if let Ok(mut pending) = self.pending_intent.lock() {
            *pending = None;
        }
        let _ = self.tx.send(result);
    }

    pub(crate) fn request_pick(
        &self,
        intent: PickerIntent,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<(), String> {
        if let Ok(mut pending) = self.pending_intent.lock() {
            if pending.is_some() {
                return Ok(());
            }
            *pending = Some(intent);
        }

        if let Some(picker) = &self.platform_picker {
            if let Err(error) = picker(intent) {
                if let Ok(mut pending) = self.pending_intent.lock() {
                    *pending = None;
                }
                return Err(error);
            }
            return Ok(());
        }

        #[cfg(target_os = "android")]
        {
            let _ = wake;
            if let Err(error) = hiraku_engine::open_android_hdp_picker() {
                if let Ok(mut pending) = self.pending_intent.lock() {
                    *pending = None;
                }
                return Err(error);
            }
            return Ok(());
        }

        #[cfg(all(
            not(target_arch = "wasm32"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        {
            let tx = self.tx.clone();
            let pending_slot = self.pending_intent.clone();
            spawn_desktop_file_picker(intent, tx, pending_slot, wake);
            return Ok(());
        }

        #[allow(unreachable_code)]
        {
            let _ = wake;
            if let Ok(mut pending) = self.pending_intent.lock() {
                *pending = None;
            }
            Err("File picker is not configured for this platform".to_string())
        }
    }

    pub(crate) fn drain_results(&self) -> Vec<PickerResult> {
        let Ok(rx) = self.rx.lock() else {
            return Vec::new();
        };
        let mut results = Vec::new();
        while let Ok(item) = rx.try_recv() {
            results.push(item);
        }
        results
    }
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
fn spawn_desktop_file_picker(
    intent: PickerIntent,
    tx: mpsc::Sender<PickerResult>,
    pending_slot: Arc<Mutex<Option<PickerIntent>>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let title = match intent {
        PickerIntent::Open => "Open Hiraku Data Package (.hdp)",
        PickerIntent::Import => "Import Hiraku Data Package (.hdp)",
    };

    #[cfg(target_os = "macos")]
    {
        // On macOS, NSOpenPanel must be presented on the main thread; calling
        // `rfd::FileDialog::pick_file()` synchronously here is safe and modal.
        let picked = rfd::FileDialog::new()
            .set_title(title)
            .add_filter("Hiraku Data Package", &["hdp"])
            .pick_file();
        if let Ok(mut pending) = pending_slot.lock() {
            *pending = None;
        }
        let result = match picked {
            Some(path) => resolve_picked_desktop_path(intent, path),
            None => PickerResult::Cancelled,
        };
        let _ = tx.send(result);
        if let Some(wake) = wake {
            wake();
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title(title)
                .add_filter("Hiraku Data Package", &["hdp"])
                .pick_file();
            if let Ok(mut pending) = pending_slot.lock() {
                *pending = None;
            }
            let result = match picked {
                Some(path) => resolve_picked_desktop_path(intent, path),
                None => PickerResult::Cancelled,
            };
            let _ = tx.send(result);
            if let Some(wake) = wake {
                wake();
            }
        });
    }
}

fn resolve_picked_desktop_path(intent: PickerIntent, path: PathBuf) -> PickerResult {
    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("game.hdp")
        .to_string();
    match library::resolve_desktop_volumes(&path) {
        Ok(volumes) => PickerResult::Selected {
            intent,
            package: PickedHdp::Paths {
                display_name,
                volumes,
            },
        },
        Err(error) => PickerResult::Error(error),
    }
}

/// Action queued by UI buttons, cards, drag-and-drop, or picker callbacks.
#[derive(Resource, Default)]
pub(crate) struct PendingLaunch(pub(crate) Option<LaunchTarget>);

pub(crate) enum LaunchTarget {
    LibraryEntry(library::LibraryEntry),
    DirectPackage(PickedHdp),
}

pub struct HirakuLauncherPlugin;

impl Plugin for HirakuLauncherPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<AppStage>() {
            app.insert_resource(AppStage::Launcher);
        }
        if !app.world().contains_resource::<SafeAreaInsets>() {
            app.init_resource::<SafeAreaInsets>();
        }
        if !app.world().contains_resource::<LauncherBridge>() {
            app.init_resource::<LauncherBridge>();
        }
        app.init_resource::<PendingLaunch>()
            .init_resource::<ui::LauncherState>()
            .init_resource::<ui::LauncherBundledFont>();

        #[cfg(target_os = "android")]
        install_android_picker_bridge(app);

        app.add_systems(Startup, ui::setup_launcher.run_if(in_launcher))
            .add_systems(
                Update,
                (
                    handle_file_drag_and_drop,
                    poll_picker_results,
                    poll_import_progress,
                    ui::update_long_press,
                    ui::handle_scroll_wheel,
                    ui::handle_touch_scroll,
                    ui::handle_escape_key,
                    ui::sync_safe_area_padding,
                    ui::rebuild_launcher_view_if_dirty,
                    execute_pending_launch,
                )
                    .chain()
                    .run_if(in_launcher),
            );
    }
}

#[cfg(target_os = "android")]
fn install_android_picker_bridge(app: &mut App) {
    let bridge = app.world().resource::<LauncherBridge>();
    let tx = bridge.sender();
    let pending = bridge.pending_intent_slot();
    let wake = app
        .world()
        .get_resource::<HostWaker>()
        .map(|w| w.0.clone());
    hiraku_engine::set_android_picker_handler(Some(Arc::new(move |result| {
        let intent = pending
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
            .unwrap_or(PickerIntent::Open);
        let mapped = match result {
            Ok(picked) => PickerResult::Selected {
                intent,
                package: PickedHdp::Files {
                    display_name: picked.display_name,
                    volumes: picked.files,
                },
            },
            Err(message) if message == "cancelled" => PickerResult::Cancelled,
            Err(message) => PickerResult::Error(message),
        };
        let _ = tx.send(mapped);
        if let Some(wake) = &wake {
            wake();
        }
    })));
}

fn handle_file_drag_and_drop(
    mut events: MessageReader<FileDragAndDrop>,
    mut state: ResMut<ui::LauncherState>,
    mut pending: ResMut<PendingLaunch>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    for event in events.read() {
        match event {
            FileDragAndDrop::HoveredFile { .. } => {
                if !state.drag_hovering {
                    state.drag_hovering = true;
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            }
            FileDragAndDrop::HoveredFileCanceled { .. } => {
                if state.drag_hovering {
                    state.drag_hovering = false;
                    state.dirty = true;
                    redraw.write(RequestRedraw);
                }
            }
            FileDragAndDrop::DroppedFile { path_buf, .. } => {
                state.drag_hovering = false;
                state.dirty = true;
                redraw.write(RequestRedraw);
                if state.importing.is_some() {
                    continue;
                }
                let is_hdp = path_buf
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("hdp"));
                if !is_hdp {
                    state.error_message = Some(
                        "Please drop a main .hdp package file (not a continuation volume)."
                            .to_string(),
                    );
                    continue;
                }
                match resolve_picked_desktop_path(PickerIntent::Open, path_buf.clone()) {
                    PickerResult::Selected { package, .. } => {
                        state.error_message = None;
                        pending.0 = Some(LaunchTarget::DirectPackage(package));
                    }
                    PickerResult::Error(error) => {
                        state.error_message = Some(error);
                    }
                    PickerResult::Cancelled => {}
                }
            }
        }
    }
}

fn poll_picker_results(
    bridge: Res<LauncherBridge>,
    waker: Option<Res<HostWaker>>,
    mut state: ResMut<ui::LauncherState>,
    mut pending: ResMut<PendingLaunch>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    for result in bridge.drain_results() {
        redraw.write(RequestRedraw);
        match result {
            PickerResult::Cancelled => {}
            PickerResult::Error(message) => {
                state.error_message = Some(message);
                state.dirty = true;
            }
            PickerResult::Selected {
                intent: PickerIntent::Open,
                package,
            } => {
                state.error_message = None;
                state.active_menu = None;
                pending.0 = Some(LaunchTarget::DirectPackage(package));
            }
            PickerResult::Selected {
                intent: PickerIntent::Import,
                package,
            } => {
                state.error_message = None;
                state.active_menu = None;
                let wake = waker.as_ref().map(|w| w.0.clone());
                let progress = library::start_import(library::library_dir(), package, wake);
                state.importing = Some(progress);
                state.dirty = true;
            }
        }
    }
}

fn poll_import_progress(
    mut state: ResMut<ui::LauncherState>,
    mut images: ResMut<Assets<Image>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(progress) = state.importing.clone() else {
        return;
    };
    redraw.write(RequestRedraw);
    if let Some(outcome) = progress.take_result() {
        state.importing = None;
        match outcome {
            Ok(_) => {
                state.error_message = None;
                state.reload_library(&mut images);
            }
            Err(error) => {
                state.error_message = Some(error);
            }
        }
        state.dirty = true;
    } else {
        // Refresh the lightweight progress text/bar smoothly while importing.
        state.progress_tick = state.progress_tick.wrapping_add(1);
    }
}

fn execute_pending_launch(world: &mut World) {
    let target = world
        .get_resource_mut::<PendingLaunch>()
        .and_then(|mut p| p.0.take());
    let Some(target) = target else {
        return;
    };

    let open_result: Result<(Archive, PathBuf, String), String> = match target {
        LaunchTarget::LibraryEntry(entry) => Archive::open(&entry.hdp_path)
            .map(|archive| (archive, entry.hdp_path, entry.storage_namespace))
            .map_err(|e| format!("Failed to open {}: {e}", entry.file_name)),
        LaunchTarget::DirectPackage(package) => match package {
            PickedHdp::Paths {
                display_name,
                volumes,
            } => {
                let main_path = volumes
                    .first()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from(&display_name));
                Archive::open_volume_paths(volumes)
                    .map(|archive| {
                        let meta = hiraku_engine::read_hdp_metadata(&archive);
                        let stem = library::display_stem_from_filename(&display_name);
                        let ns =
                            library::sanitize_identifier(meta.id.as_deref().unwrap_or(&stem));
                        (archive, main_path, ns)
                    })
                    .map_err(|e| format!("Failed to open {display_name}: {e}"))
            }
            PickedHdp::Files {
                display_name,
                volumes,
            } => Archive::open_volume_files(volumes)
                .map(|archive| {
                    let meta = hiraku_engine::read_hdp_metadata(&archive);
                    let stem = library::display_stem_from_filename(&display_name);
                    let ns = library::sanitize_identifier(meta.id.as_deref().unwrap_or(&stem));
                    (archive, PathBuf::from(&display_name), ns)
                })
                .map_err(|e| format!("Failed to open {display_name}: {e}")),
        },
    };

    match open_result {
        Ok((archive, archive_path, storage_namespace)) => {
            let storage_root = library::game_data_dir(&storage_namespace);
            if let Err(error) = hiraku_engine::publish_hdp_archive(
                world,
                Arc::new(archive),
                archive_path,
                Some(storage_namespace),
                Some(storage_root),
            ) {
                if let Some(mut state) = world.get_resource_mut::<ui::LauncherState>() {
                    state.error_message = Some(error);
                    state.dirty = true;
                }
                return;
            }
            ui::teardown_launcher(world);
            world.insert_resource(AppStage::Game);
            world.write_message(RequestRedraw);
            if let Some(mut latch) = world.get_resource_mut::<crate::platform::ios_bridge::IosRedrawLatch>() {
                latch.arm_warmup(3);
            }
        }
        Err(error) => {
            if let Some(mut state) = world.get_resource_mut::<ui::LauncherState>() {
                state.error_message = Some(error);
                state.dirty = true;
            }
            world.write_message(RequestRedraw);
        }
    }
}
