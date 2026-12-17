use hiraku_script::{
    IndexMap, LinkedVm, LinkedVmEvent, NativeEffect, ObjectHeap, ScriptSource, Value, bhson,
    compile_project, hson,
    native::NativeRegistry,
};

#[derive(Default)]
struct Capture {
    values: Vec<Value>,
    eval_order: Vec<String>,
}

fn run_script(source: &str) -> Capture {
    let mut registry = NativeRegistry::<Capture>::new();
    registry
        .register_fn(
            "emit",
            NativeEffect::Effect,
            |ctx: &mut Capture, value: Value| {
                ctx.values.push(value);
                Ok(())
            },
        )
        .unwrap();
    registry
        .register_fn(
            "trace",
            NativeEffect::Effect,
            |ctx: &mut Capture, label: String, val: f64| {
                ctx.eval_order.push(label);
                Ok(val)
            },
        )
        .unwrap();

    let project = compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: source.into(),
            namespace: None,
        }],
        &registry.manifest(),
    )
    .expect("script should compile");
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).expect("vm init");
    let mut capture = Capture::default();
    for _ in 0..10_000 {
        match vm.step().expect("vm step") {
            Some(LinkedVmEvent::Call(call)) => {
                let result = registry.call(&mut capture, &call).expect("native call");
                vm.resume(result).expect("vm resume");
            }
            Some(LinkedVmEvent::Completed(_)) => return capture,
            _ => {}
        }
    }
    panic!("script did not complete");
}

fn map_keys(value: &Value) -> Vec<&str> {
    match value {
        Value::Map(fields) => fields.keys().map(String::as_str).collect(),
        Value::Typed { value, .. } => map_keys(value),
        other => panic!("expected Map or Typed Map, got {other:?}"),
    }
}

#[test]
fn anonymous_record_literal_preserves_written_field_order_and_heap_roundtrip() {
    let capture = run_script(
        r#"
        let r = .{ z: 1, a: 2, m: 3 }
        emit(r)
        r.a = 20
        emit(r)
        "#,
    );
    assert_eq!(capture.values.len(), 2);
    assert_eq!(map_keys(&capture.values[0]), vec!["z", "a", "m"]);
    assert_eq!(map_keys(&capture.values[1]), vec!["z", "a", "m"]);

    // Verify ObjectHeap import/export and HSON/BHSON snapshot roundtrips preserve order.
    let mut heap = ObjectHeap::default();
    let handle = heap.import(capture.values[0].clone()).expect("import");
    let exported = heap.export(&handle).expect("export");
    assert_eq!(map_keys(&exported), vec!["z", "a", "m"]);

    let updated = Value::Map(IndexMap::from([
        ("z".into(), Value::Int(1)),
        ("a".into(), Value::Int(99)),
        ("m".into(), Value::Int(3)),
    ]));
    heap.update(&handle, updated).expect("update");
    assert_eq!(map_keys(&heap.export(&handle).unwrap()), vec!["z", "a", "m"]);

    let hson_wire = hson::to_string(&heap).expect("hson serialize heap");
    let hson_restored: ObjectHeap = hson::from_str(&hson_wire).expect("hson restore heap");
    assert_eq!(
        map_keys(&hson_restored.export(&handle).unwrap()),
        vec!["z", "a", "m"]
    );

    let bhson_wire = bhson::to_vec(&heap).expect("bhson serialize heap");
    let bhson_restored: ObjectHeap = bhson::from_slice(&bhson_wire).expect("bhson restore heap");
    assert_eq!(
        map_keys(&bhson_restored.export(&handle).unwrap()),
        vec!["z", "a", "m"]
    );
}

#[test]
fn struct_construction_uses_declared_field_order_and_preserves_equality() {
    let capture = run_script(
        r#"
        struct Foo { z: Float, a: Float, m: Float }
        let out_of_order = Foo.{ m: trace("m", 3.0), a: trace("a", 2.0), z: trace("z", 1.0) }
        let in_order = Foo.{ z: 1.0, a: 2.0, m: 3.0 }
        let contextual: Foo = .{ m: 3.0, z: 1.0, a: 2.0 }
        let as_any: Any = out_of_order
        let cast_back = as_any as! Foo
        let defaulted: Foo = default()
        emit(out_of_order)
        emit(in_order)
        emit(contextual)
        emit(cast_back)
        emit(defaulted)
        "#,
    );

    // Side-effect evaluation order stays left-to-right as written at the call site.
    assert_eq!(capture.eval_order, vec!["m", "a", "z"]);

    // Every Foo instance iterates fields in declared order ["z", "a", "m"].
    assert_eq!(capture.values.len(), 5);
    for (idx, value) in capture.values.iter().enumerate() {
        assert_eq!(
            map_keys(value),
            vec!["z", "a", "m"],
            "value #{idx} should use declared field order"
        );
    }

    // Order-independent equality still holds for matching struct values.
    assert_eq!(capture.values[0], capture.values[1]);
    assert_eq!(capture.values[0], capture.values[2]);
    assert_eq!(capture.values[0], capture.values[3]);

    // And an IndexMap constructed in a different order still compares equal.
    let Value::Typed { type_id, .. } = &capture.values[0] else {
        panic!("expected typed Foo");
    };
    let reordered = Value::Typed {
        type_id: *type_id,
        value: Box::new(Value::Map(IndexMap::from([
            ("a".into(), Value::Number(2.0)),
            ("m".into(), Value::Number(3.0)),
            ("z".into(), Value::Number(1.0)),
        ]))),
    };
    assert_eq!(capture.values[0], reordered);
}

#[test]
fn hson_and_bhson_preserve_map_key_insertion_order() {
    let parsed = hson::parse(".{ z: 1, a: 2, m: 3 }").expect("parse hson");
    let map = parsed.as_map().expect("hson map");
    assert_eq!(
        map.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["z", "a", "m"]
    );

    // HSON text serialization -> parse preserves key order.
    let encoded_hson = hson::to_string(&parsed).expect("encode hson");
    let reparsed = hson::parse(&encoded_hson).expect("reparse hson");
    assert_eq!(
        reparsed
            .as_map()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["z", "a", "m"]
    );
    assert_eq!(reparsed, parsed);

    // BHSON binary encode -> parse preserves key order too.
    let encoded_bhson = bhson::encode(&parsed).expect("encode bhson");
    let decoded_bhson = bhson::parse(&encoded_bhson).expect("parse bhson");
    assert_eq!(
        decoded_bhson
            .as_map()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["z", "a", "m"]
    );
    assert_eq!(decoded_bhson, parsed);

    // Order-independent equality still holds between HsonValues with different insertion orders.
    let other_order = hson::parse(".{ a: 2, m: 3, z: 1 }").expect("parse reordered hson");
    assert_eq!(parsed, other_order);
}
