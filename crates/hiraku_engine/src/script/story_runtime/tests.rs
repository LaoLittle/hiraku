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
                let destination = ui.open(@ui.menu.menu, ())
                if destination == "load" {
                    ui.open(@ui.load.main, ())
                } else {
                    story.goto(@title, .{ reset: .presentation })
                }
            }
        "#,
        &[
            (
                "ui/menu.hks",
                r#"
                @:context(modal: Modal<Unit, String>)
                global fn menu() -> UiNode {
                    box {
                        button { text("Load") }.onClick { modal.closer.close("load") }
                        button { text("Title") }.onClick { modal.closer.close("title") }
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
    let source = "choice {\n    prompt(\"#id[q]去哪？\")\n    option(\"#id[a]左边\") { log(\"left\") }\n    option(\"\") { log(\"none\") }\n}\n";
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
                        f"Iteration {count}"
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

#[test]
fn nested_choices_unwind_return_values_and_survive_snapshot_restore() {
    let code = compile_story_bytecode(
        "nested_choice.hks",
        r#"
            let outer = choice {
                prompt("Outer?")
                option("Stay") {
                    log("outer-stay")
                }
                option("Deeper") {
                    log("outer-deeper-before")
                    let inner = choice {
                        prompt("Inner?")
                        option("Left") {
                            log("inner-left")
                            "inner dialogue"
                        }
                        option("Right") {
                            log("inner-right")
                        }
                    }
                    log("inner-picked:" + inner.toString())
                }
            }
            log("outer-picked:" + outer.toString())
        "#,
    )
    .expect("compile nested choice");
    let mut story = StoryRuntime::new(code.clone()).expect("start story");

    let Some(StoryRuntimeEvent::Choice { prompt, options, .. }) = story.step().unwrap() else {
        panic!("expected outer choice");
    };
    assert_eq!(prompt, "Outer?");
    assert_eq!(options, vec!["Stay", "Deeper"]);
    story.resume(Value::Int(1)).expect("select Deeper");

    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "outer-deeper-before".into()
        )))
    );

    let Some(StoryRuntimeEvent::Choice { prompt, options, .. }) = story.step().unwrap() else {
        panic!("expected inner choice");
    };
    assert_eq!(prompt, "Inner?");
    assert_eq!(options, vec!["Left", "Right"]);

    // Snapshot & restore while awaiting the inner choice selection.
    let mut restored_at_inner_choice =
        StoryRuntime::restore(code.clone(), story.snapshot().expect("snapshot inner choice"))
            .expect("restore inner choice");
    assert!(matches!(
        restored_at_inner_choice.restored_boundary_event(),
        Some(StoryRuntimeEvent::Choice { ref prompt, .. }) if prompt == "Inner?"
    ));

    // Advance original into the inner branch, then snapshot mid-branch at dialogue wait.
    story.resume(Value::Int(0)).expect("select Left");
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "inner-left".into()
        )))
    );
    assert!(matches!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Say { ref text, .. })) if text == "inner dialogue"
    ));
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance))
    );
    let mut restored_mid_branch =
        StoryRuntime::restore(code, story.snapshot().expect("snapshot mid inner branch"))
            .expect("restore mid inner branch");

    // Both live and mid-branch-restored unwind cleanly through inner -> outer -> MAIN.
    for runtime in [&mut story, &mut restored_mid_branch] {
        runtime.resume(Value::Unit).expect("advance inner dialogue");
        assert_eq!(
            runtime.step().unwrap(),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
                "inner-picked:0".into()
            )))
        );
        assert_eq!(
            runtime.step().unwrap(),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
                "outer-picked:1".into()
            )))
        );
        assert_eq!(
            runtime.step().unwrap(),
            Some(StoryRuntimeEvent::Completed(Value::Unit))
        );
    }

    // Restored-at-inner-choice can take the alternate branch cleanly.
    restored_at_inner_choice
        .resume(Value::Int(1))
        .expect("select Right");
    assert_eq!(
        restored_at_inner_choice.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "inner-right".into()
        )))
    );
    assert_eq!(
        restored_at_inner_choice.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "inner-picked:1".into()
        )))
    );
    assert_eq!(
        restored_at_inner_choice.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "outer-picked:1".into()
        )))
    );
    assert_eq!(
        restored_at_inner_choice.step().unwrap(),
        Some(StoryRuntimeEvent::Completed(Value::Unit))
    );
}

