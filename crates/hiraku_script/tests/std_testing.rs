use hiraku_script::{
    BuiltinId, BuiltinManifest, LinkedVm, LinkedVmError, LinkedVmEvent, ScriptSource, Vm, VmError,
    VmEvent, compile_project, compile_with_manifest, parse_program,
};

fn empty_manifest() -> BuiltinManifest {
    BuiltinManifest::new(Vec::<(String, BuiltinId)>::new())
}

fn run_single(source: &str) -> Result<(), VmError> {
    let program = parse_program(source).expect("test source parses");
    let manifest = empty_manifest();
    let bytecode = compile_with_manifest(&program, 1, &manifest).expect("test source compiles");
    let mut vm = Vm::new(bytecode).expect("vm init");
    loop {
        match vm.step()? {
            Some(VmEvent::Completed(_)) | None => return Ok(()),
            Some(VmEvent::Statement(_)) | Some(VmEvent::BudgetExhausted) => {}
            Some(other) => panic!("unexpected vm event: {other:?}"),
        }
    }
}

fn run_project(sources: Vec<ScriptSource>, entry: &str) -> Result<(), LinkedVmError> {
    let manifest = empty_manifest();
    let compiled = compile_project(sources, &manifest).expect("project compiles");
    let entry_id = compiled.paths[entry];
    let mut vm = LinkedVm::new(compiled.program, entry_id).expect("linked vm init");
    loop {
        match vm.step()? {
            Some(LinkedVmEvent::Completed(_)) | None => return Ok(()),
            Some(LinkedVmEvent::Statement(_)) | Some(LinkedVmEvent::BudgetExhausted) => {}
            Some(other) => panic!("unexpected linked vm event: {other:?}"),
        }
    }
}

#[test]
fn std_testing_works_in_single_file_compilation_all_import_forms() {
    let src = r#"
let .{ assertEquals, assertNotEquals, assertTrue, assertFalse, assertNull, assertNotNull, assertAlmostEquals, fail } = std.testing
let t = std.testing
let .{ testing } = std

struct Point {
    x: Int,
    y: Int,
}

enum Color {
    red,
    rgb(Int, Int, Int),
}

// Qualified, aliased, and destructured calls
std.testing.assertTrue(true)
t.assertFalse(false)
testing.assertEquals(1 + 2, 3)

// Primitives, Unit, Duration, Optional
assertEquals(42, 42)
assertNotEquals(42, 43)
let u1: UInt = 7
let u2: UInt = 7
assertEquals(u1, u2)
assertNotEquals(u1, 7)
assertEquals(3.5, 3.5)
assertEquals("abc", "abc")
assertEquals((), ())
assertEquals(100ms, 100ms)
assertNotEquals(100ms, 200ms)

let n: Int? = null
let s: Int? = 9
let nested: Optional<Int?> = .some(n)
assertNull(null)
assertNull(n)
assertNotNull(s)
assertNotNull(9)
assertNotNull(nested)
assertEquals(s, .some(9))
assertEquals(n, null)
assertNotEquals(nested, null)

// Aggregates: Tuple, List, Record/Map, Struct, Enum
assertEquals((1, "a", true), (1, "a", true))
assertNotEquals((1, "a"), (1, "b"))
assertEquals([1, 2, 3], [1, 2, 3])
assertNotEquals([1, 2, 3], [1, 3, 2])
let m1: .{ a: Int, b: String } = .{ a: 1, b: "x" }
let m2: .{ a: Int, b: String } = .{ b: "x", a: 1 }
assertEquals(m1, m2)
assertEquals(Point.{ x: 1, y: 2 }, Point.{ x: 1, y: 2 })
assertNotEquals(Point.{ x: 1, y: 2 }, Point.{ x: 1, y: 3 })
assertEquals(Color.red, Color.red)
assertEquals(Color.rgb(1, 2, 3), Color.rgb(1, 2, 3))
assertNotEquals(Color.rgb(1, 2, 3), Color.rgb(1, 2, 4))
assertNotEquals(Color.red, Color.rgb(1, 2, 3))

// Floating-point approximate equality
assertAlmostEquals(0.1 + 0.2, 0.3)
assertAlmostEquals(10.0, 10.05, 0.1)

// Inside a function body too
fn checkInside() {
    let .{ assertEquals } = std.testing
    assertEquals(Point.{ x: 5, y: 6 }, Point.{ x: 5, y: 6 })
}
checkInside()

if false {
    fail("never reached")
}
"#;
    run_single(src).expect("all std.testing assertions should pass");
}

