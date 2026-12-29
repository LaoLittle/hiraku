use std::{collections::BTreeMap, sync::Arc};

use hiraku_script::{ScriptSource, Value};

use crate::{
    input::policy::InputMode,
    script::{capabilities::{StoryEffect, ui_roles::{UiRole, UiTarget}}, project::compile_library_project_checked, story::{StoryProgram, StoryRuntime, StoryRuntimeEvent, UNIT_UI_FIXTURE, compile_story_fixture}},
};

fn expect_input(runtime: &mut StoryRuntime, expected: &InputMode) {
    assert_eq!(
        runtime.step().expect("input transition executes"),
        Some(StoryRuntimeEvent::Effect(StoryEffect::InputMode(expected.clone()))),
    );
}

fn expect_log(runtime: &mut StoryRuntime, expected: &str) {
    assert_eq!(
        runtime.step().expect("story continues"),
        Some(StoryRuntimeEvent::Effect(StoryEffect::Log(expected.into()))),
    );
}

fn restore(code: &StoryProgram, runtime: &StoryRuntime) -> StoryRuntime {
    let bytes = hiraku_script::bhson::to_vec(&runtime.snapshot().expect("stable checkpoint"))
        .expect("encode BHSON checkpoint");
    StoryRuntime::restore(
        code.clone(),
        hiraku_script::bhson::from_slice(&bytes).expect("decode BHSON checkpoint"),
    ).expect("restore real scoped invocation frames")
}

fn expect_role(
    runtime: &mut StoryRuntime,
    registry: &mut BTreeMap<String, String>,
    role: UiRole,
    component: Option<&str>,
) {
    assert_eq!(
        runtime.step().expect("role transition executes"),
        Some(StoryRuntimeEvent::Effect(StoryEffect::SetUiRole {
            role,
            component: component.map(|path| Arc::new(path.to_owned())),
        })),
    );
    match component {
        Some(path) => { registry.insert(role.as_key().into(), path.into()); }
        None => { registry.remove(role.as_key()); }
    }
}

fn expect_role_modal(
    runtime: &mut StoryRuntime,
    registry: &BTreeMap<String, String>,
    role: UiRole,
    component: &str,
) {
    match runtime.step().expect("open role UI") {
        Some(StoryRuntimeEvent::OpenUi { target, origin, arguments }) => {
            assert_eq!(target, UiTarget::Role(role));
            assert_eq!(target.resolve(registry, origin.as_deref()).unwrap(), component);
            assert_eq!(arguments.len(), 1);
        }
        event => panic!("expected scoped role UI, got {event:?}"),
    }
}

#[test]
fn click_skip_latches_joined_group_not_other_operations_or_the_next_slice() {
    use crate::script::story::ScriptRequestId;
    let code = compile_story_fixture("click_skip.hks", r#"
        delay().time(60s)
        scene.captureComposition().await()
        scene.revealComposition().time(500ms).await()
        story.withClickSkip() {
            scene.picture("sweep", "light").x(85).time(750ms)
            delay().unscaled().time(6s).await()
            scene.picture("notice", "notice/second").transition(.fade).time(300ms).await()
        }
        story.withClickSkip() {
            scene.captureComposition().await()
            scene.revealComposition().time(1s).await()
        }
        log("done")
    "#, &[]).unwrap();
    let mut story = StoryRuntime::new(code).unwrap();
    let bind = |story: &mut StoryRuntime, id| {
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect, .. }) = story.step().unwrap()
            else { panic!("expected operation {id}") };
        story.bind_effect_request(ScriptRequestId(id), instance).unwrap();
        (instance, effect)
    };
    let (detached, _) = bind(&mut story, 1);
    for id in [2, 3] {
        let (instance, _) = bind(&mut story, id);
        assert_eq!(story.step().unwrap(), None);
        assert!(!story.click_skip_foreground(), "unscoped presentation ignores the click");
        story.complete_task_effect(instance).unwrap();
    }
    let (motion, _) = bind(&mut story, 4);
    let (hold, _) = bind(&mut story, 5);
    assert_eq!(story.step().unwrap(), None);
    assert!(story.click_skip_foreground());
    assert!(!story.click_finish_requested(ScriptRequestId(1)));
    for id in [4, 5] { assert!(story.click_finish_requested(ScriptRequestId(id))); }
    story.complete_task_effect(hold).unwrap();
    let (replace, effect) = bind(&mut story, 6);
    assert!(matches!(effect, StoryEffect::Picture(crate::scene::pictures::PictureCommand::Show { path, .. })
        if path == "notice/second"));
    assert!(story.click_finish_requested(ScriptRequestId(6)), "replacement executes, but its fade finishes immediately");
    assert_eq!(story.step().unwrap(), None);
    story.complete_task_effect(replace).unwrap();
    let (capture, _) = bind(&mut story, 7);
    assert_eq!(story.step().unwrap(), None);
    assert!(!story.click_finish_requested(ScriptRequestId(7)), "the click does not cross the closing brace");
    story.complete_task_effect(capture).unwrap();
    let (next, _) = bind(&mut story, 8);
    assert_eq!(story.step().unwrap(), None);
    assert!(story.click_skip_foreground());
    assert!(story.click_finish_requested(ScriptRequestId(8)));
    for instance in [next, motion, detached] { story.complete_task_effect(instance).unwrap(); }
    expect_log(&mut story, "done");
}

