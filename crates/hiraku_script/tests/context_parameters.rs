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

fn run_project(sources: Vec<ScriptSource>, registry: &NativeRegistry<Vec<Value>>) -> Vec<Value> {
    let project = compile_project(sources, &registry.manifest())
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

fn run(text: &str) -> Vec<Value> {
    let registry = base_registry();
    run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: text.into(),
            namespace: None,
        }],
        &registry,
    )
}

fn errors(text: &str) -> Vec<String> {
    compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: text.into(),
            namespace: None,
        }],
        &base_registry().manifest(),
    )
    .expect_err("expected compile error")
    .into_iter()
    .map(|e| e.error.message)
    .collect()
}

#[test]
fn context_parameters_order_independent_propagation_shadowing_and_override() {
    let out = run(r#"
struct Theme { name: String }
struct Locale { lang: String }

@:context(theme: Theme, locale: Locale)
fn formatLabel(text: String) -> String {
    f"[{theme.name}/{locale.lang}] {text}"
}

// Reversed order in `@:context(...)` still resolves cleanly by type.
@:context(loc: Locale, th: Theme)
fn panel(title: String) -> String {
    formatLabel(title)
}

let dark = Theme.{ name: "dark" }
let light = Theme.{ name: "light" }
let en = Locale.{ lang: "en" }
let ja = Locale.{ lang: "ja" }

let res = withContext(dark) {
    withContext(en) {
        observe(panel("Settings"))
        // Inner `withContext` of same type shadows outer scope.
        withContext(light) {
            observe(formatLabel("Nested"))
        }
        // Explicit named override at call site.
        observe(formatLabel("Override", locale: ja))
        observe(formatLabel("Both", theme: light, locale: ja))
        // `withContext` returns its tail value.
        withContext(ja) {
            panel("ReturnVal")
        }
    }
}
observe(res)

// Multi-argument `withContext(a, b) { ... }` provides multiple distinct types in one frame.
withContext(light, ja) {
    observe(formatLabel("Multi"))
}
"#);
    assert_eq!(
        out,
        vec![
            Value::String("[dark/en] Settings".into()),
            Value::String("[light/en] Nested".into()),
            Value::String("[dark/ja] Override".into()),
            Value::String("[light/ja] Both".into()),
            Value::String("[dark/ja] ReturnVal".into()),
            Value::String("[light/ja] Multi".into()),
        ]
    );
}

#[test]
fn context_parameters_on_extend_methods_cross_module_and_closures() {
    let registry = base_registry();
    let out = run_project(
        vec![
            ScriptSource {
                path: "ui_kit.hks".into(),
                source: r#"
                global struct Theme { accent: String }
                global struct Widget { id: String }

                @:context(theme: Theme)
                global fn badge(label: String, prefix: String = "*") -> String {
                    f"{prefix}{label}@{theme.accent}"
                }

                extend Widget {
                    @:context(theme: Theme)
                    global fn render(self, suffix: String = "") -> String {
                        f"{self.id}({theme.accent}){suffix}"
                    }
                }
                "#
                .into(),
                namespace: Some("ui_kit".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
                let .{ Theme, Widget, badge } = @ui_kit
                let w = Widget.{ id: "btn1" }
                let blue = Theme.{ accent: "blue" }
                let red = Theme.{ accent: "red" }

                withContext(blue) {
                    observe(badge("Save"))
                    observe(badge("Save", prefix: "!"))
                    observe(badge("Save", theme: red))
                    observe(w.render())
                    observe(w.render(suffix: "!", theme: red))

                    // Closure inside `withContext` captures the implicit context binding.
                    let deferred = { badge("Lazy") }
                    observe(deferred())
                }

                // `return` inside `withContext` returns from the enclosing function (inline block).
                fn earlyExit(flag: Bool, theme: Theme) -> String {
                    withContext(theme) {
                        if flag {
                            return badge("Early")
                        }
                        badge("Late")
                    }
                }
                observe(earlyExit(true, blue))
                observe(earlyExit(false, blue))
                "#
                .into(),
                namespace: None,
            },
        ],
        &registry,
    );
    assert_eq!(
        out,
        vec![
            Value::String("*Save@blue".into()),
            Value::String("!Save@blue".into()),
            Value::String("*Save@red".into()),
            Value::String("btn1(blue)".into()),
            Value::String("btn1(red)!".into()),
            Value::String("*Lazy@blue".into()),
            Value::String("*Early@blue".into()),
            Value::String("*Late@blue".into()),
        ]
    );
}

#[test]
fn context_parameters_report_duplicate_missing_ambiguous_and_invalid_usages() {
    for (src, expected) in [
        // Missing required context at call site.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            show()
            "#,
            "missing required context",
        ),
        // Duplicate type in `@:context(...)` declaration.
        (
            r#"
            struct Theme { name: String }
            @:context(a: Theme, b: Theme)
            fn bad() -> String { a.name }
            "#,
            "duplicate context parameter type",
        ),
        // Ambiguous context in same scope frame.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            withContext(Theme.{ name: "a" }, Theme.{ name: "b" }) {
                show()
            }
            "#,
            "ambiguous context",
        ),
        // Taking `@:context` function as a bare first-class value (v1 guardrail).
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let f = show
            "#,
            "a `@:context` function must be called directly",
        ),
        // Empty `@:context()`.
        (
            r#"
            @:context()
            fn bad() {}
            "#,
            "@:context requires at least one typed parameter",
        ),
        // `@:context` on non-callable target (struct).
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            struct Bad { x: Int }
            "#,
            "@:context applies only to functions and methods",
        ),
    ] {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "for `{src}`, expected `{expected}`, got: {errs:?}"
        );
    }
}

#[test]
fn formatter_preserves_context_attributes_and_with_context_blocks() {
    let src = "\
struct Theme { name: String }
@:context(theme: Theme)
fn greet(who: String) -> String {
    f\"{who}@{theme.name}\"
}
let out = withContext(Theme.{ name: \"dark\" }) {
    greet(\"Alice\")
}
";
    let formatted = format_source(src, FormatOptions::default()).expect("format");
    assert_eq!(formatted, src);
    assert_eq!(parse_program(src).unwrap(), parse_program(&formatted).unwrap());
}
