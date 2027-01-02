use crate::scene::screen_ui::{
    BTreeMap, ScreenComposition, ScreenUiButton, ScreenUiButtonText,
    ScreenUiImageButton, UiModels, UserSettings,
    printer_visibility,
};
use crate::scene::{
    DialogueHistoryState, DialogueState, SceneSharedState, StoredValue, UiEnabledBinding,
    UiProgressBinding, UiReactiveEnabledBinding, UiReactiveProgressBinding, UiReactiveTextBinding,
    UiReactiveVisibilityBinding, UiTextBinding, UiVisibilityBinding,
};
use crate::script::report_ui_value_error;
use bevy::prelude::*;

pub(crate) struct DialogueUiInputs {
    speaker: String,
    text: String,
    secondary_text: String,
    voice: String,
    summary: String,
    visible: bool,
    previously_read: bool,
    fast_forward: bool,
    auto: bool,
    revealed: usize,
    secondary_revealed: usize,
    fully_revealed: bool,
    can_advance: bool,
}

impl DialogueUiInputs {
    fn model(&self) -> StoredValue {
        StoredValue::Map(BTreeMap::from([
            ("speaker".into(), StoredValue::String(self.speaker.clone())),
            ("text".into(), StoredValue::String(self.text.clone())),
            ("voice".into(), StoredValue::String(self.voice.clone())),
            ("secondaryText".into(), StoredValue::String(self.secondary_text.clone())),
            ("summary".into(), StoredValue::String(self.summary.clone())),
            ("visible".into(), StoredValue::Bool(self.visible)),
            ("previouslyRead".into(), StoredValue::Bool(self.previously_read)),
            (
                "fastForwardEnabled".into(),
                StoredValue::Bool(self.fast_forward),
            ),
            ("autoEnabled".into(), StoredValue::Bool(self.auto)),
            (
                "revealedCharacters".into(),
                StoredValue::Int(self.revealed as i64),
            ),
            (
                "secondaryRevealedCharacters".into(),
                StoredValue::Int(self.secondary_revealed as i64),
            ),
            ("fullyRevealed".into(), StoredValue::Bool(self.fully_revealed)),
            ("canAdvance".into(), StoredValue::Bool(self.can_advance)),
        ]))
    }
}

#[derive(Default)]
pub(crate) struct BuiltinUiModelInputs {
    input: Option<crate::input::policy::InputMode>,
    dialogue: Option<DialogueUiInputs>,
    seek: [bool; 4],
    scene_titles: Option<std::sync::Arc<[String]>>,
    text_characters: usize,
    secondary_characters: usize,
    secondary_utterance_start: usize,
    localization_revision: u64,
    choice: Option<StoredValue>,
    choice_localization_revision: (u64, u64),
    profile: Option<(hiraku_storage::CacheStamp, u64)>,
    storage: Option<hiraku_storage::CacheStamp>,
    slot_view: Option<(hiraku_storage::CacheStamp, u64)>,
    history_lightweight_dirty: bool,
    history_heavy_dirty: bool,
    history_has_heavy: bool,
}

