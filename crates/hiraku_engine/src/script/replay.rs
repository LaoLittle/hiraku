//! Versioned external-input tape. Independent of VM PCs and presentation timing.
//!
//! New dialogue continuations are recorded as independently authenticated
//! single-line events (`count: 1`). Playback continues to accept legacy
//! compressed multi-line runs (`count > 1`), authenticating them at their end.
use crate::state::StoredValue;
use serde::{Deserialize, Serialize};

mod events;
pub(crate) use events::ReplayEvents;

pub(crate) const JOURNAL_VERSION: u32 = 6;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)] // Consumed by Wave 2/3 entry baselines and local replay.
pub(crate) struct ReplayAnchor {
    pub event_index: u64,
    pub prefix_digest: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingDialogue {
    expected_event: usize,
    expected_count: u64,
    next_event: usize,
    next_dialogue_count: u64,
    next_digest: String,
}

impl PendingDialogue {
    #[allow(dead_code)] // Consumed by Wave 3 transactional replay.
    pub(crate) fn completes_event(&self) -> bool {
        self.next_dialogue_count == 0
    }
}

#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // Consumed by Wave 3 transactional replay recovery.
pub(crate) struct ReplayProgress {
    pub verified_event_end: usize,
    pub destination: Option<ReplayPoint>,
}

#[allow(dead_code)] // Consumed by Wave 3 transactional replay recovery.
impl ReplayProgress {
    pub(crate) fn at(verified_event_end: usize, destination: Option<ReplayPoint>) -> Self {
        Self {
            verified_event_end,
            destination,
        }
    }

    pub(crate) fn from_cursor(cursor: &ReplayCursor<'_>, destination: Option<ReplayPoint>) -> Self {
        Self {
            verified_event_end: cursor.verified_event_end(),
            destination,
        }
    }

    pub(crate) fn build_journal(
        &self,
        source: &ReplayJournal,
    ) -> Result<ReplayJournal, ReplayError> {
        source.verified_prefix(self.verified_event_end, self.destination.clone())
    }
}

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
    #[error("invalid replay anchor: {0}")]
    InvalidAnchor(String),
    #[error("invalid replay prefix end {end} for journal length {len}")]
    InvalidPrefix { end: usize, len: usize },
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

fn hash_str(hash: &mut blake3::Hasher, value: &str) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

fn hash_stored_value(hash: &mut blake3::Hasher, value: &StoredValue) {
    match value {
        StoredValue::Bool(v) => {
            hash.update(&[0, u8::from(*v)]);
        }
        StoredValue::Int(v) => {
            hash.update(&[1]);
            hash.update(&v.to_le_bytes());
        }
        StoredValue::UInt(v) => {
            hash.update(&[2]);
            hash.update(&v.to_le_bytes());
        }
        StoredValue::Float(v) => {
            hash.update(&[3]);
            hash.update(&v.to_bits().to_le_bytes());
        }
        StoredValue::Duration(v) => {
            hash.update(&[4]);
            hash.update(&v.as_nanos().to_le_bytes());
        }
        StoredValue::String(v) => {
            hash.update(&[5]);
            hash_str(hash, v);
        }
        StoredValue::Array(items) => {
            hash.update(&[6]);
            hash.update(&(items.len() as u64).to_le_bytes());
            for item in items {
                hash_stored_value(hash, item);
            }
        }
        StoredValue::Map(entries) => {
            hash.update(&[7]);
            hash.update(&(entries.len() as u64).to_le_bytes());
            for (key, entry) in entries {
                hash_str(hash, key);
                hash_stored_value(hash, entry);
            }
        }
    }
}

fn hash_event(hash: &mut blake3::Hasher, event: &ReplayEvent) {
    match event {
        ReplayEvent::Dialogue { count, digest } => {
            hash.update(&[0]);
            hash.update(&count.to_le_bytes());
            hash_str(hash, digest);
        }
        ReplayEvent::Input { kind, point, value } => {
            hash.update(&[1]);
            let kind_tag = match kind {
                InputKind::Native => 0u8,
                InputKind::Choice => 1,
                InputKind::UiResult => 2,
                InputKind::Navigation => 3,
                InputKind::Random => 4,
                InputKind::Time => 5,
            };
            hash.update(&[kind_tag]);
            hash_str(hash, &point.script);
            hash_str(hash, &point.signature);
            hash_stored_value(hash, value);
        }
    }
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
        self.events.push(ReplayEvent::Dialogue {
            count: 1,
            digest: extend_digest("", point)?,
        });
        self.destination = None;
        Ok(())
    }

