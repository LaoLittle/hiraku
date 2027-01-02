//! Center-top panel: Embedded live `HirakuCanvas` Game Viewport with strict input isolation.
//!
//! - Renders `HirakuCanvas.image` inside a Bevy UI `ImageNode` preserving the game's aspect ratio.
//! - Maps pointer Move / Press / Release / Scroll inside the canvas rect into normalized `[0..1]` UV
//!   and emits `HirakuPointerInput` / `HirakuScrollInput`.
//! - Forwards keyboard game controls (`Space`, `Enter`, `Escape`, `Digit1..9`, `Ctrl` skip) ONLY
//!   when the Game Viewport is focused and no `EditableText` owns `InputFocus`.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar, Mutex};
use std::{collections::HashMap, time::Duration};

#[cfg(target_arch = "wasm32")]
use bevy::{
    asset::RenderAssetUsages,
    render::{
        render_resource::TextureFormat,
        view::screenshot::ScreenshotCaptured,
    },
};
use bevy::platform::time::Instant as BevyInstant;
#[cfg(not(target_arch = "wasm32"))]
use bevy::winit::{EventLoopProxyWrapper, WinitUserEvent};
use bevy::{
    feathers::constants::{fonts, size},
    input::mouse::MouseScrollUnit,
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, pointer::PointerId},
    prelude::*,
    text::{EditableText, FontSourceTemplate},
    ui::UiGlobalTransform,
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};
#[cfg(not(target_arch = "wasm32"))]
use hiraku_petals::PetalsButton;
use hiraku_petals::{PetalsButtonVariant, PetalsToolButton, petals_label_dim};
#[cfg(not(target_arch = "wasm32"))]
use hiraku_engine::RuntimeRedrawDeadline;
use hiraku_engine::{
    HirakuCanvas, HostPauseState, SceneClock,
    input::{
        HirakuAction, HirakuActionInput, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase,
        HirakuScrollInput, HirakuScrollUnit,
    },
    runtime_control::{RestartState, RuntimeControl, RuntimeControlStatus},
};

use crate::icons::{self, Icon};
#[cfg(not(target_arch = "wasm32"))]
use crate::ipc_host::{EngineProcessState, EngineRestartRequest};
use crate::layout::{EditorLayoutState, Tooltip};
use crate::model::EditorProject;
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, on_toggle_detach_panel_clicked,
};
use crate::ui::script_editor::CodeEditorSurface;
use crate::ui::start_screen::AppViewMode;
use crate::ui::viewport_gizmo::{
    ViewportGizmoPlugin, ViewportGizmoState, gizmo_captures_viewport_pointer,
    is_paused_interactive_ui_screen, viewport_gizmo_bars_scene, viewport_gizmo_overlay_scene,
};

/// Maximum Host update frames `ViewportSeekFreezeState` will wait before force-unfreezing a stuck Runner.
pub const SEEK_FREEZE_MAX_WAIT_FRAMES: u16 = 1500;
/// Maximum monotonic wall-clock duration `ViewportSeekFreezeState` will wait before force-unfreezing.
pub const SEEK_FREEZE_MAX_WAIT_DURATION: Duration = Duration::from_secs(12);
/// Maximum frames to wait in Phase 3 for a verified post-settle presented GPU frame before unfreezing.
pub const SEEK_FREEZE_MAX_PRESENT_WAIT_FRAMES: u16 = 120;

#[derive(Resource, Default)]
pub struct ViewportPlaybackState {
    pub paused: bool,
    pub focused: bool,
    pub hovered: bool,
}

/// Tracks active pressed canvas pointers forwarded to the game runtime so entering `Paused` mode
/// or activating Gizmo pointer capture immediately emits `HirakuPointerPhase::Cancel` for every
/// held pointer ID (preventing stuck pressed buttons/sliders in the Runner).
#[derive(Resource, Default, Debug)]
pub struct ViewportPointerTracker {
    pub pressed: HashMap<HirakuPointerId, Vec2>,
    pub was_paused: bool,
    pub was_gizmo_capturing: bool,
}

impl ViewportPointerTracker {
    pub fn cancel_all_active(&mut self, out: &mut MessageWriter<HirakuPointerInput>) {
        for (pointer, uv) in std::mem::take(&mut self.pressed) {
            out.write(HirakuPointerInput {
                pointer,
                uv,
                phase: HirakuPointerPhase::Cancel,
            });
        }
    }
}

/// Tracks in-process `HostPauseState` and temporary `Time<SceneClock>` unpause windows during
/// initial Pre-Play boot, active paused `RuntimeControl` seeks, and 4 post-seek transition-settle
/// frames (mirroring `RunnerControlState` in `ipc_runner.rs` without pausing `Time<Virtual>`).
#[derive(Resource, Default, Debug)]
struct ViewportScenePauseTracker {
    pending_control_frames: u8,
    post_seek_settle_frames: u8,
    effective_paused: bool,
}

#[derive(Clone)]
pub struct PendingSeekLaunch {
    pub command: RuntimeControl,
    pub wait_frames: u8,
}

/// Freezes the Game Preview `ImageNode` on a captured snapshot of the previous frame while
/// the runtime silently fast-forwards to an arbitrary target command line, then swaps
/// cleanly back to the live `HirakuCanvas` once the destination frame is rendered.
#[derive(Resource)]
pub struct ViewportSeekFreezeState {
    pub pending_launch: Option<PendingSeekLaunch>,
    pub capture_entity: Option<Entity>,
    pub frozen_frame: Option<Handle<Image>>,
    /// Logical canvas dimensions captured alongside `frozen_frame` so the viewport
    /// preserves the frozen image's own aspect ratio even if live `HirakuCanvas.size`
    /// changes before the freeze releases.
    pub frozen_logical_size: Option<UVec2>,
    pub awaiting_seek_finish: bool,
    pub awaiting_target_present: bool,
    pub observed_seek_active: bool,
    pub wait_frames: u16,
    pub present_wait_frames: u16,
    pub unfreeze_countdown: u8,
    pub started_at: Option<BevyInstant>,
    pub timeout_duration: Duration,
    pub launch_project_epoch: u64,
    pub launch_control_request_id: u64,
    pub launch_dispatched_request_id: u64,
    pub expected_project_epoch: u64,
    pub expected_request_id: u64,
    pub captured_dispatched_request_id: bool,
    pub launch_presented_frame_seq: u64,
    pub post_settle_presented_frame_seq: u64,
    pub seeking_label: Option<String>,
}

impl Default for ViewportSeekFreezeState {
    fn default() -> Self {
        Self {
            pending_launch: None,
            capture_entity: None,
            frozen_frame: None,
            frozen_logical_size: None,
            awaiting_seek_finish: false,
            awaiting_target_present: false,
            observed_seek_active: false,
            wait_frames: 0,
            present_wait_frames: 0,
            unfreeze_countdown: 0,
            started_at: None,
            timeout_duration: SEEK_FREEZE_MAX_WAIT_DURATION,
            launch_project_epoch: 0,
            launch_control_request_id: 0,
            launch_dispatched_request_id: 0,
            expected_project_epoch: 0,
            expected_request_id: 0,
            captured_dispatched_request_id: false,
            launch_presented_frame_seq: 0,
            post_settle_presented_frame_seq: 0,
            seeking_label: None,
        }
    }
}

impl ViewportSeekFreezeState {
    pub fn is_frozen(&self) -> bool {
        self.pending_launch.is_some()
            || self.awaiting_seek_finish
            || self.awaiting_target_present
            || self.unfreeze_countdown > 0
    }

    pub fn has_exceeded_safety_cap(&self) -> bool {
        if self.wait_frames >= SEEK_FREEZE_MAX_WAIT_FRAMES {
            return true;
        }
        self.started_at
            .is_some_and(|t0| t0.elapsed() >= self.timeout_duration)
    }

    pub fn clear(&mut self, commands: &mut Commands, images: &mut Assets<Image>) {
        if let Some(ent) = self.capture_entity.take() {
            commands.entity(ent).try_despawn();
        }
        if let Some(handle) = self.frozen_frame.take() {
            // On wasm32, `frozen_frame` is a privately allocated Screenshot image; on native IPC
            // it borrows the double-buffered front slot handle owned by `EngineIpcHostPlugin`.
            std::cfg_select! {
                target_arch = "wasm32" => {
                    images.remove(&handle);
                }
                _ => {
                    let _ = (images, handle);
                }
            }
        }
        self.frozen_logical_size = None;
        self.pending_launch = None;
        self.awaiting_seek_finish = false;
        self.awaiting_target_present = false;
        self.observed_seek_active = false;
        self.wait_frames = 0;
        self.present_wait_frames = 0;
        self.unfreeze_countdown = 0;
        self.started_at = None;
        self.launch_project_epoch = 0;
        self.launch_control_request_id = 0;
        self.launch_dispatched_request_id = 0;
        self.expected_project_epoch = 0;
        self.expected_request_id = 0;
        self.captured_dispatched_request_id = false;
        self.launch_presented_frame_seq = 0;
        self.post_settle_presented_frame_seq = 0;
        self.seeking_label = None;
    }

