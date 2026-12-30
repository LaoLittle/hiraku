use hiraku_script::{
    FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource, ScriptType, Value,
    compile_project, format::format_source, native::NativeRegistry, parse_program,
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

fn run_with_registry(source: &str, registry: &NativeRegistry<Vec<Value>>) -> Vec<Value> {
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

fn run_single(source: &str) -> Vec<Value> {
    run_with_registry(source, &base_registry())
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
fn non_coercing_numeric_and_scalar_is_and_not_is() {
    let out = run_single(
        r#"
observe(42 is Int)
observe(42 is Float)
observe(42 !is Float)
observe(42 !is Int)
observe(3.75 is Float)
observe(3.75 is Int)
observe(3.75 !is Int)
observe(3.75 !is Float)

let big: Int = 5000000000
observe(big is Int)
observe(big is Float)

let u: UInt = 7
observe(u is UInt)
observe(u is Int)
observe(u is Float)

let anyInt: Any = 42
let anyFloat: Any = 42.0
observe(anyInt is Int)
observe(anyInt is Float)
observe(anyFloat is Float)
observe(anyFloat is Int)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
        ]
    );
}

#[test]
fn structs_enums_records_handles_and_templates_runtime_type_tests() {
    let mut registry = base_registry();
    let handle_a = registry.define_type("HandleA");
    let handle_b = registry.define_type("HandleB");

    let mk_a = registry
        .register_raw_fn("makeHandleA", NativeEffect::Pure, move |_, _| {
            Ok(Value::Handle {
                type_id: handle_a.0,
                id: 1,
            })
        })
        .unwrap();
    registry
        .set_signature(
            mk_a,
            FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result: ScriptType::Named(handle_a),
                auto_bounds: vec![],
            },
        )
        .unwrap();

    let mk_b = registry
        .register_raw_fn("makeHandleB", NativeEffect::Pure, move |_, _| {
            Ok(Value::Handle {
                type_id: handle_b.0,
                id: 2,
            })
        })
        .unwrap();
    registry
        .set_signature(
            mk_b,
            FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result: ScriptType::Named(handle_b),
                auto_bounds: vec![],
            },
        )
        .unwrap();

    let out = run_with_registry(
        r#"
struct Point { x: Int, y: Int }
enum Mode { idle, active(Int) }

let p: Any = Point.{ x: 1, y: 2 }
let m: Any = Mode.active(5)
let rec1: .{ a: Int } | .{ a: Int, b: String } = .{ a: 10 }
let rec2: .{ a: Int } | .{ a: Int, b: String } = .{ a: 10, b: "ok" }
let tup: Any = (1, "two")

observe(p is Point)
observe(p is .{ x: Int, y: Int })
observe(m is Mode)
observe(rec1 is .{ a: Int })
observe(rec1 is .{ a: Int, b: String })
observe(rec2 is .{ a: Int })
observe(rec2 is .{ a: Int, b: String })
observe(tup is (Int, String))
observe(tup is (String, Int))

let h: HandleA | HandleB = makeHandleA()
observe(h is HandleA)
observe(h is HandleB)

// Degenerate empty string assigned into TextTemplate union must match TextTemplate.
let emptyTpl: Int | TextTemplate = ""
observe(emptyTpl is TextTemplate)
observe(emptyTpl !is Int)
"#,
        &registry,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(false), // Nominal Struct is distinct from structural Record
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
        ]
    );
}

#[test]
fn precedence_member_is_map_key_interpolation_and_postfix_bang_disambiguation() {
    let out = run_single(
        r#"
struct Flags { is: Bool }
let f = Flags.{ is: true }
let rec = .{ is: 99 }
observe(f.is)
observe(rec.is)

let x: Int | String = 10
let n: Int = 10
observe(x is Int && x > 5)
observe(x !is Int || x == 10)
observe(x is Int == true)
observe(n + 1 is Int)

let opt: Int? = 25
observe(opt! is Int)
observe(opt !is String?)
observe(f"$x {x is Int}:{x !is Int}")
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Int(99),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::String("$x true:false".into()),
        ]
    );
}