pub(crate) fn update_builtin_ui_models(
    mut redraw: crate::redraw::Redraw,
    compositions: Query<&ScreenComposition>,
    time: Res<Time>,
    printer: Query<&printer_visibility::PrinterUiRoot>,
    scene: Res<SceneSharedState>,
    dialogue_state: Res<DialogueState>,
    dialogue_history: Res<DialogueHistoryState>,
    runtime: Option<Res<crate::script::story::ScriptRuntimeState>>,
    user_settings: Res<UserSettings>,
    mut models: ResMut<UiModels>,
    mut previous: Local<BuiltinUiModelInputs>,
) {
    models.set_preferences(&user_settings);
    models.set_current_music(&scene.0);
    let query_revisions = crate::storage::ui_queries::revisions();
    models.set_query_revisions(query_revisions);
    if compositions
        .iter()
        .any(|composition| composition.renderer.observes_service("profile"))
    {
        let revision = crate::storage::profile::revision();
        if previous.profile != Some(revision) {
            previous.profile = Some(revision);
            models.invalidate_service("profile");
        }
    } else {
        previous.profile = None;
    }
    if compositions
        .iter()
        .any(|composition| composition.renderer.observes_service("storage"))
    {
        let revision = crate::storage::slots_revision();
        if previous.storage != Some(revision) {
            previous.storage = Some(revision);
            models.invalidate_service("storage");
        }
    } else {
        previous.storage = None;
    }
    if compositions.iter().any(|composition| composition.renderer.observes_service("slotView")) {
        let revision = (crate::storage::slots_revision(), query_revisions[1]);
        if previous.slot_view != Some(revision) {
            previous.slot_view = Some(revision);
            models.invalidate_service("slotView");
        }
    } else {
        previous.slot_view = None;
    }
    let elapsed = hiraku_script::ScriptDuration::from_nanos(
        i64::try_from(time.elapsed().as_nanos()).expect("UI elapsed clock must fit Duration"),
    );
    let observes_clock = compositions.iter().any(|composition| {
        composition
            .renderer
            .document
            .plan
            .read_globals
            .contains("time")
            || composition.renderer.observes_service("time")
    });
    if observes_clock {
        redraw.request_after(std::time::Duration::from_nanos(
            1_000_000_000 - time.elapsed().subsec_nanos() as u64,
        ));
    }
    if observes_clock || models.get("time").is_none() {
        let unix = hiraku_script::ScriptDuration::from_nanos(
            i64::try_from(crate::script::capabilities::system_time::now_unix_nanos())
                .unwrap_or(i64::MAX),
        );
        models.set(
            "time",
            StoredValue::Map(BTreeMap::from([
                ("elapsedSeconds".to_string(), StoredValue::Duration(elapsed)),
                ("unixSeconds".to_string(), StoredValue::Duration(unix)),
            ])),
        );
        if observes_clock {
            models.invalidate_service("time");
        }
    }

    if previous.input.as_ref().is_none_or(|previous| {
        previous.enabled != scene.0.input_mode.enabled
            || previous.permissions != scene.0.input_mode.permissions
    }) || models.get("input").is_none()
    {
        models.set("input", scene.0.input_mode.model());
        previous.input = Some(scene.0.input_mode.clone());
    }
    let dialogue = scene.0.dialogue.as_ref();
    let text = dialogue
        .map(|value| value.text.as_str())
        .unwrap_or_default();
    if previous
        .dialogue
        .as_ref()
        .is_none_or(|previous| previous.text != text)
    {
        previous.text_characters = hiraku_text::character_count(text);
    }
    let revealed = dialogue_state
        .reveal
        .as_ref()
        .map(|reveal| reveal.next_index)
        .unwrap_or(previous.text_characters);
    let fully_revealed = dialogue.is_some() && dialogue_state.partial_reveal().is_none();
    let speaker = dialogue
        .map(|value| value.speaker.as_str())
        .unwrap_or_default();
    let voice = dialogue.map_or("", |line| line.voice.as_str());
    let summary = dialogue.and_then(|line| line.summary.as_deref()).unwrap_or_default();
    // The page is the latest history entry; render its frozen records again.
    let secondary_text = dialogue
        .filter(|line| dialogue_history.entries.last().is_some_and(|entry| entry.text == line.text))
        .map_or_else(String::new, |_| dialogue_history.secondary_text(dialogue_history.entries.len() - 1, &models.localization));
    if previous
        .dialogue
        .as_ref()
        .is_none_or(|previous| previous.secondary_text != secondary_text)
    {
        let is_append = dialogue_state.utterance_start > 0
            && previous.dialogue.as_ref().is_some_and(|value| {
                !value.secondary_text.is_empty() && secondary_text.starts_with(&value.secondary_text)
            });
        let prev_chars = previous.secondary_characters;
        previous.secondary_characters = hiraku_text::character_count(&secondary_text);
        previous.secondary_utterance_start = if is_append { prev_chars } else { 0 };
    }
    let secondary_revealed = secondary_revealed_characters(
        dialogue_state.reveal.as_ref(),
        dialogue_state.utterance_start as usize,
        previous.secondary_characters,
        previous.secondary_utterance_start,
    );
    let previously_read = scene.0.reading.is_some_and(|p| p.previously_read);
    let spoken = scene.0.reading.map_or(!voice.is_empty(), |page| page.voiced)
        || (!text.is_empty() && user_settings.speech_available && user_settings.speak_unvoiced);
    let visible = dialogue.is_some()
        && !(user_settings.reading.theater && dialogue_state.auto_enabled
            && !dialogue_state.fast_forward_enabled && !dialogue_state.fast_forward_held
            && dialogue_history.seek.forward.is_none() && spoken)
        && printer
            .iter()
            .next()
            .map_or(scene.0.printer_visible, |printer| printer.presented());
    let fast_forward = dialogue_state.fast_forward_enabled || dialogue_state.fast_forward_held;
    let auto = dialogue_state.auto_enabled;
    let can_advance = dialogue_state.waiting.is_some();
    let unchanged = previous.dialogue.as_ref().is_some_and(|value| {
        value.speaker == speaker
            && value.text == text
            && value.secondary_text == secondary_text
            && value.voice == voice
            && value.summary == summary
            && value.visible == visible
            && value.previously_read == previously_read
            && value.fast_forward == fast_forward
            && value.auto == auto
            && value.revealed == revealed
            && value.secondary_revealed == secondary_revealed
            && value.fully_revealed == fully_revealed
            && value.can_advance == can_advance
    });
    if !unchanged || models.get("dialogue").is_none() {
        let next = DialogueUiInputs {
            speaker: speaker.to_owned(),
            text: text.to_owned(),
            secondary_text,
            voice: voice.to_owned(),
            summary: summary.to_owned(),
            visible,
            previously_read,
            fast_forward,
            auto,
            revealed,
            secondary_revealed,
            fully_revealed,
            can_advance,
        };
        models.set("dialogue", next.model());
        previous.dialogue = Some(next);
    }

    // Keep the active choice model synchronized with localization switches so
    // an open choice screen recomposes immediately in the newly active language.
    let choice_localization_revision = (
        models.localization.revision,
        models
            .service_revisions
            .get("localization")
            .copied()
            .unwrap_or_default(),
    );
    if previous.choice_localization_revision != choice_localization_revision
        || runtime.as_ref().is_some_and(|runtime| runtime.is_changed())
        || models.get("choice").is_none()
    {
        previous.choice_localization_revision = choice_localization_revision;
        if let Some(choice) = runtime
            .as_deref()
            .and_then(|runtime| runtime.story())
            .and_then(|story| story.active_choice_model(&models.localization))
        {
            if previous.choice.as_ref() != Some(&choice) || models.get("choice").is_none() {
                models.set("choice", choice.clone());
                previous.choice = Some(choice);
            }
        }
    }

    // History changes per utterance, not per frame or revealed character.
    // Skip rebuilding heavy history entries/text/scenes unless a mounted
    // screen actually observes those heavy fields (or whole `history`).
    let mut observes_history = false;
    let mut observes_heavy_history = false;
    for composition in &compositions {
        if composition.renderer.observes_history() {
            observes_history = true;
            if composition.renderer.observes_heavy_history() {
                observes_heavy_history = true;
                break;
            }
        }
    }
    let localization_revision = models.localization.revision;
    let scene_titles_unchanged = previous
        .scene_titles
        .as_ref()
        .is_some_and(|titles| std::sync::Arc::ptr_eq(titles, &scene.0.scene_titles));
    let history_data_changed =
        dialogue_history.is_changed() || previous.localization_revision != localization_revision;
    if !observes_history {
        if history_data_changed || !scene_titles_unchanged || models.get("history").is_none() {
            previous.history_lightweight_dirty = true;
            previous.history_heavy_dirty = true;
        }
        return;
    }
    let seek = runtime.as_deref().map_or([false; 4], |runtime| {
        dialogue_history
            .seek
            .available(runtime, &scene.0, &user_settings)
    });
    if observes_heavy_history {
        if !previous.history_heavy_dirty
            && previous.history_has_heavy
            && previous.seek == seek
            && !history_data_changed
            && models.get("history").is_some()
            && scene_titles_unchanged
        {
            return;
        }
        previous.history_heavy_dirty = false;
        previous.history_lightweight_dirty = false;
        previous.history_has_heavy = true;
        previous.seek = seek;
        previous.scene_titles = Some(scene.0.scene_titles.clone());
        previous.localization_revision = localization_revision;
        let history = dialogue_history.ui_model(&scene.0, seek, &models.localization);
        models.set("history", history);
        return;
    }
    if history_data_changed {
        previous.history_heavy_dirty = true;
    }
    if !previous.history_lightweight_dirty
        && !previous.history_has_heavy
        && previous.seek == seek
        && models.get("history").is_some()
        && scene_titles_unchanged
    {
        return;
    }
    previous.history_lightweight_dirty = false;
    if previous.history_has_heavy {
        previous.history_heavy_dirty = true;
        previous.history_has_heavy = false;
    }
    previous.seek = seek;
    previous.scene_titles = Some(scene.0.scene_titles.clone());
    let history = dialogue_history.lightweight_ui_model(&scene.0, seek);
    models.set("history", history);
}

