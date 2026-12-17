use std::collections::BTreeMap;

use hiraku_script::{
    BuiltinManifest, FunctionSignature, IndexMap, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource,
    ScriptType as T, SymbolInterner, Value, compile_project,
    contract::FunctionContract,
    native::{FromHksValue, HksScriptType, IntoHksValue, NativeError, NativeRegistry},
};

fn patch_type() -> T {
    T::PartialRecord(BTreeMap::from([
        ("enabled".into(), T::Bool),
        ("permissions".into(), T::PartialRecord(BTreeMap::from([
            ("advance".into(), T::Bool),
            ("pause".into(), T::Bool),
        ]))),
        ("fastForward".into(), T::Bool),
        ("auto".into(), T::Bool),
    ]))
}

struct Patch(IndexMap<String, Value>);

impl HksScriptType for Patch {
    fn hks_script_type<C>(_: &mut NativeRegistry<C>) -> T { patch_type() }
}

impl FromHksValue for Patch {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Map(fields) => Ok(Self(fields.clone())),
            _ => Err(NativeError::TypeMismatch("record")),
        }
    }
}

impl IntoHksValue for Patch {
    fn into_hks_value(self) -> Value { Value::Map(self.0) }
}

#[derive(Default)]
struct Observed {
    patches: Vec<IndexMap<String, Value>>,
    flags: Vec<Option<bool>>,
}

fn registry() -> NativeRegistry<Observed> {
    let mut registry = NativeRegistry::new();
    registry.register_fn("take", NativeEffect::Effect, |output: &mut Observed, patch: Patch| {
        output.patches.push(patch.0);
        Ok(())
    }).unwrap();
    registry.register_fn("remember", NativeEffect::Effect, |output: &mut Observed, flag: Option<bool>| {
        output.flags.push(flag);
        Ok(())
    }).unwrap();
    registry
}

fn source(path: &str, text: &str) -> ScriptSource {
    ScriptSource { path: path.into(), source: text.into(), namespace: None }
}

fn run(text: &str, registry: &NativeRegistry<Observed>) -> Observed {
    let project = compile_project(vec![source("main.hks", text)], &registry.manifest()).unwrap();
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).unwrap();
    let mut output = Observed::default();
    for _ in 0..1000 {
        match vm.step().unwrap() {
            Some(LinkedVmEvent::Call(call)) => {
                let result = registry.call(&mut output, &call).unwrap();
                vm.resume(result).unwrap();
            }
            Some(LinkedVmEvent::Completed(_)) => return output,
            _ => {}
        }
    }
    panic!("script did not complete");
}