#[test]
fn choice_branch_supports_par_seq_and_random_int() {
    let code = compile_story_bytecode(
        "choice_with_par_seq.hks",
        r#"
            choice {
                prompt("Go?")
                option("Yes") {
                    let roll = randomInt(1, 5)
                    log("roll:" + roll.toString())
                    par {
                        delay().time(100ms)
                        delay().time(200ms)
                    }.await()
                    log("after-par")
                }
            }
            log("done")
        "#,
    )
    .expect("compile choice with par/seq/randomInt");
    let mut story = StoryRuntime::new(code).expect("start story");

    assert!(matches!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Choice { .. })
    ));
    story.resume(Value::Int(0)).expect("pick Yes");
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::RandomInt { min: 1, max: 5 })
    );
    story.resume(Value::Int(3)).expect("supply roll");
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log("roll:3".into())))
    );
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: d1,
        effect: StoryEffect::Delay { .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected first parallel delay");
    };
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: d2,
        effect: StoryEffect::Delay { .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected second parallel delay");
    };
    assert_eq!(story.step().unwrap(), None);
    story.complete_task_effect(d1).unwrap();
    assert_eq!(story.step().unwrap(), None);
    story.complete_task_effect(d2).unwrap();
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "after-par".into()
        )))
    );
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log("done".into())))
    );
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Completed(Value::Unit))
    );
}

#[test]
fn nested_par_containing_seqs_runs_concurrently_and_joins_all_children() {
    let code = compile_story_bytecode(
        "par_of_seqs.hks",
        r#"
            par {
                seq {
                    delay().time(100ms)
                    log("seq1-mid")
                    delay().time(200ms)
                }
                seq {
                    delay().time(300ms)
                    log("seq2-mid")
                }
            }.await()
            log("all-joined")
        "#,
    )
    .expect("compile par of seqs");
    let mut story = StoryRuntime::new(code).expect("start story");

    // Both seqs start their first delay concurrently.
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: s1_a,
        effect: StoryEffect::Delay { duration: d1_a, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected seq1 first delay");
    };
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: s2_a,
        effect: StoryEffect::Delay { duration: d2_a, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected seq2 first delay");
    };
    assert!((d1_a.as_secs_f32() - 0.1).abs() < 1e-4);
    assert!((d2_a.as_secs_f32() - 0.3).abs() < 1e-4);
    assert_eq!(story.step().unwrap(), None);

    // Completing seq2 first should NOT complete the outer par because seq1 is still running.
    story.complete_task_effect(s2_a).unwrap();
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "seq2-mid".into()
        )))
    );
    assert_eq!(story.step().unwrap(), None);

    // Completing seq1's first delay advances seq1 to its log and second delay.
    story.complete_task_effect(s1_a).unwrap();
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "seq1-mid".into()
        )))
    );
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: s1_b,
        effect: StoryEffect::Delay { duration: d1_b, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected seq1 second delay");
    };
    assert!((d1_b.as_secs_f32() - 0.2).abs() < 1e-4);
    assert_eq!(story.step().unwrap(), None);

    // Completing seq1's final delay joins the outer par and resumes MAIN in the same step.
    story.complete_task_effect(s1_b).unwrap();
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "all-joined".into()
        )))
    );
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Completed(Value::Unit))
    );
}

