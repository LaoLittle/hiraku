use hiraku_script::{
    FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource, ScriptType, Value,
    compile_project, native::NativeRegistry,
};

fn base_registry() -> NativeRegistry<Vec<Value>> {
    let mut registry = NativeRegistry::new();
    let observe = registry
        .register_raw_fn("observe", NativeEffect::Effect, |out: &mut Vec<Value>, call| {
            out.push(call.arguments[0].value.clone());
            Ok(Value::Unit)
        })
        .unwrap();
    registry
        .set_signature(
            observe,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Any],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    registry
}

fn run_project(sources: Vec<ScriptSource>, registry: &NativeRegistry<Vec<Value>>) -> Vec<Value> {
    let project = compile_project(sources, &registry.manifest())
        .unwrap_or_else(|errors| panic!("expected compile success, got: {errors:?}"));
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).expect("vm");
    let mut out = Vec::new();
    for _ in 0..10_000 {
        match vm.step().expect("vm step") {
            Some(LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut out, &call).expect("native call");
                vm.resume(res).expect("resume");
            }
            Some(LinkedVmEvent::Completed(_)) => return out,
            Some(LinkedVmEvent::Statement(_)) | None => {}
            event => panic!("unexpected event: {event:?}"),
        }
    }
    panic!("program did not finish");
}

fn run_single(source: &str) -> Vec<Value> {
    let registry = base_registry();
    run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: source.into(),
            namespace: None,
        }],
        &registry,
    )
}

fn compile_errors_with(source: &str, registry: &NativeRegistry<Vec<Value>>) -> Vec<String> {
    compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: source.into(),
            namespace: None,
        }],
        &registry.manifest(),
    )
    .expect_err("expected compile error")
    .into_iter()
    .map(|e| e.error.message)
    .collect()
}

#[test]
fn callable_builder_supports_direct_value_and_chained_trailing_closures() {
    let out = run_single(
        r#"
        struct MiniOptionBuilder {
            label: String,
            enabled: Bool,
            tag: String,
        }

        fn opt(label: String) -> MiniOptionBuilder {
            MiniOptionBuilder.{ label: label, enabled: true, tag: "none" }
        }

        extend MiniOptionBuilder {
            fn enable(self, flag: Bool) -> MiniOptionBuilder {
                MiniOptionBuilder.{ label: self.label, enabled: flag, tag: self.tag }
            }

            fn tag(self, value: String) -> MiniOptionBuilder {
                MiniOptionBuilder.{ label: self.label, enabled: self.enabled, tag: value }
            }
        }

        extend MiniOptionBuilder: Callable<() -> Unit> {
            type Output = String

            fn call(self, body: () -> Unit) -> Self.Output {
                observe(self.label + ":" + self.enabled.toString() + ":" + self.tag)
                if self.enabled {
                    body()
                }
                self.label
            }
        }

        // 1. Direct factory + trailing block
        let r1 = opt("rooftop") {
            observe("run:rooftop")
        }
        observe("ret:" + r1)

        // 2. Chained modifiers + trailing block
        let r2 = opt("office").enable(false).tag("locked") {
            observe("run:office")
        }
        observe("ret:" + r2)

        // 3. Stored builder local + direct value call
        let b = opt("library").tag("clue")
        let r3 = b {
            observe("run:library")
        }
        observe("ret:" + r3)
        "#,
    );

    assert_eq!(
        out,
        vec![
            Value::String("rooftop:true:none".into()),
            Value::String("run:rooftop".into()),
            Value::String("ret:rooftop".into()),
            Value::String("office:false:locked".into()),
            Value::String("ret:office".into()),
            Value::String("library:true:clue".into()),
            Value::String("run:library".into()),
            Value::String("ret:library".into()),
        ]
    );
}

