//! Offscreen Render-to-Texture (`--headless`) and live GUI automation RPC (`--automation-socket`).
//!
//! Enables driving the exact same Bevy 0.20 GUI (Start Screen Hub, in-app File Dialog,
//! Asset Browser, Story Workbench, Characters Standing-Art Previewer) via synthetic pointer,
//! keyboard, text, and screenshot RPC commands over a local Unix domain socket without
//! requiring OS screen-recording permissions or a visible desktop window.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bevy::{
    asset::RenderAssetUsages,
    camera::NormalizedRenderTarget,
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput, NativeKey},
        mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel},
    },
    input_focus::InputFocus,
    picking::{
        PickingSystems,
        pointer::{Location, PointerAction, PointerButton, PointerId, PointerInput, PointerLocation},
    },
    platform::time::Instant,
    prelude::*,
    render::{
        render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    text::{EditableText, TextEdit},
    window::{PrimaryWindow, RequestRedraw, WindowRef},
};
#[cfg(not(target_arch = "wasm32"))]
use bevy::winit::{EventLoopProxyWrapper, WinitUserEvent};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::EditorProject;
use crate::ui::character_preview::CharacterPreviewState;
use crate::ui::file_dialog::FileDialogState;
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};
use crate::ui::start_screen::AppViewMode;
use crate::ui::ui_editor::UiEditorState;

/// Offscreen GPU texture that `editor_camera` renders into when `--headless` is enabled.
#[derive(Resource, Clone)]
pub struct HeadlessRenderTarget {
    pub image: Handle<Image>,
    pub size: UVec2,
}

impl HeadlessRenderTarget {
    pub fn allocate(images: &mut Assets<Image>, width: u32, height: u32) -> Self {
        let w = width.max(64);
        let h = height.max(64);
        let mut image = Image::new_fill(
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[18, 20, 24, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        );
        image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_DST
            | TextureUsages::COPY_SRC
            | TextureUsages::RENDER_ATTACHMENT;
        let handle = images.add(image);
        Self {
            image: handle,
            size: UVec2::new(w, h),
        }
    }
}

#[derive(Resource, Clone, Debug, Default)]
pub struct AutomationConfig {
    pub headless: bool,
    pub socket_path: Option<PathBuf>,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum RpcCommand {
    State,
    UiTree {
        #[serde(default)]
        filter: Option<String>,
        #[serde(default)]
        only_interactive: bool,
        #[serde(default)]
        limit: Option<usize>,
    },
    Click {
        x: f32,
        y: f32,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        double: bool,
    },
    Drag {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default)]
        steps: Option<u32>,
    },
    Scroll {
        x: f32,
        y: f32,
        #[serde(default)]
        dx: f32,
        #[serde(default)]
        dy: f32,
    },
    Type {
        text: String,
        #[serde(default)]
        clear: bool,
    },
    Key {
        key: String,
    },
    Step {
        #[serde(default)]
        frames: Option<u32>,
    },
    WaitIdle {
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    Screenshot {
        path: String,
    },
    Quit,
}

struct PendingRpc {
    command: RpcCommand,
    reply: crossbeam_channel::Sender<Value>,
}

#[cfg(not(target_arch = "wasm32"))]
type AutomationWaker = Arc<OnceLock<bevy::winit::EventLoopProxy<WinitUserEvent>>>;
#[cfg(target_arch = "wasm32")]
type AutomationWaker = Arc<OnceLock<()>>;

#[derive(Resource)]
struct AutomationBridge {
    rx: crossbeam_channel::Receiver<PendingRpc>,
    socket_path: Option<PathBuf>,
    waker: AutomationWaker,
}

impl Drop for AutomationBridge {
    fn drop(&mut self) {
        if let Some(path) = &self.socket_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Clone, Debug)]
enum InputEmit {
    Move(Vec2),
    Button {
        pos: Vec2,
        button: MouseButton,
        state: ButtonState,
    },
    Wheel {
        pos: Vec2,
        dx: f32,
        dy: f32,
    },
    Key {
        key_code: KeyCode,
        logical_key: Key,
        text: Option<String>,
        state: ButtonState,
    },
    TextEdit {
        clear: bool,
        text: Option<String>,
        select_all: bool,
        backspace: bool,
    },
}

#[derive(Clone, Debug)]
struct InputBeat {
    events: Vec<InputEmit>,
    wait_frames: u32,
}

enum ScreenshotCaptureOutcome {
    OccludedZeroBuffer,
    Saved(Result<Value, String>),
}

struct ActiveJob {
    reply: crossbeam_channel::Sender<Value>,
    wait_frames: u32,
    beats: VecDeque<InputBeat>,
    awaiting_screenshot: Option<Entity>,
    screenshot_result: Option<ScreenshotCaptureOutcome>,
    screenshot_out_path: Option<PathBuf>,
    occluded_fallback_target: Option<bevy::camera::ImageRenderTarget>,
    occluded_fallback_pending_spawn: bool,
    wait_idle_deadline: Option<Instant>,
}

#[derive(Resource, Default)]
struct AutomationDriver {
    active: Option<ActiveJob>,
    last_pointer_pos: Vec2,
}

pub struct AutomationPlugin;

impl Plugin for AutomationPlugin {
    fn build(&self, app: &mut App) {
        let cfg = app
            .world()
            .get_resource::<AutomationConfig>()
            .cloned()
            .unwrap_or_default();

        app.init_resource::<AutomationDriver>();

        if cfg.headless {
            app.add_systems(Update, sync_headless_render_target_size);
        }

        if let Some(socket_path) = cfg.socket_path {
            if let Some(bridge) = start_socket_server(socket_path) {
                app.insert_resource(bridge)
                    .add_systems(
                        First,
                        (
                            sync_automation_winit_waker,
                            drive_automation_beats.before(PickingSystems::Input),
                        ),
                    )
                    .add_systems(
                        PostUpdate,
                        poll_automation_requests.after(bevy::camera::CameraUpdateSystems),
                    );
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sync_automation_winit_waker(
    bridge: Res<AutomationBridge>,
    proxy: Option<Res<EventLoopProxyWrapper>>,
    mut synced: Local<bool>,
) {
    if *synced {
        return;
    }
    let Some(proxy) = proxy else {
        return;
    };
    let _ = bridge.waker.set((**proxy).clone());
    *synced = true;
}

#[cfg(target_arch = "wasm32")]
fn sync_automation_winit_waker() {}

#[cfg(not(target_arch = "wasm32"))]
fn wake_automation_event_loop(waker: &AutomationWaker) {
    if let Some(proxy) = waker.get() {
        let _ = proxy.send_event(WinitUserEvent::WakeUp);
    }
}

#[cfg(target_arch = "wasm32")]
fn wake_automation_event_loop(_waker: &AutomationWaker) {}

#[cfg(unix)]
fn start_socket_server(socket_path: PathBuf) -> Option<AutomationBridge> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    if let Some(parent) = socket_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&socket_path);
    let listener = match UnixListener::bind(&socket_path) {
        Ok(l) => l,
        Err(err) => {
            bevy::log::error!(
                "Failed to bind automation socket `{}`: {err}",
                socket_path.display()
            );
            return None;
        }
    };
    bevy::log::info!(
        "Hiraku Editor automation RPC listening on {}",
        socket_path.display()
    );

    let (tx, rx) = crossbeam_channel::unbounded::<PendingRpc>();
    let waker: AutomationWaker = Arc::new(OnceLock::new());
    let bg_waker = Arc::clone(&waker);
    let _ = std::thread::Builder::new()
        .name("hiraku-editor-automation-rpc".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    continue;
                };
                let Ok(mut writer) = stream.try_clone() else {
                    continue;
                };
                let reader = BufReader::new(stream);
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let parsed: Result<RpcCommand, _> = serde_json::from_str(trimmed);
                    let response = match parsed {
                        Ok(command) => {
                            let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
                            if tx.send(PendingRpc { command, reply: reply_tx }).is_err() {
                                break;
                            }
                            wake_automation_event_loop(&bg_waker);
                            reply_rx
                                .recv()
                                .unwrap_or_else(|_| json!({ "ok": false, "error": "editor closed" }))
                        }
                        Err(err) => json!({ "ok": false, "error": format!("invalid json: {err}") }),
                    };
                    let mut out = serde_json::to_string(&response).unwrap_or_else(|_| {
                        "{\"ok\":false,\"error\":\"serialize error\"}".to_string()
                    });
                    out.push('\n');
                    if writer.write_all(out.as_bytes()).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                }
            }
        });

    Some(AutomationBridge {
        rx,
        socket_path: Some(socket_path),
        waker,
    })
}

