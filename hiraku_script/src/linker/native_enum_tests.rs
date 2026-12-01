use crate::{
    FunctionSignature, LinkedVm, LinkedVmEvent, ModuleId, NativeEffect, ScriptType, SymbolInterner,
    Value, native::NativeRegistry, project::ProjectInterface,
};
use std::collections::BTreeMap;

#[test]
fn native_enum_helpers_link_and_execute_with_independent_caller_symbol_orders() {
    let mut registry = NativeRegistry::<Vec<Value>>::new();
    registry
        .register_fn(
            "observe",
            NativeEffect::Effect,
            |output: &mut Vec<Value>, value: Value| {
                output.push(value);
                Ok(())
            },
        )
        .unwrap();
    let point = registry.define_type("NativePoint");
    let outer = registry.define_type("NativeOuter");
    let point_schema = ScriptType::Enum {
        name: point,
        arguments: vec![],
        variants: BTreeMap::from([("pos".into(), vec![ScriptType::Float, ScriptType::Float])]),
    };
    let outer_schema = ScriptType::Enum {
        name: outer,
        arguments: vec![],
        variants: BTreeMap::from([("wrap".into(), vec![point_schema])]),
    };
    let accept = registry
        .register_raw_fn("acceptOuter", NativeEffect::Effect, |_, call| {
            Ok(call.arguments[0].value.clone())
        })
        .unwrap();
    registry
        .set_signature(
            accept,
            FunctionSignature {
                receiver: None,
                variadic: None,
                result: outer_schema.clone(),
                parameters: vec![outer_schema],
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let manifest = registry.manifest();
    let mut provider_symbols = SymbolInterner::new();
    for name in [
        "providerPrefix",
        "otherPrefix",
        "NativePoint",
        "NativeOuter",
    ] {
        provider_symbols.intern(name);
    }
    let provider = crate::vm::compile_with_project_interface(
        &crate::parse_program("global fn relay(value: NativeOuter) -> NativeOuter { let forward: () -> NativeOuter = { acceptOuter(value) }; forward() }").unwrap(),
        0, &manifest, &ProjectInterface::with_symbols(provider_symbols.manifest()),
    ).unwrap();

    // Admit the actual exported provider signature, not a fake native relay.
    let declaration = provider
        .functions
        .iter()
        .find(|function| provider.symbols.resolve(function.name) == Some("relay"))
        .unwrap();
    let mut caller_symbols = SymbolInterner::new();
    for name in ["callerPrefix", "NativeOuter", "NativePoint"] {
        caller_symbols.intern(name);
    }
    let relay = caller_symbols.intern("relay");
    let mut map = |id| caller_symbols.intern(provider.symbols.resolve(id).unwrap());
    let signature = FunctionSignature {
        receiver: declaration
            .signature
            .receiver
            .as_ref()
            .map(|ty| crate::contract::map_type_symbols(ty, &mut map)),
        parameters: declaration
            .signature
            .parameters
            .iter()
            .map(|ty| crate::contract::map_type_symbols(ty, &mut map))
            .collect(),
        variadic: declaration
            .signature
            .variadic
            .as_ref()
            .map(|ty| crate::contract::map_type_symbols(ty, &mut map)),
        result: crate::contract::map_type_symbols(&declaration.signature.result, &mut map),
        auto_bounds: Vec::new(),
    };
    let mut interface = ProjectInterface::with_symbols(caller_symbols.manifest());
    std::sync::Arc::make_mut(&mut interface.functions)
        .insert(relay, std::sync::Arc::new(signature));
    let caller = crate::vm::compile_with_project_interface(
        &crate::parse_program("fn create() -> NativeOuter { .wrap(.pos(12, 34)) }; observe(acceptOuter(relay(create())))").unwrap(),
        0, &manifest, &interface,
    ).unwrap();
    let program = super::link_register_modules(vec![caller, provider], &manifest).unwrap();
    let mut vm = LinkedVm::new(program.clone(), ModuleId(0)).unwrap();
    let mut output = Vec::new();
    let mut completed = false;
    for _ in 0..1000 {
        match vm.step().unwrap() {
            Some(LinkedVmEvent::Call(call)) => {
                vm = LinkedVm::restore(vm.snapshot(), program.clone()).unwrap();
                vm.resume(registry.call(&mut output, &call).unwrap())
                    .unwrap();
            }
            Some(LinkedVmEvent::Completed(_)) => {
                completed = true;
                break;
            }
            Some(LinkedVmEvent::Statement(_)) => {}
            event => panic!("unexpected enum helper suspension: {event:?}"),
        }
    }
    assert!(completed);
    let [Value::Typed { type_id, value }] = output.as_slice() else {
        panic!("outer enum result: {output:?}")
    };
    assert_eq!(*type_id, outer);
    let Value::Tuple(fields) = value.as_ref() else {
        panic!("outer payload")
    };
    let Value::Typed { type_id, value } = &fields[1] else {
        panic!("nested enum payload")
    };
    assert_eq!(*type_id, point);
    assert_eq!(
        value.as_ref(),
        &Value::Tuple(vec![
            Value::Symbol("pos".into()),
            Value::Number(12.0),
            Value::Number(34.0),
        ])
    );
}
