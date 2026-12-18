use crate::scene::command_runtime::{AnimationState, DialogueCommand, DialogueHistoryState, DialogueRoot, DialogueState, HintText, LineText, SceneSharedState, SpeakerText, UiFonts, UiStyle, warn};
use bevy::prelude::*;
use crate::{scene::dialogue::{complete_dialogue_wait, set_dialogue_line_text, set_dialogue_model_reveal, PendingDialogueAdvance, append_dialogue_line_text, append_dialogue_model_reveal}, state::DialogueSnapshot};

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_dialogue_command(
    command: DialogueCommand,
    commands: &mut Commands,
    dialogue_state: &mut DialogueState,
    dialogue_history: &mut DialogueHistoryState,
    shared_state: &mut SceneSharedState,
    animations: &mut AnimationState,
    dialogue_root: &mut Query<&mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
    speaker_text: &mut Query<&mut Text, (With<SpeakerText>, Without<LineText>)>,
    line_text: &mut Query<&mut Text, (With<LineText>, Without<SpeakerText>)>,
    line_text_entity: &Query<Entity, (With<LineText>, Without<SpeakerText>)>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
) {
    let waits_for_input = matches!(command, DialogueCommand::Say { .. });
    let new_line = matches!(command, DialogueCommand::Say { new_line: true, .. });
    let keep_on_advance = matches!(
        command,
        DialogueCommand::Say { keep_on_advance: true, .. }
            | DialogueCommand::Continue { keep_on_advance: true, .. }
    );
    let animation_id = match &command {
        DialogueCommand::Say { animation_id, .. } => *animation_id,
        _ => None,
    };
    match command {
        DialogueCommand::AwaitReveal { count, done } => dialogue_state.await_reveal(done, count, commands),
        DialogueCommand::ClearText => {
            dialogue_state.speech.stop();
            dialogue_state.keep_on_advance = false;
            dialogue_state.release_reveal_waits(None, |message| { commands.write_message(message); });
            if let Some(waiting) = dialogue_state.waiting.take() {
                complete_dialogue_wait(commands, animations, waiting);
            }
            crate::scene::dialogue::clear_dialogue_spans(commands, dialogue_state);
            dialogue_state.utterance_start = 0;
            if let Some(dialogue) = &mut shared_state.0.dialogue {
                dialogue.clear();
            }
            shared_state.0.dialogue_page_lines = 0;
            if let Ok(mut speaker_node) = speaker_text.single_mut() {
                **speaker_node = String::new();
            }
            if let Ok(mut line_node) = line_text.single_mut() {
                **line_node = String::new();
            }
        }
        DialogueCommand::Speed(multiplier) => {
            dialogue_state.effect.cps =
                crate::scene::dialogue::DialogueTextEffect::default().cps * multiplier;
        }
        DialogueCommand::Say { speaker: original_speaker, text: original, voice, voiced, reading, summary, .. }
        | DialogueCommand::Present { speaker: original_speaker, text: original, voice, voiced, reading, summary } => {
            dialogue_state.keep_on_advance = keep_on_advance;
            dialogue_state.release_reveal_waits(None, |message| { commands.write_message(message); });
            if let Some(waiting) = dialogue_state.waiting.take() {
                complete_dialogue_wait(commands, animations, waiting);
            }
            if let Ok(mut visibility) = dialogue_root.single_mut() {
                *visibility = Visibility::Visible;
            }
            let speaker = dialogue_history.present(&original_speaker);
            if let Ok(mut speaker_node) = speaker_text.single_mut() {
                **speaker_node = speaker.clone();
            }
            let text = dialogue_history.present(&original);
            let utterance = DialogueSnapshot { speaker, text, voice, summary };
            dialogue_history.push_presented(utterance.clone(), &original, &original_speaker);
            let scene = &mut *shared_state.0;
            let page = scene.dialogue.get_or_insert_with(Default::default);
            let start = page.publish(utterance, new_line);
            scene.dialogue_page_lines = if dialogue_history.max_entries == 0 {
                0
            } else if start == 0 {
                1
            } else if scene.dialogue_page_lines > 0 {
                scene.dialogue_page_lines.saturating_add(1)
            } else {
                0
            };
            dialogue_state.speech.line(start, reading, if voiced { &page.voice } else { "" });
            dialogue_state.auto_waiting_voice = false;
            dialogue_state.utterance_start = 0;
            if let Ok(line_root) = line_text_entity.single() {
                if start == 0 {
                    set_dialogue_line_text(commands, dialogue_state, line_root, line_text, ui_fonts, ui_style, &page.text, 0, None);
                } else {
                    dialogue_state.utterance_start = dialogue_state.span_entities.len() as u64 + 1;
                    append_dialogue_line_text(commands, dialogue_state, line_root, ui_fonts, ui_style, &page.text[start - 1..], None);
                }
            } else if start == 0 {
                set_dialogue_model_reveal(dialogue_state, &page.text, 0, None);
            } else {
                let prefix = hiraku_text::character_count(&page.text[..start]);
                dialogue_state.utterance_start = prefix as u64;
                append_dialogue_model_reveal(dialogue_state, prefix, hiraku_text::character_count(&page.text[start..]), None);
            }
            dialogue_state.waiting = waits_for_input.then_some(PendingDialogueAdvance {
                animation_id,
                request: None,
            });
        }
        DialogueCommand::Continue { text: original, animation_id, keep_on_advance, .. } => {
            dialogue_state.keep_on_advance = keep_on_advance;
            let text = dialogue_history.present(&original);
            match shared_state.0.dialogue.as_ref() {
                Some(line) => dialogue_state.speech.line(line.text.len(), None,
                    if shared_state.0.reading.is_none_or(|p| p.voiced) { &line.voice } else { "" }),
                None => dialogue_state.speech.line(0, None, ""),
            }
            if let Some(waiting) = dialogue_state.waiting.take() {
                complete_dialogue_wait(commands, animations, waiting);
            }
            if shared_state.0.dialogue.is_none() {
                warn!("dialogue continuation has no UI buffer; treating it as narration");
                if let Ok(mut visibility) = dialogue_root.single_mut() {
                    *visibility = Visibility::Visible;
                }
                if let Ok(mut speaker_node) = speaker_text.single_mut() {
                    **speaker_node = String::new();
                }
                if let Ok(line_root) = line_text_entity.single() {
                    set_dialogue_line_text(
                        commands,
                        dialogue_state,
                        line_root,
                        line_text,
                        ui_fonts,
                        ui_style,
                        &text,
                        0,
                        None,
                    );
                } else {
                    set_dialogue_model_reveal(dialogue_state, &text, 0, None);
                }
                shared_state.0.dialogue = Some(DialogueSnapshot {
                    speaker: String::new(),
                    text,
                    voice: String::new(),
                    summary: None,
                });
                shared_state.0.dialogue_page_lines = u32::from(dialogue_history.max_entries > 0);
                dialogue_history.push_presented(shared_state.0.dialogue.clone().expect("narration buffer"), &original, "");
            } else {
                dialogue_history.record_text(&original);
                let previous_chars = shared_state
                    .0
                    .dialogue
                    .as_ref()
                    .map(|dialogue| hiraku_text::character_count(&dialogue.text))
                    .unwrap_or_default();
                if let Ok(line_root) = line_text_entity.single() {
                    append_dialogue_line_text(
                        commands,
                        dialogue_state,
                        line_root,
                        ui_fonts,
                        ui_style,
                        &text,
                        None,
                    );
                } else {
                    append_dialogue_model_reveal(
                        dialogue_state,
                        previous_chars,
                        hiraku_text::character_count(&text),
                        None,
                    );
                }
                if let Some(dialogue) = shared_state.0.dialogue.as_mut() {
                    dialogue.text.push_str(&text);
                }
                if let Some(last) = dialogue_history.entries.last_mut() {
                    last.text.push_str(&text);
                }
            }
            dialogue_state.waiting = Some(PendingDialogueAdvance {
                animation_id,
                request: None,
            });
        }
        DialogueCommand::AwaitAdvance { done } => {
            dialogue_state.waiting = Some(PendingDialogueAdvance {
                animation_id: None,
                request: Some(done),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{ScriptRequestId, ScriptResponseMessage, dialogue::animate_dialogue_text_reveal};
    use crate::{script::capabilities::StoryEffect, state::StoredValue, ui::UiModels};

    #[test]
    fn printer_reveal_wait_tracks_display_characters_cancellation_and_skip() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<DialogueState>()
            .init_resource::<AnimationState>()
            .init_resource::<SceneSharedState>()
            .init_resource::<DialogueHistoryState>()
            .init_resource::<UiModels>()
            .init_resource::<crate::storage::UserSettings>()
            .add_message::<ScriptResponseMessage>()
            .add_systems(Update, (animate_dialogue_text_reveal, crate::scene::screen_ui::update_builtin_ui_models).chain());
        let fully = |app: &App, expected| {
            assert_eq!(app.world().resource::<UiModels>().get("dialogue.fullyRevealed"), Some(&StoredValue::Bool(expected)));
        };
        let responses = |app: &mut App| app.world_mut().resource_mut::<Messages<ScriptResponseMessage>>()
            .drain().map(|message| message.request.0).collect::<Vec<_>>();
        app.update();
        fully(&app, false);
        let initial_fully = |app: &App| {
            let StoredValue::Map(model) = crate::scene::initial_dialogue_model(Some(&app.world().resource::<SceneSharedState>().0))
                else { panic!("initial dialogue model is a record") };
            model["fullyRevealed"] == StoredValue::Bool(true)
        };
        assert!(!initial_fully(&app));
        app.world_mut().run_system_once(|mut state: ResMut<DialogueState>, mut scene: ResMut<SceneSharedState>, mut commands: Commands| {
            let text = r#"#ruby("うみ")[海]底"#;
            scene.0.dialogue = Some(DialogueSnapshot { text: text.into(), ..Default::default() });
            state.effect.cps = 4.0;
            set_dialogue_model_reveal(&mut state, text, 0, None);
            for (id, count) in [(1, 0), (2, 1), (3, 1), (4, 99)] {
                state.await_reveal(ScriptRequestId(id), count, &mut commands);
            }
        }).unwrap();
        assert_eq!(responses(&mut app), [1]);
        super::super::cancellation::cancel(app.world_mut(), ScriptRequestId(2), StoryEffect::WaitForReveal { count: 1, page_started: true });
        app.world_mut().resource_mut::<Time>().advance_by(std::time::Duration::from_millis(250));
        app.update();
        assert_eq!(responses(&mut app), [3]);
        fully(&app, false);
        assert!(initial_fully(&app)); // remounts use the fully displayed checkpoint, not the live cursor
        app.update();
        assert_eq!(responses(&mut app), [4]); // two display characters, not markup bytes
        fully(&app, true);
        app.world_mut().run_system_once(|mut state: ResMut<DialogueState>, mut commands: Commands| {
            set_dialogue_model_reveal(&mut state, "skipped", 0, None);
            state.await_reveal(ScriptRequestId(5), 4, &mut commands);
        }).unwrap();
        app.world_mut().run_system_once(|mut state: ResMut<DialogueState>, mut animations: ResMut<AnimationState>,
            mut chars: Query<&mut crate::scene::dialogue::DialogueCharSpan>, mut messages: MessageWriter<ScriptResponseMessage>| {
            crate::scene::dialogue::advance_dialogue(&mut state, &mut animations, &mut chars, &mut messages);
        }).unwrap();
        assert_eq!(responses(&mut app), [5]);
        app.update();
        assert!(responses(&mut app).is_empty());
    }
}
