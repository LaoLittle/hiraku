use bevy::{platform::time::Instant, prelude::*, window::{CursorMoved, CursorOptions, PrimaryWindow, RawHandleWrapper, WindowLevel}};
use hiraku_engine::UserSettings;

pub(crate) fn apply_preferences(
    mut settings: ResMut<UserSettings>,
    mut window: Query<(&mut Window, Option<&RawHandleWrapper>), With<PrimaryWindow>>,
    mut applied: Local<Option<(bool, u32, u32, bool)>>,
    mut preview: Local<Option<(isize, bool, bool)>>,
) {
    let Ok((mut window, raw)) = window.single_mut() else {
        return;
    };
    if settings.display_available != crate::platform::DISPLAY_PREFERENCES_AVAILABLE {
        settings.display_available = crate::platform::DISPLAY_PREFERENCES_AVAILABLE;
    }
    use raw_window_handle::RawWindowHandle as H;
    let handle = raw.map(RawHandleWrapper::get_window_handle);
    let desktop = matches!(handle, Some(H::Win32(_) | H::AppKit(_) | H::Xlib(_) | H::Xcb(_)));
    let cursor_visibility = desktop || matches!(handle, Some(H::Wayland(_))) || browser_pointer();
    let taskbar_preview = if let Some(H::Win32(hwnd)) = handle {
        let key = hwnd.hwnd.get();
        if preview.as_ref().is_none_or(|(old, value, _)| *old != key || *value != settings.taskbar_preview) {
            *preview = Some((key, settings.taskbar_preview, set_preview(key, settings.taskbar_preview)));
        }
        preview.as_ref().is_some_and(|(_, _, ok)| *ok)
    } else { false };
    let caps = &settings.host_display;
    if (caps.window_level, caps.cursor_visibility, caps.taskbar_preview, caps.focus)
        != (desktop, cursor_visibility, taskbar_preview, true) {
        let caps = &mut settings.host_display;
        caps.window_level = desktop;
        caps.cursor_visibility = cursor_visibility;
        caps.taskbar_preview = taskbar_preview;
        caps.focus = true;
    }
    if desktop {
        let level = if settings.always_on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
        if window.window_level != level { window.window_level = level; }
    }
    let desired = (
        settings.fullscreen,
        settings.window_width,
        settings.window_height,
        settings.four_three,
    );
    if *applied != Some(desired) {
        crate::platform::apply_display_preferences(&mut window, &settings);
        *applied = Some(desired);
    }
}

#[cfg(target_arch = "wasm32")]
fn browser_pointer() -> bool {
    thread_local! {
        static FINE_POINTER: Option<web_sys::MediaQueryList> = web_sys::window()
            .and_then(|w| w.match_media("(any-pointer: fine)").ok().flatten());
    }
    FINE_POINTER.with(|query| query.as_ref().is_some_and(web_sys::MediaQueryList::matches))
}
#[cfg(not(target_arch = "wasm32"))]
fn browser_pointer() -> bool { false }

#[cfg(target_os = "windows")]
fn set_preview(hwnd: isize, preview: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_FORCE_ICONIC_REPRESENTATION};
    let iconic = i32::from(!preview);
    // HWND is the live primary window; DWM synchronously copies the BOOL.
    unsafe { DwmSetWindowAttribute(hwnd as _, DWMWA_FORCE_ICONIC_REPRESENTATION as u32,
        (&iconic as *const i32).cast(), std::mem::size_of_val(&iconic) as u32) >= 0 }
}
#[cfg(not(target_os = "windows"))]
fn set_preview(_: isize, _: bool) -> bool { false }

pub(crate) fn pointer(
    settings: Res<UserSettings>,
    mut windows: Query<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut moves: MessageReader<CursorMoved>, mouse: Res<ButtonInput<MouseButton>>,
    mut last_input: Local<Option<Instant>>, mut deadlines: Option<ResMut<hiraku_engine::RuntimeRedrawDeadline>>,
) {
    let Ok((window, mut cursor)) = windows.single_mut() else { return };
    let now = Instant::now();
    let moved = !moves.is_empty();
    moves.clear();
    let inside = window.cursor_position().is_some();
    if moved || mouse.get_just_pressed().next().is_some() || !inside || !window.focused { *last_input = Some(now); }
    if !settings.host_display.cursor_visibility { return; }
    let visible = if settings.cursor_hide_seconds == 0 || !window.focused || !inside {
        *last_input = Some(now);
        true
    } else {
        let deadline = *last_input.get_or_insert(now) + std::time::Duration::from_secs(settings.cursor_hide_seconds.into());
        if deadline > now && let Some(deadlines) = deadlines.as_mut() { deadlines.request_at(deadline); }
        deadline > now
    };
    if cursor.visible != visible { cursor.visible = visible; }
}
