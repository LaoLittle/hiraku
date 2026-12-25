//! Native iOS UISceneDelegate host bridge.
//!
//! Instead of letting `winit` hijack `UIApplicationMain` with a legacy
//! `UIApplicationDelegate` window, the Swift shell owns `AppDelegate`,
//! `SceneDelegate`, `UIWindow`, `MetalView` (`CAMetalLayer`), and `CADisplayLink`,
//! and drives Bevy through this C ABI.
use std::{
    ffi::{CStr, c_char, c_void},
    fs::File,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::Arc,
};

use bevy::{
    asset::{AssetMetaCheck, AssetPlugin},
    prelude::*,
    render::pipelined_rendering::PipelinedRenderingPlugin,
    window::{PresentMode, RawHandleWrapper, WindowPlugin, WindowResolution, WindowWrapper},
    winit::WinitPlugin,
};
use hiraku_engine::{HirakuPluginGroup, configure_runtime_app};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, UiKitDisplayHandle, UiKitWindowHandle, WindowHandle,
};

use super::{
    ios_bridge::{
        IosRedrawLatch, IosWindowBridgePlugin, apply_resize, apply_safe_area, attach_raw_handle,
        decode_lifecycle, decode_touch_phase, launch_config_for_hdp, push_back_action, push_focus,
        push_lifecycle, push_text_input, push_touch,
    },
    redraw::HostWaker,
};

pub type HirakuIosWakeFn = extern "C" fn(*mut c_void);
pub type HirakuIosPickHdpFn = extern "C" fn(*mut c_void, u8);

struct SendWakeContext(*mut c_void);
// SAFETY: Swift passes an unretained or retained object pointer whose wake
// callback dispatches asynchronously to DispatchQueue.main.
unsafe impl Send for SendWakeContext {}
unsafe impl Sync for SendWakeContext {}

struct IosWindowHandle {
    ui_view: NonNull<c_void>,
    ui_view_controller: Option<NonNull<c_void>>,
}

// SAFETY: The underlying UIView/UIViewController live on the main thread for the
// entire lifetime of `HirakuIosApp`, and `PipelinedRenderingPlugin` is disabled
// on iOS so Metal surface creation and rendering stay on the main thread.
unsafe impl Send for IosWindowHandle {}
unsafe impl Sync for IosWindowHandle {}

impl HasWindowHandle for IosWindowHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let mut handle = UiKitWindowHandle::new(self.ui_view);
        handle.ui_view_controller = self.ui_view_controller;
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::UiKit(handle)) })
    }
}

impl HasDisplayHandle for IosWindowHandle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::UiKit(UiKitDisplayHandle::new()))
        })
    }
}

pub struct HirakuIosApp {
    app: App,
}

fn c_str_opt<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok().filter(|s| !s.is_empty())
}

