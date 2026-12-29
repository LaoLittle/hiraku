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

        extend MiniOptionBuilder: Callable<(() -> Unit,)> {
            type Output = String

            fn call(self, args: (() -> Unit,)) -> Self.Output {
                let (body,) = args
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

                extend Mapper: Callable<((Int) -> Int,)> {
                    type Output = Int

                    global fn call(self, args: ((Int) -> Int,)) -> Self.Output {
                        args.0(self.base)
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
        extend Runner: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) {
                observe("callable-fallback")
                args.0()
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
        extend Runner: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) { args.0() }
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
        extend B: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) { args.0() }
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
        extend NativeOptBuilder: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) { consumeOpt(self, args.0) }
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
        extend NativeOptBuilder: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) { consumeOpt(self, args.0) }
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
        extend NativeOptBuilder: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) { consumeOpt(self, args.0) }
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


#[test]
fn callable_strict_tuple_packing_zero_one_multi_and_disambiguation() {
    let out = run_single(
        r#"
        struct Dispatcher { tag: String }

        extend Dispatcher: Callable<()> {
            type Output = String
            fn call(self, args: ()) -> Self.Output {
                let () = args
                f"{self.tag}:zero"
            }
        }

        extend Dispatcher: Callable<(Int,)> {
            type Output = String
            fn call(self, args: (Int,)) -> Self.Output {
                let (n,) = args
                f"{self.tag}:int={n}"
            }
        }

        extend Dispatcher: Callable<(String,)> {
            type Output = Int
            fn call(self, args: (String,)) -> Self.Output {
                observe(f"{self.tag}:str={args.0}")
                42
            }
        }

        // Unambiguous: 1-arg taking a 2-tuple vs 2-arg taking (Int, Float)!
        extend Dispatcher: Callable<((Int, Float),)> {
            type Output = String
            fn call(self, args: ((Int, Float),)) -> Self.Output {
                let ((a, b),) = args
                f"{self.tag}:packed-pair=({a},{b:.1})"
            }
        }

        extend Dispatcher: Callable<(Int, Float)> {
            type Output = String
            fn call(self, args: (Int, Float)) -> Self.Output {
                let (a, b) = args
                f"{self.tag}:two-args=({a},{b:.1})"
            }
        }

        // 3-arg exact shape with Unit in the middle.
        extend Dispatcher: Callable<(Int, (), Float)> {
            type Output = String
            fn call(self, args: (Int, (), Float)) -> Self.Output {
                let (a, _, c) = args
                f"{self.tag}:three=({a},{c:.1})|{args.0}/{args.2:.1}"
            }
        }

        let d = Dispatcher.{ tag: "D" }
        observe(d())
        observe(d(7))
        let n: Int = d("hello")
        observe(n)
        observe(d((1, 2.5)))
        observe(d(1, 2.5))
        observe(d(3, (), 4.5))

        // Direct `.call(...)` disambiguation also works.
        observe(d.call(()))
        observe(d.call((99,)))
        observe(d.call((5, 6.5)))
        "#,
    );
    assert_eq!(
        out,
        vec![
            Value::String("D:zero".into()),
            Value::String("D:int=7".into()),
            Value::String("D:str=hello".into()),
            Value::Int(42),
            Value::String("D:packed-pair=(1,2.5)".into()),
            Value::String("D:two-args=(1,2.5)".into()),
            Value::String("D:three=(3,4.5)|3/4.5".into()),
            Value::String("D:zero".into()),
            Value::String("D:int=99".into()),
            Value::String("D:two-args=(5,6.5)".into()),
        ]
    );
}

