//! Cross-platform frameless window chrome:
//! - macOS: transparent full-size titlebar keeping native traffic lights, shadow, and edge resize.
//! - Windows / Linux: borderless window (`decorations = false`) with unified top-right
//!   Minimize / Maximize-Restore / Close controls, titlebar drag/double-click, and edge resize.

use bevy::{
    math::CompassOctant,
    picking::cursor::EntityCursor,
    prelude::*,
    window::{PrimaryWindow, RequestRedraw, SystemCursorIcon},
};

use crate::icons::{self, Icon};
use crate::theme::colors;

/// Left clearance reserved on macOS so native traffic-light buttons sit centered in the top bar.
pub const MACOS_TRAFFIC_LIGHT_PADDING: f32 = if cfg!(target_os = "macos") { 76.0 } else { 0.0 };

/// Unified top-right window control buttons are shown on Windows and Linux (hidden on macOS).
pub const SHOW_CUSTOM_WINDOW_CONTROLS: bool = !cfg!(target_os = "macos");

const RESIZE_EDGE_PX: f32 = 5.0;

#[derive(Resource, Default)]
pub struct WindowChromeState {
    pub is_maximized: bool,
    last_titlebar_click: Option<f64>,
}

/// Marker placed on empty titlebar / toolbar background regions that can drag-move the window.
#[derive(Component, Default, Clone, Copy)]
pub struct WindowDragRegion;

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
        app.init_resource::<WindowChromeState>()
            .add_systems(Update, (handle_frameless_window_resize, sync_maximize_icon));
    }
}

/// Builds the OS-appropriate `Window` configuration for Hiraku Editor.
pub fn configure_editor_window(title: String, resolution: (u32, u32)) -> Window {
    #[cfg(target_os = "macos")]
    {
        Window {
            title,
            resolution: resolution.into(),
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
    #[cfg(not(target_os = "macos"))]
    {
        Window {
            title,
            resolution: resolution.into(),
            present_mode: bevy::window::PresentMode::AutoVsync,
            decorations: false,
            ..default()
        }
    }
}

/// Observer attached to `WindowDragRegion` nodes (Hub top bar & Workbench toolbar) so
/// clicking empty header space starts a native OS drag move and double-clicking maximizes/restores.
pub fn on_titlebar_drag_press(
    mut press: On<PointerPress>,
    time: Res<Time>,
    mut chrome: ResMut<WindowChromeState>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    // Only act when clicking the bar background itself — never steal presses from child buttons/inputs.
    if press.event_target() != press.original_event_target() {
        return;
    }
    let Ok(mut window) = windows.single_mut() else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let is_double_click = chrome
        .last_titlebar_click
        .is_some_and(|prev| (now - prev) < 0.36);

    if is_double_click {
        chrome.last_titlebar_click = None;
        chrome.is_maximized = !chrome.is_maximized;
        window.set_maximized(chrome.is_maximized);
    } else {
        chrome.last_titlebar_click = Some(now);
        window.start_drag_move();
    }
    press.propagate(false);
}

/// Unified Windows / Linux top-right window controls (`Minimize`, `Maximize/Restore`, `Close`).
/// Automatically hidden on macOS where native traffic lights are used.
pub fn window_controls_scene(show_divider: bool) -> impl Scene {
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
            @window_control_button(WindowControlKind::Minimize, Icon::Minus, 13.0)
            --
            @window_maximize_button()
            --
            @window_control_button(WindowControlKind::Close, Icon::X, 13.5)
        ]
    }
}

fn window_maximize_button() -> impl Scene {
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
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_window_control_over)
        on(on_window_control_out)
        on(on_window_control_press)
        Children [
            @{icons::icon(Icon::Square, 11.0, colors::TEXT_PRIMARY)}
            WindowMaximizeIcon
        ]
    }
}

fn window_control_button(kind: WindowControlKind, glyph: Icon, icon_size: f32) -> impl Scene {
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
    q_btn: Query<&WindowControlKind>,
    mut chrome: ResMut<WindowChromeState>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut app_exit: MessageWriter<AppExit>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Ok(&kind) = q_btn.get(press.event_target()) else {
        return;
    };
    press.propagate(false);
    match kind {
        WindowControlKind::Minimize => {
            if let Ok(mut window) = windows.single_mut() {
                window.set_minimized(true);
            }
        }
        WindowControlKind::Maximize => {
            if let Ok(mut window) = windows.single_mut() {
                chrome.is_maximized = !chrome.is_maximized;
                window.set_maximized(chrome.is_maximized);
            }
        }
        WindowControlKind::Close => {
            app_exit.write(AppExit::Success);
        }
    }
}

fn sync_maximize_icon(
    chrome: Res<WindowChromeState>,
    mut q_icons: Query<&mut Text, With<WindowMaximizeIcon>>,
    mut last_state: Local<Option<bool>>,
) {
    if *last_state == Some(chrome.is_maximized) {
        return;
    }
    *last_state = Some(chrome.is_maximized);
    let glyph = if chrome.is_maximized {
        Icon::Copy.unicode()
    } else {
        Icon::Square.unicode()
    };
    for mut text in &mut q_icons {
        text.0 = String::from(glyph);
    }
}

/// Detects cursor proximity to window edges/corners on borderless Windows/Linux windows
/// and initiates native OS drag-resize on left-button press.
fn handle_frameless_window_resize(
    mouse: Res<ButtonInput<MouseButton>>,
    chrome: Res<WindowChromeState>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    if !SHOW_CUSTOM_WINDOW_CONTROLS || chrome.is_maximized {
        return;
    }
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let Ok(mut window) = windows.single_mut() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    if let Some(direction) = detect_resize_octant(cursor, Vec2::new(window.width(), window.height()))
    {
        window.start_drag_resize(direction);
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
}
