pub(crate) use super::playback::SKIP_BASE_DELAY_SECS;
use crate::scene::{AnimationState, DialogueSnapshot, PendingMovieWaits, PointerButton, SceneChoiceState, SceneSharedState, ScreenUiState, ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, TextEffectSnapshot, UiFonts, UiStyle, UserSettings, VoiceState, complete_missing_animation, ui_text_font};
use bevy::prelude::*;

#[derive(Resource, Default)]
pub(crate) struct DialogueState {
    pub(crate) fast_forward_enabled: bool,
    pub(crate) fast_forward_held: bool,
    /// Physical hold state can outlive the temporary suspension at a choice.
    pub(super) hold_down: bool,
    pub(super) choice_held: bool,
    pub(crate) fast_forward_elapsed: f32,
    pub(crate) auto_enabled: bool,
    pub(crate) auto_elapsed: f32,
    /// A voice-completion wait replaces the text timeout; it does not precede it.
    pub(super) auto_waiting_voice: bool,
    pub(crate) waiting: Option<PendingDialogueAdvance>,
    pub(crate) span_entities: Vec<Entity>,
    pub(crate) reveal: Option<DialogueRevealState>,
    /// Display-character offset of the independently paced utterance in a retained page.
    pub(super) utterance_start: u64,
    pub(super) reveal_waits: Vec<(ScriptRequestId, u64)>,
    pub(crate) effect: DialogueTextEffect,
    pub(crate) speech: super::speech::DialogueSpeech,
    pub(crate) keep_on_advance: bool,
}

impl DialogueState {
    /// None means the current page is already complete (including instant or empty pages).
    pub(super) fn partial_reveal(&self) -> Option<u64> {
        self.reveal.as_ref().filter(|r| r.next_index < r.total_chars).map(|r| r.next_index as u64)
    }

    pub(super) fn await_reveal(&mut self, request: ScriptRequestId, count: u64, commands: &mut Commands) {
        let target = self.utterance_start.saturating_add(count);
        if count != 0 && self.partial_reveal().is_some_and(|visible| visible < target) {
            self.reveal_waits.push((request, target));
        } else {
            commands.write_message(ScriptResponseMessage { request, response: ScriptResponse::Continue });
        }
    }

    pub(super) fn release_reveal_waits(&mut self, partial: Option<u64>, mut emit: impl FnMut(ScriptResponseMessage)) {
        self.reveal_waits.retain(|&(request, count)| {
            if partial.is_some_and(|visible| visible < count) { return true; }
            emit(ScriptResponseMessage { request, response: ScriptResponse::Continue });
            false
        });
    }

    pub(super) fn apply_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        if self.fast_forward_enabled != mode.fast_forward {
            self.fast_forward_elapsed = 0.0;
        }
        if self.auto_enabled != mode.auto {
            self.auto_elapsed = 0.0;
            self.auto_waiting_voice = false;
        }
        self.fast_forward_enabled = mode.fast_forward;
        self.auto_enabled = mode.auto;
        if !mode.enabled || !mode.permissions.fast_forward {
            self.fast_forward_held = false;
            self.fast_forward_elapsed = 0.0;
        }
    }

    pub(super) fn select_fast_forward(
        &mut self,
        mode: &mut crate::input::policy::InputMode,
        enabled: bool,
    ) {
        if enabled && self.fast_forward_held {
            return;
        }
        mode.fast_forward = enabled;
        if enabled {
            mode.auto = false;
        }
        mode.clamp_playback();
        self.apply_input_mode(mode);
        self.fast_forward_elapsed = 0.0;
    }

    pub(super) fn select_auto(
        &mut self,
        mode: &mut crate::input::policy::InputMode,
        enabled: bool,
    ) {
        mode.auto = enabled;
        if enabled {
            mode.fast_forward = false;
        }
        mode.clamp_playback();
        self.apply_input_mode(mode);
        self.auto_elapsed = 0.0;
    }
}

#[cfg(test)]
mod playback_control_tests {
    use super::DialogueState;

    #[test]
    fn cancelling_latched_fast_forward_preserves_hold_and_enforces_mutual_exclusion() {
        let mut state = DialogueState {
            fast_forward_enabled: true,
            fast_forward_held: true,
            fast_forward_elapsed: 0.5,
            ..Default::default()
        };
        let mut mode = crate::input::policy::InputMode {
            fast_forward: true,
            ..Default::default()
        };
        state.select_fast_forward(&mut mode, false);
        assert!(!state.fast_forward_enabled);
        assert!(state.fast_forward_held, "clearing latched skip does not interrupt hold");
        assert_eq!(state.fast_forward_elapsed, 0.0);
        assert!(!mode.fast_forward);

        // Mutual exclusion: latched skip cannot turn on while hold is active.
        state.select_fast_forward(&mut mode, true);
        assert!(!state.fast_forward_enabled);
        assert!(!mode.fast_forward);

        state.fast_forward_held = false;
        mode.auto = true;
        state.select_fast_forward(&mut mode, true);
        assert!(state.fast_forward_enabled);
        assert!(!state.auto_enabled);
        assert!(!mode.auto);
        mode.auto = true;
        state.apply_input_mode(&mode);
        assert!(state.fast_forward_enabled && state.auto_enabled);
        mode.enabled = false;
        mode.clamp_playback();
        state.fast_forward_held = true;
        state.apply_input_mode(&mode);
        assert!(!state.fast_forward_enabled && !state.auto_enabled);
        assert!(!state.fast_forward_held);
    }
}

#[derive(Resource)]
pub struct DialogueHistoryState {
    pub entries: Vec<DialogueSnapshot>,
    /// Maximum retained dialogue entries; zero disables history recording.
    pub max_entries: usize,
    pub records: Vec<crate::state::HistoryRecord>,
    pub(crate) seek: super::seek::SeekState,
    next_id: u64,
    pub(crate) pending_sources: Vec<crate::script::text::RecordedText>,
    /// Story text arrives in the original language; it is presented in this one.
    pub(crate) localization: crate::localization::Localization,
}

impl Default for DialogueHistoryState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            max_entries: 128,
            records: Vec::new(),
            seek: Default::default(),
            next_id: 1,
            pending_sources: Vec::new(),
            localization: Default::default(),
        }
    }
}

impl DialogueHistoryState {
    pub fn save_window(&self) -> (&[DialogueSnapshot], &[crate::state::HistoryRecord]) {
        let count = self.entries.len().min(self.max_entries);
        (
            &self.entries[self.entries.len() - count..],
            &self.records[self.records.len().saturating_sub(count)..],
        )
    }

    pub(super) fn restore(&mut self, mut entries: Vec<DialogueSnapshot>) {
        let discard = entries.len().saturating_sub(self.max_entries);
        entries.drain(..discard);
        self.entries = entries;
        self.records.clear();
        self.seek = Default::default();
        self.pending_sources.clear();
        for _ in 0..self.entries.len() {
            self.push_record();
        }
    }
    fn push_record(&mut self) {
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("history identifiers exhausted");
        self.records.push(crate::state::HistoryRecord {
            id,
            checkpoint: None,
            text: Vec::new(),
            speaker: None,
        });
    }
    pub(super) fn record_text(&mut self, rendered: &str) {
        let source = self
            .pending_sources
            .iter()
            .position(|record| record.rendered == rendered && record.text.source != rendered)
            .or_else(|| {
                self.pending_sources
                    .iter()
                    .position(|record| record.rendered == rendered)
            });
        let mut text = match source {
            Some(index) => {
                self.pending_sources
                    .drain(..=index)
                    .last()
                    .expect("matched text source")
                    .text
            }
            None => hiraku_text::template::LocalizableText {
                key: None,
                source: rendered.into(),
                context: Default::default(),
            },
        };
        if let Some(previous) = self
            .records
            .iter()
            .rev()
            .flat_map(|record| record.text.iter().rev())
            .next()
            && previous.context == text.context
        {
            text.context = previous.context.clone();
        }
        if let Some(record) = self.records.last_mut() {
            record.text.push(text);
        }
    }
    /// Re-renders retained utterances from their frozen records in another
    /// language. Entries recorded without sources (old saves) keep their text.
    /// Returns the previous and new text of the latest entry.
    pub(crate) fn rerender(&mut self, localization: &crate::localization::Localization) -> Option<(String, String)> {
        if self.records.len() != self.entries.len() {
            return None;
        }
        let mut latest = None;
        for (entry, record) in self.entries.iter_mut().zip(&self.records) {
            if let Some(speaker) = &record.speaker {
                entry.speaker = crate::script::text::render_text(speaker, localization)
                    .unwrap_or_else(|_| speaker.source.clone());
            }
            if record.text.is_empty() {
                continue;
            }
            let mut text = String::new();
            for part in &record.text {
                match crate::script::text::render_text(part, localization) {
                    Ok(rendered) => text.push_str(&rendered),
                    Err(_) => text.push_str(&part.source),
                }
            }
            latest = Some((std::mem::replace(&mut entry.text, text.clone()), text));
        }
        latest.filter(|_| self.records.last().is_some_and(|record| !record.text.is_empty()))
    }

