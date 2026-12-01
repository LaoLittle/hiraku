//! Navigation follows the live VM. Only settled input waits enter the trail, and
//! only explicit saves serialize it. A point holds no reference to its ancestors.
use std::sync::Arc;
use crate::script::story::{ScriptRequestId, ScriptRuntimeState};
use crate::state::{SaveGameData, SeekCursor, SeekKind};
use super::DialogueHistoryState;

#[derive(Default)]
pub(crate) struct SeekState {
    pub(crate) points: Vec<Arc<SaveGameData>>,
    pub(crate) armed: bool,
    pub(super) origin_armed: bool,
    pub(crate) forward: Option<SeekKind>,
    /// IDs are fresh even after loading the exact same VM boundary.
    pub(super) settled: Option<ScriptRequestId>,
    position: SeekCursor,
    rebind: bool,
    rebuilt_prefix: usize,
    /// Latest eligible past point for each kind. UI availability is queried every frame.
    previous_scene: Option<usize>,
    previous_choice: Option<usize>,
}

impl SeekState {
    pub(super) fn restore(&mut self, points: Vec<Arc<SaveGameData>>, cursor: SeekCursor) {
        *self = Self { rebuilt_prefix: points.len(), points, armed: cursor.armed, position: cursor,
            origin_armed: cursor.origin_armed,
            rebind: cursor.scene || cursor.choice || cursor.origin, ..Default::default() };
        let past = self.points.len().saturating_sub(usize::from(self.rebind));
        self.previous_scene = self.points[..past].iter().rposition(|p| p.seek_cursor.scene || p.seek_cursor.origin);
        self.previous_choice = self.points[..past].iter().rposition(|p| p.seek_cursor.choice || p.seek_cursor.origin);
    }

    pub(crate) fn cursor(&self, request: Option<ScriptRequestId>) -> SeekCursor {
        let at_point = self.rebind || (request.is_some() && request == self.settled);
        SeekCursor { count: self.points.len(), armed: self.armed,
            scene: at_point && self.position.scene, choice: at_point && self.position.choice,
            origin: at_point && self.position.origin, origin_armed: self.origin_armed,
            history_end: self.position.history_end }
    }

    pub(super) fn prefix(&self, count: usize) -> &[Arc<SaveGameData>] {
        &self.points[..count.min(self.points.len())]
    }

    /// Assign a new position before sharing a single VM capture with the dialogue log.
    pub(super) fn settle(&mut self, request: ScriptRequestId, choice: bool, history_end: u64) -> bool {
        self.settled = Some(request);
        if std::mem::take(&mut self.rebind) {
            // The loader reissued the saved request. Its point is already in the trail.
            return false;
        }
        self.leave_point();
        let scene = std::mem::take(&mut self.armed);
        let origin = std::mem::take(&mut self.origin_armed);
        let point = scene || choice || origin;
        self.position = SeekCursor { count: self.points.len() + usize::from(point), scene, choice,
            history_end, origin, ..Default::default() };
        if choice || (scene && self.forward == Some(SeekKind::Scene)) {
            self.forward = None;
        }
        point
    }

    pub(super) fn capture_cursor(&self) -> SeekCursor { self.position }

    pub(super) fn answered(&mut self, request: ScriptRequestId) {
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
}

impl DialogueHistoryState {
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
}