#[test]
fn std_testing_works_in_project_compilation_with_user_modules() {
    let helper = ScriptSource {
        path: "helpers/math.hks".into(),
        namespace: None,
        source: r#"
global struct Boxed {
    value: Int,
}
global fn makeBox(v: Int) -> Boxed {
    Boxed.{ value: v }
}
"#
        .into(),
    };
    let test = ScriptSource {
        path: "sub/feature-test.hks".into(),
        namespace: None,
        source: r#"
let .{ assertEquals, assertNotEquals, assertTrue } = std.testing
let .{ Boxed, makeBox } = @root.helpers.math

assertTrue(true)
std.testing.assertEquals(makeBox(10), Boxed.{ value: 10 })
assertNotEquals(makeBox(10), Boxed.{ value: 11 })
"#
        .into(),
    };
    run_project(vec![helper, test], "sub/feature-test.hks")
        .expect("project compilation with std.testing and @root.helpers.math passes");
}

#[test]
fn std_testing_failure_diagnostics_and_track_caller() {
    let test = ScriptSource {
        path: "caller-test.hks".into(),
        namespace: None,
        source: r#"let .{ assertEquals } = std.testing
fn check() {
    assertEquals([1, 2], [1, 3], "list mismatch")
}
check()
"#
        .into(),
    };
    let err = run_project(vec![test], "caller-test.hks").expect_err("assertion must fail");
    let LinkedVmError::Vm(VmError::Panic {
        message, frames, ..
    }) = err
    else {
        panic!("expected panic, got: {err:?}");
    };
    assert!(
        message.contains("list mismatch")
            && message.contains("[1, 3]")
            && message.contains("[1, 2]"),
        "unexpected assertion message: {message}"
    );
    // `@:trackCaller` hides `std.testing.assertEquals` so the top frame is `check` in caller-test.hks!
    let top = frames.first().expect("stack trace has caller frame");
    assert!(
        top.function.ends_with("check"),
        "expected top frame to be `check` (skipping @:trackCaller std.testing.assertEquals), got: {}",
        top.location()
    );
}

#[test]
fn std_testing_all_failure_paths() {
    let cases = [
        ("let .{ fail } = std.testing\nfail(\"boom\")", "boom"),
        (
            "let .{ assertTrue } = std.testing\nassertTrue(false, \"must be true\")",
            "must be true",
        ),
        (
            "let .{ assertFalse } = std.testing\nassertFalse(true, \"must be false\")",
            "must be false",
        ),
        (
            "let .{ assertNotEquals } = std.testing\nassertNotEquals(5, 5)",
            "5",
        ),
        (
            "let .{ assertNull } = std.testing\nassertNull(42)",
            "expected null, got .some(42)",
        ),
        (
            "let .{ assertNotNull } = std.testing\nassertNotNull(null)",
            "expected non-null",
        ),
        (
            "let .{ assertAlmostEquals } = std.testing\nassertAlmostEquals(1.0, 2.0, 0.01)",
            "expected 2.0",
        ),
        (
            "let .{ assertAlmostEquals } = std.testing\nlet inf = 1e308 * 1e308\nlet nan = inf - inf\nassertAlmostEquals(nan, nan)",
            "NaN",
        ),
        (
            "let .{ assertAlmostEquals } = std.testing\nassertAlmostEquals(1.0, 1.0, -0.1)",
            "-0.1",
        ),
    ];
    for (src, expected_substr) in cases {
        let err = run_single(src).expect_err(&format!("expected failure for:\n{src}"));
        let VmError::Panic { message, .. } = err else {
            panic!("expected panic for `{src}`, got: {err:?}");
        };
        assert!(
            message.contains(expected_substr),
            "expected `{expected_substr}` in `{message}` for:\n{src}"
        );
    }
}

#[test]
fn user_code_cannot_call_testing_intrinsics_directly_and_can_shadow_std() {
    let manifest = empty_manifest();
    let bad_eq = parse_program("let x = intrinsics.testing.equals(1, 1)").unwrap();
    assert!(
        compile_with_manifest(&bad_eq, 1, &manifest).is_err(),
        "user code must not access intrinsics.testing.equals directly"
    );
    let bad_fmt = parse_program("let x = intrinsics.testing.format(1)").unwrap();
    assert!(
        compile_with_manifest(&bad_fmt, 1, &manifest).is_err(),
        "user code must not access intrinsics.testing.format directly"
    );
    // Local variable named `std` shadows the built-in namespace cleanly.
    run_single("let std = 123\nlet y = std + 1").expect("local `std` shadowing works");
}
