use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoVoice {
    #[default]
    Always,
    NextVoiced,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReadingPreferences {
    pub highlight_read: bool,
    pub skip_unread: bool,
    pub force_skip_unread: bool,
    pub skip_after_choice: bool,
    pub auto_after_choice: bool,
    pub auto_skip_read: bool,
    /// Fraction of authored duration and `SKIP_BASE_DELAY_SECS` used during latched skip (zero is instant; hold-skip is always instant).
    pub skip_time_scale: f32,
    pub text_only_skip: bool,
    pub auto_voice: AutoVoice,
    pub theater: bool,
}

impl Default for ReadingPreferences {
    fn default() -> Self {
        Self {
            highlight_read: false, skip_unread: false, force_skip_unread: true,
            skip_after_choice: false, auto_after_choice: true, auto_skip_read: false,
            skip_time_scale: 1.0 / 32.0, text_only_skip: false, auto_voice: AutoVoice::Always,
            theater: false,
        }
    }
}