#[test]
fn input_scope_survives_ui_and_operation_bhson_checkpoints_and_returns_owned_value() {
    let code = compile_story_fixture("chapters/scoped.hks", r#"
        var captured = "start"
        type Disabled = .{ enabled: Bool }
        global let answer: .{ label: String, count: Int } = story.withInput(Disabled.{ enabled: false }) {
            captured = captured + ":ui"
            ui.open(@root.ui.gate.main, ())
            let operation = delay().time(0.000000001s)
            operation.await()
            captured = captured + ":operation"
            return .{ label: captured, count: 7 }
        }
        global let observed = captured
        log(answer.label)
    "#, &[("ui/gate.hks", UNIT_UI_FIXTURE)]).expect("generic scope result is a concrete record");
    let mut runtime = StoryRuntime::new(code.clone()).unwrap();
    let mut base = InputMode { fast_forward: true, auto: true, ..InputMode::default() };
    base.permissions.pause = false;
    base.permissions.history = false;
    runtime.synchronize_input_mode(&base);
    let disabled = InputMode { enabled: false, fast_forward: false, auto: false, ..base.clone() };
    expect_input(&mut runtime, &disabled);
    runtime.acknowledge_input_mode(&disabled);
    let modal = runtime.step().unwrap().expect("UI boundary inside disabled scope");
    match &modal {
        StoryRuntimeEvent::OpenUi { target, origin, .. } => {
            assert_eq!(target.resolve(&BTreeMap::new(), origin.as_deref()).unwrap(), "ui.gate::main");
        }
        event => panic!("expected modal boundary, got {event:?}"),
    }
    assert_eq!(runtime.step().unwrap(), None, "scope cannot return while its UI is open");
    runtime = restore(&code, &runtime);
    assert_eq!(runtime.restored_boundary_event(), Some(modal));
    runtime.synchronize_input_mode(&disabled);
    runtime.resume(Value::Unit).unwrap();
    let operation = runtime.step().unwrap().expect("real operation dispatch");
    let instance = match &operation {
        StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::Delay { duration, .. }, .. } => {
            assert_eq!(*duration, std::time::Duration::from_nanos(1));
            *instance
        }
        event => panic!("expected awaited delay, got {event:?}"),
    };
    assert_eq!(runtime.step().unwrap(), None, "scope remains active until operation completion");
    assert_eq!(runtime.export_global("chapters.scoped.answer").unwrap(), None);
    runtime = restore(&code, &runtime);
    assert_eq!(runtime.step().unwrap(), Some(operation));
    runtime.synchronize_input_mode(&disabled);
    assert_eq!(runtime.step().unwrap(), None);
    runtime.complete_task_effect(instance).unwrap();
    expect_input(&mut runtime, &base);
    runtime.acknowledge_input_mode(&base);
    expect_log(&mut runtime, "start:ui:operation");
    assert_eq!(runtime.export_global("chapters.scoped.answer").unwrap(), Some(Value::Map(hiraku_script::IndexMap::from([
        ("label".into(), Value::String("start:ui:operation".into())),
        ("count".into(), Value::Int(7)),
    ]))));
    assert_eq!(runtime.export_global("chapters.scoped.observed").unwrap(), Some(Value::String("start:ui:operation".into())));
    assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Completed(_))));
    assert!(runtime.take_scope_restorations().next().is_none());
}

