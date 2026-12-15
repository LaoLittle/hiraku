//! Cross-platform frameless window chrome:
//! - macOS: transparent full-size titlebar keeping native traffic lights, shadow, and edge resize.
//! - Windows / Linux: borderless window (`decorations = false`) with unified top-right
//!   Minimize / Maximize-Restore / Close controls, titlebar drag/double-click, and edge resize.

use std::collections::HashMap;

use bevy::{
    math::CompassOctant,
    picking::cursor::EntityCursor,
    prelude::*,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon, WindowCloseRequested, WindowClosed},
};
#[cfg(target_os = "macos")]
use bevy::math::DVec2;
#[cfg(target_os = "macos")]
use bevy::{ecs::system::NonSendMarker, winit::WINIT_WINDOWS};

#[cfg(target_os = "macos")]
mod macos_cursor {
    use bevy::math::DVec2;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    // Matches `kCGEventSourceStateCombinedSessionState` and `kCGMouseButtonLeft` in CoreGraphics.
    const CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
    const CG_MOUSE_BUTTON_LEFT: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> CGPoint;
        fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// Queries the live global cursor position in macOS display logical points
    /// (top-left of primary display, Y downward — the exact coordinate space used by
    /// winit's `outer_position` / `set_outer_position`).
    pub fn global_cursor_logical() -> Option<DVec2> {
        // SAFETY: `CGEventCreate(null)` allocates a synthetic event carrying the current
        // pointer location without installing any tap or requiring Accessibility permissions.
        unsafe {
            let ev = CGEventCreate(std::ptr::null());
            if ev.is_null() {
                return None;
            }
            let pt = CGEventGetLocation(ev);
            CFRelease(ev);
            if pt.x.is_finite() && pt.y.is_finite() {
                Some(DVec2::new(pt.x, pt.y))
            } else {
                None
            }
        }
    }

    /// Queries whether the primary mouse button is currently depressed in the combined session
    /// (covers physical mouse, trackpad, and three-finger drag, even outside window bounds).
    pub fn left_mouse_button_down() -> bool {
        // SAFETY: Read-only query against CoreGraphics' combined session button table.
        unsafe {
            CGEventSourceButtonState(
                CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                CG_MOUSE_BUTTON_LEFT,
            )
        }
    }
}

use crate::icons::{self, Icon};
use crate::theme::colors;

/// Left clearance reserved on macOS so native traffic-light buttons sit centered in the top bar.
pub const MACOS_TRAFFIC_LIGHT_PADDING: f32 = if cfg!(target_os = "macos") { 76.0 } else { 0.0 };

/// Unified top-right window control buttons are shown on Windows and Linux (hidden on macOS and Web).
pub const SHOW_CUSTOM_WINDOW_CONTROLS: bool =
    !cfg!(target_os = "macos") && !cfg!(target_arch = "wasm32");

const RESIZE_EDGE_PX: f32 = 5.0;

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug)]
struct MacosWindowDrag {
    window: Entity,
    /// Window top-left origin in global macOS display logical points when the drag started.
    start_origin_logical: DVec2,
    /// Global cursor position in macOS display logical points when the drag started.
    start_cursor_logical: DVec2,
    /// Last physical target passed to `set_outer_position` so stationary frames are no-ops.
    last_target_phys: IVec2,
}

#[derive(Resource, Default)]
pub struct WindowChromeState {
    maximized: HashMap<Entity, bool>,
    last_titlebar_click: HashMap<Entity, f64>,
    #[cfg(target_os = "macos")]
    macos_drag: Option<MacosWindowDrag>,
}

impl WindowChromeState {
    pub fn is_maximized(&self, window: Entity) -> bool {
        self.maximized.get(&window).copied().unwrap_or(false)
    }

    fn toggle_maximized(&mut self, window: Entity) -> bool {
        let next = !self.is_maximized(window);
        self.maximized.insert(window, next);
        next
    }
}

/// Marker placed on empty titlebar / toolbar background regions that can drag-move the window.
#[derive(Component, Default, Clone, Copy)]
pub struct WindowDragRegion;

/// Optional OS window entity targeted by a `WindowDragRegion` or window control button.
/// `None` targets the `PrimaryWindow`.
#[derive(Component, Default, Clone, Copy)]
pub struct WindowChromeTarget(pub Option<Entity>);

#[derive(Component, Clone, Copy, Default)]
enum WindowControlKind {
    #[default]
    Minimize,
    Maximize,
    Close,
}

