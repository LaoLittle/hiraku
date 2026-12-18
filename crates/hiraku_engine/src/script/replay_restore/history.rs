use std::sync::Arc;

use crate::{
    scene::{DialogueHistoryState, seek::MAX_SEEK_POINTS},
    script::{entry_baseline::ScriptEntryBaseline, text::RecordedText},
    state::{DialogueSnapshot, HistoryRecord, SaveGameData, SceneSnapshotData, SeekCursor},
};

/// Coherent history and seek payload produced by either exact restoration or
/// replay recovery, installed atomically by `scene/runtime_menu.rs::finish_load`.
#[derive(Clone, Debug, Default)]
pub(crate) struct PreparedHistory {
    pub(crate) entries: Vec<DialogueSnapshot>,
    pub(crate) records: Vec<HistoryRecord>,
    pub(crate) seek_points: Vec<Arc<SaveGameData>>,
    pub(crate) seek_cursor: SeekCursor,
    /// Minimum next history ID to preserve monotonic post-baseline IDs even
    /// when all pre-entry entries were evicted before recovery released.
    pub(crate) min_next_id: u64,
    /// True when rebuilt by replay recovery rather than copied from an exact save.
    pub(crate) reconstructed: bool,
}

impl PreparedHistory {
    pub(crate) fn from_exact_save(
        save: &mut SaveGameData,
        baseline: Option<&ScriptEntryBaseline>,
    ) -> Self {
        const MAX_SAFE_ID: u64 = u64::MAX - 1_000_000;
        let min_next_id = baseline
            .or(save.entry_baseline.as_deref())
            .map(|b| b.history.history_end)
            .filter(|&end| end < MAX_SAFE_ID)
            .map(|end| end.saturating_add(1))
            .unwrap_or(1)
            .max(1);
        Self {
            entries: std::mem::take(&mut save.dialogue_history),
            records: std::mem::take(&mut save.history_records),
            seek_points: std::mem::take(&mut save.seek_points),
            seek_cursor: save.seek_cursor,
            min_next_id,
            reconstructed: false,
        }
    }
}

/// Borrowed view of the original save's history and seek tables used to seed
/// anti-spoiler local recovery without mutating the source save.
pub(crate) struct SavedHistorySource<'a> {
    pub(crate) entries: &'a [DialogueSnapshot],
    pub(crate) records: &'a [HistoryRecord],
    pub(crate) seek_points: &'a [Arc<SaveGameData>],
}

impl<'a> SavedHistorySource<'a> {
    pub(crate) fn from_save(save: &'a SaveGameData) -> Self {
        Self {
            entries: &save.dialogue_history,
            records: &save.history_records,
            seek_points: &save.seek_points,
        }
    }

    pub(crate) fn empty() -> Self {
        Self {
            entries: &[],
            records: &[],
            seek_points: &[],
        }
    }
}

/// Anti-spoiler history and seek accumulator used during replay recovery.
pub(crate) struct RecoveryHistory {
    history: DialogueHistoryState,
    seek_points: Vec<Arc<SaveGameData>>,
    seek_armed: bool,
    seek_origin_armed: bool,
    min_next_id: u64,
}

impl RecoveryHistory {
    pub(crate) fn empty() -> Self {
        Self {
            history: DialogueHistoryState::default(),
            seek_points: Vec::new(),
            seek_armed: false,
            seek_origin_armed: false,
            min_next_id: 1,
        }
    }