#[cfg(not(unix))]
fn start_socket_server(_socket_path: PathBuf) -> Option<AutomationBridge> {
    bevy::log::warn!("--automation-socket is only supported on Unix platforms");
    None
}

fn sync_headless_render_target_size(
    q_win: Query<&Window, With<PrimaryWindow>>,
    mut target: ResMut<HeadlessRenderTarget>,
    mut images: ResMut<Assets<Image>>,
) {
    let Ok(win) = q_win.single() else {
        return;
    };
    let w = (win.width().round() as u32).max(64);
    let h = (win.height().round() as u32).max(64);
    if target.size == UVec2::new(w, h) {
        return;
    }
    target.size = UVec2::new(w, h);
    if let Some(mut img) = images.get_mut(&target.image) {
        img.resize(Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        });
    }
}

fn render_target_for_picking(world: &mut World) -> Option<(Entity, NormalizedRenderTarget)> {
    let win_ent = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .iter(world)
        .next()?;
    if let Some(rt) = world.get_resource::<HeadlessRenderTarget>() {
        return Some((win_ent, NormalizedRenderTarget::Image(rt.image.clone().into())));
    }
    if world
        .get_resource::<FileDialogState>()
        .is_some_and(|fd| fd.open)
        && let Some(fp_win) = world
            .get_resource::<MultiWindowManager>()
            .and_then(|multi| multi.window_entity(DetachablePanel::FilePicker))
        && world.get::<Window>(fp_win).is_some()
    {
        let normalized = WindowRef::Entity(fp_win).normalize(Some(win_ent))?;
        return Some((fp_win, NormalizedRenderTarget::Window(normalized)));
    }
    let normalized = WindowRef::Primary.normalize(Some(win_ent))?;
    Some((win_ent, NormalizedRenderTarget::Window(normalized)))
}

fn set_window_cursor_position(world: &mut World, target_window: Entity, pos: Vec2) {
    let mut q = world.query::<(Entity, &mut Window)>();
    for (ent, mut win) in q.iter_mut(world) {
        if ent == target_window {
            win.set_cursor_position(Some(pos));
        } else if win.cursor_position().is_some() {
            win.set_cursor_position(None);
        }
    }
}

