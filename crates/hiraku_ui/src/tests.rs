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

#[derive(Clone, Debug, PartialEq)]
enum TestDim {
    Int(i64),
    Float(f64),
    Keyword(String),
}

impl hiraku_script::native::HksScriptType for TestDim {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> hiraku_script::ScriptType {
        hiraku_script::ScriptType::Union(vec![
            hiraku_script::ScriptType::Int,
            hiraku_script::ScriptType::Float,
            hiraku_script::ScriptType::String,
        ])
    }
}

impl hiraku_script::native::FromHksValue for TestDim {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Int(i) => Ok(Self::Int(*i)),
            Value::Number(f) => Ok(Self::Float(*f)),
            Value::String(s) => Ok(Self::Keyword(s.clone())),
            other => Err(NativeError::message(format!(
                "expected TestDim, got {other:?}"
            ))),
        }
    }
}

#[derive(Clone, Debug)]
struct TestNode(u32);

impl hiraku_script::native::HksScriptType for TestNode {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> hiraku_script::ScriptType {
        hiraku_script::ScriptType::Named(registry.define_type("TestNode"))
    }
}

impl hiraku_script::native::FromHksValue for TestNode {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Int(id) => Ok(Self(*id as u32)),
            other => Err(NativeError::message(format!(
                "expected TestNode, got {other:?}"
            ))),
        }
    }
}

impl hiraku_script::native::IntoHksValue for TestNode {
    fn into_hks_value(self) -> Value {
        Value::Int(self.0 as i64)
    }
}

#[derive(Default)]
struct LayoutCalls {
    widths: Vec<HksBindable<TestDim>>,
    sizes: Vec<(Option<HksBindable<TestDim>>, Option<HksBindable<TestDim>>)>,
    bindable_optionals: Vec<HksBindable<Option<TestDim>>>,
    nested_optionals: Vec<Option<Option<HksBindable<TestDim>>>>,
    opt_bindable_optionals: Vec<Option<HksBindable<Option<TestDim>>>>,
}

#[hiraku_script::hks_module(effect = pure)]
mod layout_api {
    use super::*;

    #[hks]
    fn box_node(_ctx: &mut LayoutCalls) -> Result<TestNode, NativeError> {
        Ok(TestNode(1))
    }

    #[hks(name = "width", receiver)]
    fn width(
        ctx: &mut LayoutCalls,
        node: TestNode,
        value: HksBindable<TestDim>,
    ) -> Result<TestNode, NativeError> {
        ctx.widths.push(value);
        Ok(node)
    }

    #[hks(name = "size", receiver)]
    fn size(
        ctx: &mut LayoutCalls,
        node: TestNode,
        width: Option<HksBindable<TestDim>>,
        height: Option<HksBindable<TestDim>>,
    ) -> Result<TestNode, NativeError> {
        ctx.sizes.push((width, height));
        Ok(node)
    }

    #[hks(name = "reactiveOptionalWidth", receiver)]
    fn reactive_optional_width(
        ctx: &mut LayoutCalls,
        node: TestNode,
        value: HksBindable<Option<TestDim>>,
    ) -> Result<TestNode, NativeError> {
        ctx.bindable_optionals.push(value);
        Ok(node)
    }

    #[hks(name = "nestedOptionalWidth", receiver)]
    fn nested_optional_width(
        ctx: &mut LayoutCalls,
        node: TestNode,
        value: Option<Option<HksBindable<TestDim>>>,
    ) -> Result<TestNode, NativeError> {
        ctx.nested_optionals.push(value);
        Ok(node)
    }

    #[hks(name = "optBindableOptWidth", receiver)]
    fn opt_bindable_opt_width(
        ctx: &mut LayoutCalls,
        node: TestNode,
        value: Option<HksBindable<Option<TestDim>>>,
    ) -> Result<TestNode, NativeError> {
        ctx.opt_bindable_optionals.push(value);
        Ok(node)
    }
}