    pub fn input(&mut self, kind: InputKind, point: ReplayPoint, value: StoredValue) {
        self.events.push(ReplayEvent::Input { kind, point, value });
        self.destination = None;
    }

    fn validate_playable(&self) -> Result<(), ReplayError> {
        if self.version != JOURNAL_VERSION {
            return Err(ReplayError::Version(self.version));
        }
        if !self.complete {
            return Err(ReplayError::Incomplete);
        }
        Ok(())
    }

    fn prefix_digest(&self, end: usize) -> [u8; 32] {
        debug_assert!(end <= self.events.len());
        let chain = self.events.prefix_chain_digest(end);
        let mut hash = blake3::Hasher::new();
        hash.update(b"hiraku/replay/anchor/v2\0");
        hash.update(&self.random_seed.to_le_bytes());
        hash_str(&mut hash, &self.entry_script);
        hash.update(&(end as u64).to_le_bytes());
        hash.update(&chain);
        *hash.finalize().as_bytes()
    }

    /// Legacy O(N) anchor digest (`hiraku/replay/anchor/v1\0`) retained solely as
    /// a fallback in `playback_from` so saved entry baselines created prior to
    /// rolling prefix chains remain recoverable.
    fn legacy_prefix_digest_v1(&self, end: usize) -> [u8; 32] {
        debug_assert!(end <= self.events.len());
        let mut hash = blake3::Hasher::new();
        hash.update(b"hiraku/replay/anchor/v1\0");
        hash.update(&self.random_seed.to_le_bytes());
        hash_str(&mut hash, &self.entry_script);
        hash.update(&(end as u64).to_le_bytes());
        for event in self.events.iter().take(end) {
            hash_event(&mut hash, event);
        }
        *hash.finalize().as_bytes()
    }

    #[allow(dead_code)] // Consumed by Wave 2 entry baseline capture.
    pub(crate) fn anchor(&self) -> ReplayAnchor {
        let end = self.events.len();
        ReplayAnchor {
            event_index: end as u64,
            prefix_digest: self.prefix_digest(end),
        }
    }

    /// Strict O(1) prefix-lineage verification against a live `ReplayAnchor`.
    pub(crate) fn matches_anchor(&self, anchor: &ReplayAnchor) -> bool {
        if self.validate_playable().is_err() {
            return false;
        }
        let Ok(start) = usize::try_from(anchor.event_index) else {
            return false;
        };
        start <= self.events.len() && self.prefix_digest(start) == anchor.prefix_digest
    }

