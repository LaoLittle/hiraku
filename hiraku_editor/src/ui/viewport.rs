//! Center-top panel: Embedded live `HirakuCanvas` Game Viewport with strict input isolation.
//!
//! - Renders `HirakuCanvas.image` inside a Bevy UI `ImageNode` preserving the game's aspect ratio.
//! - Maps pointer Move / Press / Release / Scroll inside the canvas rect into normalized `[0..1]` UV
//!   and emits `HirakuPointerInput` / `HirakuScrollInput`.
//! - Forwards keyboard game controls (`Space`, `Enter`, `Escape`, `Digit1..9`, `Ctrl` skip) ONLY
//!   when the Game Viewport is focused and no `EditableText` owns `InputFocus`.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar, Mutex};

#[cfg(target_arch = "wasm32")]
use bevy::{
    asset::RenderAssetUsages,
    render::{
        render_resource::TextureFormat,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
};
#[cfg(not(target_arch = "wasm32"))]
use bevy::{
    feathers::controls::FeathersButton,
    platform::time::Instant as BevyInstant,
    winit::{EventLoopProxyWrapper, WinitUserEvent},
};
use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{ButtonVariant, FeathersToolButton},
        display::label_dim,
    },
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
use hiraku_engine::RuntimeRedrawDeadline;
use hiraku_engine::{
    HirakuCanvas, SceneClock,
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

#[derive(Resource, Default)]
pub struct ViewportPlaybackState {
    pub paused: bool,
    pub focused: bool,
    pub hovered: bool,
}

#[derive(Clone)]
pub struct PendingSeekLaunch {
    pub command: RuntimeControl,
    pub wait_frames: u8,
}

/// Freezes the Game Preview `ImageNode` on a captured snapshot of the previous frame while
/// the runtime silently fast-forwards to an arbitrary target command line, then swaps
/// cleanly back to the live `HirakuCanvas` once the destination frame is rendered.
#[derive(Resource, Default)]
pub struct ViewportSeekFreezeState {
    pub pending_launch: Option<PendingSeekLaunch>,
    pub capture_entity: Option<Entity>,
    pub frozen_frame: Option<Handle<Image>>,
    pub awaiting_seek_finish: bool,
    pub observed_seek_active: bool,
    pub wait_frames: u16,
    pub unfreeze_countdown: u8,
    pub seeking_label: Option<String>,
}

impl ViewportSeekFreezeState {
    pub fn is_frozen(&self) -> bool {
        self.pending_launch.is_some()
            || self.awaiting_seek_finish
            || self.unfreeze_countdown > 0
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
        self.pending_launch = None;
        self.awaiting_seek_finish = false;
        self.observed_seek_active = false;
        self.wait_frames = 0;
        self.unfreeze_countdown = 0;
        self.seeking_label = None;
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
        self.unfreeze_countdown = 0;
        self.observed_seek_active = false;
        self.wait_frames = 0;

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
                let capture_ent = commands
                    .spawn(Screenshot::image(canvas.image.clone()))
                    .observe(
                        |ev: On<ScreenshotCaptured>,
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

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportBackendBadge;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportBackendBadgePill;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component, Default, Clone, Copy)]
pub struct ViewportCrashBanner;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Component, Default, Clone, Copy)]
pub struct ViewportCrashSummaryText;

pub struct ViewportPlugin;

