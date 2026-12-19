//! Platform-neutral Bevy window/input/lifecycle bridge used by the native iOS host.
//!
//! Kept outside `#[cfg(target_os = "ios")]` so its event routing, window resizing,
//! redraw latching, and launch-path resolution are unit-tested on desktop hosts.
#![cfg_attr(not(target_os = "ios"), allow(dead_code))]
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use bevy::{
    input::touch::{TouchInput, TouchPhase},
    prelude::*,
    window::{
        AppLifecycle, PrimaryWindow, RawHandleWrapper, RawHandleWrapperHolder, RequestRedraw,
        WindowBackendScaleFactorChanged, WindowCreated, WindowEvent, WindowFocused, WindowResized,
        WindowScaleFactorChanged,
    },
};
use hiraku_engine::{
    RuntimeLaunchConfig,
    input::{HirakuAction, HirakuActionInput, HirakuTextInput},
};

const STARTUP_WARMUP_FRAMES: u8 = 6;
const RESUME_WARMUP_FRAMES: u8 = 3;

#[derive(Resource, Debug)]
pub(crate) struct IosRedrawLatch {
    redraw_requested: bool,
    warmup_frames: u8,
    external_wake: Arc<AtomicBool>,
}

impl Default for IosRedrawLatch {
    fn default() -> Self {
        Self {
            redraw_requested: true,
            warmup_frames: STARTUP_WARMUP_FRAMES,
            external_wake: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl IosRedrawLatch {
    /// Returns a thread-safe flag that background wakers (storage, render pipeline,
    /// timers) set before notifying Swift so wakes fired mid-frame are never lost.
    pub(crate) fn external_wake_flag(&self) -> Arc<AtomicBool> {
        self.external_wake.clone()
    }

    pub(crate) fn request_redraw(&mut self) {
        self.redraw_requested = true;
    }

    pub(crate) fn arm_warmup(&mut self, frames: u8) {
        self.warmup_frames = self.warmup_frames.max(frames);
        self.redraw_requested = true;
    }

    /// Consumes per-frame redraw state and returns whether the host display link
    /// should remain active for the next vsync.
    pub(crate) fn consume_should_continue(&mut self) -> bool {
        let requested = std::mem::take(&mut self.redraw_requested);
        let woken = self.external_wake.swap(false, Ordering::AcqRel);
        if self.warmup_frames > 0 {
            self.warmup_frames -= 1;
            return true;
        }
        requested || woken
    }
}

/// Replaces `WinitPlugin`'s redraw observer on iOS hosts driven by `CADisplayLink`.
pub(crate) struct IosWindowBridgePlugin;

impl Plugin for IosWindowBridgePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<IosRedrawLatch>()
            .add_systems(Last, capture_redraw_requests);
    }
}

fn capture_redraw_requests(
    mut requests: MessageReader<RequestRedraw>,
    mut latch: ResMut<IosRedrawLatch>,
) {
    if requests.read().next().is_some() {
        latch.request_redraw();
    }
}

pub(crate) fn launch_config_for_hdp(hdp_path: Option<&Path>) -> RuntimeLaunchConfig {
    let mut config = RuntimeLaunchConfig::default();
    let Some(path) = hdp_path else {
        return config;
    };
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("main.hdp");
    let asset_root = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .and_then(|parent| parent.to_str())
        .unwrap_or(".");
    config.asset_root = asset_root.to_string();
    config.settings_path = format!("hdp://{file_name}/settings.hson");
    config.default_startup_script = format!("hdp://{file_name}/startup.hks");
    config
}

pub(crate) fn primary_window_entity(world: &mut World) -> Option<Entity> {
    let mut query = world.query_filtered::<Entity, With<PrimaryWindow>>();
    query.iter(world).next()
}

pub(crate) fn attach_raw_handle(world: &mut World, handle: RawHandleWrapper) -> Option<Entity> {
    let window = primary_window_entity(world)?;
    let mut entity = world.entity_mut(window);
    if let Some(holder) = entity.get::<RawHandleWrapperHolder>()
        && let Ok(mut guard) = holder.0.lock()
    {
        *guard = Some(handle.clone());
    }
    entity.insert(handle);
    world.write_message(WindowCreated { window });
    world.write_message(WindowEvent::WindowCreated(WindowCreated { window }));
    world.write_message(AppLifecycle::Running);
    world.write_message(WindowEvent::AppLifecycle(AppLifecycle::Running));
    Some(window)
}

pub(crate) fn apply_resize(
    world: &mut World,
    width_px: u32,
    height_px: u32,
    scale_factor: f32,
) {
    let width_px = width_px.max(1);
    let height_px = height_px.max(1);
    let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let Some(window_entity) = primary_window_entity(world) else {
        return;
    };
    let (scale_changed, logical_width, logical_height) = {
        let Some(mut window) = world.get_mut::<Window>(window_entity) else {
            return;
        };
        let prev_scale = window.scale_factor();
        let scale_changed = (prev_scale - scale_factor).abs() > 1e-4;
        window.resolution.set_scale_factor_override(Some(scale_factor));
        window.resolution.set_physical_resolution(width_px, height_px);
        (scale_changed, window.width(), window.height())
    };
    if scale_changed {
        let backend_event = WindowBackendScaleFactorChanged {
            window: window_entity,
            scale_factor: f64::from(scale_factor),
        };
        let scale_event = WindowScaleFactorChanged {
            window: window_entity,
            scale_factor: f64::from(scale_factor),
        };
        world.write_message(backend_event.clone());
        world.write_message(WindowEvent::WindowBackendScaleFactorChanged(backend_event));
        world.write_message(scale_event.clone());
        world.write_message(WindowEvent::WindowScaleFactorChanged(scale_event));
    }
    let resized = WindowResized {
        window: window_entity,
        width: logical_width,
        height: logical_height,
    };
    world.write_message(resized.clone());
    world.write_message(WindowEvent::WindowResized(resized));
    world.write_message(RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.arm_warmup(RESUME_WARMUP_FRAMES);
    }
}

pub(crate) fn push_touch(
    world: &mut World,
    id: u64,
    phase: TouchPhase,
    x_logical: f32,
    y_logical: f32,
) {
    if !x_logical.is_finite() || !y_logical.is_finite() {
        return;
    }
    let Some(window) = primary_window_entity(world) else {
        return;
    };
    let touch = TouchInput {
        phase,
        position: Vec2::new(x_logical, y_logical),
        window,
        force: None,
        id,
    };
    world.write_message(touch);
    world.write_message(WindowEvent::TouchInput(touch));
    world.write_message(RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

pub(crate) fn push_focus(world: &mut World, focused: bool) {
    let Some(window_entity) = primary_window_entity(world) else {
        return;
    };
    if let Some(mut window) = world.get_mut::<Window>(window_entity) {
        window.focused = focused;
    }
    let event = WindowFocused {
        window: window_entity,
        focused,
    };
    world.write_message(event.clone());
    world.write_message(WindowEvent::WindowFocused(event));
    world.write_message(RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

pub(crate) fn push_lifecycle(world: &mut World, lifecycle: AppLifecycle) {
    world.write_message(lifecycle);
    world.write_message(WindowEvent::AppLifecycle(lifecycle));
    if matches!(lifecycle, AppLifecycle::WillResume | AppLifecycle::Running) {
        world.write_message(RequestRedraw);
        if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
            latch.arm_warmup(RESUME_WARMUP_FRAMES);
        }
    }
}

pub(crate) fn push_text_input(world: &mut World, text: String) {
    if text.is_empty() {
        return;
    }
    world.write_message(HirakuTextInput::Insert(text));
    world.write_message(RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

pub(crate) fn push_back_action(world: &mut World) {
    world.write_message(HirakuActionInput(HirakuAction::Back));
    world.write_message(RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

pub(crate) fn apply_safe_area(world: &mut World, top: f32, right: f32, bottom: f32, left: f32) {
    let insets = crate::launcher::SafeAreaInsets {
        top: if top.is_finite() { top.max(0.0) } else { 0.0 },
        right: if right.is_finite() { right.max(0.0) } else { 0.0 },
        bottom: if bottom.is_finite() { bottom.max(0.0) } else { 0.0 },
        left: if left.is_finite() { left.max(0.0) } else { 0.0 },
    };
    world.insert_resource(insets);
    world.write_message(RequestRedraw);
    if let Some(mut latch) = world.get_resource_mut::<IosRedrawLatch>() {
        latch.request_redraw();
    }
}

pub(crate) fn decode_touch_phase(phase: u8) -> Option<TouchPhase> {
    match phase {
        0 => Some(TouchPhase::Started),
        1 => Some(TouchPhase::Moved),
        2 => Some(TouchPhase::Ended),
        3 => Some(TouchPhase::Canceled),
        _ => None,
    }
}

pub(crate) fn decode_lifecycle(state: u8) -> Option<AppLifecycle> {
    match state {
        0 => Some(AppLifecycle::WillSuspend),
        1 => Some(AppLifecycle::Suspended),
        2 => Some(AppLifecycle::WillResume),
        3 => Some(AppLifecycle::Running),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::window::WindowPlugin;

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            WindowPlugin {
                primary_window: Some(Window {
                    resolution: bevy::window::WindowResolution::new(1170, 2532)
                        .with_scale_factor_override(3.0),
                    focused: true,
                    ..default()
                }),
                ..default()
            },
            IosWindowBridgePlugin,
        ))
        .add_message::<TouchInput>()
        .add_message::<HirakuTextInput>()
        .add_message::<HirakuActionInput>();
        app
    }

    #[test]
    fn launch_config_targets_selected_hdp_in_place() {
        let cfg = launch_config_for_hdp(Some(Path::new("/var/mobile/Documents/sample.hdp")));
        assert_eq!(cfg.asset_root, "/var/mobile/Documents");
        assert_eq!(cfg.settings_path, "hdp://sample.hdp/settings.hson");
        assert_eq!(cfg.default_startup_script, "hdp://sample.hdp/startup.hks");
    }

    #[test]
    fn resize_and_touch_update_primary_window_and_arm_redraw() {
        let mut app = test_app();
        // Drain initial warmup frames.
        for _ in 0..STARTUP_WARMUP_FRAMES {
            app.update();
            assert!(app.world_mut().resource_mut::<IosRedrawLatch>().consume_should_continue());
        }
        app.update();
        assert!(!app.world_mut().resource_mut::<IosRedrawLatch>().consume_should_continue());

        apply_resize(app.world_mut(), 2532, 1170, 3.0);
        let window_entity = primary_window_entity(app.world_mut()).expect("primary window");
        let window = app.world().get::<Window>(window_entity).expect("window");
        assert_eq!(window.physical_width(), 2532);
        assert_eq!(window.physical_height(), 1170);
        assert!((window.width() - 844.0).abs() < 1e-3);
        assert!((window.height() - 390.0).abs() < 1e-3);

        push_touch(app.world_mut(), 7, TouchPhase::Started, 100.0, 200.0);
        let mut cursor = bevy::ecs::message::MessageCursor::<WindowEvent>::default();
        let events: Vec<_> = cursor
            .read(app.world().resource::<Messages<WindowEvent>>())
            .cloned()
            .collect();
        assert!(events.iter().any(|e| matches!(
            e,
            WindowEvent::TouchInput(t) if t.id == 7 && t.phase == TouchPhase::Started
        )));
        assert!(app.world_mut().resource_mut::<IosRedrawLatch>().consume_should_continue());
    }

    #[test]
    fn external_wake_flag_keeps_display_link_alive_across_mid_frame_wakeup() {
        let mut app = test_app();
        // Drain warmup frames until the display link would pause.
        for _ in 0..STARTUP_WARMUP_FRAMES {
            app.update();
            assert!(app.world_mut().resource_mut::<IosRedrawLatch>().consume_should_continue());
        }
        app.update();
        assert!(!app.world_mut().resource_mut::<IosRedrawLatch>().consume_should_continue());

        // Simulate a background storage/render worker firing HostWaker mid-frame.
        let flag = app.world().resource::<IosRedrawLatch>().external_wake_flag();
        flag.store(true, Ordering::Release);
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<IosRedrawLatch>()
                .consume_should_continue(),
            "mid-frame background wake must keep CADisplayLink alive for the next frame"
        );
        // Once consumed, an idle frame with no further wakes pauses cleanly again.
        app.update();
        assert!(!app.world_mut().resource_mut::<IosRedrawLatch>().consume_should_continue());
    }
}
