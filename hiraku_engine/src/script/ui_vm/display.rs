use super::UiVmContext;
use hiraku_script::native::NativeRegistry;

#[hiraku_script::hks_module("display", effect = effect)]
mod api {
    use crate::script::ui_vm::{UiEffectHandle, UiVmContext};
    use crate::{storage::PreferenceChange, ui::UiEffect};
    use hiraku_script::native::NativeError;

    #[hks(name = "fourThree", effect = query)]
    fn four_three(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().four_three)
    }
    #[hks(name = "setFourThree")]
    fn set_four_three(ctx: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        Ok(ctx.insert_effect(UiEffect::SetPreference(PreferenceChange::FourThree(value))))
    }

    #[hks(name = "screenEffects", effect = query)]
    fn screen_effects(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().screen_effects)
    }
    #[hks(name = "setScreenEffects")]
    fn set_screen_effects(ctx: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        Ok(ctx.insert_effect(UiEffect::SetPreference(PreferenceChange::ScreenEffects(value))))
    }

    #[hks(name = "alwaysOnTop", effect = query)]
    fn always_on_top(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().always_on_top)
    }
    #[hks(name = "setAlwaysOnTop")]
    fn set_always_on_top(ctx: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        Ok(ctx.insert_effect(UiEffect::SetPreference(PreferenceChange::AlwaysOnTop(value))))
    }

    #[hks(name = "cursorHideSeconds", effect = query)]
    fn cursor_hide_seconds(ctx: &mut UiVmContext) -> Result<i64, NativeError> {
        Ok(ctx.values.preferences().cursor_hide_seconds.into())
    }
    #[hks(name = "setCursorHideSeconds")]
    fn set_cursor_hide_seconds(ctx: &mut UiVmContext, value: i64) -> Result<UiEffectHandle, NativeError> {
        let value = u32::try_from(value).map_err(|_| NativeError::message("cursor hide time must be a nonnegative number of seconds in u32 range"))?;
        Ok(ctx.insert_effect(UiEffect::SetPreference(PreferenceChange::CursorHideSeconds(value))))
    }

    #[hks(name = "pauseInactive", effect = query)]
    fn pause_inactive(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().pause_inactive)
    }
    #[hks(name = "setPauseInactive")]
    fn set_pause_inactive(ctx: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        Ok(ctx.insert_effect(UiEffect::SetPreference(PreferenceChange::PauseInactive(value))))
    }

    #[hks(name = "taskbarPreview", effect = query)]
    fn taskbar_preview(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().taskbar_preview)
    }
    #[hks(name = "setTaskbarPreview")]
    fn set_taskbar_preview(ctx: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        Ok(ctx.insert_effect(UiEffect::SetPreference(PreferenceChange::TaskbarPreview(value))))
    }

    #[hks(name = "canSetWindowLevel", effect = query)]
    fn can_window_level(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().host_display.window_level)
    }

    #[hks(name = "canHideCursor", effect = query)]
    fn can_cursor_visibility(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().host_display.cursor_visibility)
    }

    #[hks(name = "canSetTaskbarPreview", effect = query)]
    fn can_taskbar_preview(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().host_display.taskbar_preview)
    }

    #[hks(name = "canObserveFocus", effect = query)]
    fn can_focus(ctx: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(ctx.values.preferences().host_display.focus)
    }
}

#[hiraku_script::hks_module("audio", effect = query)]
mod music {
    use crate::script::ui_vm::UiVmContext;
    use hiraku_script::native::NativeError;

    #[hks(name = "currentMusic")]
    fn current_music(ctx: &mut UiVmContext) -> Result<String, NativeError> {
        Ok(ctx.values.current_music.clone())
    }
}

pub(super) fn register(registry: &mut NativeRegistry<UiVmContext>) {
    api::register_hks(registry).expect("display UI API registers once");
    music::register_hks(registry).expect("current music API registers once");
}
