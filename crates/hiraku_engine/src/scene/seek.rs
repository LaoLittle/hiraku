//! Navigation follows the live VM. Only settled input waits enter the trail, and
//! only explicit saves serialize it. A point holds no reference to its ancestors.
use std::sync::Arc;
use crate::script::story::{ScriptRequestId, ScriptRuntimeState};
use crate::state::{SaveGameData, SeekCursor, SeekKind};
use super::DialogueHistoryState;

/// Maximum retained scene/choice seek checkpoints in a session trail.
pub(crate) const MAX_SEEK_POINTS: usize = 64;

#[derive(Default)]
pub(crate) struct SeekState {
    pub(crate) points: Vec<Arc<SaveGameData>>,
    pub(crate) armed: bool,
    pub(crate) origin_armed: bool,
    pub(crate) forward: Option<SeekKind>,
    /// IDs are fresh even after loading the exact same VM boundary.
    pub(super) settled: Option<ScriptRequestId>,
    position: SeekCursor,
    rebind: bool,
    rebuilt_prefix: usize,
    /// Latest eligible past point for each kind. UI availability is queried every frame.
    previous_scene: Option<usize>,
    previous_choice: Option<usize>,
    next_point_id: u64,
}

impl SeekState {
    #[cfg(test)]
    pub(crate) fn restore(&mut self, points: Vec<Arc<SaveGameData>>, cursor: SeekCursor) {
        self.restore_raw(points, cursor);
        self.trim_to_cap(MAX_SEEK_POINTS);
    }

    fn restore_raw(&mut self, mut points: Vec<Arc<SaveGameData>>, mut cursor: SeekCursor) {
        const MAX_SAFE_ID: u64 = u64::MAX - 1_000_000;
        if points
            .iter()
            .any(|p| p.seek_cursor.point_id >= MAX_SAFE_ID)
            || cursor.point_id >= MAX_SAFE_ID
        {
            for (index, point) in points.iter_mut().enumerate() {
                Arc::make_mut(point).seek_cursor.point_id = (index as u64) + 1;
            }
            cursor.point_id = points.last().map_or(0, |p| p.seek_cursor.point_id);
        }
        let next_point_id = points
            .iter()
            .map(|p| p.seek_cursor.point_id)
            .max()
            .unwrap_or(0)
            .max(cursor.point_id)
            .saturating_add(1)
            .max(1);
        *self = Self { rebuilt_prefix: points.len(), points, armed: cursor.armed, position: cursor,
            origin_armed: cursor.origin_armed,
            rebind: cursor.scene || cursor.choice || cursor.origin,
            next_point_id, ..Default::default() };
        let past = self.points.len().saturating_sub(usize::from(self.rebind));
        self.previous_scene = self.points[..past].iter().rposition(|p| p.seek_cursor.scene || p.seek_cursor.origin);
        self.previous_choice = self.points[..past].iter().rposition(|p| p.seek_cursor.choice || p.seek_cursor.origin);
    }

    pub(crate) fn cursor(&self, request: Option<ScriptRequestId>) -> SeekCursor {
        let at_point = self.rebind || (request.is_some() && request == self.settled);
        let point_id = if at_point {
            self.position.point_id
        } else {
            self.points.last().map_or(0, |p| p.seek_cursor.point_id)
        };
        SeekCursor { count: self.points.len(), armed: self.armed,
            scene: at_point && self.position.scene, choice: at_point && self.position.choice,
            origin: at_point && self.position.origin, origin_armed: self.origin_armed,
            history_end: self.position.history_end, point_id }
    }

    pub(super) fn prefix(&self, count: usize) -> &[Arc<SaveGameData>] {
        &self.points[..count.min(self.points.len())]
    }

