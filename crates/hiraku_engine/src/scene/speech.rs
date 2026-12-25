//! Speech is a one-shot side effect of publishing a printer utterance. Never
//! infer a new utterance from the current snapshot, reveal progress, or text equality.
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32", test))]
use std::borrow::Cow;
#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
use std::time::Duration;

#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
use crate::{redraw::Redraw, script::story::ScriptRuntimeState, state::SceneSharedState, storage::UserSettings};
#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
use super::{DialogueState, VoiceState, clock::SceneClock, playback::FastForward};

#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_vendor = "apple")]
use apple as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
use web as platform;

/// Plain spoken alternative; an empty text selects the formatted printer's
/// pronunciation. The language is a BCP-47 tag, independent of UI language.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Reading {
    pub(crate) text: String,
    pub(crate) language: String,
}

#[derive(Default)]
#[cfg_attr(
    not(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32")),
    allow(dead_code)
)]
enum Request {
    #[default]
    Idle,
    Stop,
    Recorded,
    Line { start_byte: usize, reading: Option<Reading> },
}

#[derive(Default)]
pub(crate) struct DialogueSpeech {
    request: Request,
    pub(crate) playing: bool,
}

impl DialogueSpeech {
    pub(crate) fn line(&mut self, start_byte: usize, reading: Option<Reading>, voice: &str) {
        self.request = if voice.is_empty() { Request::Line { start_byte, reading } } else { Request::Recorded };
    }

    pub(crate) fn stop(&mut self) { self.request = Request::Stop; }
}

pub(crate) fn stop_playback(world: &mut World) {
    #[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
    if let Some(mut player) = world.get_non_send_mut::<Player>() {
        if player.active
            && let Some(device) = &mut player.device
        {
            device.stop();
        }
        player.active = false;
        player.last_recording = None;
    }
    #[cfg(not(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32")))]
    let _ = world;
}

pub(crate) fn install(app: &mut App) {
    // Unsupported embeddings keep the capability false; no synthesized audio,
    // process, or save-state callback is installed there.
    #[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
    app.insert_non_send(Player { device: platform::Device::open(), active: false, last_recording: None })
        .add_systems(Update, update.in_set(crate::RuntimePhase::Animate)
            .run_if(crate::runtime_initialized).before(super::poll_voice_playback));
    #[cfg(not(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32")))]
    let _ = app;
}

#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
struct Player {
    device: Option<platform::Device>,
    active: bool,
    last_recording: Option<Entity>,
}

#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
impl Drop for Player {
    fn drop(&mut self) {
        if self.active && let Some(device) = &mut self.device { device.stop(); }
    }
}

#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32"))]
fn update(
    mut player: NonSendMut<Player>, mut settings: ResMut<UserSettings>,
    mut dialogue: ResMut<DialogueState>, scene: Res<SceneSharedState>,
    mut voices: ResMut<VoiceState>, mut animations: ResMut<super::AnimationState>, mut commands: Commands,
    pacing: Res<FastForward>, clock: Res<Time<SceneClock>>,
    story: Res<ScriptRuntimeState>, exit: Option<Res<crate::runtime_control::ExitDrain>>,
    mut redraw: Redraw,
) {
    let Player { device, active, last_recording } = &mut *player;
    let available = device.as_mut().is_some_and(|d| d.available());
    if settings.speech_available != available { settings.speech_available = available; }
    let volume = settings.voice_gain();
    let exclusive = voices.active.as_ref().map(|voice| voice.entity);
    if matches!(dialogue.speech.request, Request::Recorded) { *last_recording = exclusive; }
    // Like a new recorded line, a synthesized line can replace the preceding
    // dialogue recording. Never interrupt an independent cue or a UI replay.
    let replaces_recording = exclusive.is_some() && exclusive == *last_recording
        && matches!(dialogue.speech.request, Request::Line { .. });
    // Transport stays scheduled even when inactive windows freeze story dispatch.
    // Only an in-flight utterance may resume; never retain a new line across a pause.
    let hold = clock.context().paused || scene.0.voice_paused;
    #[cfg(target_arch = "wasm32")]
    let hold = device.as_mut().is_some_and(|d| d.visibility_policy(settings.pause_inactive)) || hold;
    let blocked = !available || !settings.speak_unvoiced || volume <= 0.0 || pacing.active
        || (exclusive.is_some() && !replaces_recording) || !voices.concurrent.is_empty()
        || story.restore_pending || story.is_failed()
        || exit.is_some_and(|exit| exit.is_pending());
    // Consume even when blocked. Changing a setting, finishing a recording,
    // closing a modal or releasing skip must never replay an older line.
    let changed = !matches!(dialogue.speech.request, Request::Idle);
    if let Some(device) = device {
        if *active && (changed || blocked) { device.stop(); *active = false; }
        if changed {
            let request = std::mem::take(&mut dialogue.speech.request);
            if !blocked && !hold && let Request::Line { start_byte, reading } = request
                && let Some(page) = scene.0.dialogue.as_ref()
                && let Some(markup) = page.text.get(start_byte..)
            {
                let language = reading.as_ref().map_or("", |r| r.language.as_str());
                let line = match &reading {
                    Some(r) if !r.text.is_empty() => Cow::Borrowed(r.text.as_str()),
                    _ => printer_reading(markup),
                };
                if !line.trim().is_empty() {
                    *active = device.speak(&line, language, volume);
                    if *active && replaces_recording {
                        super::finish_active_voice(&mut commands, &mut animations, &mut voices);
                        *last_recording = None;
                    }
                }
            }
        } else if *active {
            if !device.set_paused(hold) { device.stop(); *active = false; }
            else if !hold { *active = device.playing(); }
        }
    } else if changed {
        dialogue.speech.request = Request::Idle;
    }
    if dialogue.speech.playing != *active { dialogue.speech.playing = *active; }
    if *active && !hold { redraw.request_after(Duration::from_millis(50)); }
}

#[cfg(any(target_vendor = "apple", windows, target_os = "linux", target_arch = "wasm32", test))]
fn printer_reading(source: &str) -> Cow<'_, str> {
    let Ok(doc) = hiraku_text::parse(source) else { return Cow::Borrowed(source) };
    if doc.ruby.is_empty() { return Cow::Owned(doc.text); }
    let mut result = String::with_capacity(doc.text.len());
    let mut readings = doc.ruby.iter().peekable();
    let mut skip_to = 0;
    for (index, ch) in doc.text.chars().enumerate() {
        if index < skip_to { continue; }
        if let Some(ruby) = readings.next_if(|r| r.start as usize == index) {
            result.push_str(&ruby.reading);
            skip_to = ruby.end as usize;
        } else { result.push(ch); }
    }
    Cow::Owned(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_printed_document_not_its_markup() {
        assert_eq!(printer_reading("#strong[Hello] #ruby(\"せかい\")[世界]"), "Hello せかい");
    }

    #[test]
    fn recorded_or_cancelled_lines_replace_an_unpublished_reading() {
        let mut speech = DialogueSpeech::default();
        speech.line(0, None, "");
        speech.line(0, None, "recording");
        assert!(matches!(speech.request, Request::Recorded));
        speech.line(12, None, "");
        speech.stop();
        assert!(matches!(speech.request, Request::Stop));
    }
}