#[derive(Component, Default, Clone, Copy)]
struct WindowMaximizeIcon;

pub struct WindowChromePlugin;

impl Plugin for WindowChromePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<WindowChromeState>().add_systems(
            Update,
            (
                cleanup_closed_window_chrome_state,
                handle_frameless_window_resize,
                sync_maximize_icon,
            ),
        );
        #[cfg(target_os = "macos")]
        app.add_systems(Update, handle_macos_titlebar_drag);
    }
}

/// Builds the OS-appropriate `Window` configuration for Hiraku Editor (primary and secondary windows).
pub fn configure_editor_window(title: String, resolution: (u32, u32)) -> Window {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = resolution;
        Window {
            title,
            resizable: true,
            present_mode: bevy::window::PresentMode::AutoVsync,
            decorations: true,
            fit_canvas_to_parent: true,
            canvas: Some("#hiraku-editor-canvas".to_string()),
            prevent_default_event_handling: true,
            ..default()
        }
    }
    #[cfg(target_os = "macos")]
    {
        Window {
            title,
            resolution: resolution.into(),
            resizable: true,
            present_mode: bevy::window::PresentMode::AutoVsync,
            decorations: true,
            fullsize_content_view: true,
            titlebar_shown: true,
            titlebar_transparent: true,
            titlebar_show_title: false,
            titlebar_show_buttons: true,
            ..default()
        }
    }
    #[cfg(not(any(target_os = "macos", target_arch = "wasm32")))]
    {
        Window {
            title,
            resolution: resolution.into(),
            resizable: true,
            present_mode: bevy::window::PresentMode::AutoVsync,
            decorations: false,
            ..default()
        }
    }
}

fn cleanup_closed_window_chrome_state(
    mut closed: MessageReader<WindowClosed>,
    mut chrome: ResMut<WindowChromeState>,
) {
    for ev in closed.read() {
        chrome.maximized.remove(&ev.window);
        chrome.last_titlebar_click.remove(&ev.window);
        #[cfg(target_os = "macos")]
        if chrome.macos_drag.is_some_and(|d| d.window == ev.window) {
            chrome.macos_drag = None;
        }
    }
}