impl DialogueHistoryState {
    /// Lightweight projection exposing only seek flags and current scene titles
    /// without materializing `entries`, `text`, or `scenes`.
    pub(crate) fn lightweight_ui_model(
        &self,
        scene: &crate::state::SceneSnapshot,
        seek: [bool; 4],
    ) -> StoredValue {
        StoredValue::Map(BTreeMap::from([
            ("entries".into(), StoredValue::Array(Vec::new())),
            ("text".into(), StoredValue::String(String::new())),
            (
                "currentSceneTitles".into(),
                StoredValue::Array(
                    scene
                        .scene_titles
                        .iter()
                        .cloned()
                        .map(StoredValue::String)
                        .collect(),
                ),
            ),
            ("scenes".into(), StoredValue::Array(Vec::new())),
            ("canPreviousScene".into(), StoredValue::Bool(seek[0])),
            ("canPreviousChoice".into(), StoredValue::Bool(seek[1])),
            ("canNextScene".into(), StoredValue::Bool(seek[2])),
            ("canNextChoice".into(), StoredValue::Bool(seek[3])),
        ]))
    }

    /// Project the recorder, including its stable IDs, into the authored history UI.
    pub(crate) fn ui_model(&self, scene: &crate::state::SceneSnapshot, seek: [bool; 4], localization: &crate::localization::Localization) -> StoredValue {
        let entries = self.entries.iter().enumerate().map(|(index, entry)| {
            let record = self.records.get(index);
            StoredValue::Map(BTreeMap::from([
                ("id".into(), StoredValue::Int(record.map_or(0, |r| r.id as i64))),
                ("canRollback".into(), StoredValue::Bool(record.is_some_and(|r| r.checkpoint.is_some()))),
                ("speaker".into(), StoredValue::String(entry.speaker.clone())),
                ("text".into(), StoredValue::String(entry.text.clone())),
                ("secondaryText".into(), StoredValue::String(self.secondary_text(index, localization))),
                ("voice".into(), StoredValue::String(entry.voice.clone())),
                ("summary".into(), StoredValue::String(entry.summary.clone().unwrap_or_default())),
            ]))
        }).collect();
        let mut text = String::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if index > 0 { text.push_str("\n\n"); }
            if !entry.speaker.is_empty() {
                text.push_str(&entry.speaker);
                text.push('\n');
            }
            text.push_str(&entry.text);
        }
        StoredValue::Map(BTreeMap::from([
            ("entries".into(), StoredValue::Array(entries)),
            ("text".into(), StoredValue::String(text)),
            ("currentSceneTitles".into(), StoredValue::Array(scene.scene_titles.iter().cloned().map(StoredValue::String).collect())),
            ("scenes".into(), self.seek.scene_rows(seek[0] || seek[1])),
            ("canPreviousScene".into(), StoredValue::Bool(seek[0])),
            ("canPreviousChoice".into(), StoredValue::Bool(seek[1])),
            ("canNextScene".into(), StoredValue::Bool(seek[2])),
            ("canNextChoice".into(), StoredValue::Bool(seek[3])),
        ]))
    }

    /// An entry in the second language, or empty when none is selected or the
    /// entry predates its text records (old saves).
    pub(crate) fn secondary_text(&self, index: usize, localization: &crate::localization::Localization) -> String {
        let (Some(secondary), Some(record)) = (localization.secondary(), self.records.get(index)) else {
            return String::new();
        };
        if self.records.len() != self.entries.len() {
            return String::new();
        }
        record.text.iter()
            .map(|part| crate::script::text::render_text(part, &secondary).unwrap_or_else(|_| part.source.clone()))
            .collect()
    }
}

