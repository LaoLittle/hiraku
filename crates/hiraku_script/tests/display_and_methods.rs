//! Tests for the nominal `Display` protocol, typed string interpolation,
//! `#env` text-template captures, and rejecting uncalled instance methods.

use hiraku_script::{
    BuiltinId, BuiltinManifest, FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect,
    ScriptSource, ScriptType, TextTemplate, Value, Vm, VmError, VmEvent, compile_project,
    compile_with_manifest, native::NativeRegistry, parse_program, runtime::TemplateValue,
};

fn compile_single_errors(source: &str) -> Vec<String> {
    let program = parse_program(source).expect("test source parses");
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    compile_with_manifest(&program, 1, &manifest)
        .expect_err("expected compile error")
        .into_iter()
        .map(|err| err.message)
        .collect()
}

fn run_single(source: &str) -> Result<(), VmError> {
    let program = parse_program(source).expect("test source parses");
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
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

fn run_template_project(source_text: &str) -> Vec<TemplateValue> {
    let mut registry = NativeRegistry::<Vec<TemplateValue>>::new();
    registry
        .register_fn(
            "narrate",
            NativeEffect::Effect,
            |output: &mut Vec<TemplateValue>, text: TextTemplate| {
                output.push(text.0);
                Ok(())
            },
        )
        .unwrap();
    let project = compile_project(
        vec![ScriptSource {
            path: "story.hks".into(),
            namespace: None,
            source: source_text.into(),
        }],
        &registry.manifest(),
    )
    .expect("template project compiles");
    let mut vm = LinkedVm::new(project.program, project.paths["story.hks"]).expect("vm");
    let mut output = Vec::new();
    loop {
        match vm.step().expect("step") {
            Some(LinkedVmEvent::Call(call)) => {
                let value = registry.call(&mut output, &call).expect("native call");
                vm.resume(value).expect("resume");
            }
            Some(LinkedVmEvent::Completed(_)) => return output,
            _ => {}
        }
    }
}

#[test]
fn display_protocol_interpolation_works_for_builtins_custom_types_generics_and_unions() {
    run_single(
        r#"
let .{ assertEquals } = std.testing

struct Tag { name: String }
extend Tag: Display {
    fn toString(self) -> String { f"<{self.name}>" }
}

fn show<T: Display>(value: T) -> String { f"[{value}]" }

let dt = DateTime.fromParts(2027, 1, 2, 17, 15, 35, 480)!
let t = Tag.{ name: "hero" }
assertEquals(show(7), "[7]")
assertEquals(show(dt), "[2027-01-02T17:15:35+08:00]")
assertEquals(show(t), "[<hero>]")

let u1: Int | Tag = 3
let u2: Int | Tag = t
assertEquals(f"{u1}/{u2}", "3/<hero>")
"#,
    )
    .expect("Display interpolation succeeds");
}

#[test]
fn display_interpolation_rejects_non_conforming_types_with_actionable_diagnostics() {
    for (src, expected_substrings) in [
        (
            "let x: Int? = 1\nlet s = f\"{x}\"",
            &["does not conform to `Display`", "unwrap the optional"][..],
        ),
        (
            "fn f(v: Any) -> String { f\"{v}\" }",
            &["does not conform to `Display`", "cast `Any` explicitly"][..],
        ),
        (
            "fn f<T>(x: T) -> String { f\"{x}\" }",
            &["does not conform to `Display`", "<T: Display>"][..],
        ),
        (
            "fn inc(x: Int) -> Int { x + 1 }\nlet s = f\"{inc}\"",
            &["does not conform to `Display`", "call the function first"][..],
        ),
        (
            "struct Plain { x: Int }\nextend Plain { fn toString(self) -> String { \"ok\" } }\nlet s = f\"{Plain.{ x: 1 }}\"",
            &["does not conform to `Display`"][..],
        ),
        (
            "let xs: List<Int> = [1]\nlet s = f\"{xs}\"",
            &["does not conform to `Display`"][..],
        ),
        (
            "let m: Map<String, Int> = .{ a: 1 }\nlet s = f\"{m}\"",
            &["does not conform to `Display`"][..],
        ),
    ] {
        let errs = compile_single_errors(src);
        for sub in expected_substrings {
            assert!(
                errs.iter().any(|e| e.contains(sub)),
                "for `{src}`, expected `{sub}` in {errs:?}"
            );
        }
    }
}

#[test]
fn text_template_env_captures_support_display_types_and_reject_non_display() {
    let output = run_template_project(
        r##"
struct Badge { label: String }
extend Badge: Display {
    fn toString(self) -> String { f"[{self.label}]" }
}
global let stamp = DateTime.fromParts(2027, 1, 2, 17, 15, 35, 480)!
global let badge = Badge.{ label: "Ace" }
global let wait = 250ms
narrate("At #env.stamp for #env.badge (#env.wait)")
"##,
    );
    assert_eq!(output.len(), 1);
    assert_eq!(
        output[0].captures.get("stamp"),
        Some(&Value::String("2027-01-02T17:15:35+08:00".into()))
    );
    assert_eq!(
        output[0].captures.get("badge"),
        Some(&Value::String("[Ace]".into()))
    );
    assert_eq!(
        output[0].captures.get("wait"),
        Some(&Value::String("250ms".into()))
    );

    // Non-Display `#env` captures (including `T?`) are rejected at compile time.
    let mut registry = NativeRegistry::<Vec<TemplateValue>>::new();
    registry
        .register_fn(
            "narrate",
            NativeEffect::Effect,
            |_: &mut Vec<TemplateValue>, _: TextTemplate| Ok(()),
        )
        .unwrap();
    for bad in [
        "global let maybe: Int? = 1\nnarrate(\"v=#env.maybe\")",
        "struct Raw { x: Int }\nglobal let raw = Raw.{ x: 1 }\nnarrate(\"v=#env.raw\")",
    ] {
        let errs = compile_project(
            vec![ScriptSource {
                path: "story.hks".into(),
                namespace: None,
                source: bad.into(),
            }],
            &registry.manifest(),
        )
        .expect_err("non-Display #env capture must fail");
        assert!(
            errs.iter()
                .any(|e| e.error.message.contains("does not conform to `Display`")),
            "{bad}: {errs:?}"
        );
    }
}

#[test]
fn uncalled_instance_methods_and_unknown_fields_are_compile_errors() {
    for (src, expected) in [
        (
            "let dt = DateTime.fromUnixMillis(0)\nlet u = dt.toUtc",
            "`toUtc` is a method of `DateTime`; call it as `dt.toUtc()`",
        ),
        (
            "let dt: DateTime? = DateTime.fromUnixMillis(0)\nlet u = dt?.toUtc",
            "`toUtc` is a method of `DateTime`; call it as `dt?.toUtc()`",
        ),
        (
            "let s = \"hi\"\nlet f = s.contains",
            "`contains` is a method of `String`; call it as `s.contains()`",
        ),
        (
            "let n = 1\nlet f = n.toString",
            "`toString` is a method of `Int`; call it as `n.toString()`",
        ),
        (
            "let dt = DateTime.fromUnixMillis(0)\nlet x = dt.nonexistent",
            "type `DateTime` has no field or property `nonexistent`",
        ),
        (
            "let x = 42.foo",
            "type `Int` has no field or property `foo`",
        ),
        (
            "let r = .{ a: 1 }\nlet b = r.missing",
            "has no field or property `missing`",
        ),
        (
            "struct Box { v: Int }\nlet b = Box.{ v: 1 }\nlet z = b.nope",
            "has no field or property `nope`",
        ),
        (
            "enum Mode { on, off }\nlet m = Mode.on\nlet z = m.nope",
            "has no field or property `nope`",
        ),
        (
            "struct Box { v: Int }\nlet b = Box.{ v: 1 }\nb.nope = 2",
            "has no field or property `nope`",
        ),
    ] {
        let errs = compile_single_errors(src);
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "for `{src}`, expected `{expected}`, got {errs:?}"
        );
    }

    // Native receiver method without call must also error cleanly.
    let mut registry = NativeRegistry::<()>::new();
    let handle_sym = registry.define_type("Widget");
    let make_id = registry
        .register_raw_fn("makeWidget", NativeEffect::Pure, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            make_id,
            FunctionSignature {
                receiver: None,
                parameters: Vec::new(),
                variadic: None,
                result: ScriptType::Named(handle_sym),
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let ping_id = registry
        .register_selector_raw_fn("Widget", "ping", NativeEffect::Pure, |_, _| {
            Ok(Value::Int(1))
        })
        .unwrap();
    registry
        .set_signature(
            ping_id,
            FunctionSignature {
                receiver: Some(ScriptType::Named(handle_sym)),
                parameters: Vec::new(),
                variadic: None,
                result: ScriptType::Int,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let errs = compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: "let w = makeWidget()\nlet p = w.ping".into(),
        }],
        &registry.manifest(),
    )
    .expect_err("uncalled native receiver method must fail");
    assert!(
        errs.iter()
            .any(|e| e.error.message.contains("`ping` is a method of `Widget`; call it as `w.ping()`")),
        "{errs:?}"
    );
}
