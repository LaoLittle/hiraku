
use super::*;
use crate::script::execution_runtime::{ExecutionEvent, ExecutionId, ExecutionRuntime};
use hiraku_script::Value;

fn source(path: &str, text: &str) -> ScriptSource {
    ScriptSource {
        path: path.into(),
        source: text.into(),
        namespace: None,
    }
}

#[test]
fn shared_actor_initializer_retains_state_across_entry_and_restore() {
    use crate::script::story_runtime::{StoryRuntime, StoryRuntimeEvent};
    let sources = vec![
        source("common/seed.hks", "module seed\nglobal let value = 1"),
        source(
            "common/char.hks",
            "module characters\nimport seed\nglobal let alice: Actor = char(\"alice\")\nglobal var visits = seed.value",
        ),
        source(
            "chapter.hks",
            "import characters.*\nvisits += 1\nalice.pose(\"happy\")",
        ),
        source("next.hks", "import characters.*\nvisits += 1"),
    ];
    assert!(
        compile_sources(sources.clone(), "common/char.hks")
            .unwrap_err()
            .contains("library")
    );
    let chapter = compile_sources(sources.clone(), "chapter.hks").expect("named actor project");
    assert!(chapter.for_path("common/char.hks").is_none());
    let mut runtime = StoryRuntime::new(chapter.clone()).expect("entry");
    let mut completed = false;
    for _ in 0..300 {
        if matches!(
            runtime.step().expect("shared actor works"),
            Some(StoryRuntimeEvent::Completed(_))
        ) {
            completed = true;
            break;
        }
    }
    assert!(completed);
    assert_eq!(
        runtime.export_global("characters.visits").unwrap(),
        Some(Value::Int(2))
    );
    let next = compile_sources(sources, "next.hks").expect("next");
    let mut called = StoryRuntime::new(next.clone()).unwrap();
    called.transfer_globals(&runtime).unwrap();
    assert!(called.adopt_session(&mut runtime, false).is_empty());
    for _ in 0..100 {
        if matches!(
            called.step().unwrap(),
            Some(StoryRuntimeEvent::Completed(_))
        ) {
            break;
        }
    }
    assert_eq!(
        called.export_global("characters.visits").unwrap(),
        Some(Value::Int(3))
    );
    runtime.transfer_globals(&called).unwrap();
    assert!(runtime.adopt_session(&mut called, false).is_empty());
    let mut restored = StoryRuntime::restore(chapter.clone(), runtime.snapshot().unwrap()).unwrap();
    assert_eq!(
        restored.export_global("characters.visits").unwrap(),
        Some(Value::Int(3))
    );
    let mut retained = StoryRuntime::new(next.clone()).unwrap();
    retained.transfer_globals(&restored).unwrap();
    assert!(retained.adopt_session(&mut restored, true).is_empty());
    for _ in 0..100 {
        if matches!(
            retained.step().unwrap(),
            Some(StoryRuntimeEvent::Completed(_))
        ) {
            break;
        }
    }
    assert_eq!(
        retained.export_global("characters.visits").unwrap(),
        Some(Value::Int(4))
    );
    // Session reset uses a fresh runtime rather than inheriting session state.
    let mut reset = StoryRuntime::new(next).unwrap();
    for _ in 0..100 {
        if matches!(reset.step().unwrap(), Some(StoryRuntimeEvent::Completed(_))) {
            break;
        }
    }
    assert_eq!(
        reset.export_global("characters.visits").unwrap(),
        Some(Value::Int(2))
    );
}

#[test]
fn user_story_cannot_call_dialogue_primitives_directly() {
    let error = compile_sources(
        vec![source(
            "entry.hks",
            "intrinsics.engine.say(\"alice\", \"Hello\")",
        )],
        "entry.hks",
    )
    .err()
    .expect("user has no dialogue capability");
    assert!(error.contains("dialogue.write"), "{error}");
}

#[test]
fn standalone_library_frame_restores_and_ellipsis_appends() {
    use crate::script::{
        capabilities::{StoryEffect, StoryWait},
        story_runtime::{StoryRuntime, StoryRuntimeEvent},
    };
    let code = crate::script::capabilities::compile_story_bytecode(
        "entry.hks",
        r#"
            let name = "bob"
            char("alice"): "Hello"
            ...: " ${name}"
        "#,
    )
    .expect("standalone story compiles with library");
    let mut runtime = StoryRuntime::new(code.clone()).expect("runtime");
    let mut restored = false;
    let mut appended = false;
    for _ in 0..60 {
        match runtime.step().expect("dialogue wrapper executes") {
            Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) if !restored => {
                let bytes = hiraku_script::hson::to_vec(
                    &runtime.snapshot().expect("save library call frame"),
                )
                .expect("serialize snapshot");
                runtime = StoryRuntime::restore(
                    code.clone(),
                    hiraku_script::hson::from_slice(&bytes).expect("decode"),
                )
                .expect("restore linked library frame");
                runtime
                    .resume(Value::Unit)
                    .expect("advance restored dialogue");
                restored = true;
            }
            Some(StoryRuntimeEvent::Effect(StoryEffect::ContinueDialogue { text, .. })) => {
                assert_eq!(text, " bob");
                appended = true;
                break;
            }
            _ => {}
        }
    }
    assert!(restored && appended);
}

