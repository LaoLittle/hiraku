use super::{ExecutionEvent, ExecutionId, ExecutionRuntime, ExecutionRuntimeError};
use hiraku_script::{Value, VmError};

#[test]
fn rejected_story_call_preserves_a_restorable_executable_checkpoint() {
    let path = "budget.story.hks";
    let code = crate::script::story::compile_story_bytecode(path, "let value = 1").unwrap();
    let mut runtime = ExecutionRuntime::new(code.clone()).unwrap();
    let mut rejected = false;
    for _ in 0..2048 {
        match runtime.enter_call(path) {
            Ok(()) => {}
            Err(ExecutionRuntimeError::Vm(VmError::ResourceLimit(_))) => {
                rejected = true;
                break;
            }
            Err(error) => panic!("unexpected call failure: {error}"),
        }
    }
    assert!(
        rejected,
        "recursive story entry must have a finite shared ceiling"
    );
    let mut restored = ExecutionRuntime::restore(code, runtime.snapshot()).unwrap();
    for _ in 0..2048 {
        if let Some(ExecutionEvent::Completed { execution, value }) = restored.step().unwrap() {
            assert_eq!(execution, ExecutionId::MAIN);
            assert_eq!(value, Value::Unit);
            assert!(!restored.has_executions());
            return;
        }
    }
    panic!("the last admitted checkpoint did not complete after restoration");
}

#[test]
fn aggregate_saved_frames_are_rejected_without_poisoning_the_live_execution() {
    let code =
        crate::script::story::compile_story_bytecode("healthy.story.hks", "let value = 7").unwrap();
    let mut runtime = ExecutionRuntime::new(code.clone()).unwrap();
    let mut corrupt = runtime.snapshot();
    let state = corrupt.executions.get_mut(&ExecutionId::MAIN).unwrap();
    state.callers = vec![(state.module, state.vm.clone()); 1024];
    let bytes = hiraku_script::bhson::to_vec(&corrupt).unwrap();
    let corrupt = hiraku_script::bhson::from_slice(&bytes).unwrap();
    assert!(matches!(
        ExecutionRuntime::restore(code, corrupt),
        Err(ExecutionRuntimeError::Vm(VmError::ResourceLimit(_)))
    ));
    for _ in 0..8 {
        if let Some(ExecutionEvent::Completed { execution, value }) = runtime.step().unwrap() {
            assert_eq!(execution, ExecutionId::MAIN);
            assert_eq!(value, Value::Unit);
            return;
        }
    }
    panic!("valid live execution was affected by rejected input");
}
