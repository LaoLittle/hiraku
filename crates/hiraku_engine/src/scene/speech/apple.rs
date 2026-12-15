use objc2::rc::Retained;
use objc2_avf_audio::{AVSpeechBoundary, AVSpeechSynthesisVoice, AVSpeechSynthesizer, AVSpeechUtterance};
use objc2_foundation::NSString;

pub(super) struct Device(Retained<AVSpeechSynthesizer>);

impl Device {
    pub(super) fn open() -> Option<Self> {
        // All framework calls, including final release, stay on the main thread.
        unsafe { (AVSpeechSynthesisVoice::speechVoices().count() != 0).then(|| Self(AVSpeechSynthesizer::new())) }
    }
    pub(super) fn available(&self) -> bool { true }
    pub(super) fn speak(&mut self, text: &str, language: &str, volume: f32) -> bool {
        unsafe {
            let utterance = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
            if !language.is_empty() {
                let voice = AVSpeechSynthesisVoice::voiceWithLanguage(Some(&NSString::from_str(language)));
                utterance.setVoice(voice.as_deref());
            }
            utterance.setVolume(volume);
            self.0.speakUtterance(&utterance);
        }
        true
    }
    pub(super) fn set_paused(&mut self, paused: bool) -> bool {
        unsafe {
            if self.0.isPaused() == paused { true }
            else if paused { self.0.pauseSpeakingAtBoundary(AVSpeechBoundary::Immediate) }
            else { self.0.continueSpeaking() }
        }
    }
    pub(super) fn playing(&mut self) -> bool { unsafe { self.0.isSpeaking() } }
    pub(super) fn stop(&mut self) { unsafe { self.0.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate); } }
}
