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
fn native_property_reads_are_explicit_and_unknown_hosts_remain_conservative() {
    use std::collections::{BTreeMap, BTreeSet};
    let mut registry = NativeRegistry::<()>::new();
    api::register_hks(&mut registry).expect("native samples");
    let document = UiDocument::compile(
        "memory://alice.ui.hks",
        vec![ScriptSource {
            path: "memory://alice.ui.hks".into(),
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
            .find("value")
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
        "counter.ui.hks",
        vec![ScriptSource {
            path: "counter.ui.hks".into(),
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
            .find(name)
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

fn document(source: &str) -> UiDocument {
    UiDocument::compile(
        "memory://alice.ui.hks",
        vec![ScriptSource {
            path: "memory://alice.ui.hks".into(),
            namespace: None,
            source: source.into(),
        }],
        &NativeRegistry::<()>::new().manifest(),
        RenderOptions::plain(),
    )
    .expect("compile synthetic UI document")
}

fn record(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Map(
        fields
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
    )
}

#[test]
fn explicit_ui_entries_require_one_structural_record() {
    for source in [
        "@ui\nglobal fn main() {}",
        "@ui\nglobal fn main(value: String) {}",
        "@ui\nglobal fn main(value: Any) {}",
        "@ui\nglobal fn main(first: .{}, second: .{}) {}",
        "struct Input { name: String }\n@ui\nglobal fn main(args: Input) {}",
        "@ui\nglobal fn main(args) {}",
    ] {
        assert!(
            UiDocument::compile(
                "form.ui.hks",
                vec![ScriptSource {
                    path: "form.ui.hks".into(),
                    namespace: None,
                    source: source.into()
                }],
                &NativeRegistry::<()>::new().manifest(),
                RenderOptions::plain(),
            )
            .is_err(),
            "{source}"
        );
    }
}

#[test]
fn document_entry_receives_arguments_and_commits_state() {
    let document = document(
        "global var label = \"alice\"\n@ui\nglobal fn main(args: .{ name: String }) { label = args.name }",
    );
    let registry = NativeRegistry::<()>::new();
    let mut globals = compose(
        &mut document
            .initializer()
            .expect("initializer VM")
            .expect("function entry initializer"),
        &registry,
        &mut (),
        &Default::default(),
        &document.owned_globals,
        1_000,
        |_| {},
    )
    .expect("initialize document");
    assert_eq!(globals["label"], Value::String("alice".into()));
    let mut commits = 0;
    globals = compose(
        &mut document
            .invocation(vec![record([("name", Value::String("bob".into()))])])
            .expect("entry VM"),
        &registry,
        &mut (),
        &globals,
        &document.owned_globals,
        1_000,
        |_| commits += 1,
    )
    .expect("invoke entry");
    assert_eq!(globals["label"], Value::String("bob".into()));
    assert!(commits > 0);

    let mut registry = NativeRegistry::<()>::new();
    api::register_hks(&mut registry).expect("query native");
    let source = |path: &str, source: &str| ScriptSource {
        path: path.into(),
        namespace: None,
        source: source.into(),
    };
    let document = UiDocument::compile(
        "named.ui.hks",
        vec![
            source("foundation.hks", "module foundation\nglobal struct Palette { label: String }\nglobal let palette = Palette.{ label: \"alice\" }"),
            source("presentation.hks", "module presentation\nimport foundation\nglobal fn initial() -> String { foundation.palette.label }"),
            source("unrelated.hks", "module unrelated\nglobal var value = 1\nglobal fn read() -> Int { value }"),
            ScriptSource {
                namespace: Some("ui.widgets".into()),
                ..source("ui/widgets.hks", "global fn caption() -> Int { sample() }")
            },
            source("named.ui.hks", "import presentation.*\nimport foundation\nimport ui.widgets\nglobal var label = initial()\nglobal var propOnly = 0\nglobal var handlerOnly = 0\nfn readTitle() -> String { initial() }\nfn propHelper() -> String { propOnly.toString() }\nfn handlerHelper() -> Int { let _ = handlerOnly; sample() }\n@ui\nglobal fn main(args: .{ name: String }) { label = foundation.palette.label + args.name; let caption = ui.widgets.caption(); display(propHelper()); stashLater(\"x\") { let _ = handlerHelper(); () } }"),
        ],
        &registry.manifest(),
        RenderOptions::plain(),
    ).expect("neutral imports and trusted UI helpers compile");
    assert_eq!(
        document.owned_globals,
        ["handlerOnly".into(), "label".into(), "propOnly".into()]
            .into_iter()
            .collect()
    );
    assert_eq!(
        document.library_globals,
        ["foundation.palette".into()].into_iter().collect()
    );
    assert!(document.plan.read_globals.contains("foundation.palette"));
    assert!(document.plan.read_globals.contains("propOnly"));
    assert!(document.plan.read_globals.contains("handlerOnly"));
    assert!(
        document
            .plan
            .structural_globals
            .contains("foundation.palette")
    );
    assert!(
        document
            .plan
            .structural_paths
            .contains("foundation.palette.label")
    );
    assert!(!document.plan.structural_globals.contains("propOnly"));
    assert!(!document.plan.structural_paths.contains("propOnly"));
    assert!(!document.plan.structural_globals.contains("handlerOnly"));
    assert!(!document.plan.structural_paths.contains("handlerOnly"));
    assert!(!document.plan.structural_globals.contains("foundation"));
    assert!(!document.plan.read_globals.contains("unrelated.value"));
    assert!(document.plan.native_calls.contains("sample"));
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
    assert_eq!(
        globals,
        [
            ("handlerOnly".into(), Value::Int(0)),
            ("label".into(), Value::String("alice".into())),
            ("propOnly".into(), Value::Int(0)),
        ]
        .into_iter()
        .collect()
    );
    let completed = initializer.initialized_modules().clone();
    assert_eq!(
        completed,
        [
            "foundation".into(),
            "presentation".into(),
            "ui.widgets".into()
        ]
        .into_iter()
        .collect()
    );
    let mut session_globals = initializer.current_globals().expect("initialized values");
    session_globals.retain(|name, _| document.library_globals.contains(name));
    session_globals.extend(globals);
    let mut invocation = document
        .invocation(vec![record([("name", Value::String("bob".into()))])])
        .expect("entry");
    invocation.set_initialized_modules(completed.clone());
    let globals = compose(
        &mut invocation,
        &registry,
        &mut (),
        &session_globals,
        &document.owned_globals,
        2_000,
        |_| {},
    )
    .expect("invoke with imported record");
    assert_eq!(invocation.initialized_modules(), &completed);
    assert_eq!(globals["label"], Value::String("alicebob".into()));
    let getter = Value::Function {
        module: Some(document.entry.0),
        symbol: document.program.modules[document.entry.0 as usize]
            .execution_bytecode()
            .symbols
            .find("readTitle")
            .expect("property getter"),
    };
    let property =
        PropertyComputation::new(document.program.clone(), getter.clone(), Default::default());
    assert_eq!(
        property.dependencies,
        ["foundation.palette".into()].into_iter().collect()
    );
    assert_eq!(
        property
            .evaluate(&registry, &mut (), 2_000)
            .expect("property initializes imports"),
        Value::String("alice".into())
    );
    let mut property = PropertyComputation::new(document.program, getter, session_globals);
    property.initialized_modules = completed;
    assert_eq!(
        property
            .evaluate(&registry, &mut (), 2_000)
            .expect("property reuses initialized readonly imports"),
        Value::String("alice".into())
    );
}

#[test]
fn composition_cannot_write_host_owned_state() {
    let document = document(
        "global var label = \"alice\"\n@ui\nglobal fn main(args: .{}) { label = \"bob\" }",
    );
    let globals = [("label".into(), Value::String("alice".into()))]
        .into_iter()
        .collect();
    let error = compose(
        &mut document.invocation(vec![record([])]).expect("entry"),
        &NativeRegistry::<()>::new(),
        &mut (),
        &globals,
        &Default::default(),
        1_000,
        |_| {},
    )
    .expect_err("a mount cannot write globals it does not own");
    assert!(matches!(error, CompositionError::Vm(_)));
    assert_eq!(globals["label"], Value::String("alice".into()));
}

#[test]
fn shorthand_nominal_result_retains_its_declaration_identity() {
    let sources = vec![ScriptSource {
        path: "shorthand.ui.hks".into(),
        namespace: None,
        source: "type Result = .{ label: String }\n()".into(),
    }];
    let manifest = hiraku_script::native::NativeRegistry::<()>::new().manifest();
    let metadata = hiraku_script::project::resolve_project_metadata(&sources, &manifest).unwrap();
    let expected = metadata
        .type_contract("shorthand.ui.hks", "Result")
        .unwrap();
    let document = UiDocument::compile(
        "shorthand.ui.hks",
        sources,
        &manifest,
        RenderOptions::plain(),
    )
    .unwrap();
    let contract = document.call_contract().unwrap();
    assert_eq!(
        contract.signature().parameters,
        vec![hiraku_script::ScriptType::Record(Default::default())]
    );
    assert_eq!(contract.signature().result, expected.signature().result);
    assert_eq!(contract.nominal_origins(), expected.nominal_origins());
}
