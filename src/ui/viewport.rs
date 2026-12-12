//! Center-top panel: Embedded live `HirakuCanvas` Game Viewport with strict input isolation.
//!
//! - Renders `HirakuCanvas.image` inside a Bevy UI `ImageNode` preserving the game's aspect ratio.
//! - Maps pointer Move / Press / Release / Scroll inside the canvas rect into normalized `[0..1]` UV
//!   and emits `HirakuPointerInput` / `HirakuScrollInput`.
//! - Forwards keyboard game controls (`Space`, `Enter`, `Escape`, `Digit1..9`, `Ctrl` skip) ONLY
//!   when the Game Viewport is focused and no `EditableText` owns `InputFocus`.

use std::sync::{Arc, Condvar, Mutex};

use bevy::{
    feathers::{
        constants::{fonts, size},
        controls::{ButtonVariant, FeathersToolButton},
        display::label_dim,
    },
    input::mouse::MouseScrollUnit,
    input_focus::InputFocus,
    picking::{cursor::EntityCursor, pointer::PointerId},
    platform::time::Instant as BevyInstant,
    prelude::*,
    text::{EditableText, FontSourceTemplate},
    ui::UiGlobalTransform,
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
    winit::{EventLoopProxyWrapper, WinitUserEvent},
};
use hiraku_engine::{
    HirakuCanvas, RuntimeRedrawDeadline, SceneClock,
    input::{
        HirakuAction, HirakuActionInput, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase,
        HirakuScrollInput, HirakuScrollUnit,
    },
    runtime_control::RuntimeControlStatus,
};

use crate::icons::{self, Icon};
use crate::layout::{EditorLayoutState, Tooltip};
use crate::model::EditorProject;
use crate::theme::colors;
use crate::ui::multi_window::{
    DetachPanelButton, DetachPanelIcon, DetachablePanel, on_toggle_detach_panel_clicked,
};
use crate::ui::start_screen::AppViewMode;
use crate::ui::toolbar::PreviewLaunchRequest;

#[derive(Resource, Default)]
pub struct ViewportPlaybackState {
    pub paused: bool,
    pub focused: bool,
    pub hovered: bool,
}

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportPanelRoot;

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportFrame;

#[derive(Component, Default, Clone, Copy)]
pub struct GameViewportImage;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportScriptBadge;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportOutdatedBadge;

#[derive(Component, Default, Clone, Copy)]
pub struct ViewportExpandIcon;

pub struct ViewportPlugin;

impl Plugin for ViewportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportPlaybackState>()
            .add_systems(
                Update,
                (
                    sync_canvas_image_and_aspect,
                    sync_viewport_header_badges,
                    apply_editor_pause_to_scene_clock,
                    forward_focused_keyboard_to_hiraku.in_set(hiraku_engine::input::HirakuHostInput),
                ),
            )
            .add_systems(Last, schedule_runtime_redraw_deadline);
    }
}

struct DeadlineWakeThread {
    shared: Arc<(Mutex<Option<std::time::Instant>>, Condvar)>,
}

/// Bridges `hiraku_engine::RuntimeRedrawDeadline` into Bevy's reactive desktop event loop
/// (`WinitSettings::desktop_app`) so timed script `delay().await()` and fade transitions wake
/// on time instead of stalling on a black frame until the user moves the mouse.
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
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                }
                Children [
                    @{icons::icon(Icon::MonitorPlay, 14.0, colors::PLAY_GREEN)}
                    --
                    Text("Game")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: size::MEDIUM_FONT,
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({Color::NONE})
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Click to jump to currently playing script & line")
                    on(on_viewport_location_press)
                    Children [
                        @label_dim("Booting...")
                        ViewportScriptBadge
                    ]
                    --
                    Node {
                        display: Display::None,
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    ViewportOutdatedBadge
                    BackgroundColor({Color::srgba(0.45, 0.28, 0.08, 0.35)})
                    BorderColor::all(colors::PAUSE_AMBER.with_alpha(0.65))
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    Tooltip("Scripts changed since preview started — click or press F5 to replay")
                    on(on_viewport_outdated_press)
                    Children [
                        Text("Outdated · F5")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::PAUSE_AMBER})
                        Pickable::IGNORE
                    ]
                ]
                --
                Node {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: px(4),
                }
                Children [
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

fn on_viewport_outdated_press(
    mut press: On<PointerPress>,
    mut preview_req: MessageWriter<PreviewLaunchRequest>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    preview_req.write(PreviewLaunchRequest { script_path: None });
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

fn sync_canvas_image_and_aspect(
    canvas: Option<Res<HirakuCanvas>>,
    playback: Res<ViewportPlaybackState>,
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
    if image_node.image != canvas.image {
        image_node.image = canvas.image.clone();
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
    project: Res<EditorProject>,
    playback: Res<ViewportPlaybackState>,
    layout: Res<EditorLayoutState>,
    mut q_badge: Query<&mut Text, (With<ViewportScriptBadge>, Without<ViewportExpandIcon>)>,
    mut q_outdated: Query<&mut Node, With<ViewportOutdatedBadge>>,
    mut q_expand_icon: Query<&mut Text, (With<ViewportExpandIcon>, Without<ViewportScriptBadge>)>,
) {
    if let Ok(mut text) = q_badge.single_mut() {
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
        let desired = format!("{loc}  •  {state}");
        if text.0 != desired {
            text.0 = desired;
        }
    }
    if let Ok(mut outdated_node) = q_outdated.single_mut() {
        let desired = if project.is_preview_outdated() {
            Display::Flex
        } else {
            Display::None
        };
        if outdated_node.display != desired {
            outdated_node.display = desired;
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
    }
}

fn forward_focused_keyboard_to_hiraku(
    view_mode: Option<Res<AppViewMode>>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<InputFocus>,
    editable: Query<(), With<EditableText>>,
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
