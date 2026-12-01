//! Report a direct touch device, not mouse emulation or the selected UI layout.
use bevy::{prelude::*, window::WindowEvent};
use hiraku_engine::UserSettings;

pub(super) fn update(mut settings: ResMut<UserSettings>, mut events: MessageReader<WindowEvent>, mut known: Local<Option<bool>>) {
    let mut probe = known.is_none();
    let mut touched = false;
    for event in events.read() {
        match event {
            WindowEvent::WindowFocused(focus) => probe |= focus.focused,
            WindowEvent::TouchInput(_) => touched = true,
            _ => {}
        }
    }
    if touched {
        *known = Some(true);
    } else if probe {
        // Sandboxed hosts may not expose device enumeration. A physical touch
        // remains positive evidence even if the next focus probe is unavailable.
        *known = detect().or(*known).or(Some(false));
    }
    let result = known.unwrap_or(false);
    if settings.touch_available != result { settings.touch_available = result; }
}

#[cfg(windows)]
fn detect() -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_MAXIMUMTOUCHES};
    Some(unsafe { GetSystemMetrics(SM_MAXIMUMTOUCHES) } > 0)
}

#[cfg(target_arch = "wasm32")]
fn detect() -> Option<bool> {
    Some(web_sys::window()?.navigator().max_touch_points() > 0)
}

#[cfg(target_os = "android")]
fn detect() -> Option<bool> {
    use bevy::android::{ANDROID_APP, android_activity::ndk::configuration::Touchscreen};
    match ANDROID_APP.get()?.config().touchscreen() {
        Touchscreen::Finger | Touchscreen::Stylus => Some(true),
        Touchscreen::NoTouch => Some(false),
        _ => None,
    }
}

#[cfg(all(target_os = "ios", not(target_abi = "macabi")))]
fn detect() -> Option<bool> { Some(true) }

#[cfg(target_os = "linux")]
fn detect() -> Option<bool> {
    // udev's hardware classification distinguishes touchscreens from touchpads,
    // drawing tablets and emulated mice; no input device is opened or captured.
    let devices = std::fs::read_dir("/run/udev/data").ok()?;
    let mut classified = false;
    for file in devices.flatten() {
        if !file.file_name().as_encoded_bytes().starts_with(b"c13:") { continue; }
        let Ok(properties) = std::fs::read_to_string(file.path()) else { continue };
        for line in properties.lines() {
            if line == "E:ID_INPUT_TOUCHSCREEN=1" { return Some(true); }
            classified |= line == "E:ID_INPUT=1";
        }
    }
    classified.then_some(false)
}

#[cfg(not(any(windows, target_arch = "wasm32", target_os = "android", target_os = "linux", all(target_os = "ios", not(target_abi = "macabi")))))]
fn detect() -> Option<bool> { None }