#[test]
fn early_return_and_terminal_goto_or_failure_restore_all_scoped_state() {
    let code = compile_story_fixture("early.hks", r#"
        global let answer: Int = ui.withRole(roles.menu, @ui.gate.main) {
            story.withInput(.{ enabled: false }) {
                if true { return 23 }
                99
            }
        }
        log(answer.toString())
    "#, &[("ui/gate.hks", UNIT_UI_FIXTURE)]).expect("early return retains concrete Int inference");
    let mut runtime = StoryRuntime::new(code).unwrap();
    let base = InputMode::default();
    let disabled = InputMode { enabled: false, ..base.clone() };
    runtime.synchronize_input_mode(&base);
    let mut registry = BTreeMap::new();
    runtime.synchronize_ui_roles(&registry);
    expect_role(&mut runtime, &mut registry, UiRole::Menu, Some("ui.gate::main"));
    expect_input(&mut runtime, &disabled);
    expect_input(&mut runtime, &base);
    expect_role(&mut runtime, &mut registry, UiRole::Menu, None);
    expect_log(&mut runtime, "23");
    assert_eq!(runtime.export_global("early.answer").unwrap(), Some(Value::Int(23)));
    assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Completed(_))));
    assert!(registry.is_empty());

    for (terminal, failure) in [("story.goto(@next)", false), ("panic(\"scope exploded\")", true)] {
        let source = format!(r#"
            fn exitScope() -> Never {{
                story.withInput(.{{ enabled: false }}) {{
                    ui.withRole(roles.menu, @ui.gate.main) {{ {terminal} }}
                }}
            }}
            exitScope()
        "#);
        let code = compile_story_fixture("terminal.hks", &source, &[("ui/gate.hks", UNIT_UI_FIXTURE), ("next.hks", "")])
            .expect("Never bodies need no synthetic Unit tail");
        let mut runtime = StoryRuntime::new(code).unwrap();
        runtime.synchronize_input_mode(&base);
        runtime.synchronize_ui_roles(&BTreeMap::new());
        expect_input(&mut runtime, &disabled);
        runtime.acknowledge_input_mode(&disabled);
        expect_role(&mut runtime, &mut registry, UiRole::Menu, Some("ui.gate::main"));
        if failure {
            let report = runtime.step().expect_err("terminal callback fails").to_string();
            assert!(report.contains("scope exploded"), "{report}");
        } else {
            assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(request)))
                if request.path == "next.hks"));
            assert_eq!(runtime.step().unwrap(), None, "Never callback cannot fall through");
        }
        // The engine uses this same cancellation boundary on failed execution or committed goto.
        runtime.cancel_pending_work().unwrap();
        assert_eq!(runtime.take_scope_restorations().collect::<Vec<_>>(), vec![
            StoryEffect::InputMode(base.clone()),
            StoryEffect::SetUiRole { role: UiRole::Menu, component: None },
        ]);
        runtime.cancel_pending_work().unwrap();
        assert!(runtime.take_scope_restorations().next().is_none(), "cleanup cannot leak or restore twice");
        registry.clear();
    }

    // Presentation-reset navigation must not project an abandoned scope's
    // old baseline into the new scene after its authoritative reset.
    let source = compile_story_fixture("old.hks",
        "story.input(.{ permissions: .{ rollback: false } })\nstory.withInput(.{ enabled: false }) { story.goto(@next) }",
        &[("next.hks", "")]).unwrap();
    let mut previous = StoryRuntime::new(source).unwrap();
    let restricted = InputMode { permissions: crate::input::InputPermissions { rollback: false, ..Default::default() }, ..base.clone() };
    expect_input(&mut previous, &restricted);
    expect_input(&mut previous, &InputMode { enabled: false, ..restricted });
    assert!(matches!(previous.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(_)))));
    let code = compile_story_fixture("next.hks", "ui.open(@ui.gate.main, ())", &[("ui/gate.hks", UNIT_UI_FIXTURE)]).unwrap();
    let mut next = StoryRuntime::new(code).unwrap();
    assert!(next.adopt_session(&mut previous, true).is_empty());
    next.initialize_input_mode(&base);
    assert!(matches!(next.step().unwrap(), Some(StoryRuntimeEvent::OpenUi { .. })),
        "the reset supersedes stale input restoration before the next UI boundary");
}