#[test]
fn nullable_union_optional_representation_and_dynamic_cast_fix() {
    let out = run_single(
        r#"
struct Boxed { v: Int }

fn testCast(u: (Int | String)?) {
    observe((u as? Int) ?: -1)
    observe((u as? String) ?: "none")
}
testCast(7)
testCast("hi")
testCast(null)

let sb: (Boxed | Int)? = Boxed.{ v: 77 }
observe((sb as? Boxed)!.v)
observe((sb as! Boxed).v)

fn testIs(u: (Int | String)?) {
    observe(u is Int)
    observe(u is Int?)
    if u !is String {
        // u is narrowed to Int? without panicking when u is null!
        observe(u ?: 999)
    }
    if u is Int {
        // u is narrowed to non-null Int!
        observe(u + 1)
    }
}
testIs(7)
testIs(null)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(7),
            Value::String("none".into()),
            Value::Int(-1),
            Value::String("hi".into()),
            Value::Int(-1),
            Value::String("none".into()),
            Value::Int(77),
            Value::Int(77),
            // testIs(7)
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(7),
            Value::Int(8),
            // testIs(null)
            Value::Bool(false),
            Value::Bool(true),
            Value::Int(999),
        ]
    );
}

#[test]
fn flow_sensitive_smart_cast_in_branches_logical_ops_and_early_exits() {
    let out = run_single(
        r#"
struct Alpha { a: Int }
struct Beta { b: String }

fn branchNarrow(u: Alpha | Beta) -> Int {
    if u is Alpha {
        u.a + 10
    } else {
        if u.b == "five" { 5 } else { 0 }
    }
}
observe(branchNarrow(Alpha.{ a: 3 }))
observe(branchNarrow(Beta.{ b: "five" }))

fn logicalChain(u: Int | String | Bool) -> Int {
    if u !is Int && u !is String {
        if u { 100 } else { 200 }
    } else {
        // u is narrowed to Int | String in else via De Morgan!
        if u is Int { u + 1 } else if u == "ok" { 7 } else { 8 }
    }
}
observe(logicalChain(true))
observe(logicalChain(41))
observe(logicalChain("ok"))

fn orChain(u: Int | String | Bool) -> Int {
    if u is Int || u is String {
        // u is narrowed to Int | String in then!
        when (u) {
            is Int -> u + 1
            is String -> 7
        }
    } else {
        // u is narrowed to Bool in else!
        if u { 100 } else { 200 }
    }
}
observe(orChain(true))
observe(orChain(41))
observe(orChain("ok"))

fn earlyReturn(u: Int | String | Bool) -> Int {
    if u is Int {
        return u * 2
    } else if u is String {
        return 1
    }
    // u is narrowed to Bool here!
    if u { 9 } else { 4 }
}
observe(earlyReturn(6))
observe(earlyReturn("s"))
observe(earlyReturn(false))

fn loopContinue(items: List<Int | String>) -> Int {
    var idx: Int = 0
    var total: Int = 0
    while idx < 3 {
        let item: Int | String = if idx == 0 { 10 } else if idx == 1 { "skip" } else { 25 }
        idx = idx + 1
        if item !is Int {
            continue
        }
        total = total + item
    }
    total
}
observe(loopContinue([]))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(13),
            Value::Int(5),
            Value::Int(100),
            Value::Int(42),
            Value::Int(7),
            Value::Int(100),
            Value::Int(42),
            Value::Int(7),
            Value::Int(12),
            Value::Int(1),
            Value::Int(4),
            Value::Int(35),
        ]
    );
}