/// Observer attached to `WindowDragRegion` nodes (Hub top bar, Workbench toolbar, and secondary
/// OS window titlebars) so clicking empty header space starts a native OS drag move and
/// double-clicking maximizes/restores that window.
pub fn on_titlebar_drag_press(
    mut press: On<PointerPress>,
    #[cfg(target_os = "macos")] _main_thread: NonSendMarker,
    time: Res<Time>,
    mut chrome: ResMut<WindowChromeState>,
    q_drag_region: Query<(), With<WindowDragRegion>>,
    q_target: Query<&WindowChromeTarget>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut windows: Query<&mut Window>,
    #[cfg(target_os = "macos")] mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    // Act when clicking either the chrome bar itself or an empty transferred header container
    // explicitly marked `WindowDragRegion` — never steal presses from child buttons/inputs.
    let orig = press.original_event_target();
    if orig != press.event_target() && !q_drag_region.contains(orig) {
        return;
    }
    let Some(target_win) = q_target
        .get(press.event_target())
        .ok()
        .and_then(|t| t.0)
        .or_else(|| primary.single().ok())
    else {
        return;
    };
    let Ok(mut window) = windows.get_mut(target_win) else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let is_double_click = chrome
        .last_titlebar_click
        .get(&target_win)
        .is_some_and(|prev| (now - prev) < 0.36);

    if is_double_click {
        chrome.last_titlebar_click.remove(&target_win);
        #[cfg(target_os = "macos")]
        {
            chrome.macos_drag = None;
        }
        let next = chrome.toggle_maximized(target_win);
        window.set_maximized(next);
    } else {
        chrome.last_titlebar_click.insert(target_win, now);
        // On macOS, calling Bevy's deferred `window.start_drag_move()` invokes
        // `NSWindow::performWindowDragWithEvent:` outside AppKit's `mouseDown:` callback,
        // logging `Warning: Window move completed without beginning`. Anchor the drag in
        // global CoreGraphics display logical coordinates instead so fast drags never
        // oscillate or drift against stale window-local cursor positions.
        #[cfg(target_os = "macos")]
        {
            chrome.macos_drag = start_macos_window_drag(target_win);
            if chrome.macos_drag.is_some() {
                redraw.write(RequestRedraw);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            window.start_drag_move();
        }
    }
    press.propagate(false);
}

#[cfg(target_os = "macos")]
fn start_macos_window_drag(win_entity: Entity) -> Option<MacosWindowDrag> {
    let start_cursor_logical = macos_cursor::global_cursor_logical()?;
    let (start_origin_logical, start_phys) = WINIT_WINDOWS.with_borrow(|ww| {
        let w = ww.get_window(win_entity)?;
        let outer = w.outer_position().ok()?;
        let scale = w.scale_factor().max(f64::EPSILON);
        let origin = DVec2::new(outer.x as f64 / scale, outer.y as f64 / scale);
        Some((origin, IVec2::new(outer.x, outer.y)))
    })?;
    Some(MacosWindowDrag {
        window: win_entity,
        start_origin_logical,
        start_cursor_logical,
        last_target_phys: start_phys,
    })
}

/// Computes the deterministic physical outer position for a global-space titlebar drag:
/// `target_logical = start_origin_logical + (current_cursor_logical - start_cursor_logical)`,
/// converted into the window's current monitor scale factor. Because this never reads back
/// window-local cursor coordinates or the moving window's current frame, repeated evaluations
/// are strictly idempotent (zero feedback-loop oscillation or drift at any drag speed).
#[cfg(any(target_os = "macos", test))]
fn compute_global_drag_target_phys(
    start_origin_logical: bevy::math::DVec2,
    start_cursor_logical: bevy::math::DVec2,
    current_cursor_logical: bevy::math::DVec2,
    scale_factor: f64,
) -> IVec2 {
    let target_logical = start_origin_logical + (current_cursor_logical - start_cursor_logical);
    IVec2::new(
        (target_logical.x * scale_factor).round() as i32,
        (target_logical.y * scale_factor).round() as i32,
    )
}

#[cfg(target_os = "macos")]
fn handle_macos_titlebar_drag(
    _main_thread: NonSendMarker,
    mouse: Res<ButtonInput<MouseButton>>,
    mut chrome: ResMut<WindowChromeState>,
    mut windows: Query<&mut Window>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Some(mut drag) = chrome.macos_drag else {
        return;
    };
    if !mouse.pressed(MouseButton::Left) || !macos_cursor::left_mouse_button_down() {
        chrome.macos_drag = None;
        return;
    }
    let Ok(mut window) = windows.get_mut(drag.window) else {
        chrome.macos_drag = None;
        return;
    };
    // Keep reactive desktop_app mode ticking smoothly at VSync while dragging so fast pointer
    // motion that temporarily outruns the window bounds is tracked without stalling.
    redraw.write(RequestRedraw);

    let Some(cursor_logical) = macos_cursor::global_cursor_logical() else {
        return;
    };

    let applied = WINIT_WINDOWS.with_borrow(|ww| {
        let w = ww.get_window(drag.window)?;
        let scale = w.scale_factor().max(f64::EPSILON);
        let target_phys = compute_global_drag_target_phys(
            drag.start_origin_logical,
            drag.start_cursor_logical,
            cursor_logical,
            scale,
        );
        if target_phys == drag.last_target_phys {
            return None;
        }
        let mut pos = w.outer_position().ok()?;
        pos.x = target_phys.x;
        pos.y = target_phys.y;
        // Move the NSWindow synchronously now, then mirror AppKit's actual resulting
        // `outer_position()` into `window.position` so `bevy_winit::changed_windows` sees
        // `current_position == position` and never snaps the window backward by a frame.
        w.set_outer_position(pos);
        let actual = w.outer_position().ok().unwrap_or(pos);
        Some((target_phys, IVec2::new(actual.x, actual.y)))
    });

    if let Some((target_phys, actual_phys)) = applied {
        drag.last_target_phys = target_phys;
        chrome.macos_drag = Some(drag);
        window.position = WindowPosition::At(actual_phys);
    }
}

/// Unified Windows / Linux top-right window controls (`Minimize`, `Maximize/Restore`, `Close`)
/// targeting the primary window. Automatically hidden on macOS where native traffic lights are used.
pub fn window_controls_scene(show_divider: bool) -> impl Scene {
    window_controls_scene_for(None, show_divider)
}

/// Unified Windows / Linux top-right window controls targeting `target_window` (or `PrimaryWindow`
/// when `None`). Automatically hidden on macOS where native traffic lights are used.
pub fn window_controls_scene_for(target_window: Option<Entity>, show_divider: bool) -> impl Scene {
    let display = if SHOW_CUSTOM_WINDOW_CONTROLS {
        Display::Flex
    } else {
        Display::None
    };
    let divider_display = if show_divider {
        Display::Flex
    } else {
        Display::None
    };
    bsn! {
        Node {
            height: percent(100),
            flex_shrink: 0.0,
            display: {display},
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(2),
            margin: UiRect::left(px(4)),
        }
        Children [
            Node {
                width: px(1),
                height: px(18),
                display: {divider_display},
                margin: UiRect::horizontal(px(4)),
            }
            BackgroundColor({colors::PANEL_BORDER})
            Pickable::IGNORE
            --
            @window_control_button(target_window, WindowControlKind::Minimize, Icon::Minus, 13.0)
            --
            @window_maximize_button(target_window)
            --
            @window_control_button(target_window, WindowControlKind::Close, Icon::X, 13.5)
        ]
    }
}

fn window_maximize_button(target_window: Option<Entity>) -> impl Scene {
    bsn! {
        Node {
            width: px(34),
            height: px(28),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor({Color::NONE})
        WindowControlKind::Maximize
        WindowChromeTarget({target_window})
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_window_control_over)
        on(on_window_control_out)
        on(on_window_control_press)
        Children [
            @{icons::icon(Icon::Square, 11.0, colors::TEXT_PRIMARY)}
            WindowMaximizeIcon
            WindowChromeTarget({target_window})
        ]
    }
}

fn window_control_button(
    target_window: Option<Entity>,
    kind: WindowControlKind,
    glyph: Icon,
    icon_size: f32,
) -> impl Scene {
    bsn! {
        Node {
            width: px(34),
            height: px(28),
            flex_shrink: 0.0,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor({Color::NONE})
        kind
        WindowChromeTarget({target_window})
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_window_control_over)
        on(on_window_control_out)
        on(on_window_control_press)
        Children [
            @{icons::icon(glyph, icon_size, colors::TEXT_PRIMARY)}
        ]
    }
}

fn on_window_control_over(
    over: On<PointerOver>,
    mut q: Query<(&WindowControlKind, &mut BackgroundColor)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok((kind, mut bg)) = q.get_mut(over.event_target()) {
        bg.0 = match kind {
            WindowControlKind::Close => Color::srgba(0.84, 0.19, 0.22, 0.92),
            WindowControlKind::Minimize | WindowControlKind::Maximize => {
                Color::srgba(1.0, 1.0, 1.0, 0.10)
            }
        };
        redraw.write(RequestRedraw);
    }
}

fn on_window_control_out(
    out: On<PointerOut>,
    mut q: Query<&mut BackgroundColor, With<WindowControlKind>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if let Ok(mut bg) = q.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
        redraw.write(RequestRedraw);
    }
}

