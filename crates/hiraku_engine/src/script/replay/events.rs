use super::ReplayEvent;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    ops::Index,
    sync::{Arc, Mutex, OnceLock},
};

const FIRST_BUCKET_SHIFT: u32 = 6; // 64 slots in bucket 0
const FIRST_BUCKET_LEN: usize = 1 << FIRST_BUCKET_SHIFT;
#[cfg(target_pointer_width = "64")]
const NUM_BUCKETS: usize = 32; // up to 64 * (2^32 - 1) events
#[cfg(not(target_pointer_width = "64"))]
const NUM_BUCKETS: usize = (usize::BITS - FIRST_BUCKET_SHIFT) as usize;

#[inline]
fn bucket_location(index: usize) -> (usize, usize) {
    let shifted = (index >> FIRST_BUCKET_SHIFT) + 1;
    let bucket = (usize::BITS - 1 - shifted.leading_zeros()) as usize;
    let bucket_start = ((1usize << bucket) - 1) << FIRST_BUCKET_SHIFT;
    (bucket, index - bucket_start)
}

#[inline]
fn bucket_len(bucket: usize) -> usize {
    FIRST_BUCKET_LEN << bucket
}

fn empty_chain_digest() -> [u8; 32] {
    static DIGEST: OnceLock<[u8; 32]> = OnceLock::new();
    *DIGEST.get_or_init(|| *blake3::hash(b"hiraku/replay/chain/v1\0").as_bytes())
}

fn extend_chain_digest(prev: &[u8; 32], event: &ReplayEvent) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"hiraku/replay/chain-step/v1\0");
    hash.update(prev);
    super::hash_event(&mut hash, event);
    *hash.finalize().as_bytes()
}

struct LogEntry {
    event: Arc<ReplayEvent>,
    /// Cumulative number of `InputKind::Random` events in `0..=index`.
    random_prefix: usize,
    /// Rolling BLAKE3 chain digest covering `events[0..=index]`.
    chain_digest: [u8; 32],
}

/// Append-only, lock-free-readable segmented log.
///
/// Readers holding a `ReplayEvents { log, len, .. }` only read indices `< len`,
/// which are already initialized in immutable `OnceLock` slots before `len` is
/// published. Monotonic forward pushes append in-place in amortized O(1) without
/// copying any prefix; branching from an older prefix forks a new backing log.
struct ReplayLog {
    buckets: [OnceLock<Box<[OnceLock<LogEntry>]>>; NUM_BUCKETS],
    write_lock: Mutex<usize>,
}

impl ReplayLog {
    fn new() -> Self {
        Self {
            buckets: [const { OnceLock::new() }; NUM_BUCKETS],
            write_lock: Mutex::new(0),
        }
    }

    #[inline]
    fn entry(&self, index: usize) -> &LogEntry {
        let (bucket, offset) = bucket_location(index);
        self.buckets[bucket]
            .get()
            .expect("replay log bucket initialized for committed index")[offset]
            .get()
            .expect("replay log entry initialized for committed index")
    }

    fn write_slot(&self, index: usize, entry: LogEntry) {
        let (bucket, offset) = bucket_location(index);
        let slice = self.buckets[bucket].get_or_init(|| {
            (0..bucket_len(bucket))
                .map(|_| OnceLock::new())
                .collect::<Vec<_>>()
                .into_boxed_slice()
        });
        assert!(
            slice[offset].set(entry).is_ok(),
            "replay log slot {index} must only be written once"
        );
    }

    fn try_append(&self, expected_len: usize, entry: LogEntry) -> Result<(), LogEntry> {
        let mut committed = self
            .write_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *committed != expected_len {
            return Err(entry);
        }
        self.write_slot(expected_len, entry);
        *committed += 1;
        Ok(())
    }

    fn fork_prefix(source: &Self, prefix_len: usize, next_entry: LogEntry) -> Self {
        let forked = Self::new();
        for index in 0..prefix_len {
            let existing = source.entry(index);
            forked.write_slot(
                index,
                LogEntry {
                    event: Arc::clone(&existing.event),
                    random_prefix: existing.random_prefix,
                    chain_digest: existing.chain_digest,
                },
            );
        }
        forked.write_slot(prefix_len, next_entry);
        *forked
            .write_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = prefix_len + 1;
        forked
    }
}