    /// Snapshots the active `project_epoch`, `control_request_id`, `dispatched_control_request_id`,
    /// and `presented_frame_seq` at seek launch so unfreezing verifies an actual post-seek GPU
    /// frame produced by this specific control request of the active project.
    pub fn record_launch_status_baseline(&mut self, status: Option<&RuntimeControlStatus>) {
        if let Some(st) = status {
            self.launch_project_epoch = st.project_epoch;
            self.launch_control_request_id = st.control_request_id;
            self.launch_dispatched_request_id =
                st.dispatched_control_request_id.max(st.control_request_id);
            self.expected_project_epoch = st.project_epoch;
            self.expected_request_id = if self.launch_dispatched_request_id > 0 {
                self.launch_dispatched_request_id + 1
            } else {
                0
            };
            self.captured_dispatched_request_id = false;
            self.launch_presented_frame_seq = st.presented_frame_seq;
        } else {
            self.launch_project_epoch = 0;
            self.launch_control_request_id = 0;
            self.launch_dispatched_request_id = 0;
            self.expected_project_epoch = 0;
            self.expected_request_id = 0;
            self.captured_dispatched_request_id = false;
            self.launch_presented_frame_seq = 0;
        }
        self.post_settle_presented_frame_seq = self.launch_presented_frame_seq;
    }

    /// Holds the current live `HirakuCanvas` frame on screen and dispatches `command`:
    /// - On native IPC: pins the double-buffered front slot handle with zero GPU readback.
    /// - On `wasm32`: captures a GPU `Screenshot` snapshot before launching the seek.
    pub fn begin_seek(
        &mut self,
        commands: &mut Commands,
        canvas: Option<&HirakuCanvas>,
        command: RuntimeControl,
        label: String,
        control: &mut MessageWriter<RuntimeControl>,
        redraw: &mut MessageWriter<RequestRedraw>,
    ) {
        self.seeking_label = Some(label);
        self.awaiting_target_present = false;
        self.unfreeze_countdown = 0;
        self.observed_seek_active = false;
        self.wait_frames = 0;
        self.present_wait_frames = 0;
        self.started_at = Some(BevyInstant::now());

        // If we already hold a valid frozen frame (e.g. rapid consecutive jumps), dispatch right away!
        if self.frozen_frame.is_some() {
            self.pending_launch = None;
            self.awaiting_seek_finish = true;
            control.write(command);
            redraw.write(RequestRedraw);
            return;
        }

        if let Some(prev) = self.capture_entity.take() {
            commands.entity(prev).try_despawn();
        }

        let Some(canvas) = canvas else {
            self.pending_launch = None;
            self.awaiting_seek_finish = true;
            control.write(command);
            redraw.write(RequestRedraw);
            return;
        };

        std::cfg_select! {
            target_arch = "wasm32" => {
                let captured_logical_size = canvas.logical_size();
                let capture_ent = commands
                    .spawn(canvas.screenshot())
                    .observe(
                        move |ev: On<ScreenshotCaptured>,
                              mut freeze: ResMut<ViewportSeekFreezeState>,
                              mut images: ResMut<Assets<Image>>,
                              mut redraw: MessageWriter<RequestRedraw>| {
                            if freeze.capture_entity != Some(ev.entity) {
                                return;
                            }
                            freeze.capture_entity = None;
                            if let Some(old) = freeze.frozen_frame.take() {
                                images.remove(&old);
                            }
                            let mut frozen = ev.image.clone();
                            frozen.asset_usage = RenderAssetUsages::RENDER_WORLD;
                            if frozen.texture_descriptor.format == TextureFormat::Rgba8Unorm {
                                frozen.texture_descriptor.format = TextureFormat::Rgba8UnormSrgb;
                            }
                            freeze.frozen_frame = Some(images.add(frozen));
                            freeze.frozen_logical_size = Some(captured_logical_size);
                            redraw.write(RequestRedraw);
                        },
                    )
                    .id();
                self.capture_entity = Some(capture_ent);
                self.pending_launch = Some(PendingSeekLaunch {
                    command,
                    wait_frames: 0,
                });
                self.awaiting_seek_finish = false;
                redraw.write(RequestRedraw);
            }
            _ => {
                // Native IPC: hold the double-buffered front slot handle directly with zero readback.
                self.frozen_frame = Some(canvas.image.clone());
                self.frozen_logical_size = Some(canvas.logical_size());
                self.pending_launch = None;
                self.awaiting_seek_finish = true;
                control.write(command);
                redraw.write(RequestRedraw);
            }
        }
    }
}

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportPanelRoot;

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportHeader;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportExpandButton;

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportImage;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportScriptBadge;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportExpandIcon;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component, Default, Clone, Copy)]
pub struct ViewportCrashBanner;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component, Default, Clone, Copy)]
pub struct ViewportCrashSummaryText;

/// System set for viewport seek-freeze updates and `HirakuCanvas` -> `ImageNode` synchronization.
///
/// `EngineIpcHostPlugin` schedules frame presentation `.before(ViewportSyncSet)` so `ImageNode`
/// switches to a newly presented shared-surface slot on the same frame before GPU submission.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewportSyncSet;

/// End-to-end acknowledgment of what `GameViewportImage` is ACTUALLY displaying.
///
/// `drawing_live_canvas` is `true` only when the image node shows the live `HirakuCanvas` texture
/// (never while the frozen seek/switch snapshot is on screen), and the `presented_*` identity is the
/// runtime frame identity visible at that moment. Seek/switch verification and automation must use
/// this rather than host-side presentation bookkeeping alone.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewportPresentationAck {
    pub drawing_live_canvas: bool,
    pub presented_project_epoch: u64,
    pub presented_request_id: u64,
    pub presented_frame_seq: u64,
}

/// Computes the next [`ViewportPresentationAck`]: the runtime presentation identity is only
/// acknowledged as drawn while `GameViewportImage` actually displays the live canvas; while the
/// frozen snapshot is displayed the previously drawn identity is retained with
/// `drawing_live_canvas = false`.
pub fn presentation_ack_for(
    displaying_live_canvas: bool,
    status: Option<&RuntimeControlStatus>,
    previous: &ViewportPresentationAck,
) -> ViewportPresentationAck {
    if !displaying_live_canvas {
        return ViewportPresentationAck {
            drawing_live_canvas: false,
            ..previous.clone()
        };
    }
    match status {
        Some(st) => ViewportPresentationAck {
            drawing_live_canvas: true,
            presented_project_epoch: st.presented_project_epoch,
            presented_request_id: st.presented_request_id,
            presented_frame_seq: st.presented_frame_seq,
        },
        None => ViewportPresentationAck {
            drawing_live_canvas: true,
            ..previous.clone()
        },
    }
}

pub struct ViewportPlugin;