    /// Assign a new position before sharing a single VM capture with the dialogue log.
    pub(crate) fn settle(&mut self, request: ScriptRequestId, choice: bool, history_end: u64) -> bool {
        self.settled = Some(request);
        if std::mem::take(&mut self.rebind) {
            // The loader reissued the saved request. Its point is already in the trail.
            return false;
        }
        self.leave_point();
        let scene = std::mem::take(&mut self.armed);
        let origin = std::mem::take(&mut self.origin_armed);
        let point = scene || choice || origin;
        let point_id = if point {
            let id = self.next_point_id.max(1);
            self.next_point_id = id.checked_add(1).expect("seek point identifiers exhausted");
            id
        } else {
            self.points.last().map_or(0, |p| p.seek_cursor.point_id)
        };
        self.position = SeekCursor { count: self.points.len() + usize::from(point), scene, choice,
            history_end, origin, point_id, ..Default::default() };
        if choice || (scene && self.forward == Some(SeekKind::Scene)) {
            self.forward = None;
        }
        point
    }

    pub(crate) fn capture_cursor(&self) -> SeekCursor { self.position }

    pub(crate) fn answered(&mut self, request: ScriptRequestId) {
        if self.settled == Some(request) && self.position.choice {
            self.leave_point();
            self.settled = None;
            self.position.choice = false;
            self.position.origin = false;
            self.position.scene = false;
        }
    }

    fn leave_point(&mut self) {
        if self.position.scene || self.position.origin {
            self.previous_scene = self.points.len().checked_sub(1);
        }
        if self.position.choice || self.position.origin {
            self.previous_choice = self.points.len().checked_sub(1);
        }
    }

    fn listed(&self, point: &SaveGameData) -> bool {
        let cursor = point.seek_cursor;
        cursor.scene || (cursor.origin && cursor.count > self.rebuilt_prefix)
            || (cursor.choice && !(self.position.choice && cursor.count == self.points.len()))
    }

    pub(super) fn scene_rows(&self, rollback: bool) -> crate::state::StoredValue {
        use crate::state::StoredValue as V;
        V::Array(self.points.iter().filter(|point| self.listed(point)).map(|p| {
            V::Map(std::collections::BTreeMap::from([
                ("id".into(), V::Int(p.seek_cursor.count as i64)),
                ("titles".into(), V::Array(p.scene.scene_titles.iter().cloned().map(V::String).collect())),
                ("canRollback".into(), V::Bool(rollback && self.is_past(p))),
            ]))
        }).collect())
    }

    fn is_past(&self, point: &SaveGameData) -> bool {
        point.seek_cursor.count < self.points.len()
            || !(self.position.scene || self.position.origin || self.position.choice)
    }

    pub(super) fn previous(&self, kind: SeekKind) -> Option<&Arc<SaveGameData>> {
        let index = match kind { SeekKind::Scene => self.previous_scene, SeekKind::Choice => self.previous_choice };
        self.points.get(index?)
    }

    pub(super) fn available(&self, runtime: &ScriptRuntimeState,
        scene: &crate::state::SceneSnapshot, settings: &crate::storage::UserSettings) -> [bool; 4] {
        let mode = &scene.input_mode;
        if !mode.enabled || self.forward.is_some() || runtime.restore_pending || self.settled.is_none()
            || runtime.composition.active() || self.settled != runtime.pending_request()
            || !runtime.story().is_some_and(|story| story.at_snapshot_boundary()) {
            return [false; 4];
        }
        let next = mode.permissions.fast_forward && mode.permissions.advance && !self.position.choice
            && Self::read_permits(scene, settings);
        [mode.permissions.rollback && self.previous(SeekKind::Scene).is_some(),
         mode.permissions.rollback && self.previous(SeekKind::Choice).is_some(), next, next]
    }

    pub(super) fn read_permits(scene: &crate::state::SceneSnapshot, settings: &crate::storage::UserSettings) -> bool {
        settings.reading.skip_unread || scene.reading.is_none_or(|page| page.previously_read)
    }