fn drive_automation_beats(world: &mut World) {
    let maybe_beat = {
        let mut driver = world.resource_mut::<AutomationDriver>();
        let Some(job) = driver.active.as_mut() else {
            return;
        };
        if job.awaiting_screenshot.is_some() || job.wait_idle_deadline.is_some() {
            return;
        }
        if job.wait_frames > 0 {
            job.wait_frames -= 1;
            return;
        }
        if let Some(beat) = job.beats.pop_front() {
            job.wait_frames = beat.wait_frames;
            Some(beat)
        } else {
            None
        }
    };

    let Some(beat) = maybe_beat else {
        return;
    };

    let Some((win_ent, target)) = render_target_for_picking(world) else {
        return;
    };

    for emit in beat.events {
        match emit {
            InputEmit::Move(pos) => {
                let prev = world.resource::<AutomationDriver>().last_pointer_pos;
                world.resource_mut::<AutomationDriver>().last_pointer_pos = pos;
                set_window_cursor_position(world, win_ent, pos);
                world.write_message(PointerInput::new(
                    PointerId::Mouse,
                    Location {
                        target: target.clone(),
                        position: pos,
                    },
                    PointerAction::Move { delta: pos - prev },
                ));
                update_mouse_pointer_location(world, target.clone(), pos);
            }
            InputEmit::Button { pos, button, state } => {
                world.resource_mut::<AutomationDriver>().last_pointer_pos = pos;
                set_window_cursor_position(world, win_ent, pos);
                world.write_message(MouseButtonInput {
                    button,
                    state,
                    window: win_ent,
                });
                let pb = match button {
                    MouseButton::Right => PointerButton::Secondary,
                    MouseButton::Middle => PointerButton::Middle,
                    _ => PointerButton::Primary,
                };
                let action = match state {
                    ButtonState::Pressed => PointerAction::Press(pb),
                    ButtonState::Released => PointerAction::Release(pb),
                };
                world.write_message(PointerInput::new(
                    PointerId::Mouse,
                    Location {
                        target: target.clone(),
                        position: pos,
                    },
                    action,
                ));
                update_mouse_pointer_location(world, target.clone(), pos);
            }
            InputEmit::Wheel { pos, dx, dy } => {
                world.resource_mut::<AutomationDriver>().last_pointer_pos = pos;
                set_window_cursor_position(world, win_ent, pos);
                world.write_message(MouseWheel {
                    unit: MouseScrollUnit::Line,
                    x: dx,
                    y: dy,
                    window: win_ent,
                    phase: bevy::input::touch::TouchPhase::Moved,
                });
            }
            InputEmit::Key {
                key_code,
                logical_key,
                text,
                state,
            } => {
                world.write_message(KeyboardInput {
                    key_code,
                    logical_key,
                    state,
                    text: text.map(Into::into),
                    repeat: false,
                    window: win_ent,
                });
            }
            InputEmit::TextEdit {
                clear,
                text,
                select_all,
                backspace,
            } => {
                if let Some(focused) = world.resource::<InputFocus>().get() {
                    if let Some(mut editable) = world.get_mut::<EditableText>(focused) {
                        if clear || select_all {
                            editable.queue_edit(TextEdit::SelectAll);
                        }
                        if backspace {
                            editable.queue_edit(TextEdit::Backspace);
                        }
                        if let Some(s) = text {
                            editable.queue_edit(TextEdit::Insert(s.into()));
                        }
                    } else if world
                        .get::<crate::ui::script_editor::CodeEditorSurface>(focused)
                        .is_some()
                    {
                        if let Some(s) = text {
                            for ch in s.chars() {
                                let ch_s = ch.to_string();
                                world.write_message(KeyboardInput {
                                    key_code: KeyCode::Unidentified(
                                        bevy::input::keyboard::NativeKeyCode::Unidentified,
                                    ),
                                    logical_key: Key::Character(ch_s.clone().into()),
                                    state: ButtonState::Pressed,
                                    text: Some(ch_s.into()),
                                    repeat: false,
                                    window: win_ent,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    world.write_message(RequestRedraw);
}

fn update_mouse_pointer_location(
    world: &mut World,
    target: NormalizedRenderTarget,
    position: Vec2,
) {
    let mut q = world.query::<(&PointerId, &mut PointerLocation)>();
    for (&id, mut loc) in q.iter_mut(world) {
        if id == PointerId::Mouse {
            loc.location = Some(Location {
                target: target.clone(),
                position,
            });
        }
    }
}

fn is_editor_async_busy(world: &World) -> bool {
    world
        .get_resource::<EditorProject>()
        .is_some_and(|p| p.async_busy)
}

fn request_automation_redraw(world: &mut World) {
    world.write_message(RequestRedraw);
    if let Some(bridge) = world.get_resource::<AutomationBridge>() {
        wake_automation_event_loop(&bridge.waker);
    }
}

fn cleanup_occluded_fallback_target(
    world: &mut World,
    temp_target: Option<bevy::camera::ImageRenderTarget>,
) {
    let Some(target) = temp_target else {
        return;
    };
    if !world.contains_resource::<HeadlessRenderTarget>()
        && let Some(editor_cam) = world.get_resource::<crate::layout::EditorCamera>().map(|c| c.0)
        && let Ok(mut cam_ent) = world.get_entity_mut(editor_cam)
    {
        cam_ent.insert(bevy::camera::RenderTarget::Window(WindowRef::Primary));
    }
    if let Some(mut images) = world.get_resource_mut::<Assets<Image>>() {
        images.remove(&target.handle);
    }
    request_automation_redraw(world);
}

fn set_active_job(world: &mut World, next: Option<ActiveJob>) {
    let prev_fallback = world
        .resource_mut::<AutomationDriver>()
        .active
        .take()
        .and_then(|mut prev| prev.occluded_fallback_target.take());
    cleanup_occluded_fallback_target(world, prev_fallback);
    world.resource_mut::<AutomationDriver>().active = next;
}

fn is_captured_image_all_zero(img: &Image) -> bool {
    img.data
        .as_ref()
        .is_some_and(|d| d.iter().all(|&b| b == 0))
}

fn begin_occluded_window_fallback(world: &mut World) -> Result<(), String> {
    let (phys_w, phys_h, raw_scale) = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .map(|w| (w.physical_width(), w.physical_height(), w.scale_factor()))
        .unwrap_or((1280, 800, 1.0));
    let scale_factor = if raw_scale.is_finite() && raw_scale > 0.0 {
        raw_scale
    } else {
        1.0
    };
    let Some(editor_cam) = world.get_resource::<crate::layout::EditorCamera>().map(|c| c.0) else {
        return Err("EditorCamera missing for occluded-window screenshot fallback".to_string());
    };
    if world.get_entity(editor_cam).is_err() {
        return Err("EditorCamera entity missing for occluded-window screenshot fallback".to_string());
    }

    let temp_handle = {
        let mut images = world.resource_mut::<Assets<Image>>();
        HeadlessRenderTarget::allocate(&mut images, phys_w, phys_h).image
    };
    let img_target = bevy::camera::ImageRenderTarget {
        handle: temp_handle,
        scale_factor,
    };
    world
        .entity_mut(editor_cam)
        .insert(bevy::camera::RenderTarget::Image(img_target.clone()));

    if let Some(job) = world.resource_mut::<AutomationDriver>().active.as_mut() {
        job.awaiting_screenshot = None;
        // Wait 1 frame so RenderApp extracts & prepares GpuImage before spawning Screenshot.
        job.wait_frames = 1;
        job.occluded_fallback_target = Some(img_target);
        job.occluded_fallback_pending_spawn = true;
    }
    request_automation_redraw(world);
    Ok(())
}

fn spawn_occluded_fallback_screenshot(world: &mut World) {
    let params = {
        let driver = world.resource::<AutomationDriver>();
        driver.active.as_ref().and_then(|job| {
            Some((
                job.occluded_fallback_target.clone()?,
                job.screenshot_out_path.clone()?,
            ))
        })
    };
    let Some((img_target, out_path)) = params else {
        return;
    };

    let ent = world
        .spawn(Screenshot(bevy::camera::RenderTarget::Image(img_target)))
        .observe(
            move |event: On<ScreenshotCaptured>, mut driver: ResMut<AutomationDriver>| {
                let save_res = save_captured_image(&event.image, &out_path, "occluded_fallback");
                if let Some(job) = driver.active.as_mut()
                    && job.awaiting_screenshot == Some(event.entity)
                {
                    job.screenshot_result = Some(ScreenshotCaptureOutcome::Saved(save_res));
                }
            },
        )
        .id();

    if let Some(job) = world.resource_mut::<AutomationDriver>().active.as_mut() {
        job.occluded_fallback_pending_spawn = false;
        job.awaiting_screenshot = Some(ent);
    }
    request_automation_redraw(world);
}

fn poll_automation_requests(world: &mut World) {
    let editor_busy = is_editor_async_busy(world);
    // 1. Check whether an active async job (beats, wait_idle, or screenshot) has finished
    // or needs its Frame-A / Frame-B occluded-window screenshot transition.
    enum JobStepAction {
        None,
        BeginOccludedFallback,
        SpawnOccludedFallbackCapture,
        Finish {
            reply: crossbeam_channel::Sender<Value>,
            payload: Value,
            cleanup_target: Option<bevy::camera::ImageRenderTarget>,
        },
    }

    let step_action = {
        let mut driver = world.resource_mut::<AutomationDriver>();
        if let Some(job) = driver.active.as_mut() {
            if job.awaiting_screenshot.is_some() {
                let done = job.screenshot_result.take();
                match done {
                    Some(ScreenshotCaptureOutcome::OccludedZeroBuffer) => {
                        JobStepAction::BeginOccludedFallback
                    }
                    Some(ScreenshotCaptureOutcome::Saved(res)) => {
                        let mut completed = driver.active.take().unwrap();
                        let payload = match res {
                            Ok(val) => val,
                            Err(err) => json!({ "ok": false, "error": err }),
                        };
                        JobStepAction::Finish {
                            reply: completed.reply,
                            payload,
                            cleanup_target: completed.occluded_fallback_target.take(),
                        }
                    }
                    None => JobStepAction::None,
                }
            } else if job.occluded_fallback_pending_spawn {
                if job.wait_frames == 0 {
                    JobStepAction::SpawnOccludedFallbackCapture
                } else {
                    JobStepAction::None
                }
            } else if let Some(deadline) = job.wait_idle_deadline {
                if !editor_busy {
                    let mut completed = driver.active.take().unwrap();
                    JobStepAction::Finish {
                        reply: completed.reply,
                        payload: json!({ "ok": true, "timed_out": false, "async_busy": false }),
                        cleanup_target: completed.occluded_fallback_target.take(),
                    }
                } else if Instant::now() >= deadline {
                    let mut completed = driver.active.take().unwrap();
                    JobStepAction::Finish {
                        reply: completed.reply,
                        payload: json!({
                            "ok": false,
                            "timed_out": true,
                            "async_busy": true,
                            "error": "timed out waiting for editor idle"
                        }),
                        cleanup_target: completed.occluded_fallback_target.take(),
                    }
                } else {
                    JobStepAction::None
                }
            } else if job.beats.is_empty() && job.wait_frames == 0 {
                let mut completed = driver.active.take().unwrap();
                JobStepAction::Finish {
                    reply: completed.reply,
                    payload: json!({ "ok": true }),
                    cleanup_target: completed.occluded_fallback_target.take(),
                }
            } else {
                JobStepAction::None
            }
        } else {
            JobStepAction::None
        }
    };

    match step_action {
        JobStepAction::None => {}
        JobStepAction::BeginOccludedFallback => {
            if let Err(err) = begin_occluded_window_fallback(world)
                && let Some(mut failed) = world.resource_mut::<AutomationDriver>().active.take()
            {
                cleanup_occluded_fallback_target(world, failed.occluded_fallback_target.take());
                let _ = failed.reply.send(json!({ "ok": false, "error": err }));
            }
        }
        JobStepAction::SpawnOccludedFallbackCapture => {
            spawn_occluded_fallback_screenshot(world);
        }
        JobStepAction::Finish {
            reply,
            payload,
            cleanup_target,
        } => {
            cleanup_occluded_fallback_target(world, cleanup_target);
            let _ = reply.send(payload);
        }
    }

    if world.resource::<AutomationDriver>().active.is_some() {
        request_automation_redraw(world);
        return;
    }

    // 2. Pop next RPC command from the socket bridge if idle.
    let next_req = world
        .get_resource::<AutomationBridge>()
        .and_then(|bridge| bridge.rx.try_recv().ok());
    let Some(PendingRpc { command, reply }) = next_req else {
        return;
    };

    match command {
        RpcCommand::State => {
            let payload = query_editor_state(world);
            let _ = reply.send(payload);
        }
        RpcCommand::UiTree {
            filter,
            only_interactive,
            limit,
        } => {
            let payload = query_ui_tree(world, filter.as_deref(), only_interactive, limit);
            let _ = reply.send(payload);
        }
        RpcCommand::Click {
            x,
            y,
            button,
            double,
        } => {
            let btn = match button.as_deref() {
                Some("right") => MouseButton::Right,
                Some("middle") => MouseButton::Middle,
                _ => MouseButton::Left,
            };
            let pos = Vec2::new(x, y);
            let mut beats = VecDeque::new();
            beats.push_back(InputBeat {
                events: vec![InputEmit::Move(pos)],
                wait_frames: 2,
            });
            let clicks = if double { 2 } else { 1 };
            for _ in 0..clicks {
                beats.push_back(InputBeat {
                    events: vec![InputEmit::Button {
                        pos,
                        button: btn,
                        state: ButtonState::Pressed,
                    }],
                    wait_frames: 2,
                });
                beats.push_back(InputBeat {
                    events: vec![InputEmit::Button {
                        pos,
                        button: btn,
                        state: ButtonState::Released,
                    }],
                    wait_frames: 2,
                });
            }
            start_job(world, reply, beats, 0);
        }
        RpcCommand::Drag {
            x1,
            y1,
            x2,
            y2,
            steps,
        } => {
            let n = steps.unwrap_or(8).clamp(2, 64);
            let start = Vec2::new(x1, y1);
            let end = Vec2::new(x2, y2);
            let mut beats = VecDeque::new();
            beats.push_back(InputBeat {
                events: vec![InputEmit::Move(start)],
                wait_frames: 2,
            });
            beats.push_back(InputBeat {
                events: vec![InputEmit::Button {
                    pos: start,
                    button: MouseButton::Left,
                    state: ButtonState::Pressed,
                }],
                wait_frames: 1,
            });
            for i in 1..=n {
                let t = i as f32 / n as f32;
                beats.push_back(InputBeat {
                    events: vec![InputEmit::Move(start.lerp(end, t))],
                    wait_frames: 1,
                });
            }
            beats.push_back(InputBeat {
                events: vec![InputEmit::Button {
                    pos: end,
                    button: MouseButton::Left,
                    state: ButtonState::Released,
                }],
                wait_frames: 2,
            });
            start_job(world, reply, beats, 0);
        }
        RpcCommand::Scroll { x, y, dx, dy } => {
            let pos = Vec2::new(x, y);
            let mut beats = VecDeque::new();
            beats.push_back(InputBeat {
                events: vec![InputEmit::Move(pos)],
                wait_frames: 2,
            });
            beats.push_back(InputBeat {
                events: vec![InputEmit::Wheel { pos, dx, dy }],
                wait_frames: 3,
            });
            start_job(world, reply, beats, 0);
        }
        RpcCommand::Type { text, clear } => {
            let mut beats = VecDeque::new();
            beats.push_back(InputBeat {
                events: vec![InputEmit::TextEdit {
                    clear,
                    text: Some(text),
                    select_all: false,
                    backspace: false,
                }],
                wait_frames: 3,
            });
            start_job(world, reply, beats, 0);
        }
        RpcCommand::Key { key } => {
            let beats = build_key_beats(&key);
            start_job(world, reply, beats, 0);
        }
        RpcCommand::Step { frames } => {
            start_job(world, reply, VecDeque::new(), frames.unwrap_or(4).min(240));
        }
        RpcCommand::WaitIdle { timeout_ms } => {
            if !is_editor_async_busy(world) {
                let _ = reply.send(json!({
                    "ok": true,
                    "timed_out": false,
                    "async_busy": false,
                }));
            } else {
                let timeout = Duration::from_millis(timeout_ms.unwrap_or(10_000).min(300_000));
                set_active_job(
                    world,
                    Some(ActiveJob {
                        reply,
                        wait_frames: 0,
                        beats: VecDeque::new(),
                        awaiting_screenshot: None,
                        screenshot_result: None,
                        screenshot_out_path: None,
                        occluded_fallback_target: None,
                        occluded_fallback_pending_spawn: false,
                        wait_idle_deadline: Some(Instant::now() + timeout),
                    }),
                );
                request_automation_redraw(world);
            }
        }
        RpcCommand::Screenshot { path } => {
            start_screenshot_job(world, reply, PathBuf::from(path));
        }
        RpcCommand::Quit => {
            set_active_job(world, None);
            let _ = reply.send(json!({ "ok": true }));
            world.write_message(AppExit::Success);
        }
    }
}

fn start_job(
    world: &mut World,
    reply: crossbeam_channel::Sender<Value>,
    beats: VecDeque<InputBeat>,
    wait_frames: u32,
) {
    set_active_job(
        world,
        Some(ActiveJob {
            reply,
            wait_frames,
            beats,
            awaiting_screenshot: None,
            screenshot_result: None,
            screenshot_out_path: None,
            occluded_fallback_target: None,
            occluded_fallback_pending_spawn: false,
            wait_idle_deadline: None,
        }),
    );
    request_automation_redraw(world);
}

fn start_screenshot_job(
    world: &mut World,
    reply: crossbeam_channel::Sender<Value>,
    out_path: PathBuf,
) {
    let path_cb = out_path.clone();
    let is_headless = world.contains_resource::<HeadlessRenderTarget>();

    let screenshot_component = if let Some(rt) = world.get_resource::<HeadlessRenderTarget>() {
        Screenshot::image(rt.image.clone())
    } else {
        Screenshot::primary_window()
    };

    let ent = world
        .spawn(screenshot_component)
        .observe(
            move |event: On<ScreenshotCaptured>, mut driver: ResMut<AutomationDriver>| {
                let outcome = if !is_headless && is_captured_image_all_zero(&event.image) {
                    ScreenshotCaptureOutcome::OccludedZeroBuffer
                } else {
                    let route = if is_headless {
                        "headless"
                    } else {
                        "primary_window"
                    };
                    ScreenshotCaptureOutcome::Saved(save_captured_image(
                        &event.image,
                        &path_cb,
                        route,
                    ))
                };
                if let Some(job) = driver.active.as_mut()
                    && job.awaiting_screenshot == Some(event.entity)
                {
                    job.screenshot_result = Some(outcome);
                }
            },
        )
        .id();

    set_active_job(
        world,
        Some(ActiveJob {
            reply,
            wait_frames: 0,
            beats: VecDeque::new(),
            awaiting_screenshot: Some(ent),
            screenshot_result: None,
            screenshot_out_path: Some(out_path),
            occluded_fallback_target: None,
            occluded_fallback_pending_spawn: false,
            wait_idle_deadline: None,
        }),
    );
    request_automation_redraw(world);
}

fn save_captured_image(
    img: &Image,
    path: &PathBuf,
    capture_route: &'static str,
) -> Result<Value, String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let dyn_img = img
        .clone()
        .try_into_dynamic()
        .map_err(|e| format!("image conversion failed: {e:?}"))?;
    let width = dyn_img.width();
    let height = dyn_img.height();
    dyn_img
        .save(path)
        .map_err(|e| format!("failed to save screenshot to `{}`: {e}", path.display()))?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "width": width,
        "height": height,
        "capture_route": capture_route,
    }))
}

fn build_key_beats(key: &str) -> VecDeque<InputBeat> {
    let mut beats = VecDeque::new();
    match key {
        "SelectAll" => {
            beats.push_back(InputBeat {
                events: vec![InputEmit::TextEdit {
                    clear: false,
                    text: None,
                    select_all: true,
                    backspace: false,
                }],
                wait_frames: 2,
            });
            return beats;
        }
        "CmdS" | "CtrlS" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::KeyS, Key::Character("s".into()));
        }
        "Cmd1" | "Ctrl1" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::Digit1, Key::Character("1".into()));
        }
        "Cmd2" | "Ctrl2" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::Digit2, Key::Character("2".into()));
        }
        "Cmd3" | "Ctrl3" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::Digit3, Key::Character("3".into()));
        }
        "CmdZ" | "CtrlZ" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::KeyZ, Key::Character("z".into()));
        }
        "CmdShiftZ" | "CtrlShiftZ" | "CtrlY" | "CmdY" => {
            return chord2_beats(
                KeyCode::SuperLeft,
                Key::Super,
                KeyCode::ShiftLeft,
                Key::Shift,
                KeyCode::KeyZ,
                Key::Character("z".into()),
            );
        }
        "CmdP" | "CtrlP" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::KeyP, Key::Character("p".into()));
        }
        "CmdF" | "CtrlF" => {
            return chord_beats(KeyCode::SuperLeft, Key::Super, KeyCode::KeyF, Key::Character("f".into()));
        }
        "CmdShiftF" | "CtrlShiftF" => {
            return chord2_beats(
                KeyCode::SuperLeft,
                Key::Super,
                KeyCode::ShiftLeft,
                Key::Shift,
                KeyCode::KeyF,
                Key::Character("f".into()),
            );
        }
        _ => {}
    }

    let (code, logical, text) = match key {
        "Enter" => (KeyCode::Enter, Key::Enter, Some("\r".to_string())),
        "Escape" | "Esc" => (KeyCode::Escape, Key::Escape, None),
        "Backspace" => {
            beats.push_back(InputBeat {
                events: vec![
                    InputEmit::TextEdit {
                        clear: false,
                        text: None,
                        select_all: false,
                        backspace: true,
                    },
                    InputEmit::Key {
                        key_code: KeyCode::Backspace,
                        logical_key: Key::Backspace,
                        text: None,
                        state: ButtonState::Pressed,
                    },
                ],
                wait_frames: 1,
            });
            beats.push_back(InputBeat {
                events: vec![InputEmit::Key {
                    key_code: KeyCode::Backspace,
                    logical_key: Key::Backspace,
                    text: None,
                    state: ButtonState::Released,
                }],
                wait_frames: 2,
            });
            return beats;
        }
        "Tab" => (KeyCode::Tab, Key::Tab, Some("\t".to_string())),
        "Space" => (KeyCode::Space, Key::Space, Some(" ".to_string())),
        "ArrowUp" => (KeyCode::ArrowUp, Key::ArrowUp, None),
        "ArrowDown" => (KeyCode::ArrowDown, Key::ArrowDown, None),
        "ArrowLeft" => (KeyCode::ArrowLeft, Key::ArrowLeft, None),
        "ArrowRight" => (KeyCode::ArrowRight, Key::ArrowRight, None),
        "Home" => (KeyCode::Home, Key::Home, None),
        "End" => (KeyCode::End, Key::End, None),
        "Delete" => (KeyCode::Delete, Key::Delete, None),
        "F5" => (KeyCode::F5, Key::F5, None),
        other => (
            KeyCode::Unidentified(bevy::input::keyboard::NativeKeyCode::Unidentified),
            Key::Unidentified(NativeKey::Unidentified),
            Some(other.to_string()),
        ),
    };

    beats.push_back(InputBeat {
        events: vec![InputEmit::Key {
            key_code: code,
            logical_key: logical.clone(),
            text,
            state: ButtonState::Pressed,
        }],
        wait_frames: 1,
    });
    beats.push_back(InputBeat {
        events: vec![InputEmit::Key {
            key_code: code,
            logical_key: logical,
            text: None,
            state: ButtonState::Released,
        }],
        wait_frames: 2,
    });
    beats
}