#[test]
fn nested_seq_containing_par_waits_before_and_after_parallel_block() {
    let code = compile_story_bytecode(
        "seq_of_par.hks",
        r#"
            seq {
                delay().time(100ms)
                par {
                    delay().time(200ms)
                    delay().time(300ms)
                }
                delay().time(400ms)
            }.await()
            log("finished")
        "#,
    )
    .expect("compile seq of par");
    let mut story = StoryRuntime::new(code.clone()).expect("start story");

    // Step 1: ONLY the leading 0.1s delay runs first (par must NOT start early).
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: first,
        effect: StoryEffect::Delay { duration, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected leading delay");
    };
    assert!((duration.as_secs_f32() - 0.1).abs() < 1e-4);
    assert_eq!(story.step().unwrap(), None);

    // Verify snapshot/restore works while pending_spawn is buffered!
    let mut story = StoryRuntime::restore(code.clone(), story.snapshot().expect("snapshot pending_spawn"))
        .expect("restore pending_spawn");
    // Drain reissued TaskEffect for `first`
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: reissued_first, ..
    }) = story.step().unwrap()
    else {
        panic!("expected reissued leading delay");
    };
    assert_eq!(reissued_first, first);
    assert_eq!(story.step().unwrap(), None);

    // Step 2: Completing 0.1s launches BOTH parallel delays (0.2s & 0.3s) concurrently, NOT 0.4s yet.
    story.complete_task_effect(first).unwrap();
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: p1,
        effect: StoryEffect::Delay { duration: dp1, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected par delay 1");
    };
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: p2,
        effect: StoryEffect::Delay { duration: dp2, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected par delay 2");
    };
    assert!((dp1.as_secs_f32() - 0.2).abs() < 1e-4);
    assert!((dp2.as_secs_f32() - 0.3).abs() < 1e-4);
    assert_eq!(story.step().unwrap(), None);

    // Completing only one parallel delay must NOT start the trailing 0.4s delay.
    story.complete_task_effect(p1).unwrap();
    assert_eq!(story.step().unwrap(), None);

    // Step 3: Completing the second parallel delay starts the trailing 0.4s delay.
    story.complete_task_effect(p2).unwrap();
    let Some(StoryRuntimeEvent::TaskEffect {
        instance: last,
        effect: StoryEffect::Delay { duration: d_last, .. },
        ..
    }) = story.step().unwrap()
    else {
        panic!("expected trailing delay");
    };
    assert!((d_last.as_secs_f32() - 0.4).abs() < 1e-4);
    assert_eq!(story.step().unwrap(), None);

    // Step 4: Completing 0.4s completes outer seq and resumes MAIN.
    story.complete_task_effect(last).unwrap();
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "finished".into()
        )))
    );
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Completed(Value::Unit))
    );
}

#[test]
fn choice_inside_par_is_rejected_with_unsupported_task_control() {
    let code = compile_story_bytecode(
        "choice_in_par.hks",
        r#"
            par {
                choice {
                    prompt("Bad")
                    option("A") {}
                }
            }.await()
        "#,
    )
    .expect("compile choice in par");
    let mut story = StoryRuntime::new(code).expect("start story");
    let err = story.step().expect_err("choice inside par must be rejected");
    assert!(
        matches!(
            err,
            StoryRuntimeError::UnsupportedTaskControl(StoryControl::BeginChoice { .. })
        ),
        "unexpected error: {err:?}"
    );
}

