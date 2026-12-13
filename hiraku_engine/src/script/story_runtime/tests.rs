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
        "system.hks",
        r#"
            while true {
                let destination = ui.open(@ui.menu.menu)
                if destination == "load" {
                    ui.open(@ui.load.main)
                } else {
                    story.goto(@title, .{ reset: .presentation })
                }
            }
        "#,
        &[
            (
                "ui/menu.hks",
                r#"
                global fn menu(close: Fn(String) -> Unit) -> UiNode {
                    canvas {
                        button { text("Load") }.onClick { close("load") }
                        button { text("Title") }.onClick { close("title") }
                    }
                }
            "#,
            ),
            ("ui/load.hks", UNIT_UI_FIXTURE),
            ("title.hks", ""),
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
    assert_eq!(next_modal(&mut runtime), "ui.menu::menu");
    runtime
        .resume(Value::String("load".into()))
        .expect("select load");
    assert_eq!(next_modal(&mut runtime), "ui.load::main");
    runtime
        .resume(Value::Unit)
        .expect("close load without loading");
    assert_eq!(next_modal(&mut runtime), "ui.menu::menu");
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
    let source = "choice('#id(\"q\")去哪？') {\n    option('#id(\"a\")左边') { log(\"left\") }\n    option(\"\") { log(\"none\") }\n}\n";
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
        "test_story.hks",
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
        ("<bootstrap>", r#"log("bootstrap")"#),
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

#[test]
fn hiding_actor_cancels_prebaked_placement_sequence_and_prevents_resurrection() {
    let code = compile_story_bytecode(
        "hide_cancels_seq.hks",
        r#"
            char("tatr02_ll").pose("a").at(.pos(0, 0)).show()
            seq {
                char("tatr02_ll").at(.pos(0, 10)).scale(1.1).time(10ms)
                char("tatr02_ll").at(.pos(0, 20)).scale(1.2).time(10ms)
                char("tatr02_ll").at(.pos(0, 30)).scale(1.5).time(10ms)
            }
            "mid"
            let cleanup = par {
                char("tatr02_ll").hide().time(0ms)
            }
            cleanup.await()
            "after"
        "#,
    )
    .expect("story compiles");
    let mut story = StoryRuntime::new(code).expect("runtime starts");
    let mut first_step_req = None;
    loop {
        match story.step().expect("step before mid") {
            Some(StoryRuntimeEvent::TaskEffect {
                task,
                instance,
                effect: StoryEffect::ShowCharacter { actor_id, scale, .. },
            }) if actor_id == "tatr02_ll" => {
                if task == ExecutionId::MAIN {
                    story
                        .complete_task_effect(instance)
                        .expect("complete initial show");
                } else {
                    assert!((scale - 1.1).abs() < 1e-4, "first seq step must be scale 1.1");
                    let req = ScriptRequestId(101);
                    story.bind_effect_request(req, instance).expect("bind seq step");
                    first_step_req = Some(req);
                }
            }
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => break,
            Some(_) => {}
            None => panic!("expected dialogue pause at mid"),
        }
    }
    let first_step_req = first_step_req.expect("seq step 1 must be in flight");

    story.resume(Value::Unit).expect("advance past mid");
    let mut saw_cancel = false;
    let mut saw_hide = false;
    let mut resurrected = false;
    loop {
        match story.step().expect("step after mid") {
            Some(StoryRuntimeEvent::CancelEffect {
                request: Some(req),
                effect: StoryEffect::ShowCharacter { actor_id, .. },
                ..
            }) if req == first_step_req && actor_id == "tatr02_ll" => {
                assert!(!saw_hide, "stale seq step must cancel before HideCharacter");
                saw_cancel = true;
            }
            Some(StoryRuntimeEvent::Effect(StoryEffect::HideCharacter {
                actor_id: Some(actor_id),
                ..
            })) if actor_id == "tatr02_ll" => {
                saw_hide = true;
            }
            Some(StoryRuntimeEvent::TaskEffect {
                instance,
                effect: StoryEffect::HideCharacter {
                    actor_id: Some(actor_id),
                    ..
                },
                ..
            }) if actor_id == "tatr02_ll" => {
                saw_hide = true;
                story
                    .complete_task_effect(instance)
                    .expect("complete hide in par");
            }
            Some(StoryRuntimeEvent::TaskEffect {
                task,
                effect: StoryEffect::ShowCharacter { actor_id, .. },
                ..
            }) if task != ExecutionId::MAIN && actor_id == "tatr02_ll" => {
                resurrected = true;
            }
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => break,
            Some(_) => {}
            None => panic!("expected dialogue pause at after"),
        }
    }
    assert!(saw_cancel, "in-flight seq placement step must be cancelled");
    assert!(saw_hide, "HideCharacter must be emitted");
    assert!(!resurrected, "subsequent pre-baked seq steps must never resurrect hidden actor");
    assert_eq!(
        story
            .consume_response(first_step_req, &ScriptResponse::Continue)
            .expect("stale completion is ignored"),
        ResponseDisposition::Stale
    );
}

#[test]
fn newer_show_cancels_placement_sequence_without_cancelling_independent_motion() {
    let code = compile_story_bytecode(
        "show_vs_motion.hks",
        r#"
            let alice = char("alice")
            alice.pose("sad").show()
            seq {
                alice.at(.pos(10, 0)).time(100ms)
                alice.at(.pos(20, 0)).time(100ms)
            }
            seq {
                alice.offset(.pos(0, 8)).time(100ms)
                alice.offset(.pos(0, 0)).time(100ms)
            }
            "mid"
            alice.pose("happy").show()
            "after_show"
            alice.hide().time(0ms)
            "after_hide"
        "#,
    )
    .expect("story compiles");
    let mut story = StoryRuntime::new(code).expect("runtime starts");
    let mut placement_req = None;
    let mut motion_req = None;
    loop {
        match story.step().expect("step to mid") {
            Some(StoryRuntimeEvent::TaskEffect {
                task,
                instance,
                effect: StoryEffect::ShowCharacter { actor_id, position, .. },
            }) if actor_id == "alice" => {
                if task == ExecutionId::MAIN {
                    story
                        .complete_task_effect(instance)
                        .expect("complete initial show");
                } else {
                    assert_eq!(position, [10.0, 0.0]);
                    let req = ScriptRequestId(201);
                    story.bind_effect_request(req, instance).expect("bind placement");
                    placement_req = Some(req);
                }
            }
            Some(StoryRuntimeEvent::TaskEffect {
                task,
                instance,
                effect: StoryEffect::ActorMotion { actor_id, transition, .. },
            }) if task != ExecutionId::MAIN && actor_id == "alice" => {
                assert_eq!(transition.target, [0.0, 8.0]);
                let req = ScriptRequestId(202);
                story.bind_effect_request(req, instance).expect("bind motion");
                motion_req = Some(req);
            }
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => break,
            Some(_) => {}
            None => panic!("expected dialogue pause at mid"),
        }
    }
    let placement_req = placement_req.expect("placement step 1 active");
    let motion_req = motion_req.expect("motion step 1 active");

    story.resume(Value::Unit).expect("advance past mid");
    let mut placement_cancelled = false;
    let mut motion_cancelled = false;
    let mut saw_happy = false;
    loop {
        match story.step().expect("step to after_show") {
            Some(StoryRuntimeEvent::CancelEffect { request: Some(req), .. }) => {
                if req == placement_req {
                    placement_cancelled = true;
                } else if req == motion_req {
                    motion_cancelled = true;
                }
            }
            Some(
                StoryRuntimeEvent::Effect(StoryEffect::ShowCharacter {
                    actor_id,
                    expressions,
                    ..
                })
                | StoryRuntimeEvent::TaskEffect {
                    task: ExecutionId::MAIN,
                    effect: StoryEffect::ShowCharacter {
                        actor_id,
                        expressions,
                        ..
                    },
                    ..
                },
            ) if actor_id == "alice" && expressions.iter().any(|e| e == "happy") => {
                saw_happy = true;
            }
            Some(StoryRuntimeEvent::TaskEffect {
                task,
                effect: StoryEffect::ShowCharacter { actor_id, .. },
                ..
            }) if task != ExecutionId::MAIN && actor_id == "alice" => {
                panic!("stale placement step 2 must not overwrite happy pose");
            }
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => break,
            Some(_) => {}
            None => panic!("expected dialogue pause at after_show"),
        }
    }
    assert!(placement_cancelled, "newer ShowCharacter must cancel stale placement seq");
    assert!(!motion_cancelled, "same-actor ShowCharacter must not cancel independent motion seq");
    assert!(saw_happy, "new happy ShowCharacter must be emitted");

    // Completing step 1 of motion_seq still advances to step 2.
    assert_eq!(
        story
            .consume_response(motion_req, &ScriptResponse::Continue)
            .expect("complete motion step 1"),
        ResponseDisposition::TaskCompleted
    );
    let mut motion_step2_req = None;
    while let Some(event) = story.step().expect("drain motion step 2") {
        if let StoryRuntimeEvent::TaskEffect {
            instance,
            effect: StoryEffect::ActorMotion { actor_id, transition, .. },
            ..
        } = event
            && actor_id == "alice"
        {
            assert_eq!(transition.target, [0.0, 0.0]);
            let req = ScriptRequestId(203);
            story.bind_effect_request(req, instance).expect("bind motion step 2");
            motion_step2_req = Some(req);
        }
    }
    let motion_step2_req = motion_step2_req.expect("motion step 2 must start");

    // Now hiding alice cancels the active motion_seq as well.
    story.resume(Value::Unit).expect("advance past after_show");
    let mut step2_cancelled = false;
    loop {
        match story.step().expect("step to after_hide") {
            Some(StoryRuntimeEvent::CancelEffect { request: Some(req), .. })
                if req == motion_step2_req =>
            {
                step2_cancelled = true;
            }
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => break,
            Some(_) => {}
            None => panic!("expected dialogue pause at after_hide"),
        }
    }
    assert!(step2_cancelled, "hide must cancel active motion seq");
}

#[test]
fn sequence_containing_its_own_show_and_hide_does_not_cancel_itself() {
    let code = compile_story_bytecode(
        "self_hide_seq.hks",
        r#"
            let alice = char("alice")
            let run = seq {
                alice.at(.pos(10, 0)).time(50ms).show()
                alice.hide().time(50ms)
                log("finished")
            }
            run.await()
        "#,
    )
    .expect("story compiles");
    let mut story = StoryRuntime::new(code).expect("runtime starts");
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: show_instance,
        effect: StoryEffect::ShowCharacter { actor_id, .. },
        ..
    }) = story.step().expect("step 1")
    else {
        panic!("expected ShowCharacter task effect");
    };
    assert_eq!(actor_id, "alice");
    assert_eq!(story.step().expect("wait on step 1"), None);

    story
        .complete_task_effect(show_instance)
        .expect("complete show");
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: hide_instance,
        effect: StoryEffect::HideCharacter {
            actor_id: Some(actor_id),
            ..
        },
        ..
    }) = story.step().expect("step 2")
    else {
        panic!("expected HideCharacter task effect");
    };
    assert_eq!(actor_id, "alice");
    assert_eq!(story.step().expect("wait on step 2"), None);

    story
        .complete_task_effect(hide_instance)
        .expect("complete hide");
    assert_eq!(
        story.step().expect("log finished"),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log("finished".into())))
    );
    assert_eq!(
        story.step().expect("story completes"),
        Some(StoryRuntimeEvent::Completed(Value::Unit))
    );
}

