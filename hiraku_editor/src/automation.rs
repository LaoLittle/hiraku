//! Offscreen Render-to-Texture (`--headless`) and live GUI automation RPC (`--automation-socket`).
//!
//! Enables driving the exact same Bevy 0.20 GUI (Start Screen Hub, in-app File Dialog,
//! Asset Browser, Story Workbench, Characters Standing-Art Previewer) via synthetic pointer,
//! keyboard, text, and screenshot RPC commands over a local Unix domain socket without
//! requiring OS screen-recording permissions or a visible desktop window.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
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
use serde::Deserialize;
use serde_json::{Value, json};

use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::EditorProject;
use crate::ui::character_preview::CharacterPreviewState;
use crate::ui::file_dialog::FileDialogState;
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
    reply: mpsc::Sender<Value>,
}

#[derive(Resource)]
struct AutomationBridge {
    rx: Mutex<mpsc::Receiver<PendingRpc>>,
    socket_path: Option<PathBuf>,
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

struct ActiveJob {
    reply: mpsc::Sender<Value>,
    wait_frames: u32,
    beats: VecDeque<InputBeat>,
    awaiting_screenshot: Option<Entity>,
    screenshot_result: Arc<Mutex<Option<Result<Value, String>>>>,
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
                    .add_systems(First, drive_automation_beats.before(PickingSystems::Input))
                    .add_systems(PostUpdate, poll_automation_requests);
            }
        }
    }
}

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

    let (tx, rx) = mpsc::channel::<PendingRpc>();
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
                            let (reply_tx, reply_rx) = mpsc::channel();
                            if tx.send(PendingRpc { command, reply: reply_tx }).is_err() {
                                break;
                            }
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
        rx: Mutex::new(rx),
        socket_path: Some(socket_path),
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
    let normalized = WindowRef::Primary.normalize(Some(win_ent))?;
    Some((win_ent, NormalizedRenderTarget::Window(normalized)))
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
                if let Some(mut win) = world.get_mut::<Window>(win_ent) {
                    win.set_cursor_position(Some(pos));
                }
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
                if let Some(mut win) = world.get_mut::<Window>(win_ent) {
                    win.set_cursor_position(Some(pos));
                }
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
                if let Some(mut win) = world.get_mut::<Window>(win_ent) {
                    win.set_cursor_position(Some(pos));
                }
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

fn poll_automation_requests(world: &mut World) {
    let editor_busy = is_editor_async_busy(world);
    // 1. Check whether an active async job (beats, wait_idle, or screenshot) has finished.
    let finished_reply: Option<(mpsc::Sender<Value>, Value)> = {
        let mut driver = world.resource_mut::<AutomationDriver>();
        if let Some(job) = driver.active.as_ref() {
            if job.awaiting_screenshot.is_some() {
                let done = job
                    .screenshot_result
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take());
                if let Some(res) = done {
                    let completed = driver.active.take().unwrap();
                    let payload = match res {
                        Ok(val) => val,
                        Err(err) => json!({ "ok": false, "error": err }),
                    };
                    Some((completed.reply, payload))
                } else {
                    None
                }
            } else if let Some(deadline) = job.wait_idle_deadline {
                if !editor_busy {
                    let completed = driver.active.take().unwrap();
                    Some((
                        completed.reply,
                        json!({ "ok": true, "timed_out": false, "async_busy": false }),
                    ))
                } else if Instant::now() >= deadline {
                    let completed = driver.active.take().unwrap();
                    Some((
                        completed.reply,
                        json!({
                            "ok": false,
                            "timed_out": true,
                            "async_busy": true,
                            "error": "timed out waiting for editor idle"
                        }),
                    ))
                } else {
                    None
                }
            } else if job.beats.is_empty() && job.wait_frames == 0 {
                let completed = driver.active.take().unwrap();
                Some((completed.reply, json!({ "ok": true })))
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some((tx, val)) = finished_reply {
        let _ = tx.send(val);
    }

    if world.resource::<AutomationDriver>().active.is_some() {
        world.write_message(RequestRedraw);
        return;
    }

    // 2. Pop next RPC command from the socket bridge if idle.
    let next_req = {
        let bridge = world.resource::<AutomationBridge>();
        bridge.rx.lock().ok().and_then(|rx| rx.try_recv().ok())
    };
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
                world.resource_mut::<AutomationDriver>().active = Some(ActiveJob {
                    reply,
                    wait_frames: 0,
                    beats: VecDeque::new(),
                    awaiting_screenshot: None,
                    screenshot_result: Arc::new(Mutex::new(None)),
                    wait_idle_deadline: Some(Instant::now() + timeout),
                });
                world.write_message(RequestRedraw);
            }
        }
        RpcCommand::Screenshot { path } => {
            start_screenshot_job(world, reply, PathBuf::from(path));
        }
        RpcCommand::Quit => {
            let _ = reply.send(json!({ "ok": true }));
            world.write_message(AppExit::Success);
        }
    }
}

fn start_job(
    world: &mut World,
    reply: mpsc::Sender<Value>,
    beats: VecDeque<InputBeat>,
    wait_frames: u32,
) {
    world.resource_mut::<AutomationDriver>().active = Some(ActiveJob {
        reply,
        wait_frames,
        beats,
        awaiting_screenshot: None,
        screenshot_result: Arc::new(Mutex::new(None)),
        wait_idle_deadline: None,
    });
    world.write_message(RequestRedraw);
}

fn start_screenshot_job(world: &mut World, reply: mpsc::Sender<Value>, out_path: PathBuf) {
    let result_slot: Arc<Mutex<Option<Result<Value, String>>>> = Arc::new(Mutex::new(None));
    let slot_cb = Arc::clone(&result_slot);
    let path_cb = out_path.clone();

    let screenshot_component = if let Some(rt) = world.get_resource::<HeadlessRenderTarget>() {
        Screenshot::image(rt.image.clone())
    } else {
        Screenshot::primary_window()
    };

    let ent = world
        .spawn(screenshot_component)
        .observe(move |event: On<ScreenshotCaptured>| {
            let save_res = save_captured_image(&event.image, &path_cb);
            if let Ok(mut guard) = slot_cb.lock() {
                *guard = Some(save_res);
            }
        })
        .id();

    world.resource_mut::<AutomationDriver>().active = Some(ActiveJob {
        reply,
        wait_frames: 0,
        beats: VecDeque::new(),
        awaiting_screenshot: Some(ent),
        screenshot_result: result_slot,
        wait_idle_deadline: None,
    });
    world.write_message(RequestRedraw);
}

fn save_captured_image(img: &Image, path: &PathBuf) -> Result<Value, String> {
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

    json!({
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
    })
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

        let state = query_editor_state(&mut world);
        assert_eq!(state["ok"], json!(true));
        assert_eq!(state["ui_editor_doc"], json!("ui/dialogue.hks"));
        assert_eq!(state["ui_editor_selected_widget"], json!(3));
        assert_eq!(state["voice_count"], json!(1));
        assert_eq!(state["movie_count"], json!(1));
        assert_eq!(state["async_busy"], json!(true));
    }
}