#[derive(Clone, Default)]
pub struct ReplayEvents {
    log: Option<Arc<ReplayLog>>,
    len: usize,
    random_count: usize,
}

impl fmt::Debug for ReplayEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for ReplayEvents {
    fn eq(&self, other: &Self) -> bool {
        if self.len != other.len || self.random_count != other.random_count {
            return false;
        }
        if self.len == 0 {
            return true;
        }
        if let (Some(a), Some(b)) = (&self.log, &other.log)
            && Arc::ptr_eq(a, b)
        {
            return true;
        }
        self.iter().eq(other.iter())
    }
}

impl Serialize for ReplayEvents {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for ReplayEvents {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<Arc<ReplayEvent>>::deserialize(deserializer).map(Self::from_shared)
    }
}

impl ReplayEvents {
    pub(crate) fn from_shared(events: Vec<Arc<ReplayEvent>>) -> Self {
        if events.is_empty() {
            return Self::default();
        }
        let log = ReplayLog::new();
        let mut random_count = 0usize;
        let mut chain_digest = empty_chain_digest();
        let len = events.len();
        for (index, event) in events.into_iter().enumerate() {
            random_count += usize::from(is_random(&event));
            chain_digest = extend_chain_digest(&chain_digest, &event);
            log.write_slot(
                index,
                LogEntry {
                    event,
                    random_prefix: random_count,
                    chain_digest,
                },
            );
        }
        *log.write_lock
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = len;
        Self {
            log: Some(Arc::new(log)),
            len,
            random_count,
        }
    }

    #[inline]
    fn entry(&self, index: usize) -> &LogEntry {
        debug_assert!(index < self.len);
        self.log
            .as_deref()
            .expect("non-empty ReplayEvents has backing log")
            .entry(index)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, index: usize) -> Option<&ReplayEvent> {
        (index < self.len).then(|| self.entry(index).event.as_ref())
    }

    #[cfg(test)]
    fn get_shared(&self, index: usize) -> Option<&Arc<ReplayEvent>> {
        (index < self.len).then(|| &self.entry(index).event)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &ReplayEvent> + ExactSizeIterator {
        (0..self.len).map(|index| self.entry(index).event.as_ref())
    }

    pub(crate) fn iter_shared(&self) -> impl Iterator<Item = &Arc<ReplayEvent>> {
        (0..self.len).map(|index| &self.entry(index).event)
    }

    pub(crate) fn random_count(&self) -> usize {
        self.random_count
    }

    /// O(1) rolling BLAKE3 chain digest covering `events[0..end]`.
    pub(crate) fn prefix_chain_digest(&self, end: usize) -> [u8; 32] {
        debug_assert!(end <= self.len);
        if end == 0 {
            return empty_chain_digest();
        }
        self.entry(end - 1).chain_digest
    }

    pub(crate) fn prefix(&self, end: usize) -> Self {
        debug_assert!(end <= self.len);
        if end == 0 {
            return Self::default();
        }
        if end == self.len {
            return self.clone();
        }
        let random_count = self.entry(end - 1).random_prefix;
        Self {
            log: self.log.clone(),
            len: end,
            random_count,
        }
    }

    pub fn push(&mut self, event: ReplayEvent) {
        let random = usize::from(is_random(&event));
        let event = Arc::new(event);
        let prev_digest = self.prefix_chain_digest(self.len);
        let chain_digest = extend_chain_digest(&prev_digest, &event);
        let entry = LogEntry {
            event,
            random_prefix: self.random_count + random,
            chain_digest,
        };
        if self.len == 0 {
            let log = ReplayLog::new();
            log.write_slot(0, entry);
            *log.write_lock
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = 1;
            self.log = Some(Arc::new(log));
            self.len = 1;
            self.random_count = random;
            return;
        }
        let log = self
            .log
            .as_ref()
            .expect("non-empty ReplayEvents has backing log");
        if let Err(entry) = log.try_append(self.len, entry) {
            let forked = ReplayLog::fork_prefix(log, self.len, entry);
            self.log = Some(Arc::new(forked));
        }
        self.len += 1;
        self.random_count += random;
    }
}

fn is_random(event: &ReplayEvent) -> bool {
    matches!(
        event,
        ReplayEvent::Input {
            kind: super::InputKind::Random,
            ..
        }
    )
}

impl Index<usize> for ReplayEvents {
    type Output = ReplayEvent;