#[test]
fn typed_native_observes_only_supplied_keys_and_bare_values() {
    let registry = registry();
    let output = run(r#"
        take(.{enabled: false})
        let patch = .{permissions: .{advance: false}, auto: true}
        take(patch)
        take(.{})
        take(.{enabled: true, permissions: .{}, fastForward: false, auto: false})
    "#, &registry);
    assert_eq!(output.patches, [
        IndexMap::from([("enabled".into(), Value::Bool(false))]),
        IndexMap::from([
            ("permissions".into(), Value::Map(IndexMap::from([("advance".into(), Value::Bool(false))]))),
            ("auto".into(), Value::Bool(true)),
        ]),
        IndexMap::new(),
        IndexMap::from([
            ("enabled".into(), Value::Bool(true)),
            ("permissions".into(), Value::Map(IndexMap::new())),
            ("fastForward".into(), Value::Bool(false)),
            ("auto".into(), Value::Bool(false)),
        ]),
    ]);
}

#[test]
fn invalid_literal_and_variable_patches_are_rejected_before_native_dispatch() {
    let registry = registry();
    for value in [
        ".{enabled: null}", ".{enabled: 1}", ".{enabled: \"false\"}", ".{extra: true}",
        ".{permissions: null}", ".{permissions: false}",
        ".{permissions: .{advance: null}}", ".{permissions: .{advance: 1}}",
        ".{permissions: .{extra: false}}", ".{fastForward: null}", ".{auto: null}",
    ] {
        for text in [format!("take({value})"), format!("let patch = {value}; take(patch)")] {
            hiraku_script::parse_program(&text).expect("valid source syntax");
            assert!(compile_project(vec![source("main.hks", &text)], &registry.manifest()).is_err(), "{text}");
        }
    }
}

#[test]
fn ordinary_nullable_record_omission_still_reads_none() {
    let output = run(r#"
        fn read(input: .{enabled: Bool?}) -> Bool? { input.enabled }
        remember(read(.{}))
        remember(read(.{enabled: false}))
        remember(read(.{enabled: null}))
    "#, &registry());
    assert_eq!(output.flags, [None, Some(false), None]);
}

#[test]
fn partial_record_results_preserve_absence_and_do_not_claim_required_fields() {
    let mut registry = registry();
    registry.register_fn("empty", NativeEffect::Pure, |_: &mut Observed| Ok(Patch(IndexMap::new()))).unwrap();
    registry.register_fn("full", NativeEffect::Pure, |_: &mut Observed| {
        Ok(Patch(IndexMap::from([("enabled".into(), Value::Bool(false))])))
    }).unwrap();
    let output = run("let patch = empty(); take(patch); remember(patch.enabled); remember(full().enabled)", &registry);
    assert_eq!(output.patches, [IndexMap::new()]);
    assert_eq!(output.flags, [None, Some(false)]);
    for text in [
        "fn required(input: .{enabled: Bool}) {} required(empty())",
        "fn nullable(input: .{enabled: Bool?}) {} nullable(empty())",
        "let patch = empty(); patch.enabled = null",
        "let patch = empty(); patch.extra = true",
        "remember(empty().extra)",
    ] {
        hiraku_script::parse_program(text).expect("valid source syntax");
        assert!(compile_project(vec![source("main.hks", text)], &registry.manifest()).is_err(), "{text}");
    }
}

#[test]
fn portable_contracts_and_linked_helpers_retain_presence_and_nominal_schemas() {
    let mut symbols = SymbolInterner::new();
    symbols.intern("unrelated");
    let mode = symbols.intern("Mode");
    let T::PartialRecord(mut fields) = patch_type() else { unreachable!() };
    fields.insert("mode".into(), T::Enum {
        name: mode,
        arguments: vec![],
        variants: BTreeMap::from([("yes".into(), vec![])]),
    });
    let signature = FunctionSignature {
        receiver: None, parameters: vec![T::PartialRecord(fields)], variadic: None, result: T::Unit,
        auto_bounds: Vec::new(),
    };
    let contract = FunctionContract::new(&signature, &symbols.manifest(), &BTreeMap::from([
        ("Mode".into(), "contracts.hks".into()),
    ])).unwrap();
    let contract: FunctionContract = hiraku_script::hson::from_slice(&hiraku_script::hson::to_vec(&contract).unwrap()).unwrap();
    let mut registry = registry();
    let ordinary_hash = registry.manifest().hash();
    let mut manifest = registry.manifest();
    let imported = manifest.import_contract(&contract);
    let T::PartialRecord(imported_fields) = &imported.parameters[0] else { panic!("presence retained") };
    let T::Enum { name: mode, .. } = &imported_fields["mode"] else { panic!("nominal field") };
    assert!(manifest.foreign_nominal(*mode).is_some());
    assert_eq!(manifest.foreign_origins()[manifest.symbols().resolve(*mode).unwrap()].module, "contracts.hks");
    let take = manifest.resolve("take").unwrap();
    registry.set_signature(take, imported.clone()).unwrap();
    manifest = manifest.with_signatures([(take, imported.clone())]);
    assert_ne!(ordinary_hash, manifest.hash());
    let project = compile_project(vec![
        source("helpers.hks", "global fn apply() { take(.{enabled: false, mode: .yes}); let patch = .{permissions: .{advance: true}}; take(patch) }"),
        source("main.hks", "let helpers = @helpers\nhelpers.apply()"),
    ], &manifest).unwrap();
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).unwrap();
    assert_eq!(vm.source_path(), Some("main.hks"));
    let mut output = Observed::default();
    let mut completed = false;
    for _ in 0..1000 {
        match vm.step().unwrap() {
            Some(LinkedVmEvent::Call(call)) => {
                assert_eq!(vm.source_path(), Some("helpers.hks"));
                assert!(hiraku_script::vm::exported_value_matches(&call.arguments[0].value, &imported.parameters[0]).unwrap());
                let result = registry.call(&mut output, &call).unwrap();
                vm.resume(result).unwrap();
            }
            Some(LinkedVmEvent::Completed(_)) => { completed = true; break; }
            _ => {}
        }
    }
    assert!(completed, "linked helper completed");
    assert_eq!(output.patches.len(), 2);
    assert_eq!(output.patches[0].keys().map(String::as_str).collect::<Vec<_>>(), ["enabled", "mode"]);
    assert_eq!(output.patches[1], IndexMap::from([
        ("permissions".into(), Value::Map(IndexMap::from([("advance".into(), Value::Bool(true))]))),
    ]));
    for invalid in [
        Value::Map(IndexMap::from([("enabled".into(), Value::Null)])),
        Value::Map(IndexMap::from([("extra".into(), Value::Bool(true))])),
        Value::Map(IndexMap::from([("enabled".into(), Value::Int(1))])),
    ] {
        assert!(!hiraku_script::vm::exported_value_matches(&invalid, &imported.parameters[0]).unwrap());
    }
    let mut ordinary = manifest.clone();
    let mut ordinary_signature = imported;
    let T::PartialRecord(fields) = ordinary_signature.parameters.remove(0) else { unreachable!() };
    ordinary_signature.parameters.push(T::Record(fields));
    ordinary = ordinary.with_signatures([(take, ordinary_signature)]);
    assert_ne!(ordinary.hash(), manifest.hash(), "presence participates in signature identity");
    let decoded: BuiltinManifest = hiraku_script::hson::from_slice(&hiraku_script::hson::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(decoded, manifest);
}
