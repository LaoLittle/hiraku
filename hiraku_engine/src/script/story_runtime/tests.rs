use crate::script::story::ScriptResponse;
use super::*;
use crate::script::capabilities::{
    StoryEffect, StoryNativeHost, compile_story_bytecode,
};
use crate::script::story::{UNIT_UI_FIXTURE, compile_story_fixture};

#[test]
fn printer_reveal_wait_survives_restore_on_either_side_of_its_target_page() {
    let code = compile_story_bytecode("reveal.hks", r#"
        "previous page"
        let cue = seq { printer.waitForReveal(2).await(); log("cue") }
        log("armed")
        "next page"
        cue.await()
    "#).unwrap();
    let mut story = StoryRuntime::new(code.clone()).unwrap();
    assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Say { .. }))));
    assert_eq!(story.step().unwrap(), Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)));
    story.resume(Value::Unit).unwrap();
    assert_eq!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log("armed".into()))));
    // The retained previous page is fully visible, but no reveal request has been dispatched.
    let mut story = StoryRuntime::restore(code.clone(), story.snapshot().unwrap()).unwrap();
    assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Say { text, .. })) if text == "next page"));
    let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::WaitForReveal { count: 2, page_started: true }, .. }) =
        story.step().unwrap() else { panic!("threshold must attach immediately after its page") };
    let id = ScriptRequestId(908);
    story.bind_effect_request(id, instance).unwrap();
    assert_eq!(story.step().unwrap(), Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)));
    assert_eq!(story.step().unwrap(), None);
    let mut restored = StoryRuntime::restore(code, story.snapshot().unwrap()).unwrap();
    assert!(!restored.owns_request(id));
    assert_eq!(story.consume_response(id, &ScriptResponse::Continue).unwrap(), ResponseDisposition::TaskCompleted);
    // Live reveal and restoring the now-fully-revealed page resume just the cue, not Say.
    for story in [&mut story, &mut restored] {
        assert_eq!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log("cue".into()))));
        assert_eq!(story.step().unwrap(), None);
        assert!(story.is_waiting_for_host_response());
    }
}

#[test]
fn modal_result_loop_reopens_after_back_and_can_navigate_without_falling_through() {
    let bytecode = compile_story_fixture(
        "menu.hks",
        r#"
            while true {
                let destination = ui.open("menu.ui.hks", .{})
                if destination == "load" {
                    ui.open("load.ui.hks", .{})
                } else {
                    story.goto("title.hks", .{ reset: .presentation })
                }
            }
        "#,
        &[
            (
                "menu.ui.hks",
                r#"
                import ui.widgets.*
                type Result = String
                @ui global fn menu(args: .{}) -> UiNode {
                    canvas {
                        button { text("Load") }.onClick { ui.close("load") }
                        button { text("Title") }.onClick { ui.close("title") }
                    }
                }
            "#,
            ),
            ("load.ui.hks", UNIT_UI_FIXTURE),
        ],
    )
    .expect("typed modal loop compiles");
    let mut runtime = StoryRuntime::new(bytecode).expect("runtime");
    fn next_modal(runtime: &mut StoryRuntime) -> String {
        for _ in 0..32 {
            if let Some(StoryRuntimeEvent::OpenUi {
                target: UiTarget::Component(path),
                ..
            }) = runtime.step().expect("modal loop advances")
            {
                return (*path).clone();
            }
        }
        panic!("modal was not reached");
    }
    assert_eq!(next_modal(&mut runtime), "menu.ui.hks");
    runtime
        .resume(Value::String("load".into()))
        .expect("select load");
    assert_eq!(next_modal(&mut runtime), "load.ui.hks");
    runtime
        .resume(Value::Unit)
        .expect("close load without loading");
    assert_eq!(next_modal(&mut runtime), "menu.ui.hks");
    runtime
        .resume(Value::String("title".into()))
        .expect("select title");
    for _ in 0..32 {
        if matches!(
            runtime.step().expect("navigate"),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(_)))
        ) {
            assert_eq!(runtime.step().expect("source suspended"), None);
            return;
        }
    }
    panic!("title navigation was not reached");
}