impl Plugin for ViewportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportPlaybackState>()
            .init_resource::<ViewportSeekFreezeState>()
            .add_systems(
                Update,
                (
                    tick_seek_freeze_state,
                    sync_canvas_image_and_aspect,
                    sync_viewport_header_badges,
                    apply_editor_pause_to_scene_clock,
                    forward_focused_keyboard_to_hiraku.in_set(hiraku_engine::input::HirakuHostInput),
                )
                    .chain(),
            )
            .add_systems(Last, schedule_runtime_redraw_deadline);

        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(
            Update,
            (sync_viewport_backend_badge, sync_crash_recovery_banner),
        );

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
                        @label_dim("Booting...")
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
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        margin: UiRect::right(px(4)),
                    }
                    ViewportBackendBadgePill
                    BackgroundColor({colors::WORKSPACE_BG.with_alpha(0.75)})
                    BorderColor::all(colors::PANEL_BORDER)
                    Tooltip("Embedded Runtime Backend")
                    Children [
                        Text({
                            std::cfg_select! {
                                target_arch = "wasm32" => { "In-Process · Web" }
                                _ => { "IPC · Starting" }
                            }
                        })
                        ViewportBackendBadge
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                        TextLayout { linebreak: LineBreak::NoWrap }
                        Pickable::IGNORE
                    ]
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::ExternalLink, 13.0)}
                            DetachPanelIcon(DetachablePanel::GameViewport)
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    DetachPanelButton(DetachablePanel::GameViewport)
                    Tooltip("Pop Out to Separate OS Window")
                    on(on_toggle_detach_panel_clicked)
                    --
                    @FeathersToolButton {
                        @caption: bsn! {
                            @{icons::button_icon(Icon::Maximize2, 13.5)}
                            ViewportExpandIcon
                        },
                        @variant: ButtonVariant::Plain,
                    }
                    ViewportExpandButton
                    Tooltip("Expand / Restore Viewport")
                    on(on_toggle_expand)
                ]
            ]
            --
            // Centered letterboxed live canvas surface
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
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