    pub(super) fn trim_to_cap(&mut self, max_points: usize) -> usize {
        let discard = self.points.len().saturating_sub(max_points);
        if discard == 0 {
            return 0;
        }
        self.points.drain(..discard);
        for (index, point) in self.points.iter_mut().enumerate() {
            Arc::make_mut(point).seek_cursor.count = index + 1;
        }
        self.rebuilt_prefix = self.rebuilt_prefix.saturating_sub(discard);
        self.previous_scene = self.previous_scene.and_then(|idx| idx.checked_sub(discard));
        self.previous_choice = self.previous_choice.and_then(|idx| idx.checked_sub(discard));
        self.position.count = self.points.len();
        discard
    }
}

impl DialogueHistoryState {
    pub(super) fn restore_seek(&mut self, points: Vec<Arc<SaveGameData>>, cursor: SeekCursor) {
        self.seek.restore_raw(points, cursor);
        self.trim_seek_points();
    }

    pub(crate) fn push_seek_point(&mut self, save: Arc<SaveGameData>) {
        self.seek.points.push(save);
        self.trim_seek_points();
    }

    fn trim_seek_points(&mut self) {
        let discard = self.seek.points.len().saturating_sub(MAX_SEEK_POINTS);
        if discard == 0 {
            return;
        }
        // Detach history records sharing an Arc with retained seek points so
        // rebasing mutates in place (when unshared) and preserves Arc sharing.
        let mut shared_links = Vec::new();
        for (record_idx, record) in self.records.iter_mut().enumerate() {
            if let Some(cp) = &record.checkpoint
                && let Some(rel_idx) = self.seek.points[discard..]
                    .iter()
                    .position(|point| Arc::ptr_eq(point, cp))
            {
                record.checkpoint = None;
                shared_links.push((record_idx, rel_idx));
            }
        }
        self.seek.trim_to_cap(MAX_SEEK_POINTS);
        for (record_idx, point_idx) in shared_links {
            self.records[record_idx].checkpoint = Some(self.seek.points[point_idx].clone());
        }
        for record in &mut self.records {
            if let Some(cp) = &mut record.checkpoint {
                if self.seek.points.iter().any(|point| Arc::ptr_eq(point, cp)) {
                    continue;
                }
                let cursor = &mut Arc::make_mut(cp).seek_cursor;
                if cursor.count <= discard {
                    cursor.count = 0;
                    cursor.scene = false;
                    cursor.choice = false;
                    cursor.origin = false;
                } else {
                    cursor.count -= discard;
                }
            }
        }
    }

    pub(super) fn previous_save(&self, kind: SeekKind) -> Option<SaveGameData> {
        Some(self.point_save(self.seek.previous(kind)?))
    }

    pub(super) fn listed_save(&self, id: usize) -> Option<SaveGameData> {
        let point = self.seek.points.get(id.checked_sub(1)?)?;
        (self.seek.listed(point) && self.seek.is_past(point)).then(|| self.point_save(point))
    }

