use hiraku_script::{
    FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource, ScriptType, Value,
    compile_project,
    cst::SyntaxTree,
    format::{FormatOptions, format_source},
    native::NativeRegistry,
    parse_program,
};

fn base_registry() -> NativeRegistry<Vec<Value>> {
    let mut registry = NativeRegistry::new();
    let observe = registry
        .register_raw_fn(
            "observe",
            NativeEffect::Effect,
            |out: &mut Vec<Value>, call| {
                out.push(call.arguments[0].value.clone());
                Ok(Value::Unit)
            },
        )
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
    for _ in 0..20_000 {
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
fn nested_optional_and_enum_when_patterns_exhaustive() {
    let out = run_single(
        r#"
fn classifyNested(x: Optional<Int?>) -> String {
    when x {
        .some(.some(t)) -> f"some-some:{t}"
        .some(.none) -> "some-none"
        .none -> "none"
    }
}

observe(classifyNested(.some(.some(42))))
observe(classifyNested(.some(null)))
observe(classifyNested(null))

// Also works with `null` sub-pattern and top-level `null`:
fn classifyWithNull(x: Optional<Int?>) -> Int {
    when x {
        .some(.some(v)) -> v
        .some(null) -> -1
        null -> -2
    }
}
observe(classifyWithNull(.some(.some(7))))
observe(classifyWithNull(.some(.none)))
observe(classifyWithNull(.none))

// Custom nested enum + tuple payload:
enum Leaf { val(Int), empty }
enum Tree { leaf(Leaf), pair((Leaf, Int?)) }

fn evalTree(t: Tree) -> Int {
    when t {
        .leaf(.val(n)) -> n
        .leaf(.empty) -> 0
        .pair((.val(a), .some(b))) -> a + b
        .pair((.val(a), .none)) -> a
        .pair((.empty, .some(b))) -> b
        .pair((.empty, .none)) -> -1
    }
}
observe(evalTree(Tree.leaf(Leaf.val(10))))
observe(evalTree(Tree.leaf(Leaf.empty)))
observe(evalTree(Tree.pair((Leaf.val(3), .some(4)))))
observe(evalTree(Tree.pair((Leaf.val(3), .none))))
observe(evalTree(Tree.pair((Leaf.empty, .some(9)))))
observe(evalTree(Tree.pair((Leaf.empty, .none))))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::String("some-some:42".into()),
            Value::String("some-none".into()),
            Value::String("none".into()),
            Value::Int(7),
            Value::Int(-1),
            Value::Int(-2),
            Value::Int(10),
            Value::Int(0),
            Value::Int(7),
            Value::Int(3),
            Value::Int(9),
            Value::Int(-1),
        ]
    );
}

#[test]
fn tuple_when_literal_subpatterns_guards_and_single_subject_eval() {
    let out = run_single(
        r#"
// Exhaustive 4-way tuple match over (Optional<Int>, Optional<Int>) without `else`:
fn combine(a: Int?, b: Int?) -> Int {
    when (a, b) {
        (.some(x), .some(y)) -> x + y
        (.some(x), .none) -> x * 10
        (.none, .some(y)) -> y * 100
        (.none, .none) -> -1
    }
}
observe(combine(2, 3))
observe(combine(2, null))
observe(combine(null, 4))
observe(combine(null, null))

// Literal sub-patterns (Int, negative Int, Bool, String, Unit):
fn matchLiterals(x: Int?) -> String {
    when x {
        .some(0) -> "zero"
        .some(-1) -> "neg-one"
        .some(v) if v > 10 -> f"big:{v}"
        .some(v) -> f"other:{v}"
        .none -> "none"
    }
}
observe(matchLiterals(0))
observe(matchLiterals(-1))
observe(matchLiterals(25))
observe(matchLiterals(5))
observe(matchLiterals(null))

fn matchBoolOpt(b: Bool?) -> Int {
    when b {
        .some(true) -> 1
        .some(false) -> 2
        .none -> 3
    }
}
observe(matchBoolOpt(true))
observe(matchBoolOpt(false))
observe(matchBoolOpt(null))

fn matchStringOpt(s: String?) -> Int {
    when s {
        .some("ok") -> 100
        .some(_) -> 200
        .none -> 0
    }
}
observe(matchStringOpt("ok"))
observe(matchStringOpt("other"))
observe(matchStringOpt(null))

// 1-tuple pattern `(a,)`:
fn singleTuple(t: (Int?,)) -> Int {
    when t {
        (.some(x),) -> x
        (.none,) -> -9
    }
}
observe(singleTuple((55,)))
observe(singleTuple((null,)))

// Subject evaluated strictly once even with multiple guarded arms:
global var calls: Int = 0
fn produce() -> Int? {
    calls = calls + 1
    5
}
let res = when produce() {
    .some(x) if x > 10 -> 1
    .some(x) if x > 7 -> 2
    .some(var x) if x == 5 -> {
        x = x + 10
        x
    }
    else -> 0
}
observe(res)
observe(calls)

// Guard on `is` type-test when arm:
fn checkUnion(u: Int | String) -> String {
    when u {
        is Int if u > 0 -> "pos"
        is Int -> "nonpos"
        is String -> u
    }
}
observe(checkUnion(3))
observe(checkUnion(-2))
observe(checkUnion("hi"))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(5),
            Value::Int(20),
            Value::Int(400),
            Value::Int(-1),
            Value::String("zero".into()),
            Value::String("neg-one".into()),
            Value::String("big:25".into()),
            Value::String("other:5".into()),
            Value::String("none".into()),
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::Int(100),
            Value::Int(200),
            Value::Int(0),
            Value::Int(55),
            Value::Int(-9),
            Value::Int(15),
            Value::Int(1),
            Value::String("pos".into()),
            Value::String("nonpos".into()),
            Value::String("hi".into()),
        ]
    );
}

