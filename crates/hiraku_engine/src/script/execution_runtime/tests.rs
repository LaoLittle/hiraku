use super::*;

#[test]
fn replacement_abandons_a_host_wait_and_children_and_restores_captured_values() {
    use hiraku_script::native::{HksCallable, NativeRegistry};
    #[derive(Default)]
    struct Context {
        handler: Option<Value>,
        values: Vec<i64>,
    }
    let mut natives = NativeRegistry::<Context>::new();
    natives
        .register_fn(
            "install",
            hiraku_script::NativeEffect::EventHandler,
            |context: &mut Context, callback: HksCallable| {
                context.handler = Some(callback.into_value());
                Ok(())
            },
        )
        .expect("install");
    natives
        .register_fn(
            "hold",
            hiraku_script::NativeEffect::Control,
            |_: &mut Context| Ok(()),
        )
        .expect("hold");
    natives
        .register_fn(
            "record",
            hiraku_script::NativeEffect::Effect,
            |context: &mut Context, value: i64| {
                context.values.push(value);
                Ok(())
            },
        )
        .expect("record");
    let project = hiraku_script::compile_project(
        vec![hiraku_script::ScriptSource {
            path: "alice.hks".into(),
            namespace: None,
            source: r#"
            let alice = .{ score: 5 }
            install({ alice.score += 1; record(alice.score) })
            hold()
            record(99)
        "#
            .into(),
        }],
        &natives.manifest(),
    )
    .expect("program");
    let code = crate::script::story::StoryProgram::Project {
        entry: project.paths["alice.hks"],
        program: project.program,
    };
    let mut runtime = ExecutionRuntime::new(code.clone()).expect("runtime");
    let mut context = Context::default();
    loop {
        match runtime.step().expect("step") {
            Some(ExecutionEvent::Call { execution, call }) => {
                if call.builtin == natives.manifest().resolve("hold").expect("hold id") {
                    break;
                }
                let value = natives.call(&mut context, &call).expect("native");
                runtime.resume(execution, value).expect("resume");
            }
            Some(_) => (),
            None => panic!("expected host wait"),
        }
    }
    let callback = context.handler.as_ref().expect("callback");
    let child = runtime
        .spawn(callback, ExecutionMode::Interactive)
        .expect("child");
    runtime.pause(child).expect("pause child");
    runtime.replace_with_callable(callback).expect("replace");
    assert_eq!(runtime.executions.len(), 1);
    assert!(runtime.executions.contains_key(&ExecutionId::MAIN));
    let bytes = hiraku_script::bhson::to_vec(&runtime.snapshot()).expect("encode replacement");
    let snapshot = hiraku_script::bhson::from_slice(&bytes).expect("decode replacement");
    runtime = ExecutionRuntime::restore(code, snapshot).expect("restore replacement");
    loop {
        match runtime.step().expect("replacement step") {
            Some(ExecutionEvent::Call { execution, call }) => {
                let value = natives.call(&mut context, &call).expect("native");
                runtime.resume(execution, value).expect("resume");
            }
            Some(ExecutionEvent::Completed { execution, .. }) => {
                assert!(execution.is_main());
                break;
            }
            Some(_) => (),
            None => panic!("expected replacement completion"),
        }
    }
    assert_eq!(context.values, [6]);
}

#[test]
fn extension_static_identity_survives_serialized_restore() {
    let bytecode = crate::script::story::compile_story_bytecode(
        "static_test.hks",
        r#"
                struct Counter { value: Int }
                extend Counter { let shared: Counter = .{ value: 1 } }
                let first = Counter.shared
                first.value = 42
                let second = Counter.shared
                if second.value != 42 { panic("static was recreated") }
                second.value = 7
                if first.value != 7 { panic("static lost its alias") }
            "#,
    )
    .expect("static story compiles");
    let mut runtime = ExecutionRuntime::new(bytecode.clone()).expect("runtime initializes");
    for _ in 0..500 {
        match runtime.step().expect("static story executes") {
            Some(ExecutionEvent::Completed { .. }) => return,
            Some(ExecutionEvent::Call { .. }) => panic!("unexpected host call"),
            _ => {}
        }
        let encoded =
            hiraku_script::hson::to_string(&runtime.snapshot()).expect("static state serializes");
        let snapshot = hiraku_script::hson::from_str(&encoded).expect("static state deserializes");
        runtime =
            ExecutionRuntime::restore(bytecode.clone(), snapshot).expect("static state restores");
    }
    panic!("static story did not complete");
}

