//! Player-requested suspension never advances the story, picks a branch, or
//! overwrites a playable slot from an unarmed title/gallery session.
use crate::{script::story::{ScriptRuntimeState, capture_runtime_save_with_history},
    state::{SaveGameData, SceneSharedState}, storage::StorageError};
use super::{DialogueHistoryState, PendingScriptCommands};

/// Capture the VM and its matching presentation at a settled bound wait. If a
/// window is closed midway through an update, use the last *real* checkpoint;
/// fabricating a PC from a chapter/label loses locals, choice state and media.
/// No additional scene capture or file I/O is performed during normal playback.
pub(crate) fn capture(runtime: &ScriptRuntimeState, scene: &SceneSharedState,
    history: &DialogueHistoryState, pending: &PendingScriptCommands,
) -> Result<Option<SaveGameData>, StorageError> {
    let Some(story) = runtime.story() else { return Ok(None) };
    if story.suspend_slot().is_none() { return Ok(None) }
    if !runtime.restore_pending && !runtime.composition.active() && pending.is_settled()
        && !scene.0.exit_crossfade_pending
        && story.at_snapshot_boundary() && story.foreground_wait_request().is_some()
        && runtime.storage_write_pending.is_empty()
        && runtime.storage_load_pending.is_none()
        && runtime.host_checkpoint_load_pending.is_none()
    {
        return capture_runtime_save_with_history(runtime, scene, history).map(Some);
    }
    let dialogue = history.records.iter().rev().find_map(|r| r.checkpoint.as_ref().map(|p| (r.id, p)));
    let choice_or_scene = history.seek.points.last();
    let point = match (dialogue, choice_or_scene) {
        (Some((id, d)), Some(p)) if id > p.seek_cursor.history_end => d,
        (_, Some(p)) => p,
        (Some((_, d)), None) => d,
        (None, None) => return Ok(None), // no playable boundary yet; retain the previous slot
    };
    let mut save = point.as_ref().clone();
    let count = save.seek_cursor.count;
    let end = history.records.partition_point(|r| r.id <= save.seek_cursor.history_end);
    if count > history.seek.points.len() || end > history.entries.len() {
        return Err(StorageError::InvalidSave("suspend checkpoint no longer belongs to the current history".into()));
    }
    save.seek_points = history.seek.points[..count].to_vec();
    save.dialogue_history = history.entries[..end].to_vec();
    save.history_records = history.records[..end].to_vec();
    Ok(Some(save))
}

#[cfg(test)]
pub(crate) fn load_in_player(mut save: SaveGameData, code: hiraku_script::Bytecode) -> ScriptRuntimeState {
    use crate::script::story::{ScriptBootstrap, start_story_runtime_with_program};
    let vfs = crate::vfs::VfsResource(crate::vfs::HdpVfs::new_with_config_and_store(
        std::path::PathBuf::new(), "settings.hson", &save.resume_script, Default::default(),
    ).into());
    let mut runtime = ScriptRuntimeState::default();
    let bootstrap = ScriptBootstrap::take_from_save(&mut save).unwrap();
    // This is the same loader used by storage.load: it resubmits the saved
    // boundary for presentation without dispatching a player response.
    start_story_runtime_with_program(&vfs, &mut runtime, bootstrap, &Default::default(), Some(code.into())).unwrap();
    runtime
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::story::{ScriptRequestId, StoryRuntime, StoryRuntimeEvent, compile_story_bytecode};

    #[test]
    fn suspend_preserves_armed_slot_and_unanswered_input_not_a_guessed_next_pc() {
        for (input, choice) in [
            ("\"Wait here\"", false),
            ("choice { option(\"Yes\") { \"chosen\" } option(\"No\") { \"other\" } }", true),
        ] {
            let source = format!("storage.setSuspendSlot(\"continue\")\n{input}");
            let code = compile_story_bytecode("story.hks", &source).unwrap();
            let mut story = StoryRuntime::new(code.clone()).unwrap();
            loop {
                match story.step().unwrap().expect("story must reach an input wait") {
                    StoryRuntimeEvent::Choice { .. } if choice => break,
                    StoryRuntimeEvent::Wait(_) if !choice => break,
                    _ => (),
                }
            }
            let request = ScriptRequestId(1);
            story.bind_boundary_request(request).unwrap();
            let expected = story.restored_boundary_event().unwrap();
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(story);
            runtime.current_script = Some("story.hks".into());
            let save = capture(&runtime, &SceneSharedState::default(), &DialogueHistoryState::default(),
                &PendingScriptCommands::default()).unwrap().unwrap();
            let mut player = load_in_player(save, code);
            let restored = player.story_mut().unwrap();
            assert_eq!(restored.suspend_slot(), Some("continue"));
            assert_eq!(restored.step().unwrap(), Some(expected));
            assert_eq!(restored.step().unwrap(), None, "the VM is still waiting for the user's answer");
        }
    }

    #[test]
    fn title_does_not_replace_continue_and_transient_session_keeps_last_real_point() {
        let shared = SceneSharedState::default();
        let pending = PendingScriptCommands::default();
        let mut history = DialogueHistoryState::default();
        let mut runtime = ScriptRuntimeState::default();
        let mut title = StoryRuntime::new(compile_story_bytecode("title.hks", "\"title\"").unwrap()).unwrap();
        while !matches!(title.step().unwrap(), Some(StoryRuntimeEvent::Wait(_))) {}
        title.bind_boundary_request(ScriptRequestId(1)).unwrap();
        runtime.start_story(title);
        assert!(capture(&runtime, &shared, &history, &pending).unwrap().is_none());

        let code = compile_story_bytecode("story.hks", "storage.setSuspendSlot(\"continue\")\n\"game\"").unwrap();
        let mut game = StoryRuntime::new(code).unwrap();
        while !matches!(game.step().unwrap(), Some(StoryRuntimeEvent::Wait(_))) {}
        runtime.start_story(game); // not yet bound to a presentation request
        assert!(capture(&runtime, &shared, &history, &pending).unwrap().is_none());
        let mut earlier = SaveGameData { resume_script: "saved.hks".into(), ..Default::default() };
        earlier.seek_cursor.count = 1;
        history.seek.points.push(std::sync::Arc::new(earlier));
        let save = capture(&runtime, &shared, &history, &pending).unwrap().unwrap();
        assert_eq!(save.resume_script, "saved.hks");
        assert_eq!(save.seek_points.len(), 1);
        assert!(save.seek_points[0].seek_points.is_empty());
    }
}
