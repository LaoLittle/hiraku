use hiraku_script::{
    FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource, ScriptType, Value,
    compile_project,
    format::{FormatOptions, format_source},
    native::NativeRegistry,
    parse_program,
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

fn source(text: &str) -> Vec<ScriptSource> {
    vec![ScriptSource {
        path: "main.hks".into(),
        source: text.into(),
        namespace: None,
    }]
}

fn run(text: &str) -> Vec<Value> {
    let registry = base_registry();
    let project = compile_project(source(text), &registry.manifest())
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

fn errors(text: &str) -> Vec<String> {
    compile_project(source(text), &base_registry().manifest())
        .expect_err("expected compile error")
        .into_iter()
        .map(|error| error.error.message)
        .collect()
}

#[test]
fn tuple_destructuring_basic_nested_unit_single_and_wildcards() {
    let out = run(r#"
let (a, b, c) = (1, (), 2.0)
observe(a)
observe(b)
observe(c)

let (only,) = (42,)
observe(only)

let () = ()

global var ticks = 0
fn sideEffect() {
    ticks += 1
}
let () = sideEffect()
observe(ticks)

let (x, _, (y, z)) = (10, "ignored", (3.5, true))
observe(x)
observe(y)
observe(z)

let (m, (), n) = ("hi", (), 99)
observe(m)
observe(n)

// Explicit tuple type annotation propagates bidirectional expected types (2 -> Float).
let (pi, pf): (Int, Float) = (1, 2)
observe(pi)
observe(pf)

// Evaluates RHS exactly once.
global var calls = 0
fn nextPair() -> (Int, String) {
    calls += 1
    (calls * 10, f"call-{calls}")
}
let (p0, p1) = nextPair()
observe(calls)
observe(p0)
observe(p1)
"#);
    assert_eq!(
        out,
        vec![
            Value::Int(1),
            Value::Unit,
            Value::Number(2.0),
            Value::Int(42),
            Value::Int(1),
            Value::Int(10),
            Value::Number(3.5),
            Value::Bool(true),
            Value::String("hi".into()),
            Value::Int(99),
            Value::Int(1),
            Value::Number(2.0),
            Value::Int(1),
            Value::Int(10),
            Value::String("call-1".into()),
        ]
    );
}

#[test]
fn tuple_destructuring_mutability_and_closure_capture() {
    let out = run(r#"
var (a, b) = (1, 2)
a += 10
b = b * 5
observe(a)
observe(b)

let (var c, d) = (7, 8)
c += d
observe(c)

// Closure capturing destructured immutable & mutable locals.
fn makeAdder(pair: (Int, Int)) -> () -> Int {
    var (base, step) = pair
    {
        base += step
        base
    }
}
let next = makeAdder((100, 5))
observe(next())
observe(next())
"#);
    assert_eq!(
        out,
        vec![
            Value::Int(11),
            Value::Int(10),
            Value::Int(15),
            Value::Int(105),
            Value::Int(110),
        ]
    );
}

#[test]
fn tuple_indexing_single_chained_and_method_or_call_dispatch() {
    let out = run(r#"
let args = (10, "hello", 2.5)
observe(args.0)
observe(args.1)
observe(args.2)

// 1-tuple literal indexing.
observe((42,).0)

// Chained indexing without float-lexer ambiguity (t.0.1, t.0.1.0, etc.).
let nested = ((1, (2, 3)), (4, 5))
observe(nested.0.0)
observe(nested.0.1.0)
observe(nested.0.1.1)
observe(nested.1.0)
observe(nested.1.1)

// Direct indexing on parenthesized literal expression.
observe(((100, 200), 300).0.1)

// Calling closures stored inside tuples & chaining methods/fields.
struct Boxed { label: String }
let combo = ({ x: Int -> x * 3 }, Boxed.{ label: "ok" })
observe(combo.0(7))
observe(combo.1.label)
observe(nested.0.1.0.toString())

// Format string interpolation with chained tuple index and specifier.
observe(f"v={nested.0.1.1:02}")

// Safe tuple indexing on Optional tuple.
let present: (Int, (String, Int))? = (9, ("yes", 77))
let absent: (Int, (String, Int))? = null
observe(present?.0)
observe(present?.1?.1)
observe(absent?.0)
observe(absent?.1?.0)
"#);
    assert_eq!(
        out,
        vec![
            Value::Int(10),
            Value::String("hello".into()),
            Value::Number(2.5),
            Value::Int(42),
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::Int(4),
            Value::Int(5),
            Value::Int(200),
            Value::Int(21),
            Value::String("ok".into()),
            Value::String("2".into()),
            Value::String("v=03".into()),
            Value::Optional(Some(Box::new(Value::Int(9)))),
            Value::Optional(Some(Box::new(Value::Int(77)))),
            Value::Optional(None),
            Value::Optional(None),
        ]
    );
}

#[test]
fn tuple_indexing_and_destructuring_in_callable_protocol_style() {
    let out = run(r##"
fn apply(args: (Int, String, Float)) -> String {
    let (id, name, score) = args
    f"#{id}:{name}={score:.1}|direct={args.0}:{args.1}:{args.2:.1}"
}
observe(apply((7, "Alice", 9.25)))
"##);
    assert_eq!(
        out,
        vec![Value::String("#7:Alice=9.2|direct=7:Alice:9.2".into())]
    );
}

#[test]
fn tuple_compile_errors_are_reported_cleanly() {
    for (src, expected) in [
        // Out-of-bounds tuple indexing.
        ("let t = (1, 2, 3)\nlet x = t.3", "out of bounds for tuple of length 3"),
        ("let u = ()\nlet x = u.0", "out of bounds for unit tuple"),
        // Non-tuple indexing.
        ("let n = 5\nlet x = n.0", "non-tuple type Int"),
        // Optional tuple without safe access.
        ("let opt: (Int, Int)? = (1, 2)\nlet x = opt.0", "optional tuple access requires `?.`"),
        // Immutability of tuple elements.
        ("var t = (1, 2)\nt.0 = 9", "cannot assign to tuple element"),
        // Immutability of `let` tuple destructuring bindings.
        ("let (a, b) = (1, 2)\na = 3", "cannot reassign immutable binding `a`"),
        ("let (var a, b) = (1, 2)\nb = 3", "cannot reassign immutable binding `b`"),
        // Arity mismatch in destructuring.
        ("let (a, b) = (1, 2, 3)", "tuple pattern has 2 elements, but value has tuple type of length 3"),
        ("let (a, b, c) = (1, 2)", "tuple pattern has 3 elements, but value has tuple type of length 2"),
        ("let (a, (b, c, d)) = (1, (2, 3))", "tuple pattern has 3 elements, but value has tuple type of length 2"),
        // Non-tuple destructuring.
        ("let (a, b) = 42", "cannot destructure non-tuple type Int"),
        // Unit pattern against non-unit value.
        ("let () = (1, 2)", "with unit pattern `()`"),
        ("let (a, ()) = (1, 2)", "with unit pattern `()`"),
        // Duplicate binding name in pattern.
        ("let (a, a) = (1, 2)", "duplicate binding `a` in tuple pattern"),
        ("let (a, (b, a)) = (1, (2, 3))", "duplicate binding `a` in tuple pattern"),
        // Invalid `var _` in tuple pattern.
        ("let (var _, b) = (1, 2)", "cannot mark wildcard `_` as `var`"),
        // Any is a strong-typed top type: implicit tuple destructuring and indexing are rejected.
        ("fn f(v: Any) { let (a, b) = v }", "cannot destructure value of type Any with tuple pattern"),
        ("fn f(v: Any) { let (_, _) = v }", "cannot destructure value of type Any with tuple pattern"),
        ("fn f(v: Any) { let () = v }", "cannot destructure value of type Any with unit pattern"),
        ("fn f(v: Any) { let (a, ()) = (1, v) }", "cannot destructure value of type Any with unit pattern"),
        ("fn f(v: Any) { let (a, (b, c)) = (1, v) }", "cannot destructure value of type Any with tuple pattern"),
        ("fn f(v: Any) -> Any { v.0 }", "cannot access tuple element `.0` on value of type Any"),
        ("fn f(v: Any) -> Any? { v?.0 }", "cannot access tuple element `.0` on value of type Any"),
        ("fn f(v: Any?) -> Any? { v?.0 }", "cannot access tuple element `.0` on value of type Any"),
    ] {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "for `{src}`, expected error containing `{expected}`, got: {errs:?}"
        );
    }
}

#[test]
fn any_top_type_rejects_implicit_dynamic_ops_and_accepts_explicit_narrowing() {
    for (src, expected) in [
        // Unit pattern in `if let` / `when` against Any.
        ("fn f(v: Any) -> Bool { if let () = v { true } else { false } }", "unit pattern `()` cannot match value of type Any"),
        ("fn f(p: (Any, Int)) -> Bool { if let ((), 1) = p { true } else { false } }", "unit pattern `()` cannot match value of type Any"),
        // Arithmetic on Any.
        ("fn f(v: Any) { let _ = v + 1 }", "arithmetic operator"),
        ("fn f(v: Any) { let _ = 1 + v }", "arithmetic operator"),
        ("fn f(v: Any) { let _ = v * 2 }", "arithmetic operator"),
        ("fn f(v: Any) -> Float { v + 1 }", "expected Float, got Any"),
        ("fn f(v: Any) { var x: Any = v\nx += 1 }", "arithmetic operator"),
        // Format specifiers and plain interpolation on Any.
        ("fn f(v: Any) -> String { f\"{v:04x}\" }", "format specifier `04x` expects Int or UInt, got Any"),
        ("fn f(v: Any) -> String { f\"{v:.2f}\" }", "format specifier `.2f` expects Int, UInt or Float, got Any"),
        ("fn f(v: Any) -> String { f\"{v:>4}\" }", "format specifier `>4` expects Int, UInt, Float or String, got Any"),
        ("fn f(v: Any) -> String { f\"{v}\" }", "does not conform to `Display`"),
        // Member access and member assignment on Any.
        ("fn f(v: Any) -> Any { v.foo }", "cannot access member `foo` on value of type Any"),
        ("fn f(v: Any?) -> Any? { v?.foo }", "cannot access member `foo` on value of type Any"),
        ("fn f(v: Any) { v.foo = 1 }", "cannot assign member `foo` on value of type Any"),
    ] {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "for `{src}`, expected error containing `{expected}`, got: {errs:?}"
        );
    }

    // Explicit narrowing with `as!`, `as?`, and `is` plus safe Any operations (`==`, narrowed `f"{v as! Int}"`) all work cleanly.
    let out = run(r#"
fn unpackAnyPair(v: Any) -> (Any, Any) {
    let (a, b) = v as! (Any, Any)
    (b, a)
}
fn unpackTyped(v: Any) -> String {
    let (n, label) = v as! (Int, String)
    f"{label}={n}"
}
fn unpackSmartCast(v: Any) -> Int {
    if v is (Int, String) {
        let (n, _) = v
        n + v.0
    } else {
        0
    }
}
fn unpackOptional(v: Any) -> Int {
    if let .some((n, _)) = v as? (Int, String) {
        n
    } else {
        -1
    }
}
fn checkUnit(v: Any) -> Bool {
    let () = v as! ()
    true
}
fn plainFormatAndEq(v: Any) -> String {
    let same = v == 42
    f"{v as! Int}:{same}"
}
let swapped = unpackAnyPair((1, "x"))
observe(swapped.0)
observe(swapped.1)
observe(unpackTyped((7, "ok")))
observe(unpackSmartCast((5, "hi")))
observe(unpackSmartCast("nope"))
observe(unpackOptional((9, "yes")))
observe(unpackOptional("no"))
observe(checkUnit(()))
observe(plainFormatAndEq(42))
"#);
    assert_eq!(
        out,
        vec![
            Value::String("x".into()),
            Value::Int(1),
            Value::String("ok=7".into()),
            Value::Int(10),
            Value::Int(0),
            Value::Int(9),
            Value::Int(-1),
            Value::Bool(true),
            Value::String("42:true".into()),
        ]
    );
}

#[test]
fn formatter_and_cst_roundtrip_tuples_and_static_dollar_strings() {
    let src = "\
let (a, _, (c, d)) = (1, (), (2.0, \"${literal}\"))
var (x, y): (Int, String) = (10, f\"{a}:{c:.1}\")
let v = ((1, (2, 3)), 4).0.1.0
";
    let formatted = format_source(src, FormatOptions::default()).expect("format succeeds");
    assert_eq!(formatted, src);
    assert_eq!(parse_program(src).unwrap(), parse_program(&formatted).unwrap());
}

#[test]
fn static_dollar_string_is_valid_default_and_cross_module_tuple_destructuring_works() {
    let registry = base_registry();
    let project = compile_project(
        vec![
            ScriptSource {
                path: "helper.hks".into(),
                source: r#"
global fn makeTriple(tag: String = "${default}") -> (Int, String, (Float, Bool)) {
    (42, tag, (3.25, true))
}
"#
                .into(),
                namespace: None,
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
let .{ makeTriple } = @helper
let (n, label, (ratio, ok)) = makeTriple()
observe(n)
observe(label)
observe(ratio)
observe(ok)
let raw = makeTriple("custom")
observe(raw.0)
observe(raw.1)
observe(raw.2.0)
observe(raw.2.1)
"#
                .into(),
                namespace: None,
            },
        ],
        &registry.manifest(),
    )
    .expect("cross-module tuple destructuring and static default compile");
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).expect("vm");
    let mut out = Vec::new();
    for _ in 0..20_000 {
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
            Value::Int(42),
            Value::String("${default}".into()),
            Value::Number(3.25),
            Value::Bool(true),
            Value::Int(42),
            Value::String("custom".into()),
            Value::Number(3.25),
            Value::Bool(true),
        ]
    );
}
