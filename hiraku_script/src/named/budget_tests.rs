use crate::{
    BuiltinManifest, LinkedVm, LinkedVmEvent, Value,
    project::{ScriptSource, compile_project},
};
use std::fmt::Write;

#[test]
fn amplified_export_names_reject_before_copying_and_later_execution_recovers() {
    let natives = BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new());
    let mut text = format!("module {}\n", "a".repeat(16 * 1024));
    for index in 0..4096 {
        writeln!(text, "global let v{index}: Int = 0").unwrap();
    }
    let errors = compile_project(
        vec![ScriptSource {
            path: "amplified.hks".into(),
            namespace: None,
            source: text,
        }],
        &natives,
    )
    .expect_err("canonical export copies exceed the aggregate byte ceiling");
    assert!(errors.iter().any(|error| {
        error
            .error
            .message
            .contains("namespace resolution byte budget")
    }));

    let project = compile_project(
        vec![ScriptSource {
            path: "healthy.hks".into(),
            namespace: None,
            source: "global let answer: Int = 6 * 7".into(),
        }],
        &natives,
    )
    .expect("a rejected project does not poison the next request");
    let mut vm = LinkedVm::new(project.program, project.paths["healthy.hks"]).unwrap();
    for _ in 0..100 {
        if matches!(
            vm.step().expect("healthy execution"),
            Some(LinkedVmEvent::Completed(_))
        ) {
            assert_eq!(vm.current_globals().unwrap()["answer"], Value::Int(42));
            return;
        }
    }
    panic!("healthy project did not complete");
}
