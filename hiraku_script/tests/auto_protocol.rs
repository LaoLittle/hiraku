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

fn run_project(
    sources: Vec<ScriptSource>,
    registry: &NativeRegistry<Vec<Value>>,
) -> Result<Vec<Value>, String> {
    let project = compile_project(sources, &registry.manifest())
        .map_err(|errors| format!("{errors:?}"))?;
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"])
        .map_err(|e| e.to_string())?;
    let mut observed = Vec::new();
    for _ in 0..10_000 {
        match vm.step().map_err(|e| format!("{e:?}"))? {
            Some(LinkedVmEvent::Call(call)) => {
                let res = registry
                    .call(&mut observed, &call)
                    .map_err(|e| e.to_string())?;
                vm.resume(res).map_err(|e| format!("{e:?}"))?;
            }
            Some(LinkedVmEvent::Completed(_)) => return Ok(observed),
            Some(LinkedVmEvent::Statement(_)) | None => {}
            event => return Err(format!("unexpected event: {event:?}")),
        }
    }
    Err("program did not finish".into())
}

#[test]
fn auto_default_constructs_primitives_containers_records_and_structs() {
    let registry = base_registry();
    let values = run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
                struct Inner { flag: Bool, label: String, span: Duration }
                struct Outer { inner: Inner, count: Int, ratio: Float, opt: Int?, items: List<Int>, pair: (Int, String) }
                let auto = 42
                let b: Bool = default()
                let n: Int = default()
                let f: Float = default()
                let d: Duration = default()
                let s: String = default()
                let rec: .{ a: Int, b: Bool } = default()
                let outer = default<Outer>()
                var inferred_if = 0
                if !default() && !default() { inferred_if = 1 }
                observe(auto)
                observe(b)
                observe(n)
                observe(f)
                observe(d)
                observe(s)
                observe(inferred_if)
                observe(rec)
                observe(outer)
            "#
            .into(),
        }],
        &registry,
    )
    .expect("auto default compiles and runs");
    assert_eq!(values[0], Value::Int(42));
    assert_eq!(values[1], Value::Bool(false));
    assert_eq!(values[2], Value::Int(0));
    assert_eq!(values[3], Value::Number(0.0));
    assert_eq!(values[4], Value::Duration(hiraku_script::ScriptDuration::ZERO));
    assert_eq!(values[5], Value::String(String::new()));
    assert_eq!(values[6], Value::Int(1));
    assert!(matches!(values[7], Value::Map(_)));
    assert!(matches!(values[8], Value::Typed { .. }));
}

#[test]
fn auto_protocols_enforce_bounds_across_modules_at_compile_time() {
    let mut registry = base_registry();
    let handle_ty = ScriptType::Named(registry.define_type("OpaqueHandle"));
    let id = registry
        .register_raw_fn("makeHandle", NativeEffect::Pure, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            id,
            FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result: handle_ty,
                auto_bounds: vec![],
            },
        )
        .unwrap();
    let manifest = registry.manifest();

    let lib = ScriptSource {
        path: "store.hks".into(),
        namespace: Some("store".into()),
        source: r#"
            global fn save<T: Serialize>(value: T) -> Any { serialize<T>(value) }
            global fn load<T: Deserialize + Default>(raw: Any) -> T { deserialize<T>(raw) }
            global fn empty<T: Default>() -> T { default<T>() }
        "#
        .into(),
    };

    // Valid struct passes cross-module Serialize + Deserialize + Default.
    let values = run_project(
        vec![
            lib.clone(),
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    let store = @store
                    struct Profile { score: Int, name: String }
                    let encoded = store.save(Profile.{ score: 7, name: "alice" })
                    let restored: Profile = store.load(encoded)
                    let blank: Profile = store.empty()
                    observe(restored)
                    observe(blank)
                "#
                .into(),
            },
        ],
        &registry,
    )
    .expect("valid struct satisfies all auto protocols");
    assert!(matches!(values[0], Value::Typed { .. }));
    assert!(matches!(values[1], Value::Typed { .. }));

    // Closures fail Serialize at compile time.
    let err = compile_project(
        vec![
            lib.clone(),
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    let store = @store
                    let cb: () -> Int = { 1 }
                    store.save(.{ callback: cb })
                "#
                .into(),
            },
        ],
        &manifest,
    )
    .expect_err("closure must fail Serialize at compile time");
    assert!(format!("{err:?}").contains("Serialize"), "{err:?}");

    // Struct containing native handle fails Serialize at compile time.
    let err = compile_project(
        vec![
            lib.clone(),
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    let store = @store
                    struct Actor { id: OpaqueHandle, name: String }
                    store.save(Actor.{ id: makeHandle(), name: "alice" })
                "#
                .into(),
            },
        ],
        &manifest,
    )
    .expect_err("handle struct must fail Serialize at compile time");
    assert!(format!("{err:?}").contains("Serialize"), "{err:?}");

    // Enum passes Serialize/Deserialize but fails Default at compile time.
    let err = compile_project(
        vec![
            lib,
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    let store = @store
                    enum Mood { happy, calm }
                    let _: Mood = store.empty()
                "#
                .into(),
            },
        ],
        &manifest,
    )
    .expect_err("enum must fail Default at compile time");
    assert!(format!("{err:?}").contains("Default"), "{err:?}");
}