#[test]
fn nested_exhaustiveness_unreachable_duplicate_and_wildcard_diagnostics() {
    // Missing `.some(.none)` reports exact witness:
    let errs = compile_errors(
        r#"
let x: Optional<Int?> = .some(.some(1))
let _ = when x {
    .some(.some(t)) -> t
    .none -> 0
}
"#,
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("non-exhaustive when") && e.contains(".some(.none)")),
        "expected missing `.some(.none)` error, got: {errs:?}"
    );

    // Missing tuple combination reports witness:
    let errs = compile_errors(
        r#"
let a: Int? = 1
let b: Int? = null
let _ = when (a, b) {
    (.some(x), .some(y)) -> x + y
    (.none, .some(y)) -> y
    (.none, .none) -> 0
}
"#,
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("non-exhaustive when") && e.contains("(.some(_), .none)")),
        "expected missing `(.some(_), .none)` error, got: {errs:?}"
    );

    // Guarded arm does NOT count toward unconditional exhaustiveness:
    let errs = compile_errors(
        r#"
let a: Int? = 5
let _ = when a {
    .some(x) if x > 0 -> x
    .none -> 0
}
"#,
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("non-exhaustive when") && e.contains(".some(_)")),
        "expected non-exhaustive error for guarded arm, got: {errs:?}"
    );

    // Unreachable arm `.some(.none)` after `.some(_)`:
    let errs = compile_errors(
        r#"
let x: Optional<Int?> = .some(null)
let _ = when x {
    .some(_) -> 1
    .some(.none) -> 2
    .none -> 3
}
"#,
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("duplicate/unreachable when arm")),
        "expected unreachable arm error, got: {errs:?}"
    );

    // Duplicate binding inside nested pattern:
    let errs = compile_errors(
        r#"
let a: Int? = 1
let b: Int? = 2
let _ = when (a, b) {
    (.some(x), .some(x)) -> x
    else -> 0
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("duplicate pattern binding")),
        "expected duplicate pattern binding error, got: {errs:?}"
    );

    // Top-level `_ ->` catch-all is rejected in favor of `else ->`:
    let parse_errs = parse_program(
        r#"
let a: Int? = 1
let _ = when a {
    .some(x) -> x
    _ -> 0
}
"#,
    )
    .expect_err("expected parse error for top-level `_ ->`");
    assert!(
        parse_errs
            .iter()
            .any(|e| e.message.contains("else")),
        "expected error mentioning `else`, got: {parse_errs:?}"
    );
}

#[test]
fn if_let_chaining_guards_else_if_let_and_expression_form() {
    let out = run_single(
        r#"
// Basic statement `if let`:
let a: Int? = 10
let b: Int? = null
if let .some(x) = a {
    observe(x)
}
if let .some(x) = b {
    observe(x)
} else {
    observe(-1)
}

// Nested pattern in `if let`:
let nested: Optional<Int?> = .some(.some(77))
if let .some(.some(t)) = nested {
    observe(t)
} else {
    observe(0)
}

// Pattern + boolean guard + chained `let` clauses + short-circuiting:
global var sideEffects: Int = 0
fn makeOpt(v: Int?) -> Int? {
    sideEffects = sideEffects + 1
    v
}
if let .some(x) = makeOpt(null), let .some(y) = makeOpt(5), x + y > 0 {
    observe(999)
} else {
    observe(sideEffects) // Must be 1: second clause short-circuited!
}

if let .some(x) = makeOpt(8), let .some(y) = makeOpt(7), x + y > 10 {
    observe(x + y)
}
observe(sideEffects) // 1 + 2 = 3

// Dependent chained `let` clause:
fn doubleIfPos(n: Int) -> Int? {
    if n > 0 { n * 2 } else { null }
}
if let .some(x) = a, let .some(y) = doubleIfPos(x) {
    observe(y)
}

// `else if let` + `else if` + `else` chain in expression position:
fn pick(x: Int?, y: Int?, flag: Bool) -> Int {
    if let .some(v) = x, v > 0 {
        v
    } else if let .some(v) = y {
        v * 10
    } else if flag {
        42
    } else {
        0
    }
}
observe(pick(5, 9, true))
observe(pick(-3, 9, true))
observe(pick(null, null, true))
observe(pick(null, null, false))

// Expression form with mutable `var` binding:
let bumped = if let .some(var n) = a {
    n = n + 5
    n
} else {
    0
}
observe(bumped)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(10),
            Value::Int(-1),
            Value::Int(77),
            Value::Int(1),
            Value::Int(15),
            Value::Int(3),
            Value::Int(20),
            Value::Int(5),
            Value::Int(90),
            Value::Int(42),
            Value::Int(0),
            Value::Int(15),
        ]
    );
}