#[test]
fn exported_function_links_without_executing_provider_and_restores_its_call_frame() {
    let compile = || {
        compile_sources(
            vec![
                source(
                    "chapter.hks",
                    "global var score = 1\nrecord(\"alice\")\nlog(\"bob\")",
                ),
                source(
                    "common.hks",
                    "global fn record(id: String) { log(id) }\nunreachable()",
                ),
            ],
            "chapter.hks",
        )
        .expect("project compiles")
    };
    let mut runtime = ExecutionRuntime::new(compile()).expect("entry links");
    let mut calls = Vec::new();
    for _ in 0..100 {
        match runtime.step().expect("project advances") {
            Some(ExecutionEvent::Call { execution, call }) => {
                calls.push(call.arguments[0].value.clone());
                let bytes = hiraku_script::hson::to_vec(&runtime.snapshot()).expect("snapshot");
                runtime = ExecutionRuntime::restore(
                    compile(),
                    hiraku_script::hson::from_slice(&bytes).expect("decode state"),
                )
                .expect("restore external frame");
                runtime
                    .resume(execution, Value::Unit)
                    .expect("resume native call");
            }
            Some(ExecutionEvent::Completed {
                execution: ExecutionId::MAIN,
                ..
            }) => break,
            _ => {}
        }
    }
    assert_eq!(
        calls,
        [Value::String("alice".into()), Value::String("bob".into())]
    );
    assert!(
        runtime
            .export_global("score")
            .expect("export score")
            .is_some()
    );
}

#[test]
fn provider_closure_uses_its_own_module_and_shared_globals() {
    use crate::script::execution_runtime::ExecutionMode;
    let code = compile_sources(vec![
            source("entry.hks", "global var score = 1\nglobal var other = 10\nstart()\nif score != 2 || other != 13 { panic(\"stale child globals\") }"),
            source("common.hks", "global var other: Int\nglobal var score: Int\nglobal fn start() { par { score += 1\nother += 3\nlog(\"alice\") } }"),
        ], "entry.hks").expect("project compiles");
    let mut runtime = ExecutionRuntime::new(code.clone()).expect("runtime");
    let call = loop {
        if let Some(ExecutionEvent::Call { call, .. }) = runtime.step().expect("start") {
            break call;
        }
    };
    let child = runtime
        .spawn(&call.arguments[0].value, ExecutionMode::Interactive)
        .expect("provider closure");
    let before_restore = runtime.globals_revision();
    runtime = ExecutionRuntime::restore(code, runtime.snapshot()).expect("restore both executions");
    assert_ne!(runtime.globals_revision(), before_restore);
    let before_child = runtime.globals_revision();
    let mut logged = false;
    for _ in 0..100 {
        match runtime.step_children().expect("run closure") {
            Some(ExecutionEvent::Call { execution, call }) => {
                assert_eq!(execution, child);
                assert_eq!(call.arguments[0].value, Value::String("alice".into()));
                runtime.resume(execution, Value::Unit).expect("resume log");
                logged = true;
            }
            Some(ExecutionEvent::Completed { execution, .. }) if execution == child => break,
            _ => {}
        }
    }
    assert!(logged);
    assert_ne!(runtime.globals_revision(), before_child);
    runtime
        .resume(ExecutionId::MAIN, Value::Unit)
        .expect("resume builder after child");
    let mut completed = false;
    for _ in 0..100 {
        match runtime.step().expect("caller sees child stores") {
            Some(ExecutionEvent::Completed {
                execution: ExecutionId::MAIN,
                ..
            }) => {
                completed = true;
                break;
            }
            Some(ExecutionEvent::Statement {
                execution: ExecutionId::MAIN,
                ..
            })
            | None => {}
            event => panic!("unexpected caller event: {event:?}"),
        }
    }
    assert!(
        completed,
        "caller completes after observing the child's writes"
    );
    assert_eq!(
        runtime.export_global("score").expect("export score"),
        Some(Value::Int(2))
    );
    assert_eq!(
        runtime.export_global("other").expect("export other"),
        Some(Value::Int(13))
    );
}