/// Creates and initializes a Bevy/Hiraku runtime bound to a UIKit `CAMetalLayer`-backed `UIView`.
///
/// Must be called on the iOS main thread after the `UIWindowScene` and view are attached.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_create(
    ui_view: *mut c_void,
    ui_view_controller: *mut c_void,
    width_px: u32,
    height_px: u32,
    scale_factor: f32,
    data_dir_utf8: *const c_char,
    hdp_path_utf8: *const c_char,
    wake_ctx: *mut c_void,
    wake_fn: Option<HirakuIosWakeFn>,
    pick_hdp_fn: Option<HirakuIosPickHdpFn>,
) -> *mut HirakuIosApp {
    let Some(ui_view) = NonNull::new(ui_view) else {
        return std::ptr::null_mut();
    };
    let ui_view_controller = NonNull::new(ui_view_controller);

    if let Some(data_dir) = c_str_opt(data_dir_utf8) {
        let _ = std::fs::create_dir_all(data_dir);
        let _ = std::env::set_current_dir(data_dir);
    }

    let hdp_path = c_str_opt(hdp_path_utf8).map(Path::new);
    let launcher_mode = hdp_path.is_none();
    let mut config = launch_config_for_hdp(hdp_path);
    if launcher_mode {
        config.defer_hdp_load = true;
        config.window_title = "Hiraku".to_string();
    }
    let asset_root = config.asset_root.clone();
    let window_title = config.window_title.clone();

    let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let width_px = width_px.max(1);
    let height_px = height_px.max(1);

    let mut app = App::new();
    configure_runtime_app(&mut app, config);
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<WinitPlugin>()
            .disable::<PipelinedRenderingPlugin>()
            .set(crate::logging::log_plugin())
            .set(AssetPlugin {
                file_path: asset_root,
                meta_check: AssetMetaCheck::Never,
                ..default()
            })
            .set(WindowPlugin {
                close_when_requested: false,
                exit_condition: bevy::window::ExitCondition::DontExit,
                primary_window: Some(Window {
                    title: window_title,
                    resolution: WindowResolution::new(width_px, height_px)
                        .with_scale_factor_override(scale_factor),
                    present_mode: PresentMode::AutoVsync,
                    focused: true,
                    ..default()
                }),
                ..default()
            }),
    );

    app.add_plugins(IosWindowBridgePlugin);

    if let Some(wake_fn) = wake_fn {
        let ctx = SendWakeContext(wake_ctx);
        let wake_flag = app
            .world()
            .resource::<IosRedrawLatch>()
            .external_wake_flag();
        app.insert_resource(HostWaker(Arc::new(move || {
            wake_flag.store(true, std::sync::atomic::Ordering::Release);
            let ctx = &ctx;
            wake_fn(ctx.0);
        })));
    }

    app.add_plugins(HirakuPluginGroup);
    app.insert_resource(hiraku_engine::runtime_control::RuntimeExitPolicy::NotifyHost);
    app.add_plugins(crate::HirakuPresentationPlugin);

    if launcher_mode {
        let picker = pick_hdp_fn.map(|pick_fn| {
            let ctx = SendWakeContext(wake_ctx);
            Arc::new(move |intent: crate::launcher::PickerIntent| -> Result<(), String> {
                let ctx = &ctx;
                let raw = match intent {
                    crate::launcher::PickerIntent::Open => 0u8,
                    crate::launcher::PickerIntent::Import => 1u8,
                };
                pick_fn(ctx.0, raw);
                Ok(())
            }) as crate::launcher::PlatformPickerFn
        });
        app.insert_resource(crate::launcher::LauncherBridge::new(picker));
        app.insert_resource(crate::launcher::AppStage::Launcher);
        app.add_plugins(crate::launcher::HirakuLauncherPlugin);
    } else {
        app.add_plugins(crate::HirakuStandaloneExitPlugin);
    }

    let wrapper = WindowWrapper::new(IosWindowHandle {
        ui_view,
        ui_view_controller,
    });
    let Ok(raw_handle) = RawHandleWrapper::new(&wrapper) else {
        return std::ptr::null_mut();
    };
    attach_raw_handle(app.world_mut(), raw_handle);

    app.finish();
    app.cleanup();

    Box::into_raw(Box::new(HirakuIosApp { app }))
}

/// Advances one frame on the iOS main thread.
///
/// Returns `true` while further frames are needed (animations, warmup, or explicit redraw requests);
/// returns `false` when the host may pause `CADisplayLink` until woken by `wake_fn` or user input.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_tick(app: *mut HirakuIosApp) -> bool {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return false;
    };
    ios_app.app.update();
    ios_app
        .app
        .world_mut()
        .get_resource_mut::<IosRedrawLatch>()
        .is_some_and(|mut latch| latch.consume_should_continue())
}

#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_resize(
    app: *mut HirakuIosApp,
    width_px: u32,
    height_px: u32,
    scale_factor: f32,
) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    apply_resize(ios_app.app.world_mut(), width_px, height_px, scale_factor);
}

#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_set_safe_area(
    app: *mut HirakuIosApp,
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    apply_safe_area(ios_app.app.world_mut(), top, right, bottom, left);
}

/// Forwards a UIKit touch event in logical points (`touch.location(in: view)`).
/// `phase`: 0 = Started, 1 = Moved, 2 = Ended, 3 = Canceled.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_touch(
    app: *mut HirakuIosApp,
    id: u64,
    phase: u8,
    x_logical: f32,
    y_logical: f32,
) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    let Some(phase) = decode_touch_phase(phase) else {
        return;
    };
    push_touch(ios_app.app.world_mut(), id, phase, x_logical, y_logical);
}