    /// Reconstructs the provably pre-entry history and seek prefix from a
    /// validated `ScriptEntryBaseline`, restoring the frozen entry-time tail so
    /// post-entry `ContinueDialogue` appends can never leak future spoilers.
    pub(crate) fn from_baseline(
        baseline: &ScriptEntryBaseline,
        source: SavedHistorySource<'_>,
    ) -> Self {
        let history_end = baseline.history.history_end;
        let baseline_event_end = baseline.replay_start.event_index as usize;

        // 1. Retain only provably pre-entry history records with reliable,
        // strictly increasing non-zero IDs at or before the baseline watermark.
        let mut retained_entries = Vec::new();
        let mut retained_records = Vec::new();
        let reliable_history = history_end > 0
            && history_end < u64::MAX
            && source.entries.len() == source.records.len()
            && source
                .records
                .windows(2)
                .all(|pair| pair[0].id != 0 && pair[0].id < pair[1].id)
            && source.records.first().is_none_or(|first| first.id != 0);

        if reliable_history {
            for (entry, record) in source.entries.iter().zip(source.records.iter()) {
                if record.id > history_end {
                    break;
                }
                let mut entry = entry.clone();
                let mut record = record.clone();

                // Strip any checkpoint that cannot be proven to precede or match
                // the entry baseline.
                if let Some(cp) = &record.checkpoint
                    && cp
                        .replay
                        .as_ref()
                        .is_some_and(|journal| journal.events.len() > baseline_event_end)
                {
                    record.checkpoint = None;
                }

                // Restore the frozen entry-time version of the mutable tail so
                // a post-entry `ContinueDialogue` never leaks future text.
                if let Some(tail) = &baseline.history.tail
                    && record.id == tail.id
                {
                    let modified = entry != tail.entry
                        || record.speaker != tail.speaker
                        || record.text != tail.text;
                    if modified {
                        entry = tail.entry.clone();
                        record.speaker = tail.speaker.clone();
                        record.text = tail.text.clone();
                        // Remove checkpoint on a modified tail unless it is
                        // proven to belong to the entry-time state.
                        let matches_tail = record
                            .checkpoint
                            .as_deref()
                            .and_then(|cp| cp.scene.dialogue.as_ref())
                            .is_some_and(|dialogue| {
                                dialogue.text == tail.entry.text
                                    && dialogue.speaker == tail.entry.speaker
                            });
                        if !matches_tail {
                            record.checkpoint = None;
                        }
                    }
                }

                retained_entries.push(entry);
                retained_records.push(record);
            }
        }

        // 2. Retain only provably pre-entry seek points.
        let mut retained_seek_points: Vec<Arc<SaveGameData>> = Vec::new();
        if let Some(last_point_id) = baseline.seek.last_point_id {
            for point in source.seek_points {
                let id = point.seek_cursor.point_id;
                if id == 0 || id > last_point_id {
                    break;
                }
                if point.seek_cursor.history_end > history_end {
                    continue;
                }
                if point
                    .replay
                    .as_ref()
                    .is_some_and(|journal| journal.events.len() > baseline_event_end)
                {
                    continue;
                }
                retained_seek_points.push(point.clone());
            }
        } else {
            // If the baseline had no stable seek point ID, retain only points
            // whose replay prefix is proven to precede the baseline and whose
            // history watermark does not exceed the baseline watermark.
            for point in source.seek_points {
                if point.seek_cursor.point_id != 0 {
                    // Any point with a non-zero point_id was created after an
                    // empty baseline seek trail.
                    break;
                }
                let proven_pre_entry = point
                    .replay
                    .as_ref()
                    .is_some_and(|journal| journal.events.len() <= baseline_event_end)
                    && point.seek_cursor.history_end <= history_end;
                if proven_pre_entry {
                    retained_seek_points.push(point.clone());
                } else {
                    break;
                }
            }
        }

        // Enforce seek cap before rebasing.
        let excess = retained_seek_points.len().saturating_sub(MAX_SEEK_POINTS);
        if excess > 0 {
            retained_seek_points.drain(..excess);
        }

        // 3. Rebase retained seek_cursor.count fields (1-based contiguous) while
        // preserving Arc sharing between history record checkpoints and seek points.
        let mut shared_links = Vec::new();
        for (record_idx, record) in retained_records.iter_mut().enumerate() {
            if let Some(cp) = &record.checkpoint
                && let Some(point_idx) = retained_seek_points
                    .iter()
                    .position(|point| Arc::ptr_eq(point, cp))
            {
                record.checkpoint = None;
                shared_links.push((record_idx, point_idx));
            }
        }
        for (index, point) in retained_seek_points.iter_mut().enumerate() {
            let expected_count = index + 1;
            if point.seek_cursor.count != expected_count {
                Arc::make_mut(point).seek_cursor.count = expected_count;
            }
        }
        for (record_idx, point_idx) in shared_links {
            retained_records[record_idx].checkpoint = Some(retained_seek_points[point_idx].clone());
        }
        // Rebase any non-shared retained history checkpoints so their seek_cursor.count
        // never points past the retained seek trail.
        let retained_seek_len = retained_seek_points.len();
        for record in &mut retained_records {
            if let Some(cp) = &mut record.checkpoint {
                if retained_seek_points
                    .iter()
                    .any(|point| Arc::ptr_eq(point, cp))
                {
                    continue;
                }
                let target_count = if cp.seek_cursor.point_id != 0 {
                    retained_seek_points
                        .iter()
                        .filter(|point| point.seek_cursor.point_id <= cp.seek_cursor.point_id)
                        .count()
                } else {
                    cp.seek_cursor.count.min(retained_seek_len)
                };
                if cp.seek_cursor.count != target_count {
                    let cursor = &mut Arc::make_mut(cp).seek_cursor;
                    cursor.count = target_count;
                    if target_count == 0 {
                        cursor.scene = false;
                        cursor.choice = false;
                        cursor.origin = false;
                    }
                }
            }
        }

        let mut history = DialogueHistoryState::default();
        history.install_aligned(retained_entries, retained_records);
        // Ensure newly replayed utterances allocate IDs strictly after the
        // baseline watermark, even if older entries were evicted.
        let min_next_id = if history_end < u64::MAX - 1 {
            history_end.saturating_add(1).max(1)
        } else {
            1
        };
        history.set_next_id_at_least(min_next_id);

        Self {
            history,
            seek_points: retained_seek_points,
            seek_armed: baseline.seek.armed,
            seek_origin_armed: baseline.seek.origin_armed,
            min_next_id,
        }
    }