#[test]
fn let_vs_var_smart_cast_soundness_and_invalidation() {
    // 1. Immutable `let` smart-cast survives into closures, and `var` works in straight-line code.
    let out = run_single(
        r#"
let imm: Int | String = 20
if imm is Int {
    let reader = { imm + 2 }
    observe(reader())
}

var mutLocal: Int | String = 30
if mutLocal is Int {
    observe(mutLocal + 5)
    mutLocal = "reassigned"
    observe(mutLocal)
}
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(22),
            Value::Int(35),
            Value::String("reassigned".into()),
        ]
    );

    // 2. Reassigning `var` invalidates active smart-cast refinement.
    let errs = compile_errors(
        r#"
fn takeInt(n: Int) -> Int { n }
var x: Int | String = 10
if x is Int {
    x = "now string"
    observe(takeInt(x))
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("argument expects Int")),
        "expected type error after var reassignment, got: {errs:?}"
    );

    // 3. `var` smart-cast does NOT cross into a closure body.
    let errs = compile_errors(
        r#"
fn takeInt(n: Int) -> Int { n }
var x: Int | String = 10
if x is Int {
    let f = { takeInt(x) }
    observe(f())
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("argument expects Int")),
        "expected type error reading smart-cast var in closure, got: {errs:?}"
    );

    // 4. `var` mutably captured by a closure cannot be smart-cast even outside the closure.
    let errs = compile_errors(
        r#"
fn takeInt(n: Int) -> Int { n }
var x: Int | String = 10
if x is Int {
    let clobber = { x = "clobbered" }
    clobber()
    observe(takeInt(x))
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("argument expects Int")),
        "expected type error when closure mutably captures var, got: {errs:?}"
    );

    // 5. Pre-loop `var` smart-cast is invalidated when `while` loop mutates the `var`.
    let errs = compile_errors(
        r#"
fn takeInt(n: Int) -> Int { n }
var x: Int | String = 10
var i: Int = 0
if x is Int {
    while i < 2 {
        observe(takeInt(x))
        x = "mutated on back-edge"
        i = i + 1
    }
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("argument expects Int")),
        "expected type error when while loop mutates pre-narrowed var, got: {errs:?}"
    );

    // 6. `global var` is never smart-cast across statements.
    let errs = compile_errors(
        r#"
fn takeInt(n: Int) -> Int { n }
global var g: Int | String = 10
if g is Int {
    observe(takeInt(g))
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("argument expects Int")),
        "expected type error smart-casting global var, got: {errs:?}"
    );
}

#[test]
fn when_type_arms_exhaustiveness_else_narrowing_and_single_eval() {
    let out = run_single(
        r#"
global var evalCount: Int = 0
fn nextSubject() -> Int | String | Bool {
    evalCount = evalCount + 1
    "hello"
}

let res = when (nextSubject()) {
    is Int -> 1
    is String -> 2
    is Bool -> 3
}
observe(res)
observe(evalCount)

fn describePartial(u: Int | String | Bool) -> Int {
    when (u) {
        is Int -> u + 10
        else -> {
            // u is narrowed to String | Bool inside else!
            when (u) {
                is String -> 50
                is Bool -> if u { 60 } else { 70 }
            }
        }
    }
}
observe(describePartial(4))
observe(describePartial("abc"))
observe(describePartial(false))

fn describeNullable(u: (Int | String)?) -> Int {
    when (u) {
        null -> -1
        is Int -> u * 3
        is String -> 99
    }
}
observe(describeNullable(null))
observe(describeNullable(5))
observe(describeNullable("x"))

fn describeAny(v: Any) -> String {
    when (v) {
        is Int -> "int"
        is (Int, String) -> "pair"
        is () -> "unit"
        else -> "other"
    }
}
observe(describeAny(1))
observe(describeAny((2, "a")))
observe(describeAny(()))
observe(describeAny(3.5))

enum Color { red, green, blue }
fn isRed(c: Color) -> Bool {
    when (c) {
        .red -> true
        else -> false
    }
}
observe(isRed(Color.red))
observe(isRed(Color.blue))

// Complex parenthesized and callable types before `->` in `when` patterns:
fn callOrValue(v: Int | ((Int) -> Int) | (Int, Int)) -> Int {
    when (v) {
        is (Int) -> Int -> v(9)
        is (Int, Int) -> 22
        is (Int) -> v + 1
    }
}
observe(callOrValue({ n: Int -> n * 2 }))
observe(callOrValue((3, 4)))
observe(callOrValue(10))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(2),
            Value::Int(1), // nextSubject() evaluated once!
            Value::Int(14),
            Value::Int(50),
            Value::Int(70),
            Value::Int(-1),
            Value::Int(15),
            Value::Int(99),
            Value::String("int".into()),
            Value::String("pair".into()),
            Value::String("unit".into()),
            Value::String("other".into()),
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(18),
            Value::Int(22),
            Value::Int(11),
        ]
    );
}

