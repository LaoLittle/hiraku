//! Versioned external-input tape. Independent of VM PCs and presentation timing.
//!
//! Playback must run against an isolated candidate scene: a compressed dialogue
//! run is authenticated at its end, not after each intermediate continuation.
use crate::state::StoredValue;
use serde::{Deserialize, Serialize};

mod events;
pub(crate) use events::ReplayEvents;

pub(crate) const JOURNAL_VERSION: u32 = 6;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum InputKind {
    Native,
    Choice,
    UiResult,
    Navigation,
    Random,
    Time,
}

/// A semantic call identity, not a bytecode offset. Signature includes inputs
/// such as choice labels/enabled flags or random bounds, excluding the result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayPoint {
    pub script: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ReplayEvent {
    Dialogue {
        count: u64,
        digest: String,
    },
    Input {
        kind: InputKind,
        point: ReplayPoint,
        value: StoredValue,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayJournal {
    pub version: u32,
    pub entry_script: String,
    pub random_seed: u64,
    pub events: ReplayEvents,
    /// Exact pending boundary. An unanswered choice is a destination, not an input.
    pub destination: Option<ReplayPoint>,
    /// False for partial recordings or sessions started from a legacy checkpoint.
    pub complete: bool,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ReplayError {
    #[error("unsupported replay journal version {0}")]
    Version(u32),
    #[error("save has no complete replay history from its entry script")]
    Incomplete,
    #[error("replay diverged at event {event}: {reason}")]
    Diverged { event: usize, reason: String },
    #[error("cannot encode replay point: {0}")]
    Encoding(String),
    #[error("dialogue replay counter overflow")]
    Overflow,
}

fn extend_digest(previous: &str, point: &ReplayPoint) -> Result<String, ReplayError> {
    let encoded =
        hiraku_script::hson::to_vec(point).map_err(|e| ReplayError::Encoding(e.to_string()))?;
    let mut hash = blake3::Hasher::new();
    hash.update(b"hiraku/replay/dialogue/v1\0");
    hash.update(previous.as_bytes());
    hash.update(&encoded);
    Ok(hash.finalize().to_hex().to_string())
}

impl ReplayJournal {
    pub(crate) fn recording(entry_script: String) -> Self {
        use std::hash::{BuildHasher, Hasher};
        let seed = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let mut journal = Self::new(entry_script, seed);
        journal.complete = true;
        journal
    }
    /// Deterministic draw from the saved seed and recorded draw ordinal. Bounds
    /// are half-open. Rejection sampling avoids modulo bias.
    pub fn random_int(&mut self, min: i64, max: i64) -> i64 {
        let ordinal = self.events.random_count() as u64;
        let mut attempt = 0u64;
        let width = (max - min) as u64;
        let threshold = width.wrapping_neg() % width;
        let draw = loop {
            // Domain-separated attempts cannot reuse the next draw's stream
            // position if rejection sampling consumes more than one candidate.
            let mut hash = blake3::Hasher::new();
            hash.update(b"hiraku/random-int/v1\0");
            hash.update(&self.random_seed.to_le_bytes());
            hash.update(&ordinal.to_le_bytes());
            hash.update(&attempt.to_le_bytes());
            let bytes = hash.finalize();
            let n =
                u64::from_le_bytes(bytes.as_bytes()[..8].try_into().expect("fixed hash prefix"));
            if n >= threshold {
                break n % width;
            }
            attempt = attempt.wrapping_add(1);
        };
        let value = min + draw as i64;
        if let Some(point) = self.destination.clone() {
            self.input(
                InputKind::Random,
                point,
                crate::state::StoredValue::Int(value),
            );
        }
        value
    }
    pub fn new(entry_script: String, random_seed: u64) -> Self {
        Self {
            version: JOURNAL_VERSION,
            entry_script,
            random_seed,
            events: ReplayEvents::default(),
            destination: None,
            complete: false,
        }
    }

    pub fn dialogue(&mut self, point: &ReplayPoint) -> Result<(), ReplayError> {
        if let Some((count, digest)) = self.events.last_dialogue_mut() {
            let next = count.checked_add(1).ok_or(ReplayError::Overflow)?;
            let next_digest = extend_digest(digest, point)?;
            *count = next;
            *digest = next_digest;
        } else {
            self.events.push(ReplayEvent::Dialogue {
                count: 1,
                digest: extend_digest("", point)?,
            });
        }
        self.destination = None;
        Ok(())
    }

    pub fn input(&mut self, kind: InputKind, point: ReplayPoint, value: StoredValue) {
        self.events.push(ReplayEvent::Input { kind, point, value });
        self.destination = None;
    }

    pub fn playback(&self) -> Result<ReplayCursor<'_>, ReplayError> {
        if self.version != JOURNAL_VERSION {
            return Err(ReplayError::Version(self.version));
        }
        if !self.complete {
            return Err(ReplayError::Incomplete);
        }
        Ok(ReplayCursor {
            journal: self,
            event: 0,
            dialogue_count: 0,
            digest: String::new(),
        })
    }
}

pub struct ReplayCursor<'a> {
    journal: &'a ReplayJournal,
    event: usize,
    dialogue_count: u64,
    digest: String,
}

impl ReplayCursor<'_> {
    pub(crate) fn next_kind(&self) -> Option<&InputKind> {
        match self.journal.events.get(self.event) {
            Some(ReplayEvent::Input { kind, .. }) => Some(kind),
            _ => None,
        }
    }
    pub(crate) fn exhausted(&self) -> bool {
        self.event == self.journal.events.len() && self.dialogue_count == 0
    }

    pub(crate) fn native_inputs(&self) -> Vec<(ReplayPoint, StoredValue)> {
        self.journal
            .events
            .iter()
            .skip(self.event)
            .map_while(|event| match event {
                ReplayEvent::Input {
                    kind: InputKind::Native,
                    point,
                    value,
                } => Some((point.clone(), value.clone())),
                _ => None,
            })
            .collect()
    }
    fn mismatch(&self, reason: &str) -> ReplayError {
        ReplayError::Diverged {
            event: self.event,
            reason: reason.into(),
        }
    }

    pub fn dialogue(&mut self, point: &ReplayPoint) -> Result<(), ReplayError> {
        let Some(ReplayEvent::Dialogue { count, digest }) = self.journal.events.get(self.event)
        else {
            return Err(self.mismatch("expected a recorded dialogue continuation"));
        };
        let next = self
            .dialogue_count
            .checked_add(1)
            .ok_or(ReplayError::Overflow)?;
        let candidate = extend_digest(&self.digest, point)?;
        if next > *count || (next == *count && candidate != *digest) {
            return Err(self.mismatch("dialogue sequence changed"));
        }
        if next == *count {
            self.event += 1;
            self.dialogue_count = 0;
            self.digest.clear();
        } else {
            self.dialogue_count = next;
            self.digest = candidate;
        }
        Ok(())
    }

    /// Never invokes a random generator, clock, or UI while replaying.
    pub fn input(
        &mut self,
        kind: InputKind,
        point: &ReplayPoint,
    ) -> Result<StoredValue, ReplayError> {
        let Some(ReplayEvent::Input {
            kind: expected,
            point: recorded,
            value,
        }) = self.journal.events.get(self.event)
        else {
            return Err(self.mismatch("expected a recorded external input"));
        };
        if expected != &kind || recorded != point {
            return Err(self.mismatch("external input kind or signature changed"));
        }
        self.event += 1;
        Ok(value.clone())
    }

    pub fn finish(&self, destination: &ReplayPoint) -> Result<(), ReplayError> {
        if self.event != self.journal.events.len()
            || self.journal.destination.as_ref() != Some(destination)
        {
            return Err(self.mismatch("saved destination was not reached"));
        }
        Ok(())
    }
}