#[test]
fn ui_playback_cancellation_survives_partial_input_without_cancelling_queued_author_modes() {
    let code = compile_story_fixture("playback.hks", r#"
        story.withInput(.{ fastForward: true, auto: true }) {
            ui.open(@root.ui.gate.main, ())
            story.input(.{ permissions: .{ history: false } })
            log("cancelled")
            story.input(.{ fastForward: true, auto: true })
            story.input(.{ permissions: .{ history: false, pause: false } })
            log("queued")
            ()
        }
        log("restored")
    "#, &[("ui/gate.hks", UNIT_UI_FIXTURE)]).unwrap();
    let mut runtime = StoryRuntime::new(code).unwrap();
    let base = InputMode::default();
    runtime.synchronize_input_mode(&base);
    let playing = InputMode { fast_forward: true, auto: true, ..base.clone() };
    expect_input(&mut runtime, &playing);
    // Reading the old scene before the command projects is not external cancellation.
    runtime.synchronize_input_mode(&base);
    runtime.acknowledge_input_mode(&playing);
    assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::OpenUi { .. })));
    // Real UI cancellation is synchronized before its modal result resumes the story.
    runtime.synchronize_input_mode(&base);
    runtime.resume(Value::Unit).unwrap();
    let mut cancelled = base.clone();
    cancelled.permissions.history = false;
    expect_input(&mut runtime, &cancelled);
    runtime.acknowledge_input_mode(&cancelled);
    expect_log(&mut runtime, "cancelled");
    let replaying = InputMode { fast_forward: true, auto: true, ..cancelled.clone() };
    expect_input(&mut runtime, &replaying);
    runtime.synchronize_input_mode(&cancelled);
    let mut queued = replaying.clone();
    queued.permissions.pause = false;
    expect_input(&mut runtime, &queued);
    runtime.acknowledge_input_mode(&replaying);
    runtime.acknowledge_input_mode(&queued);
    expect_log(&mut runtime, "queued");
    expect_input(&mut runtime, &base);
    runtime.acknowledge_input_mode(&base);
    expect_log(&mut runtime, "restored");
    assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Completed(_))));
}

#[test]
fn role_scopes_restore_source_relative_bindings_and_write_back_nested_mutable_captures() {
    let sources = [
        ("chapters/entry.hks", r#"
            let .{ swap } = @root.libraries.bindings
            ui.set(roles.menu, @ui.original.main)
            global let answer: Int = swap()
            log(answer.toString())
        "#),
        ("libraries/bindings.hks", r#"
            global fn swap() -> Int {
                var visits = 1
                let answer: Int = ui.withRole(roles.menu, @ui.temporary.main) {
                    visits += 1
                    ui.openRole(roles.menu, ())
                    ui.withRole(roles.history, @ui.history.main) {
                        visits += 2
                        ui.openRole(roles.history, ())
                        ()
                    }
                    visits
                }
                visits += answer
                visits
            }
        "#),
        ("chapters/ui/original.hks", UNIT_UI_FIXTURE),
        ("libraries/ui/temporary.hks", UNIT_UI_FIXTURE),
        ("libraries/ui/history.hks", UNIT_UI_FIXTURE),
    ].into_iter().map(|(path, source)| ScriptSource {
        path: path.into(), source: source.into(), namespace: None,
    }).collect();
    let project = compile_library_project_checked(sources).expect("actual component contracts and library compile");
    let entry = project.paths["chapters/entry.hks"];
    let code = StoryProgram::Project { program: project.program, entry };
    let mut runtime = StoryRuntime::new(code.clone()).unwrap();
    let mut registry = BTreeMap::new();
    runtime.synchronize_ui_roles(&registry);
    expect_role(&mut runtime, &mut registry, UiRole::Menu, Some("chapters.ui.original::main"));
    expect_role(&mut runtime, &mut registry, UiRole::Menu, Some("libraries.ui.temporary::main"));
    expect_role_modal(&mut runtime, &registry, UiRole::Menu, "libraries.ui.temporary::main");
    runtime.resume(Value::Unit).unwrap();
    expect_role(&mut runtime, &mut registry, UiRole::History, Some("libraries.ui.history::main"));
    expect_role_modal(&mut runtime, &registry, UiRole::History, "libraries.ui.history::main");
    runtime = restore(&code, &runtime);
    let modal = runtime.restored_boundary_event().expect("nested role modal survives restore");
    assert!(matches!(modal, StoryRuntimeEvent::OpenUi { target: UiTarget::Role(UiRole::History), .. }));
    runtime.synchronize_ui_roles(&registry);
    runtime.resume(Value::Unit).unwrap();
    expect_role(&mut runtime, &mut registry, UiRole::History, None);
    expect_role(&mut runtime, &mut registry, UiRole::Menu, Some("chapters.ui.original::main"));
    expect_log(&mut runtime, "8");
    assert_eq!(runtime.export_global("chapters.entry.answer").unwrap(), Some(Value::Int(8)));
    assert_eq!(registry, BTreeMap::from([("menu".into(), "chapters.ui.original::main".into())]));
    assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Completed(_))));
    assert!(runtime.take_scope_restorations().next().is_none());
}