#[test]
fn host_global_updates_preserve_child_aliases() {
    check_child_record_identity(true);
}

#[test]
fn restore_requires_identical_recompiled_code() {
    let compile = |source| {
        crate::script::story::compile_story_bytecode("entry.hks", source).expect("fixture compiles")
    };
    let original = compile("log(\"alice\")");
    let runtime = ExecutionRuntime::new(original.clone()).expect("runtime starts");
    let snapshot = runtime.snapshot();
    let encoded = hiraku_script::hson::to_string(&snapshot).expect("snapshot serializes");
    assert!(
        !encoded.contains("instructions"),
        "save must not contain executable code"
    );
    assert!(ExecutionRuntime::restore(original.clone(), snapshot.clone()).is_ok());
    assert!(ExecutionRuntime::restore(compile("log(\"bob\")"), snapshot.clone()).is_err());
    let mut changed_layout = original;
    changed_layout
        .instructions
        .push(hiraku_script::vm::Instruction::Halt);
    assert!(
        ExecutionRuntime::restore(changed_layout, snapshot).is_err(),
        "matching source hash alone is insufficient"
    );
}

#[test]
fn exhausted_execution_identifiers_return_an_error_without_overwriting_state() {
    let code = crate::script::story::compile_story_bytecode("entry.hks", "log(\"Alice\")")
        .expect("compile");
    let mut runtime = ExecutionRuntime::new(code).expect("runtime");
    runtime.next_execution = u64::MAX;
    let before = runtime.snapshot();
    assert!(matches!(
        runtime.spawn(&Value::Unit, ExecutionMode::Interactive),
        Err(ExecutionRuntimeError::ExecutionIdsExhausted)
    ));
    assert_eq!(runtime.snapshot(), before);
}

fn check_child_record_identity(update_from_host: bool) {
    let bytecode = crate::script::story::compile_story_bytecode(
        "reference_test.hks",
        r#"
            type Player = .{ score: Int }
            global var player = Player.{ score: 1 }
            let alias = player
            par { alias.score += 2 }
        "#,
    )
    .expect("reference story compiles");
    let mut runtime = ExecutionRuntime::new(bytecode.clone()).expect("runtime initializes");
    let closure = loop {
        if let Some(ExecutionEvent::Call { call, .. }) = runtime.step().expect("root advances") {
            break call.arguments[0].value.clone();
        }
    };
    let child = runtime
        .spawn(&closure, ExecutionMode::Interactive)
        .expect("child starts");
    if update_from_host {
        let mut globals = runtime.export_globals().expect("export globals");
        let Value::Typed { value, .. } = globals.get_mut("reference_test.player").expect("player exists") else {
            panic!("expected Player")
        };
        let Value::Map(fields) = value.as_mut() else {
            panic!("expected fields")
        };
        fields.insert("score".into(), Value::Int(10));
        runtime.set_globals(globals).expect("update globals");
    }
    let before_restore = runtime.globals_revision();
    let encoded = hiraku_script::hson::to_string(&runtime.snapshot()).expect("runtime serializes");
    let snapshot = hiraku_script::hson::from_str(&encoded).expect("runtime deserializes");
    let mut runtime = ExecutionRuntime::restore(bytecode, snapshot).expect("runtime restores");
    assert_ne!(runtime.globals_revision(), before_restore);
    while !runtime.objects.collection_due() {
        runtime.objects.allocate(Value::Map(hiraku_script::IndexMap::new())).expect("allocate collectible garbage");
    }
    runtime
        .collect_objects_if_due(&[])
        .expect("collect suspended roots");
    let before_child = runtime.globals_revision();
    loop {
        if matches!(runtime.step_children().expect("child advances"), Some(ExecutionEvent::Completed { execution, .. }) if execution == child)
        {
            break;
        }
    }
    assert_ne!(runtime.globals_revision(), before_child);
    runtime.executions.clear();
    while !runtime.objects.collection_due() {
        runtime.objects.allocate(Value::Map(hiraku_script::IndexMap::new())).expect("allocate collectible garbage");
    }
    runtime
        .collect_objects_if_due(&[])
        .expect("collect global-only roots");
    let player = runtime
        .export_global("reference_test.player")
        .expect("export player")
        .expect("player exists");
    let Value::Typed { value, .. } = &player else {
        panic!("expected Player")
    };
    let Value::Map(fields) = value.as_ref() else {
        panic!("expected fields")
    };
    assert_eq!(
        fields["score"],
        Value::Int(if update_from_host { 12 } else { 3 })
    );
}