impl Plugin for ViewportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportPlaybackState>()
            .init_resource::<ViewportPointerTracker>()
            .init_resource::<ViewportSeekFreezeState>()
            .init_resource::<ViewportPresentationAck>()
            .init_resource::<ViewportScenePauseTracker>()
            .init_resource::<HostPauseState>()
            .add_plugins(ViewportGizmoPlugin)
            .add_systems(First, sync_editor_pause_tracker)
            .add_systems(
                Update,
                (
                    cancel_active_pointers_on_pause_or_capture
                        .in_set(hiraku_engine::input::HirakuHostInput),
                    tick_seek_freeze_state,
                    sync_canvas_image_and_aspect,
                    sync_viewport_header_badges,
                    apply_editor_pause_to_scene_clock,
                    forward_focused_keyboard_to_hiraku.in_set(hiraku_engine::input::HirakuHostInput),
                )
                    .chain()
                    .in_set(ViewportSyncSet),
            )
            .add_systems(Last, schedule_runtime_redraw_deadline);

        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(Update, sync_crash_recovery_banner);

        #[cfg(target_arch = "wasm32")]
        app.add_systems(
            Update,
            apply_editor_pause_to_scene_clock.before(hiraku_engine::RuntimePhase::Input),
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct DeadlineWakeThread {
    shared: Arc<(Mutex<Option<std::time::Instant>>, Condvar)>,
}

/// Bridges `hiraku_engine::RuntimeRedrawDeadline` into Bevy's reactive desktop event loop
/// (`WinitSettings::desktop_app`) so timed script `delay().await()` and fade transitions wake
/// on time instead of stalling on a black frame until the user moves the mouse.
#[cfg(not(target_arch = "wasm32"))]
fn schedule_runtime_redraw_deadline(
    view_mode: Option<Res<AppViewMode>>,
    deadlines: Option<ResMut<RuntimeRedrawDeadline>>,
    proxy: Option<Res<EventLoopProxyWrapper>>,
    mut wake_thread: Local<Option<DeadlineWakeThread>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if view_mode.as_deref() == Some(&AppViewMode::Hub) {
        if let Some(mut deadlines) = deadlines {
            let _ = deadlines.take();
        }
        return;
    }
    let Some(mut deadlines) = deadlines else {
        return;
    };
    let Some(target_bevy) = deadlines.take() else {
        return;
    };
    let remaining = target_bevy.saturating_duration_since(BevyInstant::now());
    if remaining.is_zero() {
        redraw.write(RequestRedraw);
        return;
    }
    let Some(proxy) = proxy else {
        return;
    };
    let target_std = std::time::Instant::now() + remaining;
    let thread = wake_thread.get_or_insert_with(|| {
        let shared: Arc<(Mutex<Option<std::time::Instant>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let bg_shared = Arc::clone(&shared);
        let bg_proxy = (**proxy).clone();
        let _ = std::thread::Builder::new()
            .name("hiraku-editor-deadline-waker".into())
            .spawn(move || {
                let (lock, cvar) = &*bg_shared;
                let mut guard = match lock.lock() {
                    Ok(g) => g,
                    Err(e) => e.into_inner(),
                };
                loop {
                    let Some(deadline) = *guard else {
                        guard = match cvar.wait(guard) {
                            Ok(g) => g,
                            Err(e) => e.into_inner(),
                        };
                        continue;
                    };
                    let now = std::time::Instant::now();
                    if now >= deadline {
                        *guard = None;
                        drop(guard);
                        let _ = bg_proxy.send_event(WinitUserEvent::WakeUp);
                        guard = match lock.lock() {
                            Ok(g) => g,
                            Err(e) => e.into_inner(),
                        };
                    } else {
                        let wait = deadline.saturating_duration_since(now);
                        let (next_guard, _) = match cvar.wait_timeout(guard, wait) {
                            Ok(res) => res,
                            Err(e) => e.into_inner(),
                        };
                        guard = next_guard;
                    }
                }
            });
        DeadlineWakeThread { shared }
    });

    let (lock, cvar) = &*thread.shared;
    if let Ok(mut guard) = lock.lock()
        && guard.is_none_or(|prev| target_std < prev)
    {
        *guard = Some(target_std);
        cvar.notify_one();
    }
}

#[cfg(target_arch = "wasm32")]
fn schedule_runtime_redraw_deadline(
    deadlines: Option<ResMut<hiraku_engine::RuntimeRedrawDeadline>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Some(mut deadlines) = deadlines
        && deadlines.take().is_some()
    {
        redraw.write(RequestRedraw);
    }
}

pub fn viewport_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_width: px(0),
            min_height: px(0),
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(6)),
            overflow: Overflow::clip(),
        }
        GameViewportPanelRoot
        BackgroundColor({colors::PANEL_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            // Header bar: Game title, active runtime script, Maximize/Restore button
            Node {
                width: percent(100),
                height: px(30),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::horizontal(px(10)),
                column_gap: px(8),
                border: UiRect::bottom(px(1)),
            }
            GameViewportHeader
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                }
                Pickable::IGNORE
                Children [
                    @{icons::icon(Icon::MonitorPlay, 14.0, colors::PLAY_GREEN)}
                    --
                    Text("Game")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({Color::NONE})
                    Pickable::default()
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Jump to Current Line")
                    on(on_viewport_location_press)
                    Children [
                        @petals_label_dim("Booting...")
                        ViewportScriptBadge
                    ]
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Pickable::IGNORE
                Children [
                    @PetalsToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::ExternalLink, 13.0)}
                            DetachPanelIcon(DetachablePanel::GameViewport)
                        },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    DetachPanelButton(DetachablePanel::GameViewport)
                    Tooltip("Pop Out to Separate OS Window")
                    on(on_toggle_detach_panel_clicked)
                    --
                    @PetalsToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::Maximize2, 13.5)}
                            ViewportExpandIcon
                        },
                        @variant: PetalsButtonVariant::Plain,
                    }
                    ViewportExpandButton
                    Tooltip("Expand / Restore Viewport")
                    on(on_toggle_expand)
                ]
            ]
            --
            @viewport_gizmo_bars_scene()
            --
            // Centered letterboxed live canvas surface
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_width: px(0),
                min_height: px(0),
                display: Display::Flex,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(4)),
                overflow: Overflow::clip(),
            }
            GameViewportFrame
            BackgroundColor({Color::srgb(0.03, 0.03, 0.04)})
            Children [
                Node {
                    width: px(640),
                    height: px(360),
                    border: UiRect::all(px(1)),
                }
                GameViewportImage
                ImageNode::default()
                BorderColor::all(colors::PANEL_BORDER)
                Pickable::default()
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_canvas_over)
                on(on_canvas_out)
                on(on_canvas_move)
                on(on_canvas_press)
                on(on_canvas_release)
                on(on_canvas_cancel)
                on(on_canvas_scroll)
                --
                @viewport_gizmo_overlay_scene()
                --
                @crash_recovery_banner_scene()
            ]
        ]
    }
}

fn on_toggle_expand(
    _: On<Activate>,
    mut layout: ResMut<EditorLayoutState>,
) {
    layout.viewport_maximized = !layout.viewport_maximized;
}

fn on_viewport_location_press(
    mut press: On<PointerPress>,
    status: Option<Res<RuntimeControlStatus>>,
    mut project: ResMut<EditorProject>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Some(script) = status
        .as_deref()
        .and_then(|s| s.current_script.clone())
    {
        let line = status.as_deref().and_then(|s| s.current_line);
        project.focus_playing(&script, line);
    }
    press.propagate(false);
}

fn on_canvas_over(_: On<PointerOver>, mut state: ResMut<ViewportPlaybackState>) {
    state.hovered = true;
}

fn on_canvas_out(
    ev: On<PointerOut>,
    mut state: ResMut<ViewportPlaybackState>,
    pointers: Option<Res<ViewportPointerTracker>>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    state.hovered = false;
    if state.paused {
        return;
    }
    if let Some(pointer) = to_hiraku_pointer_id(ev.pointer.id)
        && matches!(pointer, HirakuPointerId::Pointer(_))
        && !pointers
            .as_deref()
            .is_some_and(|tracker| tracker.pressed.contains_key(&pointer))
    {
        out.write(HirakuPointerInput {
            pointer,
            uv: Vec2::splat(-1.0),
            phase: HirakuPointerPhase::Cancel,
        });
    }
}

fn compute_image_uv(
    pointer_pos: Vec2,
    computed: &ComputedNode,
    global_tf: &UiGlobalTransform,
) -> Option<Vec2> {
    let size = computed.size();
    if size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let (_scale, _angle, center) = global_tf.to_scale_angle_translation();
    let inv_scale = computed.inverse_scale_factor();
    let logical_size = size * inv_scale;
    let logical_center = center * inv_scale;
    let top_left = logical_center - logical_size * 0.5;
    let uv = (pointer_pos - top_left) / logical_size;
    (uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0).then_some(uv)
}

pub(crate) fn to_hiraku_pointer_id(id: PointerId) -> Option<HirakuPointerId> {
    match id {
        PointerId::Mouse => Some(HirakuPointerId::Pointer(0)),
        PointerId::Touch(id) => Some(HirakuPointerId::Touch(id)),
        PointerId::Custom(_) => None,
    }
}

fn cancel_active_pointers_on_pause_or_capture(
    view_mode: Option<Res<AppViewMode>>,
    playback: Res<ViewportPlaybackState>,
    gizmo: Option<Res<ViewportGizmoState>>,
    snapshot: Option<Res<hiraku_engine::StageInspectSnapshot>>,
    status: Option<Res<RuntimeControlStatus>>,
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    windows: Query<&Window>,
    mut pointers: ResMut<ViewportPointerTracker>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    let in_hub = view_mode.as_deref() == Some(&AppViewMode::Hub);
    let gizmo_capturing = gizmo_captures_viewport_pointer(
        &playback,
        gizmo.as_deref(),
        snapshot.as_deref(),
        status.as_deref(),
    );
    let entered_pause = !pointers.was_paused && playback.paused;
    let entered_gizmo_capture = !pointers.was_gizmo_capturing && gizmo_capturing;
    let window_unfocused = !windows.is_empty() && windows.iter().all(|w| !w.focused);
    if in_hub
        || entered_pause
        || entered_gizmo_capture
        || playback.paused
        || gizmo_capturing
        || window_unfocused
    {
        pointers.cancel_all_active(&mut out);
    } else if buttons
        .as_deref()
        .is_some_and(|b| !b.pressed(MouseButton::Left))
    {
        // Primary mouse button was released outside the GameViewportImage (e.g. over
        // Inspector/Hierarchy), so `on_canvas_release` never fired; cancel cleanly so
        // drag-scroll / button press state never gets stuck.
        let stranded: Vec<(HirakuPointerId, Vec2)> = pointers
            .pressed
            .iter()
            .filter(|(id, _)| matches!(id, HirakuPointerId::Pointer(_)))
            .map(|(id, uv)| (*id, *uv))
            .collect();
        for (pointer, uv) in stranded {
            pointers.pressed.remove(&pointer);
            out.write(HirakuPointerInput {
                pointer,
                uv: if playback.hovered {
                    uv
                } else {
                    Vec2::splat(-1.0)
                },
                phase: HirakuPointerPhase::Cancel,
            });
        }
    }
    pointers.was_paused = playback.paused;
    pointers.was_gizmo_capturing = gizmo_capturing;
}