pub(crate) fn boundary(
    script: &str,
    dialogue: &mut String,
    event: &crate::script::story::StoryRuntimeEvent,
) -> Result<Option<ReplayPoint>, String> {
    use super::{story::StoryRuntimeEvent as Event, capabilities::{StoryEffect, StoryWait}};
    fn encode<T: Serialize>(kind: &str, value: &T) -> Result<String, String> {
        hiraku_script::hson::to_string(value)
            .map(|value| format!("{kind}:{value}"))
            .map_err(|e| e.to_string())
    }
    let value = match event {
        Event::Effect(StoryEffect::Say { speaker, text, new_line, .. }) => {
            *dialogue = encode(if *new_line { "sayLine" } else { "say" }, &(speaker, text))?;
            None
        }
        Event::Effect(StoryEffect::ContinueDialogue { text, .. }) => {
            *dialogue = encode("append", text)?;
            None
        }
        Event::Wait(StoryWait::DialogueAdvance) => Some(format!("dialogue:{dialogue}")),
        Event::Choice {
            prompt,
            options,
            enabled,
            parameters,
        } => Some(encode("choice", &(prompt, options, enabled, parameters))?),
        Event::OpenUi { target, origin, arguments } => Some(encode("ui", &(target, origin, arguments))?),
        Event::RandomInt { min, max } => Some(encode("random", &(min, max))?),
        _ => None,
    };
    Ok(value.map(|signature| ReplayPoint {
        script: script.into(),
        signature,
    }))
}

#[cfg(test)]
mod tests ;