    pub fn playback(&self) -> Result<ReplayCursor<'_>, ReplayError> {
        self.validate_playable()?;
        Ok(ReplayCursor::new(self, 0))
    }

    #[allow(dead_code)] // Consumed by Wave 3 local replay recovery.
    pub(crate) fn playback_from(
        &self,
        anchor: &ReplayAnchor,
    ) -> Result<ReplayCursor<'_>, ReplayError> {
        self.validate_playable()?;
        let start = usize::try_from(anchor.event_index).map_err(|_| {
            ReplayError::InvalidAnchor(format!(
                "anchor event index {} exceeds addressable journal length",
                anchor.event_index
            ))
        })?;
        if start > self.events.len() {
            return Err(ReplayError::InvalidAnchor(format!(
                "anchor event index {start} exceeds journal length {}",
                self.events.len()
            )));
        }
        if self.prefix_digest(start) != anchor.prefix_digest
            && self.legacy_prefix_digest_v1(start) != anchor.prefix_digest
        {
            return Err(ReplayError::InvalidAnchor(
                "anchor prefix digest does not match journal".into(),
            ));
        }
        Ok(ReplayCursor::new(self, start))
    }

    #[allow(dead_code)] // Consumed by Wave 3 soft-release journal reconstruction.
    pub(crate) fn verified_prefix(
        &self,
        end: usize,
        destination: Option<ReplayPoint>,
    ) -> Result<Self, ReplayError> {
        if end > self.events.len() {
            return Err(ReplayError::InvalidPrefix {
                end,
                len: self.events.len(),
            });
        }
        Ok(Self {
            version: self.version,
            entry_script: self.entry_script.clone(),
            random_seed: self.random_seed,
            events: self.events.prefix(end),
            destination,
            complete: self.complete,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ReplayCursor<'a> {
    journal: &'a ReplayJournal,
    event: usize,
    dialogue_count: u64,
    digest: String,
}

impl<'a> ReplayCursor<'a> {
    fn new(journal: &'a ReplayJournal, start: usize) -> Self {
        Self {
            journal,
            event: start,
            dialogue_count: 0,
            digest: String::new(),
        }
    }

    pub(crate) fn next_kind(&self) -> Option<&InputKind> {
        match self.journal.events.get(self.event) {
            Some(ReplayEvent::Input { kind, .. }) => Some(kind),
            _ => None,
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.event == self.journal.events.len() && self.dialogue_count == 0
    }

    #[allow(dead_code)] // Consumed by Wave 3 transactional replay recovery.
    pub(crate) fn verified_event_end(&self) -> usize {
        self.event
    }

    #[allow(dead_code)] // Consumed by Wave 3 legacy dialogue run recovery.
    pub(crate) fn is_in_legacy_dialogue_run(&self) -> bool {
        self.dialogue_count > 0
    }

    #[allow(dead_code)] // Consumed by Wave 3 legacy dialogue run checkpointing.
    pub(crate) fn next_is_legacy_dialogue_run(&self) -> bool {
        self.dialogue_count == 0
            && matches!(
                self.journal.events.get(self.event),
                Some(ReplayEvent::Dialogue { count, .. }) if *count > 1
            )
    }

    #[allow(dead_code)] // Consumed by Wave 3 legacy dialogue run recovery.
    pub(crate) fn legacy_run_start_event_index(&self) -> Option<usize> {
        self.is_in_legacy_dialogue_run().then_some(self.event)
    }

    #[allow(dead_code)] // Consumed by Wave 3 transactional replay recovery.
    pub(crate) fn progress(&self, destination: Option<ReplayPoint>) -> ReplayProgress {
        ReplayProgress::from_cursor(self, destination)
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

    pub(crate) fn peek_dialogue(
        &self,
        point: &ReplayPoint,
    ) -> Result<PendingDialogue, ReplayError> {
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
        let (next_event, next_dialogue_count, next_digest) = if next == *count {
            (self.event + 1, 0, String::new())
        } else {
            (self.event, next, candidate)
        };
        Ok(PendingDialogue {
            expected_event: self.event,
            expected_count: self.dialogue_count,
            next_event,
            next_dialogue_count,
            next_digest,
        })
    }

    pub(crate) fn commit_dialogue(&mut self, pending: PendingDialogue) {
        debug_assert_eq!(self.event, pending.expected_event);
        debug_assert_eq!(self.dialogue_count, pending.expected_count);
        if self.event == pending.expected_event && self.dialogue_count == pending.expected_count {
            self.event = pending.next_event;
            self.dialogue_count = pending.next_dialogue_count;
            self.digest = pending.next_digest;
        }
    }

    pub fn dialogue(&mut self, point: &ReplayPoint) -> Result<(), ReplayError> {
        let pending = self.peek_dialogue(point)?;
        self.commit_dialogue(pending);
        Ok(())
    }

    pub(crate) fn peek_input(
        &self,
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
        Ok(value.clone())
    }

    pub(crate) fn commit_input(&mut self) {
        debug_assert_eq!(self.dialogue_count, 0);
        debug_assert!(matches!(
            self.journal.events.get(self.event),
            Some(ReplayEvent::Input { .. })
        ));
        if self.dialogue_count == 0
            && matches!(
                self.journal.events.get(self.event),
                Some(ReplayEvent::Input { .. })
            )
        {
            self.event += 1;
        }
    }

    /// Never invokes a random generator, clock, or UI while replaying.
    pub fn input(
        &mut self,
        kind: InputKind,
        point: &ReplayPoint,
    ) -> Result<StoredValue, ReplayError> {
        let value = self.peek_input(kind, point)?;
        self.commit_input();
        Ok(value)
    }

    pub fn finish(&self, destination: &ReplayPoint) -> Result<(), ReplayError> {
        if self.event != self.journal.events.len()
            || self.dialogue_count != 0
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
