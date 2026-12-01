use hiraku_script::{
    FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource,
    ScriptType, Value, compile_project, native::NativeRegistry,
};

fn source(path: &str, text: &str) -> ScriptSource {
    ScriptSource { path: path.into(), source: text.into(), namespace: None }
}
fn registry() -> NativeRegistry<Vec<Value>> {
    let mut registry = NativeRegistry::new();
    let observe = registry.register_raw_fn("observe", NativeEffect::Effect, |output: &mut Vec<Value>, call| {
        output.push(call.arguments[0].value.clone());
        Ok(Value::Unit)
    }).unwrap();
    registry.set_signature(observe, FunctionSignature {
        receiver: None, parameters: vec![ScriptType::Any], variadic: None, result: ScriptType::Unit,
        auto_bounds: Vec::new(),
    }).unwrap();
    registry
}
fn run(sources: Vec<ScriptSource>, registry: &NativeRegistry<Vec<Value>>) -> Vec<Value> {
    let project = compile_project(sources, &registry.manifest()).expect("union program compiles");
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).unwrap();
    let mut observed = Vec::new();
    for _ in 0..1000 {
        match vm.step().unwrap() {
            Some(LinkedVmEvent::Call(call)) => vm.resume(registry.call(&mut observed, &call).unwrap()).unwrap(),
            Some(LinkedVmEvent::Completed(_)) => return observed,
            Some(LinkedVmEvent::Statement(_)) => {},
            event => panic!("unexpected union program suspension: {event:?}"),
        }
    }
    panic!("union program did not finish");
}
fn variant(value: &Value) -> &str {
    let Value::Typed { value, .. } = value else { panic!("nominal enum result: {value:?}") };
    let Value::Tuple(fields) = value.as_ref() else { panic!("enum payload") };
    let Value::Symbol(name) = &fields[0] else { panic!("enum tag") };
    name
}

#[test]
fn imported_union_aliases_preserve_disjoint_constructors_and_reordered_return_types() {
    let values = run(vec![
        source("shapes.hks", r#"
            module shapes
            global enum Left { left }
            global enum Right { right }
            global type Placement = Left | Right
            global fn pass(value: Placement) -> Right | Left { value }
        "#),
        source("main.hks", "import shapes.*\nobserve(pass(.left))\nobserve(pass(.right))"),
    ], &registry());
    assert_eq!(values.iter().map(variant).collect::<Vec<_>>(), ["left", "right"]);
    let Value::Typed { type_id: left, .. } = &values[0] else { unreachable!() };
    let Value::Typed { type_id: right, .. } = &values[1] else { unreachable!() };
    assert_ne!(left, right, "union selection retains distinct nominal owners");
}

#[test]
fn overlapping_union_members_require_explicit_owner() {
    let registry = registry();
    let definitions = "enum Left { shared }\nenum Right { shared }\nfn pass(value: Left | Right) -> Right | Left { value }\n";
    compile_project(vec![source("main.hks", &format!("{definitions}observe(pass(.shared))"))], &registry.manifest())
        .expect_err("two concrete owners cannot be selected by source order");
    let values = run(vec![source("main.hks", &format!("{definitions}observe(pass(Left.shared))\nobserve(pass(Right.shared))"))], &registry);
    assert_eq!(values.iter().map(variant).collect::<Vec<_>>(), ["shared", "shared"]);
    let Value::Typed { type_id: left, .. } = &values[0] else { unreachable!() };
    let Value::Typed { type_id: right, .. } = &values[1] else { unreachable!() };
    assert_ne!(left, right);
}

#[test]
fn nullable_suffix_binds_to_its_union_branch_and_grouping_is_preserved() {
    let values = run(vec![source("main.hks", r#"
        fn pass(value: Int | String?) -> String? | Int { value }
        fn grouped(value: (Int | String)?) -> (String | Int)? { value }
        observe(pass(null))
        observe(pass(7))
        observe(pass("name"))
        observe(grouped(null))
    "#)], &registry());
    assert!(matches!(&values[0], Value::Optional(None)));
    assert_eq!(values[1], Value::Int(7));
    assert_eq!(values[2], Value::String("name".into()));
    assert!(matches!(&values[3], Value::Optional(None)));
}

#[test]
fn native_enum_annotations_reuse_authenticated_schemas_in_script_helpers() {
    use std::collections::BTreeMap;
    let mut registry = registry();
    let point = registry.define_type("NativePoint");
    let slot = registry.define_type("NativeSlot");
    let union = ScriptType::Union(vec![
        ScriptType::Enum { name: point, arguments: vec![],
            variants: BTreeMap::from([("pos".into(), vec![ScriptType::Float, ScriptType::Float])]) },
        ScriptType::Enum { name: slot, arguments: vec![],
            variants: BTreeMap::from([("center".into(), vec![])]) },
    ]);
    let take = registry.register_raw_fn("takePlacement", NativeEffect::Effect, |output: &mut Vec<Value>, call| {
        output.push(call.arguments[0].value.clone());
        Ok(Value::Unit)
    }).unwrap();
    registry.set_signature(take, FunctionSignature {
        receiver: None, parameters: vec![union], variadic: None, result: ScriptType::Unit,
        auto_bounds: Vec::new(),
    }).unwrap();
    let values = run(vec![source("main.hks", r#"
        fn pass(value: NativePoint | NativeSlot) -> NativeSlot | NativePoint { value }
        takePlacement(pass(.pos(12, 34)))
        takePlacement(pass(.center))
        takePlacement(NativePoint.pos(12, 34))
        takePlacement(NativeSlot.center)
    "#)], &registry);
    assert_eq!(values.iter().map(variant).collect::<Vec<_>>(), ["pos", "center", "pos", "center"]);
    let Value::Typed { type_id, value } = &values[0] else { unreachable!() };
    assert_eq!(*type_id, point);
    assert_eq!(value.as_ref(), &Value::Tuple(vec![
        Value::Symbol("pos".into()), Value::Number(12.0), Value::Number(34.0),
    ]));
    assert!(matches!(&values[1], Value::Typed { type_id, .. } if *type_id == slot));
    compile_project(vec![source("main.hks", "let NativePoint = 7; takePlacement(NativePoint.pos(1, 2))")], &registry.manifest())
        .expect_err("a value binding shadows the native type namespace");
}