pub(crate) fn update_ui_text_bindings(
    models: Res<UiModels>,
    mut text_bindings: Query<(
        &mut UiTextBinding,
        &mut Text,
        Option<&mut crate::scene::rich_text::RichTextSource>,
    )>,
    mut visibility_bindings: Query<(&mut UiVisibilityBinding, &mut Visibility)>,
    mut button_bindings: Query<
        (
            &mut UiEnabledBinding,
            &mut ScreenUiButton,
            &mut BackgroundColor,
        ),
        Without<ScreenUiImageButton>,
    >,
    mut image_button_bindings: Query<
        (&mut UiEnabledBinding, &mut ScreenUiImageButton),
        Without<ScreenUiButton>,
    >,
    mut progress_bindings: Query<(&mut UiProgressBinding, &mut Node)>,
    mut button_texts: Query<&mut TextColor, With<ScreenUiButtonText>>,
) {
    let revision = models.revision();
    for (mut binding, mut text, rich) in &mut text_bindings {
        if binding.rendered_revision == revision {
            continue;
        }
        let rendered = expand_model_template(&binding.template, &models);
        if let Some(mut rich) = rich {
            if rich.source != rendered {
                rich.source = rendered;
            }
        } else if text.0 != rendered {
            text.0 = rendered;
        }
        binding.rendered_revision = revision;
    }
    for (mut binding, mut visibility) in &mut visibility_bindings {
        if binding.rendered_revision == revision {
            continue;
        }
        if let Some(visible) = models.get(&binding.signal).and_then(StoredValue::as_bool) {
            *visibility = if visible {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            };
        }
        binding.rendered_revision = revision;
    }
    for (mut binding, mut button, mut background) in &mut button_bindings {
        if binding.rendered_revision == revision {
            continue;
        }
        if let Some(enabled) = models.get(&binding.signal).and_then(StoredValue::as_bool) {
            button.enabled = enabled;
            *background = if enabled {
                button.normal_background
            } else {
                button.insensitive_background
            }
            .into();
            if let Some(text_entity) = button.text_entity
                && let Ok(mut color) = button_texts.get_mut(text_entity)
            {
                *color = if enabled {
                    button.normal_text_color
                } else {
                    button.insensitive_text_color
                }
                .into();
            }
        }
        binding.rendered_revision = revision;
    }
    for (mut binding, mut button) in &mut image_button_bindings {
        if binding.rendered_revision == revision {
            continue;
        }
        if let Some(enabled) = models.get(&binding.signal).and_then(StoredValue::as_bool) {
            button.enabled = enabled;
        }
        binding.rendered_revision = revision;
    }
    for (mut binding, mut node) in &mut progress_bindings {
        if binding.rendered_revision == revision {
            continue;
        }
        if let Some(value) = models.get(&binding.signal).and_then(StoredValue::as_number) {
            let span = (binding.max - binding.min).max(f32::EPSILON);
            let progress = ((value as f32 - binding.min) / span).clamp(0.0, 1.0);
            node.width = percent(progress * 100.0);
        }
        binding.rendered_revision = revision;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReactiveGeoSlot {
    Width,
    Height,
    PositionX,
    PositionY,
}

#[derive(Component)]
pub(crate) struct UiReactiveGeometry {
    pub(crate) base_node: Node,
    pub(crate) layout: crate::ui::ScreenLayout,
    pub(crate) parent_ctx: super::materialization::ParentLayoutContext,
    pub(crate) is_authored_root: bool,
    pub(crate) scroll_viewport: Option<crate::ui::Axis>,
    pub(crate) placement_visual: Option<Entity>,
    pub(crate) text_leaf: Option<Entity>,
    pub(crate) button_normal_group: Option<Entity>,
    pub(crate) slots: Vec<(ReactiveGeoSlot, crate::ui::PropertyComputation, u64)>,
}

/// Per-property reactive layout updates recompute the full `Node` from `ScreenLayout`
/// so switching units (e.g. `.pct(50)` -> `.fit`) never leaves stale properties behind.
pub(crate) fn update_ui_geometry(
    evaluator: Local<crate::script::ui::UiPropertyEvaluator>,
    models: Res<UiModels>,
    safe_area_insets: Option<Res<crate::ui::UiSafeAreaInsets>>,
    parents: Query<&ChildOf>,
    states: Query<&crate::scene::widgets::UiLocalState>,
    retained: Query<&super::ScreenComposition, With<super::RetainedProjection>>,
    mut nodes: Query<(
        Entity,
        &mut UiReactiveGeometry,
        &mut Node,
        Option<&mut ScreenUiImageButton>,
        Option<&super::UiSafeAreaTarget>,
        Option<&super::UiButtonContent>,
    )>,
    mut visual_nodes: Query<&mut Node, Without<UiReactiveGeometry>>,
    mut redraw: crate::redraw::Redraw,
) {
    let current_insets = safe_area_insets.as_deref().copied().unwrap_or_default();
    let retained_structural = |mut entity: Entity| -> Option<&super::ScreenComposition> {
        loop {
            if let Ok(composition) = retained.get(entity) {
                return Some(composition);
            }
            let Ok(parent) = parents.get(entity) else {
                return None;
            };
            entity = parent.parent();
        }
    };
    for (entity, mut geometry, mut node, mut button, safe_area_target, button_content) in &mut nodes {
        let retained_composition = retained_structural(entity);
        let mut updated = false;
        let geometry = &mut *geometry;
        let layout = &mut geometry.layout;
        geometry.slots.retain_mut(|(slot, expression, revision)| {
            if let Some(composition) = retained_composition
                && expression.dependencies.iter().any(|name| {
                    composition
                        .renderer
                        .document
                        .plan
                        .structural_globals
                        .contains(name)
                })
            {
                return true;
            }
            let changed = refresh_local_binding(entity, expression, &parents, &states);
            if *revision == models.revision() && !changed {
                return true;
            }
            let models_changed =
                crate::script::ui::refresh_ui_property_models(expression, &models);
            if *revision != u64::MAX && !changed && !models_changed {
                *revision = models.revision();
                return true;
            }
            *revision = models.revision();
            let decoded = evaluator.evaluate(expression, &models).and_then(|value| {
                let res = match slot {
                    ReactiveGeoSlot::Width => {
                        crate::script::ui::decode_reactive_size_dim(&value, "UI width")
                    }
                    ReactiveGeoSlot::Height => {
                        crate::script::ui::decode_reactive_size_dim(&value, "UI height")
                    }
                    ReactiveGeoSlot::PositionX => {
                        crate::script::ui::decode_reactive_position_dim(&value, "UI position x")
                    }
                    ReactiveGeoSlot::PositionY => {
                        crate::script::ui::decode_reactive_position_dim(&value, "UI position y")
                    }
                };
                res.map_err(|error| crate::script::ui::UiVmError::Invalid(error.to_string()))
            });
            match decoded {
                Ok(len) => {
                    match slot {
                        ReactiveGeoSlot::Width => layout.width = Some(len),
                        ReactiveGeoSlot::Height => layout.height = Some(len),
                        ReactiveGeoSlot::PositionX => {
                            layout.positioned = true;
                            layout.position_x = Some(len);
                        }
                        ReactiveGeoSlot::PositionY => {
                            layout.positioned = true;
                            layout.position_y = Some(len);
                        }
                    }
                    updated = true;
                    true
                }
                Err(error) => {
                    error.report_property("UI geometry failed");
                    true
                }
            }
        });
        if updated {
            let mut next = if let Some(visual_entity) = geometry.placement_visual {
                let placement = super::materialization::build_placement_node(
                    &geometry.base_node,
                    &geometry.layout,
                    geometry.is_authored_root,
                );
                if let Ok(mut visual_node) = visual_nodes.get_mut(visual_entity) {
                    let target_w = if placement.width != Val::Auto {
                        percent(100.0)
                    } else {
                        Val::Auto
                    };
                    let target_h = if placement.height != Val::Auto {
                        percent(100.0)
                    } else {
                        Val::Auto
                    };
                    if visual_node.width != target_w {
                        visual_node.width = target_w;
                    }
                    if visual_node.height != target_h {
                        visual_node.height = target_h;
                    }
                }
                placement
            } else {
                super::materialization::build_node_style(
                    geometry.base_node.clone(),
                    &geometry.layout,
                    geometry.parent_ctx,
                    geometry.is_authored_root,
                    geometry.scroll_viewport,
                    false,
                )
            };
            // P1-5: Re-apply active `.safeArea()` insets whenever reactive
            // geometry rebuilds the node's padding.
            if let Some(target) = safe_area_target {
                next.padding = super::safe_area_padding(target, current_insets);
                if let Some(content) = button_content {
                    for layer in [content.hovered, content.pressed].into_iter().flatten() {
                        if let Ok(mut layer_node) = visual_nodes.get_mut(layer) {
                            if layer_node.left != next.padding.left {
                                layer_node.left = next.padding.left;
                            }
                            if layer_node.right != next.padding.right {
                                layer_node.right = next.padding.right;
                            }
                            if layer_node.top != next.padding.top {
                                layer_node.top = next.padding.top;
                            }
                            if layer_node.bottom != next.padding.bottom {
                                layer_node.bottom = next.padding.bottom;
                            }
                        }
                    }
                }
            }
            // R2-P2-3: Recompute stateful button `normal_parent` Auto/100% sizing
            // whenever reactive width/height switches between `.fit` and definite sizes.
            if let Some(normal_group) = geometry.button_normal_group
                && let Ok(mut normal_node) = visual_nodes.get_mut(normal_group)
            {
                let target_w = if next.width != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                let target_h = if next.height != Val::Auto {
                    percent(100.0)
                } else {
                    Val::Auto
                };
                if normal_node.width != target_w {
                    normal_node.width = target_w;
                }
                if normal_node.height != target_h {
                    normal_node.height = target_h;
                }
            }
            // P1-4: Sync inner text leaf sizing whenever reactive width constraints change.
            if let Some(leaf_entity) = geometry.text_leaf
                && !geometry.layout.text_fit
                && let Ok(mut leaf_node) = visual_nodes.get_mut(leaf_entity)
            {
                let next_leaf = super::materialization::text_leaf_node(
                    &geometry.layout,
                    geometry.parent_ctx,
                    geometry.is_authored_root,
                );
                leaf_node.set_if_neq(next_leaf);
            }
            if let Some(button) = button.as_deref_mut()
                && button.normal_node != next
            {
                button.normal_node = next.clone();
            }
            node.set_if_neq(next);
            redraw.request();
        }
    }
}

pub(crate) fn update_ui_reactive_bindings(
    evaluator: Local<crate::script::ui::UiPropertyEvaluator>,
    mut redraw: crate::redraw::Redraw,
    models: Res<UiModels>,
    parents: Query<&ChildOf>,
    local_states: Query<&crate::scene::widgets::UiLocalState>,
    mut text_bindings: Query<(
        Entity,
        &mut UiReactiveTextBinding,
        &mut Text,
        Option<&mut crate::scene::rich_text::RichTextSource>,
    )>,
    mut visibility_bindings: Query<(Entity, &mut UiReactiveVisibilityBinding, &mut Visibility)>,
    mut opacity_bindings: Query<(
        Entity,
        &mut crate::ui::UiReactiveOpacityBinding,
        &mut crate::scene::ui_keyframes::Opacity,
    )>,
    mut button_bindings: Query<
        (
            Entity,
            &mut UiReactiveEnabledBinding,
            &mut ScreenUiButton,
            &mut BackgroundColor,
        ),
        Without<ScreenUiImageButton>,
    >,
    mut image_button_bindings: Query<
        (
            Entity,
            &mut UiReactiveEnabledBinding,
            &mut ScreenUiImageButton,
        ),
        Without<ScreenUiButton>,
    >,
    mut progress_bindings: Query<(Entity, &mut UiReactiveProgressBinding, &mut Node)>,
    mut button_texts: Query<&mut TextColor, With<ScreenUiButtonText>>,
) {
    let revision = models.revision();
    for (entity, mut binding, mut text, rich) in &mut text_bindings {
        let changed =
            refresh_local_binding(entity, &mut binding.expression, &parents, &local_states);
        if binding.rendered_revision == revision && !changed {
            continue;
        }
        let models_changed =
            crate::script::ui::refresh_ui_property_models(&mut binding.expression, &models);
        if binding.rendered_revision != u64::MAX && !changed && !models_changed {
            binding.rendered_revision = revision;
            continue;
        }
        let rendered = match evaluator.evaluate(&binding.expression, &models) {
            Ok(hiraku_script::Value::String(value)) => Some(value),
            Ok(hiraku_script::Value::TextTemplate(template)) => {
                match crate::script::text::render(&template, &models.localization) {
                    Ok((_, value)) => Some(value),
                    Err(error) => {
                        crate::script::emit_script_diagnostic(
                            "reactive UI text failed",
                            &error.to_string(),
                        );
                        None
                    }
                }
            }
            Ok(value) => {
                report_ui_value_error("Reactive UI text", "String or TextTemplate", &value);
                None
            }
            Err(error) => {
                error.report_property("reactive UI text failed");
                None
            }
        };
        if let Some(value) = rendered {
            if let Some(mut rich) = rich {
                if rich.source != value {
                    rich.source = value;
                }
            } else if text.0 != value {
                text.0 = value;
            }
        }
        binding.rendered_revision = revision;
    }
    for (entity, mut binding, mut visibility) in &mut visibility_bindings {
        let changed =
            refresh_local_binding(entity, &mut binding.expression, &parents, &local_states);
        if binding.rendered_revision == revision && !changed {
            continue;
        }
        let models_changed =
            crate::script::ui::refresh_ui_property_models(&mut binding.expression, &models);
        if binding.rendered_revision != u64::MAX && !changed && !models_changed {
            binding.rendered_revision = revision;
            continue;
        }
        match evaluator.evaluate(&binding.expression, &models) {
            Ok(hiraku_script::Value::Bool(visible)) => {
                *visibility = if visible {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
            }
            Ok(value) => report_ui_value_error("Reactive UI visibility", "Bool", &value),
            Err(error) => error.report_property("reactive UI visibility failed"),
        }
        binding.rendered_revision = revision;
    }
    for (entity, mut binding, mut opacity) in &mut opacity_bindings {
        let changed =
            refresh_local_binding(entity, &mut binding.expression, &parents, &local_states);
        if binding.rendered_revision == revision && !changed {
            continue;
        }
        let models_changed =
            crate::script::ui::refresh_ui_property_models(&mut binding.expression, &models);
        if binding.rendered_revision != u64::MAX && !changed && !models_changed {
            binding.rendered_revision = revision;
            continue;
        }
        match evaluator.evaluate(&binding.expression, &models) {
            Ok(hiraku_script::Value::Number(value)) if value.is_finite() => {
                let next = (value as f32).clamp(0.0, 1.0);
                if (opacity.0 - next).abs() > 1e-4 || (next == 0.0 && opacity.0 != 0.0) || (next == 1.0 && opacity.0 != 1.0) {
                    opacity.0 = next;
                    redraw.request();
                }
            }
            Ok(value) => report_ui_value_error("Reactive UI opacity", "Float", &value),
            Err(error) => error.report_property("reactive UI opacity failed"),
        }
        binding.rendered_revision = revision;
    }
    for (entity, mut binding, mut button, mut background) in &mut button_bindings {
        let changed =
            refresh_local_binding(entity, &mut binding.expression, &parents, &local_states);
        if binding.rendered_revision == revision && !changed {
            continue;
        }
        let models_changed =
            crate::script::ui::refresh_ui_property_models(&mut binding.expression, &models);
        if binding.rendered_revision != u64::MAX && !changed && !models_changed {
            binding.rendered_revision = revision;
            continue;
        }
        match evaluator.evaluate(&binding.expression, &models) {
            Ok(hiraku_script::Value::Bool(enabled)) => {
                button.enabled = enabled;
                *background = if enabled {
                    button.normal_background
                } else {
                    button.insensitive_background
                }
                .into();
                if let Some(text_entity) = button.text_entity
                    && let Ok(mut color) = button_texts.get_mut(text_entity)
                {
                    *color = if enabled {
                        button.normal_text_color
                    } else {
                        button.insensitive_text_color
                    }
                    .into();
                }
            }
            Ok(value) => report_ui_value_error("Reactive UI button enabled", "Bool", &value),
            Err(error) => {
                error.report_property("reactive UI enabled expression failed");
                button.enabled = false;
                *background = button.insensitive_background.into();
                if let Some(text_entity) = button.text_entity
                    && let Ok(mut color) = button_texts.get_mut(text_entity)
                {
                    *color = button.insensitive_text_color.into();
                }
            }
        }
        binding.rendered_revision = revision;
    }
    for (entity, mut binding, mut button) in &mut image_button_bindings {
        let changed =
            refresh_local_binding(entity, &mut binding.expression, &parents, &local_states);
        if binding.rendered_revision == revision && !changed {
            continue;
        }
        let models_changed =
            crate::script::ui::refresh_ui_property_models(&mut binding.expression, &models);
        if binding.rendered_revision != u64::MAX && !changed && !models_changed {
            binding.rendered_revision = revision;
            continue;
        }
        match evaluator.evaluate(&binding.expression, &models) {
            Ok(hiraku_script::Value::Bool(enabled)) => button.enabled = enabled,
            Ok(value) => report_ui_value_error("Reactive UI image button enabled", "Bool", &value),
            Err(error) => {
                error.report_property("reactive UI enabled expression failed");
                button.enabled = false;
            }
        }
        binding.rendered_revision = revision;
    }
    for (entity, mut binding, mut node) in &mut progress_bindings {
        let changed =
            refresh_local_binding(entity, &mut binding.expression, &parents, &local_states);
        if binding.rendered_revision == revision && !changed {
            continue;
        }
        let models_changed =
            crate::script::ui::refresh_ui_property_models(&mut binding.expression, &models);
        if binding.rendered_revision != u64::MAX && !changed && !models_changed {
            binding.rendered_revision = revision;
            continue;
        }
        match evaluator.evaluate(&binding.expression, &models) {
            Ok(hiraku_script::Value::Number(value)) => {
                let span = (binding.max - binding.min).max(f32::EPSILON);
                let progress = ((value as f32 - binding.min) / span).clamp(0.0, 1.0);
                node.width = percent(progress * 100.0);
            }
            Ok(value) => report_ui_value_error("Reactive UI progress", "Float", &value),
            Err(error) => error.report_property("reactive UI progress failed"),
        }
        binding.rendered_revision = revision;
    }
}

pub(crate) fn refresh_local_binding(
    mut entity: Entity,
    expression: &mut crate::ui::PropertyComputation,
    parents: &Query<&ChildOf>,
    local_states: &Query<&crate::scene::widgets::UiLocalState>,
) -> bool {
    loop {
        if let Ok(local) = local_states.get(entity) {
            let mut changed = false;
            for (name, value) in &local.0 {
                if !expression.dependencies.contains(name) {
                    continue;
                }
                if expression.globals.get(name) != Some(value) {
                    expression.globals.insert(name.clone(), value.clone());
                    changed = true;
                }
            }
            return changed;
        }
        let Ok(parent) = parents.get(entity) else {
            return false;
        };
        entity = parent.parent();
    }
}

pub(crate) fn expand_model_template(template: &str, models: &UiModels) -> String {
    let mut output = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let key = &after[..end];
        if let Some(value) = models.get(key) {
            output.push_str(&value.display());
        } else {
            output.push_str("${");
            output.push_str(key);
            output.push('}');
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    output
}

fn secondary_revealed_characters(
    reveal: Option<&crate::scene::dialogue::DialogueRevealState>,
    primary_utterance_start: usize,
    secondary_total: usize,
    secondary_utterance_start: usize,
) -> usize {
    let Some(reveal) = reveal else {
        return secondary_total;
    };
    if reveal.next_index >= reveal.total_chars {
        return secondary_total;
    }
    let primary_span = reveal.total_chars.saturating_sub(primary_utterance_start);
    let secondary_start = secondary_utterance_start.min(secondary_total);
    let secondary_span = secondary_total.saturating_sub(secondary_start);
    if primary_span == 0 {
        return secondary_total;
    }
    let done = reveal
        .next_index
        .saturating_sub(primary_utterance_start)
        .min(primary_span);
    let sub = if reveal.interval > 0.0 {
        (reveal.accumulator / reveal.interval).clamp(0.0, 1.0) as f64
    } else {
        0.0
    };
    let fraction = ((done as f64 + sub) / primary_span as f64).clamp(0.0, 1.0);
    secondary_start + ((fraction * secondary_span as f64).floor() as usize).min(secondary_span)
}

#[cfg(test)]
mod tests {
    use super::secondary_revealed_characters;
    use crate::scene::dialogue::DialogueRevealState;

    #[test]
    fn secondary_reveal_tracks_primary_proportionally_across_fresh_and_appended_pages() {
        let reveal = DialogueRevealState {
            spans: Vec::new(),
            next_index: 5,
            total_chars: 20,
            accumulator: 0.015,
            interval: 0.03,
            fade_seconds: 0.0,
            animation_id: None,
        };
        // 5.5 / 20 = 0.275; 0.275 * 60 = 16.5 -> 16 characters revealed smoothly.
        assert_eq!(secondary_revealed_characters(Some(&reveal), 0, 60, 0), 16);
        // Retained page append: first 10 primary / 30 secondary already shown;
        // reveal at 15.0 / 20 -> 50% of the appended 20 secondary chars = 40.
        let appended = DialogueRevealState {
            spans: Vec::new(),
            next_index: 15,
            total_chars: 20,
            accumulator: 0.0,
            interval: 0.03,
            fade_seconds: 0.0,
            animation_id: None,
        };
        assert_eq!(secondary_revealed_characters(Some(&appended), 10, 50, 30), 40);
        // Completed or instant reveal exposes the entire secondary line.
        assert_eq!(secondary_revealed_characters(None, 0, 60, 0), 60);
    }

    #[test]
    fn idle_history_model_skips_rebuild_until_history_screen_mounts() {
        use super::*;
        use crate::glossary::TermCatalog;
        use crate::script::ui::{UiContext, evaluate_ui_component_named_with_args};
        use crate::state::DialogueSnapshot;
        use crate::texture::TextureCatalog;

        let compile_composition = |source: &str| {
            let context = UiContext::new(BTreeMap::from([
                ("dialogue".into(), crate::scene::initial_dialogue_model(None)),
                ("history".into(), crate::scene::initial_history_model(None)),
            ]));
            let screen = evaluate_ui_component_named_with_args(
                "memory://history_idle.hks",
                source,
                context,
                &TextureCatalog::default(),
                &TermCatalog::default(),
                &[StoredValue::Map(BTreeMap::new())],
            )
            .expect("compile test UI screen");
            ScreenComposition {
                renderer: screen
                    .composition
                    .expect("compiled screen carries composition"),
                rendered: BTreeMap::new(),
            }
        };

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<SceneSharedState>()
            .init_resource::<DialogueState>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<UserSettings>()
            .init_resource::<UiModels>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update_builtin_ui_models);

        // Mount a dialogue-only screen that does NOT observe `history`.
        app.world_mut()
            .spawn(compile_composition(r#"box { text(dialogue.text) }"#));

        for i in 1..=5 {
            app.world_mut()
                .resource_mut::<DialogueHistoryState>()
                .push(DialogueSnapshot {
                    speaker: "Alice".into(),
                    text: format!("Line {i}"),
                    ..Default::default()
                });
            app.update();
            assert!(
                app.world().resource::<UiModels>().get("history").is_none(),
                "history model must not be built while no mounted screen observes `history` (line {i})"
            );
        }

        // Mount a screen observing `history`: `models["history"]` populates immediately.
        let history_screen = app
            .world_mut()
            .spawn(compile_composition(r#"box { text(history.text) }"#))
            .id();
        app.update();

        assert_eq!(
            app.world()
                .resource::<UiModels>()
                .get("history.text")
                .cloned(),
            Some(StoredValue::String(
                "Alice\nLine 1\n\nAlice\nLine 2\n\nAlice\nLine 3\n\nAlice\nLine 4\n\nAlice\nLine 5"
                    .into()
            ))
        );

        // While the history screen remains mounted, a new utterance refreshes `models["history"]`.
        app.world_mut()
            .resource_mut::<DialogueHistoryState>()
            .push(DialogueSnapshot {
                speaker: "Bob".into(),
                text: "Line 6".into(),
                ..Default::default()
            });
        app.update();
        let updated_text = app
            .world()
            .resource::<UiModels>()
            .get("history.text")
            .and_then(|v| match v {
                StoredValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .expect("updated history text");
        assert!(updated_text.contains("Bob\nLine 6"));

        // Unmount history screen -> subsequent utterances skip rebuilding `models["history"]` again.
        app.world_mut().despawn(history_screen);
        app.world_mut()
            .resource_mut::<DialogueHistoryState>()
            .push(DialogueSnapshot {
                speaker: "Bob".into(),
                text: "Line 7".into(),
                ..Default::default()
            });
        app.update();
        let frozen_text = app
            .world()
            .resource::<UiModels>()
            .get("history.text")
            .and_then(|v| match v {
                StoredValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .expect("previously populated history text");
        assert!(
            !frozen_text.contains("Line 7"),
            "history model must stop rebuilding after history screen unmounts"
        );

        // Remount history screen -> Line 7 appears immediately.
        app.world_mut()
            .spawn(compile_composition(r#"box { text(history.text) }"#));
        app.update();
        let refreshed_text = app
            .world()
            .resource::<UiModels>()
            .get("history.text")
            .and_then(|v| match v {
                StoredValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .expect("refreshed history text");
        assert!(refreshed_text.contains("Line 7"));
    }

    #[test]
    fn lightweight_history_flags_skip_heavy_entries_until_entries_observer_mounts() {
        use super::*;
        use crate::glossary::TermCatalog;
        use crate::script::ui::{UiContext, evaluate_ui_component_named_with_args};
        use crate::state::DialogueSnapshot;
        use crate::texture::TextureCatalog;

        let compile_composition = |path: &str, source: &str| {
            let context = UiContext::new(BTreeMap::from([
                ("dialogue".into(), crate::scene::initial_dialogue_model(None)),
                ("history".into(), crate::scene::initial_history_model(None)),
            ]));
            let screen = evaluate_ui_component_named_with_args(
                path,
                source,
                context,
                &TextureCatalog::default(),
                &TermCatalog::default(),
                &[StoredValue::Map(BTreeMap::new())],
            )
            .expect("compile test UI screen");
            ScreenComposition {
                renderer: screen
                    .composition
                    .expect("compiled screen carries composition"),
                rendered: BTreeMap::new(),
            }
        };

        let dialogue_screen = compile_composition(
            "memory://dialogue_seek_only.hks",
            r#"
            box {
                button { text("Prev") }.enabled(history.canPreviousScene)
                button { text("Next") }.enabled(history.canNextScene)
            }
            "#,
        );
        assert!(dialogue_screen.renderer.observes_history());
        assert!(
            !dialogue_screen.renderer.observes_heavy_history(),
            "reading only history.canPreviousScene/canNextScene must be lightweight"
        );

        let entries_screen = compile_composition(
            "memory://history_entries_modal.hks",
            r#"
            box {
                let n = count(history.entries)
                text(f"entries: {n}")
            }
            "#,
        );
        assert!(entries_screen.renderer.observes_history());
        assert!(
            entries_screen.renderer.observes_heavy_history(),
            "reading history.entries must require heavy history materialization"
        );

        let whole_history_screen = compile_composition(
            "memory://history_whole_escape.hks",
            r#"
            box {
                let h = history
                button { text("Prev") }.enabled(h.canPreviousScene)
            }
            "#,
        );
        assert!(whole_history_screen.renderer.observes_heavy_history());

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<SceneSharedState>()
            .init_resource::<DialogueState>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<UserSettings>()
            .init_resource::<UiModels>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update_builtin_ui_models);

        app.world_mut().spawn(dialogue_screen);
        app.update();
        let baseline_rev = app.world().resource::<UiModels>().revision();
        assert_eq!(
            app.world().resource::<UiModels>().get("history.entries"),
            Some(&StoredValue::Array(Vec::new()))
        );
        assert_eq!(
            app.world()
                .resource::<UiModels>()
                .get("history.canPreviousScene"),
            Some(&StoredValue::Bool(false))
        );

        // Push 5 utterances while only the lightweight screen is mounted:
        // heavy entries must stay empty and UiModels revision must not bump for history.
        for i in 1..=5 {
            app.world_mut()
                .resource_mut::<DialogueHistoryState>()
                .push(DialogueSnapshot {
                    speaker: "Alice".into(),
                    text: format!("Line {i}"),
                    ..Default::default()
                });
            app.update();
            assert_eq!(
                app.world().resource::<UiModels>().get("history.entries"),
                Some(&StoredValue::Array(Vec::new())),
                "lightweight dialogue screen must not materialize history.entries (line {i})"
            );
            assert_eq!(
                app.world().resource::<UiModels>().revision(),
                baseline_rev,
                "pushing utterances while only seek flags are observed must not bump UiModels revision"
            );
        }

        // Mounting the History modal immediately populates full entries.
        let modal = app.world_mut().spawn(entries_screen).id();
        app.update();
        let entries_len = match app.world().resource::<UiModels>().get("history.entries") {
            Some(StoredValue::Array(entries)) => entries.len(),
            other => panic!("expected populated history.entries, got {other:?}"),
        };
        assert_eq!(entries_len, 5);

        // Closing the History modal while the dialogue screen stays mounted shrinks back
        // to lightweight history and keeps skipping heavy rebuilds on new lines.
        app.world_mut().despawn(modal);
        app.update();
        assert_eq!(
            app.world().resource::<UiModels>().get("history.entries"),
            Some(&StoredValue::Array(Vec::new())),
            "closing heavy modal must shrink UiModels[\"history\"] back to lightweight"
        );
        let post_close_rev = app.world().resource::<UiModels>().revision();
        app.world_mut()
            .resource_mut::<DialogueHistoryState>()
            .push(DialogueSnapshot {
                speaker: "Bob".into(),
                text: "Line 6".into(),
                ..Default::default()
            });
        app.update();
        assert_eq!(app.world().resource::<UiModels>().revision(), post_close_rev);

        // Re-opening the History modal immediately populates all 6 entries.
        app.world_mut().spawn(compile_composition(
            "memory://history_entries_modal_reopen.hks",
            r#"box { text(f"entries: {count(history.entries)}") }"#,
        ));
        app.update();
        let reopened_len = match app.world().resource::<UiModels>().get("history.entries") {
            Some(StoredValue::Array(entries)) => entries.len(),
            other => panic!("expected populated history.entries on reopen, got {other:?}"),
        };
        assert_eq!(reopened_len, 6);
    }
}