fn chord_beats(
    mod_code: KeyCode,
    mod_logical: Key,
    key_code: KeyCode,
    logical_key: Key,
) -> VecDeque<InputBeat> {
    let mut beats = VecDeque::new();
    beats.push_back(InputBeat {
        events: vec![InputEmit::Key {
            key_code: mod_code,
            logical_key: mod_logical.clone(),
            text: None,
            state: ButtonState::Pressed,
        }],
        wait_frames: 1,
    });
    beats.push_back(InputBeat {
        events: vec![InputEmit::Key {
            key_code,
            logical_key: logical_key.clone(),
            text: None,
            state: ButtonState::Pressed,
        }],
        wait_frames: 1,
    });
    beats.push_back(InputBeat {
        events: vec![
            InputEmit::Key {
                key_code,
                logical_key,
                text: None,
                state: ButtonState::Released,
            },
            InputEmit::Key {
                key_code: mod_code,
                logical_key: mod_logical,
                text: None,
                state: ButtonState::Released,
            },
        ],
        wait_frames: 2,
    });
    beats
}

fn chord2_beats(
    mod1_code: KeyCode,
    mod1_logical: Key,
    mod2_code: KeyCode,
    mod2_logical: Key,
    key_code: KeyCode,
    logical_key: Key,
) -> VecDeque<InputBeat> {
    let mut beats = VecDeque::new();
    beats.push_back(InputBeat {
        events: vec![
            InputEmit::Key {
                key_code: mod1_code,
                logical_key: mod1_logical.clone(),
                text: None,
                state: ButtonState::Pressed,
            },
            InputEmit::Key {
                key_code: mod2_code,
                logical_key: mod2_logical.clone(),
                text: None,
                state: ButtonState::Pressed,
            },
        ],
        wait_frames: 1,
    });
    beats.push_back(InputBeat {
        events: vec![InputEmit::Key {
            key_code,
            logical_key: logical_key.clone(),
            text: None,
            state: ButtonState::Pressed,
        }],
        wait_frames: 1,
    });
    beats.push_back(InputBeat {
        events: vec![
            InputEmit::Key {
                key_code,
                logical_key,
                text: None,
                state: ButtonState::Released,
            },
            InputEmit::Key {
                key_code: mod2_code,
                logical_key: mod2_logical,
                text: None,
                state: ButtonState::Released,
            },
            InputEmit::Key {
                key_code: mod1_code,
                logical_key: mod1_logical,
                text: None,
                state: ButtonState::Released,
            },
        ],
        wait_frames: 2,
    });
    beats
}