fn on_window_control_press(
    mut press: On<PointerPress>,
    q_btn: Query<(&WindowControlKind, Option<&WindowChromeTarget>)>,
    mut chrome: ResMut<WindowChromeState>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut windows: Query<&mut Window>,
    mut close_requests: MessageWriter<WindowCloseRequested>,
    mut app_exit: MessageWriter<AppExit>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok((&kind, target)) = q_btn.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    let primary_entity = primary.single().ok();
    let Some(target_win) = target.and_then(|t| t.0).or(primary_entity) else {
        return;
    };
    match kind {
        WindowControlKind::Minimize => {
            if let Ok(mut window) = windows.get_mut(target_win) {
                window.set_minimized(true);
            }
        }
        WindowControlKind::Maximize => {
            if let Ok(mut window) = windows.get_mut(target_win) {
                let next = chrome.toggle_maximized(target_win);
                window.set_maximized(next);
            }
        }
        WindowControlKind::Close => {
            if Some(target_win) == primary_entity {
                app_exit.write(AppExit::Success);
            } else {
                close_requests.write(WindowCloseRequested { window: target_win });
            }
        }
    }
}

fn sync_maximize_icon(
    chrome: Res<WindowChromeState>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut q_icons: Query<(&mut Text, Option<&WindowChromeTarget>), With<WindowMaximizeIcon>>,
) {
    if !chrome.is_changed() {
        return;
    }
    let primary_entity = primary.single().ok();
    for (mut text, target) in &mut q_icons {
        let Some(win) = target.and_then(|t| t.0).or(primary_entity) else {
            continue;
        };
        let glyph = if chrome.is_maximized(win) {
            Icon::Copy.unicode()
        } else {
            Icon::Square.unicode()
        };
        let desired = String::from(glyph);
        if text.0 != desired {
            text.0 = desired;
        }
    }
}