fn on_canvas_out(_: On<PointerOut>, mut state: ResMut<ViewportPlaybackState>) {
    state.hovered = false;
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

fn to_hiraku_pointer_id(id: PointerId) -> Option<HirakuPointerId> {
    match id {
        PointerId::Mouse => Some(HirakuPointerId::Pointer(0)),
        PointerId::Touch(id) => Some(HirakuPointerId::Touch(id)),
        PointerId::Custom(_) => None,
    }
}

fn on_canvas_move(
    mut ev: On<PointerMove>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    mut out: MessageWriter<HirakuPointerInput>,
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
    out.write(HirakuPointerInput {
        pointer,
        uv,
        phase: HirakuPointerPhase::Move,
    });
    ev.propagate(false);
}

fn on_canvas_press(
    mut ev: On<PointerPress>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    mut state: ResMut<ViewportPlaybackState>,
    mut focus: ResMut<InputFocus>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    if ev.button != PointerButton::Primary {
        return;
    }
    state.focused = true;
    focus.clear();

    let Ok((computed, tf)) = q_img.get(ev.event_target()) else {
        return;
    };
    let (Some(pointer), Some(uv)) = (
        to_hiraku_pointer_id(ev.pointer.id),
        compute_image_uv(ev.pointer.position, computed, tf),
    ) else {
        return;
    };
    out.write(HirakuPointerInput {
        pointer,
        uv,
        phase: HirakuPointerPhase::Press,
    });
    ev.propagate(false);
}

fn on_canvas_release(
    mut ev: On<PointerRelease>,
    q_img: Query<(&ComputedNode, &UiGlobalTransform), With<GameViewportImage>>,
    mut out: MessageWriter<HirakuPointerInput>,
) {
    if ev.button != PointerButton::Primary {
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
    mut out: MessageWriter<HirakuPointerInput>,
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
        let Some(status) = status.as_deref() else {
            if freeze.wait_frames > 30 {
                freeze.clear(&mut commands, &mut images);
            }
            return;
        };

        if status.restart == RestartState::Failed {
            freeze.clear(&mut commands, &mut images);
            redraw.write(RequestRedraw);
            return;
        }

        if status.seeking
            || matches!(status.restart, RestartState::Compiling | RestartState::Applying)
        {
            freeze.observed_seek_active = true;
            redraw.write(RequestRedraw);
            return;
        }

        let finished_normally =
            freeze.observed_seek_active && !status.seeking && status.restart == RestartState::Restarted;
        let timed_out_idle = !freeze.observed_seek_active && freeze.wait_frames >= 25;
        let safety_cap = freeze.wait_frames >= 1500;

        if finished_normally || timed_out_idle || safety_cap {
            freeze.awaiting_seek_finish = false;
            // Let HirakuCanvas render 2 clean GPU frames of the destination scene before swapping back.
            freeze.unfreeze_countdown = 2;
        }
        redraw.write(RequestRedraw);
        return;
    }

    // Phase 3: Destination settle countdown before revealing the live canvas cleanly.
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
    playback: Res<ViewportPlaybackState>,
    freeze: Res<ViewportSeekFreezeState>,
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
    let display_image = if freeze.is_frozen()
        && let Some(frozen) = freeze.frozen_frame.as_ref()
    {
        frozen
    } else {
        &canvas.image
    };
    if image_node.image != *display_image {
        image_node.image = display_image.clone();
        redraw.write(RequestRedraw);
    }

    let Ok(frame) = q_frame.single() else {
        return;
    };
    let avail = frame.size() * frame.inverse_scale_factor() - Vec2::splat(8.0);
    if avail.x <= 16.0 || avail.y <= 16.0 {
        return;
    }
    let aspect = (canvas.size.x.max(1) as f32) / (canvas.size.y.max(1) as f32);
    let (w, h) = if avail.x / avail.y > aspect {
        (avail.y * aspect, avail.y)
    } else {
        (avail.x, avail.x / aspect)
    };
    let desired_w = px(w.floor());
    let desired_h = px(h.floor());
    if node.width != desired_w {
        node.width = desired_w;
    }
    if node.height != desired_h {
        node.height = desired_h;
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

fn apply_editor_pause_to_scene_clock(
    playback: Res<ViewportPlaybackState>,
    mut clock: Option<ResMut<Time<SceneClock>>>,
) {
    if let Some(ref mut clock) = clock
        && playback.paused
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
            @FeathersButton {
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
                @variant: ButtonVariant::Primary,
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
fn sync_viewport_backend_badge(
    process_state: Option<Res<EngineProcessState>>,
    mut q_badge: Query<(&mut Text, &mut TextColor), With<ViewportBackendBadge>>,
    mut q_pill: Query<(&mut Tooltip, &mut BorderColor), With<ViewportBackendBadgePill>>,
) {
    let Some(state) = process_state else {
        return;
    };
    let (label, color, border, tip): (String, Color, Color, &'static str) = match state.as_ref() {
        EngineProcessState::Starting => (
            "IPC · Starting".to_string(),
            colors::TEXT_MUTED,
            colors::PANEL_BORDER,
            "Starting isolated Engine process...",
        ),
        EngineProcessState::Running { backend, .. } => {
            let tip = match backend {
                hiraku_ipc::SharedSurfaceBackend::MacOsIoSurface => {
                    "Isolated Engine Process — macOS IOSurface (Zero-Copy GPU)"
                }
                hiraku_ipc::SharedSurfaceBackend::WindowsDx12SharedHandle => {
                    "Isolated Engine Process — Windows DX12 Shared Handle (Zero-Copy GPU)"
                }
                hiraku_ipc::SharedSurfaceBackend::LinuxVulkanExternalFd => {
                    "Isolated Engine Process — Linux Vulkan External FD (Zero-Copy GPU)"
                }
                hiraku_ipc::SharedSurfaceBackend::ShmFallback => {
                    "Isolated Engine Process — Shared Memory Fallback"
                }
            };
            (
                format!("IPC · {}", backend.display_label()),
                if backend.is_zero_copy() {
                    colors::CALL_CYAN
                } else {
                    colors::PAUSE_AMBER
                },
                colors::PANEL_BORDER,
                tip,
            )
        }
        EngineProcessState::Crashed { .. } => (
            "IPC · Crashed".to_string(),
            colors::ERROR_RED,
            colors::ERROR_RED.with_alpha(0.65),
            "Engine process crashed — click Restart Engine",
        ),
    };

    if let Ok((mut text, mut text_color)) = q_badge.single_mut() {
        if text.0 != label {
            text.0 = label;
        }
        if text_color.0 != color {
            text_color.0 = color;
        }
    }
    if let Ok((mut tooltip, mut border_color)) = q_pill.single_mut() {
        if tooltip.0 != tip {
            tooltip.0 = tip;
        }
        let desired_border = BorderColor::all(border);
        if *border_color != desired_border {
            *border_color = desired_border;
        }
    }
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