    fn index(&self, index: usize) -> &Self::Output {
        assert!(
            index < self.len,
            "index out of bounds: the len is {} but the index is {index}",
            self.len
        );
        self.entry(index).event.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialogue(tag: &str) -> ReplayEvent {
        ReplayEvent::Dialogue {
            count: 1,
            digest: tag.into(),
        }
    }

    fn random_event(sig: &str, value: i64) -> ReplayEvent {
        ReplayEvent::Input {
            kind: crate::script::replay::InputKind::Random,
            point: crate::script::replay::ReplayPoint {
                script: "memory://scene.hks".into(),
                signature: sig.into(),
            },
            value: crate::state::StoredValue::Int(value),
        }
    }

    #[test]
    fn snapshots_share_events_and_prefix_recomputes_random_count() {
        let mut events = ReplayEvents::default();
        events.push(dialogue("alice"));
        let snapshot = events.clone();
        assert!(Arc::ptr_eq(
            events.log.as_ref().unwrap(),
            snapshot.log.as_ref().unwrap()
        ));
        events.push(random_event("random:0,10", 4));
        // Forward push appends in-place on the shared append-only log without cloning.
        assert!(Arc::ptr_eq(
            events.log.as_ref().unwrap(),
            snapshot.log.as_ref().unwrap()
        ));
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot.random_count(), 0);
        assert_eq!(events.len(), 2);
        assert_eq!(events.random_count(), 1);
        assert!(Arc::ptr_eq(
            events.get_shared(0).unwrap(),
            snapshot.get_shared(0).unwrap()
        ));

        let full_prefix = events.prefix(events.len());
        assert!(Arc::ptr_eq(
            events.log.as_ref().unwrap(),
            full_prefix.log.as_ref().unwrap()
        ));
        assert_eq!(full_prefix.random_count(), 1);

        let trimmed = events.prefix(1);
        assert_eq!(trimmed.len(), 1);
        assert_eq!(trimmed.random_count(), 0);
        assert!(Arc::ptr_eq(
            events.log.as_ref().unwrap(),
            trimmed.log.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            events.get_shared(0).unwrap(),
            trimmed.get_shared(0).unwrap()
        ));
        assert_eq!(trimmed, snapshot);
    }

