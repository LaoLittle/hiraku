//! Cross-platform Bevy UI launcher for opening and importing HDP packages.
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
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

const PENDING_INTENT_NONE: u8 = 0;
const PENDING_INTENT_OPEN: u8 = 1;
const PENDING_INTENT_IMPORT: u8 = 2;

#[inline]
fn encode_picker_intent(intent: PickerIntent) -> u8 {
    match intent {
        PickerIntent::Open => PENDING_INTENT_OPEN,
        PickerIntent::Import => PENDING_INTENT_IMPORT,
    }
}

#[cfg(any(target_os = "android", test))]
#[inline]
fn decode_picker_intent(raw: u8) -> Option<PickerIntent> {
    match raw {
        PENDING_INTENT_OPEN => Some(PickerIntent::Open),
        PENDING_INTENT_IMPORT => Some(PickerIntent::Import),
        _ => None,
    }
}

#[inline]
fn try_claim_pending_intent(slot: &AtomicU8, intent: PickerIntent) -> bool {
    slot.compare_exchange(
        PENDING_INTENT_NONE,
        encode_picker_intent(intent),
        Ordering::AcqRel,
        Ordering::Acquire,
    )
    .is_ok()
}

#[inline]
fn clear_pending_intent(slot: &AtomicU8) {
    slot.store(PENDING_INTENT_NONE, Ordering::Release);
}

#[cfg(any(target_os = "android", test))]
#[inline]
fn take_pending_intent(slot: &AtomicU8) -> Option<PickerIntent> {
    decode_picker_intent(slot.swap(PENDING_INTENT_NONE, Ordering::AcqRel))
}

/// Connects platform-native file pickers (desktop `rfd`, Android SAF, iOS `UIDocumentPicker`)
/// with the Bevy UI launcher.
#[derive(Resource)]
pub struct LauncherBridge {
    tx: crossbeam_channel::Sender<PickerResult>,
    rx: crossbeam_channel::Receiver<PickerResult>,
    pending_intent: Arc<AtomicU8>,
    platform_picker: Option<PlatformPickerFn>,
}

impl Default for LauncherBridge {
    fn default() -> Self {
        Self::new(None)
    }
}