fn query_editor_state(world: &mut World) -> Value {
    let view_mode = world
        .get_resource::<AppViewMode>()
        .map(|m| format!("{m:?}"))
        .unwrap_or_else(|| "Unknown".into());
    let workspace_tab = world
        .get_resource::<WorkbenchWorkspaceTab>()
        .map(|t| format!("{t:?}"))
        .unwrap_or_else(|| "Unknown".into());
    let (
        project_name,
        workspace_root,
        active_script,
        selected_command,
        diag_count,
        script_count,
        char_count,
        tex_count,
        voice_count,
        movie_count,
        async_busy,
    ) = world
        .get_resource::<EditorProject>()
        .map(|p| {
            (
                p.name.clone(),
                p.workspace_root.to_string_lossy().into_owned(),
                p.active_tab.clone(),
                p.selected_command,
                p.diagnostics.len(),
                p.documents.len(),
                p.assets.engine_catalog.characters.len(),
                p.assets.engine_catalog.textures.len(),
                p.assets.engine_catalog.voices.len(),
                p.assets.engine_catalog.movies.len(),
                p.async_busy,
            )
        })
        .unwrap_or_default();
    let (ui_editor_doc, ui_editor_selected_widget) = world
        .get_resource::<UiEditorState>()
        .map(|ui| (ui.active_doc.clone(), ui.selected_widget))
        .unwrap_or_default();
    let (file_dialog_open, file_dialog_dir) = world
        .get_resource::<FileDialogState>()
        .map(|fd| (fd.open, fd.current_dir.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let (preview_char, preview_poses, preview_layers) = world
        .get_resource::<CharacterPreviewState>()
        .map(|cp| {
            (
                cp.selected_character.clone(),
                cp.selected_poses.clone(),
                cp.composite_layer_count,
            )
        })
        .unwrap_or_default();
    let window_size = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .map(|w| [w.width(), w.height()])
        .unwrap_or([0.0, 0.0]);
    let window_count = world.query::<&Window>().iter(world).count();
    let detached_panels: Vec<String> = world
        .get_resource::<crate::ui::multi_window::MultiWindowManager>()
        .map(|m| {
            let mut v: Vec<String> = m.detached.keys().map(|k| format!("{k:?}")).collect();
            v.sort();
            v
        })
        .unwrap_or_default();

    let runtime_status = world
        .get_resource::<hiraku_engine::runtime_control::RuntimeControlStatus>()
        .cloned()
        .unwrap_or_default();
    let project_epoch = runtime_status.project_epoch;
    let control_request_id = runtime_status.control_request_id;
    let dispatched_control_request_id = runtime_status.dispatched_control_request_id;
    let status_presented_epoch = runtime_status.presented_project_epoch;
    let status_presented_seq = runtime_status.presented_frame_seq;
    let status_presented_req_id = runtime_status.presented_request_id;
    let switch_failed = runtime_status.switch_failed;
    let runtime_ready = runtime_status.ready;
    let runtime_settling = runtime_status.settling;
    let settle_wait_reason = runtime_status.settle_wait_reason;
    let runtime_seeking = runtime_status.seeking;
    let seek_outcome = runtime_status.seek_outcome;
    let runtime_restart = format!("{:?}", runtime_status.restart);
    let runtime_script = runtime_status.current_script;
    let runtime_line = runtime_status.current_line;
    let runtime_error = runtime_status.last_error;
    #[cfg(not(target_arch = "wasm32"))]
    let (presented_project_epoch, presented_frame_seq, presented_request_id, surface_generation) =
        world
            .get_resource::<crate::ipc_host::EnginePresentedFrameStatus>()
            .map(|p| {
                (
                    if p.presented_project_epoch != 0 {
                        p.presented_project_epoch
                    } else {
                        status_presented_epoch
                    },
                    if p.presented_frame_seq != 0 {
                        p.presented_frame_seq
                    } else {
                        status_presented_seq
                    },
                    if p.presented_request_id != 0 {
                        p.presented_request_id
                    } else {
                        status_presented_req_id
                    },
                    p.surface_generation,
                )
            })
            .unwrap_or((
                status_presented_epoch,
                status_presented_seq,
                status_presented_req_id,
                0,
            ));
    #[cfg(target_arch = "wasm32")]
    let (presented_project_epoch, presented_frame_seq, presented_request_id, surface_generation) = (
        status_presented_epoch,
        status_presented_seq,
        status_presented_req_id,
        0u64,
    );

    #[cfg(not(target_arch = "wasm32"))]
    let (applied_project_root, import_status) = world
        .get_resource::<crate::ipc_host::EngineIpcHostState>()
        .map(|h| {
            (
                Some(h.current_project_root().to_string_lossy().into_owned()),
                h.surface_import_status(),
            )
        })
        .unwrap_or((None, "in_process"));
    #[cfg(target_arch = "wasm32")]
    let (applied_project_root, import_status): (Option<String>, &'static str) =
        (None, "in_process");

    let playback_paused = world
        .get_resource::<crate::ui::viewport::ViewportPlaybackState>()
        .map(|p| p.paused)
        .unwrap_or(false);
    let (
        stage_inspect_rev,
        stage_element_count,
        stage_active_modal_ui,
        stage_has_interactive_screen,
        stage_has_editable_elements,
    ) = world
        .get_resource::<hiraku_engine::StageInspectSnapshot>()
        .map(|s| {
            (
                s.revision,
                s.elements.len(),
                s.active_modal_ui,
                s.has_interactive_screen,
                s.has_editable_stage_elements,
            )
        })
        .unwrap_or((0, 0, false, false, false));
    let (canvas_size, canvas_render_size, canvas_render_scale) = world
        .get_resource::<hiraku_engine::HirakuCanvas>()
        .map(|c| {
            (
                [c.logical_size().x, c.logical_size().y],
                [c.render_size().x, c.render_size().y],
                c.render_scale(),
            )
        })
        .unwrap_or(([0, 0], [0, 0], 1.0));

    let mut out = json!({
        "ok": true,
        "view_mode": view_mode,
        "workspace_tab": workspace_tab,
        "window_size": window_size,
        "window_count": window_count,
        "detached_panels": detached_panels,
        "project_name": project_name,
        "workspace_root": workspace_root,
        "active_script": active_script,
        "selected_command": selected_command,
        "diagnostics_count": diag_count,
        "script_count": script_count,
        "character_count": char_count,
        "texture_count": tex_count,
        "voice_count": voice_count,
        "movie_count": movie_count,
        "async_busy": async_busy,
        "ui_editor_doc": ui_editor_doc,
        "ui_editor_selected_widget": ui_editor_selected_widget,
        "file_dialog_open": file_dialog_open,
        "file_dialog_dir": file_dialog_dir,
        "preview_character": preview_char,
        "preview_poses": preview_poses,
        "preview_layers": preview_layers,
    });
    if let Some(map) = out.as_object_mut() {
        map.insert("applied_project_root".into(), json!(applied_project_root));
        map.insert("import_status".into(), json!(import_status));
        map.insert("project_epoch".into(), json!(project_epoch));
        map.insert("control_request_id".into(), json!(control_request_id));
        map.insert(
            "dispatched_control_request_id".into(),
            json!(dispatched_control_request_id),
        );
        map.insert(
            "presented_project_epoch".into(),
            json!(presented_project_epoch),
        );
        map.insert("presented_frame_seq".into(), json!(presented_frame_seq));
        map.insert("presented_request_id".into(), json!(presented_request_id));
        map.insert("switch_failed".into(), json!(switch_failed));
        map.insert("surface_generation".into(), json!(surface_generation));
        map.insert("runtime_ready".into(), json!(runtime_ready));
        map.insert("runtime_settling".into(), json!(runtime_settling));
        map.insert("settle_wait_reason".into(), json!(settle_wait_reason));
        map.insert("runtime_seeking".into(), json!(runtime_seeking));
        map.insert("seek_outcome".into(), json!(seek_outcome));
        map.insert("runtime_restart".into(), json!(runtime_restart));
        map.insert("runtime_script".into(), json!(runtime_script));
        map.insert("runtime_line".into(), json!(runtime_line));
        map.insert("runtime_error".into(), json!(runtime_error));
        map.insert("playback_paused".into(), json!(playback_paused));
        map.insert("stage_inspect_revision".into(), json!(stage_inspect_rev));
        map.insert("stage_element_count".into(), json!(stage_element_count));
        map.insert("stage_active_modal_ui".into(), json!(stage_active_modal_ui));
        map.insert(
            "stage_has_interactive_screen".into(),
            json!(stage_has_interactive_screen),
        );
        map.insert(
            "stage_has_editable_elements".into(),
            json!(stage_has_editable_elements),
        );
        map.insert("canvas_size".into(), json!(canvas_size));
        map.insert("canvas_render_size".into(), json!(canvas_render_size));
        map.insert("canvas_render_scale".into(), json!(canvas_render_scale));
    }
    out
}

fn collect_descendant_text(world: &World, entity: Entity, depth: usize, out: &mut Vec<String>) {
    if depth == 0 {
        return;
    }
    if let Some(vis) = world.get::<InheritedVisibility>(entity)
        && !vis.get()
    {
        return;
    }
    if let Some(t) = world.get::<Text>(entity) {
        let s = t.0.trim();
        // Skip single Private-Use-Area Lucide glyphs when building readable labels.
        let is_pua = s.chars().count() == 1
            && s.chars().next().is_some_and(|c| ('\u{E000}'..='\u{F8FF}').contains(&c));
        if !s.is_empty() && !is_pua {
            out.push(s.to_string());
        }
    }
    if let Some(children) = world.get::<Children>(entity) {
        for child in children.iter() {
            collect_descendant_text(world, child, depth - 1, out);
        }
    }
}

fn query_ui_tree(
    world: &mut World,
    filter: Option<&str>,
    only_interactive: bool,
    limit: Option<usize>,
) -> Value {
    let needle = filter.map(|f| f.to_ascii_lowercase());
    let max_items = limit.unwrap_or(2000);
    let mut rows = Vec::new();

    let entities: Vec<Entity> = world
        .query_filtered::<Entity, (With<ComputedNode>, With<UiGlobalTransform>)>()
        .iter(world)
        .collect();

    for entity in entities {
        if let Some(vis) = world.get::<InheritedVisibility>(entity)
            && !vis.get()
        {
            continue;
        }
        let Some(computed) = world.get::<ComputedNode>(entity) else {
            continue;
        };
        let Some(tf) = world.get::<UiGlobalTransform>(entity) else {
            continue;
        };
        let inv = computed.inverse_scale_factor();
        let size = computed.size() * inv;
        if size.x < 4.0 || size.y < 4.0 {
            continue;
        }
        let (_, _, center_phys) = tf.to_scale_angle_translation();
        let center = Vec2::new(center_phys.x * inv, center_phys.y * inv);
        let top_left = center - size * 0.5;

        let is_input = world.get::<EditableText>(entity).is_some();
        let tooltip = world.get::<Tooltip>(entity).map(|t| t.0.to_string());
        let has_cursor = world.get::<bevy::picking::cursor::EntityCursor>(entity).is_some();
        let own_text = world
            .get::<Text>(entity)
            .map(|t| t.0.trim().to_string())
            .filter(|s| {
                !s.is_empty()
                    && !(s.chars().count() == 1
                        && s.chars()
                            .next()
                            .is_some_and(|c| ('\u{E000}'..='\u{F8FF}').contains(&c)))
            });
        let input_val = world
            .get::<EditableText>(entity)
            .map(|e| e.value().to_string());

        let interactive = is_input || tooltip.is_some() || has_cursor;
        if only_interactive && !interactive {
            continue;
        }

        let label = if let Some(t) = own_text {
            t
        } else if interactive {
            let mut parts = Vec::new();
            collect_descendant_text(world, entity, 3, &mut parts);
            parts.join(" ")
        } else {
            continue;
        };

        let kind = if is_input {
            "input"
        } else if interactive {
            "interactive"
        } else {
            "text"
        };

        if let Some(ref q) = needle {
            let hay_label = label.to_ascii_lowercase();
            let hay_tip = tooltip.as_deref().unwrap_or("").to_ascii_lowercase();
            let hay_val = input_val.as_deref().unwrap_or("").to_ascii_lowercase();
            if !hay_label.contains(q) && !hay_tip.contains(q) && !hay_val.contains(q) {
                continue;
            }
        }

        rows.push(json!({
            "entity": entity.to_bits(),
            "kind": kind,
            "label": label,
            "tooltip": tooltip,
            "value": input_val,
            "rect": [top_left.x.round(), top_left.y.round(), size.x.round(), size.y.round()],
            "center": [center.x.round(), center.y.round()],
        }));

        if rows.len() >= max_items {
            break;
        }
    }

    json!({
        "ok": true,
        "count": rows.len(),
        "nodes": rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_idle_command_deserializes_with_and_without_timeout() {
        let cmd1: RpcCommand = serde_json::from_str(r#"{"cmd":"wait_idle"}"#).unwrap();
        assert!(matches!(cmd1, RpcCommand::WaitIdle { timeout_ms: None }));

        let cmd2: RpcCommand =
            serde_json::from_str(r#"{"cmd":"wait_idle","timeout_ms":2500}"#).unwrap();
        assert!(matches!(
            cmd2,
            RpcCommand::WaitIdle {
                timeout_ms: Some(2500)
            }
        ));
    }

    #[test]
    fn key_beats_cover_all_editor_chords_and_navigation_keys() {
        for key in [
            "Cmd3",
            "Ctrl3",
            "CmdShiftZ",
            "CtrlY",
            "CmdP",
            "CtrlP",
            "CmdF",
            "CtrlF",
            "Home",
            "End",
            "Backspace",
            "Delete",
            "Tab",
        ] {
            let beats = build_key_beats(key);
            assert!(
                !beats.is_empty(),
                "expected non-empty input beats for key `{key}`"
            );
            let has_unidentified = beats.iter().any(|b| {
                b.events.iter().any(|e| {
                    matches!(
                        e,
                        InputEmit::Key {
                            key_code: KeyCode::Unidentified(_),
                            ..
                        }
                    )
                })
            });
            assert!(
                !has_unidentified,
                "key `{key}` should map to recognized KeyCode(s)"
            );
        }
    }

    #[test]
    fn query_editor_state_includes_enriched_telemetry_fields() {
        let mut world = World::new();
        let mut project = EditorProject::load_embedded_demo();
        project.async_busy = true;
        project.assets.engine_catalog.voices.push(
            hiraku_engine::authoring::ProjectAssetEntry {
                id: "vo/line_01".into(),
                source_path: "audio/voice/line_01.ogg".into(),
            },
        );
        project.assets.engine_catalog.movies.push(
            hiraku_engine::authoring::ProjectAssetEntry {
                id: "intro_movie".into(),
                source_path: "movies/intro.movie.hson".into(),
            },
        );
        world.insert_resource(project);

        let mut ui_state = UiEditorState::default();
        ui_state.active_doc = Some("ui/dialogue.hks".into());
        ui_state.selected_widget = Some(3);
        world.insert_resource(ui_state);

        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
                .init_asset::<Image>()
                .add_message::<bevy::window::RequestRedraw>();
            let mut cfg = crate::ipc_host::EngineIpcHostConfig::new(
                std::path::PathBuf::from("/tmp/hiraku_applied_proj"),
                None,
                true,
            );
            cfg.auto_spawn = false;
            app.add_plugins(crate::ipc_host::EngineIpcHostPlugin::with_config(cfg));

            let host_res = app
                .world_mut()
                .remove_resource::<crate::ipc_host::EngineIpcHostState>()
                .unwrap();
            world.insert_resource(host_res);
            world.insert_resource(crate::ipc_host::EnginePresentedFrameStatus {
                presented_project_epoch: 3,
                presented_frame_seq: 17,
                presented_request_id: 9,
                surface_generation: 2,
            });
        }

        world.insert_resource(hiraku_engine::runtime_control::RuntimeControlStatus {
            project_epoch: 3,
            expected_project_epoch: 3,
            control_request_id: 9,
            dispatched_control_request_id: 9,
            presented_project_epoch: 3,
            presented_frame_seq: 17,
            presented_request_id: 9,
            switch_pending: false,
            switch_failed: false,
            ready: true,
            restart: hiraku_engine::runtime_control::RestartState::Restarted,
            current_script: Some("boot.hks".into()),
            current_line: Some(4),
            seeking: false,
            seek_outcome: Some(hiraku_engine::runtime_control::SeekOutcome::Arrived),
            settling: false,
            settle_wait_reason: Some("verifying_quiescence".into()),
            diagnostics: Vec::new(),
            last_error: None,
        });
        world.insert_resource(hiraku_engine::StageInspectSnapshot {
            revision: 12,
            canvas_size: [1920, 1080],
            stage_uv_rect: [0.0, 0.0, 1.0, 1.0],
            camera_2d_inv_basis: [[1.0, 0.0], [0.0, 1.0]],
            elements: Vec::new(),
            camera_3d: None,
            active_modal_ui: true,
            has_interactive_screen: true,
            has_editable_stage_elements: false,
        });

        let state = query_editor_state(&mut world);
        assert_eq!(state["ok"], json!(true));
        assert_eq!(state["ui_editor_doc"], json!("ui/dialogue.hks"));
        assert_eq!(state["ui_editor_selected_widget"], json!(3));
        assert_eq!(state["voice_count"], json!(1));
        assert_eq!(state["movie_count"], json!(1));
        assert_eq!(state["async_busy"], json!(true));
        assert_eq!(state["project_epoch"], json!(3));
        assert_eq!(state["control_request_id"], json!(9));
        assert_eq!(state["dispatched_control_request_id"], json!(9));
        assert_eq!(state["presented_project_epoch"], json!(3));
        assert_eq!(state["presented_frame_seq"], json!(17));
        assert_eq!(state["presented_request_id"], json!(9));
        assert_eq!(state["switch_failed"], json!(false));
        assert_eq!(state["import_status"], json!("uninitialized"));
        assert_eq!(state["surface_generation"], json!(2));
        assert_eq!(state["settle_wait_reason"], json!("verifying_quiescence"));
        assert_eq!(state["seek_outcome"], json!("Arrived"));
        assert_eq!(state["applied_project_root"], json!("/tmp/hiraku_applied_proj"));
        assert_eq!(state["stage_active_modal_ui"], json!(true));
        assert_eq!(state["stage_has_interactive_screen"], json!(true));
        assert_eq!(state["stage_has_editable_elements"], json!(false));
    }

    #[test]
    fn occluded_window_zero_buffer_screenshot_falls_back_to_offscreen_image_and_restores_camera_target()
    {
        let out_dir = std::env::temp_dir().join(format!(
            "hiraku-occluded-shot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let out_path = out_dir.join("captured.png");

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<AutomationDriver>()
            .add_message::<RequestRedraw>()
            .add_systems(First, drive_automation_beats)
            .add_systems(PostUpdate, poll_automation_requests);

        let mut win = Window::default();
        win.resolution.set_scale_factor(2.0);
        win.resolution.set_physical_resolution(320, 180);
        app.world_mut().spawn((win, PrimaryWindow));

        let cam_ent = app
            .world_mut()
            .spawn(bevy::camera::RenderTarget::Window(WindowRef::Primary))
            .id();
        app.world_mut()
            .insert_resource(crate::layout::EditorCamera(cam_ent));

        // 1. Start primary-window screenshot job.
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        start_screenshot_job(app.world_mut(), reply_tx, out_path.clone());
        let first_shot_ent = app
            .world()
            .resource::<AutomationDriver>()
            .active
            .as_ref()
            .and_then(|j| j.awaiting_screenshot)
            .expect("initial Screenshot::primary_window entity");

        // 2. Simulate occluded Winit swapchain readback returning an all-zero RGBA buffer.
        let zero_img = Image::new_fill(
            Extent3d {
                width: 320,
                height: 180,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0, 0, 0, 0],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD,
        );
        app.world_mut().trigger(ScreenshotCaptured {
            entity: first_shot_ent,
            image: zero_img.clone(),
        });
        assert!(
            !out_path.exists(),
            "all-zero occluded window buffer must NOT be saved prematurely"
        );

        // 3. Frame A: `poll_automation_requests` allocates temporary offscreen image and redirects
        // `EditorCamera` to `RenderTarget::Image` with `wait_frames = 1`.
        app.update();
        let temp_handle = {
            let driver = app.world().resource::<AutomationDriver>();
            let job = driver.active.as_ref().expect("active fallback job");
            assert!(
                job.awaiting_screenshot.is_none(),
                "Frame A must wait 1 frame for GpuImage preparation before spawning Screenshot::image"
            );
            assert!(job.occluded_fallback_pending_spawn);
            assert_eq!(job.wait_frames, 1);
            job.occluded_fallback_target
                .as_ref()
                .map(|t| t.handle.clone())
                .expect("allocated fallback image handle")
        };
        assert!(matches!(
            app.world().get::<bevy::camera::RenderTarget>(cam_ent),
            Some(bevy::camera::RenderTarget::Image(img_rt))
                if img_rt.handle == temp_handle && (img_rt.scale_factor - 2.0).abs() < 1e-6
        ));
        let temp_img = app
            .world()
            .resource::<Assets<Image>>()
            .get(&temp_handle)
            .expect("temporary image in Assets<Image>");
        assert_eq!((temp_img.width(), temp_img.height()), (320, 180));
        assert!(
            temp_img
                .texture_descriptor
                .usage
                .contains(TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC)
        );

        // 4. Frame B: `drive_automation_beats` ticks `wait_frames` 1 -> 0 and
        // `poll_automation_requests` spawns `Screenshot(RenderTarget::Image(ImageRenderTarget { handle, scale_factor }))`.
        app.update();
        let second_shot_ent = app
            .world()
            .resource::<AutomationDriver>()
            .active
            .as_ref()
            .and_then(|j| j.awaiting_screenshot)
            .expect("Frame B must spawn Screenshot");
        let spawned_shot = app
            .world()
            .get::<Screenshot>(second_shot_ent)
            .expect("Screenshot component on Frame-B entity");
        assert!(
            matches!(
                &spawned_shot.0,
                bevy::camera::RenderTarget::Image(img_rt)
                    if *img_rt
                        == bevy::camera::ImageRenderTarget {
                            handle: temp_handle.clone(),
                            scale_factor: 2.0,
                        }
            ),
            "Screenshot target must carry the exact high-DPI scale_factor matching EditorCamera"
        );

        // 5. Simulate offscreen image readback succeeding with real rendered pixels.
        let rendered_img = Image::new_fill(
            Extent3d {
                width: 320,
                height: 180,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[36, 92, 214, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD,
        );
        app.world_mut().trigger(ScreenshotCaptured {
            entity: second_shot_ent,
            image: rendered_img,
        });
        app.update();

        let reply = reply_rx.try_recv().expect("completed screenshot reply");
        assert_eq!(reply["ok"], json!(true));
        assert_eq!(reply["width"], json!(320));
        assert_eq!(reply["height"], json!(180));
        assert_eq!(reply["capture_route"], json!("occluded_fallback"));
        assert!(out_path.exists(), "fallback screenshot PNG must be saved");

        // Cleanup check: EditorCamera restored to primary window and temporary image removed!
        assert!(matches!(
            app.world().get::<bevy::camera::RenderTarget>(cam_ent),
            Some(bevy::camera::RenderTarget::Window(WindowRef::Primary))
        ));
        assert!(
            app.world()
                .resource::<Assets<Image>>()
                .get(&temp_handle)
                .is_none(),
            "temporary fallback image must be removed from Assets<Image> on completion"
        );

        // 6. Replacement cleanup check: if an ActiveJob in occluded fallback is replaced mid-flight,
        // `set_active_job` must still restore `EditorCamera` and remove the temporary `Image`.
        let (reply_tx2, _reply_rx2) = crossbeam_channel::bounded(1);
        start_screenshot_job(app.world_mut(), reply_tx2, out_dir.join("aborted.png"));
        let abort_ent = app
            .world()
            .resource::<AutomationDriver>()
            .active
            .as_ref()
            .and_then(|j| j.awaiting_screenshot)
            .unwrap();
        app.world_mut().trigger(ScreenshotCaptured {
            entity: abort_ent,
            image: zero_img,
        });
        app.update();
        let temp_handle_2 = app
            .world()
            .resource::<AutomationDriver>()
            .active
            .as_ref()
            .and_then(|j| j.occluded_fallback_target.as_ref().map(|t| t.handle.clone()))
            .expect("second fallback handle");
        let (step_tx, _step_rx) = crossbeam_channel::bounded(1);
        start_job(app.world_mut(), step_tx, VecDeque::new(), 1);
        assert!(matches!(
            app.world().get::<bevy::camera::RenderTarget>(cam_ent),
            Some(bevy::camera::RenderTarget::Window(WindowRef::Primary))
        ));
        assert!(
            app.world()
                .resource::<Assets<Image>>()
                .get(&temp_handle_2)
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn detached_file_picker_routes_picking_pointer_wheel_and_keys_while_open_and_reverts_on_close() {
        use crate::ui::multi_window::DetachedWindowInfo;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<AutomationDriver>()
            .init_resource::<InputFocus>()
            .init_resource::<FileDialogState>()
            .init_resource::<MultiWindowManager>()
            .add_message::<PointerInput>()
            .add_message::<MouseButtonInput>()
            .add_message::<MouseWheel>()
            .add_message::<KeyboardInput>()
            .add_message::<RequestRedraw>()
            .add_systems(First, drive_automation_beats);

        let primary_win = app.world_mut().spawn((Window::default(), PrimaryWindow)).id();
        let fp_win = app.world_mut().spawn(Window::default()).id();
        let dummy = app.world_mut().spawn_empty().id();

        app.world_mut()
            .resource_mut::<MultiWindowManager>()
            .detached
            .insert(
                DetachablePanel::FilePicker,
                DetachedWindowInfo {
                    window: fp_win,
                    camera: dummy,
                    shell_root: dummy,
                    panel_root: dummy,
                    transferred_header: None,
                },
            );

        // 1. Closed FileDialog -> targets PrimaryWindow.
        let (closed_ent, closed_target) =
            render_target_for_picking(app.world_mut()).expect("primary target when dialog closed");
        assert_eq!(closed_ent, primary_win);
        assert_eq!(
            closed_target,
            NormalizedRenderTarget::Window(WindowRef::Primary.normalize(Some(primary_win)).unwrap())
        );

        // 2. Open FileDialog in non-headless mode -> targets detached FilePicker secondary window!
        app.world_mut().resource_mut::<FileDialogState>().open = true;
        let expected_fp_target = NormalizedRenderTarget::Window(
            WindowRef::Entity(fp_win)
                .normalize(Some(primary_win))
                .unwrap(),
        );
        let (open_ent, open_target) =
            render_target_for_picking(app.world_mut()).expect("detached file picker target");
        assert_eq!(open_ent, fp_win);
        assert_eq!(open_target, expected_fp_target);

        let pos = Vec2::new(240.0, 180.0);
        let (reply_tx, _reply_rx) = crossbeam_channel::bounded(1);
        let mut beats = VecDeque::new();
        beats.push_back(InputBeat {
            events: vec![
                InputEmit::Button {
                    pos,
                    button: MouseButton::Left,
                    state: ButtonState::Pressed,
                },
                InputEmit::Wheel {
                    pos,
                    dx: 0.0,
                    dy: -2.0,
                },
                InputEmit::Key {
                    key_code: KeyCode::Enter,
                    logical_key: Key::Enter,
                    text: Some("\r".into()),
                    state: ButtonState::Pressed,
                },
            ],
            wait_frames: 0,
        });
        start_job(app.world_mut(), reply_tx, beats, 0);
        app.update();

        assert_eq!(
            app.world().get::<Window>(fp_win).unwrap().cursor_position(),
            Some(pos)
        );
        assert_eq!(
            app.world()
                .get::<Window>(primary_win)
                .unwrap()
                .cursor_position(),
            None
        );

        let mut ptr_cursor = bevy::ecs::message::MessageCursor::<PointerInput>::default();
        let ptr_msgs: Vec<_> = ptr_cursor
            .read(app.world().resource::<Messages<PointerInput>>())
            .collect();
        assert_eq!(ptr_msgs.len(), 1);
        assert_eq!(ptr_msgs[0].location.target, expected_fp_target);

        let mut btn_cursor = bevy::ecs::message::MessageCursor::<MouseButtonInput>::default();
        let btn_msgs: Vec<_> = btn_cursor
            .read(app.world().resource::<Messages<MouseButtonInput>>())
            .collect();
        assert_eq!(btn_msgs.len(), 1);
        assert_eq!(btn_msgs[0].window, fp_win);

        let mut wheel_cursor = bevy::ecs::message::MessageCursor::<MouseWheel>::default();
        let wheel_msgs: Vec<_> = wheel_cursor
            .read(app.world().resource::<Messages<MouseWheel>>())
            .collect();
        assert_eq!(wheel_msgs.len(), 1);
        assert_eq!(wheel_msgs[0].window, fp_win);

        let mut key_cursor = bevy::ecs::message::MessageCursor::<KeyboardInput>::default();
        let key_msgs: Vec<_> = key_cursor
            .read(app.world().resource::<Messages<KeyboardInput>>())
            .collect();
        assert_eq!(key_msgs.len(), 1);
        assert_eq!(key_msgs[0].window, fp_win);

        // 3. Closing FileDialog reverts picking back to PrimaryWindow and clears fp_win cursor on next move.
        app.world_mut().resource_mut::<FileDialogState>().open = false;
        let (reverted_ent, reverted_target) =
            render_target_for_picking(app.world_mut()).expect("reverted primary target");
        assert_eq!(reverted_ent, primary_win);
        assert_eq!(
            reverted_target,
            NormalizedRenderTarget::Window(WindowRef::Primary.normalize(Some(primary_win)).unwrap())
        );

        let (reply_tx2, _reply_rx2) = crossbeam_channel::bounded(1);
        let mut move_beats = VecDeque::new();
        move_beats.push_back(InputBeat {
            events: vec![InputEmit::Move(Vec2::new(60.0, 40.0))],
            wait_frames: 0,
        });
        start_job(app.world_mut(), reply_tx2, move_beats, 0);
        app.update();
        assert_eq!(
            app.world().get::<Window>(fp_win).unwrap().cursor_position(),
            None
        );
        assert_eq!(
            app.world()
                .get::<Window>(primary_win)
                .unwrap()
                .cursor_position(),
            Some(Vec2::new(60.0, 40.0))
        );
    }
}