#[test]
fn choice_builder_receiver_lambda_rejects_misplaced_option_at_compile_time_and_supports_helpers() {
    // 1. Bare `option` outside `choice` fails at compile time.
    let err = compile_story_bytecode("bare_option.hks", r#"option("Lonely") {}"#)
        .expect_err("option outside choice must fail compilation");
    assert!(
        err.contains("unknown identifier `option`"),
        "unexpected compile error: {err}"
    );

    // 2. Direct `option` inside another `option`'s body without a nested `choice` fails at compile time.
    let err = compile_story_bytecode(
        "leaked_option.hks",
        r#"
            choice {
                prompt("Outer")
                option("A") {
                    option("B") {}
                }
            }
        "#,
    )
    .expect_err("option inside option body must not inherit outer ChoiceBuilder");
    assert!(
        err.contains("unknown identifier `option`"),
        "unexpected compile error: {err}"
    );

    // 3. Passing explicit `self: ChoiceBuilder` or a `ChoiceBuilder.() -> Unit` helper works!
    let code = compile_story_bytecode(
        "choice_builder_helper.hks",
        r#"
            fn addBonus(b: ChoiceBuilder) {
                b.option("Bonus") {
                    log("picked-bonus")
                }
            }

            fn commonOptions(body: ChoiceBuilder.() -> Unit) {
                choice {
                    prompt("Pick")
                    option("Base") {
                        log("picked-base")
                    }
                    addBonus(self)
                    body()
                }
            }

            commonOptions {
                option("Extra") {
                    log("picked-extra")
                }
            }
        "#,
    )
    .expect("compile ChoiceBuilder helper");
    let mut story = StoryRuntime::new(code).expect("start story");
    let Some(StoryRuntimeEvent::Choice {
        prompt, options, ..
    }) = story.step().unwrap()
    else {
        panic!("expected choice event");
    };
    assert_eq!(prompt, "Pick");
    assert_eq!(options, vec!["Base", "Bonus", "Extra"]);
    story.resume(Value::Int(2)).expect("pick Extra");
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(
            "picked-extra".into()
        )))
    );
    assert_eq!(
        story.step().unwrap(),
        Some(StoryRuntimeEvent::Completed(Value::Unit))
    );
}

#[test]
fn choice_prompt_dsl_supports_branch_placement_and_enforces_at_most_once() {
    // 1. Legacy `choice("prompt") { ... }` is rejected at compile time.
    assert!(
        compile_story_bytecode(
            "legacy_choice.hks",
            r#"choice("Legacy") { option("A") {} }"#,
        )
        .is_err(),
        "legacy 2-arg choice overload must be rejected"
    );

    // 2. Omitting prompt produces empty prompt.
    let no_prompt = compile_story_bytecode(
        "no_prompt.hks",
        r#"choice { option("Only") { log("only") } }"#,
    )
    .expect("choice without prompt compiles");
    let mut rt = StoryRuntime::new(no_prompt).unwrap();
    let Some(StoryRuntimeEvent::Choice { prompt, options, .. }) = rt.step().unwrap() else {
        panic!("expected choice");
    };
    assert_eq!(prompt, "");
    assert_eq!(options, vec!["Only"]);

    // 3. Calling prompt(...) after options and inside a branch works cleanly.
    let late_prompt = compile_story_bytecode(
        "late_prompt.hks",
        r#"
            let urgent = true
            choice {
                option("Wait") { log("wait") }
                if urgent {
                    prompt("Act now?")
                } else {
                    prompt("Take your time.")
                }
            }
        "#,
    )
    .expect("branch prompt compiles");
    let mut rt = StoryRuntime::new(late_prompt).unwrap();
    let Some(StoryRuntimeEvent::Choice { prompt, .. }) = rt.step().unwrap() else {
        panic!("expected choice");
    };
    assert_eq!(prompt, "Act now?");

    // 4. Calling prompt(...) twice in the same choice block raises a clear runtime error.
    let dup_prompt = compile_story_bytecode(
        "dup_prompt.hks",
        r#"
            choice {
                prompt("First")
                prompt("Second")
                option("A") {}
            }
        "#,
    )
    .expect("duplicate prompt compiles for runtime at-most-once check");
    let mut rt = StoryRuntime::new(dup_prompt).unwrap();
    let err = rt
        .step()
        .expect_err("duplicate prompt must fail at runtime")
        .to_string();
    assert!(
        err.contains("at most once"),
        "expected clear at-most-once error, got: {err}"
    );
}
