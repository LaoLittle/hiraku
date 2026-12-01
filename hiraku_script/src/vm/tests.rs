use crate::BuiltinManifest;
use crate::{BuiltinId, parse_program};

#[test]
fn duration_arithmetic_casts_and_display_survive_portable_snapshots() {
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let code = compile(
        r#"
        global let largest = 9223372036.854775807s
        global let lowest = -9223372036.854775808s
        global let next = largest - 1s
        global let mixed = 2 * 250ms + 0.5 * 1s
        global let divided = mixed / 2
        global let ratio = 1s / 250ms
        global let text = lowest.toString()
        global let dynamic: Any = 1s
        global let restored = dynamic as! Duration
        global let wrong = dynamic as? Float
        global let numeric: Any = 1
        global let rejected = numeric as? Duration
    "#,
        &manifest,
    );
    let mut vm = Vm::new(code.clone()).expect("VM");
    loop {
        let event = vm.step().expect("duration executes");
        let saved = crate::bhson::to_vec(&vm.snapshot()).expect("encode snapshot");
        vm = Vm::restore(
            code.clone(),
            crate::bhson::from_slice(&saved).expect("decode snapshot"),
        )
        .expect("restore snapshot");
        if matches!(event, Some(VmEvent::Completed(_))) {
            break;
        }
    }
    let duration = |nanos| Value::Duration(crate::ScriptDuration::from_nanos(nanos));
    assert_eq!(vm.global("largest"), Some(duration(i64::MAX)));
    assert_eq!(vm.global("lowest"), Some(duration(i64::MIN)));
    assert_eq!(vm.global("next"), Some(duration(i64::MAX - 1_000_000_000)));
    assert_eq!(vm.global("mixed"), Some(duration(1_000_000_000)));
    assert_eq!(vm.global("divided"), Some(duration(500_000_000)));
    assert_eq!(vm.global("ratio"), Some(Value::Number(4.0)));
    assert_eq!(
        vm.global("text"),
        Some(Value::String("-9223372036.854775808s".into()))
    );
    assert_eq!(vm.global("restored"), Some(duration(1_000_000_000)));
    assert_eq!(vm.global("wrong"), Some(Value::Optional(None)));
    assert_eq!(vm.global("rejected"), Some(Value::Optional(None)));
}

use super::*;

fn compile(source: &str, manifest: &BuiltinManifest) -> Bytecode {
    compile_with_manifest(&parse_program(source).expect("source parses"), 91, manifest)
        .expect("register bytecode compiles")
}

#[test]
fn instruction_budget_yields_without_a_host_wait_or_commit() {
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let program = Arc::new(compile("while true {}", &manifest));
    let mut vm = Vm::new(program.clone()).expect("loop compiles");
    let mut budget = 20;
    assert_eq!(
        vm.step_with_budget(&mut budget),
        Ok(Some(VmEvent::BudgetExhausted))
    );
    assert_eq!(budget, 0);
    assert_eq!(vm.status(), VmStatus::Ready);
    let snapshot = vm.snapshot();
    assert_eq!(
        vm.step_with_budget(&mut budget),
        Ok(Some(VmEvent::BudgetExhausted))
    );
    assert_eq!(
        vm.snapshot(),
        snapshot,
        "zero budget must not execute instructions"
    );
    let mut restored = Vm::restore(program, snapshot).expect("yielded state restores");
    assert_eq!(
        restored.step_with_budget(&mut 20),
        Ok(Some(VmEvent::BudgetExhausted))
    );
}

#[test]
fn generic_protocol_arguments_multiple_bounds_and_closures_are_checked() {
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let code = compile(
        r#"
        protocol Label { fn label(self) -> String }
        protocol Append<Rhs> { fn append(self, rhs: Rhs) -> String }
        extend String: Label { fn label(self) -> String { self } }
        extend String: Append<Int> { fn append(self, rhs: Int) -> String { self + rhs.toString() } }
        fn make<T: Label + Append<Int>>(value: T) -> () -> String {
            { value.label() + value.append(2) }
        }
        struct Helper {}
        extend Helper {
            fn apply<T: Label>(self, value: T) -> String { value.label() }
        }
        let callback = make("alice")
        global let result = callback()
        global let methodResult = Helper.{}.apply("bob")
    "#,
        &manifest,
    );
    let mut vm = Vm::new(code).expect("VM initializes");
    while !matches!(
        vm.step().expect("constrained closure executes"),
        Some(VmEvent::Completed(_))
    ) {}
    assert_eq!(
        vm.global("result").as_ref(),
        Some(&Value::String("alicealice2".into()))
    );
    assert_eq!(
        vm.global("methodResult").as_ref(),
        Some(&Value::String("bob".into()))
    );
}

#[test]
fn rejected_owned_type_metadata_does_not_poison_a_vm_or_overflow_on_drop() {
    fn deep_type() -> crate::ScriptType {
        let mut ty = crate::ScriptType::Int;
        for _ in 0..20_000 { ty = crate::ScriptType::Optional(Box::new(ty)); }
        ty
    }
    let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let code = compile("global let answer = 7", &natives);
    let mut vm = Vm::new(code.clone()).unwrap();
    assert!(matches!(vm.set_type_bindings(BTreeMap::from([(SymbolId(0), deep_type())])), Err(VmError::ResourceLimit(_))));
    loop { if matches!(vm.step().unwrap(), Some(VmEvent::Completed(_))) { break; } }
    assert_eq!(vm.global("answer"), Some(Value::Int(7)));
    let mut invalid = vm.snapshot();
    invalid.type_bindings.insert(SymbolId(0), deep_type());
    assert!(matches!(Vm::restore(code, invalid), Err(VmError::ResourceLimit(_))));
    let mut heap = crate::ObjectHeap::default();
    let closure = Value::Closure { module: None, region: 0, captures: vec![], objects: None,
        type_bindings: vec![(SymbolId(0), deep_type())] };
    assert!(matches!(heap.allocate(closure), Err(VmError::ResourceLimit(_))));
    let reference = heap.allocate(Value::Int(19)).unwrap();
    assert_eq!(heap.export(&reference).unwrap(), Value::Int(19));
}

#[test]
fn aggregate_call_payload_rejection_leaves_the_call_retryable() {
    let natives = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let code = compile("fn answer(text: String) -> String { text }\nglobal let result = answer(\"input\")", &natives);
    let call_pc = code.instructions.iter().position(|instruction| matches!(instruction, Instruction::Call(_))).unwrap();
    assert!(std::mem::size_of::<Instruction>() <= 32, "Instruction grew to {} bytes", std::mem::size_of::<Instruction>());
    let mut vm = Vm::new(code).unwrap();
    while vm.pc != call_pc { vm.step_with_budget(&mut 1).unwrap(); }
    let outside = crate::limits::MAX_VALUE_BYTES - vm.value_bytes() - "input".len() + 1;
    vm.set_outer_frame_budget(0, 0, outside).unwrap();
    assert!(matches!(vm.step(), Err(VmError::ResourceLimit(_))));
    assert_eq!(vm.pc, call_pc);
    assert_eq!(vm.frame_depth(), 1);
    assert_eq!(vm.global("result"), Some(Value::Uninitialized));
    vm.set_outer_frame_budget(0, 0, 0).unwrap();
    loop { if matches!(vm.step().unwrap(), Some(VmEvent::Completed(_))) { break; } }
    assert_eq!(vm.global("result"), Some(Value::String("input".into())));
}
