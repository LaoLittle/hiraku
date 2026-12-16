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
fn break_and_continue_in_while_loop() {
    let out = run_single(
        r#"
var i: Int = 0
var sum: Int = 0
while true {
    i = i + 1
    if i == 3 {
        continue
    }
    if i > 5 {
        break
    }
    sum = sum + i
}
observe(sum)
"#,
    );
    // 1 + 2 + 4 + 5 = 12
    assert_eq!(out, vec![Value::Int(12)]);
}

#[test]
fn nested_while_break_and_continue_target_inner_loop_only() {
    let out = run_single(
        r#"
var outer: Int = 0
var hits: Int = 0
while outer < 3 {
    outer = outer + 1
    var inner: Int = 0
    while inner < 5 {
        inner = inner + 1
        if inner == 2 { continue }
        if inner == 4 { break }
        hits = hits + 1
    }
}
observe(outer)
observe(hits)
"#,
    );
    // Each of the 3 outer iterations visits inner = 1, 3 -> 2 * 3 = 6 hits.
    assert_eq!(out, vec![Value::Int(3), Value::Int(6)]);
}

#[test]
fn else_if_chain_evaluates_first_matching_arm() {
    let out = run_single(
        r#"
fn classify(x: Int) -> String {
    if x < 0 {
        return "neg"
    } else if x == 0 {
        return "zero"
    } else if x < 10 {
        return "small"
    } else {
        return "big"
    }
}
observe(classify(-1))
observe(classify(0))
observe(classify(5))
observe(classify(42))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::String("neg".into()),
            Value::String("zero".into()),
            Value::String("small".into()),
            Value::String("big".into()),
        ]
    );
}

#[test]
fn while_true_with_break_allows_post_loop_return() {
    let out = run_single(
        r#"
fn findFirst() -> Int {
    var n: Int = 0
    while true {
        n = n + 1
        if n == 4 {
            break
        }
    }
    return n * 10
}
observe(findFirst())
"#,
    );
    assert_eq!(out, vec![Value::Int(40)]);
}

#[test]
fn break_and_continue_outside_loop_are_rejected() {
    let errs = compile_errors("break\n");
    assert!(
        errs.iter().any(|m| m.contains("`break` can only be used inside a `while` loop")),
        "unexpected errors: {errs:?}"
    );
    let errs = compile_errors("continue\n");
    assert!(
        errs.iter().any(|m| m.contains("`continue` can only be used inside a `while` loop")),
        "unexpected errors: {errs:?}"
    );
}

#[test]
fn break_and_continue_cannot_escape_nested_lambda_or_block_closure() {
    let errs = compile_errors(
        r#"
while true {
    let f = { -> break }
    break
}
"#,
    );
    assert!(
        errs.iter().any(|m| m.contains("`break` can only be used inside a `while` loop")),
        "unexpected errors: {errs:?}"
    );

    let errs = compile_errors(
        r#"
while true {
    let f = { -> continue }
    break
}
"#,
    );
    assert!(
        errs.iter().any(|m| m.contains("`continue` can only be used inside a `while` loop")),
        "unexpected errors: {errs:?}"
    );
}