    fn point_save(&self, point: &SaveGameData) -> SaveGameData {
        let mut save = point.clone();
        save.seek_points = self.seek.prefix(point.seek_cursor.count).to_vec();
        // History is independently bounded. Only carry still-retained entries from
        // this point's past, never entries from the branch being abandoned.
        let end = self.records.partition_point(|r| r.id <= point.seek_cursor.history_end);
        save.dialogue_history = self.entries[..end].to_vec();
        save.history_records = self.records[..end].to_vec();
        // Restoring an automatically traversed point always lands at rest.
        save.scene.input_mode.fast_forward = false;
        save.scene.input_mode.auto = false;
        save
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrive(state: &mut SeekState, request: u64, choice: bool) {
        if state.settle(ScriptRequestId(request), choice, request) {
            state.points.push(Arc::new(SaveGameData {
                seek_cursor: state.capture_cursor(), ..Default::default()
            }));
        }
    }

    #[test]
    fn authoring_markers_are_ordered_story_effects_and_do_not_block() {
        use crate::script::capabilities::StoryEffect;
        use crate::script::story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode};
        let code = compile_story_bytecode("scene.hks", r#"
            story.sceneTitles(["Start", "始"])
            story.markOrigin()
            story.markScene()
            "The page"
        "#).unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(
            StoryEffect::SceneTitles(titles))) if titles == ["Start", "始"]));
        for origin in [true, false] {
            assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(
                StoryEffect::MarkScene { origin: marked })) if origin == marked));
        }
        while !matches!(story.step().unwrap().unwrap(), StoryRuntimeEvent::Wait(_)) {}
    }

    #[test]
    fn origin_is_backward_only_and_seek_follows_each_distinct_kind() {
        let mut seek = SeekState { origin_armed: true, forward: Some(SeekKind::Scene), ..Default::default() };
        arrive(&mut seek, 1, false);
        assert_eq!(seek.forward, Some(SeekKind::Scene));
        assert!(seek.previous(SeekKind::Scene).is_none());
        arrive(&mut seek, 2, false);
        assert_eq!(seek.previous(SeekKind::Choice).unwrap().seek_cursor.count, 1);
        seek.armed = true;
        arrive(&mut seek, 3, false);
        assert_eq!(seek.forward, None);
        seek.forward = Some(SeekKind::Choice);
        seek.armed = true;
        arrive(&mut seek, 4, false);
        assert_eq!(seek.forward, Some(SeekKind::Choice));
        arrive(&mut seek, 5, true);
        assert_eq!(seek.forward, None);
        assert_eq!(seek.previous(SeekKind::Scene).unwrap().seek_cursor.count, 3);
        assert_eq!(seek.previous(SeekKind::Choice).unwrap().seek_cursor.count, 1);
        seek.answered(ScriptRequestId(5));
        arrive(&mut seek, 6, false);
        assert_eq!(seek.previous(SeekKind::Choice).unwrap().seek_cursor.count, 4);
    }

    #[test]
    fn loading_a_shorter_slot_discards_scene_and_choice_targets_from_the_future() {
        let mut seek = SeekState { armed: true, ..Default::default() };
        arrive(&mut seek, 1, false);
        let early = seek.points.clone();
        let cursor = seek.cursor(Some(ScriptRequestId(1)));
        arrive(&mut seek, 2, true);
        seek.answered(ScriptRequestId(2));
        seek.armed = true;
        arrive(&mut seek, 3, false);
        seek.restore(early, cursor);
        arrive(&mut seek, 4, false);
        assert_eq!(seek.points.len(), 1);
        assert!(seek.previous(SeekKind::Choice).is_none());
        assert!(seek.previous(SeekKind::Scene).is_none());
        arrive(&mut seek, 5, false);
        assert_eq!(seek.previous(SeekKind::Scene).unwrap().seek_cursor.count, 1);
    }

    #[test]
    fn seek_points_cap_evicts_oldest_and_keeps_cursors_history_and_navigation_aligned() {
        let mut history = DialogueHistoryState::default();
        let total = MAX_SEEK_POINTS + 15;
        let mut shared_scene_req = None;
        for step in 1..=(total as u64) {
            let is_choice = step % 2 == 1;
            if !is_choice {
                history.push(crate::state::DialogueSnapshot {
                    speaker: "alice".into(),
                    text: format!("line {step}"),
                    ..Default::default()
                });
                history.seek.armed = true;
                shared_scene_req = Some(step);
            }
            let history_end = history.records.last().map_or(0, |r| r.id);
            let point = history
                .seek
                .settle(ScriptRequestId(step), is_choice, history_end);
            assert!(point);
            let mut save = SaveGameData {
                resume_script: format!("scene_{step}.hks"),
                seek_cursor: history.seek.capture_cursor(),
                ..Default::default()
            };
            save.scene.scene_titles = vec![format!("Scene {step}")].into();
            let save = Arc::new(save);
            if !is_choice && let Some(record) = history.records.last_mut() {
                record.checkpoint = Some(save.clone());
            }
            history.push_seek_point(save);
            if is_choice {
                history.seek.answered(ScriptRequestId(step));
            }
        }
        assert!(shared_scene_req.is_some());
        assert_eq!(history.seek.points.len(), MAX_SEEK_POINTS);
        for (index, point) in history.seek.points.iter().enumerate() {
            assert_eq!(
                point.seek_cursor.count,
                index + 1,
                "retained point {index} must stay 1-based contiguous"
            );
        }
        // Latest scene point (step = total - 1, since total is odd) stays Arc-shared with its history record.
        let latest_scene_point = &history.seek.points[MAX_SEEK_POINTS - 2];
        let latest_record_cp = history
            .records
            .last()
            .and_then(|r| r.checkpoint.as_ref())
            .expect("latest record checkpoint");
        assert!(Arc::ptr_eq(latest_scene_point, latest_record_cp));
        assert_eq!(latest_record_cp.seek_cursor.count, MAX_SEEK_POINTS - 1);

        // Previous scene & choice queries still resolve valid past points.
        let prev_scene = history.previous_save(SeekKind::Scene).expect("previous scene");
        assert_eq!(prev_scene.seek_cursor.count, prev_scene.seek_points.len());
        assert_eq!(prev_scene.seek_cursor.count, MAX_SEEK_POINTS - 1);
        let prev_choice = history.previous_save(SeekKind::Choice).expect("previous choice");
        assert_eq!(prev_choice.seek_cursor.count, prev_choice.seek_points.len());
        assert_eq!(prev_choice.seek_cursor.count, MAX_SEEK_POINTS);

        // Listed save and history rollback both produce valid save prefixes.
        let listed = history.listed_save(1).expect("oldest retained point");
        assert_eq!(listed.seek_cursor.count, 1);
        assert_eq!(listed.seek_points.len(), 1);
        let earliest_record_id = history.records[0].id;
        let rolled = history.rollback_save(earliest_record_id).expect("rollback earliest");
        assert_eq!(rolled.seek_cursor.count, rolled.seek_points.len());

        // Full save encode/decode validation passes after eviction.
        let mut full = SaveGameData {
            resume_script: "final.hks".into(),
            ..Default::default()
        };
        let (entries, records) = history.save_window();
        full.dialogue_history = entries.to_vec();
        full.history_records = records.to_vec();
        full.seek_cursor = history.seek.cursor(Some(ScriptRequestId(total as u64)));
        full.seek_points = history.seek.points.clone();
        let encoded = crate::storage::encode_save_data(&full);
        let decoded = crate::storage::decode_save_data(&encoded).expect("decoded after eviction");
        assert_eq!(decoded.seek_points.len(), MAX_SEEK_POINTS);
    }

    #[test]
    fn restoring_oversized_legacy_seek_trail_trims_and_rebases_cursors_and_history() {
        let total = MAX_SEEK_POINTS + 20;
        let mut legacy_entries = Vec::new();
        let mut legacy_records = Vec::new();
        let mut legacy_points = Vec::new();
        for step in 1..=total {
            let is_choice = step % 2 == 1;
            let history_end = if !is_choice {
                let id = (legacy_records.len() + 1) as u64;
                legacy_entries.push(crate::state::DialogueSnapshot {
                    speaker: "alice".into(),
                    text: format!("legacy {step}"),
                    ..Default::default()
                });
                id
            } else {
                legacy_records.last().map_or(0, |r: &crate::state::HistoryRecord| r.id)
            };
            let cursor = SeekCursor {
                count: step,
                scene: !is_choice,
                choice: is_choice,
                history_end,
                ..Default::default()
            };
            let cp = Arc::new(SaveGameData {
                resume_script: format!("legacy_{step}.hks"),
                seek_cursor: cursor,
                ..Default::default()
            });
            if !is_choice {
                legacy_records.push(crate::state::HistoryRecord {
                    id: history_end,
                    speaker: None,
                    checkpoint: Some(cp.clone()),
                    text: Vec::new(),
                });
            }
            legacy_points.push(cp);
        }
        let legacy_cursor = legacy_points.last().unwrap().seek_cursor;
        let legacy_save = SaveGameData {
            resume_script: "legacy_final.hks".into(),
            dialogue_history: legacy_entries,
            history_records: legacy_records,
            seek_points: legacy_points.clone(),
            seek_cursor: legacy_cursor,
            ..Default::default()
        };
        let encoded = crate::storage::encode_save_data(&legacy_save);
        let decoded = crate::storage::decode_save_data(&encoded)
            .expect("legacy v51 save with >MAX_SEEK_POINTS must decode");
        assert_eq!(decoded.seek_points.len(), total);

        // Restoring into DialogueHistoryState trims to MAX_SEEK_POINTS and rebases history records.
        let mut history = DialogueHistoryState::default();
        history.restore(decoded.dialogue_history);
        history.restore_records(decoded.history_records);
        history.restore_seek(decoded.seek_points, decoded.seek_cursor);

        assert_eq!(history.seek.points.len(), MAX_SEEK_POINTS);
        for (index, point) in history.seek.points.iter().enumerate() {
            assert_eq!(point.seek_cursor.count, index + 1);
        }
        // Retained scene record stays Arc-shared with its seek point and rebased.
        let last_record_cp = history.records.last().unwrap().checkpoint.as_ref().unwrap();
        assert!(Arc::ptr_eq(&history.seek.points[MAX_SEEK_POINTS - 1], last_record_cp));
        assert_eq!(last_record_cp.seek_cursor.count, MAX_SEEK_POINTS);
        // Evicted history record was rebased to count=0 so rollback stays valid.
        let first_record_cp = history.records[0].checkpoint.as_ref().unwrap();
        assert_eq!(first_record_cp.seek_cursor.count, 0);
        assert!(!first_record_cp.seek_cursor.scene);
        let rolled = history.rollback_save(history.records[0].id).expect("rollback evicted");
        assert_eq!(rolled.seek_cursor.count, 0);
        assert!(rolled.seek_points.is_empty());

        // Immediate re-save (without pushing another seek point) encodes compactly and validates!
        let code = crate::script::story::compile_story_bytecode("resaved.hks", "\"Done\"").unwrap();
        let mut story = crate::script::story::StoryRuntime::new(code).unwrap();
        while !matches!(
            story.step().unwrap(),
            Some(crate::script::story::StoryRuntimeEvent::Wait(_))
        ) {}
        let mut resaved = SaveGameData {
            resume_script: "resaved.hks".into(),
            vm_snapshot: Some(story.snapshot().unwrap()),
            ..Default::default()
        };
        let (entries, records) = history.save_window();
        resaved.dialogue_history = entries.to_vec();
        resaved.history_records = records.to_vec();
        resaved.seek_cursor = history.seek.cursor(None);
        resaved.seek_points = history.seek.points.clone();
        let reencoded = crate::storage::encode_save_data(&resaved);
        let redecoded = crate::storage::decode_save_data(&reencoded)
            .expect("re-saved trimmed legacy trail must decode");
        assert_eq!(redecoded.seek_points.len(), MAX_SEEK_POINTS);
        assert_eq!(redecoded.seek_cursor.count, MAX_SEEK_POINTS);

        // Direct SeekState::restore also enforces MAX_SEEK_POINTS.
        let mut seek = SeekState::default();
        seek.restore(legacy_points, legacy_cursor);
        assert_eq!(seek.points.len(), MAX_SEEK_POINTS);
        assert_eq!(seek.cursor(None).count, MAX_SEEK_POINTS);
    }
}