#[test]
fn closures_and_fn_pointers_auto_conform_to_callable_and_support_dot_call() {
    let out = run_single(
        r#"
        fn apply0<F: Callable<()>>(f: F) -> F.Output {
            f()
        }

        fn apply1<F: Callable<(Int,)>>(f: F, x: Int) -> F.Output {
            f(x)
        }

        fn apply3<F: Callable<(Int, (), Float)>>(f: F) -> F.Output {
            f(1, (), 2.5)
        }

        fn zeroFn() -> String { "zero-fn" }
        fn doubleFn(x: Int) -> Int { x * 2 }
        fn combineFn(a: Int, u: (), b: Float) -> String { f"{a}+{b:.1}" }

        struct Custom3 { prefix: String }
        extend Custom3: Callable<(Int, (), Float)> {
            type Output = String
            fn call(self, args: (Int, (), Float)) -> Self.Output {
                f"{self.prefix}:{args.0}:{args.2:.1}"
            }
        }

        // Generic `apply*` with closures, function pointers, and custom Callable structs.
        observe(apply0(zeroFn))
        observe(apply0({ "zero-closure" }))
        let factor = 10
        observe(apply1(doubleFn, 6))
        observe(apply1({ x: Int -> x * factor }, 7))
        observe(apply3(combineFn))
        observe(apply3({ a: Int, u: (), b: Float -> f"lam:{a}:{b:.1}" }))
        observe(apply3(Custom3.{ prefix: "struct" }))

        // Forwarding generic F: Callable<...> to another generic function.
        fn forward3<F: Callable<(Int, (), Float)>>(f: F) -> F.Output {
            apply3(f)
        }
        observe(forward3(combineFn))
        observe(forward3(Custom3.{ prefix: "fwd" }))

        // Multiple Callable bounds on one generic parameter.
        struct Dual {}
        extend Dual: Callable<(Int,)> {
            type Output = String
            fn call(self, args: (Int,)) -> Self.Output { f"i={args.0}" }
        }
        extend Dual: Callable<(String,)> {
            type Output = String
            fn call(self, args: (String,)) -> Self.Output { f"s={args.0}" }
        }
        fn invokeBoth<F: Callable<(Int,)> + Callable<(String,)>>(f: F) {
            observe(f(5))
            observe(f("ok"))
        }
        invokeBoth(Dual.{})

        // Direct `.call(...)` on closures & function pointers with literals and tuple variables.
        let c0: () -> String = { "dot0" }
        let c1: (Int) -> Int = { n -> n + 1 }
        let c3 = combineFn
        let packed = (9, (), 3.5)
        observe(c0.call(()))
        observe(c1.call((41,)))
        observe(c3.call((8, (), 1.5)))
        observe(c3.call(packed))
        "#,
    );
    assert_eq!(
        out,
        vec![
            Value::String("zero-fn".into()),
            Value::String("zero-closure".into()),
            Value::Int(12),
            Value::Int(70),
            Value::String("1+2.5".into()),
            Value::String("lam:1:2.5".into()),
            Value::String("struct:1:2.5".into()),
            Value::String("1+2.5".into()),
            Value::String("fwd:1:2.5".into()),
            Value::String("i=5".into()),
            Value::String("s=ok".into()),
            Value::String("dot0".into()),
            Value::Int(42),
            Value::String("8+1.5".into()),
            Value::String("9+3.5".into()),
        ]
    );
}

#[test]
fn cross_module_protocol_witness_resolves_external_extend() {
    let registry = base_registry();
    let out = run_project(
        vec![
            ScriptSource {
                path: "lib.hks".into(),
                source: r#"
                global struct Adder { base: Int }
                global fn adder(base: Int) -> Adder { Adder.{ base: base } }
                extend Adder: Callable<(Int, Int)> {
                    type Output = Int
                    global fn call(self, args: (Int, Int)) -> Self.Output {
                        self.base + args.0 + args.1
                    }
                }
                "#
                .into(),
                namespace: Some("lib".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
                let .{ adder } = @lib
                fn runPair<F: Callable<(Int, Int)>>(f: F) -> F.Output {
                    f(10, 20)
                }
                let a = adder(100)
                observe(runPair(a))
                observe(runPair({ x: Int, y: Int -> x * y }))
                "#
                .into(),
                namespace: None,
            },
        ],
        &registry,
    );
    assert_eq!(out, vec![Value::Int(130), Value::Int(200)]);
}