#[test]
fn if_let_error_diagnostics_irrefutable_scoping_and_missing_else() {
    // Irrefutable bare binding `if let x = a` rejected:
    let errs = compile_errors(
        r#"
let a: Int? = 1
if let x = a {
    observe(x)
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("irrefutable")),
        "expected irrefutable pattern error, got: {errs:?}"
    );

    // `if let` binding not visible in `else`:
    let errs = compile_errors(
        r#"
let a: Int? = 1
if let .some(x) = a {
    observe(x)
} else {
    observe(x)
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("unknown identifier `x`")),
        "expected unknown identifier error in else, got: {errs:?}"
    );

    // Expression-position `if let` without `else` rejected:
    let errs = compile_errors(
        r#"
let a: Int? = 1
let v = if let .some(x) = a { x }
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("requires an `else` branch")),
        "expected missing else error, got: {errs:?}"
    );
}

#[test]
fn while_let_linked_list_break_continue_return_and_invalidation() {
    let out = run_single(
        r#"
struct Node {
    val: Int,
    next: Node?,
}

let n3 = Node.{ val: 30, next: null }
let n2 = Node.{ val: 20, next: n3 }
let n1 = Node.{ val: 10, next: n2 }

// Linked list traversal with `while let`:
var cur: Node? = n1
var sum = 0
while let .some(node) = cur {
    sum = sum + node.val
    cur = node.next
}
observe(sum)

// `while let` with guard, `continue`, and `break`:
var cur2: Node? = n1
var acc = 0
while let .some(node) = cur2, node.val <= 30 {
    cur2 = node.next
    if node.val == 10 {
        continue
    }
    acc = acc + node.val
    if node.val == 20 {
        break
    }
}
observe(acc)

// `while let` with `return` inside function:
fn findGreater(head: Node?, threshold: Int) -> Int {
    var p: Node? = head
    while let .some(node) = p {
        if node.val > threshold {
            return node.val
        }
        p = node.next
    }
    -1
}
observe(findGreater(n1, 15))
observe(findGreater(n1, 99))

// Closures captured inside `while let` capture each iteration's fresh binding:
var p2: Node? = n1
var f0: (() -> Int)? = null
var f1: (() -> Int)? = null
var f2: (() -> Int)? = null
var idx = 0
while let .some(node) = p2 {
    let captured = node.val
    let fnVal: () -> Int = { captured }
    if idx == 0 {
        f0 = fnVal
    } else if idx == 1 {
        f1 = fnVal
    } else {
        f2 = fnVal
    }
    idx = idx + 1
    p2 = node.next
}
if let .some(g0) = f0, let .some(g1) = f1, let .some(g2) = f2 {
    observe(g0())
    observe(g1())
    observe(g2())
}
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(60),
            Value::Int(20),
            Value::Int(20),
            Value::Int(-1),
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
        ]
    );

    // Soundness: outer smart-casted `var` mutated inside `while let` body is invalidated:
    let errs = compile_errors(
        r#"
var outer: Int? = 5
var cur: Int? = 1
if outer != null {
    while let .some(n) = cur {
        observe(outer + n)
        outer = null
        cur = null
    }
}
"#,
    );
    assert!(
        !errs.is_empty(),
        "expected compile error when outer smart-casted var is mutated inside while let"
    );
}

#[test]
fn cst_and_formatter_roundtrip_nested_when_if_let_while_let() {
    let source = r#"fn demo(a: Optional<Int?>, b: Int?) -> Int {
    let x = when a {
        .some(.some(v)) if v > 0 -> v
        .some(.none) -> -1
        else -> 0
    }
    if let .some(m) = b, m > 0 {
        return x + m
    } else if let .some(.some(k)) = a {
        return k
    } else {
        var cur: Int? = b
        while let .some(n) = cur {
            cur = null
        }
        return x
    }
}
"#;
    let tree = SyntaxTree::parse(source);
    assert!(tree.errors.is_empty(), "CST errors: {:?}", tree.errors);
    assert_eq!(tree.reconstructed(), source);

    let formatted = format_source(source, FormatOptions::default()).expect("format");
    let formatted_twice = format_source(&formatted, FormatOptions::default()).expect("reformat");
    assert_eq!(formatted, formatted_twice, "formatter must be idempotent");
    parse_program(&formatted).expect("formatted output must parse cleanly");
}