#[test]
fn when_compile_errors_for_non_exhaustive_and_duplicate_arms() {
    let errs = compile_errors(
        r#"
fn bad(u: Int | String | Bool) -> Int {
    when (u) {
        is Int -> 1
        is String -> 2
    }
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("non-exhaustive when") && e.contains("Bool")),
        "expected missing Bool diagnostic, got: {errs:?}"
    );

    let errs = compile_errors(
        r#"
fn badNull(u: (Int | String)?) -> Int {
    when (u) {
        is Int -> 1
        is String -> 2
    }
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("non-exhaustive when") && e.contains("null")),
        "expected missing null diagnostic, got: {errs:?}"
    );

    let errs = compile_errors(
        r#"
fn badAny(v: Any) -> Int {
    when (v) {
        is Int -> 1
        is String -> 2
    }
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("non-exhaustive when; missing else")),
        "expected missing else on Any diagnostic, got: {errs:?}"
    );

    let errs = compile_errors(
        r#"
fn dup(u: Int | String) -> Int {
    when (u) {
        is Int -> 1
        is Int -> 2
        is String -> 3
    }
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("duplicate/unreachable when arm")),
        "expected duplicate arm diagnostic, got: {errs:?}"
    );

    let errs = compile_errors(
        r#"
fn redundantElse(u: Int | String) -> Int {
    when (u) {
        is Int -> 1
        is String -> 2
        else -> 3
    }
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("duplicate/unreachable when arm")),
        "expected unreachable else diagnostic, got: {errs:?}"
    );
}

#[test]
fn unique_union_container_and_callable_checks_succeed_while_erased_and_disjoint_checks_fail() {
    let out = run_single(
        r#"
struct Bag<T> { value: T }

fn checkUniqueList(v: Int | List<String>) -> Bool {
    if v is List<String> {
        true
    } else {
        v == 0
    }
}
// Empty list [] still uniquely matches List<String> via top-level List tag!
let emptyStrings: List<String> = []
observe(checkUniqueList(emptyStrings))
observe(checkUniqueList(["a", "b"]))
observe(checkUniqueList(5))

fn checkUniqueCallable(v: String | ((Int) -> Bool)) -> Bool {
    if v is (Int) -> Bool {
        v(42)
    } else {
        v == "yes"
    }
}
observe(checkUniqueCallable({ n: Int -> n == 42 }))
observe(checkUniqueCallable("no"))

fn checkUniqueGenericNominal(v: Int | Bag<String>) -> String {
    if v is Bag<String> { v.value } else { "int" }
}
let bagStr: Bag<String> = .{ value: "ok" }
observe(checkUniqueGenericNominal(bagStr))
observe(checkUniqueGenericNominal(1))

fn checkTopLevelErasedOnAny(v: Any) -> String {
    when (v) {
        is List<Any> -> "list"
        is Map<String, Any> -> "map"
        is Function -> "fn"
        else -> "other"
    }
}
let m: Map<String, Int> = .{ a: 1 }
observe(checkTopLevelErasedOnAny([1, 2]))
observe(checkTopLevelErasedOnAny(m))
observe(checkTopLevelErasedOnAny({}))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::String("ok".into()),
            Value::String("int".into()),
            Value::String("list".into()),
            Value::String("map".into()),
            Value::String("fn".into()),
        ]
    );

    // Colliding List arms -> erased compile error.
    let errs = compile_errors(
        r#"
fn badList(v: List<Int> | List<String>) -> Bool {
    v is List<Int>
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("erased")),
        "expected erased List diagnostic, got: {errs:?}"
    );

    // Colliding Callable arms -> erased compile error.
    let errs = compile_errors(
        r#"
fn badFn(v: ((Int) -> Int) | ((String) -> String)) -> Bool {
    v is (Int) -> Int
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("erased")),
        "expected erased Callable diagnostic, got: {errs:?}"
    );

    // Parameterized List/Map/Callable on Any -> erased compile error.
    for snippet in [
        "fn f(v: Any) -> Bool { v is List<Int> }",
        "fn f(v: Any) -> Bool { v is Map<String, Int> }",
        "fn f(v: Any) -> Bool { v is (Int) -> Bool }",
        "fn f<T>(v: Any) -> Bool { v is T }",
    ] {
        let errs = compile_errors(snippet);
        assert!(
            errs.iter().any(|e| e.contains("erased")),
            "expected erased diagnostic for `{snippet}`, got: {errs:?}"
        );
    }

    // Completely disjoint source & target -> compile error.
    let errs = compile_errors(
        r#"
let x: Int = 1
let b: Bool = x is String
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("disjoint")),
        "expected disjoint diagnostic, got: {errs:?}"
    );
}

#[test]
fn formatter_round_trips_is_not_is_and_when_type_arms_losslessly() {
    let source = r#"fn inspect(v: (Int | String)?, opt: Int?) -> Int {
    if opt! is Int && v !is String {
        return opt ?: 0
    }
    when (v) {
        null -> 0
        is Int -> v + 1
        else -> 2
    }
}
"#;
    let formatted =
        format_source(source, hiraku_script::format::FormatOptions::default()).expect("formats cleanly");
    assert_eq!(formatted, source);
    let ast1 = parse_program(source).expect("parses original");
    let ast2 = parse_program(&formatted).expect("parses formatted");
    assert_eq!(ast1, ast2);
}