#[test]
fn callable_supports_trailing_lambda_with_parameter_and_cross_module_conformance() {
    let registry = base_registry();
    let out = run_project(
        vec![
            ScriptSource {
                path: "dsl.hks".into(),
                source: r#"
                global struct Mapper {
                    base: Int,
                }

                global fn mapper(base: Int) -> Mapper {
                    Mapper.{ base: base }
                }

                extend Mapper {
                    global fn shift(self, delta: Int) -> Mapper {
                        Mapper.{ base: self.base + delta }
                    }
                }

                extend Mapper: Callable<(Int) -> Int> {
                    type Output = Int

                    global fn call(self, transform: (Int) -> Int) -> Self.Output {
                        transform(self.base)
                    }
                }
                "#
                .into(),
                namespace: Some("dsl".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
                let .{ mapper } = @dsl
                let result = mapper(10).shift(5) { x ->
                    x * 2
                }
                observe(result)
                "#
                .into(),
                namespace: None,
            },
        ],
        &registry,
    );

    assert_eq!(out, vec![Value::Int(30)]);
}

#[test]
fn direct_function_signature_wins_and_never_falls_back_on_inner_closure_errors() {
    // 1. Direct signature taking a trailing closure wins over return value `Callable`.
    let out = run_single(
        r#"
        struct Runner {}
        extend Runner: Callable<() -> Unit> {
            type Output = Unit
            fn call(self, body: () -> Unit) {
                observe("callable-fallback")
                body()
            }
        }

        fn action(name: String, body: () -> Unit) -> Runner {
            observe("direct:" + name)
            body()
            Runner.{}
        }

        action("first") {
            observe("inside")
        }
        "#,
    );
    assert_eq!(
        out,
        vec![
            Value::String("direct:first".into()),
            Value::String("inside".into()),
        ]
    );

    // 2. An error inside the trailing closure of a direct match reports the inner error,
    //    never masking it with an arity/callable fallback error.
    let registry = base_registry();
    let errors = compile_errors_with(
        r#"
        struct Runner {}
        extend Runner: Callable<() -> Unit> {
            type Output = Unit
            fn call(self, body: () -> Unit) { body() }
        }
        fn action(name: String, body: () -> Unit) -> Runner {
            body()
            Runner.{}
        }

        action("broken") {
            let bad: Int = "not-an-int"
        }
        "#,
        &registry,
    );
    assert!(
        errors.iter().any(|m| m.contains("Int") && m.contains("String")),
        "expected inner type error, got: {errors:?}"
    );

    // 3. Parenthesized extra argument `opt("a", { ... })` does NOT trigger trailing-closure fallback.
    let paren_errors = compile_errors_with(
        r#"
        struct B {}
        extend B: Callable<() -> Unit> {
            type Output = Unit
            fn call(self, body: () -> Unit) { body() }
        }
        fn opt(label: String) -> B { B.{} }

        opt("a", { observe(1) })
        "#,
        &registry,
    );
    assert!(
        paren_errors
            .iter()
            .any(|m| m.contains("expects 1 arguments, got 2")),
        "expected strict arity error for parenthesized call, got: {paren_errors:?}"
    );
}

#[test]
fn must_consume_builder_rejects_dropped_or_reused_builders() {
    let mut registry = base_registry();
    let opt_ty = registry.define_type("NativeOptBuilder");
    registry.set_must_consume_type(
        "NativeOptBuilder",
        "unused `NativeOptBuilder`; attach a `{ ... }` body",
    );
    let make = registry
        .register_raw_fn("makeOpt", NativeEffect::Pure, |_, _| {
            Ok(Value::Handle { type_id: 99, id: 1 })
        })
        .unwrap();
    registry
        .set_signature(
            make,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::String],
                variadic: None,
                result: ScriptType::Named(opt_ty),
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let consume = registry
        .register_raw_fn("consumeOpt", NativeEffect::Effect, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            consume,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Named(opt_ty), ScriptType::Function],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();

    // Dropped expression statement fails.
    let err_dropped = compile_errors_with(
        r#"
        extend NativeOptBuilder: Callable<() -> Unit> {
            type Output = Unit
            fn call(self, body: () -> Unit) { consumeOpt(self, body) }
        }
        makeOpt("orphan")
        "#,
        &registry,
    );
    assert!(
        err_dropped
            .iter()
            .any(|m| m.contains("unused `NativeOptBuilder`")),
        "expected must-consume error on dropped statement, got: {err_dropped:?}"
    );

    // Unconsumed local binding fails.
    let err_local = compile_errors_with(
        r#"
        extend NativeOptBuilder: Callable<() -> Unit> {
            type Output = Unit
            fn call(self, body: () -> Unit) { consumeOpt(self, body) }
        }
        let b = makeOpt("orphan")
        "#,
        &registry,
    );
    assert!(
        err_local
            .iter()
            .any(|m| m.contains("unused `NativeOptBuilder`")),
        "expected must-consume error on unused local, got: {err_local:?}"
    );

    // Double consumption fails via lifecycle linear move check.
    let err_double = compile_errors_with(
        r#"
        extend NativeOptBuilder: Callable<() -> Unit> {
            type Output = Unit
            fn call(self, body: () -> Unit) { consumeOpt(self, body) }
        }
        let b = makeOpt("twice")
        b {}
        b {}
        "#,
        &registry,
    );
    assert!(
        err_double.iter().any(|m| m.contains("already consumed")),
        "expected double-consume error, got: {err_double:?}"
    );
}
