//! Assertions and intended inputs supplied by the *game's* integration test.
//! The host observes navigation, text and option values; it never supplies a
//! navigation request, a UI result, or a story/global/profile completion flag.
use std::collections::{BTreeMap, VecDeque};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub clicks: VecDeque<Click>,
    choices: VecDeque<Choice>,
    // Only these paths are milestones. Non-milestone helper modules may be
    // entered along the way. Reject a milestone out of order or a wrong ending.
    milestones: std::collections::BTreeSet<String>,
    checkpoints: VecDeque<String>,
    first_text: BTreeMap<String, String>,
    flags: BTreeMap<String, bool>,
    #[serde(default)]
    preferences: hiraku_script::hson::HsonMap,
    #[serde(default)]
    profile_values: hiraku_script::hson::HsonMap,
    /// In watched scripts, each entry is the next BGM key, or None for StopBgm.
    #[serde(default)]
    music: BTreeMap<String, VecDeque<Option<String>>>,
    #[serde(default)]
    pub reject_log_prefixes: Vec<String>,
    #[serde(default)]
    pub resume: Option<Resume>,
    #[serde(default)]
    pub voice_history: Option<VoiceHistory>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VoiceHistory {
    pub path: String,
    pub line: String,
    pub voice: String,
    pub replays: VecDeque<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resume {
    pub path: String,
    pub slot: String,
    pub suspend_slot: String,
    pub line: Option<String>,
    pub choices: Vec<String>,
    pub toolbar: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Click {
    #[serde(default)]
    pub occurrence: Option<usize>,
    #[serde(default)]
    pub available: Vec<String>,
    pub screen: String,
    pub target: String,
    /// Fraction along a visible slider track (left/top = 0, right/bottom = 1).
    pub position: Option<f64>,
    #[serde(default)]
    pub unavailable: Vec<String>,
    #[serde(default)]
    pub images: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    path: String,
    labels: Vec<String>,
    enabled: Vec<bool>,
    select: usize,
}

impl Plan {
    pub(super) fn observe_music(&mut self, path: &str, key: Option<&str>) -> Result<(), String> {
        let Some(sequence) = self.music.get_mut(path) else { return Ok(()); };
        let next = sequence.pop_front().ok_or_else(|| format!("{path}: unexpected music {key:?}"))?;
        if next.as_deref() != key { return Err(format!("{path}: expected music {next:?}, got {key:?}")); }
        eprintln!("MUSIC path={path} key={key:?}");
        Ok(())
    }

    pub(super) fn navigate(&mut self, target: &str) -> Result<(), String> {
        if self.milestones.contains(target) {
            let next = self.checkpoints.pop_front();
            if next.as_deref() != Some(target) {
                return Err(format!("expected checkpoint {next:?}, entered {target}"));
            }
            eprintln!("CHECKPOINT {target}");
        }
        Ok(())
    }

    pub(super) fn dialogue(&mut self, path: &str, source: &str) -> Result<Option<String>, String> {
        if let Some(expected) = self.first_text.remove(path) {
            let actual = hiraku_text::parse(source).map_err(|e| format!("{path}: first line: {e}"))?.text;
            if expected != actual { return Err(format!("{path}: expected first line {expected:?}, got {actual:?}")); }
            eprintln!("DIALOGUE path={path} first={actual:?}");
            return Ok(Some(expected));
        }
        Ok(None)
    }

    pub(super) fn choice(&mut self, path: &str, labels: &[String], enabled: &[bool]) -> Result<usize, String> {
        let expected = self.choices.pop_front().ok_or_else(|| format!("unexpected choice at {path}: {labels:?}"))?;
        if expected.path != path || expected.labels != labels || expected.enabled != enabled || enabled.get(expected.select) != Some(&true) {
            return Err(format!("{path}: expected {expected:?}; actual options {labels:?}, enabled {enabled:?}"));
        }
        Ok(expected.select)
    }

    pub(super) fn finish(&self, vfs: &crate::vfs::HdpVfs) -> Result<(), String> {
        if let Some(probe) = &self.voice_history && !probe.replays.is_empty() {
            return Err(format!("{}: missing voice history replays {:?}", probe.path, probe.replays));
        }
        if let Some((path, missing)) = self.music.iter().find(|(_, seq)| !seq.is_empty()) {
            return Err(format!("{path}: missing music events {missing:?}"));
        }
        if !self.clicks.is_empty() || !self.choices.is_empty() || !self.checkpoints.is_empty() || !self.first_text.is_empty() {
            return Err(format!("unreached: clicks {:?}, choices {:?}, checkpoints {:?}, dialogue {:?}", self.clicks, self.choices, self.checkpoints, self.first_text.keys()));
        }
        for (key, expected) in &self.flags {
            let actual = crate::storage::profile::read_bool(key).map_err(|e| e.to_string())?;
            if actual != *expected { return Err(format!("profile {key:?}: expected {expected}, got {actual}")); }
        }
        use hiraku_script::{Value, hson::{self, HsonValue as H}};
        if !self.preferences.is_empty() {
            let defaults = vfs.user_preferences().map_err(|e| e.to_string())?;
            let stored = crate::storage::read_user_settings(defaults).map_err(|e| e.to_string())?;
            let stored = hson::to_value(&stored).map_err(|e| e.to_string())?;
            for (key, expected) in &self.preferences {
                let value = key.split('.').try_fold(&stored, |v, k| v.as_map()?.get(k));
                // The preference buses store rates in f32; compare at their actual precision.
                let same = value.is_some_and(|v| v == expected || matches!((v, expected),
                    (H::Float(a), H::Float(b)) if *a as f32 == *b as f32));
                if !same { return Err(format!("persisted preference {key}: expected {expected:?}, got {value:?}")); }
                eprintln!("PREFERENCE key={key} value={expected:?}");
            }
        }
        for (key, expected) in &self.profile_values {
            let actual = crate::storage::profile::read_object(key, &Default::default())?;
            let equal = match (&actual, expected) {
                (Some(Value::String(v)), H::String(w)) => v == w,
                (Some(Value::Bool(v)), H::Bool(w)) => v == w,
                (Some(Value::Int(v)), w) => Some(*v) == w.as_i64(),
                (Some(Value::UInt(v)), w) => Some(*v) == w.as_u64(),
                (Some(Value::Number(v)), H::Float(w)) => v == w,
                _ => false,
            };
            if !equal { return Err(format!("persisted profile {key}: expected {expected:?}, got {actual:?}")); }
            eprintln!("PROFILE key={key} value={expected:?}");
        }
        Ok(())
    }
}