/// Detects cursor proximity to window edges/corners on borderless Windows/Linux windows
/// (primary and secondary) and initiates native OS drag-resize on left-button press.
fn handle_frameless_window_resize(
    mouse: Res<ButtonInput<MouseButton>>,
    chrome: Res<WindowChromeState>,
    mut windows: Query<(Entity, &mut Window)>,
) {
    if !SHOW_CUSTOM_WINDOW_CONTROLS {
        return;
    }
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    for (win_entity, mut window) in &mut windows {
        if chrome.is_maximized(win_entity) {
            continue;
        }
        let Some(cursor) = window.cursor_position() else {
            continue;
        };
        if let Some(direction) =
            detect_resize_octant(cursor, Vec2::new(window.width(), window.height()))
        {
            window.start_drag_resize(direction);
            break;
        }
    }
}

fn detect_resize_octant(cursor: Vec2, size: Vec2) -> Option<CompassOctant> {
    let left = cursor.x <= RESIZE_EDGE_PX;
    let right = cursor.x >= (size.x - RESIZE_EDGE_PX).max(0.0);
    let top = cursor.y <= RESIZE_EDGE_PX;
    let bottom = cursor.y >= (size.y - RESIZE_EDGE_PX).max(0.0);
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(CompassOctant::NorthWest),
        (_, true, true, _) => Some(CompassOctant::NorthEast),
        (true, _, _, true) => Some(CompassOctant::SouthWest),
        (_, true, _, true) => Some(CompassOctant::SouthEast),
        (true, _, _, _) => Some(CompassOctant::West),
        (_, true, _, _) => Some(CompassOctant::East),
        (_, _, true, _) => Some(CompassOctant::North),
        (_, _, _, true) => Some(CompassOctant::South),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frameless_resize_octant_detects_corners_edges_and_interior() {
        let size = Vec2::new(1200.0, 800.0);
        assert_eq!(detect_resize_octant(Vec2::new(2.0, 2.0), size), Some(CompassOctant::NorthWest));
        assert_eq!(detect_resize_octant(Vec2::new(1198.0, 3.0), size), Some(CompassOctant::NorthEast));
        assert_eq!(detect_resize_octant(Vec2::new(2.0, 798.0), size), Some(CompassOctant::SouthWest));
        assert_eq!(detect_resize_octant(Vec2::new(1198.0, 798.0), size), Some(CompassOctant::SouthEast));
        assert_eq!(detect_resize_octant(Vec2::new(600.0, 2.0), size), Some(CompassOctant::North));
        assert_eq!(detect_resize_octant(Vec2::new(600.0, 798.0), size), Some(CompassOctant::South));
        assert_eq!(detect_resize_octant(Vec2::new(2.0, 400.0), size), Some(CompassOctant::West));
        assert_eq!(detect_resize_octant(Vec2::new(1198.0, 400.0), size), Some(CompassOctant::East));
        assert_eq!(detect_resize_octant(Vec2::new(600.0, 400.0), size), None);
    }

    #[test]
    fn global_drag_target_is_idempotent_and_drift_free_across_fast_moves_and_dpi_changes() {
        use bevy::math::DVec2;

        let start_origin = DVec2::new(120.0, 80.0);
        let start_cursor = DVec2::new(420.0, 96.0);

        // Fast 1-frame flick (+1400pt right, +300pt down) on a 2x Retina display.
        let fast_cursor = DVec2::new(1820.0, 396.0);
        let first = compute_global_drag_target_phys(start_origin, start_cursor, fast_cursor, 2.0);
        assert_eq!(first, IVec2::new(3040, 760));

        // Repeated evaluation while stationary must produce the exact same pixel (no oscillation/drift).
        let second = compute_global_drag_target_phys(start_origin, start_cursor, fast_cursor, 2.0);
        assert_eq!(second, first);

        // Crossing onto a 1x external monitor preserves the exact logical origin (1520, 380).
        let external = compute_global_drag_target_phys(start_origin, start_cursor, fast_cursor, 1.0);
        assert_eq!(external, IVec2::new(1520, 380));

        // Returning cursor to the original press point restores the exact starting origin.
        let returned =
            compute_global_drag_target_phys(start_origin, start_cursor, start_cursor, 2.0);
        assert_eq!(returned, IVec2::new(240, 160));
    }
}
