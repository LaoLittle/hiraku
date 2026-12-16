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

fn run_single(source: &str) -> Vec<Value> {
    let registry = base_registry();
    let project = compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: source.into(),
            namespace: None,
        }],
        &registry.manifest(),
    )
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

fn compile_errors(source: &str) -> Vec<String> {
    let registry = base_registry();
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
fn receiver_lambda_resolves_implicit_methods_fields_and_call_styles() {
    let out = run_single(
        r#"
        struct Builder {
            total: Int,
            tag: String,
        }

        extend Builder {
            fn add(self, n: Int) {
                self.total = self.total + n
            }

            fn rename(self, next: String) {
                self.tag = next
            }
        }

        fn build(body: Builder.() -> Unit) -> Builder {
            let b = Builder.{ total: 0, tag: "init" }
            body(b)
            return b
        }

        fn buildMethodStyle(body: Builder.(Int) -> Unit) -> Builder {
            let b = Builder.{ total: 10, tag: "method" }
            b.body(5)
            return b
        }

        fn compose(extra: Builder.() -> Unit) -> Builder {
            return build {
                add(1)
                extra()
                add(2)
            }
        }

        let r1 = build {
            add(3)
            self.add(4)
            total = total + 10
            rename(tag + "-done")
        }
        observe(r1.total)
        observe(r1.tag)

        let r2 = buildMethodStyle { step ->
            add(step)
            add(step * 2)
        }
        observe(r2.total)

        let r3 = compose {
            add(100)
        }
        observe(r3.total)
        "#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(17),
            Value::String("init-done".into()),
            Value::Int(25),
            Value::Int(103),
        ]
    );
}

#[test]
fn receiver_lambda_does_not_leak_into_nested_plain_closures() {
    let errors = compile_errors(
        r#"
        struct MenuBuilder { count: Int }

        extend MenuBuilder {
            fn item(self, label: String, body: () -> Unit) {
                self.count = self.count + 1
                body()
            }
        }

        fn menu(build: MenuBuilder.() -> Unit) {
            let m = MenuBuilder.{ count: 0 }
            build(m)
        }

        menu {
            item("Outer") {
                item("IllegalNested") {}
            }
        }
        "#,
    );
    assert!(
        errors.iter().any(|e| e.contains("unknown identifier `item`")),
        "expected implicit receiver isolation error, got: {errors:?}"
    );
}

#[test]
fn receiver_lambda_allows_nested_reentry_and_local_shadowing() {
    let out = run_single(
        r#"
        struct Scope { depth: Int }

        extend Scope {
            fn mark(self, label: String) {
                observe(label + ":" + self.depth.toString())
            }
        }

        fn enter(depth: Int, body: Scope.() -> Unit) {
            let s = Scope.{ depth: depth }
            body(s)
        }

        fn runPlain(body: () -> Unit) {
            body()
        }

        enter(1) {
            mark("outer-before")
            runPlain {
                enter(2) {
                    mark("inner")
                }
            }
            mark("outer-after")
            let mark = { x: String -> observe("shadow:" + x) }
            mark("local")
        }
        "#,
    );
    assert_eq!(
        out,
        vec![
            Value::String("outer-before:1".into()),
            Value::String("inner:2".into()),
            Value::String("outer-after:1".into()),
            Value::String("shadow:local".into()),
        ]
    );
}

#[test]
fn generic_receiver_lambda_infers_receiver_and_return_type() {
    let out = run_single(
        r#"
        struct Boxed { value: Int }
        extend Boxed {
            fn double(self) -> Int {
                return self.value * 2
            }
        }

        fn withScope<T, R>(target: T, block: T.() -> R) -> R {
            return block(target)
        }

        let b = Boxed.{ value: 21 }
        let answer = withScope(b) {
            double()
        }
        observe(answer)
        "#,
    );
    assert_eq!(out, vec![Value::Int(42)]);
}

#[test]
fn receiver_callable_and_plain_callable_are_distinct_types() {
    let errors = compile_errors(
        r#"
        struct Builder { n: Int }
        fn takePlain(f: () -> Unit) {}
        fn takeReceiver(f: Builder.() -> Unit) {
            takePlain(f)
        }
        "#,
    );
    assert!(
        !errors.is_empty(),
        "assigning Builder.() -> Unit to () -> Unit must fail typechecking"
    );
}