pub(crate) fn on_canvas_move(
    mut ev: On<PointerMove>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    playback: Res<ViewportPlaybackState>,
    mut pointers: Option<ResMut<ViewportPointerTracker>>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    if playback.paused {
        ev.propagate(false);
        return;
    }
    let Ok((computed, tf)) = q_img.get(ev.event_target()) else {
        return;
    };
    let (Some(pointer), Some(uv)) = (
        to_hiraku_pointer_id(ev.pointer.id),
        compute_image_uv(ev.pointer.position, computed, tf),
    ) else {
        return;
    };
    if let Some(tracker) = pointers.as_deref_mut()
        && let Some(slot) = tracker.pressed.get_mut(&pointer)
    {
        *slot = uv;
    }
    out.write(HirakuPointerInput {
        pointer,
        uv,
        phase: HirakuPointerPhase::Move,
    });
    ev.propagate(false);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn on_canvas_press(
    mut ev: On<PointerPress>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    mut state: ResMut<ViewportPlaybackState>,
    mut pointers: Option<ResMut<ViewportPointerTracker>>,
    gizmo: Option<Res<ViewportGizmoState>>,
    snapshot: Option<Res<hiraku_engine::StageInspectSnapshot>>,
    status: Option<Res<RuntimeControlStatus>>,
    mut focus: ResMut<InputFocus>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    state.focused = true;
    focus.clear();
    if gizmo_captures_viewport_pointer(
        &state,
        gizmo.as_deref(),
        snapshot.as_deref(),
        status.as_deref(),
    ) {
        if let Some(tracker) = pointers.as_deref_mut() {
            tracker.cancel_all_active(&mut out);
        }
        ev.propagate(false);
        return;
    }

    let Ok((computed, tf)) = q_img.get(ev.event_target()) else {
        return;
    };
    let (Some(pointer), Some(uv)) = (
        to_hiraku_pointer_id(ev.pointer.id),
        compute_image_uv(ev.pointer.position, computed, tf),
    ) else {
        return;
    };
    if state.paused {
        // Only auto-unpause and forward clicks when paused on a settled interactive Modal / Title UI
        // screen (§4.1 & §4.2). If the user merely disabled the Gizmo toggle while paused on a normal
        // story scene (or while the runtime is still settling), stay paused!
        if !is_paused_interactive_ui_screen(snapshot.as_deref(), status.as_deref()) {
            ev.propagate(false);
            return;
        }
        state.paused = false;
        if let Some(tracker) = pointers.as_deref_mut() {
            tracker.was_paused = false;
        }
        out.write(HirakuPointerInput {
            pointer,
            uv,
            phase: HirakuPointerPhase::Move,
        });
    }
    if let Some(tracker) = pointers.as_deref_mut() {
        tracker.pressed.insert(pointer, uv);
    }
    out.write(HirakuPointerInput {
        pointer,
        uv,
        phase: HirakuPointerPhase::Press,
    });
    ev.propagate(false);
}

pub(crate) fn on_canvas_release(
    mut ev: On<PointerRelease>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    playback: Res<ViewportPlaybackState>,
    mut pointers: Option<ResMut<ViewportPointerTracker>>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    let Some(pointer) = to_hiraku_pointer_id(ev.pointer.id) else {
        return;
    };
    let tracked_uv = pointers
        .as_deref_mut()
        .and_then(|t| t.pressed.remove(&pointer));
    let computed_uv = q_img
        .get(ev.event_target())
        .ok()
        .and_then(|(computed, tf)| compute_image_uv(ev.pointer.position, computed, tf));
    if playback.paused {
        if let Some(uv) = computed_uv.or(tracked_uv)
            && tracked_uv.is_some()
        {
            out.write(HirakuPointerInput {
                pointer,
                uv,
                phase: HirakuPointerPhase::Cancel,
            });
        }
        ev.propagate(false);
        return;
    }
    let Some(uv) = computed_uv.or(tracked_uv) else {
        return;
    };
    out.write(HirakuPointerInput {
        pointer,
        uv,
        phase: HirakuPointerPhase::Release,
    });
    ev.propagate(false);
}

fn on_canvas_cancel(
    mut ev: On<PointerCancel>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    playback: Res<ViewportPlaybackState>,
    mut pointers: Option<ResMut<ViewportPointerTracker>>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    let Some(pointer) = to_hiraku_pointer_id(ev.pointer.id) else {
        return;
    };
    let tracked_uv = pointers
        .as_deref_mut()
        .and_then(|t| t.pressed.remove(&pointer));
    let computed_uv = q_img
        .get(ev.event_target())
        .ok()
        .and_then(|(computed, tf)| compute_image_uv(ev.pointer.position, computed, tf));
    if playback.paused && tracked_uv.is_none() {
        ev.propagate(false);
        return;
    }
    let Some(uv) = computed_uv.or(tracked_uv) else {
        ev.propagate(false);
        return;
    };
    out.write(HirakuPointerInput {
        pointer,
        uv,
        phase: HirakuPointerPhase::Cancel,
    });
    ev.propagate(false);
}

fn on_canvas_scroll(
    mut ev: On<PointerScroll>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    mut out: MessageWriter<HirakuScrollInput>,
) {
    let Ok((computed, tf)) = q_img.get(ev.event_target()) else {
        return;
    };
    let (Some(pointer), Some(uv)) = (
        to_hiraku_pointer_id(ev.pointer.id),
        compute_image_uv(ev.pointer.position, computed, tf),
    ) else {
        return;
    };
    out.write(HirakuScrollInput {
        pointer,
        uv,
        delta: Vec2::new(ev.x, ev.y),
        unit: match ev.unit {
            MouseScrollUnit::Line => HirakuScrollUnit::Line,
            MouseScrollUnit::Pixel => HirakuScrollUnit::Pixel,
        },
    });
    ev.propagate(false);
}

fn tick_seek_freeze_state(
    view_mode: Option<Res<AppViewMode>>,
    status: Option<Res<RuntimeControlStatus>>,
    mut freeze: ResMut<ViewportSeekFreezeState>,
    mut control: MessageWriter<RuntimeControl>,
    mut images: ResMut<Assets<Image>>,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if view_mode.as_deref() == Some(&AppViewMode::Hub) {
        if freeze.is_frozen() || freeze.frozen_frame.is_some() {
            freeze.clear(&mut commands, &mut images);
        }
        return;
    }
    // Phase 1: Waiting up to 12 frames for the GPU Screenshot of the previous frame before launching seek.
    let has_frozen = freeze.frozen_frame.is_some();
    if let Some(pending) = freeze.pending_launch.as_mut() {
        pending.wait_frames = pending.wait_frames.saturating_add(1);
        let ready = has_frozen || pending.wait_frames >= 12;
        if ready {
            let launch = freeze.pending_launch.take().unwrap();
            if let Some(ent) = freeze.capture_entity.take() {
                commands.entity(ent).try_despawn();
            }
            control.write(launch.command);
            freeze.awaiting_seek_finish = true;
            freeze.observed_seek_active = false;
            freeze.wait_frames = 0;
        }
        redraw.write(RequestRedraw);
        return;
    }

    // Phase 2: Waiting for the engine to compile & finish fast-forwarding to the target line.
    if freeze.awaiting_seek_finish {
        freeze.wait_frames = freeze.wait_frames.saturating_add(1);
        if freeze.started_at.is_none() {
            freeze.started_at = Some(BevyInstant::now());
        }

        // CRITICAL (§5.4): Evaluate frame-count and monotonic wall-clock safety cap BEFORE any
        // `seeking` / `settling` / `Compiling` / `Applying` early-return so a stuck Runner can
        // NEVER permanently lock the Game Viewport on a frozen snapshot!
        if freeze.has_exceeded_safety_cap() {
            freeze.clear(&mut commands, &mut images);
            redraw.write(RequestRedraw);
            return;
        }

        let Some(status) = status.as_deref() else {
            if freeze.wait_frames > 30 {
                freeze.clear(&mut commands, &mut images);
            }
            return;
        };

        if status.restart == RestartState::Failed || status.switch_failed {
            freeze.clear(&mut commands, &mut images);
            redraw.write(RequestRedraw);
            return;
        }

        // Capture the exact `control_request_id` allocated by `ipc_host` when forwarding this seek.
        // Bound exactly ONCE per seek: later unrelated requests never retarget this freeze (a new
        // seek/switch re-records the baseline via `record_launch_status_baseline` / `clear`).
        if !freeze.captured_dispatched_request_id
            && status.dispatched_control_request_id > freeze.launch_dispatched_request_id
        {
            freeze.expected_request_id = freeze
                .launch_dispatched_request_id
                .saturating_add(1)
                .min(status.dispatched_control_request_id);
            freeze.captured_dispatched_request_id = true;
        }

        // Ignore stale status snapshots from an older project epoch!
        if freeze.launch_project_epoch > 0 && status.project_epoch < freeze.launch_project_epoch {
            redraw.write(RequestRedraw);
            return;
        }

        let has_request_tracking = freeze.expected_request_id > 0
            || status.control_request_id > 0
            || status.dispatched_control_request_id > 0
            || status.presented_request_id > 0;

        // Ignore status snapshots from an earlier control request (e.g. consecutive rapid seeks
        // in the same project where Seek 1 finished before the Runner received Seek 2!).
        if has_request_tracking
            && freeze.expected_request_id > 0
            && status.control_request_id < freeze.expected_request_id
        {
            redraw.write(RequestRedraw);
            return;
        }

        if status.seeking
            || status.settling
            || matches!(status.restart, RestartState::Compiling | RestartState::Applying)
        {
            freeze.observed_seek_active = true;
            redraw.write(RequestRedraw);
            return;
        }

        // Strict correlation: ONLY the exact request produced by this seek/switch completes it; a
        // later unrelated request in the same epoch can never satisfy the release predicate.
        let completed_request = if freeze.expected_request_id > 0 {
            status.control_request_id == freeze.expected_request_id
        } else {
            freeze.observed_seek_active
                || (freeze.launch_control_request_id > 0
                    && status.control_request_id > freeze.launch_control_request_id)
        };
        let finished_normally = completed_request
            && !status.seeking
            && !status.settling
            && status.restart == RestartState::Restarted;
        let timed_out_idle = !has_request_tracking && !completed_request && freeze.wait_frames >= 25;

        if finished_normally || timed_out_idle {
            freeze.awaiting_seek_finish = false;
            let uses_ipc_frame_tracking = status.project_epoch > 0
                || status.presented_frame_seq > 0
                || has_request_tracking;
            if uses_ipc_frame_tracking {
                freeze.expected_project_epoch = status.project_epoch;
                if freeze.expected_request_id == 0 && status.control_request_id > 0 {
                    freeze.expected_request_id = status.control_request_id;
                }
                freeze.post_settle_presented_frame_seq = status.presented_frame_seq;
                freeze.present_wait_frames = 0;
                freeze.awaiting_target_present = true;
            } else {
                // In-process / wasm32 path without IPC shared-surface frame sequence counters.
                freeze.unfreeze_countdown = 2;
            }
        }
        redraw.write(RequestRedraw);
        return;
    }

    // Phase 3: Destination settle / verified GPU frame presentation before revealing the live canvas.
    if freeze.awaiting_target_present {
        freeze.wait_frames = freeze.wait_frames.saturating_add(1);
        freeze.present_wait_frames = freeze.present_wait_frames.saturating_add(1);
        if freeze.has_exceeded_safety_cap()
            || freeze.present_wait_frames >= SEEK_FREEZE_MAX_PRESENT_WAIT_FRAMES
        {
            freeze.clear(&mut commands, &mut images);
            redraw.write(RequestRedraw);
            return;
        }
        if let Some(st) = status.as_deref()
            && !freeze.captured_dispatched_request_id
            && st.dispatched_control_request_id > freeze.launch_dispatched_request_id
        {
            freeze.expected_request_id = freeze
                .launch_dispatched_request_id
                .saturating_add(1)
                .min(st.dispatched_control_request_id);
            freeze.captured_dispatched_request_id = true;
        }
        let verified_present = status.as_deref().is_some_and(|st| {
            let epoch_matches = freeze.expected_project_epoch == 0
                || st.presented_project_epoch == freeze.expected_project_epoch;
            let request_matches = freeze.expected_request_id == 0
                || st.presented_request_id == freeze.expected_request_id;
            let post_settle_frame_ready =
                st.presented_frame_seq > freeze.post_settle_presented_frame_seq;
            let same_tick_settled_frame_ready = freeze.present_wait_frames >= 2
                && st.presented_frame_seq > freeze.launch_presented_frame_seq;
            epoch_matches && request_matches && (post_settle_frame_ready || same_tick_settled_frame_ready)
        });
        if verified_present {
            freeze.clear(&mut commands, &mut images);
        }
        redraw.write(RequestRedraw);
        return;
    }

    if freeze.unfreeze_countdown > 0 {
        freeze.unfreeze_countdown -= 1;
        if freeze.unfreeze_countdown == 0 {
            freeze.clear(&mut commands, &mut images);
        }
        redraw.write(RequestRedraw);
    }
}

fn sync_canvas_image_and_aspect(
    canvas: Option<Res<HirakuCanvas>>,
    images: Option<Res<Assets<Image>>>,
    playback: Res<ViewportPlaybackState>,
    freeze: Res<ViewportSeekFreezeState>,
    status: Option<Res<RuntimeControlStatus>>,
    ack: Option<ResMut<ViewportPresentationAck>>,
    q_frame: Query<&ComputedNode, With<GameViewportFrame>>,
    mut q_img: Query<(&mut ImageNode, &mut Node, &mut BorderColor), With<GameViewportImage>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Ok((mut image_node, mut node, mut border)) = q_img.single_mut() else {
        return;
    };
    let desired_border = BorderColor::all(if playback.focused {
        colors::ROW_SELECTED_BORDER
    } else {
        colors::PANEL_BORDER
    });
    if *border != desired_border {
        *border = desired_border;
    }

    let Some(canvas) = canvas else {
        return;
    };
    let (display_image, display_logical_size) = if freeze.is_frozen()
        && let Some(frozen) = freeze.frozen_frame.as_ref()
    {
        let frozen_size = freeze.frozen_logical_size.unwrap_or_else(|| {
            images
                .as_deref()
                .and_then(|imgs| imgs.get(frozen))
                .map(Image::size)
                .filter(|s| s.x > 0 && s.y > 0)
                .unwrap_or(canvas.size)
        });
        (frozen, frozen_size)
    } else {
        (&canvas.image, canvas.size)
    };
    if image_node.image != *display_image {
        image_node.image = display_image.clone();
        redraw.write(RequestRedraw);
    }
    if let Some(mut ack) = ack {
        let next = presentation_ack_for(
            image_node.image == canvas.image,
            status.as_deref(),
            &ack,
        );
        if *ack != next {
            *ack = next;
        }
    }

    let Ok(frame) = q_frame.single() else {
        return;
    };
    let avail = frame.size() * frame.inverse_scale_factor() - Vec2::splat(8.0);
    if avail.x <= 16.0 || avail.y <= 16.0 {
        return;
    }
    let aspect =
        (display_logical_size.x.max(1) as f32) / (display_logical_size.y.max(1) as f32);
    let (w, h) = if avail.x / avail.y > aspect {
        (avail.y * aspect, avail.y)
    } else {
        (avail.x, avail.x / aspect)
    };
    let desired_w = px(w.floor());
    let desired_h = px(h.floor());
    let mut resized = false;
    if node.width != desired_w {
        node.width = desired_w;
        resized = true;
    }
    if node.height != desired_h {
        node.height = desired_h;
        resized = true;
    }
    if resized {
        redraw.write(RequestRedraw);
    }
}

fn sync_viewport_header_badges(
    status: Option<Res<RuntimeControlStatus>>,
    playback: Res<ViewportPlaybackState>,
    freeze: Res<ViewportSeekFreezeState>,
    layout: Res<EditorLayoutState>,
    mut q_badge: Query<&mut Text, (With<ViewportScriptBadge>, Without<ViewportExpandIcon>)>,
    mut q_expand_icon: Query<&mut Text, (With<ViewportExpandIcon>, Without<ViewportScriptBadge>)>,
) {
    if let Ok(mut text) = q_badge.single_mut() {
        let desired = if freeze.is_frozen() {
            if let Some(label) = freeze.seeking_label.as_deref() {
                format!("{label}  •  Jumping...")
            } else {
                "Jumping...".to_string()
            }
        } else {
            let script = status
                .as_deref()
                .and_then(|s| s.current_script.as_deref())
                .unwrap_or("starting...");
            let loc = match status.as_deref().and_then(|s| s.current_line) {
                Some(line) => format!("{script}:{line}"),
                None => script.to_string(),
            };
            let state = if playback.paused {
                "Paused"
            } else if playback.focused {
                "Playing (Focused)"
            } else {
                "Playing"
            };
            format!("{loc}  •  {state}")
        };
        if text.0 != desired {
            text.0 = desired;
        }
    }
    if let Ok(mut icon_text) = q_expand_icon.single_mut() {
        let desired = String::from(if layout.viewport_maximized {
            Icon::Minimize2.unicode()
        } else {
            Icon::Maximize2.unicode()
        });
        if icon_text.0 != desired {
            icon_text.0 = desired;
        }
    }
}

fn sync_editor_pause_tracker(
    playback: Res<ViewportPlaybackState>,
    freeze: Res<ViewportSeekFreezeState>,
    status: Option<Res<RuntimeControlStatus>>,
    control_msgs: Option<Res<Messages<RuntimeControl>>>,
    mut control_cursor: Local<bevy::ecs::message::MessageCursor<RuntimeControl>>,
    mut tracker: ResMut<ViewportScenePauseTracker>,
    mut host_pause: Option<ResMut<HostPauseState>>,
) {
    if let Some(ref mut hp) = host_pause {
        hp.paused = playback.paused;
    }

    let queued_control = control_msgs
        .as_deref()
        .is_some_and(|msgs| control_cursor.read(msgs).count() > 0);
    if queued_control || freeze.pending_launch.is_some() {
        tracker.pending_control_frames = 3;
    }

    let status_seeking = status.as_deref().is_some_and(|s| {
        !s.ready
            || s.settling
            || s.seeking
            || matches!(s.restart, RestartState::Compiling | RestartState::Applying)
    });
    if tracker.pending_control_frames > 0 {
        tracker.pending_control_frames -= 1;
    }
    if status_seeking {
        tracker.post_seek_settle_frames = 4;
    }
    let seek_unpause = tracker.pending_control_frames > 0
        || status_seeking
        || tracker.post_seek_settle_frames > 0;
    if !status_seeking
        && tracker.pending_control_frames == 0
        && tracker.post_seek_settle_frames > 0
    {
        tracker.post_seek_settle_frames -= 1;
    }

    if playback.paused {
        tracker.effective_paused = !seek_unpause;
    } else {
        tracker.post_seek_settle_frames = 0;
        tracker.effective_paused = false;
    }
}

fn apply_editor_pause_to_scene_clock(
    playback: Res<ViewportPlaybackState>,
    tracker: Res<ViewportScenePauseTracker>,
    mut host_pause: Option<ResMut<HostPauseState>>,
    mut clock: Option<ResMut<Time<SceneClock>>>,
) {
    if let Some(ref mut hp) = host_pause {
        hp.paused = playback.paused;
    }
    if let Some(ref mut clock) = clock
        && tracker.effective_paused
    {
        clock.context_mut().paused = true;
        clock.advance_by(std::time::Duration::ZERO);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn crash_recovery_banner_scene() -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            max_width: px(460),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            padding: UiRect::all(px(18)),
            row_gap: px(10),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(8)),
        }
        ZIndex(20)
        ViewportCrashBanner
        BackgroundColor({colors::PANEL_BG.with_alpha(0.96)})
        BorderColor::all(colors::ERROR_RED.with_alpha(0.75))
        Pickable::default()
        Children [
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(8),
            }
            Pickable::IGNORE
            Children [
                @{icons::icon(Icon::TriangleAlert, 18.0, colors::ERROR_RED)}
                --
                Text("Engine Process Crashed")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(14.0),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
            --
            Text("The isolated engine process exited unexpectedly.")
            ViewportCrashSummaryText
            TextFont {
                font: FontSourceTemplate::Handle(fonts::MONO),
                font_size: FontSize::Px(11.0),
            }
            TextColor({colors::ERROR_RED})
            TextLayout::new(Justify::Center, LineBreak::WordBoundary)
            Pickable::IGNORE
            --
            Text("Editor workspace and unsaved drafts remain safe.")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: FontSize::Px(11.5),
            }
            TextColor({colors::TEXT_MUTED})
            TextLayout::new(Justify::Center, LineBreak::WordBoundary)
            Pickable::IGNORE
            --
            @PetalsButton {
                @caption: bsn_list! {
                    @{icons::button_icon(Icon::RotateCcw, 13.0)}
                    --
                    Node { margin: UiRect::left(px(6)) }
                    Text("Restart Engine")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: size::COMPACT_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                },
                @variant: PetalsButtonVariant::Primary,
            }
            on(on_restart_engine_clicked)
        ]
    }
}

