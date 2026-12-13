use super::*;

#[test]
fn shared_allowance_bounds_plan_construction_and_survives_each_yield() {
    let code = crate::script::story::compile_story_bytecode("bounded_plan.hks", r#"
        global var built: Int = 0
        let group = seq {
            while built < 40 { built = built + 1 }
            delay().time(1ms)
            built = built + 1
        }
        group.await()
    "#).expect("bounded plan compiles");
    let code = StoryRuntime::new(code).expect("prepare linked program").execution.entry_program();
    for allowance in [1, 3, 17] {
        let mut runtime = StoryRuntime::new(code.clone()).expect("runtime starts");
        let mut previous = 0;
        let mut delays = 0;
        let mut completed = false;
        for _ in 0..4000 {
            let mut remaining = allowance;
            let event = runtime.step_with_budget(&mut remaining).expect("bounded step");
            let built = match runtime.export_global("bounded_plan.built").expect("read progress") {
                Some(Value::Int(value)) => value,
                None => 0,
                other => panic!("unexpected progress {other:?}"),
            };
            assert!(built >= previous && built - previous <= i64::from(allowance),
                "a plan cannot replenish the caller's allowance");
            previous = built;
            match event {
                None => {
                    let bytes = hiraku_script::hson::to_vec(&runtime.snapshot().expect("yield checkpoint"))
                        .expect("serialize partial construction");
                    runtime = StoryRuntime::restore(code.clone(), hiraku_script::hson::from_slice(&bytes)
                        .expect("decode partial construction")).expect("restore exact progress");
                }
                Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::Delay { .. }, .. }) => {
                    assert_eq!(built, 41, "budget yield must not publish a partial plan");
                    delays += 1;
                    runtime.complete_task_effect(instance).expect("complete exact delay");
                    assert_eq!(runtime.export_global("bounded_plan.built").unwrap(), Some(Value::Int(41)));
                }
                Some(StoryRuntimeEvent::Completed(_)) => {
                    assert_eq!((built, delays), (41, 1));
                    completed = true;
                    break;
                }
                other => panic!("unexpected bounded plan event {other:?}"),
            }
        }
        assert!(completed, "plan must resume rather than restart after each yield");
    }
}
