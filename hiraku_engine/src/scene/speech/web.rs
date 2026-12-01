use std::{cell::Cell, rc::Rc};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{Document, SpeechSynthesis, SpeechSynthesisUtterance};

pub(super) struct Device {
    synth: SpeechSynthesis,
    utterance: Option<SpeechSynthesisUtterance>,
    available: Rc<Cell<bool>>,
    changed: Closure<dyn FnMut()>,
    document: Document,
    live: Rc<Cell<bool>>,
    ended: Closure<dyn FnMut()>,
    pause_hidden: Rc<Cell<bool>>,
    paused_by_us: Rc<Cell<bool>>,
    visibility: Closure<dyn FnMut()>,
}

impl Device {
    pub(super) fn open() -> Option<Self> {
        let window = web_sys::window()?;
        let document = window.document()?;
        let synth = window.speech_synthesis().ok()?;
        let value: &JsValue = synth.as_ref();
        if value.is_null() || value.is_undefined() || SpeechSynthesisUtterance::new().is_err() { return None; }
        // Chromium can return an empty array until voiceschanged fires. Do not
        // enable a dead checkbox or retain a line awaiting voice installation.
        let available = Rc::new(Cell::new(synth.get_voices().length() != 0));
        let changed = Closure::<dyn FnMut()>::new({
            let available = available.clone();
            let synth = synth.clone();
            move || {
                available.set(synth.get_voices().length() != 0);
                hiraku_storage::notify_runtime();
            }
        });
        let live = Rc::new(Cell::new(false));
        let pause_hidden = Rc::new(Cell::new(false));
        let paused_by_us = Rc::new(Cell::new(false));
        let ended = Closure::<dyn FnMut()>::new({
            let live = live.clone();
            move || { live.set(false); hiraku_storage::notify_runtime(); }
        });
        let visibility = Closure::<dyn FnMut()>::new({
            let (doc, live, synth) = (document.clone(), live.clone(), synth.clone());
            let (enabled, paused) = (pause_hidden.clone(), paused_by_us.clone());
            move || {
                // Animation frames can stop immediately when a tab is hidden.
                if doc.hidden() && enabled.get() && live.get() && !synth.paused() {
                    synth.pause();
                    paused.set(true);
                }
                hiraku_storage::notify_runtime();
            }
        });
        let device = Self { synth, available, changed, utterance: None, document, live, ended, visibility, pause_hidden, paused_by_us };
        device.synth.add_event_listener_with_callback("voiceschanged", device.changed.as_ref().unchecked_ref()).ok()?;
        device.document.add_event_listener_with_callback("visibilitychange", device.visibility.as_ref().unchecked_ref()).ok()?;
        Some(device)
    }
    pub(super) fn available(&self) -> bool { self.available.get() }
    pub(super) fn visibility_policy(&self, enabled: bool) -> bool {
        self.pause_hidden.set(enabled);
        enabled && self.document.hidden()
    }
    pub(super) fn speak(&mut self, text: &str, language: &str, volume: f32) -> bool {
        // Do not queue behind a suspended page or another client of the
        // document-wide synth. Only cancel utterances which we submitted.
        if self.synth.paused() || self.synth.speaking() || self.synth.pending() { return false; }
        let Some(window) = self.document.default_view() else { return false };
        let activation = window.navigator().user_activation();
        let value: &JsValue = activation.as_ref();
        if !value.is_undefined() && !value.is_null() && !activation.has_been_active() { return false; }
        let Ok(utterance) = SpeechSynthesisUtterance::new_with_text(text) else { return false };
        if !language.is_empty() { utterance.set_lang(language); }
        utterance.set_volume(volume);
        let ended = Some(self.ended.as_ref().unchecked_ref());
        utterance.set_onend(ended);
        utterance.set_onerror(ended);
        self.live.set(true);
        self.synth.speak(&utterance);
        self.utterance = Some(utterance);
        true
    }
    pub(super) fn set_paused(&mut self, paused: bool) -> bool {
        if !self.live.get() { return false; }
        if paused && !self.synth.paused() {
            self.synth.pause();
            self.paused_by_us.set(true);
        } else if !paused && self.paused_by_us.replace(false) {
            self.synth.resume();
        }
        true
    }
    pub(super) fn playing(&mut self) -> bool {
        if self.live.get() && (self.synth.pending() || self.synth.speaking()) { return true; }
        self.clear_handlers();
        self.live.set(false);
        false
    }
    pub(super) fn stop(&mut self) {
        self.clear_handlers();
        if self.live.replace(false) { self.synth.cancel(); }
        if self.paused_by_us.replace(false) { self.synth.resume(); }
    }
    fn clear_handlers(&mut self) {
        if let Some(utterance) = self.utterance.take() {
            utterance.set_onend(None);
            utterance.set_onerror(None);
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.synth.remove_event_listener_with_callback("voiceschanged", self.changed.as_ref().unchecked_ref());
        let _ = self.document.remove_event_listener_with_callback("visibilitychange", self.visibility.as_ref().unchecked_ref());
    }
}
