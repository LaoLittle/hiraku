
use super::*;

fn waiting_story() -> StoryRuntime {
    let code = crate::script::story::compile_story_fixture(
        "alice.hks",
        "ui.open(\"ui/waiting.ui.hks\", .{})",
        &[("ui/waiting.ui.hks", crate::script::story::UNIT_UI_FIXTURE)],
    )
    .unwrap();
    let mut story = StoryRuntime::new(code).unwrap();
    assert!(matches!(
        story.step().unwrap(),
        Some(crate::script::story::StoryRuntimeEvent::OpenUi { .. })
    ));
    story
}

#[test]
fn persistent_overlay_identity_includes_component_and_arguments() {
    use crate::state::{MountedUiOverlay, StoredValue};
    let mut runtime = ScriptRuntimeState::default();
    let arguments = vec![
        crate::script::ui::UiPayload::from_stored(&StoredValue::Map(BTreeMap::from([(
            "count".into(),
            StoredValue::Int(1),
        )])))
        .unwrap(),
    ];
    runtime.mounted_ui_overlays.insert(
        "alice".into(),
        MountedUiOverlay {
            component: "alice.ui.hks".into(),
            arguments: arguments.clone(),
        },
    );
    assert!(runtime.overlay_matches("alice", "alice.ui.hks", &arguments));
    assert!(!runtime.overlay_matches("alice", "bob.ui.hks", &arguments));
    assert!(
        !runtime.overlay_matches(
            "alice",
            "alice.ui.hks",
            &[
                crate::script::ui::UiPayload::from_stored(&StoredValue::Map(BTreeMap::from([(
                    "count".into(),
                    StoredValue::Int(2)
                )])),)
                .unwrap()
            ]
        )
    );
}

#[test]
fn script_request_ids_are_stable_and_exhaustion_is_fallible() {
    let mut runtime = ScriptRuntimeState::default();
    assert_eq!(runtime.allocate_request().unwrap(), ScriptRequestId(1));
    assert_eq!(runtime.allocate_request().unwrap(), ScriptRequestId(2));
    runtime.next_request_id = u64::MAX;
    assert!(runtime.allocate_request().is_err());
    assert_eq!(runtime.next_request_id, u64::MAX);
}

#[test]
fn restored_sessions_do_not_reuse_previous_request_ids() {
    let mut live = ScriptRuntimeState::default();
    let previous = live.allocate_request().unwrap();
    live.restore_pending = true;
    live.storage_load_pending = Some(("fixture".into(), previous));
    live.apply_restored(ScriptRuntimeState::default());
    assert!(!live.restore_pending);
    assert!(live.storage_load_pending.is_none());
    assert!(live.allocate_request().unwrap() > previous);
}

#[test]
fn cancelled_requests_cannot_resume_a_new_wait_or_accumulate_in_the_inbox() {
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(waiting_story());
    let old = runtime.register_boundary_request().unwrap();
    runtime.pending_ui_screen = Some("alice.hks".into());
    runtime.accept_response(ScriptResponseMessage {
        request: old,
        response: ScriptResponse::Continue,
    });
    runtime.restore_pending = true;
    runtime.storage_load_pending = Some(("fixture".into(), old));
    runtime.cancel_pending_requests().unwrap();
    assert!(runtime.pending_ui_screen.is_none());
    assert!(runtime.response_inbox.is_empty());
    assert!(!runtime.restore_pending);
    assert!(runtime.storage_load_pending.is_none());
    runtime.start_story(waiting_story());
    let current = runtime.register_boundary_request().unwrap();
    assert!(current > old);
    runtime.accept_response(ScriptResponseMessage {
        request: old,
        response: ScriptResponse::Continue,
    });
    assert!(runtime.response_inbox.is_empty());
    runtime.accept_response(ScriptResponseMessage {
        request: current,
        response: ScriptResponse::Continue,
    });
    assert_eq!(runtime.response_inbox.len(), 1);
}

#[test]
fn failure_retains_diagnostic_and_story_until_explicit_replacement() {
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(waiting_story());
    let old = runtime.register_boundary_request().unwrap();
    runtime.fail("first failure".into());
    runtime.fail("second failure".into());
    assert_eq!(runtime.failure(), Some("first failure"));
    assert!(runtime.retained_story().is_some());
    assert!(runtime.story_mut().is_none());
    assert!(runtime.take_story().is_none());
    runtime.accept_response(ScriptResponseMessage {
        request: old,
        response: ScriptResponse::Continue,
    });
    assert!(runtime.response_inbox.is_empty());
    runtime.start_story(waiting_story());
    assert!(!runtime.is_failed());
    assert!(runtime.register_boundary_request().unwrap() > old);
    assert!(!runtime.owns_request(old));
}