    /// Synchronizes `scene.dialogue` with re-rendered `self.entries`.
    /// Uses `scene.dialogue_page_lines` when available (covering single utterances,
    /// `sayLine`-accumulated pages, and rollback/seek checkpoints captured before
    /// an in-session language switch), falling back to `previous_latest` / legacy
    /// checkpoint text matching for saves that predate `dialogue_page_lines`.
    pub(crate) fn sync_dialogue_page(
        &self,
        scene: &mut crate::state::SceneSnapshot,
        previous_latest: Option<&str>,
        history_end: u64,
    ) {
        if self.records.len() != self.entries.len() {
            return;
        }
        let Some(last_record) = self.records.last() else {
            return;
        };
        if last_record.text.is_empty() {
            return;
        }
        let Some(dialogue) = scene.dialogue.as_ref() else {
            return;
        };
        if dialogue.text.is_empty() {
            return;
        }
        let lines = scene.dialogue_page_lines as usize;
        if lines > 0 {
            if history_end != 0 && last_record.id != history_end {
                return;
            }
            if lines <= self.entries.len()
                && self.records[self.records.len() - lines..]
                    .iter()
                    .all(|record| !record.text.is_empty())
            {
                let start = self.entries.len() - lines;
                let joined = if lines == 1 {
                    self.entries[start].text.clone()
                } else {
                    self.entries[start..]
                        .iter()
                        .map(|entry| entry.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let speaker = self
                    .entries
                    .last()
                    .expect("non-empty history entries")
                    .speaker
                    .clone();
                if let Some(dialogue) = scene.dialogue.as_mut() {
                    dialogue.text = joined;
                    dialogue.speaker = speaker;
                }
            }
            return;
        }
        let matches_legacy = previous_latest.is_some_and(|previous| dialogue.text == previous)
            || (history_end != 0
                && last_record.id == history_end
                && last_record
                    .checkpoint
                    .as_deref()
                    .and_then(|checkpoint| checkpoint.scene.dialogue.as_ref())
                    .is_some_and(|saved| {
                        saved.text == dialogue.text && !saved.text.contains('\n')
                    }));
        if matches_legacy
            && let Some(entry) = self.entries.last()
            && let Some(dialogue) = scene.dialogue.as_mut()
        {
            dialogue.text.clone_from(&entry.text);
            dialogue.speaker.clone_from(&entry.speaker);
        }
    }
    pub(super) fn restore_records(&mut self, records: Vec<crate::state::HistoryRecord>) {
        const MAX_SAFE_ID: u64 = u64::MAX - 1_000_000;
        if records.len() >= self.entries.len() {
            self.records = records
                .into_iter()
                .rev()
                .take(self.entries.len())
                .collect::<Vec<_>>();
            self.records.reverse();
            if self.records.iter().any(|record| record.id >= MAX_SAFE_ID) {
                for (index, record) in self.records.iter_mut().enumerate() {
                    record.id = (index as u64) + 1;
                }
                self.next_id = (self.records.len() as u64) + 1;
            } else {
                self.next_id = self
                    .records
                    .iter()
                    .map(|record| record.id)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1)
                    .max(self.next_id);
            }
        }
    }
    pub(super) fn rollback_save(
        &self,
        id: u64,
    ) -> Result<crate::state::SaveGameData, crate::storage::StorageError> {
        if self.records.len() != self.entries.len() {
            return Err(crate::storage::StorageError::InvalidSave(
                "history checkpoint and dialogue tables do not match".into(),
            ));
        }
        let index = self
            .records
            .iter()
            .position(|record| record.id == id)
            .ok_or_else(|| {
                crate::storage::StorageError::InvalidSave(
                    "history entry is no longer retained".into(),
                )
            })?;
        let checkpoint = self.records[index].checkpoint.as_ref().ok_or_else(|| {
            crate::storage::StorageError::InvalidSave(
                "history entry has no restorable checkpoint".into(),
            )
        })?;
        let mut save = (**checkpoint).clone();
        save.seek_points = self.seek.prefix(save.seek_cursor.count).to_vec();
        save.dialogue_history = self.entries[..=index].to_vec();
        save.history_records = self.records[..=index].to_vec();
        Ok(save)
    }
    #[cfg(test)]
    pub(crate) fn push(&mut self, entry: DialogueSnapshot) {
        let (original, speaker) = (entry.text.clone(), entry.speaker.clone());
        self.push_presented(entry, &original, &speaker);
    }

    /// Records `entry` (already presented) whose story text and speaker were
    /// `original` and `speaker`.
    pub(crate) fn push_presented(&mut self, entry: DialogueSnapshot, original: &str, speaker: &str) {
        if self.max_entries == 0 {
            self.entries.clear();
            self.records.clear();
            return;
        }
        let discard = (self.entries.len() + 1).saturating_sub(self.max_entries);
        self.entries.drain(..discard);
        self.records.drain(..discard.min(self.records.len()));
        self.entries.push(entry);
        self.push_record();
        // The speaker was evaluated before the line; keep its record before
        // `record_text` consumes everything up to the line's own record.
        let speaker = (!speaker.is_empty()).then(|| self.pending_sources.iter().rev()
            .find(|record| record.rendered == speaker && record.text.key.is_some())
            .map(|record| record.text.clone())).flatten();
        if let Some(record) = self.records.last_mut() {
            record.speaker = speaker;
        }
        self.record_text(original);
    }

    pub(crate) fn push_pending_sources(
        &mut self,
        sources: impl IntoIterator<Item = crate::script::text::RecordedText>,
    ) {
        self.pending_sources.extend(sources);
        let discard = self.pending_sources.len().saturating_sub(64);
        self.pending_sources.drain(..discard);
    }

    /// Logical utterance publication shared by live ECS dispatch and replay recovery.
    /// Returns `(presented_speaker, byte_offset_in_page)`.
    pub(crate) fn publish_utterance(
        &mut self,
        scene: &mut crate::state::SceneSnapshotData,
        original_speaker: &str,
        original_text: &str,
        voice: String,
        summary: Option<String>,
        new_line: bool,
    ) -> (String, usize) {
        let speaker = self.present(original_speaker);
        let text = self.present(original_text);
        let utterance = DialogueSnapshot {
            speaker: speaker.clone(),
            text,
            voice,
            summary,
        };
        self.push_presented(utterance.clone(), original_text, original_speaker);
        let page = scene.dialogue.get_or_insert_with(Default::default);
        let start = page.publish(utterance, new_line);
        scene.dialogue_page_lines = if self.max_entries == 0 {
            0
        } else if start == 0 {
            1
        } else if scene.dialogue_page_lines > 0 {
            scene.dialogue_page_lines.saturating_add(1)
        } else {
            0
        };
        (speaker, start)
    }

    /// Logical dialogue continuation shared by live ECS dispatch and replay recovery.
    /// Returns `(presented_text, started_new_buffer)`.
    pub(crate) fn continue_utterance(
        &mut self,
        scene: &mut crate::state::SceneSnapshotData,
        original_text: &str,
    ) -> (String, bool) {
        let text = self.present(original_text);
        if scene.dialogue.is_none() {
            let snapshot = DialogueSnapshot {
                speaker: String::new(),
                text: text.clone(),
                voice: String::new(),
                summary: None,
            };
            scene.dialogue = Some(snapshot.clone());
            scene.dialogue_page_lines = u32::from(self.max_entries > 0);
            self.push_presented(snapshot, original_text, "");
            (text, true)
        } else {
            self.record_text(original_text);
            if let Some(dialogue) = scene.dialogue.as_mut() {
                dialogue.text.push_str(&text);
            }
            if let Some(last) = self.entries.last_mut() {
                last.text.push_str(&text);
            }
            (text, false)
        }
    }

    pub(crate) fn clear_dialogue_page(scene: &mut crate::state::SceneSnapshotData) {
        if let Some(dialogue) = scene.dialogue.as_mut() {
            dialogue.clear();
        }
        scene.dialogue_page_lines = 0;
    }

    /// Re-initializes the history tables from already-aligned `(entries, records)`
    /// respecting `self.max_entries` and advancing `next_id` past every retained ID.
    pub(crate) fn install_aligned(
        &mut self,
        mut entries: Vec<DialogueSnapshot>,
        mut records: Vec<crate::state::HistoryRecord>,
    ) {
        const MAX_SAFE_ID: u64 = u64::MAX - 1_000_000;
        if records.len() != entries.len() {
            self.restore(entries);
            self.restore_records(records);
            return;
        }
        let discard = entries.len().saturating_sub(self.max_entries);
        entries.drain(..discard);
        records.drain(..discard);
        let renumbered = records.iter().any(|record| record.id >= MAX_SAFE_ID);
        if renumbered {
            for (index, record) in records.iter_mut().enumerate() {
                record.id = (index as u64) + 1;
            }
        }
        self.entries = entries;
        self.records = records;
        self.seek = Default::default();
        self.pending_sources.clear();
        let next = self
            .records
            .iter()
            .map(|record| record.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.next_id = if renumbered || self.next_id >= MAX_SAFE_ID {
            next
        } else {
            next.max(self.next_id)
        };
    }

    pub(crate) fn set_next_id_at_least(&mut self, min_next_id: u64) {
        const MAX_SAFE_ID: u64 = u64::MAX - 1_000_000;
        if min_next_id < MAX_SAFE_ID {
            self.next_id = self.next_id.max(min_next_id.max(1));
        }
    }

    /// The active-language form of story text rendered in the original
    /// language, found through its frozen text record.
    pub(crate) fn present(&self, original: &str) -> String {
        self.pending_sources.iter().rev()
            .find(|record| record.rendered == original)
            .and_then(|record| crate::script::text::render_text(&record.text, &self.localization).ok())
            .unwrap_or_else(|| original.to_owned())
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn restore_replaces_future_history_and_obeys_current_limit() {
        let mut history = DialogueHistoryState {
            max_entries: 2,
            ..default()
        };
        history.push(DialogueSnapshot {
            speaker: "bob".into(),
            text: "Future".into(),
            ..Default::default()
        });
        history.restore(
            (0..3)
                .map(|i| DialogueSnapshot {
                    speaker: "alice".into(),
                    text: i.to_string(),
                    ..Default::default()
                })
                .collect(),
        );
        assert_eq!(
            history
                .entries
                .iter()
                .map(|v| v.text.as_str())
                .collect::<Vec<_>>(),
            ["1", "2"]
        );
        history.restore(Vec::new());
        assert!(history.entries.is_empty());
    }

}

pub(crate) struct PendingDialogueAdvance {
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
    pub(crate) request: Option<ScriptRequestId>,
}

pub(crate) struct DialogueRevealState {
    pub(crate) spans: Vec<Entity>,
    pub(crate) total_chars: usize,
    pub(crate) next_index: usize,
    pub(crate) accumulator: f32,
    pub(crate) interval: f32,
    pub(crate) fade_seconds: f32,
    pub(crate) animation_id: Option<crate::script::story::AnimationId>,
}

impl DialogueRevealState {
    /// Seconds per revealed character after applying the reader's text-speed
    /// preference. `interval` is authored relative to the default speed.
    pub(crate) fn effective_interval(&self, settings: &UserSettings) -> f32 {
        settings.text_interval * (UserSettings::DEFAULT_TEXT_CPS * self.interval)
    }

    /// Elapsed fraction of the next character, on the same clock that
    /// `animate_dialogue_text_reveal` uses to advance whole characters.
    pub(crate) fn sub_character_progress(&self, settings: &UserSettings) -> Option<f32> {
        let interval = self.effective_interval(settings);
        (interval > 0.0 && interval.is_finite())
            .then(|| (self.accumulator / interval).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod reveal_rate_tests {
    use super::{DialogueRevealState, UserSettings};

    fn reveal(accumulator: f32, interval: f32) -> DialogueRevealState {
        DialogueRevealState {
            spans: Vec::new(),
            total_chars: 10,
            next_index: 2,
            accumulator,
            interval,
            fade_seconds: 0.0,
            animation_id: None,
        }
    }

    #[test]
    fn sub_character_wipe_follows_text_speed_preference() {
        let base = 1.0 / UserSettings::DEFAULT_TEXT_CPS;
        let default = UserSettings::default();
        // Default speed keeps the historical progress exactly.
        let state = reveal(base * 0.25, base);
        assert!((state.sub_character_progress(&default).unwrap() - 0.25).abs() < 1e-5);
        // A slower reader setting stretches the same elapsed time.
        let slow = UserSettings { text_interval: base * 4.0, ..UserSettings::default() };
        let state = reveal(base, base);
        assert!((state.effective_interval(&slow) - base * 4.0).abs() < 1e-6);
        assert!((state.sub_character_progress(&slow).unwrap() - 0.25).abs() < 1e-5);
        // A faster setting completes the wipe sooner, never overshooting.
        let fast = UserSettings { text_interval: base * 0.5, ..UserSettings::default() };
        let state = reveal(base * 0.25, base);
        assert!((state.sub_character_progress(&fast).unwrap() - 0.5).abs() < 1e-5);
        assert_eq!(reveal(base * 3.0, base).sub_character_progress(&fast), Some(1.0));
        // Script speed multipliers stay relative to the reader preference.
        let state = reveal(base, base * 2.0);
        assert!((state.sub_character_progress(&slow).unwrap() - 0.125).abs() < 1e-5);
        // Instant text has no partial character to wipe.
        let instant = UserSettings { text_interval: 0.0, ..UserSettings::default() };
        assert_eq!(reveal(0.1, base).sub_character_progress(&instant), None);
    }
}

#[derive(Clone)]
pub(crate) struct DialogueTextEffect {
    pub(crate) mode: DialogueTextEffectMode,
    pub(crate) cps: f32,
    pub(crate) fade_seconds: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogueTextEffectMode {
    Instant,
    TypewriterFade,
    Wipe,
}

impl Default for DialogueTextEffect {
    fn default() -> Self {
        Self {
            mode: DialogueTextEffectMode::Wipe,
            cps: UserSettings::DEFAULT_TEXT_CPS,
            fade_seconds: 0.12,
        }
    }
}

#[derive(Component)]
pub(crate) struct DialogueCharSpan {
    pub(crate) target_alpha: f32,
    pub(crate) age: f32,
    pub(crate) revealed: bool,
}

#[derive(Component)]
pub(crate) struct SpeakerText;

#[derive(Component)]
pub(crate) struct LineText;

#[derive(Component)]
pub(crate) struct HintText;

#[derive(Component)]
pub(crate) struct DialogueRoot;

/// Lowest UI picking layer. It makes blank canvas clicks available for dialogue advancement
/// without teaching the host application about story state.
#[derive(Component)]
pub(crate) struct DialogueAdvanceSurface;

pub(crate) fn advance_dialogue_on_input(
    mut redraw: crate::redraw::Redraw,
    execution: (
        Option<ResMut<ScriptRuntimeState>>,
        Option<Res<crate::dependencies::ScriptDependencies>>,
        Option<ResMut<SceneSharedState>>,
        Option<ResMut<super::animation_runtime::PendingWaits>>,
        Option<ResMut<super::playback::FastForward>>,
        Option<Res<PendingMovieWaits>>,
        Option<Res<DialogueHistoryState>>,
        Option<ResMut<crate::runtime_control::HostSeekTarget>>,
    ),
    mut actions: MessageReader<crate::input::HirakuActionInput>,
    mut clicks: MessageReader<PointerClick>,
    mut dialogue_state: ResMut<DialogueState>,
    mut animations: ResMut<AnimationState>,
    mut dialogue_chars: Query<&mut DialogueCharSpan>,
    mut responses: MessageWriter<ScriptResponseMessage>,
    choice_state: Res<SceneChoiceState>,
    mut screen_state: ResMut<ScreenUiState>,
    advance_surfaces: Query<(), With<DialogueAdvanceSurface>>,
    text_focus: Option<Res<crate::input::HirakuTextFocus>>,
    clocks: (Res<Time>, Option<Res<Time<super::clock::SceneClock>>>),
    preferences: (Res<UserSettings>, Option<Res<crate::vfs::settings::PrinterSettings>>),
    audio: (Commands, ResMut<VoiceState>),
) {
    let (mut commands, mut voices) = audio;
    let (preferences, printer_settings) = preferences;
    let clear_on_advance = printer_settings.as_deref().is_some_and(|p| p.clear_on_advance);
    let (time, scene_clock) = clocks;
    let (mut runtime, dependencies, mut scene, mut waits, mut pacing, movies, history, mut host_seek) = execution;
    let mut action_advance = false;
    let mut restore_interface = false;
    for action in actions.read() {
        action_advance |= action.0 == crate::input::HirakuAction::NextDialogue;
        restore_interface |= action.0 == crate::input::HirakuAction::RestoreInterface;
    }
    let mut pointer_advance = false;
    for click in clicks.read() {
        // Bevy UI picking decides which surface owns the click. Never infer
        // dialogue intent from an unrecognized widget or a despawned target.
        pointer_advance |= click.pointer.id.is_custom()
            && click.button == PointerButton::Primary
            && advance_surfaces.contains(click.entity);
    }
    if screen_state.interface_hidden {
        if choice_state.waiting.is_some() || screen_state.has_modal() {
            // A script-initiated choice or modal must not open under the player's temporary mask.
            screen_state.interface_hidden = false;
        } else {
            if restore_interface || pointer_advance || action_advance && text_focus.as_ref().is_none_or(|focus| focus.0.is_none()) {
                screen_state.interface_hidden = false;
                redraw.request();
            }
            dialogue_state.auto_elapsed = 0.0;
            return;
        }
    }

    // Failed terminal navigation keeps its original host waits and modal state.
    // Explicit advance retries the prepared request instead of returning from Never.
    if (action_advance && text_focus.as_ref().is_none_or(|focus| focus.0.is_none())
        || pointer_advance)
        && runtime.as_mut().is_some_and(|runtime| {
            !runtime.restore_pending
                && runtime.story_mut().is_some_and(|story| story.retry_navigation())
        })
    {
        redraw.request();
        return;
    }
    if runtime.as_ref().is_some_and(|runtime| {
        runtime.story().is_some_and(|story| story.navigation_pending())
    }) {
        return;
    }

    // Host-driven command-level seek (e.g. editor "Play from Line N"): fast-forward
    // through earlier statements/dialogues until landing on target_line.
    if let Some(seek_res) = host_seek.as_mut() {
        match seek_res.evaluate_step(
            crate::storage::storage_ready(),
            dependencies.as_ref().is_some_and(|d| d.loading),
            runtime.as_deref(),
            dialogue_state.waiting.is_some(),
            choice_state.waiting.is_some(),
            screen_state.has_modal(),
            true,
        ) {
            crate::runtime_control::HostSeekStep::Idle => {}
            crate::runtime_control::HostSeekStep::WaitingForReady => {
                redraw.request();
                return;
            }
            crate::runtime_control::HostSeekStep::Finished(_) => {
                if let Some(pacing) = pacing.as_mut() {
                    pacing.active = false;
                    pacing.duration_scale = 1.0;
                    pacing.interruptible = false;
                }
                redraw.request();
                return;
            }
            crate::runtime_control::HostSeekStep::ContinueFastForward => {
                if dialogue_state.waiting.is_some() {
                    reveal_all_dialogue_chars(&mut dialogue_state, &mut dialogue_chars);
                    if advance_dialogue(
                        &mut dialogue_state,
                        &mut animations,
                        &mut dialogue_chars,
                        &mut responses,
                    ) {
                        finish_dialogue_advance(
                            &mut commands,
                            &mut dialogue_state,
                            scene.as_deref_mut(),
                            runtime.as_deref_mut(),
                            clear_on_advance,
                        );
                    }
                } else {
                    let _ = runtime
                        .as_mut()
                        .and_then(|r| r.story_mut())
                        .is_some_and(|s| s.click_skip_foreground());
                    if let Some(request) = runtime
                        .as_ref()
                        .and_then(|r| r.foreground_wait_request())
                        && let Some(wait) = waits.as_mut().and_then(|w| w.interrupt(request))
                    {
                        if let Some(id) = wait.animation_id {
                            animations.completed.insert(id);
                        }
                        responses.write(ScriptResponseMessage {
                            request: wait.done,
                            response: ScriptResponse::Continue,
                        });
                    }
                }
                redraw.request();
                return;
            }
        }
    }

    // Always drain both readers above so input produced while a modal is open
    // cannot be replayed after it closes.
    if scene.as_ref().is_some_and(|scene| {
        !scene.0.input_mode.enabled || !scene.0.input_mode.permissions.advance
    })
        || runtime
            .as_ref()
            .is_some_and(|runtime| runtime.restore_pending || runtime.is_failed())
        || !crate::storage::storage_ready()
        || dependencies.is_some_and(|d| d.loading)
        || choice_state.waiting.is_some()
        || screen_state.has_modal()
    {
        dialogue_state.auto_elapsed = 0.0;
        return;
    }
    let playback_blocked = text_focus.as_ref().is_some_and(|focus| focus.0.is_some())
        || movies.as_ref().is_some_and(|movies| {
            runtime.as_ref().is_some_and(|runtime| movies.is_waiting(runtime))
        });
    if let Some(history) = history.as_deref().filter(|h| h.seek.forward.is_some()) {
        // Never release a new wait before the post-update snapshot pass has
        // checked its marker, read state, choice and fully dispatched scene.
        if !playback_blocked && history.seek.settled.is_some()
            && history.seek.settled == dialogue_state.waiting.as_ref().and_then(|w| w.request) {
            reveal_all_dialogue_chars(&mut dialogue_state, &mut dialogue_chars);
            if advance_dialogue(&mut dialogue_state, &mut animations, &mut dialogue_chars, &mut responses) {
                finish_dialogue_advance(&mut commands, &mut dialogue_state, scene.as_deref_mut(), runtime.as_deref_mut(), clear_on_advance);
            }
            redraw.request();
        }
        return;
    }
    let skipping = !playback_blocked && pacing.as_ref().map_or_else(
        || dialogue_state.fast_forward_enabled || dialogue_state.fast_forward_held,
        |pacing| pacing.active,
    );
    let wait_for_voice = matches!(preferences.reading.auto_voice, crate::storage::AutoVoice::Always);
    let auto_wait = !playback_blocked && !skipping && dialogue_state.auto_enabled
        && dialogue_state.waiting.is_some() && dialogue_state.reveal.is_none();
    let playing = voices.active.is_some() || !voices.concurrent.is_empty() || dialogue_state.speech.playing;
    if auto_wait && wait_for_voice && playing { dialogue_state.auto_waiting_voice = true; }
    let auto_ready = auto_wait && !(wait_for_voice && playing);
    if auto_ready {
        redraw.request();
        dialogue_state.auto_elapsed += scene_clock.as_ref().map_or(time.delta_secs(), |clock| {
            if clock.context().instant { preferences.auto_delay } else { clock.delta_secs() }
        });
    } else {
        dialogue_state.auto_elapsed = 0.0;
    }
    let advance =
        (action_advance && text_focus.is_none_or(|focus| focus.0.is_none())) || pointer_advance;

    if advance {
        if let (Some(scene), Some(runtime)) = (scene.as_mut(), runtime.as_mut()) {
            super::playback::cancel_latched_fast_forward(&mut dialogue_state, scene, runtime);
        }
        if !dialogue_state.fast_forward_held && let Some(pacing) = pacing.as_mut() {
            pacing.stop();
        }
        if !playback_blocked
            && dialogue_state.waiting.is_none()
            && dialogue_state.auto_enabled
            && preferences.reading.auto_voice == crate::storage::AutoVoice::NextVoiced
            && playing
        {
            super::audio_runtime::finish_all_voices(&mut commands, &mut animations, &mut voices);
            redraw.request();
            return;
        }
        if !playback_blocked && runtime.as_mut().and_then(|runtime| runtime.story_mut())
            .is_some_and(|story| story.click_skip_foreground())
        {
            redraw.request();
            return;
        }
        if let Some(request) = runtime.as_ref().and_then(|runtime| runtime.foreground_wait_request())
            && let Some(wait) = waits.as_mut().and_then(|waits| waits.interrupt(request))
        {
            if let Some(id) = wait.animation_id {
                animations.completed.insert(id);
            }
            responses.write(ScriptResponseMessage {
                request: wait.done,
                response: ScriptResponse::Continue,
            });
            redraw.request();
            return;
        }
    }
    let skipping = skipping && !advance;
    if skipping && dialogue_state.waiting.is_some() {
        redraw.request();
        // The renderer must see the entry stage before we expose another
        // story page or complete its wait in text-only mode.
        if pacing.as_ref().is_some_and(|p| p.capturing_world)
            || scene_clock.as_ref().is_some_and(|clock| clock.context().paused) { return; }
        dialogue_state.fast_forward_elapsed += time.delta_secs();
        // Bounded progress: never execute an unbounded dialogue loop per frame.
        let delay = if dialogue_state.fast_forward_held {
            0.0
        } else {
            SKIP_BASE_DELAY_SECS * preferences.reading.skip_time_scale
        };
        if dialogue_state.fast_forward_elapsed >= delay {
            dialogue_state.fast_forward_elapsed = if delay > 0.0 {
                (dialogue_state.fast_forward_elapsed - delay).min(delay)
            } else {
                0.0
            };
            reveal_all_dialogue_chars(&mut dialogue_state, &mut dialogue_chars);
            if advance_dialogue(
                &mut dialogue_state,
                &mut animations,
                &mut dialogue_chars,
                &mut responses,
            ) {
                finish_dialogue_advance(&mut commands, &mut dialogue_state, scene.as_deref_mut(), runtime.as_deref_mut(), clear_on_advance);
            }
        }
        return;
    }

    if !advance && !(auto_ready && (dialogue_state.auto_waiting_voice && wait_for_voice
        || dialogue_state.auto_elapsed >= preferences.auto_delay)) {
        return;
    }

    let kept = dialogue_state.keep_on_advance;
    let advanced = advance_dialogue(
        &mut dialogue_state,
        &mut animations,
        &mut dialogue_chars,
        &mut responses,
    );
    if advanced {
        finish_dialogue_advance(&mut commands, &mut dialogue_state, scene.as_deref_mut(), runtime.as_deref_mut(), clear_on_advance);
        if !kept && cut_page_voice(&preferences, dialogue_state.auto_enabled) {
            super::audio_runtime::finish_all_voices(&mut commands, &mut animations, &mut voices);
        }
    }
}

pub(super) fn finish_dialogue_advance(
    commands: &mut Commands,
    dialogue_state: &mut DialogueState,
    mut scene: Option<&mut SceneSharedState>,
    mut runtime: Option<&mut ScriptRuntimeState>,
    clear_on_advance: bool,
) {
    if let Some((section, index)) = scene.as_deref().and_then(|s| s.0.reading_identity.as_ref()) {
        if let Err(error) = crate::storage::profile::mark_reading_progress_deferred(section, *index) {
            warn!("failed to record reading progress for `{section}` #{index}: {error}");
        }
    }
    let kept = std::mem::take(&mut dialogue_state.keep_on_advance);
    if clear_on_advance && !kept {
        clear_dialogue_spans(commands, dialogue_state);
        dialogue_state.utterance_start = 0;
        if let Some(scene) = scene.as_deref_mut() {
            if let Some(dialogue) = scene.0.dialogue.as_mut() {
                dialogue.clear();
            }
            scene.0.dialogue_page_lines = 0;
        }
        if let Some(story) = runtime.as_deref_mut().and_then(|r| r.story_mut()) {
            story.clear_dialogue_buffer();
        }
    }
}

/// Up to 5 extra lines after the frame's primary advance (6 lines/frame max).
const CTRL_FAST_FORWARD_MAX_EXTRA_LINES: usize = 5;
#[cfg(not(target_arch = "wasm32"))]
const CTRL_FAST_FORWARD_FRAME_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

fn can_step_extra_fast_forward_line(world: &mut World) -> bool {
    if !crate::storage::storage_ready() {
        return false;
    }
    if world
        .get_resource::<crate::runtime_control::ExitDrain>()
        .is_some_and(|exit| exit.is_pending())
    {
        return false;
    }
    if world
        .get_resource::<crate::dependencies::ScriptDependencies>()
        .is_some_and(|deps| deps.loading)
    {
        return false;
    }
    if world
        .get_resource::<crate::stage_inspect::HostPauseState>()
        .is_some_and(|pause| pause.paused)
    {
        return false;
    }
    if world
        .get_resource::<Time<super::clock::SceneClock>>()
        .is_some_and(|clock| clock.context().paused)
    {
        return false;
    }
    if world
        .get_resource::<crate::runtime_control::HostSeekTarget>()
        .is_some_and(|seek| seek.current.is_some())
    {
        return false;
    }
    if world
        .get_resource::<crate::input::HirakuTextFocus>()
        .is_some_and(|focus| focus.0.is_some())
    {
        return false;
    }
    if world
        .get_resource::<super::SceneChoiceState>()
        .is_some_and(|choice| choice.waiting.is_some())
    {
        return false;
    }
    if world
        .get_resource::<super::ScreenUiState>()
        .is_some_and(|screens| screens.has_modal() || screens.interface_hidden)
    {
        return false;
    }
    if world
        .get_resource::<super::PendingScriptCommands>()
        .is_none_or(|pending| !pending.is_settled())
    {
        return false;
    }
    if world
        .get_resource::<super::DialogueHistoryState>()
        .is_some_and(|history| history.seek.forward.is_some())
    {
        return false;
    }
    let Some(pacing) = world.get_resource::<super::playback::FastForward>() else {
        return false;
    };
    if !pacing.active || pacing.capturing_world || pacing.duration_scale != 0.0 {
        return false;
    }
    let Some(dialogue) = world.get_resource::<DialogueState>() else {
        return false;
    };
    if !dialogue.fast_forward_held {
        return false;
    }
    let Some(waiting_request) = dialogue.waiting.as_ref().and_then(|wait| wait.request) else {
        return false;
    };
    let Some(scene) = world.get_resource::<SceneSharedState>() else {
        return false;
    };
    if !scene.0.input_mode.enabled
        || !scene.0.input_mode.permissions.advance
        || !scene.0.input_mode.permissions.fast_forward
        || scene.0.exit_crossfade_pending
    {
        return false;
    }
    let policy = world
        .get_resource::<UserSettings>()
        .map(|settings| settings.reading)
        .unwrap_or_default();
    if !policy.skip_unread
        && !policy.force_skip_unread
        && scene.0.reading.is_some_and(|page| !page.previously_read)
    {
        return false;
    }
    let Some(runtime) = world.get_resource::<ScriptRuntimeState>() else {
        return false;
    };
    if runtime.restore_pending
        || runtime.is_failed()
        || runtime.needs_failure_cleanup()
        || runtime.entry_capture_pending()
        || runtime.composition.active()
        || runtime.pending_request() != Some(waiting_request)
    {
        return false;
    }
    if world
        .get_resource::<super::PendingMovieWaits>()
        .is_some_and(|movies| movies.is_waiting(runtime))
    {
        return false;
    }
    let Some(story) = runtime.story() else {
        return false;
    };
    if story.navigation_pending()
        || story.has_pending_native_io()
        || story.awaits_choice(waiting_request)
        || !story.at_snapshot_boundary()
    {
        return false;
    }
    let mut save_captures = world.query_filtered::<(), With<super::save_preview::PendingSlotMutation>>();
    if save_captures.iter(world).next().is_some() {
        return false;
    }
    true
}

fn advance_dialogue_for_fast_forward(
    mut commands: Commands,
    mut dialogue_state: ResMut<DialogueState>,
    mut animations: ResMut<AnimationState>,
    mut dialogue_chars: Query<&mut DialogueCharSpan>,
    mut scene: Option<ResMut<SceneSharedState>>,
    mut runtime: Option<ResMut<ScriptRuntimeState>>,
    preferences: Res<UserSettings>,
    printer_settings: Option<Res<crate::vfs::settings::PrinterSettings>>,
    mut voices: Option<ResMut<VoiceState>>,
) -> bool {
    reveal_all_dialogue_chars(&mut dialogue_state, &mut dialogue_chars);
    dialogue_state.auto_elapsed = 0.0;
    dialogue_state.auto_waiting_voice = false;
    let mut accepted = Vec::new();
    dialogue_state.release_reveal_waits(None, |message| accepted.push(message));
    let kept = dialogue_state.keep_on_advance;
    let advanced = if let Some(waiting) = dialogue_state.waiting.take() {
        dialogue_state.speech.stop();
        if let Some(animation_id) = waiting.animation_id {
            animations.completed.insert(animation_id);
        }
        if let Some(request) = waiting.request {
            accepted.push(ScriptResponseMessage {
                request,
                response: ScriptResponse::Continue,
            });
        }
        true
    } else {
        false
    };
    if let Some(runtime) = runtime.as_deref_mut() {
        for message in accepted {
            runtime.accept_response(message);
        }
    }
    if advanced {
        let clear_on_advance = printer_settings
            .as_deref()
            .is_some_and(|settings| settings.clear_on_advance);
        finish_dialogue_advance(
            &mut commands,
            &mut dialogue_state,
            scene.as_deref_mut(),
            runtime.as_deref_mut(),
            clear_on_advance,
        );
        if !kept
            && cut_page_voice(&preferences, dialogue_state.auto_enabled)
            && let Some(voices) = voices.as_deref_mut()
        {
            super::audio_runtime::finish_all_voices(&mut commands, &mut animations, voices);
        }
    }
    advanced
}

/// During held Ctrl fast-forward (`delay == 0.0`), step up to a bounded number
/// of additional dialogue lines within the same frame before UI recomposition
/// and rendering, capturing rollback checkpoints for every intermediate line
/// and stopping immediately at any choice, modal, movie, unread gate, or wait.
pub(crate) fn fast_forward_extra_lines_in_frame(world: &mut World) {
    #[cfg(not(target_arch = "wasm32"))]
    let start = std::time::Instant::now();
    let mut stepped_any = false;
    for _ in 0..CTRL_FAST_FORWARD_MAX_EXTRA_LINES {
        #[cfg(not(target_arch = "wasm32"))]
        if start.elapsed() >= CTRL_FAST_FORWARD_FRAME_BUDGET {
            break;
        }
        if !can_step_extra_fast_forward_line(world) {
            break;
        }
        // Snapshot the current settled line before advancing past it so every
        // intermediate line preserves its exact rollback checkpoint & history.
        let _ = world.run_system_cached(super::poll_pending_character_shows);
        let _ = world.run_system_cached(super::sync_scene_snapshot);
        let _ = world.run_system_cached(super::story_loops::capture);
        let _ = world.run_system_cached(crate::script::entry_baseline::capture_script_entry_baseline);
        let _ = world.run_system_cached(super::history::capture_checkpoint);

        let advanced = world
            .run_system_cached(advance_dialogue_for_fast_forward)
            .unwrap_or(false);
        if !advanced {
            break;
        }
        stepped_any = true;

        let _ = world.run_system_cached(super::drive_story_runtime);
        let _ = world.run_system_cached(super::process_script_commands);
        let _ = world.run_system_cached(super::screen_ui::retire_unclaimed_handoff_screen_ui);
        let _ = world.run_system_cached(super::apply_animation_cancellations);
    }
    if stepped_any {
        world.write_message(bevy::window::RequestRedraw);
    }
}

pub(super) fn cut_page_voice(settings: &UserSettings, auto: bool) -> bool {
    settings.cut_voice_on_advance && !(auto && settings.reading.auto_voice == crate::storage::AutoVoice::NextVoiced)
}

pub(super) fn advance_dialogue(
    dialogue_state: &mut DialogueState,
    animations: &mut AnimationState,
    dialogue_chars: &mut Query<&mut DialogueCharSpan>,
    responses: &mut MessageWriter<ScriptResponseMessage>,
) -> bool {
    dialogue_state.auto_elapsed = 0.0;
    dialogue_state.auto_waiting_voice = false;
    // This input either reveals the entire page or advances past it. Report
    // its thresholds before the (separate) dialogue-advance response.
    dialogue_state.release_reveal_waits(None, |message| { responses.write(message); });
    if dialogue_state.partial_reveal().is_some() {
        reveal_all_dialogue_chars(dialogue_state, dialogue_chars);
        return false;
    }

    if let Some(waiting) = dialogue_state.waiting.take() {
        dialogue_state.speech.stop();
        if let Some(animation_id) = waiting.animation_id {
            animations.completed.insert(animation_id);
        }
        if let Some(request) = waiting.request {
            responses.write(ScriptResponseMessage {
                request,
                response: ScriptResponse::Continue,
            });
        }
        return true;
    }
    false
}

pub(crate) fn animate_dialogue_text_reveal(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    time: crate::scene::playback::StoryTime,
    preferences: Res<UserSettings>,
    mut dialogue_state: ResMut<DialogueState>,
    mut animations: ResMut<AnimationState>,
    mut dialogue_chars: Query<(&mut TextColor, &mut DialogueCharSpan)>,
) {
    let Some(reveal) = dialogue_state.reveal.as_mut() else {
        return;
    };

    redraw.request();
    let delta = time.delta_secs();
    // Keep script-authored speed multipliers relative to ordinary pacing.
    // Expose a skipped line before UI models sample this frame, even for
    // `present` with no dialogue wait. The page timer still controls advance.
    let skip = time.skips_dialogue_reveal();
    let interval = if skip {
        reveal.next_index = reveal.total_chars;
        0.0
    } else {
        reveal.effective_interval(&preferences)
    };
    reveal.accumulator += delta;
    while reveal.next_index < reveal.total_chars && reveal.accumulator >= interval {
        reveal.accumulator -= interval;
        if let Some(entity) = reveal.spans.get(reveal.next_index).copied()
            && let Ok((_, mut span)) = dialogue_chars.get_mut(entity)
        {
            span.revealed = true;
            span.age = 0.0;
        }
        reveal.next_index += 1;
    }

    let fade = if interval == 0.0 { 0.0 } else { reveal.fade_seconds };
    let mut fully_visible = reveal.next_index >= reveal.total_chars;
    for &entity in &reveal.spans {
        if let Ok((mut color, mut span)) = dialogue_chars.get_mut(entity) {
            if skip { span.revealed = true; }
            if span.revealed {
                span.age = (span.age + delta).min(fade);
                let alpha = if fade <= f32::EPSILON {
                    span.target_alpha
                } else {
                    span.target_alpha * (span.age / fade).clamp(0.0, 1.0)
                };
                color.0.set_alpha(alpha);
                if span.age + f32::EPSILON < fade {
                    fully_visible = false;
                }
            } else {
                color.0.set_alpha(0.0);
                fully_visible = false;
            }
        }
    }

    if fully_visible {
        if let Some(animation_id) = reveal.animation_id.take() {
            animations.completed.insert(animation_id);
        }
        dialogue_state.reveal = None;
    }
    let partial = dialogue_state.partial_reveal();
    dialogue_state.release_reveal_waits(partial, |message| { commands.write_message(message); });
}

pub(super) fn clear_dialogue_spans(commands: &mut Commands, dialogue_state: &mut DialogueState) {
    for entity in dialogue_state.span_entities.drain(..) {
        commands.entity(entity).try_despawn();
    }
    dialogue_state.reveal = None;
}

pub(super) fn set_dialogue_model_reveal(
    dialogue_state: &mut DialogueState,
    text: &str,
    visible_prefix_chars: usize,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    let total_chars = hiraku_text::character_count(text);
    let visible_prefix_chars = visible_prefix_chars.min(total_chars);
    if dialogue_state.effect.mode == DialogueTextEffectMode::Instant
        || visible_prefix_chars >= total_chars
    {
        dialogue_state.reveal = None;
        return;
    }
    dialogue_state.reveal = Some(DialogueRevealState {
        spans: Vec::new(),
        total_chars,
        next_index: visible_prefix_chars,
        accumulator: 0.0,
        interval: 1.0 / dialogue_state.effect.cps.max(f32::MIN_POSITIVE),
        fade_seconds: dialogue_state.effect.fade_seconds.max(0.0),
        animation_id,
    });
}

pub(super) fn append_dialogue_model_reveal(
    dialogue_state: &mut DialogueState,
    previous_chars: usize,
    appended_chars: usize,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    if appended_chars == 0 || dialogue_state.effect.mode == DialogueTextEffectMode::Instant {
        return;
    }
    let total_chars = previous_chars.saturating_add(appended_chars);
    if let Some(reveal) = dialogue_state.reveal.as_mut() {
        reveal.total_chars = total_chars;
        if reveal.animation_id.is_none() {
            reveal.animation_id = animation_id;
        }
    } else {
        dialogue_state.reveal = Some(DialogueRevealState {
            spans: Vec::new(),
            total_chars,
            next_index: previous_chars,
            accumulator: 0.0,
            interval: 1.0 / dialogue_state.effect.cps.max(f32::MIN_POSITIVE),
            fade_seconds: dialogue_state.effect.fade_seconds.max(0.0),
            animation_id,
        });
    }
}

pub(super) fn set_dialogue_line_text(
    commands: &mut Commands,
    dialogue_state: &mut DialogueState,
    line_root: Entity,
    line_text: &mut Query<&mut Text, (With<LineText>, Without<SpeakerText>)>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    text: &str,
    visible_prefix_chars: usize,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    clear_dialogue_spans(commands, dialogue_state);

    if let Ok(mut line_node) = line_text.single_mut() {
        **line_node = String::new();
    }

    let chars = text.chars().map(|ch| ch.to_string()).collect::<Vec<_>>();
    let target_alpha = ui_style.line_color.alpha();
    let reveal_enabled = dialogue_state.effect.mode != DialogueTextEffectMode::Instant;
    let visible_prefix_chars = visible_prefix_chars.min(chars.len());

    for (index, ch) in chars.iter().enumerate() {
        let revealed = !reveal_enabled || index < visible_prefix_chars;
        let initial_alpha = if revealed { target_alpha } else { 0.0 };
        let entity = commands
            .spawn((
                TextSpan::new(ch.clone()),
                ui_text_font(ui_fonts, ui_style.line_size),
                TextColor(ui_style.line_color.with_alpha(initial_alpha)),
                DialogueCharSpan {
                    target_alpha,
                    age: if revealed {
                        dialogue_state.effect.fade_seconds
                    } else {
                        0.0
                    },
                    revealed,
                },
            ))
            .id();
        commands.entity(line_root).add_child(entity);
        dialogue_state.span_entities.push(entity);
    }

    if reveal_enabled && visible_prefix_chars < chars.len() {
        dialogue_state.reveal = Some(DialogueRevealState {
            spans: dialogue_state.span_entities.clone(),
            total_chars: chars.len(),
            next_index: visible_prefix_chars,
            accumulator: 0.0,
            interval: 1.0 / dialogue_state.effect.cps.max(f32::MIN_POSITIVE),
            fade_seconds: dialogue_state.effect.fade_seconds.max(0.0),
            animation_id,
        });
    } else {
        dialogue_state.reveal = None;
        let _ = animation_id;
    }
}

pub(super) fn append_dialogue_line_text(
    commands: &mut Commands,
    dialogue_state: &mut DialogueState,
    line_root: Entity,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    text: &str,
    animation_id: Option<crate::script::story::AnimationId>,
) {
    let start_index = dialogue_state.span_entities.len();
    let target_alpha = ui_style.line_color.alpha();
    let reveal_enabled = dialogue_state.effect.mode != DialogueTextEffectMode::Instant;

    for ch in text.chars() {
        let entity = commands
            .spawn((
                TextSpan::new(ch.to_string()),
                ui_text_font(ui_fonts, ui_style.line_size),
                TextColor(ui_style.line_color.with_alpha(if reveal_enabled {
                    0.0
                } else {
                    target_alpha
                })),
                DialogueCharSpan {
                    target_alpha,
                    age: if reveal_enabled {
                        0.0
                    } else {
                        dialogue_state.effect.fade_seconds
                    },
                    revealed: !reveal_enabled,
                },
            ))
            .id();
        commands.entity(line_root).add_child(entity);
        dialogue_state.span_entities.push(entity);
    }

    if reveal_enabled && start_index < dialogue_state.span_entities.len() {
        if let Some(reveal) = dialogue_state.reveal.as_mut() {
            reveal.spans.extend_from_slice(&dialogue_state.span_entities[start_index..]);
            reveal.total_chars = dialogue_state.span_entities.len();
            if reveal.animation_id.is_none() {
                reveal.animation_id = animation_id;
            }
        } else {
            dialogue_state.reveal = Some(DialogueRevealState {
                spans: dialogue_state.span_entities.clone(),
                total_chars: dialogue_state.span_entities.len(),
                next_index: start_index,
                accumulator: 0.0,
                interval: 1.0 / dialogue_state.effect.cps.max(f32::MIN_POSITIVE),
                fade_seconds: dialogue_state.effect.fade_seconds.max(0.0),
                animation_id,
            });
        }
    }
}


fn reveal_all_dialogue_chars(
    dialogue_state: &mut DialogueState,
    dialogue_chars: &mut Query<&mut DialogueCharSpan>,
) {
    let Some(reveal) = dialogue_state.reveal.as_mut() else {
        return;
    };

    for &entity in &reveal.spans {
        if let Ok(mut span) = dialogue_chars.get_mut(entity) {
            span.revealed = true;
            span.age = reveal.fade_seconds;
        }
    }
    reveal.next_index = reveal.total_chars;
    reveal.accumulator = 0.0;
}

pub(super) fn text_effect_snapshot(effect: &DialogueTextEffect) -> TextEffectSnapshot {
    TextEffectSnapshot {
        mode: match effect.mode {
            DialogueTextEffectMode::Instant => "instant".to_string(),
            DialogueTextEffectMode::TypewriterFade => "typewriter_fade".to_string(),
            DialogueTextEffectMode::Wipe => "wipe".to_string(),
        },
        cps: effect.cps,
        fade_seconds: effect.fade_seconds,
    }
}

pub(super) fn dialogue_text_effect_from_snapshot(
    snapshot: &TextEffectSnapshot,
) -> DialogueTextEffect {
    let mut effect = DialogueTextEffect::default();
    if snapshot.mode == "instant" {
        effect.mode = DialogueTextEffectMode::Instant;
    } else if snapshot.mode == "typewriter_fade" {
        effect.mode = DialogueTextEffectMode::TypewriterFade;
    }
    if snapshot.cps > 0.0 {
        effect.cps = snapshot.cps;
    }
    if snapshot.fade_seconds >= 0.0 {
        effect.fade_seconds = snapshot.fade_seconds;
    }
    effect
}

pub(super) fn complete_dialogue_wait(
    commands: &mut Commands,
    animations: &mut AnimationState,
    waiting: PendingDialogueAdvance,
) {
    complete_missing_animation(animations, waiting.animation_id);
    if let Some(request) = waiting.request {
        commands.write_message(ScriptResponseMessage {
            request,
            response: ScriptResponse::Continue,
        });
    }
}

#[cfg(test)]
mod preference_tests {
    use super::*;

    fn delay_input_app() -> App {
        use crate::scene::animation_runtime::PendingWaits;
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<DialogueState>()
            .init_resource::<AnimationState>()
            .init_resource::<PendingWaits>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<VoiceState>()
            .init_resource::<UserSettings>()
            .add_message::<crate::input::HirakuActionInput>()
            .add_message::<PointerClick>()
            .add_message::<ScriptResponseMessage>()
            .add_systems(Update, advance_dialogue_on_input);
        app
    }

    #[test]
    fn scoped_advance_finishes_an_unscaled_delay_but_not_while_a_modal_owns_input() {
        use crate::scene::animation_runtime::{PendingWait, PendingWaits, tick_pending_waits};
        use crate::script::story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode};
        let mut app = delay_input_app();
        app.init_resource::<Time<Real>>().add_systems(Update, tick_pending_waits.after(advance_dialogue_on_input));
        let code = compile_story_bytecode("wait.hks", "story.withClickSkip() { delay().unscaled().time(6s).await() }").unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else { panic!("delay") };
        let request = ScriptRequestId(20);
        story.bind_effect_request(request, instance).unwrap();
        assert_eq!(story.step().unwrap(), None);
        app.world_mut().resource_mut::<ScriptRuntimeState>().start_story(story);
        app.world_mut().resource_mut::<PendingWaits>().items.push(PendingWait {
            timer: Timer::new(std::time::Duration::from_secs(6), TimerMode::Once),
            animation_id: None, done: request, interruptible: false, unscaled: true,
        });
        let modal = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(modal);
        let advance = || crate::input::HirakuActionInput(crate::input::HirakuAction::NextDialogue);
        app.world_mut().write_message(advance());
        app.update();
        app.world_mut().resource_mut::<ScreenUiState>().active_root = None;
        app.update();
        assert_eq!(app.world().resource::<PendingWaits>().items.len(), 1);
        app.world_mut().write_message(advance());
        app.update();
        assert!(app.world().resource::<PendingWaits>().items.is_empty());
        let mut reader = bevy::ecs::message::MessageCursor::<ScriptResponseMessage>::default();
        assert_eq!(reader.read(app.world().resource::<Messages<ScriptResponseMessage>>()).map(|r| r.request).collect::<Vec<_>>(), [request]);
    }

    #[test]
    fn auto_voice_wait_replaces_text_timeout_only_for_eligible_pages() {
        use crate::storage::AutoVoice::{Always, Never, NextVoiced};
        for (mode, wait) in [(Always, true), (NextVoiced, false), (Never, false)] {
            let mut app = App::new();
            app.init_resource::<Time>().init_resource::<DialogueState>().init_resource::<AnimationState>()
                .init_resource::<SceneChoiceState>().init_resource::<ScreenUiState>().init_resource::<VoiceState>()
                .init_resource::<SceneSharedState>().init_resource::<UserSettings>()
                .add_message::<crate::input::HirakuActionInput>().add_message::<PointerClick>()
                .add_message::<ScriptResponseMessage>().add_systems(Update, advance_dialogue_on_input);
            let world = app.world_mut();
            world.resource_mut::<UserSettings>().reading.auto_voice = mode;
            let mut dialogue = world.resource_mut::<DialogueState>();
            dialogue.auto_enabled = true;
            dialogue.speech.playing = true;
            dialogue.waiting = Some(PendingDialogueAdvance { request: None, animation_id: None });
            world.resource_mut::<Time>().advance_by(std::time::Duration::from_secs(3));
            app.update();
            assert_eq!(app.world().resource::<DialogueState>().waiting.is_some(), wait);
            if wait {
                app.world_mut().resource_mut::<DialogueState>().speech.playing = false;
                app.world_mut().resource_mut::<Time>().advance_by(std::time::Duration::from_millis(1));
                app.update();
                assert!(app.world().resource::<DialogueState>().waiting.is_none());
            }
        }
    }

    #[test]
    fn speed_preference_scales_reveal_without_overwriting_story_cps() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<DialogueState>()
            .init_resource::<AnimationState>()
            .init_resource::<UserSettings>()
            .add_systems(Update, animate_dialogue_text_reveal);
        app.world_mut().resource_mut::<UserSettings>().text_interval = 0.015;
        {
            let mut state = app.world_mut().resource_mut::<DialogueState>();
            state.effect.cps = 10.0;
            set_dialogue_model_reveal(&mut state, "abcdefghij", 0, None);
        }
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(100));
        app.update();
        let state = app.world().resource::<DialogueState>();
        assert_eq!(state.effect.cps, 10.0);
        assert_eq!(
            state
                .reveal
                .as_ref()
                .expect("reveal remains active")
                .next_index,
            2
        );
    }

    fn fast_forward_pacing_app(auto_delay: f32, skip_time_scale: f32) -> App {
        use crate::input::{HirakuActionInput, HirakuPointerInput, HirakuScrollInput, HirakuTextFocus, HirakuTextInput};
        use crate::scene::playback::{FastForward, update_fast_forward};

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<DialogueState>()
            .init_resource::<FastForward>()
            .init_resource::<AnimationState>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<SceneSharedState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<PendingMovieWaits>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .init_resource::<HirakuTextFocus>()
            .init_resource::<VoiceState>()
            .init_resource::<UserSettings>()
            .add_message::<HirakuActionInput>()
            .add_message::<HirakuPointerInput>()
            .add_message::<HirakuScrollInput>()
            .add_message::<HirakuTextInput>()
            .add_message::<PointerClick>()
            .add_message::<ScriptResponseMessage>()
            .add_systems(PreUpdate, update_fast_forward)
            .add_systems(Update, advance_dialogue_on_input);

        {
            let mut settings = app.world_mut().resource_mut::<UserSettings>();
            settings.auto_delay = auto_delay;
            settings.reading.skip_time_scale = skip_time_scale;
        }
        app.world_mut().resource_mut::<SceneSharedState>().0.reading = Some(crate::state::ReadingPage {
            previously_read: true,
            ..Default::default()
        });
        app
    }

    #[test]
    fn fast_forward_step_interval_is_decoupled_from_auto_delay_and_carries_remainder() {
        use crate::input::{HirakuAction, HirakuActionInput};
        use crate::scene::playback::FastForward;
        use std::time::Duration;

        // `skip_time_scale = 0.05` -> `delay = SKIP_BASE_DELAY_SECS (0.5) * 0.05 = 25ms`.
        let skip_time_scale = 0.05;
        let expected_delay = SKIP_BASE_DELAY_SECS * skip_time_scale;
        assert!((expected_delay - 0.025).abs() < 1e-6);

        let run_trace = |auto_delay: f32| -> (Vec<bool>, Vec<f32>) {
            let mut app = fast_forward_pacing_app(auto_delay, skip_time_scale);
            app.world_mut()
                .write_message(HirakuActionInput(HirakuAction::ToggleFastForward));

            let mut advanced_per_frame = Vec::new();
            let mut remainders = Vec::new();
            for req_id in 1..=4_u64 {
                if app.world().resource::<DialogueState>().waiting.is_none() {
                    app.world_mut().resource_mut::<DialogueState>().waiting =
                        Some(PendingDialogueAdvance {
                            animation_id: None,
                            request: Some(ScriptRequestId(req_id)),
                        });
                }
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(Duration::from_millis(17));
                app.update();
                assert_eq!(app.world().resource::<FastForward>().duration_scale, skip_time_scale);
                advanced_per_frame.push(app.world().resource::<DialogueState>().waiting.is_none());
                remainders.push(app.world().resource::<DialogueState>().fast_forward_elapsed);
            }
            (advanced_per_frame, remainders)
        };

        let (fast_auto_steps, fast_auto_rem) = run_trace(0.25);
        let (slow_auto_steps, slow_auto_rem) = run_trace(4.0);

        // Changing `auto_delay` from 0.25s to 4.0s has zero effect on fast-forward cadence.
        assert_eq!(fast_auto_steps, slow_auto_steps);
        assert_eq!(fast_auto_rem, slow_auto_rem);

        // Frame 1 (+17ms = 17ms < 25ms): waits.
        // Frame 2 (+17ms = 34ms >= 25ms): advances & carries 9ms remainder!
        // Frame 3 (+17ms + 9ms = 26ms >= 25ms): advances immediately on Frame 3 thanks to carry-over!
        // Frame 4 (+17ms + 1ms = 18ms < 25ms): waits.
        assert_eq!(slow_auto_steps, vec![false, true, true, false]);
        assert!((slow_auto_rem[1] - 0.009).abs() < 1e-5);
        assert!((slow_auto_rem[2] - 0.001).abs() < 1e-5);

        // A long frame hitch clamps carried remainder to at most `delay` (no burst catch-up).
        let mut hitch_app = fast_forward_pacing_app(4.0, skip_time_scale);
        hitch_app
            .world_mut()
            .write_message(HirakuActionInput(HirakuAction::ToggleFastForward));
        hitch_app.world_mut().resource_mut::<DialogueState>().waiting = Some(PendingDialogueAdvance {
            animation_id: None,
            request: Some(ScriptRequestId(99)),
        });
        hitch_app
            .world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(500));
        hitch_app.update();
        assert!(hitch_app.world().resource::<DialogueState>().waiting.is_none());
        let clamped = hitch_app.world().resource::<DialogueState>().fast_forward_elapsed;
        assert!((clamped - expected_delay).abs() < 1e-6);
    }

    #[test]
    fn held_fast_forward_advances_every_frame_even_when_skip_time_scale_is_slow() {
        use crate::input::{HirakuAction, HirakuActionInput};
        use crate::scene::playback::FastForward;
        use std::time::Duration;

        // With `skip_time_scale = 0.5`, latched skip waits `0.5 * 0.5 = 250ms` per page,
        // whereas `FastForwardHeld(true)` sets `duration_scale = 0.0` and `delay = 0.0`,
        // advancing 1 page on every single 16ms frame regardless of `auto_delay = 4.0`.
        let mut app = fast_forward_pacing_app(4.0, 0.5);
        app.world_mut()
            .write_message(HirakuActionInput(HirakuAction::FastForwardHeld(true)));

        for req_id in 1..=5_u64 {
            app.world_mut().resource_mut::<DialogueState>().waiting = Some(PendingDialogueAdvance {
                animation_id: None,
                request: Some(ScriptRequestId(req_id)),
            });
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(16));
            app.update();

            let pacing = app.world().resource::<FastForward>();
            assert!(pacing.active);
            assert_eq!(pacing.duration_scale, 0.0);
            assert!(pacing.is_instant());
            assert!(
                app.world().resource::<DialogueState>().waiting.is_none(),
                "held fast-forward must advance every frame (failed on frame {req_id})"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ctrl_fast_forward_advances_multiple_lines_per_frame_and_stops_at_choice_and_unread() {
        const CHILD: &str = "HIRAKU_CTRL_FF_MULTILINE_CHILD";
        let test_name = format!(
            "{}::ctrl_fast_forward_advances_multiple_lines_per_frame_and_stops_at_choice_and_unread",
            module_path!().split_once("::").unwrap().1
        );
        if std::env::var(CHILD).ok().as_deref() != Some(test_name.as_str()) {
            let root = std::env::temp_dir()
                .join(format!("hiraku-ctrl-ff-multi-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test_name, "--nocapture", "--test-threads=1"])
                .current_dir(&root)
                .env(CHILD, &test_name)
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&root);
            assert!(status.success(), "ctrl multi-line fast-forward subprocess failed");
            return;
        }

        use crate::input::{HirakuAction, HirakuActionInput};
        use crate::scene::playback::{FastForward, update_fast_forward};
        use crate::scene::{
            PendingAnimationCancels, PendingCharacterShows, PendingMovieWaits,
            PendingScriptCommands, PendingWaits, StageState,
        };
        use crate::script::story::{StoryRuntime, compile_story_bytecode};
        use std::time::Duration;

        crate::storage::initialize_runtime_storage_for_namespace("ctrl-ff-multi");
        crate::storage::profile::warm().expect("warm profile");

        let build_app = |root: &std::path::Path, script_name: &str, source: &str, force_skip_unread: bool| {
            std::fs::write(root.join("dialogue.hks"), r#"box { text(dialogue.text) }"#).unwrap();
            std::fs::write(
                root.join("choice.hks"),
                r#"box { text("choice") }"#,
            )
            .unwrap();
            let code = compile_story_bytecode(script_name, source).expect("compile story");
            let mut runtime = ScriptRuntimeState::default();
            runtime.ui_registry.insert("dialogue".into(), "dialogue.hks".into());
            runtime.ui_registry.insert("choice".into(), "choice.hks".into());
            runtime.start_story(StoryRuntime::new(code).expect("story runtime"));
            runtime.current_script = Some(script_name.into());

            let mut settings = UserSettings::default();
            settings.reading.skip_unread = false;
            settings.reading.force_skip_unread = force_skip_unread;
            settings.reading.skip_time_scale = 0.0;

            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                bevy::asset::AssetPlugin::default(),
                bevy::image::ImagePlugin::default(),
            ))
            .init_asset::<Mesh>()
            .init_asset::<crate::render::character_part::AlphaMaskMaterial>()
            .init_asset::<crate::render::character_part::MultiplyMaterial>()
            .init_asset::<crate::render::world_sprite::WorldSpriteMaterial>()
            .insert_resource(crate::HirakuCanvas {
                image: Handle::default(),
                size: UVec2::new(1920, 1080),
            })
            .init_resource::<crate::stage::runtime::StageRuntime>()
            .init_resource::<Time>()
            .init_resource::<Time<crate::scene::clock::SceneClock>>()
            .init_resource::<crate::dependencies::ScriptDependencies>()
            .insert_resource(runtime)
            .init_resource::<PendingScriptCommands>()
            .insert_resource(crate::vfs::VfsResource(std::sync::Arc::new(
                crate::vfs::HdpVfs::new(root),
            )))
            .insert_resource(settings)
            .init_resource::<crate::ui::UiModels>()
            .init_resource::<SceneSharedState>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<DialogueState>()
            .init_resource::<FastForward>()
            .init_resource::<SceneChoiceState>()
            .init_resource::<ScreenUiState>()
            .init_resource::<crate::ui::OverlayUiState>()
            .init_resource::<crate::scene::UiStyle>()
            .insert_resource(crate::scene::UiFonts {
                regular: Handle::default(),
                _fonts: vec![],
            })
            .init_resource::<crate::scene::FrontendState>()
            .init_resource::<AnimationState>()
            .init_resource::<PendingAnimationCancels>()
            .init_resource::<hiraku_video::VideoPlayer>()
            .init_resource::<PendingMovieWaits>()
            .init_resource::<crate::runtime_control::RuntimeControlStatus>()
            .init_resource::<crate::runtime_control::RuntimeExitPolicy>()
            .init_resource::<crate::scene::save_preview::SavePreview>()
            .init_resource::<crate::character::CharacterCatalog>()
            .init_resource::<crate::render::camera::CameraState>()
            .init_resource::<crate::render::camera::CameraTweenState>()
            .init_resource::<crate::render::camera::CameraShakeState>()
            .init_resource::<VoiceState>()
            .init_resource::<PendingCharacterShows>()
            .init_resource::<PendingWaits>()
            .init_resource::<StageState>()
            .init_resource::<crate::input::HirakuTextFocus>()
            .init_resource::<crate::texture::TextureCatalog>()
            .init_resource::<crate::glossary::TermCatalog>()
            .add_message::<HirakuActionInput>()
            .add_message::<crate::input::HirakuPointerInput>()
            .add_message::<crate::input::HirakuScrollInput>()
            .add_message::<crate::input::HirakuTextInput>()
            .add_message::<PointerClick>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_message::<bevy::app::AppExit>()
            .add_message::<crate::runtime_control::RuntimeExitRequested>()
            .add_systems(
                PreUpdate,
                (update_fast_forward, crate::scene::clock::advance).chain(),
            )
            .add_systems(
                Update,
                (
                    advance_dialogue_on_input,
                    crate::scene::poll_story_completions,
                    crate::scene::drive_story_runtime,
                    crate::scene::process_script_commands,
                    crate::scene::apply_animation_cancellations,
                    fast_forward_extra_lines_in_frame,
                )
                    .chain(),
            )
            .add_systems(
                PostUpdate,
                (
                    crate::scene::sync_scene_snapshot,
                    crate::scene::story_loops::capture,
                    crate::script::entry_baseline::capture_script_entry_baseline,
                    crate::scene::history::capture_checkpoint,
                )
                    .chain(),
            );

            // Pre-mount dialogue overlay so Say does not queue async UI preparation.
            let printer_root = app
                .world_mut()
                .spawn((
                    crate::scene::screen_ui::printer_visibility::PrinterUiRoot::default(),
                    crate::scene::ui_keyframes::Opacity(1.0),
                    Visibility::Inherited,
                ))
                .id();
            app.world_mut()
                .resource_mut::<crate::ui::OverlayUiState>()
                .roots
                .insert(
                    crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY.into(),
                    printer_root,
                );
            app.world_mut()
                .resource_mut::<ScriptRuntimeState>()
                .mounted_ui_overlays
                .insert(
                    crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY.into(),
                    crate::state::MountedUiOverlay {
                        component: "dialogue.hks".into(),
                        arguments: Vec::new(),
                    },
                );
            app
        };

        let root = std::env::current_dir().unwrap();

        // Case A: 12 lines + choice + post-choice line with `force_skip_unread = true`.
        let mut script_a = String::new();
        for i in 1..=12 {
            script_a.push_str(&format!("\"Alice\": \"Line {i}\"\n"));
        }
        script_a.push_str(
            r#"
            let pick = choice {
                option("Left") {}
                option("Right") {}
            }
            "Alice": "After choice"
            "#,
        );
        let mut app_a = build_app(&root, "multi_choice.hks", &script_a, true);
        // Frame 1: reach Line 1.
        app_a.update();
        assert_eq!(
            app_a.world().resource::<DialogueHistoryState>().entries.len(),
            1
        );

        // Hold Ctrl fast-forward and run 1 frame: must advance > 1 line in a single tick!
        app_a
            .world_mut()
            .write_message(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        app_a
            .world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(16));
        app_a.update();

        let entries_after_one_tick = app_a
            .world()
            .resource::<DialogueHistoryState>()
            .entries
            .len();
        assert!(
            entries_after_one_tick > 2,
            "Ctrl fast-forward must advance multiple dialogue lines in a single frame (got {entries_after_one_tick} total entries)"
        );
        // Every intermediate skipped line must retain its rollback checkpoint!
        {
            let history = app_a.world().resource::<DialogueHistoryState>();
            for (idx, record) in history.records.iter().enumerate() {
                assert!(
                    record.checkpoint.is_some(),
                    "intermediate line #{idx} must preserve its rollback checkpoint"
                );
            }
        }

        // Pump remaining frames until choice UI is prepared and waiting.
        for _ in 0..200 {
            app_a
                .world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(16));
            app_a.update();
            if app_a.world().resource::<SceneChoiceState>().waiting.is_some()
                || app_a
                    .world()
                    .resource::<ScriptRuntimeState>()
                    .story()
                    .is_some_and(|story| {
                        app_a
                            .world()
                            .resource::<ScriptRuntimeState>()
                            .pending_request()
                            .is_some_and(|req| story.awaits_choice(req))
                    })
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        // Must have stopped accurately at the choice after Line 12, never reaching "After choice".
        let history_a = app_a.world().resource::<DialogueHistoryState>();
        assert_eq!(history_a.entries.len(), 12);
        assert_eq!(history_a.entries.last().unwrap().text, "Line 12");
        assert!(
            !history_a.entries.iter().any(|e| e.text == "After choice"),
            "Ctrl fast-forward must never skip past a choice"
        );
        assert!(
            app_a.world().resource::<ScriptRuntimeState>().pending_request().is_some_and(|req| {
                app_a
                    .world()
                    .resource::<ScriptRuntimeState>()
                    .story()
                    .is_some_and(|story| story.awaits_choice(req))
            }),
            "story must be stopped cleanly on the choice boundary"
        );
        // Drop Case A's app (and any in-flight choice UI preparation lease) before starting Case B.
        drop(app_a);
        futures_lite::future::block_on(hiraku_storage::wait_for_durability())
            .expect("case A storage settled");

        // Case B: Unread gate when `!skip_unread && !force_skip_unread`.
        let script_b = "\"Alice\": \"Unread 1\"\n\"Alice\": \"Unread 2\"\n\"Alice\": \"Unread 3\"\n";
        let mut app_b = build_app(&root, "unread_gate.hks", script_b, false);
        app_b.update();
        assert_eq!(
            app_b.world().resource::<DialogueHistoryState>().entries.len(),
            1
        );

        app_b
            .world_mut()
            .write_message(HirakuActionInput(HirakuAction::FastForwardHeld(true)));
        for _ in 0..5 {
            app_b
                .world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(16));
            app_b.update();
        }
        assert_eq!(
            app_b.world().resource::<DialogueHistoryState>().entries.len(),
            1,
            "Ctrl fast-forward must stop at unread line 1 when forceSkipUnread is false"
        );
        assert!(
            !app_b.world().resource::<DialogueState>().fast_forward_held,
            "unread gate must clear fast_forward_held when forceSkipUnread is false"
        );
    }
}
