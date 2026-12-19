#[test]
fn duration_literals_reach_mir_without_float_rounding() {
    let syntax =
        crate::parse_program("9007199.254740993s\n-9223372036.854775808s\n9223372036.854775807s")
            .expect("duration syntax");
    let arena = crate::HirArena::new();
    let hir = crate::lower_to_hir(&arena, &syntax, None).expect("duration HIR");
    let mir = crate::lower_hir_to_mir(&hir).expect("duration MIR");
    let nanos = mir
        .entry
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction {
            crate::MirInstruction::Constant {
                value: crate::MirConstant::Duration(value),
                ..
            } => Some(value.as_nanos()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(nanos, [9_007_199_254_740_993, i64::MIN, i64::MAX]);
    let positive_min = crate::parse_program("9223372036.854775808s").expect("magnitude parses");
    assert!(crate::lower_to_hir(&arena, &positive_min, None).is_err());
}

use super::*;
use crate::parse_program;

#[test]
fn if_value_requires_complete_compatible_branches_and_a_boolean_condition() {
    for (source, diagnostic) in [
        ("let x = if true { 1 }", "requires an `else` branch"),
        ("fn x() -> Int { if true { 1 } else if false { 2 } }", "requires an `else` branch"),
        ("let text = '${if true { 1 }}'", "requires an `else` branch"),
        ("let x = if true { 1 } else { false }", "incompatible `if` branch types"),
        ("let x = if 0 { 1 } else { 2 }", "condition expects Bool"),
        ("let x: Int = if true { false } else { false }", "expected Int"),
        (r#"fn f(a: Bool) -> String { let v = 1 + if a { return "bad" } else { 1 }; v }"#, "expected String"),
        ("fn f(a: Bool) -> Int { while true { let v = if a { break } else { 1 } } }", "expected Int"),
    ] {
        let syntax = parse_program(source).unwrap();
        let arena = HirArena::new();
        let errors = lower_to_hir(&arena, &syntax, None).unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains(diagnostic)), "{source}: {errors:?}");
    }
}

#[test]
fn functions_require_typed_parameters_and_default_omitted_return_type_to_unit() {
    for (source, expected) in [
        ("fn f(x) {}", "function parameter `x` requires an explicit type annotation"),
        ("global fn f(a: Int, b) {}", "function parameter `b` requires an explicit type annotation"),
        ("fn f(self) {}", "function parameter `self` requires an explicit type annotation"),
        (
            "struct Box { value: Int }\nextend Box { fn add(self, delta) {} }",
            "function parameter `delta` requires an explicit type annotation",
        ),
        ("fn f() { return 1 }", "expected Unit, got Int"),
        ("fn f() { 1 }\nlet x: Int = f()", "expected Int, got Unit"),
    ] {
        let syntax = parse_program(source).unwrap();
        let arena = HirArena::new();
        let errors = lower_to_hir(&arena, &syntax, None).unwrap_err();
        assert!(
            errors.iter().any(|e| e.message.contains(expected)),
            "{source}: {errors:?}"
        );
    }

    // Valid cases: implicit `self` in `extend`, contextual lambda parameter inference,
    // omitted return type defaulting to Unit (with bare `return` / trailing expression / `()`),
    // and unannotated `extend` `let` constants still inferring their constant type.
    let valid = r#"
struct Counter { value: Int }
extend Counter {
    let ZERO = 0
    fn bump(self, delta: Int) {
        if delta <= 0 { return }
        let _ = self.value + delta
    }
}
fn proc() {
    let x = 1
    x
}
fn procUnit() { () }
let inc: (Int) -> Int = { x -> x + 1 }
let zero: Int = Counter.ZERO
let u: Unit = proc()
procUnit()
let two: Int = inc(1)
"#;
    let syntax = parse_program(valid).unwrap();
    let arena = HirArena::new();
    lower_to_hir(&arena, &syntax, None).expect("typed functions, self, lambdas, and Unit procedures compile");
}

#[test]
fn unknown_names_and_contextless_members_have_specific_diagnostics() {
    for (source, expected) in [
        ("let value = missing", "unknown identifier `missing`"),
        ("missing()", "unknown identifier `missing`"),
        ("let value: Missing = 1", "unknown type `Missing`"),
        ("fn greet(value: Greeting) {}", "unknown type `Greeting`"),
        ("let value = .abc", "cannot infer the type of `.abc`"),
        (
            "let value = .abc\nfn use(value: Choice) {}\nenum Choice { abc }\nuse(value)",
            "cannot infer the type of `.abc`",
        ),
        (
            r#"let value = "${missing}""#,
            "unknown identifier `missing`",
        ),
    ] {
        let syntax = parse_program(source).expect("syntax");
        let arena = HirArena::new();
        let errors = lower_to_hir(&arena, &syntax, None).expect_err("must fail statically");
        assert!(
            errors.iter().any(|error| error.message.contains(expected)),
            "{source}: {errors:?}"
        );
    }
    let syntax = parse_program(
        r#"
        enum Choice { abc, other }
        fn accept(value: Choice) {}
        let explicit: Choice = .abc
        accept(explicit)
        accept(.abc)
        let raw: TextTemplate = "{missing}"
    "#,
    )
    .expect("syntax");
    let arena = HirArena::new();
    lower_to_hir(&arena, &syntax, None)
        .expect("explicit and parameter contexts determine variants");
}

#[test]
fn normalized_inference_promotes_int_to_float_but_requires_an_explicit_downcast() {
    let accepted = parse_program("let a = 1\nlet b: Float = a\nlet c: Int = b as! Int")
        .expect("source parses");
    let arena = HirArena::new();
    lower_to_hir(&arena, &accepted, None).expect("numeric conversions must lower");

    let rejected = parse_program("let a = 1.5\nlet b: Int = a").expect("source parses");
    let arena = HirArena::new();
    let errors = lower_to_hir(&arena, &rejected, None)
        .expect_err("implicit Float to Int conversion must be rejected");
    assert!(
        errors
            .iter()
            .any(|error| error.message.contains("expected Int"))
    );
}

#[test]
fn optional_context_reaches_literals_without_widening_typed_ints() {
    for source in [
        "let x: Float? = 6\nlet y: Float? = -6",
        "fn accept(value: Float?) {}\naccept(6)\naccept(-6)\naccept(null)\naccept(.some(6))",
        "fn value() -> Float? { 6 }",
        "let values: List<Float?> = [1, -2, null]",
        "let pair: (Float?, Float?) = (1, -2)",
        "let values: List<Float>? = [1, 2]",
        "let x: Float? = null\nlet y: Float? = x",
    ] {
        let syntax = parse_program(source).expect("source parses");
        let arena = HirArena::new();
        lower_to_hir(&arena, &syntax, None).unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
    }
    for source in [
        "let n: Int = 6\nlet x: Float? = n",
        "fn accept(value: Float?) {}\nlet n: Int = 6\naccept(n)",
        "fn value(n: Int) -> Float? { n }",
    ] {
        let syntax = parse_program(source).expect("source parses");
        let arena = HirArena::new();
        assert!(lower_to_hir(&arena, &syntax, None).is_err(), "{source}");
    }
}

#[test]
fn recursive_generic_aliases_report_an_error_instead_of_recursing_forever() {
    let syntax = parse_program("type Loop<T> = Loop<T>\nglobal var value: Loop<String>")
        .expect("source parses");
    let arena = HirArena::new();
    let errors = lower_to_hir(&arena, &syntax, None).expect_err("recursive aliases are invalid");
    assert!(
        errors
            .iter()
            .any(|error| error.message.contains("recursive type alias `Loop`"))
    );
}
