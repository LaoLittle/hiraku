use std::collections::BTreeMap;

use hiraku_script::{
    BuiltinManifest, FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource,
    ScriptType as T, Value, compile_project,
    native::NativeRegistry,
};
use hiraku_script::project::resolve_project_metadata;

fn source(path: &str, text: &str) -> ScriptSource {
    ScriptSource { path: path.into(), source: text.into(), namespace: None }
}

fn signature(parameters: Vec<T>, result: T) -> FunctionSignature {
    FunctionSignature { receiver: None, parameters, variadic: None, result, auto_bounds: Vec::new() }
}

fn registry() -> NativeRegistry<Vec<Value>> {
    let mut registry = NativeRegistry::new();
    let role = registry.define_type("WireRole");
    let schema = T::Enum {
        name: role, arguments: vec![],
        variants: BTreeMap::from([("ready".into(), vec![])]),
    };
    let take = registry.register_raw_fn("takeRole", NativeEffect::Effect, |output: &mut Vec<Value>, call| {
        output.push(call.arguments[0].value.clone());
        Ok(Value::Unit)
    }).unwrap();
    registry.set_signature(take, signature(vec![schema.clone()], T::Unit)).unwrap();
    let make = registry.register_raw_fn("nativeRole", NativeEffect::Pure, move |_, _| {
        Ok(Value::Typed {
            type_id: role,
            value: Box::new(Value::Tuple(vec![Value::Symbol("ready".into())])),
        })
    }).unwrap();
    registry.set_signature(make, signature(vec![], schema)).unwrap();
    registry.register_fn("remember", NativeEffect::Effect, |output: &mut Vec<Value>, value: i64| {
        output.push(Value::Int(value));
        Ok(())
    }).unwrap();
    let parameter = T::TypeParameter(registry.define_type("Payload"));
    let identity = registry.register_raw_fn("identity", NativeEffect::Pure, |_, call| {
        Ok(call.arguments[0].value.clone())
    }).unwrap();
    registry.set_signature(identity, signature(vec![parameter.clone()], parameter)).unwrap();
    registry
}

fn run(sources: Vec<ScriptSource>, manifest: &BuiltinManifest, registry: &NativeRegistry<Vec<Value>>) -> Vec<Value> {
    let project = compile_project(sources, manifest).unwrap();
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).unwrap();
    let mut output = Vec::new();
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
fn bare_native_enum_name_is_reserved_for_every_nominal_declaration_kind() {
    let manifest = registry().manifest();
    let manifest: BuiltinManifest = hiraku_script::hson::from_slice(
        &hiraku_script::hson::to_vec(&manifest).unwrap()).unwrap();
    for declaration in [
        "enum WireRole { ready }", "struct WireRole {}", "type WireRole = Int",
        "global enum WireRole { ready }", "global struct WireRole {}", "global type WireRole = Int",
    ] {
        for path in ["embedded://test/main.hks", "main.hks", "authored/role.hks"] {
            let sources = vec![source(path, declaration)];
            compile_project(sources.clone(), &manifest).expect_err("native enum identity is reserved across bare and module scopes");
            resolve_project_metadata(&sources, &manifest).expect_err("declaration metadata reserves the same identity");
        }
    }
}

#[test]
fn other_enums_with_matching_variants_cannot_be_passed_as_native() {
    let registry = registry();
    let manifest = registry.manifest();
    for sources in [
        vec![source("main.hks", "enum Other { ready }\nlet role = Other.ready\ntakeRole(role)")],
        vec![
            source("authored.hks", "global enum CustomRole { ready }"),
            source("main.hks", "let .{ CustomRole } = @authored\nlet role = CustomRole.ready\ntakeRole(role)"),
        ],
    ] {
        let errors = compile_project(sources, &manifest)
            .expect_err("an unrelated enum cannot satisfy the native parameter");
        assert!(
            errors
                .iter()
                .any(|e| e.error.message.contains("expects") || e.error.message.contains("expected")),
            "{errors:?}"
        );
    }
    let output = run(vec![
        source("authored.hks", "global enum CustomRole { ready }"),
        source("main.hks", "let .{ CustomRole } = @authored\nlet role = CustomRole.ready\nremember(31)"),
    ], &manifest, &registry);
    assert_eq!(output, [Value::Int(31)]);
}

#[test]
fn genuine_native_values_work_without_sealing_values_or_type_parameters() {
    let registry = registry();
    let manifest = registry.manifest();
    let output = run(vec![source("main.hks", "
        enum Payload { ok }
        let payload = Payload.ok
        let WireRole = 17
        takeRole(nativeRole())
        remember(WireRole)
        remember(identity(23))
        takeRole(.ready)
    ")], &manifest, &registry);
    let expected = Value::Typed {
        type_id: manifest.symbols().find("WireRole").unwrap(),
        value: Box::new(Value::Tuple(vec![Value::Symbol("ready".into())])),
    };
    assert_eq!(output, [expected.clone(), Value::Int(17), Value::Int(23), expected]);
}

#[test]
fn imported_authored_result_and_neutral_contracts_remain_authorable() {
    let mut registry = registry();
    let accept = registry.register_raw_fn("acceptReply", NativeEffect::Effect, |output: &mut Vec<Value>, call| {
        output.push(call.arguments[0].value.clone());
        Ok(Value::Unit)
    }).unwrap();
    registry.set_signature(accept, signature(vec![T::Int], T::Unit)).unwrap();
    let declarations = source("form.hks", "
        global enum Mode { neutral }
        global enum Result { accepted(Mode), cancelled }
        global fn consume(value: Result) -> () { () }
    ");
    let metadata = resolve_project_metadata(&[declarations.clone()], &registry.manifest()).unwrap();
    let contract = metadata.function_contract("form.hks", "form.consume").unwrap();
    let mut manifest = registry.manifest();
    let imported = manifest.import_contract(&contract);
    registry.set_signature(accept, imported.clone()).unwrap();
    manifest = manifest.with_signatures([(accept, imported.clone())]);
    let decoded: BuiltinManifest = hiraku_script::hson::from_slice(
        &hiraku_script::hson::to_vec(&manifest).unwrap()).unwrap();
    let output = run(vec![declarations, source("main.hks", "
        let .{ Result, Mode } = @form
        let reply: Result = .accepted(.neutral)
        acceptReply(reply)
    ")], &decoded, &registry);
    assert_eq!(output.len(), 1);
    assert!(hiraku_script::vm::exported_value_matches(&output[0], &imported.parameters[0]).unwrap());
    let Value::Typed { value, .. } = &output[0] else { panic!("expected authored Result") };
    let Value::Tuple(fields) = value.as_ref() else { panic!("expected Result payload") };
    assert_eq!(fields[0], Value::Symbol("accepted".into()));
    let Value::Typed { value, .. } = &fields[1] else { panic!("expected authored Mode") };
    assert_eq!(value.as_ref(), &Value::Tuple(vec![Value::Symbol("neutral".into())]));
}