    pub(crate) fn reset_session(&mut self) {
        self.history.install_aligned(Vec::new(), Vec::new());
        self.seek_points.clear();
        self.seek_armed = false;
        self.seek_origin_armed = false;
        self.min_next_id = 1;
    }

    pub(crate) fn push_text_records(&mut self, records: Vec<RecordedText>) {
        if !records.is_empty() {
            self.history.push_pending_sources(records);
        }
    }

    pub(crate) fn publish_utterance(
        &mut self,
        scene: &mut SceneSnapshotData,
        original_speaker: &str,
        original_text: &str,
        voice: String,
        summary: Option<String>,
        new_line: bool,
    ) {
        self.history.publish_utterance(
            scene,
            original_speaker,
            original_text,
            voice,
            summary,
            new_line,
        );
    }

    pub(crate) fn continue_utterance(
        &mut self,
        scene: &mut SceneSnapshotData,
        original_text: &str,
    ) {
        self.history.continue_utterance(scene, original_text);
    }

    pub(crate) fn mark_scene(&mut self, origin: bool) {
        if origin {
            self.seek_origin_armed = true;
        } else {
            self.seek_armed = true;
        }
    }

    /// Consumes pending `markScene` / `markOrigin` flags at an intermediate
    /// settled dialogue or choice boundary, matching `SeekState::settle`.
    pub(crate) fn consume_settled_markers(&mut self) {
        self.seek_armed = false;
        self.seek_origin_armed = false;
    }

    pub(crate) fn finish(self) -> PreparedHistory {
        let history_end = self.history.records.last().map_or(0, |record| record.id);
        let point_id = self
            .seek_points
            .last()
            .map_or(0, |point| point.seek_cursor.point_id);
        let seek_cursor = SeekCursor {
            count: self.seek_points.len(),
            armed: self.seek_armed,
            origin_armed: self.seek_origin_armed,
            // Never reuse old `rebind` state for a recovered destination; let
            // `history::capture_checkpoint` settle the newly issued interaction.
            scene: false,
            choice: false,
            origin: false,
            history_end,
            point_id,
        };
        PreparedHistory {
            entries: self.history.entries,
            records: self.history.records,
            seek_points: self.seek_points,
            seek_cursor,
            min_next_id: self.min_next_id,
            reconstructed: true,
        }
    }
}