#[test]
fn choice_prompts_and_labels_stay_original_in_the_story_and_translate_on_display() {
    let (_directory, vfs) = crate::localization::tests::project(Some("id,original,zh-TW\nq,去哪？,去哪？呢\na,左边,左邊\n"));
    let source = "choice(@id(\"q\") \"去哪？\") {\n    option(@id(\"a\") \"左边\") { log(\"left\") }\n    option(\"\") { log(\"none\") }\n}\n";
    let mut runtime = StoryRuntime::new(compile_story_bytecode("choice.hks", source).expect("choice compiles")).expect("runtime starts");
    let Some(StoryRuntimeEvent::Choice { prompt, options, .. }) = runtime.step().expect("choice suspends") else { panic!("expected a choice") };
    assert_eq!((prompt.as_str(), options.as_slice()), ("去哪？", &["左边".to_owned(), String::new()][..]),
        "replay signatures see the original language");
    let mut history = crate::scene::DialogueHistoryState::default();
    history.localization = crate::localization::Localization::load(&vfs, Some("zh-TW"), None).unwrap();
    history.pending_sources.extend(runtime.take_text_records());
    assert_eq!((history.present(&prompt), history.present(&options[0])), ("去哪？呢".into(), "左邊".into()));
}

#[test]
fn direct_runtime_dispatches_native_calls_at_statement_boundaries() {
    let bytecode = compile_story_bytecode(
        "test.story.hks",
        r#"char("alice").pose("happy").at(.right).show()"#,
    )
    .expect("character story must compile");
    let mut runtime = ExecutionRuntime::new(bytecode).expect("script runtime must initialize");
    let mut host = StoryNativeHost::new();

    loop {
        match runtime.step().expect("runtime must advance") {
            Some(ExecutionEvent::Call { call, .. }) => {
                let value = host
                    .call(&call)
                    .expect("native call must succeed")
                    .into_return_value()
                    .expect("ordinary native call must return a value");
                runtime
                    .resume(ExecutionId::MAIN, value)
                    .expect("native result must resume the VM");
            }
            Some(ExecutionEvent::Statement { value, .. }) => host
                .handle_statement(&value)
                .expect("native commit boundary must succeed"),
            Some(ExecutionEvent::Completed { .. }) => break,
            Some(ExecutionEvent::ScopeExited { .. }) => panic!("fixture has no scoped calls"),
            None => panic!("runtime stopped before completion"),
        }
    }

    assert!(matches!(
        host.drain_submissions().flat_map(NativeSubmission::into_effects).collect::<Vec<_>>().as_slice(),
        [StoryEffect::ShowCharacter {
            actor_id,
            expressions,
            position,
            ..
        }] if actor_id == "alice" && expressions == &["happy"] && position == &[600.0, -200.0]
    ));
}

#[test]
fn representative_inline_stories_compile_as_whole_programs() {
    for (path, source) in [
        ("<bootstrap>", r#"story.goto("chapter.hks")"#),
        (
            "<dialogue>",
            r#"
                    let alice = char("alice")
                    alice.at(.center).scale(0.5).pose("happy")
                    alice: "Hello"
                    ...: " again"
                    "Narration"
                "#,
        ),
        (
            "<control-flow>",
            r#"
                    var count = 0
                    while count < 2 {
                        "Iteration ${count}"
                        count += 1
                    }
                    if count == 2 { log("done") }
                "#,
        ),
        (
            "<tasks>",
            r#"
                    let voices = par {
                        voice("voice/alice/first")
                        voice("voice/bob/second")
                    }
                    voices.await()
                "#,
        ),
    ] {
        compile_story_bytecode(path, source)
            .unwrap_or_else(|error| panic!("`{path}` failed whole-program compilation: {error}"));
    }
}