    #[test]
    fn rollback_branching_forks_cleanly_without_corrupting_other_snapshots() {
        let mut main_branch = ReplayEvents::default();
        main_branch.push(dialogue("line0"));
        main_branch.push(random_event("r0", 3));
        let fork_point = main_branch.clone();

        // Main branch continues forward on the shared backing log.
        main_branch.push(dialogue("branch_a_1"));
        main_branch.push(random_event("r_a", 7));
        assert!(Arc::ptr_eq(
            main_branch.log.as_ref().unwrap(),
            fork_point.log.as_ref().unwrap()
        ));

        // Divergent branch pushes from `fork_point` (len 2 < committed len 4) -> must fork!
        let mut alt_branch = fork_point.clone();
        alt_branch.push(dialogue("branch_b_1"));
        assert!(!Arc::ptr_eq(
            main_branch.log.as_ref().unwrap(),
            alt_branch.log.as_ref().unwrap()
        ));
        // Prefix events remain shared via Arc<ReplayEvent> and have identical chain digests.
        assert!(Arc::ptr_eq(
            main_branch.get_shared(0).unwrap(),
            alt_branch.get_shared(0).unwrap()
        ));
        assert!(Arc::ptr_eq(
            main_branch.get_shared(1).unwrap(),
            alt_branch.get_shared(1).unwrap()
        ));
        assert_eq!(
            main_branch.prefix_chain_digest(2),
            alt_branch.prefix_chain_digest(2)
        );
        // Diverged index 3 has distinct chain digests and does not affect main_branch or fork_point.
        assert_ne!(
            main_branch.prefix_chain_digest(3),
            alt_branch.prefix_chain_digest(3)
        );
        assert_eq!(main_branch.len(), 4);
        assert_eq!(main_branch.random_count(), 2);
        assert_eq!(main_branch[2], dialogue("branch_a_1"));
        assert_eq!(alt_branch.len(), 3);
        assert_eq!(alt_branch.random_count(), 1);
        assert_eq!(alt_branch[2], dialogue("branch_b_1"));
        assert_eq!(fork_point.len(), 2);
        assert_eq!(fork_point.random_count(), 1);

        // Further pushes on alt_branch stay O(1) in-place on alt_branch's own log.
        let alt_snap = alt_branch.clone();
        alt_branch.push(dialogue("branch_b_2"));
        assert!(Arc::ptr_eq(
            alt_branch.log.as_ref().unwrap(),
            alt_snap.log.as_ref().unwrap()
        ));
        assert_eq!(alt_snap.len(), 3);
        assert_eq!(alt_branch.len(), 4);
    }

    #[test]
    fn multi_bucket_push_iteration_prefix_and_serde_roundtrip() {
        let mut events = ReplayEvents::default();
        let mut snapshots = Vec::new();
        for i in 0..500usize {
            if i % 17 == 0 {
                events.push(random_event(&format!("r{i}"), i as i64));
            } else {
                events.push(dialogue(&format!("d{i}")));
            }
            if i == 0 || i == 63 || i == 64 || i == 191 || i == 192 || i == 447 || i == 448 {
                snapshots.push((i + 1, events.clone()));
            }
        }
        assert_eq!(events.len(), 500);
        // Every snapshot still shares the exact same backing log.
        for (expected_len, snap) in &snapshots {
            assert_eq!(snap.len(), *expected_len);
            assert!(Arc::ptr_eq(
                events.log.as_ref().unwrap(),
                snap.log.as_ref().unwrap()
            ));
            assert_eq!(events.prefix(*expected_len), *snap);
        }
        // DoubleEndedIterator & ExactSizeIterator match forward/reverse indexing.
        let forward: Vec<_> = events.iter().cloned().collect();
        let backward: Vec<_> = events.iter().rev().cloned().collect();
        assert_eq!(forward.len(), 500);
        assert_eq!(forward.iter().rev().cloned().collect::<Vec<_>>(), backward);
        for (idx, item) in forward.iter().enumerate() {
            assert_eq!(events.get(idx), Some(item));
            assert_eq!(&events[idx], item);
        }
        assert_eq!(events.get(500), None);

        // Serde roundtrip reproduces identical events and identical rolling prefix digests.
        let bytes = hiraku_script::hson::to_vec(&events).expect("encode 500 events");
        let restored: ReplayEvents =
            hiraku_script::hson::from_slice(&bytes).expect("decode 500 events");
        assert_eq!(restored, events);
        for end in [0, 1, 64, 192, 448, 500] {
            assert_eq!(
                restored.prefix_chain_digest(end),
                events.prefix_chain_digest(end)
            );
        }
    }

    #[test]
    fn shared_events_keep_the_plain_sequence_wire_format() {
        let mut events = ReplayEvents::default();
        events.push(ReplayEvent::Dialogue {
            count: 2,
            digest: "alice".into(),
        });
        let bytes = hiraku_script::hson::to_vec(&events).expect("encode shared events");
        let plain: Vec<ReplayEvent> =
            hiraku_script::hson::from_slice(&bytes).expect("ordinary sequence");
        assert_eq!(plain.as_slice(), &[events[0].clone()]);
        let restored: ReplayEvents =
            hiraku_script::hson::from_slice(&bytes).expect("shared sequence");
        assert_eq!(restored, events);
    }
}
