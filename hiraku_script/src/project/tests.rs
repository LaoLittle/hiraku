use super::*;
fn source(path: &str, source: &str) -> ScriptSource {
    ScriptSource {
        path: path.into(),
        source: source.into(),
        namespace: None,
    }
}

#[test]
fn shared_project_metadata_is_not_multiplied_by_module_count() {
    let natives = BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new());
    let mut sources = (0..512)
        .map(|index| {
            source(
                &format!("module-{index:04}.hks"),
                &format!(
                    "global fn number_module_{index:04}_with_shared_signature() -> Int {{ 42 }}"
                ),
            )
        })
        .collect::<Vec<_>>();
    sources.push(source(
        "entry.hks",
        "number_module_0000_with_shared_signature()",
    ));
    let project =
        compile_project(sources, &natives).expect("shared metadata has no source-count multiplier");
    let mut vm = crate::LinkedVm::new(project.program, project.paths["entry.hks"]).expect("VM");
    assert_eq!(
        vm.step().expect("shared declaration executes"),
        Some(crate::LinkedVmEvent::Statement(
            crate::StatementValue::Value(crate::Value::Int(42))
        )),
    );
}

#[test]
fn associated_types_are_qualified_by_protocol_in_bodies_and_signatures() {
    let mut registry = crate::native::NativeRegistry::<Vec<String>>::new();
    registry
        .register_fn(
            "print",
            crate::NativeEffect::Effect,
            |output: &mut Vec<String>, value: String| {
                output.push(value);
                Ok(())
            },
        )
        .expect("register print");
    let project = compile_project(
        vec![source(
            "main.hks",
            r#"
        enum Item { a(Int) }
        protocol Read { type Output
            fn read(self) -> Self.Output
        }
        protocol Notify { type Output
            fn notify(self) -> Output
        }
        extend Item: Read {
            type Output = Int
            fn read(self) -> Self.Output {
                let copy: Self = self
                let callback: (Self.Output) -> Output = { value: Output -> value }
                let values: List<Self.Output> = [12]
                when copy { .a(value) -> callback(value) }
            }
        }
        extend Item: Notify {
            type Output = Unit
            fn notify(self) -> Self.Output {
                let value: Self.Output = ()
                let callback: (Output) -> Self.Output = { value: Self.Output -> value }
                print("notified")
                callback(value)
            }
        }
        extend Item {
            fn make() -> Self { .a(12) }
            fn identity(value: Self) -> Self { value }
        }
        let item: Item = .make()
        let value: Int = item.read()
        if value != 12 { panic("wrong Read.Output") }
        let unit: Unit = item.notify()
    "#,
        )],
        &registry.manifest(),
    )
    .expect("qualified associated types compile");
    let program = project.program;
    let mut vm = crate::LinkedVm::new(program.clone(), project.paths["main.hks"]).expect("entry");
    let mut output = Vec::new();
    let mut completed = false;
    for _ in 0..2_000 {
        match vm
            .step_with_budget(&mut 1)
            .expect("qualified types execute")
        {
            Some(crate::LinkedVmEvent::Call(call)) => {
                let value = registry.call(&mut output, &call).expect("native call");
                vm.resume(value).expect("resume");
            }
            Some(crate::LinkedVmEvent::Completed(_)) => {
                completed = true;
                break;
            }
            _ => {}
        }
        vm = crate::LinkedVm::restore(vm.snapshot(), program.clone())
            .expect("restore projection-free state");
    }
    assert!(completed);
    assert_eq!(output, ["notified"]);
}

#[test]
fn call_contract_respects_callable_binding_shadowing_and_globals() {
    let project = compile_project(
        vec![source(
            "main.hks",
            r#"
            fn value() -> Int { 99 }
            let value: () -> Int = { 7 }
            global let callback: () -> Int = { 11 }
            global let result: Int = value() + callback()
        "#,
        )],
        &BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new()),
    )
    .expect("callable bindings compile");
    let program = project.program;
    let mut vm = crate::LinkedVm::new(program.clone(), project.paths["main.hks"]).expect("entry");
    for _ in 0..1_000 {
        let event = vm
            .step_with_budget(&mut 1)
            .expect("invoke the lexical binding");
        vm = crate::LinkedVm::restore(vm.snapshot(), program.clone())
            .expect("restore callable bindings");
        if matches!(event, Some(crate::LinkedVmEvent::Completed(_))) {
            assert_eq!(
                vm.current_globals().expect("globals")["result"],
                crate::Value::Int(18)
            );
            return;
        }
    }
    panic!("execution did not complete");
}

