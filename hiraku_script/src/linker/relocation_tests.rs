use crate::{LinkedVm, LinkedVmEvent, ModuleId, NativeEffect, Value, native::NativeRegistry};

#[test]
fn shared_manifest_keeps_private_owners_distinct_and_member_names_ordinary() {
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
    let manifest = registry.manifest();
    let source = crate::parse_program("type Token = .{ score: Int }\nlet token = Token.{ score: 7 }\nobserve(token)\nobserve(token.score)").unwrap();
    let bytecode = crate::vm::compile_with_manifest(&source, 0, &manifest).unwrap();
    let program =
        super::link_register_modules(vec![bytecode.clone(), bytecode], &manifest).unwrap();
    let mut output = Vec::new();
    for module in [ModuleId(0), ModuleId(1)] {
        let mut vm = LinkedVm::new(program.clone(), module).unwrap();
        let mut completed = false;
        for _ in 0..100 {
            match vm.step().unwrap() {
                Some(LinkedVmEvent::Call(call)) => {
                    vm.resume(registry.call(&mut output, &call).unwrap())
                        .unwrap();
                }
                Some(LinkedVmEvent::Completed(_)) => {
                    completed = true;
                    break;
                }
                Some(LinkedVmEvent::Statement(_)) => {}
                event => panic!("unexpected relocation suspension: {event:?}"),
            }
        }
        assert!(completed);
    }
    let [
        Value::Typed {
            type_id: first,
            value: first_value,
        },
        Value::Int(7),
        Value::Typed {
            type_id: second,
            value: second_value,
        },
        Value::Int(7),
    ] = output.as_slice()
    else {
        panic!("unexpected relocated values: {output:?}")
    };
    assert_ne!(first, second);
    assert_eq!(first_value, second_value);
}
