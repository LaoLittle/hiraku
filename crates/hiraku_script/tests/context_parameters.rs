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
        // Empty `@:context()`.
        (
            r#"
            @:context()
            fn bad() {}
            "#,
            "@:context requires at least one typed parameter",
        ),
        // Empty `@:context()` in function type annotation.
        (
            r#"
            let f: @:context() () -> Int = { 1 }
            "#,
            "@:context(...) in function type requires at least one context type",
        ),
        // Duplicate `@:context(...)` attributes on function type.
        (
            r#"
            struct A {}
            struct B {}
            let f: @:context(A) @:context(B) () -> Int = { 1 }
            "#,
            "duplicate `@:context(...)` on function type",
        ),
        // Duplicate context type inside `@:context(A, A) () -> Int`.
        (
            r#"
            struct Theme { name: String }
            fn take(f: @:context(Theme, Theme) () -> Int) {}
            "#,
            "duplicate context type",
        ),
        // `@:context(...)` in type position must be followed by a function type.
        (
            r#"
            struct Theme { name: String }
            let x: @:context(Theme) Int = 1
            "#,
            "must be followed by a function type",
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
struct Widget { id: String }
type Render = @:context(Theme) () -> String
type WidgetRender = @:context(Theme) Widget.(Int) -> String
@:context(theme: Theme)
fn greet(who: String) -> String {
    f\"{who}@{theme.name}\"
}
fn run(view: @:context(Theme) (String) -> String) -> String {
    withContext(Theme.{ name: \"dark\" }) {
        view(\"Alice\")
    }
}
let out = withContext(Theme.{ name: \"dark\" }) {
    greet(\"Alice\")
}
";
    let formatted = format_source(src, FormatOptions::default()).expect("format");
    assert_eq!(formatted, src);
    assert_eq!(parse_program(src).unwrap(), parse_program(&formatted).unwrap());
}

#[test]
fn first_class_context_callables_values_lambdas_receivers_and_struct_fields() {
    let out = run(r#"
struct Theme { name: String }
struct Widget { id: String }
struct Panel {
    view: @:context(Theme) (String) -> String,
}

@:context(theme: Theme)
fn label(text: String) -> String {
    f"{text}@{theme.name}"
}

fn makeLabeler() -> @:context(Theme) (String) -> String {
    label
}

// `context` stays completely free as a normal identifier.
struct context {
    context: Int,
}
fn context(context: Int) -> Int {
    context + 1
}
let ctxObj = context.{ context: context(40) }
observe(ctxObj.context)

let f = label
let typed: @:context(Theme) (String) -> String = label
let panel = Panel.{ view: label }
let fromFn = makeLabeler()
let ctxLambda: @:context(Theme) (String) -> String = { s -> label(f"lam:{s}") }
let ctxBlock: @:context(Theme) () -> String = { label("blk") }
let recvCtx: @:context(Theme) Widget.(Int) -> String = { n -> f"{self.id}:{n}@{label("ok")}" }

let w = Widget.{ id: "btn" }
withContext(Theme.{ name: "dark" }) {
    observe(f("a"))
    observe(typed("b"))
    observe(panel.view("c"))
    observe(fromFn("d"))
    observe(makeLabeler()("e"))
    observe(ctxLambda("f"))
    observe(ctxBlock())
    observe(w.recvCtx(7))
    observe(recvCtx(w, 8))
}
"#);
    assert_eq!(
        out,
        vec![
            Value::Int(41),
            Value::String("a@dark".into()),
            Value::String("b@dark".into()),
            Value::String("c@dark".into()),
            Value::String("d@dark".into()),
            Value::String("e@dark".into()),
            Value::String("lam:f@dark".into()),
            Value::String("blk@dark".into()),
            Value::String("btn:7@ok@dark".into()),
            Value::String("btn:8@ok@dark".into()),
        ]
    );
}

#[test]
fn first_class_context_callable_infers_generic_props_and_result_script_and_cross_module() {
    let registry = base_registry();
    let out = run_project(
        vec![
            ScriptSource {
                path: "modal_api.hks".into(),
                source: r#"
                global struct Modal<P, R> {
                    props: P,
                    fallback: R,
                }

                global struct UiNode {
                    text: String,
                }

                global fn openModal<P, R>(
                    component: @:context(Modal<P, R>) () -> UiNode,
                    props: P,
                    fallback: R,
                ) -> (String, R) {
                    let m: Modal<P, R> = Modal.{ props: props, fallback: fallback }
                    withContext(m) {
                        let node = component()
                        (node.text, m.fallback)
                    }
                }
                "#
                .into(),
                namespace: Some("modal_api".into()),
            },
            ScriptSource {
                path: "confirm.hks".into(),
                source: r#"
                let .{ Modal, UiNode } = @modal_api

                global enum Decision {
                    confirmed,
                    cancelled,
                }

                @:context(modal: Modal<String, Decision>)
                global fn view() -> UiNode {
                    UiNode.{ text: f"Confirm: {modal.props}" }
                }
                "#
                .into(),
                namespace: Some("confirm".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
                let .{ openModal } = @modal_api
                let .{ Decision, view } = @confirm

                // Both `P = String` and `R = Decision` are inferred directly from `view` / `@confirm.view`!
                let (rendered1, dec1) = openModal(@confirm.view, "Delete file?", .confirmed)
                let (rendered2, dec2) = openModal(view, "Quit app?", .cancelled)
                let typedDec1: Decision = dec1
                let typedDec2: Decision = dec2
                observe(rendered1)
                observe(typedDec1 == Decision.confirmed)
                observe(rendered2)
                observe(typedDec2 == Decision.cancelled)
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
            Value::String("Confirm: Delete file?".into()),
            Value::Bool(true),
            Value::String("Confirm: Quit app?".into()),
            Value::Bool(true),
        ]
    );
}

#[test]
fn first_class_context_callable_infers_p_and_r_on_native_open_modal() {
    let mut registry = base_registry();
    let ui_node_sym = registry.define_type("UiNode");
    let modal_sym = registry.define_type("modal.Modal");
    let p_sym = registry.define_type("P");
    let r_sym = registry.define_type("R");
    let ui_node_ty = ScriptType::Named(ui_node_sym);
    let p_ty = ScriptType::TypeParameter(p_sym);
    let r_ty = ScriptType::TypeParameter(r_sym);
    let modal_ty = ScriptType::Struct {
        name: modal_sym,
        arguments: vec![p_ty.clone(), r_ty.clone()],
        fields: std::collections::BTreeMap::from([("props".to_owned(), p_ty.clone())]),
        field_order: vec!["props".to_owned()],
    };
    let make_node = registry
        .register_raw_fn("makeNode", NativeEffect::Pure, move |_, call| {
            Ok(Value::Typed {
                type_id: ui_node_sym,
                value: Box::new(call.arguments[0].value.clone()),
            })
        })
        .unwrap();
    registry
        .set_signature(
            make_node,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::String],
                variadic: None,
                result: ui_node_ty.clone(),
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let open = registry
        .register_raw_fn("openNative", NativeEffect::Effect, |out: &mut Vec<Value>, call| {
            // Confirm props arrived cleanly and return a simulated Int result.
            out.push(call.arguments[1].value.clone());
            Ok(Value::Int(99))
        })
        .unwrap();
    registry
        .set_signature(
            open,
            FunctionSignature {
                receiver: None,
                parameters: vec![
                    ScriptType::Callable {
                        contexts: vec![modal_ty],
                        receiver: None,
                        parameters: Vec::new(),
                        result: Box::new(ui_node_ty),
                    },
                    p_ty,
                ],
                variadic: None,
                result: r_ty,
                auto_bounds: vec![
                    (p_sym, "Serialize".into()),
                    (r_sym, "Serialize".into()),
                ],
            },
        )
        .unwrap();

    let out = run_project(
        vec![
            ScriptSource {
                path: "modal.hks".into(),
                source: r#"
                global struct Modal<P, R> {
                    props: P,
                }
                @:context(modal: Modal<String, Int>)
                global fn view() -> UiNode {
                    makeNode(modal.props)
                }
                "#
                .into(),
                namespace: Some("modal".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
                let res: Int = openNative(@modal.view, "Hello")
                observe(res)
                "#
                .into(),
                namespace: None,
            },
        ],
        &registry,
    );
    assert_eq!(out, vec![Value::String("Hello".into()), Value::Int(99)]);
}

#[test]
fn first_class_context_callables_support_order_independent_coercion_and_generic_inference() {
    let out = run(r#"
struct Theme { name: String }
struct Locale { lang: String }
struct Modal<P, R> { props: P, out: R }

@:context(locale: Locale, theme: Theme)
fn formatBA(tag: String) -> String {
    f"{tag}:{theme.name}/{locale.lang}"
}

fn acceptAB(f: @:context(Theme, Locale) (String) -> String) -> String {
    withContext(Theme.{ name: "dark" }, Locale.{ lang: "ja" }) {
        f("call")
    }
}

fn returnAB() -> @:context(Theme, Locale) (String) -> String {
    formatBA
}

fn openThemed<P, R>(
    view: @:context(Modal<P, R>, Theme) () -> String,
    props: P,
    fallback: R,
) -> (String, R) {
    let m: Modal<P, R> = Modal.{ props: props, out: fallback }
    withContext(m, Theme.{ name: "solar" }) {
        (view(), m.out)
    }
}

@:context(theme: Theme, modal: Modal<String, Int>)
fn swappedModalView() -> String {
    f"{modal.props}@{theme.name}"
}

// Reordered assignment, parameter passing, return, and generic inference with swapped contexts.
let ab: @:context(Theme, Locale) (String) -> String = formatBA
withContext(Theme.{ name: "light" }, Locale.{ lang: "en" }) {
    observe(ab("let"))
    observe(returnAB()("ret"))
}
observe(acceptAB(formatBA))

let (rendered, result) = openThemed(swappedModalView, "Save?", 7)
observe(rendered)
observe(result)
"#);
    assert_eq!(
        out,
        vec![
            Value::String("let:light/en".into()),
            Value::String("ret:light/en".into()),
            Value::String("call:dark/ja".into()),
            Value::String("Save?@solar".into()),
            Value::Int(7),
        ]
    );
}

#[test]
fn first_class_context_callables_enforce_strict_soundness() {
    for (src, expected) in [
        // Context-bearing callable cannot coerce to plain callable `() -> String`.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let plain: () -> String = show
            "#,
            "expected",
        ),
        // Context-bearing callable cannot coerce to erased `Function`.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let erased: Function = show
            "#,
            "expected",
        ),
        // Context-bearing callable `@:context(Theme) () -> String` is distinct from `(Theme) -> String`.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let explicit: (Theme) -> String = show
            "#,
            "expected",
        ),
        // Plain callable cannot coerce to context-bearing callable.
        (
            r#"
            struct Theme { name: String }
            fn plain() -> String { "x" }
            let ctxFn: @:context(Theme) () -> String = plain
            "#,
            "expected",
        ),
        // Different context types do not coerce.
        (
            r#"
            struct Theme { name: String }
            struct Locale { lang: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let wrong: @:context(Locale) () -> String = show
            "#,
            "expected",
        ),
        // Different context arities do not coerce.
        (
            r#"
            struct Theme { name: String }
            struct Locale { lang: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let wrong: @:context(Theme, Locale) () -> String = show
            "#,
            "expected",
        ),
        // Container of differently ordered context callables cannot alias without element conversion.
        (
            r#"
            struct A {}
            struct B {}
            @:context(b: B, a: A)
            fn f() -> Int { 1 }
            let listBA: List<@:context(B, A) () -> Int> = [f]
            let listAB: List<@:context(A, B) () -> Int> = listBA
            "#,
            "expected",
        ),
        // Context-bearing callable does NOT auto-conform to `Callable<Args>`.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            fn invoke<F: Callable<()>>(f: F) {
                f()
            }
            invoke(show)
            "#,
            "does not satisfy protocol `Callable`",
        ),
        // Direct `.call(())` on a context-bearing callable is rejected.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let f = show
            f.call(())
            "#,
            "context-bearing callables do not implement `Callable.call`",
        ),
        // Calling a context-bearing callable value outside a matching context scope fails.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let f = show
            f()
            "#,
            "missing required context",
        ),
        // Calling a context-bearing callable value in an ambiguous context scope fails.
        (
            r#"
            struct Theme { name: String }
            @:context(t: Theme)
            fn show() -> String { t.name }
            let f = show
            withContext(Theme.{ name: "a" }, Theme.{ name: "b" }) {
                f()
            }
            "#,
            "ambiguous context",
        ),
    ] {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "for `{src}`, expected `{expected}`, got: {errs:?}"
        );
    }
}
