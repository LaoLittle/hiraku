use crate::scene::{DialogueHistoryState, DialogueState, SceneSharedState, ScriptRuntimeState, warn};
#[cfg(test)]
use crate::scene::{DialogueSnapshot, PendingDialogueAdvance, ScriptRequestId};
use bevy::prelude::*;

pub(crate) fn capture_checkpoint(
    runtime: Res<ScriptRuntimeState>,
    scene: Res<SceneSharedState>,
    dialogue: Res<DialogueState>,
    screens: Option<Res<super::ScreenUiState>>,
    commands: Option<Res<super::PendingScriptCommands>>,
    settings: Option<Res<super::UserSettings>>,
    vfs: Option<Res<crate::vfs::VfsResource>>,
    host_checkpoint_recording: Option<Res<crate::runtime_control::HostCheckpointRecording>>,
    stage_provenance: Option<Res<crate::stage_inspect::StageProvenanceTable>>,
    mut host_checkpoints: Option<ResMut<crate::runtime_control::HostCheckpointCache>>,
    mut history: ResMut<DialogueHistoryState>,
    mut redraw: crate::redraw::Redraw,
) {
    let Some(request) = runtime.pending_request() else { return };
    let Some(story) = runtime.story() else { return };
    let choice = story.awaits_choice(request);
    let presented = if choice {
        screens.is_some_and(|screen| screen.waiting == Some(request))
    } else {
        dialogue.waiting.as_ref().and_then(|wait| wait.request) == Some(request)
    };
    // Effects queued behind this line (a superseded animation's cancellation, a
    // parallel task) are drained by the next story step; capture after that
    // instead of giving up on this line's rollback point.
    if !presented || !story.at_snapshot_boundary() || runtime.restore_pending
        || commands.is_some_and(|pending| !pending.is_settled())
        || runtime.composition.active()
        || scene.0.exit_crossfade_pending
        || history.seek.settled == Some(request)
    {
        return;
    }
    let host_cache_target = if host_checkpoints.is_some()
        && vfs.is_some()
        && host_checkpoint_recording.is_some_and(|recording| recording.enabled)
        && !story.has_active_calls()
    {
        runtime
            .current_script
            .as_deref()
            .zip(story.current_line().filter(|&line| line > 0))
    } else {
        None
    };
    let history_end = history.records.last().map_or(0, |r| r.id);
    // Even projects without a backlog can mark scenes and revisit decisions.
    // A plain, unlogged line needs no VM/scene allocation unless host-side
    // checkpoint caching is active (e.g. embedded editor fast line jumping).
    let capture = choice
        || history.seek.armed
        || history.seek.origin_armed
        || !history.records.is_empty()
        || host_cache_target.is_some();
    let checkpoint = if capture {
        match crate::script::story::capture_runtime_save(&runtime, &scene) {
            Ok(save) => Some(save),
            Err(error) => {
                warn!("could not capture settled input checkpoint: {error}");
                return;
            }
        }
    } else { None };
    let point = history.seek.settle(request, choice, history_end);
    if history.seek.forward.is_some() && settings.is_some_and(|settings|
        !super::seek::SeekState::read_permits(&scene.0, &settings)) {
        history.seek.forward = None;
    }
    if let Some(mut save) = checkpoint {
        save.seek_cursor = history.seek.capture_cursor();
        let save = std::sync::Arc::new(save);
        if !choice && let Some(record) = history.records.last_mut() {
            record.checkpoint = Some(save.clone());
        }
        if point {
            history.push_seek_point(save.clone());
        }
        if let Some((script, line)) = host_cache_target
            && let Some(vfs) = vfs.as_deref()
            && let Some(cache) = host_checkpoints.as_deref_mut()
        {
            let cached_save = if point {
                history.seek.points.last().cloned().unwrap_or(save)
            } else {
                save
            };
            let seek_points = history.seek.prefix(cached_save.seek_cursor.count);
            let event_count = runtime.story().map_or(0, |s| s.event_count());
            cache.record_from_history(
                &vfs.0,
                script,
                line,
                event_count,
                runtime.replay.as_ref(),
                cached_save,
                &history.entries,
                &history.records,
                seek_points,
                stage_provenance
                    .as_deref()
                    .map_or_else(Default::default, |table| table.snapshot_entries()),
            );
        }
    }
    redraw.request();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_dialogue_captures_once_without_invalidating_ui_each_frame() {
        let code = crate::script::story::compile_story_bytecode("alice.hks", "\"Ready\"\n\"Next\"")
            .expect("compile story");
        let mut story = crate::script::story::StoryRuntime::new(code).expect("story");
        while let Some(event) = story.step().expect("step") {
            if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        let request = ScriptRequestId(1);
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.current_script = Some("alice.hks".into());
        runtime.story_mut().unwrap().bind_boundary_request(request).unwrap();
        let mut history = DialogueHistoryState::default();
        history.push(DialogueSnapshot {
            speaker: "alice".into(),
            text: "Ready".into(),
            ..Default::default()
        });
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(history)
            .init_resource::<SceneSharedState>()
            .insert_resource(DialogueState {
                waiting: Some(PendingDialogueAdvance {
                    animation_id: None,
                    request: Some(request),
                }),
                ..default()
            })
            .add_systems(Update, capture_checkpoint);
        app.update();
        let checkpoint = app.world().resource::<DialogueHistoryState>().records[0]
            .checkpoint
            .clone()
            .expect("checkpoint");
        assert!(checkpoint.vm_snapshot.is_some());
        assert!(checkpoint.history_records.is_empty());
        for _ in 0..3 {
            app.update();
        }
        let retained = app.world().resource::<DialogueHistoryState>().records[0]
            .checkpoint
            .as_ref()
            .expect("retained checkpoint");
        assert!(std::sync::Arc::ptr_eq(&checkpoint, retained));
    }

    #[test]
    fn seek_stops_at_choice_and_slot_restores_the_unanswered_branch_with_its_scene() {
        use crate::script::story::{StoryRuntime, StoryRuntimeEvent, ScriptResponse, capture_runtime_save_with_history};
        use crate::state::{SeekKind, StoredValue};
        let code = crate::script::story::compile_story_bytecode("route.hks", r#"
            global var route: Int = -1
            let answer = choice {
                option("Left") {}
                option("Right") {}
            }
            route = answer
            "After the decision"
        "#).unwrap();
        let mut story = StoryRuntime::new(code.clone()).unwrap();
        assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Choice { .. })));
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.current_script = Some("route.hks".into());
        let request = runtime.register_boundary_request().unwrap();
        let mut history = DialogueHistoryState::default();
        history.seek.forward = Some(SeekKind::Scene);
        let mut screens = crate::scene::ScreenUiState::default();
        screens.waiting = Some(request);
        let mut scene = SceneSharedState::default();
        scene.0.overlay_alpha = 0.625;
        scene.0.scene_titles = vec!["分岐".into(), "Turn".into()].into();
        let mut app = App::new();
        app.insert_resource(runtime).insert_resource(history).insert_resource(screens)
            .insert_resource(scene).init_resource::<DialogueState>().add_systems(Update, capture_checkpoint);
        app.update();
        let history = app.world().resource::<DialogueHistoryState>();
        assert!(history.seek.forward.is_none(), "scene seek cannot cross an unanswered choice");
        assert_eq!(history.seek.points.len(), 1);
        assert!(history.seek.previous(SeekKind::Choice).is_none());
        let slot = crate::storage::encode_save_data(&capture_runtime_save_with_history(
            app.world().resource(), app.world().resource(), history).unwrap());

        let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
        runtime.consume_response(request, &ScriptResponse::Choice(StoredValue::Int(0))).unwrap();
        while !matches!(runtime.story_mut().unwrap().step().unwrap().unwrap(), StoryRuntimeEvent::Wait(_)) {}
        assert_eq!(runtime.story().unwrap().export_global("route.route").unwrap(), Some(hiraku_script::Value::Int(0)));
        let next = runtime.register_boundary_request().unwrap();
        app.world_mut().resource_mut::<SceneSharedState>().0.overlay_alpha = 0.0;
        app.world_mut().resource_mut::<DialogueHistoryState>().seek.answered(request);
        app.world_mut().resource_mut::<DialogueState>().waiting = Some(PendingDialogueAdvance {
            animation_id: None, request: Some(next),
        });
        app.update();
        let history = app.world().resource::<DialogueHistoryState>();
        let back = history.previous_save(SeekKind::Choice).unwrap();
        assert_eq!(back.scene.overlay_alpha, 0.625);
        assert_eq!(&back.scene.scene_titles[1], "Turn");
        assert!(history.listed_save(1).is_some());
        // Loading an older slot replaces (rather than merges with) the live branch.
        let early = crate::storage::decode_save_data(&slot).unwrap();
        let mut history = DialogueHistoryState::default();
        history.seek.restore(early.seek_points, early.seek_cursor);
        assert!(!history.seek.settle(ScriptRequestId(900), true, 0));
        assert_eq!(history.seek.points.len(), 1, "rebound choice isn't recorded twice");
        assert!(history.listed_save(1).is_none(), "discarded answer must disappear");
        for checkpoint in [back.vm_snapshot.unwrap(), early.vm_snapshot.unwrap()] {
            let mut restored = StoryRuntime::restore(code.clone(), checkpoint).unwrap();
            assert_eq!(restored.export_global("route.route").unwrap(), Some(hiraku_script::Value::Int(-1)));
            restored.resume(hiraku_script::Value::Int(1)).unwrap();
            while !matches!(restored.step().unwrap().unwrap(), StoryRuntimeEvent::Wait(_)) {}
            assert_eq!(restored.export_global("route.route").unwrap(), Some(hiraku_script::Value::Int(1)));
        }
    }

    #[test]
    fn checkpoint_waits_for_queued_effects_instead_of_dropping_the_rollback_point() {
        let code = crate::script::story::compile_story_bytecode("alice.hks", "\"Ready\"\n\"Next\"")
            .expect("compile story");
        let mut story = crate::script::story::StoryRuntime::new(code).expect("story");
        while let Some(event) = story.step().expect("step") {
            if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        let request = ScriptRequestId(1);
        story.bind_boundary_request(request).unwrap();
        story.prepend_effects(vec![crate::script::capabilities::StoryEffect::Log("late".into())]);
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.current_script = Some("alice.hks".into());
        let mut history = DialogueHistoryState::default();
        history.push(DialogueSnapshot {
            speaker: "alice".into(),
            text: "Ready".into(),
            ..Default::default()
        });
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(history)
            .init_resource::<SceneSharedState>()
            .insert_resource(DialogueState {
                waiting: Some(PendingDialogueAdvance {
                    animation_id: None,
                    request: Some(request),
                }),
                ..default()
            })
            .add_systems(Update, capture_checkpoint);
        app.update();
        assert!(app.world().resource::<DialogueHistoryState>().records[0].checkpoint.is_none());
        let drained = app
            .world_mut()
            .resource_mut::<ScriptRuntimeState>()
            .story_mut()
            .unwrap()
            .step()
            .expect("queued effect drains");
        assert!(drained.is_some());
        app.update();
        let history = app.world().resource::<DialogueHistoryState>();
        assert!(history.records[0].checkpoint.is_some(), "the settled line must stay rollbackable");
    }

    #[test]
    fn checkpoint_resumes_after_the_retained_line_with_its_original_variables() {
        let code = crate::script::story::compile_story_bytecode(
            "alice.hks",
            "global var score: Int = 1\n\"Ready\"\nscore += 1\n\"Next\"",
        )
        .expect("story");
        let mut story = crate::script::story::StoryRuntime::new(code.clone()).expect("runtime");
        while let Some(event) = story.step().expect("step") {
            if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        let snapshot = story.snapshot().expect("dialogue boundary");
        let mut restored = crate::script::story::StoryRuntime::restore(code, snapshot).expect("restore");
        assert_eq!(
            restored.export_global("alice.score").expect("export score"),
            Some(hiraku_script::Value::Int(1))
        );
        restored
            .resume(hiraku_script::Value::Unit)
            .expect("advance retained line");
        let mut next = None;
        while let Some(event) = restored.step().expect("next line") {
            if let crate::script::story::StoryRuntimeEvent::Effect(
                crate::script::capabilities::StoryEffect::Say { text, .. },
            ) = event
            {
                next = Some(text);
            } else if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        assert_eq!(next.as_deref(), Some("Next"));
        assert_eq!(
            restored.export_global("alice.score").expect("export score"),
            Some(hiraku_script::Value::Int(2))
        );
    }

    #[test]
    fn host_checkpoint_cache_requires_explicit_recording_opt_in_even_under_notify_host() {
        for (policy, recording, should_cache) in [
            (
                crate::runtime_control::RuntimeExitPolicy::ExitApplication,
                None,
                false,
            ),
            (
                crate::runtime_control::RuntimeExitPolicy::NotifyHost,
                None,
                false,
            ),
            (
                crate::runtime_control::RuntimeExitPolicy::NotifyHost,
                Some(crate::runtime_control::HostCheckpointRecording::DISABLED),
                false,
            ),
            (
                crate::runtime_control::RuntimeExitPolicy::ExitApplication,
                Some(crate::runtime_control::HostCheckpointRecording::ENABLED),
                true,
            ),
            (
                crate::runtime_control::RuntimeExitPolicy::NotifyHost,
                Some(crate::runtime_control::HostCheckpointRecording::ENABLED),
                true,
            ),
        ] {
            let code = crate::script::story::compile_story_bytecode("alice.hks", "\"Ready\"\n\"Next\"")
                .expect("compile story");
            let mut story = crate::script::story::StoryRuntime::new(code).expect("story");
            while let Some(event) = story.step().expect("step") {
                if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                    break;
                }
            }
            let request = ScriptRequestId(1);
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(story);
            runtime.current_script = Some("alice.hks".into());
            runtime.story_mut().unwrap().bind_boundary_request(request).unwrap();
            let mut app = App::new();
            app.insert_resource(runtime)
                .init_resource::<DialogueHistoryState>()
                .init_resource::<SceneSharedState>()
                .insert_resource(crate::vfs::VfsResource(
                    crate::vfs::HdpVfs::new("unused").into(),
                ))
                .insert_resource(policy)
                .init_resource::<crate::runtime_control::HostCheckpointCache>()
                .insert_resource(DialogueState {
                    waiting: Some(PendingDialogueAdvance {
                        animation_id: None,
                        request: Some(request),
                    }),
                    ..default()
                })
                .add_systems(Update, capture_checkpoint);
            if let Some(recording) = recording {
                app.insert_resource(recording);
            }
            app.update();
            let cache = app
                .world()
                .resource::<crate::runtime_control::HostCheckpointCache>();
            let replay = app
                .world()
                .resource::<ScriptRuntimeState>()
                .replay
                .as_ref();
            assert_eq!(
                cache.best_at_or_before("alice.hks", 1, replay).is_some(),
                should_cache,
                "unexpected cache state for policy={policy:?}, recording={recording:?}"
            );
        }
    }
}