#[test]
fn optional_bindable_union_parameters_lift_identically_for_positional_and_labeled_calls() {
    use std::collections::BTreeMap;

    let mut registry = NativeRegistry::<LayoutCalls>::new();
    layout_api::register_hks(&mut registry).unwrap();

    let source = r#"
        global var w = 320
        global var h = 64.5
        global var kw = "fit"
        global var manual = 128
        global fn main() {
            // Single-arg required HksBindable<Dim>
            let _ = boxNode().width(w)
            // Multi-arg positional Option<HksBindable<Dim>>
            let _ = boxNode().size(w, h)
            // Labeled height-only (omitted width -> None)
            let _ = boxNode().size(height: kw)
            // Mixed static literal + reactive labeled arg
            let _ = boxNode().size(width: 200, height: h)
            // Explicit null + explicit user closure (must NOT double-lift!)
            let _ = boxNode().size(width: null, height: { manual + 1 })
        }
    "#;

    let document = UiDocument::compile_function(
        "layout.hks",
        Some("main"),
        vec![ScriptSource {
            path: "layout.hks".into(),
            namespace: None,
            source: source.into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("layout script compiles");

    // Reactive property globals must stay out of structural_globals!
    for name in ["layout.w", "layout.h", "layout.kw"] {
        assert!(
            document.plan.read_globals.contains(name),
            "expected {name} in read_globals: {:?}",
            document.plan.read_globals
        );
        assert!(
            !document.plan.structural_globals.contains(name),
            "{name} must be lifted out of structural_globals: {:?}",
            document.plan.structural_globals
        );
    }

    // 5 dynamic property args lifted:
    // width(w), size(w, h) x2, size(height: kw), size(width: 200, height: h)
    // (static `200`, omitted/explicit `null`, and explicit `{ manual + 1 }` are NOT lifted).
    let property_sites: Vec<&str> = document
        .plan
        .sites
        .iter()
        .filter(|site| site.kind == RegionKind::Property)
        .map(|site| &source[site.span.range()])
        .collect();
    assert_eq!(property_sites.len(), 5, "sites: {property_sites:?}");

    // Execute end-to-end and verify lifted getters return unwrapped TestDim values!
    let globals = BTreeMap::from([
        ("layout.w".into(), Value::Int(320)),
        ("layout.h".into(), Value::Number(64.5)),
        ("layout.kw".into(), Value::String("fit".into())),
        ("layout.manual".into(), Value::Int(128)),
    ]);
    let mut host = LayoutCalls::default();
    compose(
        &mut document.invocation(vec![]).expect("entry"),
        &registry,
        &mut host,
        &globals,
        &Default::default(),
        10_000,
        |_| {},
    )
    .expect("composition succeeds");

    let eval = |bindable: &HksBindable<TestDim>, globals: &BTreeMap<String, Value>| -> TestDim {
        match bindable {
            HksBindable::Value(v) => v.clone(),
            HksBindable::Binding(b) => {
                let comp = PropertyComputation::new(
                    document.program.clone(),
                    b.getter().value().clone(),
                    globals.clone(),
                );
                let mut scratch = LayoutCalls::default();
                let raw = comp
                    .evaluate(&registry, &mut scratch, 10_000)
                    .expect("evaluate lifted getter");
                <TestDim as hiraku_script::native::FromHksValue>::from_hks_value(&raw)
                    .expect("getter must return raw TestDim, not Optional(Some(TestDim))")
            }
        }
    };

    // 1. `.width(w)` -> lifted Binding evaluating to TestDim::Int(320)
    assert_eq!(host.widths.len(), 1);
    assert!(matches!(host.widths[0], HksBindable::Binding(_)));
    assert_eq!(eval(&host.widths[0], &globals), TestDim::Int(320));

    // 2. `.size(...)` calls
    assert_eq!(host.sizes.len(), 4);

    // Call 0: `.size(w, h)` -> both lifted Bindings
    let (w0, h0) = &host.sizes[0];
    assert!(matches!(w0, Some(HksBindable::Binding(_))));
    assert!(matches!(h0, Some(HksBindable::Binding(_))));
    assert_eq!(eval(w0.as_ref().unwrap(), &globals), TestDim::Int(320));
    assert_eq!(eval(h0.as_ref().unwrap(), &globals), TestDim::Float(64.5));

    // Call 1: `.size(height: kw)` -> width None, height lifted Binding
    let (w1, h1) = &host.sizes[1];
    assert!(w1.is_none());
    assert!(matches!(h1, Some(HksBindable::Binding(_))));
    assert_eq!(
        eval(h1.as_ref().unwrap(), &globals),
        TestDim::Keyword("fit".into())
    );

    // Call 2: `.size(width: 200, height: h)` -> width static Value, height lifted Binding
    let (w2, h2) = &host.sizes[2];
    assert!(matches!(w2, Some(HksBindable::Value(TestDim::Int(200)))));
    assert!(matches!(h2, Some(HksBindable::Binding(_))));
    assert_eq!(eval(h2.as_ref().unwrap(), &globals), TestDim::Float(64.5));

    // Call 3: `.size(width: null, height: { manual + 1 })` -> width None, height user Binding (not double-wrapped)
    let (w3, h3) = &host.sizes[3];
    assert!(w3.is_none());
    assert!(matches!(h3, Some(HksBindable::Binding(_))));
    assert_eq!(eval(h3.as_ref().unwrap(), &globals), TestDim::Int(129));

    // Reactivity check: updating `layout.w` updates the lifted `.size` getter without recomposing!
    let mut updated_globals = globals.clone();
    updated_globals.insert("layout.w".into(), Value::Int(640));
    assert_eq!(
        eval(w0.as_ref().unwrap(), &updated_globals),
        TestDim::Int(640)
    );
}

#[test]
fn optional_expressions_preserve_absence_and_lift_only_valid_payloads() {
    use std::collections::BTreeMap;

    let mut registry = NativeRegistry::<LayoutCalls>::new();
    layout_api::register_hks(&mut registry).unwrap();

    let source = r#"
        global var flag = true
        global var reactiveW = 320
        global var callBase = 480
        global var maybeGlobal: Int? = null
        global var manual = 128

        fn maybeWidth(present: Bool) -> Int? {
            if present { callBase } else { null }
        }

        global fn main() {
            let absent: Int? = null
            let present: Int? = 320
            let cbPresent: (() -> Int)? = { manual + 1 }
            let cbAbsent: (() -> Int)? = null
            let nestedNone: Optional<Optional<Int>> = null
            let nestedSomeNone: Optional<Optional<Int>> = .some(null)
            let nestedSomeVal: Optional<Optional<Int>> = .some(.some(320))

            // 0: optional local holding null -> None
            let _ = boxNode().size(width: absent)
            // 1: optional local holding 320 -> Some(TestDim::Int(320)), never () -> Int?
            let _ = boxNode().size(width: present)
            // 2: optional-returning call -> None and Some(480)
            let _ = boxNode().size(width: maybeWidth(false), height: maybeWidth(true))
            // 3: conditional with non-optional present branch -> reactive Binding when flag == true, None when false
            let _ = boxNode().size(
                width: if flag { reactiveW } else { null },
                height: if !flag { reactiveW } else { null },
            )
            // 4: conditional over already-optional locals
            let _ = boxNode().size(
                width: if flag { present } else { absent },
                height: if !flag { present } else { absent },
            )
            // 5: Elvis producing non-optional Int -> lifted reactive Binding
            let _ = boxNode().size(width: absent ?: reactiveW)
            // 6: optional user callables -> preserve None and Some(Binding)
            let _ = boxNode().size(width: cbAbsent, height: cbPresent)

            // HksBindable<Option<TestDim>>: inner callable arm accepts Option<TestDim>, so lift directly!
            let _ = boxNode().reactiveOptionalWidth(maybeGlobal)

            // Nested optionals: Option<Option<HksBindable<TestDim>>>
            let _ = boxNode().nestedOptionalWidth(nestedNone)
            let _ = boxNode().nestedOptionalWidth(nestedSomeNone)
            let _ = boxNode().nestedOptionalWidth(nestedSomeVal)
            let _ = boxNode().nestedOptionalWidth(.some(reactiveW))

            // Nested optionals: Option<HksBindable<Option<TestDim>>>
            let _ = boxNode().optBindableOptWidth(absent)
            let _ = boxNode().optBindableOptWidth(nestedSomeNone)
            let _ = boxNode().optBindableOptWidth(nestedSomeVal)
            let _ = boxNode().optBindableOptWidth(.some(maybeGlobal))
        }
    "#;

    let document = UiDocument::compile_function(
        "opt_layout.hks",
        Some("main"),
        vec![ScriptSource {
            path: "opt_layout.hks".into(),
            namespace: None,
            source: source.into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("optional layout script compiles");

    // `flag` and `callBase` decide structural presence; `reactiveW` and `maybeGlobal` are lifted reactively!
    assert!(
        document.plan.structural_globals.contains("opt_layout.flag"),
        "flag must be structural: {:?}",
        document.plan.structural_globals
    );
    assert!(
        document
            .plan
            .structural_globals
            .contains("opt_layout.callBase"),
        "callBase read in optional-returning call must be structural: {:?}",
        document.plan.structural_globals
    );
    assert!(
        document.plan.read_globals.contains("opt_layout.reactiveW")
            && !document
                .plan
                .structural_globals
                .contains("opt_layout.reactiveW"),
        "reactiveW must be lifted out of structural_globals: read={:?} structural={:?}",
        document.plan.read_globals,
        document.plan.structural_globals
    );
    assert!(
        document
            .plan
            .read_globals
            .contains("opt_layout.maybeGlobal")
            && !document
                .plan
                .structural_globals
                .contains("opt_layout.maybeGlobal"),
        "maybeGlobal must be lifted out of structural_globals: read={:?} structural={:?}",
        document.plan.read_globals,
        document.plan.structural_globals
    );

    let globals = BTreeMap::from([
        ("opt_layout.flag".into(), Value::Bool(true)),
        ("opt_layout.reactiveW".into(), Value::Int(320)),
        ("opt_layout.callBase".into(), Value::Int(480)),
        ("opt_layout.maybeGlobal".into(), Value::Optional(None)),
        ("opt_layout.manual".into(), Value::Int(128)),
    ]);
    let mut host = LayoutCalls::default();
    compose(
        &mut document.invocation(vec![]).expect("entry"),
        &registry,
        &mut host,
        &globals,
        &Default::default(),
        20_000,
        |_| {},
    )
    .expect("composition succeeds");

    let eval_dim = |bindable: &HksBindable<TestDim>, globals: &BTreeMap<String, Value>| -> TestDim {
        match bindable {
            HksBindable::Value(v) => v.clone(),
            HksBindable::Binding(b) => {
                let comp = PropertyComputation::new(
                    document.program.clone(),
                    b.getter().value().clone(),
                    globals.clone(),
                );
                let mut scratch = LayoutCalls::default();
                let raw = comp
                    .evaluate(&registry, &mut scratch, 10_000)
                    .expect("evaluate lifted getter");
                <TestDim as hiraku_script::native::FromHksValue>::from_hks_value(&raw)
                    .expect("getter must return raw TestDim, not Optional")
            }
        }
    };

    let eval_opt_dim =
        |bindable: &HksBindable<Option<TestDim>>,
         globals: &BTreeMap<String, Value>|
         -> Option<TestDim> {
            match bindable {
                HksBindable::Value(v) => v.clone(),
                HksBindable::Binding(b) => {
                    let comp = PropertyComputation::new(
                        document.program.clone(),
                        b.getter().value().clone(),
                        globals.clone(),
                    );
                    let mut scratch = LayoutCalls::default();
                    let raw = comp
                        .evaluate(&registry, &mut scratch, 10_000)
                        .expect("evaluate lifted optional getter");
                    <Option<TestDim> as hiraku_script::native::FromHksValue>::from_hks_value(&raw)
                        .expect("getter must return Option<TestDim>")
                }
            }
        };

    assert_eq!(host.sizes.len(), 7);
    // 0: let absent: Int? = null -> None
    assert!(host.sizes[0].0.is_none());
    // 1: let present: Int? = 320 -> Some(320)
    assert_eq!(
        eval_dim(host.sizes[1].0.as_ref().expect("present width"), &globals),
        TestDim::Int(320)
    );
    // 2: maybeWidth(false) -> None, maybeWidth(true) -> Some(480)
    assert!(host.sizes[2].0.is_none());
    assert_eq!(
        eval_dim(host.sizes[2].1.as_ref().expect("call height"), &globals),
        TestDim::Int(480)
    );
    // 3: conditional `if flag { reactiveW } else { null }` -> reactive Binding; false branch -> None
    assert!(matches!(host.sizes[3].0, Some(HksBindable::Binding(_))));
    assert_eq!(
        eval_dim(host.sizes[3].0.as_ref().unwrap(), &globals),
        TestDim::Int(320)
    );
    assert!(host.sizes[3].1.is_none());
    // Updating reactiveW updates the conditional binding without recomposing!
    let mut updated = globals.clone();
    updated.insert("opt_layout.reactiveW".into(), Value::Int(640));
    assert_eq!(
        eval_dim(host.sizes[3].0.as_ref().unwrap(), &updated),
        TestDim::Int(640)
    );
    // 4: conditional over optional locals
    assert_eq!(
        eval_dim(host.sizes[4].0.as_ref().expect("cond present"), &globals),
        TestDim::Int(320)
    );
    assert!(host.sizes[4].1.is_none());
    // 5: Elvis `absent ?: reactiveW` -> lifted reactive Binding
    assert!(matches!(host.sizes[5].0, Some(HksBindable::Binding(_))));
    assert_eq!(
        eval_dim(host.sizes[5].0.as_ref().unwrap(), &updated),
        TestDim::Int(640)
    );
    // 6: optional user callables
    assert!(host.sizes[6].0.is_none());
    assert!(matches!(host.sizes[6].1, Some(HksBindable::Binding(_))));
    assert_eq!(
        eval_dim(host.sizes[6].1.as_ref().unwrap(), &globals),
        TestDim::Int(129)
    );

    // HksBindable<Option<TestDim>>: reactive None <-> Some transitions!
    assert_eq!(host.bindable_optionals.len(), 1);
    assert!(matches!(host.bindable_optionals[0], HksBindable::Binding(_)));
    assert_eq!(eval_opt_dim(&host.bindable_optionals[0], &globals), None);
    let mut present_opt_globals = globals.clone();
    present_opt_globals.insert(
        "opt_layout.maybeGlobal".into(),
        Value::Optional(Some(Box::new(Value::Int(777)))),
    );
    assert_eq!(
        eval_opt_dim(&host.bindable_optionals[0], &present_opt_globals),
        Some(TestDim::Int(777))
    );

    // Nested Option<Option<HksBindable<TestDim>>>
    assert_eq!(host.nested_optionals.len(), 4);
    assert!(host.nested_optionals[0].is_none());
    assert!(matches!(host.nested_optionals[1], Some(None)));
    assert_eq!(
        eval_dim(
            host.nested_optionals[2]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap(),
            &globals
        ),
        TestDim::Int(320)
    );
    assert!(matches!(
        host.nested_optionals[3],
        Some(Some(HksBindable::Binding(_)))
    ));
    assert_eq!(
        eval_dim(
            host.nested_optionals[3]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap(),
            &updated
        ),
        TestDim::Int(640)
    );

    // Nested Option<HksBindable<Option<TestDim>>>
    assert_eq!(host.opt_bindable_optionals.len(), 4);
    assert!(host.opt_bindable_optionals[0].is_none());
    assert_eq!(
        eval_opt_dim(host.opt_bindable_optionals[1].as_ref().unwrap(), &globals),
        None
    );
    assert_eq!(
        eval_opt_dim(host.opt_bindable_optionals[2].as_ref().unwrap(), &globals),
        Some(TestDim::Int(320))
    );
    assert!(matches!(
        host.opt_bindable_optionals[3],
        Some(HksBindable::Binding(_))
    ));
    assert_eq!(
        eval_opt_dim(host.opt_bindable_optionals[3].as_ref().unwrap(), &globals),
        None
    );
    assert_eq!(
        eval_opt_dim(
            host.opt_bindable_optionals[3].as_ref().unwrap(),
            &present_opt_globals
        ),
        Some(TestDim::Int(777))
    );
}

#[test]
fn r2_p1_08_context_bearing_ui_entry_does_not_masquerade_as_legacy_modal_callback() {
    let mut registry = NativeRegistry::<()>::new();
    api::register_hks(&mut registry).unwrap();

    // `@:context(done: () -> Unit) global fn main() {}` has zero ordinary parameters;
    // its context slot must NEVER be misclassified as a legacy positional modal close callback.
    let doc = UiDocument::compile_function(
        "ctx_entry.hks",
        Some("main"),
        vec![ScriptSource {
            path: "ctx_entry.hks".into(),
            namespace: None,
            source: r#"
@:context(done: () -> Unit)
global fn main() {}
"#
            .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("context-bearing UI entry compiles");
    assert_eq!(doc.entry_mode, UiEntryMode::NoArgs);
    assert!(!doc.entry_mode.is_modal());

    // Even with a props parameter alongside a context callback, only ordinary parameters classify entry mode.
    let doc_props = UiDocument::compile_function(
        "ctx_props.hks",
        Some("main"),
        vec![ScriptSource {
            path: "ctx_props.hks".into(),
            namespace: None,
            source: r#"
@:context(done: () -> Unit)
global fn main(count: Int) {}
"#
            .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("context-bearing props UI entry compiles");
    assert_eq!(doc_props.entry_mode, UiEntryMode::PropsOnly);
    assert!(!doc_props.entry_mode.is_modal());
}

#[test]
fn r2_p1_09_reactive_lifting_preserves_escaping_return_inside_with_context() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let displayed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let mut registry = NativeRegistry::<Rc<RefCell<Vec<String>>>>::new();
    registry
        .register_fn(
            "display",
            hiraku_script::NativeEffect::Effect,
            |out: &mut Rc<RefCell<Vec<String>>>, value: HksBindable<String>| {
                match value {
                    HksBindable::Value(s) => out.borrow_mut().push(s),
                    HksBindable::Binding(_) => {
                        return Err(NativeError::message(
                            "escaping return expression must not be lifted into a binding",
                        ));
                    }
                }
                Ok(())
            },
        )
        .unwrap();

    let document = UiDocument::compile_function(
        "early_return.hks",
        Some("main"),
        vec![ScriptSource {
            path: "early_return.hks".into(),
            namespace: None,
            source: r#"
global fn main(stop: Bool) {
    display(withContext(0) {
        if stop { return }
        "ok"
    })
}
"#
            .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("UI document with escaping return in withContext compiles");

    // stop = true must return from `main` BEFORE calling `display`.
    let mut vm = document
        .invocation(vec![Value::Bool(true)])
        .expect("invocation(true)");
    let mut ctx = displayed.clone();
    loop {
        match vm.step().expect("step") {
            Some(hiraku_script::LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut ctx, &call).expect("native call");
                vm.resume(res).expect("resume");
            }
            Some(hiraku_script::LinkedVmEvent::Completed(_)) => break,
            _ => {}
        }
    }
    assert!(
        displayed.borrow().is_empty(),
        "stop=true must return early without calling display, got: {:?}",
        displayed.borrow()
    );

    // stop = false must evaluate to static "ok" and call display("ok").
    let mut vm = document
        .invocation(vec![Value::Bool(false)])
        .expect("invocation(false)");
    loop {
        match vm.step().expect("step") {
            Some(hiraku_script::LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut ctx, &call).expect("native call");
                vm.resume(res).expect("resume");
            }
            Some(hiraku_script::LinkedVmEvent::Completed(_)) => break,
            _ => {}
        }
    }
    assert_eq!(*displayed.borrow(), vec!["ok".to_string()]);
}

#[test]
fn global_field_access_distinguishes_member_reads_from_whole_object_escapes() {
    use hiraku_script::ScriptType;
    use std::collections::{BTreeMap, BTreeSet};

    let mut registry = NativeRegistry::<()>::new();
    registry
        .define_global(
            "history",
            ScriptType::Record(BTreeMap::from([
                ("canPreviousScene".into(), ScriptType::Bool),
                ("canNextScene".into(), ScriptType::Bool),
                ("entries".into(), ScriptType::List(Box::new(ScriptType::String))),
                ("text".into(), ScriptType::String),
            ])),
        )
        .unwrap();
    registry
        .register_fn(
            "flag",
            hiraku_script::NativeEffect::Effect,
            |_: &mut (), _value: HksBindable<bool>| Ok(()),
        )
        .unwrap();
    registry
        .register_fn(
            "label",
            hiraku_script::NativeEffect::Effect,
            |_: &mut (), _value: HksBindable<String>| Ok(()),
        )
        .unwrap();

    let lightweight = UiDocument::compile(
        "lightweight.hks",
        vec![ScriptSource {
            path: "lightweight.hks".into(),
            namespace: None,
            source: r#"
flag(history.canPreviousScene)
flag(history.canNextScene)
"#
            .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("lightweight history document compiles");
    let access = lightweight.global_field_access("history");
    assert!(!access.whole, "member-only reads must not mark whole escape");
    assert_eq!(
        access.fields,
        BTreeSet::from(["canPreviousScene".into(), "canNextScene".into()])
    );

    let heavy = UiDocument::compile(
        "heavy.hks",
        vec![ScriptSource {
            path: "heavy.hks".into(),
            namespace: None,
            source: "label(history.text)".into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("heavy history document compiles");
    let heavy_access = heavy.global_field_access("history");
    assert!(!heavy_access.whole);
    assert_eq!(heavy_access.fields, BTreeSet::from(["text".into()]));

    let whole = UiDocument::compile(
        "whole.hks",
        vec![ScriptSource {
            path: "whole.hks".into(),
            namespace: None,
            source: r#"
let h = history
flag(h.canPreviousScene)
"#
            .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("whole history document compiles");
    assert!(
        whole.global_field_access("history").whole,
        "storing `history` into a local must conservatively mark whole escape"
    );
}

#[test]
fn callable_access_tracks_transitive_reads_writes_without_leaking_nested_closures() {
    use hiraku_script::ScriptType;
    use std::collections::BTreeSet;

    let mut registry = NativeRegistry::<()>::new();
    registry
        .define_global("history", ScriptType::String)
        .unwrap();
    registry
        .register_fn(
            "noop",
            hiraku_script::NativeEffect::Pure,
            |_: &mut ()| Ok(()),
        )
        .unwrap();

    let document = UiDocument::compile(
        "callable_access.hks",
        vec![ScriptSource {
            path: "callable_access.hks".into(),
            namespace: None,
            source: r#"
global var counter: Int = 0
global var bigMask: List<Int> = [1, 2, 3]

fn helper() {
    counter = counter + 1
}

fn touchesCounter() {
    helper()
}

fn pureHandler() {
    noop()
}

fn dynamicCall(f: () -> Unit) {
    f()
}

fn usesBigAndHistory() -> Int {
    let _ = history
    let _ = bigMask
    0
}
"#
            .into(),
        }],
        &registry.manifest(),
        RenderOptions::plain(),
    )
    .expect("callable_access fixture compiles");

    let fn_value = |name: &str| {
        let code = document.program.modules[document.entry.0 as usize].execution_bytecode();
        let sym = code
            .symbols
            .find(&format!("callable_access.{name}"))
            .expect("function symbol");
        Value::Function {
            module: Some(document.entry.0),
            symbol: sym,
        }
    };

    let counter_access = document.callable_access(&fn_value("touchesCounter"));
    assert!(!counter_access.opaque);
    assert_eq!(
        counter_access.reads,
        BTreeSet::from(["callable_access.counter".into()])
    );
    assert_eq!(
        counter_access.writes,
        BTreeSet::from(["callable_access.counter".into()])
    );
    assert!(!counter_access.accesses("history"));
    assert!(!counter_access.accesses("callable_access.bigMask"));

    let pure_access = document.callable_access(&fn_value("pureHandler"));
    assert!(!pure_access.opaque);
    assert!(pure_access.reads.is_empty());
    assert!(pure_access.writes.is_empty());

    let dynamic_access = document.callable_access(&fn_value("dynamicCall"));
    assert!(
        dynamic_access.opaque,
        "CallValue must conservatively mark callable access opaque"
    );
}