#[cfg(target_arch = "wasm32")]
fn crash_recovery_banner_scene() -> impl Scene {
    bsn! {
        Node {
            display: Display::None,
        }
        Pickable::IGNORE
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn on_restart_engine_clicked(
    _: On<Activate>,
    mut restarts: MessageWriter<EngineRestartRequest>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    restarts.write(EngineRestartRequest);
    redraw.write(RequestRedraw);
}

#[cfg(not(target_arch = "wasm32"))]
fn sync_crash_recovery_banner(
    process_state: Option<Res<EngineProcessState>>,
    mut q_banner: Query<&mut Node, With<ViewportCrashBanner>>,
    mut q_summary: Query<&mut Text, With<ViewportCrashSummaryText>>,
) {
    let Ok(mut node) = q_banner.single_mut() else {
        return;
    };
    let Some(EngineProcessState::Crashed {
        exit_code,
        message,
        stderr_tail,
    }) = process_state.as_deref()
    else {
        if node.display != Display::None {
            node.display = Display::None;
        }
        return;
    };

    if node.display != Display::Flex {
        node.display = Display::Flex;
    }

    if let Ok(mut summary) = q_summary.single_mut() {
        let mut text = if let Some(code) = exit_code {
            format!("Exit code {code}: {message}")
        } else {
            message.clone()
        };
        if let Some(tail_last) = stderr_tail.last()
            && !text.contains(tail_last.as_str())
        {
            text.push('\n');
            text.push_str(tail_last);
        }
        if text.len() > 280 {
            let mut end = 277;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("...");
        }
        if summary.0 != text {
            summary.0 = text;
        }
    }
}

fn forward_focused_keyboard_to_hiraku(
    view_mode: Option<Res<AppViewMode>>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), Or<(With<EditableText>, With<CodeEditorSurface>)>>,
    mut playback: ResMut<ViewportPlaybackState>,
    mut actions: MessageWriter<HirakuActionInput>,
    mut was_ff_held: Local<bool>,
) {
    if view_mode.as_deref() == Some(&AppViewMode::Hub) {
        playback.focused = false;
        return;
    }
    // If an editor text field gained focus, immediately unfocus the Game Viewport.
    if focus.get().is_some_and(|e| editable.contains(e)) {
        playback.focused = false;
        if *was_ff_held {
            actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
            *was_ff_held = false;
        }
        return;
    }

    if !playback.focused || playback.paused {
        if *was_ff_held {
            actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
            *was_ff_held = false;
        }
        return;
    }

    let ctrl_held = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    if ctrl_held && !*was_ff_held {
        actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        *was_ff_held = true;
    } else if !ctrl_held && *was_ff_held {
        actions.write(HirakuActionInput(HirakuAction::FastForwardHeld(false)));
        *was_ff_held = false;
    }

    if keys.any_just_pressed([KeyCode::Space, KeyCode::Enter, KeyCode::NumpadEnter]) {
        actions.write(HirakuActionInput(HirakuAction::NextDialogue));
    }
    if keys.just_pressed(KeyCode::Escape) {
        actions.write(HirakuActionInput(HirakuAction::Back));
    }
    for (key, index) in [
        (KeyCode::Digit1, 0),
        (KeyCode::Digit2, 1),
        (KeyCode::Digit3, 2),
        (KeyCode::Digit4, 3),
        (KeyCode::Digit5, 4),
        (KeyCode::Digit6, 5),
        (KeyCode::Digit7, 6),
        (KeyCode::Digit8, 7),
        (KeyCode::Digit9, 8),
    ] {
        if keys.just_pressed(key) {
            actions.write(HirakuActionInput(HirakuAction::Choice(index)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pause_tracker_syncs_host_pause_and_unpauses_scene_clock_during_boot_and_paused_seeks() {
        let mut app = App::new();
        app.insert_resource(ViewportPlaybackState {
            paused: true,
            focused: false,
            hovered: false,
        })
        .init_resource::<ViewportSeekFreezeState>()
        .init_resource::<ViewportScenePauseTracker>()
        .init_resource::<HostPauseState>()
        .init_resource::<RuntimeControlStatus>()
        .init_resource::<Time<SceneClock>>()
        .add_message::<RuntimeControl>()
        .add_systems(First, sync_editor_pause_tracker)
        .add_systems(
            PreUpdate,
            |mut clock: ResMut<Time<SceneClock>>| {
                clock.context_mut().paused = false;
                clock.advance_by(Duration::from_millis(16));
            },
        )
        .add_systems(Update, apply_editor_pause_to_scene_clock);

        // 1. Pre-Play boot (`!status.ready`): `HostPauseState.paused` is immediately `true`
        //    so `boot_runtime` arms transition settling, while `Time<SceneClock>` advances!
        app.update();
        assert!(app.world().resource::<HostPauseState>().paused);
        assert!(
            !app.world().resource::<Time<SceneClock>>().context().paused,
            "SceneClock must advance during initial Pre-Play boot before status.ready"
        );
        assert_eq!(
            app.world().resource::<Time<SceneClock>>().delta(),
            Duration::from_millis(16)
        );

        // 2. Runtime becomes ready -> settles 4 post-boot frames, then pauses SceneClock.
        app.world_mut().resource_mut::<RuntimeControlStatus>().ready = true;
        for _ in 0..4 {
            app.update();
            assert!(!app.world().resource::<Time<SceneClock>>().context().paused);
        }
        app.update();
        assert!(app.world().resource::<HostPauseState>().paused);
        assert!(app.world().resource::<Time<SceneClock>>().context().paused);
        assert_eq!(
            app.world().resource::<Time<SceneClock>>().delta(),
            Duration::ZERO
        );

        // 3. Paused Command List seek (`RuntimeControl` queued -> `status.seeking = true`):
        //    `HostPauseState.paused` stays `true`, while `SceneClock` unpauses during seek + 4 settle frames!
        app.world_mut()
            .resource_mut::<Messages<RuntimeControl>>()
            .write(RuntimeControl::RestartSavedProject);
        app.update();
        assert!(app.world().resource::<HostPauseState>().paused);
        assert!(!app.world().resource::<Time<SceneClock>>().context().paused);

        app.world_mut()
            .resource_mut::<RuntimeControlStatus>()
            .seeking = true;
        app.update();
        assert!(!app.world().resource::<Time<SceneClock>>().context().paused);

        // Seek finishes -> 4 post-seek settle frames advance `SceneClock`, then pause re-engages!
        app.world_mut()
            .resource_mut::<RuntimeControlStatus>()
            .seeking = false;
        for _ in 0..4 {
            app.update();
            assert!(!app.world().resource::<Time<SceneClock>>().context().paused);
        }
        app.update();
        assert!(app.world().resource::<HostPauseState>().paused);
        assert!(app.world().resource::<Time<SceneClock>>().context().paused);
        assert_eq!(
            app.world().resource::<Time<SceneClock>>().delta(),
            Duration::ZERO
        );

        // 4. Unpausing (`Play`) clears `HostPauseState.paused` and lets `SceneClock` run live.
        app.world_mut()
            .resource_mut::<ViewportPlaybackState>()
            .paused = false;
        app.update();
        assert!(!app.world().resource::<HostPauseState>().paused);
        assert!(!app.world().resource::<Time<SceneClock>>().context().paused);
        assert_eq!(
            app.world().resource::<Time<SceneClock>>().delta(),
            Duration::from_millis(16)
        );
    }

    #[test]
    fn seek_stuck_settling_times_out() {
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .init_resource::<ViewportSeekFreezeState>()
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Applying,
                current_script: Some("scripts/ch01.hks".to_string()),
                current_line: Some(12),
                seeking: true,
                settling: true,
                diagnostics: Vec::new(),
                last_error: None,
                ..Default::default()
            })
            .init_resource::<Assets<Image>>()
            .add_message::<RuntimeControl>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, tick_seek_freeze_state);

        // Case A: Frame-count safety cap (`SEEK_FREEZE_MAX_WAIT_FRAMES = 1500`) MUST be reachable
        // even while Runner stays permanently stuck in `seeking: true, settling: true, Applying`!
        let dummy_handle = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        {
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(dummy_handle.clone());
            freeze.awaiting_seek_finish = true;
            freeze.seeking_label = Some("scripts/ch01.hks:99".to_string());
            freeze.timeout_duration = Duration::from_secs(3600);
        }

        for _ in 0..(SEEK_FREEZE_MAX_WAIT_FRAMES - 1) {
            app.update();
        }
        assert!(
            app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "should still be frozen 1 frame before SEEK_FREEZE_MAX_WAIT_FRAMES"
        );
        app.update();
        assert!(
            !app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "stuck settling/seeking Runner MUST exit freeze at SEEK_FREEZE_MAX_WAIT_FRAMES!"
        );
        assert!(
            app.world()
                .resource::<ViewportSeekFreezeState>()
                .frozen_frame
                .is_none()
        );

        // Case B: Monotonic wall-clock timeout exits freeze even if reactive Winit only ticks a few frames!
        {
            let dummy2 = app
                .world_mut()
                .resource_mut::<Assets<Image>>()
                .add(Image::default());
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(dummy2);
            freeze.awaiting_seek_finish = true;
            freeze.wait_frames = 0;
            freeze.started_at = Some(BevyInstant::now());
            freeze.timeout_duration = Duration::from_millis(5);
        }
        std::thread::sleep(Duration::from_millis(10));
        app.update();
        assert!(
            !app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "monotonic wall-clock timeout must exit freeze even when Runner remains settling"
        );

        // Case C: Verified target-frame unfreeze waits for an actual presented GPU frame of the
        // active `project_epoch` (`presented_project_epoch == project_epoch` and `presented_frame_seq` advances)!
        let dummy3 = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.project_epoch = 4;
            st.control_request_id = 10;
            st.presented_project_epoch = 3; // stale previous epoch!
            st.presented_frame_seq = 20;
            st.seeking = true;
            st.settling = true;
            st.restart = RestartState::Applying;
        }
        {
            let baseline = app.world().resource::<RuntimeControlStatus>().clone();
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(dummy3);
            freeze.awaiting_seek_finish = true;
            freeze.timeout_duration = Duration::from_secs(60);
            freeze.record_launch_status_baseline(Some(&baseline));
        }
        app.update();
        assert!(app.world().resource::<ViewportSeekFreezeState>().is_frozen());

        // Runner finishes seek & settle for epoch 4, but Host has NOT yet presented a frame for epoch 4!
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.control_request_id = 11;
            st.seeking = false;
            st.settling = false;
            st.restart = RestartState::Restarted;
        }
        app.update();
        app.update();
        assert!(
            app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "must stay frozen while presented_project_epoch (3) != active project_epoch (4)"
        );

        // Even if `presented_frame_seq` advances on stale epoch 3, must NOT unfreeze!
        app.world_mut()
            .resource_mut::<RuntimeControlStatus>()
            .presented_frame_seq = 21;
        app.update();
        assert!(
            app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "stale epoch frame must not unfreeze new project seek"
        );

        // Once Host imports & presents a post-settle GPU frame for active epoch 4 AND request 11 (`seq = 22`), unfreezes!
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.presented_project_epoch = 4;
            st.presented_request_id = 10; // still older request 10 -> must NOT unfreeze request 11!
            st.presented_frame_seq = 22;
        }
        app.update();
        assert!(
            app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "older presented_request_id (10) must NOT unfreeze newer seek (11) in same project_epoch"
        );
        app.world_mut()
            .resource_mut::<RuntimeControlStatus>()
            .presented_request_id = 11;
        app.update();
        assert!(
            !app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "must unfreeze once a verified post-settle GPU frame of active project_epoch AND expected_request_id is presented"
        );

        // Case D: Consecutive rapid seeks in the same project (`req 11` superseded by `req 12` in epoch 4)
        // must NEVER unfreeze when `req 11` finishes settling or presents its frame!
        let dummy4 = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.project_epoch = 4;
            st.dispatched_control_request_id = 11; // Seek 1 already dispatched
            st.control_request_id = 11;
            st.presented_project_epoch = 4;
            st.presented_request_id = 10;
            st.presented_frame_seq = 22;
            st.seeking = true;
            st.settling = true;
            st.restart = RestartState::Applying;
        }
        {
            // User immediately launches Seek 2 while Seek 1 (`req 11`) is still running!
            let baseline = app.world().resource::<RuntimeControlStatus>().clone();
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(dummy4);
            freeze.awaiting_seek_finish = true;
            freeze.timeout_duration = Duration::from_secs(60);
            freeze.record_launch_status_baseline(Some(&baseline));
        }
        // `ipc_host` forwards Seek 2 as `dispatched_control_request_id = 12`, while Runner finishes
        // Seek 1 (`control_request_id = 11`, `presented_request_id = 11`, `presented_frame_seq = 25`)!
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.dispatched_control_request_id = 12;
            st.control_request_id = 11;
            st.presented_request_id = 11;
            st.presented_frame_seq = 25;
            st.seeking = false;
            st.settling = false;
            st.restart = RestartState::Restarted;
        }
        for _ in 0..5 {
            app.update();
        }
        assert!(
            app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "Seek 1's settled status & frame (req 11) must NEVER unfreeze superseded Seek 2 (req 12)!"
        );

        // Runner now finishes Seek 2 (`control_request_id = 12`) and Host presents Seek 2's frame (`presented_request_id = 12`)!
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.control_request_id = 12;
            st.presented_request_id = 12;
            st.presented_frame_seq = 26;
        }
        app.update();
        app.update();
        app.update();
        assert!(
            !app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "Seek 2 must unfreeze once presented_request_id >= 12 is presented"
        );
    }

    #[test]
    fn paused_story_scene_with_gizmo_off_stays_paused_and_entering_pause_cancels_active_pointers() {
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(ViewportPlaybackState {
                paused: false,
                focused: true,
                hovered: true,
            })
            .insert_resource(ViewportGizmoState {
                enabled: false,
                ..Default::default()
            })
            .insert_resource(hiraku_engine::StageInspectSnapshot {
                revision: 3,
                canvas_size: [1920, 1080],
                elements: vec![hiraku_engine::stage_inspect::StageInspectElement {
                    target: hiraku_engine::stage_inspect::StageInspectTarget::Background,
                    visible: true,
                    ..Default::default()
                }],
                active_modal_ui: false,
                has_interactive_screen: false,
                has_editable_stage_elements: true,
                ..Default::default()
            })
            .insert_resource(RuntimeControlStatus {
                ready: true,
                restart: RestartState::Restarted,
                current_script: Some("scripts/entry.hks".to_string()),
                current_line: Some(10),
                seeking: false,
                settling: false,
                ..Default::default()
            })
            .init_resource::<ViewportPointerTracker>()
            .init_resource::<InputFocus>()
            .add_message::<HirakuPointerInput>()
            .add_systems(Update, cancel_active_pointers_on_pause_or_capture);

        // 1. Simulate an active held pointer while playing (`paused = false`).
        app.world_mut()
            .resource_mut::<ViewportPointerTracker>()
            .pressed
            .insert(HirakuPointerId::Pointer(0), Vec2::new(0.4, 0.6));
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<HirakuPointerInput>>()
                .drain()
                .next()
                .is_none(),
            "held pointer must stay active while unpaused"
        );

        // 2. Transition `playback.paused: false -> true` -> MUST immediately emit `HirakuPointerPhase::Cancel`!
        app.world_mut()
            .resource_mut::<ViewportPlaybackState>()
            .paused = true;
        app.update();

        let events: Vec<HirakuPointerInput> = app
            .world_mut()
            .resource_mut::<Messages<HirakuPointerInput>>()
            .drain()
            .collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].pointer, HirakuPointerId::Pointer(0));
        assert_eq!(events[0].phase, HirakuPointerPhase::Cancel);
        assert!(
            app.world()
                .resource::<ViewportPointerTracker>()
                .pressed
                .is_empty()
        );

        // 3. While paused on a normal story scene (`active_modal_ui = false`, `has_editable_stage_elements = true`)
        //    with Gizmo toggled OFF (`gizmo.enabled = false`), `is_paused_interactive_ui_screen` is FALSE
        //    so canvas clicks must NEVER silently flip `paused = false`!
        let snap = app.world().resource::<hiraku_engine::StageInspectSnapshot>();
        let status = app.world().resource::<RuntimeControlStatus>();
        assert!(!is_paused_interactive_ui_screen(Some(snap), Some(status)));
    }

    #[test]
    fn releasing_left_mouse_outside_viewport_cancels_stranded_pointer() {
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .insert_resource(ViewportPlaybackState {
                paused: false,
                focused: true,
                hovered: false,
            })
            .init_resource::<ViewportPointerTracker>()
            .init_resource::<ButtonInput<MouseButton>>()
            .add_message::<HirakuPointerInput>()
            .add_systems(Update, cancel_active_pointers_on_pause_or_capture);

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.world_mut()
            .resource_mut::<ViewportPointerTracker>()
            .pressed
            .insert(HirakuPointerId::Pointer(0), Vec2::new(0.4, 0.5));
        app.update();
        assert!(
            app.world_mut()
                .resource_mut::<Messages<HirakuPointerInput>>()
                .drain()
                .next()
                .is_none(),
            "held LMB must remain active while pressed"
        );

        // Release LMB outside the viewport (`hovered == false`, `on_canvas_release` did not run).
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();

        let events: Vec<HirakuPointerInput> = app
            .world_mut()
            .resource_mut::<Messages<HirakuPointerInput>>()
            .drain()
            .collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].pointer, HirakuPointerId::Pointer(0));
        assert_eq!(events[0].phase, HirakuPointerPhase::Cancel);
        assert_eq!(events[0].uv, Vec2::splat(-1.0));
        assert!(
            app.world()
                .resource::<ViewportPointerTracker>()
                .pressed
                .is_empty()
        );
    }
    #[test]
    fn seek_freeze_correlates_exact_request_and_acks_only_live_canvas_draws() {
        let mut app = App::new();
        app.insert_resource(AppViewMode::Workbench)
            .init_resource::<ViewportSeekFreezeState>()
            .insert_resource(RuntimeControlStatus {
                ready: true,
                project_epoch: 7,
                control_request_id: 20,
                dispatched_control_request_id: 20,
                presented_project_epoch: 7,
                presented_request_id: 20,
                presented_frame_seq: 100,
                restart: RestartState::Restarted,
                ..Default::default()
            })
            .init_resource::<Assets<Image>>()
            .add_message::<RuntimeControl>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, tick_seek_freeze_state);
        let frozen = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        {
            let baseline = app.world().resource::<RuntimeControlStatus>().clone();
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(frozen.clone());
            freeze.awaiting_seek_finish = true;
            freeze.timeout_duration = Duration::from_secs(60);
            freeze.record_launch_status_baseline(Some(&baseline));
        }
        // Our seek (21) and an unrelated later request (22) are both dispatched before the freeze
        // system observes the status: the freeze must bind to 21 exactly, never to 22.
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.dispatched_control_request_id = 22;
            st.seeking = true;
            st.restart = RestartState::Applying;
        }
        app.update();
        assert_eq!(
            app.world().resource::<ViewportSeekFreezeState>().expected_request_id,
            21
        );
        // The unrelated later request 22 settles and presents: must NOT release the freeze.
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.control_request_id = 22;
            st.presented_request_id = 22;
            st.presented_frame_seq = 110;
            st.seeking = false;
            st.settling = false;
            st.restart = RestartState::Restarted;
        }
        for _ in 0..5 {
            app.update();
        }
        assert!(
            app.world().resource::<ViewportSeekFreezeState>().is_frozen(),
            "a later unrelated request (22) must never satisfy the seek's (21) release predicate"
        );
        assert_eq!(
            app.world().resource::<ViewportSeekFreezeState>().expected_request_id,
            21,
            "unrelated requests must never retarget the freeze"
        );
        // The exact seek request settles and its frame is presented: release.
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.control_request_id = 21;
        }
        app.update();
        {
            let mut st = app.world_mut().resource_mut::<RuntimeControlStatus>();
            st.presented_request_id = 21;
            st.presented_frame_seq = 120;
        }
        app.update();
        app.update();
        assert!(!app.world().resource::<ViewportSeekFreezeState>().is_frozen());

        // Drawn acknowledgment: only a live-canvas display acknowledges the presented identity.
        let status = app.world().resource::<RuntimeControlStatus>().clone();
        let prev = ViewportPresentationAck {
            drawing_live_canvas: true,
            presented_project_epoch: 7,
            presented_request_id: 20,
            presented_frame_seq: 100,
        };
        let while_frozen = presentation_ack_for(false, Some(&status), &prev);
        assert!(!while_frozen.drawing_live_canvas);
        assert_eq!(
            while_frozen.presented_request_id, 20,
            "frozen texture on screen must NOT acknowledge the new request as drawn"
        );
        let live = presentation_ack_for(true, Some(&status), &while_frozen);
        assert!(live.drawing_live_canvas);
        assert_eq!(live.presented_request_id, 21);
        assert_eq!(live.presented_frame_seq, 120);
    }

    #[test]
    fn frozen_frame_uses_its_own_logical_aspect_when_live_canvas_changes() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<ViewportPlaybackState>()
            .init_resource::<ViewportSeekFreezeState>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, sync_canvas_image_and_aspect);

        let frozen_handle = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let live_handle = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());

        // Frozen image was captured from a 16:9 (1280x720) frame, while live canvas has
        // already changed to 4:3 (1280x960) before the seek unfreezes.
        app.insert_resource(HirakuCanvas::new(live_handle.clone(), UVec2::new(1280, 960)));
        {
            let mut freeze = app.world_mut().resource_mut::<ViewportSeekFreezeState>();
            freeze.frozen_frame = Some(frozen_handle.clone());
            freeze.frozen_logical_size = Some(UVec2::new(1280, 720));
            freeze.awaiting_target_present = true;
        }

        // Frame available area: 808x608 -> avail = 800x600 (4:3).
        let mut frame_comp = ComputedNode::default();
        frame_comp.size = Vec2::new(808.0, 608.0);
        app.world_mut().spawn((GameViewportFrame, frame_comp));
        let img_ent = app
            .world_mut()
            .spawn((
                GameViewportImage,
                ImageNode::default(),
                Node::default(),
                BorderColor::default(),
            ))
            .id();

        app.update();
        let node = app.world().get::<Node>(img_ent).unwrap();
        let img_node = app.world().get::<ImageNode>(img_ent).unwrap();
        assert_eq!(img_node.image, frozen_handle);
        // 16:9 fitted inside 800x600 must be 800x450, NOT 800x600 (live 4:3 canvas)!
        assert_eq!(node.width, px(800.0));
        assert_eq!(node.height, px(450.0));

        // Once unfrozen, live 4:3 canvas fits 800x600.
        app.world_mut()
            .resource_mut::<ViewportSeekFreezeState>()
            .awaiting_target_present = false;
        app.update();
        let node = app.world().get::<Node>(img_ent).unwrap();
        let img_node = app.world().get::<ImageNode>(img_ent).unwrap();
        assert_eq!(img_node.image, live_handle);
        assert_eq!(node.width, px(800.0));
        assert_eq!(node.height, px(600.0));
    }
}