#[test]
fn deserialize_validates_strictly_without_cast_coercion() {
    let registry = base_registry();
    let err = run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
                let raw = serialize<Duration>(1ms)
                let _: Int = deserialize(raw)
            "#
            .into(),
        }],
        &registry,
    )
    .expect_err("Duration cannot deserialize as Int");
    assert!(err.contains("DeserializeFailed"), "{err}");

    let err = run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
                let raw = serialize<Float>(1.5)
                let _: Int = deserialize(raw)
            "#
            .into(),
        }],
        &registry,
    )
    .expect_err("Float must not silently truncate when deserializing Int");
    assert!(err.contains("DeserializeFailed"), "{err}");
}

#[test]
fn user_defined_auto_protocol_rejects_methods_and_manual_extends() {
    let registry = base_registry();
    let values = run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
                auto protocol DataOnly {}
                fn accept<T: DataOnly>(value: T) -> T { value }
                struct Entry { id: Int, tag: String }
                observe(accept(Entry.{ id: 3, tag: "ok" }))
            "#
            .into(),
        }],
        &registry,
    )
    .expect("user-defined auto protocol works structurally");
    assert!(matches!(values[0], Value::Typed { .. }));

    let manifest = registry.manifest();
    let err = compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
                auto protocol Bad { fn foo(self) -> Int }
            "#
            .into(),
        }],
        &manifest,
    )
    .expect_err("auto protocol cannot declare methods");
    assert!(format!("{err:?}").contains("auto protocol"), "{err:?}");

    let err = compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
                extend Int: Serialize {}
            "#
            .into(),
        }],
        &manifest,
    )
    .expect_err("auto protocol cannot be extended manually");
    assert!(
        format!("{err:?}").contains("cannot be extended manually"),
        "{err:?}"
    );
}

#[test]
fn elvis_infers_optional_generic_source_from_expected_type_or_fallback() {
    let registry = base_registry();
    let values = run_project(
        vec![
            ScriptSource {
                path: "store.hks".into(),
                namespace: Some("store".into()),
                source: r#"
                    global fn missing<T: Deserialize>() -> T? { null }
                    global fn present<T: Deserialize>(raw: Any) -> T? {
                        .some(deserialize<T>(raw))
                    }
                "#
                .into(),
            },
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    let store = @store
                    struct Stats { hp: Int, name: String }
                    let from_expected: Stats = store.missing() ?: default()
                    let from_explicit = store.missing<Int>() ?: default()
                    let from_fallback = store.missing() ?: 0.8
                    let from_present = store.present(serialize<Int>(7)) ?: 0
                    var cond_inferred = 0
                    if !(store.missing() ?: default()) { cond_inferred = 1 }
                    observe(from_expected.hp)
                    observe(from_explicit)
                    observe(from_fallback)
                    observe(from_present)
                    observe(cond_inferred)
                "#
                .into(),
            },
        ],
        &registry,
    )
    .expect("bidirectional Elvis inference compiles and runs");
    assert_eq!(
        values,
        vec![
            Value::Int(0),
            Value::Int(0),
            Value::Number(0.8),
            Value::Int(7),
            Value::Int(1),
        ]
    );
}