#[test]
fn cross_module_qualified_types_while_smart_cast_and_prenarrowed_when() {
    let registry = base_registry();
    let project = compile_project(
        vec![
            ScriptSource {
                path: "shapes.hks".into(),
                source: r#"
                    global struct Circle { r: Int }
                    global struct Rect { w: Int, h: Int }
                    global type Shape = Circle | Rect
                    global fn makeCircle(r: Int) -> Shape { Circle.{ r: r } }
                    global fn makeRect(w: Int, h: Int) -> Shape { Rect.{ w: w, h: h } }
                "#
                .into(),
                namespace: None,
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
                    let shapes = @shapes
                    fn area(s: shapes.Shape) -> Int {
                        when (s) {
                            is shapes.Circle -> s.r * s.r
                            is shapes.Rect -> s.w * s.h
                        }
                    }
                    let c = shapes.makeCircle(5)
                    let r = shapes.makeRect(3, 4)
                    observe(c is shapes.Circle)
                    observe(c !is shapes.Rect)
                    observe(area(c))
                    observe(area(r))

                    // `while` condition smart-cast with reassignment at tail of loop body:
                    var cur: Int | String = 3
                    while cur is Int {
                        observe(cur)
                        cur = if cur > 1 { cur - 1 } else { "done" }
                    }
                    observe(cur)

                    // Pre-narrowed union requires only remaining arms in `when`,
                    // and `is Int? ->` covers both `Int` and `null`:
                    fn preNarrowed(u: Int | String | Bool) -> Int {
                        if u !is Bool {
                            return when (u) {
                                is Int -> u + 100
                                is String -> 200
                            }
                        }
                        0
                    }
                    observe(preNarrowed(7))
                    observe(preNarrowed("hi"))
                    observe(preNarrowed(true))

                    fn nullableArmCoversNull(u: (Int | String)?) -> Int {
                        when (u) {
                            is Int? -> u ?: -5
                            is String -> 50
                        }
                    }
                    observe(nullableArmCoversNull(null))
                    observe(nullableArmCoversNull(9))
                    observe(nullableArmCoversNull("s"))
                "#
                .into(),
                namespace: None,
            },
        ],
        &registry.manifest(),
    )
    .expect("cross-module is/when compiles");

    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).expect("vm");
    let mut out = Vec::new();
    for _ in 0..10_000 {
        match vm.step().expect("vm step") {
            Some(LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut out, &call).expect("native call");
                vm.resume(res).expect("resume");
            }
            Some(LinkedVmEvent::Completed(_)) => break,
            Some(LinkedVmEvent::Statement(_)) | None => {}
            event => panic!("unexpected event: {event:?}"),
        }
    }
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(25),
            Value::Int(12),
            Value::Int(3),
            Value::Int(2),
            Value::Int(1),
            Value::String("done".into()),
            Value::Int(107),
            Value::Int(200),
            Value::Int(0),
            Value::Int(-5),
            Value::Int(9),
            Value::Int(50),
        ]
    );
}

