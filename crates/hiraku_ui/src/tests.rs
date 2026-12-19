use super::*;
use hiraku_script::{
    RenderOptions, ScriptSource, Value,
    native::{HksBindable, NativeError, NativeRegistry},
};

#[hiraku_script::hks_module(effect = effect)]
mod api {
    use super::*;
    #[hks]
    fn display(_context: &mut (), _value: HksBindable<String>) -> Result<(), NativeError> {
        Ok(())
    }
    #[hks(effect = query)]
    fn sample(_context: &mut ()) -> Result<i64, NativeError> {
        Ok(1)
    }
    #[hks(effect = event_handler)]
    fn stash_later(
        _context: &mut (),
        _label: String,
        _callback: hiraku_script::native::HksCallable,
    ) -> Result<(), NativeError> {
        Ok(())
    }
}

#[test]
fn if_expression_tracks_structural_reads_separately_from_properties_and_handlers() {
    let mut registry = NativeRegistry::<()>::new();
    api::register_hks(&mut registry).unwrap();
    let source = r#"
        global var mode = true
        global var first = "a"
        global var second = "b"
        global var property = true
        global var handler = false
        global fn main(close: Fn(Bool) -> Unit) {
            let label = if mode { first } else { second }
            display(if property { label } else { "-" })
            stashLater(label, if mode { { close(handler) } } else { { close(false) } })
        }
    "#;
    let document = UiDocument::compile_function(
        "menu.hks",
        Some("main"),
        vec![ScriptSource {
            path: "menu.hks".into(),
            namespace: None,
            source: source.into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    ).unwrap();
    for name in ["menu.mode", "menu.first", "menu.second"] {
        assert!(document.plan.structural_globals.contains(name), "{name}");
    }
    for name in ["menu.property", "menu.handler"] {
        assert!(document.plan.read_globals.contains(name), "{name}");
        assert!(!document.plan.structural_globals.contains(name), "{name}");
    }
    let sites = document.plan.sites.iter()
        .filter(|site| site.kind == RegionKind::Conditional)
        .map(|site| &source[site.span.range()])
        .collect::<Vec<_>>();
    assert_eq!(sites, [
        "if mode { first } else { second }",
        "if mode { { close(handler) } } else { { close(false) } }",
    ]);
}

#[test]
fn native_property_reads_are_explicit_and_unknown_hosts_remain_conservative() {
    use std::collections::{BTreeMap, BTreeSet};
    let mut registry = NativeRegistry::<()>::new();
    api::register_hks(&mut registry).expect("native samples");
    let document = UiDocument::compile(
        "alice.hks",
        vec![ScriptSource {
            path: "alice.hks".into(),
            namespace: None,
            source: "fn value() -> Int { sample() }".into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("sample property compiles");
    assert!(document.plan.native_calls.contains("sample"));
    let module = &document.program.modules[document.entry.0 as usize];
    let callable = Value::Function {
        module: Some(document.entry.0),
        symbol: module
            .execution_bytecode()
            .symbols
            .find("alice.value")
            .expect("getter"),
    };
    let inputs = BTreeMap::from([
        ("time".into(), Value::Int(1)),
        ("unrelated".into(), Value::Bool(false)),
    ]);
    let conservative =
        PropertyComputation::new(document.program.clone(), callable.clone(), inputs.clone());
    assert_eq!(
        conservative.dependencies,
        BTreeSet::from(["time".into(), "unrelated".into()])
    );
    let sample = registry
        .manifest()
        .resolve("sample")
        .expect("sample native");
    let declared = PropertyComputation::with_native_reads(
        document.program,
        callable,
        inputs,
        |builtin| (builtin == sample).then(|| BTreeSet::from(["time".into()])),
        std::iter::empty(),
    );
    assert_eq!(declared.dependencies, BTreeSet::from(["time".into()]));

    let mut registry = NativeRegistry::<i64>::new();
    let mutation = registry
        .register_fn(
            "increment",
            hiraku_script::NativeEffect::Effect,
            |counter: &mut i64| {
                *counter += 1;
                Ok(*counter)
            },
        )
        .expect("mutating native");
    registry
        .register_fn(
            "current",
            hiraku_script::NativeEffect::Query,
            |counter: &mut i64| Ok(*counter),
        )
        .expect("query native");
    registry
        .register_fn(
            "double",
            hiraku_script::NativeEffect::Pure,
            |_: &mut i64, value: i64| Ok(value * 2),
        )
        .expect("pure native");
    let document = UiDocument::compile(
        "counter.hks",
        vec![ScriptSource {
            path: "counter.hks".into(),
            namespace: None,
            source: "fn read() -> Int { double(current()) }\nfn write() -> Int { increment() }"
                .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("counter property fixtures compile");
    let getter = |name| Value::Function {
        module: Some(document.entry.0),
        symbol: document.program.modules[document.entry.0 as usize]
            .execution_bytecode()
            .symbols
            .find(&format!("counter.{name}"))
            .expect("property function"),
    };
    let read = PropertyComputation::new(document.program.clone(), getter("read"), BTreeMap::new());
    let write =
        PropertyComputation::new(document.program.clone(), getter("write"), BTreeMap::new());
    let mut counter = 7;
    assert_eq!(
        read.evaluate(&registry, &mut counter, 1000)
            .expect("read-only natives"),
        Value::Int(14)
    );
    assert!(matches!(
        write.evaluate(&registry, &mut counter, 1000),
        Err(PropertyError::DisallowedNativeEffect {
            builtin, effect: Some(hiraku_script::NativeEffect::Effect),
        }) if builtin == mutation
    ));
    assert_eq!(counter, 7, "effect must be rejected before native dispatch");
}

#[test]
fn function_entry_receives_arguments_classifies_modal_and_checks_unused_close() {
    let mut registry = NativeRegistry::<()>::new();
    api::register_hks(&mut registry).expect("query native");
    let manifest = registry.manifest();

    // 1. Function entry with props updates owned globals and tracks structural/library plans.
    let source = |path: &str, source: &str| ScriptSource {
        path: path.into(),
        namespace: None,
        source: source.into(),
    };
    let document = UiDocument::compile_function(
        "ui/named.hks",
        Some("main"),
        vec![
            source(
                "foundation.hks",
                "global struct Palette { label: String }\nglobal let palette = Palette.{ label: \"alice\" }",
            ),
            source(
                "presentation.hks",
                "global fn initial() -> String { @foundation.palette.label }",
            ),
            source(
                "unrelated.hks",
                "global var value = 1\nglobal fn read() -> Int { value }",
            ),
            source(
                "ui/widgets.hks",
                "global fn caption() -> Int { sample() }",
            ),
            source(
                "ui/named.hks",
                r#"
                let foundation = @root.foundation
                let .{ initial } = @root.presentation
                let widgets = @widgets
                global var label = initial()
                global var propOnly = 0
                global var handlerOnly = 0
                fn readTitle() -> String { initial() }
                fn propHelper() -> String { propOnly.toString() }
                fn handlerHelper() -> Int { let _ = handlerOnly; sample() }
                global fn main(name: String) {
                    label = foundation.palette.label + name
                    let _ = widgets.caption()
                    display(propHelper())
                    stashLater("x") { let _ = handlerHelper(); () }
                }
                "#,
            ),
        ],
        &manifest,
        RenderOptions::plain(),
    )
    .expect("function entry with @ modules compiles");
    assert_eq!(document.entry_mode, UiEntryMode::PropsOnly);
    assert_eq!(
        document.owned_globals,
        [
            "ui.named.handlerOnly".into(),
            "ui.named.label".into(),
            "ui.named.propOnly".into()
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(
        document.library_globals,
        ["foundation.palette".into()].into_iter().collect()
    );
    assert!(document.plan.structural_globals.contains("foundation.palette"));
    assert!(!document.plan.read_globals.contains("unrelated.value"));

    let mut initializer = document
        .initializer()
        .expect("initializer")
        .expect("function entry");
    let globals = compose(
        &mut initializer,
        &registry,
        &mut (),
        &Default::default(),
        &document.owned_globals,
        2_000,
        |_| {},
    )
    .expect("initialize imported constants before UI state");
    assert_eq!(globals["ui.named.label"], Value::String("alice".into()));

    let completed = initializer.initialized_modules().clone();
    let mut session_globals = initializer.current_globals().expect("initialized values");
    session_globals.retain(|name, _| document.library_globals.contains(name));
    session_globals.extend(globals);
    let mut invocation = document
        .invocation(vec![Value::String("bob".into())])
        .expect("entry");
    invocation.set_initialized_modules(completed);
    let globals = compose(
        &mut invocation,
        &registry,
        &mut (),
        &session_globals,
        &document.owned_globals,
        2_000,
        |_| {},
    )
    .expect("invoke with typed string prop");
    assert_eq!(globals["ui.named.label"], Value::String("alicebob".into()));

    // 2. Modal UI function using `close` compiles and classifies `result_is_unit` / `result_is_optional`.
    let modal_doc = UiDocument::compile_function(
        "ui/confirm.hks",
        Some("confirm"),
        vec![source(
            "ui/confirm.hks",
            r#"
            global fn confirm(msg: String, close: Fn(Bool) -> Unit) {
                stashLater(msg) { close(true) }
            }
            "#,
        )],
        &manifest,
        RenderOptions::plain(),
    )
    .expect("modal UI function with used close compiles");
    assert_eq!(
        modal_doc.entry_mode,
        UiEntryMode::ModalWithProps {
            close_takes_value: true,
            result_is_unit: false,
            result_is_optional: false,
        }
    );

    // 3. Modal UI function that ignores `close` (and never navigates away) is rejected!
    let err = UiDocument::compile_function(
        "ui/stuck.hks",
        Some("stuck"),
        vec![source(
            "ui/stuck.hks",
            r#"
            global fn stuck(close: Fn(String) -> Unit) {
                display("stuck forever")
            }
            "#,
        )],
        &manifest,
        RenderOptions::plain(),
    )
    .expect_err("modal ignoring close must fail");
    assert!(err.0.contains("never uses its `close` callback"), "{}", err.0);
}

#[test]
fn composition_cannot_write_host_owned_state() {
    let document = UiDocument::compile_function(
        "alice.hks",
        Some("main"),
        vec![ScriptSource {
            path: "alice.hks".into(),
            namespace: None,
            source: "global var label = \"alice\"\nglobal fn main() { label = \"bob\" }".into(),
        }],
        &NativeRegistry::<()>::new().manifest(),
        RenderOptions::plain(),
    )
    .expect("compile");
    let globals = [("alice.label".into(), Value::String("alice".into()))]
        .into_iter()
        .collect();
    let error = compose(
        &mut document.invocation(vec![]).expect("entry"),
        &NativeRegistry::<()>::new(),
        &mut (),
        &globals,
        &Default::default(),
        1_000,
        |_| {},
    )
    .expect_err("a mount cannot write globals it does not own");
    assert!(matches!(error, CompositionError::Vm(_)));
    assert_eq!(globals["alice.label"], Value::String("alice".into()));
}