#[test]
fn surviving_script_selector_hints_only_decorate_signature_failures() {
    let mut registry = crate::native::NativeRegistry::<()>::new();
    let probe = registry
        .register_fn("probe", crate::NativeEffect::Pure, |_: &mut ()| Ok(()))
        .expect("native signature");
    registry
        .register_selector_fn("Probe", "act", crate::NativeEffect::Pure, |_: &mut ()| {
            Ok(())
        })
        .expect("selector signature");
    registry
        .require_capability(probe, "diagnostic.probe")
        .expect("capability metadata");
    let executable_hash = registry.manifest().hash();
    let help = "use actor.hide().time(duration), not a positional fade time";
    registry
        .set_migration_hint(probe, help)
        .expect("native hint");
    registry
        .set_selector_migration_hint("Actor", "hide", help)
        .expect("HKS method may link later");
    registry
        .set_selector_migration_hint("Actor", "time", "time requires a Duration such as 200ms")
        .expect("type hint");
    assert_eq!(
        executable_hash,
        registry.manifest().hash(),
        "diagnostic metadata is not executable ABI"
    );
    assert!(
        registry
            .set_selector_migration_hint("Actor", "hide", "duplicate")
            .is_err()
    );
    assert!(
        registry
            .removed_selector("Actor", "hide", "removed")
            .is_err()
    );
    assert!(registry.removed_function("Actor.hide", "removed").is_err());
    assert!(
        registry
            .set_selector_migration_hint("", "hide", help)
            .is_err()
    );
    registry
        .removed_selector("Actor", "fade", "time(duration)")
        .expect("removed method");
    assert!(
        registry
            .set_selector_migration_hint("Actor", "fade", help)
            .is_err()
    );
    registry
        .removed_function("Actor.old", "time(duration)")
        .expect("removed function");
    assert!(
        registry
            .set_selector_migration_hint("Actor", "old", help)
            .is_err()
    );
    let manifest = registry.manifest();
    let bytes = crate::hson::to_vec(&manifest).expect("metadata serializes");
    let restored: BuiltinManifest = crate::hson::from_slice(&bytes).expect("metadata restores");
    assert_eq!(
        restored.selector_migration_hint("Actor", "hide"),
        Some(help)
    );
    assert_eq!(restored.migration_hint(probe), Some(help));
    assert_eq!(restored.hash(), executable_hash);
    let library = r#"
        global struct Actor { name: String }
        extend Actor {
            global fn hide(self) -> Actor { self }
            global fn time(self, duration: Duration) -> Actor { self }
        }
    "#;
    for external in [false, true] {
        let sources = |body: &str| {
            let consumer = format!("let alice = Actor.{{ name: \"alice\" }}\n{body}");
            if external {
                vec![
                    source("library.hks", library),
                    source("entry.hks", &consumer),
                ]
            } else {
                vec![source("entry.hks", &format!("{library}\n{consumer}"))]
            }
        };
        compile_project(sources("alice.hide().time(200ms)"), &manifest)
            .expect("valid new HKS method signature is unchanged");
        for (body, hint) in [
            ("alice.hide(200)", help),
            ("alice.time(200)", "time requires a Duration such as 200ms"),
        ] {
            let errors =
                compile_project(sources(body), &manifest).expect_err("old signature is rejected");
            assert!(
                errors
                    .iter()
                    .any(|error| error.error.message.contains(hint)),
                "{external} {body}: {errors:?}"
            );
        }
    }
}

#[test]
fn secondary_literals_cannot_reuse_another_calls_contract() {
    let mut registry = crate::native::NativeRegistry::<()>::new();
    let builtin = registry
        .register_raw_fn("bind", crate::NativeEffect::Effect, |_, _| {
            Ok(crate::Value::Unit)
        })
        .unwrap();
    let signature = crate::FunctionSignature {
        receiver: None,
        parameters: vec![crate::ScriptType::String, crate::ScriptType::String],
        variadic: None,
        result: crate::ScriptType::Unit,
        auto_bounds: Vec::new(),
    };
    registry.set_signature(builtin, signature.clone()).unwrap();
    let mut manifest = registry.manifest();
    manifest.require_literal_contract(builtin, 1);
    manifest.require_literal_argument(builtin, 0);
    manifest.add_literal_contract("main.hks", builtin, "form", signature);
    for source in [
        "let role = \"known\"; bind(\"known\", \"form\"); bind(role, \"form\")",
        "let path = \"form\"; bind(\"known\", \"form\"); bind(\"known\", path)",
    ] {
        let errors = crate::compile_project(
            vec![crate::ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: source.into(),
            }],
            &manifest,
        )
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.error.message.contains("literal")),
            "a selected signature must not authorize dynamic sibling arguments: {errors:?}"
        );
    }
}