#[test]
fn complete_kotlin_style_null_check_smart_casts() {
    let out = run_single(
        r#"
struct Player { name: String }
struct Npc { id: Int }

// 1. Symmetric `a != null`, `null != a`, `a == null` + `else`, `null == a` + `else`:
fn testNullSymmetric(a: Int?) -> Int {
    var acc = 0
    if a != null { acc = acc + a }
    if null != a { acc = acc + a }
    if a == null { acc = acc - 1 } else { acc = acc + a }
    if null == a { acc = acc - 10 } else { acc = acc + a }
    acc
}
observe(testNullSymmetric(5))
observe(testNullSymmetric(null))

// 2. `.none` treated identically to `null` (both orders):
fn testDotNone(a: Int?) -> Int {
    var acc = 0
    if a != .none { acc = acc + a }
    if .none != a { acc = acc + a }
    if a == .none { return -1 } else { acc = acc + a }
    acc + a
}
fn testDotNoneSymmetric(a: Int?) -> Int {
    if .none == a { return -2 }
    a + 10
}
observe(testDotNone(3))
observe(testDotNone(null))
observe(testDotNoneSymmetric(3))
observe(testDotNoneSymmetric(null))

// 3. Post-branch early-exit narrowing (return, break, continue, else-if chains, if let .none):
fn earlyReturnChain(a: Int?, b: Int?) -> Int {
    if a == null {
        return -10
    } else if b == .none {
        return -20
    }
    a + b
}
observe(earlyReturnChain(4, 6))
observe(earlyReturnChain(null, 6))
observe(earlyReturnChain(4, null))

fn earlyExitIfLetNone(a: Int?) -> Int {
    if let .none = a {
        return -99
    }
    a + 1
}
observe(earlyExitIfLetNone(10))
observe(earlyExitIfLetNone(null))

// 4. Short-circuit `&&` / `||` and combined `a != null && a is Player`:
fn shortCircuit(a: Int?, b: Int?) -> Bool {
    let c1 = a != null && a > 0
    let c2 = a == null || a == 0
    let c3 = if a != null && b != null { a + b > 5 } else { false }
    c1 && !c2 && c3
}
observe(shortCircuit(4, 3))
observe(shortCircuit(0, 10))
observe(shortCircuit(null, 10))

fn nullThenIs(e: (Player | Npc)?) -> String {
    if e != null && e is Player {
        return e.name
    }
    "other"
}
observe(nullThenIs(Player.{ name: "Hero" }))
observe(nullThenIs(Npc.{ id: 1 }))
observe(nullThenIs(null))

// 5. `while a != null` with loop reassignment:
struct Link { val: Int, next: Link? }
var cur: Link? = Link.{ val: 1, next: Link.{ val: 2, next: Link.{ val: 3, next: null } } }
var total = 0
while cur != null {
    total = total + cur.val
    cur = cur.next
}
observe(total)

// 6. CRITICAL: Nested `Optional<Optional<Int>>` (`Optional<Int?>`) peels EXACTLY 1 layer!
let innerNull: Optional<Int?> = .some(null)
if innerNull != null {
    // innerNull is narrowed to `Int?`, NOT `Int`, and its runtime value is `null`!
    observe(innerNull == null)
    observe(innerNull ?: 999)
}

let doubleSome: Optional<Int?> = .some(.some(42))
if doubleSome != null {
    observe(doubleSome != null)
    if doubleSome != null {
        observe(doubleSome + 1)
    }
}
if doubleSome != null && doubleSome != null {
    observe(doubleSome + 2)
}

// 7. `when` with `null` / `.none` + `else` narrows `Optional<T>` by 1 layer:
let w1: Int? = 8
let r1 = when w1 {
    null -> 0
    else -> w1 + 2
}
observe(r1)

let w2: Optional<Int?> = .some(null)
let r2 = when w2 {
    .none -> -1
    else -> w2 ?: 77
}
observe(r2)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(20),
            Value::Int(-11),
            Value::Int(12),
            Value::Int(-1),
            Value::Int(13),
            Value::Int(-2),
            Value::Int(10),
            Value::Int(-10),
            Value::Int(-20),
            Value::Int(11),
            Value::Int(-99),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false),
            Value::String("Hero".into()),
            Value::String("other".into()),
            Value::String("other".into()),
            Value::Int(6),
            Value::Bool(true),
            Value::Int(999),
            Value::Bool(true),
            Value::Int(43),
            Value::Int(44),
            Value::Int(10),
            Value::Int(77),
        ]
    );

    // Soundness checks:
    // 1. Nested `Optional<Int?>` narrowed once is still `Int?`, cannot add `Int` directly:
    let errs = compile_errors(
        r#"
let x: Optional<Int?> = .some(null)
if x != null {
    observe(x + 1)
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("arithmetic operator")),
        "expected arithmetic type error adding Int to single-peeled Optional<Int?>, got: {errs:?}"
    );

    // 2. Reassignment invalidates smart cast inside `while a != null`:
    let errs = compile_errors(
        r#"
var a: Int? = 5
while a != null {
    a = null
    observe(a + 1)
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("arithmetic operator")),
        "expected arithmetic type error reading reassigned var as non-null inside while, got: {errs:?}"
    );

    // 3. Closure-mutated `var` cannot be smart-cast via `!= null`:
    let errs = compile_errors(
        r#"
var a: Int? = 5
let reset: () -> Unit = { a = null }
if a != null {
    reset()
    observe(a + 1)
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("arithmetic operator")),
        "expected arithmetic type error smart-casting closure-mutated var, got: {errs:?}"
    );
}