#[test]
fn choice_branch_story_call_runs_callee_dialogue_and_preserves_user_script_origin() {
    let dir = std::env::temp_dir().join(format!(
        "hiraku-choice-call-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(
        dir.join("scripts/entry.hks"),
        r#"
choice {
    option("Secret") {
        story.call(@secret_route)
        story.goto(@entry)
    }
}
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("scripts/secret_route.hks"),
        r#"
"Guide": "You discovered the Secret Route!"
"Narrator": "Returning to Entry."
"#,
    )
    .unwrap();

    let vfs = crate::vfs::HdpVfs::new_with_config(&dir, "settings.hson", "scripts/entry.hks");
    let program = crate::script::project::compile_story_program(&vfs, "scripts/entry.hks")
        .expect("compile entry + secret_route");
    let mut story = StoryRuntime::new(program).expect("start story");

    // 1. Reach the choice boundary.
    loop {
        match story.step().expect("step to choice") {
            Some(StoryRuntimeEvent::Choice { .. }) => break,
            Some(_) => {}
            None => panic!("expected choice boundary"),
        }
    }
    story.resume(Value::Int(0)).expect("select secret route option");

    // 2. Option runs `story.call("secret_route.hks")` first (NOT `story.goto`!).
    let call_req = loop {
        match story.step().expect("step to story.call") {
            Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(req))) => break req,
            Some(_) => {}
            None => panic!("expected story.call navigation"),
        }
    };
    assert_eq!(call_req.kind, crate::script::navigation::NavigationKind::Call);
    assert_eq!(story.current_script(), Some("scripts/entry.hks"));
    let target = crate::script::navigation::resolve_navigation_path(
        &vfs,
        story.current_script(),
        &call_req.path,
    );
    assert_eq!(target, "scripts/secret_route.hks");
    story.enter_call(&target).expect("enter secret_route call");

    // 3. Step through both dialogue lines of `secret_route.hks`; `current_script()` must
    // NEVER report `embedded://hiraku_engine/std/dialogue.hks`.
    let mut seen_dialogue = Vec::new();
    let goto_req = loop {
        match story.step().expect("step inside callee") {
            Some(StoryRuntimeEvent::Effect(StoryEffect::Say { text, .. })) => {
                assert_eq!(
                    story.current_script(),
                    Some("scripts/secret_route.hks"),
                    "current_script must stay on user callee script during dialogue"
                );
                seen_dialogue.push(text);
            }
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => {
                assert_eq!(
                    story.current_script(),
                    Some("scripts/secret_route.hks"),
                    "current_script must never leak embedded dialogue.hks"
                );
                story.resume(Value::Unit).expect("advance dialogue");
            }
            Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(req))) => break req,
            Some(_) => {}
            None => panic!("expected return + story.goto after callee finishes"),
        }
    };
    assert_eq!(
        seen_dialogue,
        vec![
            "You discovered the Secret Route!".to_string(),
            "Returning to Entry.".to_string(),
        ]
    );
    assert_eq!(goto_req.kind, crate::script::navigation::NavigationKind::Goto);
    assert_eq!(story.current_script(), Some("scripts/entry.hks"));
    assert_eq!(
        crate::script::navigation::resolve_navigation_path(
            &vfs,
            story.current_script(),
            &goto_req.path,
        ),
        "scripts/entry.hks"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