/// Updates window focus state (e.g., on `sceneWillResignActive` / `sceneDidBecomeActive`).
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_set_focused(app: *mut HirakuIosApp, focused: bool) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    push_focus(ios_app.app.world_mut(), focused);
}

/// Forwards UIScene lifecycle transitions.
/// `state`: 0 = WillSuspend, 1 = Suspended, 2 = WillResume, 3 = Running.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_set_lifecycle(app: *mut HirakuIosApp, state: u8) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    let Some(lifecycle) = decode_lifecycle(state) else {
        return;
    };
    push_lifecycle(ios_app.app.world_mut(), lifecycle);
}

/// Inserts UTF-8 text from a native iOS text input control.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_text_input(app: *mut HirakuIosApp, text_utf8: *const c_char) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    let Some(text) = c_str_opt(text_utf8) else {
        return;
    };
    push_text_input(ios_app.app.world_mut(), text.to_owned());
}

/// Dispatches the engine's Back action (e.g., from a native edge gesture or toolbar button).
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_back(app: *mut HirakuIosApp) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    push_back_action(ios_app.app.world_mut());
}

/// Returns the HDP volume count (>= 1) for a valid main `.hdp` file, or `-1` on error.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_hdp_volume_count(path_utf8: *const c_char) -> i32 {
    let Some(path) = c_str_opt(path_utf8) else {
        return -1;
    };
    let Ok(mut file) = File::open(path) else {
        return -1;
    };
    match hiraku_hdp::Archive::read_volume_count(&mut file) {
        Ok(count) => i32::try_from(count).unwrap_or(-1),
        Err(_) => -1,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_on_hdp_picked(
    app: *mut HirakuIosApp,
    intent: u8,
    display_name_utf8: *const c_char,
    volume_paths_utf8: *const *const c_char,
    volume_count: u32,
) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    let intent = if intent == 1 {
        crate::launcher::PickerIntent::Import
    } else {
        crate::launcher::PickerIntent::Open
    };
    let display_name = c_str_opt(display_name_utf8)
        .unwrap_or("game.hdp")
        .to_string();
    let mut volumes = Vec::new();
    if !volume_paths_utf8.is_null() {
        for index in 0..volume_count as usize {
            let ptr = unsafe { *volume_paths_utf8.add(index) };
            if let Some(path) = c_str_opt(ptr) {
                volumes.push(PathBuf::from(path));
            }
        }
    }
    let world = ios_app.app.world_mut();
    if let Some(bridge) = world.get_resource::<crate::launcher::LauncherBridge>() {
        if volumes.is_empty() {
            bridge.push_result(crate::launcher::PickerResult::Error(
                "No HDP volumes selected".to_string(),
            ));
        } else {
            bridge.push_result(crate::launcher::PickerResult::Selected {
                intent,
                package: crate::launcher::PickedHdp::Paths {
                    display_name,
                    volumes,
                },
            });
        }
    }
    world.write_message(bevy::window::RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_on_hdp_pick_cancelled(app: *mut HirakuIosApp) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    let world = ios_app.app.world_mut();
    if let Some(bridge) = world.get_resource::<crate::launcher::LauncherBridge>() {
        bridge.push_result(crate::launcher::PickerResult::Cancelled);
    }
    world.write_message(bevy::window::RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_on_hdp_pick_error(app: *mut HirakuIosApp, message_utf8: *const c_char) {
    let Some(ios_app) = (unsafe { app.as_mut() }) else {
        return;
    };
    let message = c_str_opt(message_utf8)
        .unwrap_or("Failed to select HDP package")
        .to_string();
    let world = ios_app.app.world_mut();
    if let Some(bridge) = world.get_resource::<crate::launcher::LauncherBridge>() {
        bridge.push_result(crate::launcher::PickerResult::Error(message));
    }
    world.write_message(bevy::window::RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

/// Tears down the Bevy/Hiraku runtime and releases its Rust allocations.
#[unsafe(no_mangle)]
pub extern "C" fn hiraku_ios_destroy(app: *mut HirakuIosApp) {
    if app.is_null() {
        return;
    }
    hiraku_storage::set_runtime_waker(None);
    unsafe {
        drop(Box::from_raw(app));
    }
}
