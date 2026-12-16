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
                &format!("module_{index:04}.hks"),
                &format!(
                    "global fn number_module_{index:04}_with_shared_signature() -> Int {{ 42 }}"
                ),
            )
        })
        .collect::<Vec<_>>();
    sources.push(source(
        "entry.hks",
        "@module_0000.number_module_0000_with_shared_signature()",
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
                vm.current_globals().expect("globals")["main.result"],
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
                    source("embedded://test/library.hks", library),
                    source("entry.hks", &consumer),
                ]
            } else {
                vec![source("embedded://test/entry.hks", &format!("{library}\n{consumer}"))]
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

#[test]
fn first_class_modules_and_at_resolution_rules() {
    let mut registry = crate::native::NativeRegistry::<Vec<String>>::new();
    registry
        .register_fn(
            "goto",
            crate::NativeEffect::Effect,
            |log: &mut Vec<String>, target: crate::native::ModuleValue| {
                log.push(target.0);
                Ok(())
            },
        )
        .expect("register goto");
    let manifest = registry.manifest();

    // 1. Directory-derived module names, @root, @super, local-only @adv02,
    //    Rust 2018 foo.hks + foo/ coexistence, static `let m = @...` usable
    //    inside functions, destructuring `let .{ ... } = @...`, typed struct
    //    literals, `var next: Module`, `==`/`!=`, `List<Module>`, `Fn(...) -> ...`.
    let project = compile_project(
        vec![
            source(
                "entry.hks",
                r#"
                let c1 = @ch01
                let f = @foo
                let .{ greet } = @foo
                let .{ sub_val } = @foo.sub

                fn pick(flag: Bool, cb: Fn(Int) -> Int) -> Module {
                    let _ = cb(sub_val())
                    if flag { return c1.adv01 } else { return @ch01.adv02 }
                }

                var next: Module = pick(true, { x: Int -> x + 1 })
                if next == @ch01.adv01 {
                    next = @ch01.adv02
                }
                let route: List<Module> = [@ch01.adv01, next, f]
                let p: f.Point = f.Point.{ x: greet() }
                if p.x != 10 { panic("bad point") }
                goto(next)
                goto(@foo.sub)
                "#,
            ),
            source(
                "ch01/adv01.hks",
                r#"
                goto(@adv02)
                goto(@super.entry)
                goto(@root.foo.sub)
                "#,
            ),
            source("ch01/adv02.hks", "goto(@super.entry)"),
            source(
                "foo.hks",
                r#"
                global struct Point { x: Int }
                global fn greet() -> Int { 10 }
                "#,
            ),
            source("foo/sub.hks", "global fn sub_val() -> Int { 42 }"),
        ],
        &manifest,
    )
    .expect("first-class modules project compiles");

    assert!(project.modules.contains_key("entry"));
    assert!(project.modules.contains_key("ch01.adv01"));
    assert!(project.modules.contains_key("foo"));
    assert!(project.modules.contains_key("foo.sub"));

    let mut log = Vec::new();
    let mut vm =
        crate::LinkedVm::new(project.program.clone(), project.modules["entry"]).expect("vm");
    loop {
        match vm.step().expect("step") {
            Some(crate::LinkedVmEvent::Call(call)) => {
                let value = registry.call(&mut log, &call).expect("native call");
                vm.resume(value).expect("resume");
            }
            Some(crate::LinkedVmEvent::Completed(_)) => break,
            _ => {}
        }
    }
    assert_eq!(log, vec!["ch01.adv02", "foo.sub"]);

    // Verify Value::Module persists cleanly as canonical module string via BHSON.
    let val = crate::Value::Module("ch01.adv01".into());
    let encoded = crate::bhson::to_vec(&val).expect("encode module value");
    let decoded: crate::Value = crate::bhson::from_slice(&encoded).expect("decode module value");
    assert_eq!(decoded, val);

    // 2. Reject `@super.super` and `@super` at root.
    let err = compile_project(
        vec![
            source("entry.hks", "goto(@a.b.c)"),
            source("a/b/c.hks", "goto(@super.super.entry)"),
        ],
        &manifest,
    )
    .expect_err("@super.super must be rejected");
    assert!(err.iter().any(|e| e.error.message.contains("only appear once")));

    let err = compile_project(vec![source("entry.hks", "goto(@super.other)")], &manifest)
        .expect_err("@super at root must be rejected");
    assert!(err.iter().any(|e| e.error.message.contains("root-level")));

    // 3. Reject local `@entry` in subdirectory (no implicit fallback to root).
    let err = compile_project(
        vec![
            source("entry.hks", "goto(@ch01.adv01)"),
            source("ch01/adv01.hks", "goto(@entry)"),
        ],
        &manifest,
    )
    .expect_err("unprefixed @entry in ch01 must not fall back to root");
    assert!(err.iter().any(|e| e.error.message.contains("@root.entry")));

    // 4. Reject pure folder passed as Module value.
    let err = compile_project(
        vec![
            source("entry.hks", "goto(@ch01)"),
            source("ch01/adv01.hks", "let x = 1"),
        ],
        &manifest,
    )
    .expect_err("pure folder cannot be used as Module value");
    assert!(err.iter().any(|e| e.error.message.contains("folder namespace")));

    // 5. Reject reserved folder/file names (`root`, `super`, `self`, `id`, `intrinsics`).
    for bad in ["root/a.hks", "ch01/super.hks", "self.hks", "id.hks", "intrinsics/a.hks"] {
        assert!(
            compile_project(vec![source(bad, "let x = 1")], &manifest).is_err(),
            "{bad} must be rejected"
        );
    }

    // 6. Reject case-insensitive module/folder collisions.
    let err = compile_project(
        vec![
            source("ch01/Adv01.hks", "let x = 1"),
            source("ch01/adv01.hks", "let y = 2"),
        ],
        &manifest,
    )
    .expect_err("case-insensitive duplicate must fail");
    assert!(err.iter().any(|e| e.error.message.contains("case-insensitive")));

    // 7. Reject Rust 2018 export-vs-submodule collision (`foo.hks` exports `sub` while `foo/sub.hks` exists).
    let err = compile_project(
        vec![
            source("foo.hks", "global let sub = 1"),
            source("foo/sub.hks", "global let x = 2"),
        ],
        &manifest,
    )
    .expect_err("export colliding with submodule must fail");
    assert!(err.iter().any(|e| e.error.message.contains("conflicts with submodule")));

    // 8. Reject legacy `module` and `import` declarations with clear errors.
    let err = crate::parse_program("module foo").expect_err("module removed");
    assert!(err[0].message.contains("removed"));

    // 9. Hyphenated filenames/folders normalize `-` to `_` (Cargo-style: `b101-end.hks` -> `@b101_end`),
    //    and colliding `b101-end.hks` + `b101_end.hks` are rejected as duplicate modules.
    let hyphen_project = compile_project(
        vec![
            source("scripts/b101.hks", "goto(@b101_end)"),
            source("scripts/b101-end.hks", "global fn done() -> Int { 1 }"),
        ],
        &manifest,
    )
    .expect("hyphenated filename should normalize to underscore module name");
    assert!(hyphen_project.modules.contains_key("scripts.b101_end"));
    assert!(
        compile_project(
            vec![
                source("scripts/b101-end.hks", "let x = 1"),
                source("scripts/b101_end.hks", "let y = 2"),
            ],
            &manifest,
        )
        .is_err(),
        "colliding hyphen/underscore module names must be rejected"
    );
    let err = crate::parse_program("import foo").expect_err("import removed");
    assert!(err[0].message.contains("removed"));
}

#[test]
fn overloaded_native_callables_infer_ui_open_props_and_return_types() {
    use crate::{FunctionSignature, NativeEffect, ScriptType};
    let mut registry = crate::native::NativeRegistry::<()>::new();
    let ui_node = ScriptType::Named(registry.define_type("UiNode"));
    let role_sym = registry.define_type("UiRole");
    let role = ScriptType::Enum {
        name: role_sym,
        arguments: vec![],
        variants: BTreeMap::from([("settings".into(), vec![]), ("title".into(), vec![])]),
    };
    let r_sym = registry.define_type("__ui_open_R");
    let p_sym = registry.define_type("__ui_open_P");
    let r = ScriptType::TypeParameter(r_sym);
    let p = ScriptType::TypeParameter(p_sym);
    let open = registry
        .register_raw_fn("openUi", NativeEffect::Control, |_, _| Ok(crate::Value::Unit))
        .expect("register openUi");
    // Overload 1: (Fn(Fn(R) -> Unit) -> UiNode) -> R
    registry
        .set_signature(
            open,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Callable {
                    receiver: None,
                    parameters: vec![ScriptType::Callable {
                        receiver: None,
                        parameters: vec![r.clone()],
                        result: Box::new(ScriptType::Unit),
                    }],
                    result: Box::new(ui_node.clone()),
                }],
                variadic: None,
                result: r.clone(),
                auto_bounds: vec![],
            },
        )
        .unwrap();
    // Overload 2: (Fn(Fn() -> Unit) -> UiNode) -> Unit
    registry
        .add_overload(
            open,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Callable {
                    receiver: None,
                    parameters: vec![ScriptType::Callable {
                        receiver: None,
                        parameters: vec![],
                        result: Box::new(ScriptType::Unit),
                    }],
                    result: Box::new(ui_node.clone()),
                }],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: vec![],
            },
        )
        .unwrap();
    // Overload 3: <P: Serialize + Deserialize, R>(Fn(P, Fn(R) -> Unit) -> UiNode, P) -> R
    registry
        .add_overload(
            open,
            FunctionSignature {
                receiver: None,
                parameters: vec![
                    ScriptType::Callable {
                        receiver: None,
                        parameters: vec![
                            p.clone(),
                            ScriptType::Callable {
                                receiver: None,
                                parameters: vec![r.clone()],
                                result: Box::new(ScriptType::Unit),
                            },
                        ],
                        result: Box::new(ui_node.clone()),
                    },
                    p.clone(),
                ],
                variadic: None,
                result: r.clone(),
                auto_bounds: vec![
                    (p_sym, "Serialize".into()),
                    (p_sym, "Deserialize".into()),
                ],
            },
        )
        .unwrap();
    // Overload 4: (UiRole) -> Unit
    registry
        .add_overload(
            open,
            FunctionSignature {
                receiver: None,
                parameters: vec![role],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: vec![],
            },
        )
        .unwrap();
    let manifest = registry.manifest();

    // Valid calls: R=String, R=Unit (0-arg close), P=ConfirmProps+R=Bool (with struct literal!), and UiRole!
    compile_project(
        vec![
            source(
                "ui/screens.hks",
                r#"
                global struct ConfirmProps { title: String, danger: Bool }
                global fn title(close: Fn(String) -> Unit) -> UiNode { unreachable() }
                global fn about(close: Fn() -> Unit) -> UiNode { unreachable() }
                global fn confirm(props: ConfirmProps, close: Fn(Bool) -> Unit) -> UiNode { unreachable() }
                "#,
            ),
            source(
                "entry.hks",
                r#"
                let action: String = openUi(@ui.screens.title)
                let _: Unit = openUi(@ui.screens.about)
                let ok: Bool = openUi(@ui.screens.confirm, .{ title: "Exit?", danger: true })
                let _: Unit = openUi(.settings)
                "#,
            ),
        ],
        &manifest,
    )
    .expect("overloaded UI open infers R and contextual P");

    // Wrong return type annotation must fail!
    compile_project(
        vec![
            source(
                "ui/screens.hks",
                "global fn title(close: Fn(String) -> Unit) -> UiNode { unreachable() }",
            ),
            source("entry.hks", "let action: Int = openUi(@ui.screens.title)"),
        ],
        &manifest,
    )
    .expect_err("mismatched inferred R must fail");

    // Non-serializable props (closure) must fail Serialize auto-bound!
    let err = compile_project(
        vec![
            source(
                "ui/screens.hks",
                "global fn bad(cb: Fn() -> Unit, close: Fn(Bool) -> Unit) -> UiNode { unreachable() }",
            ),
            source("entry.hks", "let ok: Bool = openUi(@ui.screens.bad, { -> () })"),
        ],
        &manifest,
    )
    .expect_err("non-serializable props must fail Serialize bound");
    assert!(format!("{err:?}").contains("Serialize"), "{err:?}");
}