impl LauncherBridge {
    pub fn new(platform_picker: Option<PlatformPickerFn>) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self {
            tx,
            rx,
            pending_intent: Arc::new(AtomicU8::new(PENDING_INTENT_NONE)),
            platform_picker,
        }
    }

    pub fn sender(&self) -> crossbeam_channel::Sender<PickerResult> {
        self.tx.clone()
    }

    pub fn pending_intent_slot(&self) -> Arc<AtomicU8> {
        self.pending_intent.clone()
    }

    pub fn push_result(&self, result: PickerResult) {
        clear_pending_intent(&self.pending_intent);
        let _ = self.tx.send(result);
    }

    pub(crate) fn request_pick(
        &self,
        intent: PickerIntent,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<(), String> {
        if !try_claim_pending_intent(&self.pending_intent, intent) {
            return Ok(());
        }

        if let Some(picker) = &self.platform_picker {
            if let Err(error) = picker(intent) {
                clear_pending_intent(&self.pending_intent);
                return Err(error);
            }
            return Ok(());
        }

        #[cfg(target_os = "android")]
        {
            let _ = wake;
            if let Err(error) = hiraku_engine::open_android_hdp_picker() {
                clear_pending_intent(&self.pending_intent);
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
            clear_pending_intent(&self.pending_intent);
            Err("File picker is not configured for this platform".to_string())
        }
    }

    pub(crate) fn drain_results(&self) -> Vec<PickerResult> {
        self.rx.try_iter().collect()
    }
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
fn spawn_desktop_file_picker(
    intent: PickerIntent,
    tx: crossbeam_channel::Sender<PickerResult>,
    pending_slot: Arc<AtomicU8>,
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
        clear_pending_intent(&pending_slot);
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
            clear_pending_intent(&pending_slot);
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
        app.insert_resource(hiraku_engine::runtime_control::RuntimeExitPolicy::NotifyHost)
            .add_message::<hiraku_engine::HirakuExit>()
            .add_message::<RequestRedraw>()
            .init_resource::<PendingLaunch>()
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
            )
            .add_systems(
                Last,
                handle_launcher_hiraku_exit
                    .after(hiraku_engine::runtime_control::RuntimeExitSystems)
                    .before(crate::window_identity::sync_window_icon)
                    .run_if(in_game),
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
        let intent = take_pending_intent(&pending).unwrap_or(PickerIntent::Open);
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
            let archive = Arc::new(archive);
            let storage_root = library::game_data_dir(&storage_namespace);
            if let Err(error) = hiraku_engine::publish_hdp_archive(
                world,
                Arc::clone(&archive),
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
            let identity = crate::window_identity::resolve_hdp_identity(&archive);
            crate::window_identity::apply_identity_to_world(world, &identity);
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

fn handle_launcher_hiraku_exit(
    world: &mut World,
    mut cursor: Local<bevy::ecs::message::MessageCursor<hiraku_engine::HirakuExit>>,
) {
    let triggered = world
        .get_resource::<Messages<hiraku_engine::HirakuExit>>()
        .is_some_and(|messages| cursor.read(messages).count() > 0);
    if !triggered {
        return;
    }
    return_to_launcher(world);
}

fn return_to_launcher(world: &mut World) {
    crate::teardown_presentation(world);
    hiraku_engine::unload_runtime_session(world);
    world.insert_resource(ClearColor(Color::BLACK));
    world.insert_resource(AppStage::Launcher);
    if let Some(mut pending) = world.get_resource_mut::<PendingLaunch>() {
        pending.0 = None;
    }
    if let Some(mut state) = world.get_resource_mut::<ui::LauncherState>() {
        state.reset_transient();
    }
    ui::setup_launcher(world);
    world.write_message(RequestRedraw);
    if let Some(mut latch) =
        world.get_resource_mut::<crate::platform::ios_bridge::IosRedrawLatch>()
    {
        latch.arm_warmup(3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    use bevy::window::{CursorOptions, PrimaryWindow, WindowCloseRequested, WindowLevel};
    use hiraku_engine::input::{
        HirakuActionInput, HirakuPointerInput, HirakuScrollInput, HirakuTextFocus, HirakuTextInput,
    };
    use hiraku_hdp::{PackOptions, PackageBuilder};

    fn temp_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hiraku-launcher-exit-{tag}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_test_hdp_with_icon(
        dir: &std::path::Path,
        file_name: &str,
        id: &str,
        name: &str,
        icon_png: Option<&[u8]>,
    ) -> PathBuf {
        let mut builder = PackageBuilder::new();
        let settings = match icon_png {
            Some(_) => format!(r#".{{ name: "{name}", id: "{id}", icon: "icon.png" }}"#),
            None => format!(r#".{{ name: "{name}", id: "{id}" }}"#),
        };
        builder
            .add_file("settings.hson", settings.as_bytes())
            .unwrap();
        if let Some(bytes) = icon_png {
            builder.add_file("icon.png", bytes).unwrap();
        }
        builder
            .add_file("startup.hks", b"label start:\n    exit()\n")
            .unwrap();
        let pkg = builder.build(PackOptions::default()).unwrap();
        let path = dir.join(file_name);
        std::fs::write(&path, &pkg.volumes[0]).unwrap();
        path
    }

    fn test_png_bytes() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([42, 128, 255, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn build_headless_launcher_app(insets: SafeAreaInsets) -> App {
        let mut app = App::new();
        let config = hiraku_engine::RuntimeLaunchConfig {
            defer_hdp_load: true,
            window_title: "Hiraku".to_string(),
            ..Default::default()
        };
        hiraku_engine::configure_runtime_app(&mut app, config);
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::window::WindowPlugin {
                close_when_requested: false,
                exit_condition: bevy::window::ExitCondition::DontExit,
                primary_window: Some(Window {
                    title: "Hiraku".to_string(),
                    ..default()
                }),
                ..default()
            },
            bevy::input::InputPlugin,
            bevy::picking::DefaultPickingPlugins,
            bevy::image::ImagePlugin::default(),
            bevy::text::TextPlugin,
            bevy::ui::UiPlugin,
            crate::platform::ios_bridge::IosWindowBridgePlugin,
        ))
        .init_asset::<TextureAtlasLayout>()
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<ColorMaterial>>()
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<HirakuActionInput>()
        .add_message::<HirakuTextInput>()
        .init_resource::<HirakuTextFocus>()
        .insert_resource(insets)
        .insert_resource(LauncherBridge::new(Some(Arc::new(|_| Ok(())))))
        .insert_resource(AppStage::Launcher)
        .add_plugins((
            crate::HirakuPresentationPlugin,
            crate::HirakuStandaloneExitPlugin,
            HirakuLauncherPlugin,
        ));
        app
    }

    #[test]
    fn launcher_hiraku_exit_unloads_restores_window_remounts_ui_and_allows_second_launch() {
        let root = temp_dir("roundtrip");
        let unique_a = format!("test_exit_a_{}", std::process::id());
        let unique_b = format!("test_exit_b_{}", std::process::id());
        let hdp_a =
            write_test_hdp_with_icon(&root, "game_a.hdp", &unique_a, "Game A", Some(&test_png_bytes()));
        let hdp_b = write_test_hdp_with_icon(&root, "game_b.hdp", &unique_b, "Game B", None);

        let insets = SafeAreaInsets {
            top: 20.0,
            right: 44.0,
            bottom: 21.0,
            left: 44.0,
        };
        let mut app = build_headless_launcher_app(insets);

        // Startup runs and mounts Launcher UI cleanly.
        app.update();
        assert_eq!(
            *app.world()
                .resource::<hiraku_engine::runtime_control::RuntimeExitPolicy>(),
            hiraku_engine::runtime_control::RuntimeExitPolicy::NotifyHost
        );
        assert_eq!(*app.world().resource::<AppStage>(), AppStage::Launcher);
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<ui::LauncherCamera>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<ui::LauncherRoot>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<crate::PresentationCamera>>()
                .iter(app.world())
                .count(),
            0
        );

        // Launch Game A through PendingLaunch.
        app.world_mut().resource_mut::<PendingLaunch>().0 =
            Some(LaunchTarget::DirectPackage(PickedHdp::Paths {
                display_name: "game_a.hdp".to_string(),
                volumes: vec![hdp_a],
            }));
        app.update();
        assert_eq!(*app.world().resource::<AppStage>(), AppStage::Game);
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, Or<(With<ui::LauncherCamera>, With<ui::LauncherRoot>)>>()
                .iter(app.world())
                .count(),
            0
        );

        // Simulate active game presentation + window/cursor/ClearColor mutations.
        app.insert_resource(hiraku_engine::HirakuCanvas::new(
            Handle::default(),
            UVec2::new(1280, 720),
        ));
        app.insert_resource(ClearColor(Color::srgb(0.8, 0.2, 0.1)));
        let primary = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window");
        {
            let win = app.world().get::<Window>(primary).unwrap();
            assert_eq!(
                win.title, "Game A",
                "launcher launch must automatically apply settings.hson name to Window.title"
            );
            let icon_state = app.world().resource::<crate::window_identity::WindowIconState>();
            assert!(
                icon_state.desired.is_some(),
                "launcher launch must automatically apply settings.hson icon to WindowIconState"
            );
        }
        {
            let mut win = app.world_mut().get_mut::<Window>(primary).unwrap();
            win.window_level = WindowLevel::AlwaysOnTop;
            win.ime_enabled = true;
        }
        if let Some(mut cursor) = app.world_mut().get_mut::<CursorOptions>(primary) {
            cursor.visible = false;
        }
        {
            let mut state = app.world_mut().resource_mut::<ui::LauncherState>();
            state.drag_hovering = true;
            state.error_message = Some("stale".to_string());
        }
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<crate::PresentationCamera>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<crate::CanvasPresentation>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<crate::CanvasBackdrop>>()
                .iter(app.world())
                .count(),
            1
        );

        // Drain initial iOS warmup frames and clear RequestRedraw before HirakuExit.
        while app
            .world_mut()
            .resource_mut::<crate::platform::ios_bridge::IosRedrawLatch>()
            .consume_should_continue()
        {}
        let mut redraw_cursor = bevy::ecs::message::MessageCursor::<RequestRedraw>::default();
        let _ = redraw_cursor
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();

        // Emit HirakuExit (simulating script exit() after ExitDrain completes).
        app.world_mut().write_message(hiraku_engine::HirakuExit);
        app.update();

        // 1. Must NOT emit AppExit in launcher mode.
        assert!(
            app.world().resource::<Messages<AppExit>>().is_empty(),
            "HirakuExit in launcher mode must return to launcher instead of exiting the app"
        );
        // 2. Game presentation & runtime session unloaded.
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, Or<(
                    With<crate::PresentationCamera>,
                    With<crate::CanvasPresentation>,
                    With<crate::CanvasBackdrop>,
                )>>()
                .iter(app.world())
                .count(),
            0
        );
        assert!(
            !app.world().contains_resource::<hiraku_engine::HirakuCanvas>(),
            "unload_runtime_session must remove HirakuCanvas"
        );
        // 3. Window, icon, cursor, and ClearColor restored.
        let win = app.world().get::<Window>(primary).unwrap();
        assert_eq!(win.title, "Hiraku");
        assert_eq!(win.window_level, WindowLevel::Normal);
        assert!(!win.ime_enabled);
        assert!(
            app.world()
                .resource::<crate::window_identity::WindowIconState>()
                .desired
                .is_none(),
            "returning to launcher must clear custom game window icon"
        );
        if let Some(cursor) = app.world().get::<CursorOptions>(primary) {
            assert!(cursor.visible);
        }
        assert_eq!(app.world().resource::<ClearColor>().0, Color::BLACK);
        // 4. AppStage switched back to Launcher and transient state reset.
        assert_eq!(*app.world().resource::<AppStage>(), AppStage::Launcher);
        let state = app.world().resource::<ui::LauncherState>();
        assert!(state.active_menu.is_none());
        assert!(state.error_message.is_none());
        assert!(!state.drag_hovering);
        // 5. Launcher UI re-mounted cleanly without duplication, preserving SafeAreaInsets & LauncherBridge.
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<ui::LauncherCamera>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<ui::LauncherRoot>>()
                .iter(app.world())
                .count(),
            1
        );
        assert_eq!(*app.world().resource::<SafeAreaInsets>(), insets);
        assert!(app.world().contains_resource::<LauncherBridge>());
        let root_node = app
            .world_mut()
            .query_filtered::<&Node, With<ui::LauncherRoot>>()
            .single(app.world())
            .expect("launcher root node");
        assert_eq!(root_node.padding.top, px(insets.top));
        assert_eq!(root_node.padding.left, px(insets.left));
        // 6. Reactive redraw and iOS latch armed.
        assert!(
            redraw_cursor
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0
        );
        assert!(
            app.world_mut()
                .resource_mut::<crate::platform::ios_bridge::IosRedrawLatch>()
                .consume_should_continue()
        );

        // Launch Game B cleanly after returning to Launcher!
        app.world_mut().resource_mut::<PendingLaunch>().0 =
            Some(LaunchTarget::DirectPackage(PickedHdp::Paths {
                display_name: "game_b.hdp".to_string(),
                volumes: vec![hdp_b],
            }));
        app.update();
        assert_eq!(*app.world().resource::<AppStage>(), AppStage::Game);
        assert_eq!(
            app.world().get::<Window>(primary).unwrap().title,
            "Game B",
            "second game launch must update Window.title to Game B"
        );
        assert!(
            app.world()
                .resource::<crate::window_identity::WindowIconState>()
                .desired
                .is_none(),
            "game without icon must leave WindowIconState cleared"
        );
        assert!(
            app.world()
                .resource::<ui::LauncherState>()
                .error_message
                .is_none(),
            "second game launch after return-to-launcher must succeed without error"
        );
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, Or<(With<ui::LauncherCamera>, With<ui::LauncherRoot>)>>()
                .iter(app.world())
                .count(),
            0
        );

        // Presentation re-spawns cleanly for Game B.
        app.insert_resource(hiraku_engine::HirakuCanvas::new(
            Handle::default(),
            UVec2::new(1920, 1080),
        ));
        app.update();
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<crate::PresentationCamera>>()
                .iter(app.world())
                .count(),
            1
        );

        // OS window close still emits AppExit::Success even in launcher mode.
        app.world_mut()
            .write_message(WindowCloseRequested { window: primary });
        app.update();
        let exits: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<AppExit>>()
            .drain()
            .collect();
        assert_eq!(exits, vec![AppExit::Success]);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(library::game_data_dir(&unique_a));
        let _ = std::fs::remove_dir_all(library::game_data_dir(&unique_b));
    }

    #[test]
    fn launcher_bridge_atomic_pending_intent_deduplicates_and_drains_lock_free() {
        let calls = Arc::new(AtomicU8::new(0));
        let calls_cb = Arc::clone(&calls);
        let bridge = LauncherBridge::new(Some(Arc::new(move |_| {
            calls_cb.fetch_add(1, Ordering::AcqRel);
            Ok(())
        })));

        assert_eq!(take_pending_intent(&bridge.pending_intent_slot()), None);
        bridge.request_pick(PickerIntent::Import, None).unwrap();
        // Second concurrent pick request while pending is ignored via CAS.
        bridge.request_pick(PickerIntent::Open, None).unwrap();
        assert_eq!(calls.load(Ordering::Acquire), 1);
        assert_eq!(
            take_pending_intent(&bridge.pending_intent_slot()),
            Some(PickerIntent::Import)
        );
        assert_eq!(take_pending_intent(&bridge.pending_intent_slot()), None);

        // Next pick succeeds once taken, and push_result clears pending + enqueues result.
        bridge.request_pick(PickerIntent::Open, None).unwrap();
        assert_eq!(calls.load(Ordering::Acquire), 2);
        bridge.push_result(PickerResult::Cancelled);
        assert_eq!(take_pending_intent(&bridge.pending_intent_slot()), None);
        assert_eq!(bridge.drain_results().len(), 1);
        assert!(bridge.drain_results().is_empty());
    }
}
