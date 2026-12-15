use windows::{core::{HSTRING, PCWSTR}, Win32::{Foundation::RPC_E_CHANGED_MODE,
    Globalization::LocaleNameToLCID, Media::Speech::*, System::Com::*}};

/// Balance CoInitializeEx only if we own a reference. COM interfaces are
/// released before this last field, on the same Bevy non-send system thread.
struct Apartment(bool);
impl Drop for Apartment {
    fn drop(&mut self) { if self.0 { unsafe { CoUninitialize() } } }
}

pub(super) struct Device {
    voice: ISpVoice,
    default: ISpObjectToken,
    language: String,
    paused: bool,
    _apartment: Apartment,
}

impl Device {
    pub(super) fn open() -> Option<Self> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if init.is_err() && init != RPC_E_CHANGED_MODE { return None; }
            let apartment = Apartment(init.is_ok());
            let voice: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER).ok()?;
            let default = voice.GetVoice().ok()?;
            voice.GetOutputObjectToken().ok()?;
            Some(Self { voice, default, language: String::new(), paused: false, _apartment: apartment })
        }
    }
    pub(super) fn available(&self) -> bool { true }

    fn token(language: &str) -> Option<ISpObjectToken> {
        if language.is_empty() { return None; }
        unsafe {
            let id = LocaleNameToLCID(&HSTRING::from(language), 0);
            if id == 0 { return None; }
            let category: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_INPROC_SERVER).ok()?;
            category.SetId(SPCAT_VOICES, false).ok()?;
            let attributes = HSTRING::from(format!("Language={:x}", id & 0xffff));
            category.EnumTokens(&attributes, PCWSTR::null()).ok()?.Item(0).ok()
        }
    }

    pub(super) fn speak(&mut self, text: &str, language: &str, volume: f32) -> bool {
        unsafe {
            if self.language != language {
                let selected = Self::token(language);
                if self.voice.SetVoice(selected.as_ref().unwrap_or(&self.default)).is_err() { return false; }
                self.language.clear();
                self.language.push_str(language);
            }
            let flags = SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0;
            self.voice.SetVolume((volume * 100.0).round() as u16).is_ok()
                && self.voice.Speak(&HSTRING::from(text), flags as u32, None).is_ok()
        }
    }
    pub(super) fn set_paused(&mut self, paused: bool) -> bool {
        if self.paused == paused { return true; }
        let result = unsafe { if paused { self.voice.Pause() } else { self.voice.Resume() } };
        if result.is_ok() { self.paused = paused; }
        result.is_ok()
    }
    pub(super) fn playing(&mut self) -> bool {
        let mut status = SPVOICESTATUS::default();
        unsafe { self.voice.GetStatus(&mut status, std::ptr::null_mut()).is_ok()
            && status.hrLastResult.is_ok() && status.dwRunningState != SPRS_DONE.0 as u32 }
    }
    pub(super) fn stop(&mut self) {
        unsafe { let _ = self.voice.Speak(PCWSTR::null(), (SPF_PURGEBEFORESPEAK.0 | SPF_ASYNC.0) as u32, None); }
        // SAPI counts pauses on the voice, not the purged utterance.
        self.set_paused(false);
    }
}
