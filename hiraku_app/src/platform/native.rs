use bevy::{
    prelude::Window,
    window::{MonitorSelection, WindowMode},
};
use hiraku_engine::UserSettings;

pub(crate) const DISPLAY_PREFERENCES_AVAILABLE: bool = !cfg!(any(target_os = "android", target_os = "ios"));

pub(crate) fn apply_display_preferences(window: &mut Window, settings: &UserSettings) {
    if !DISPLAY_PREFERENCES_AVAILABLE { return; }
    window.mode = if settings.fullscreen {
        WindowMode::BorderlessFullscreen(MonitorSelection::Current)
    } else {
        WindowMode::Windowed
    };
    if !settings.fullscreen {
        window
            .resolution
            .set(settings.window_width as f32, if settings.four_three {
                settings.window_width as f32 * 0.75
            } else { settings.window_height as f32 });
    }
}
