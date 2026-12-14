use std::path::Path;

use hiraku_script::native::{NativeError, NativeRegistry};
use hiraku_script::{LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource, compile_project};

fn capture_print(output: &mut Vec<String>, message: String) -> Result<(), NativeError> {
    output.push(message);
    Ok(())
}

#[test]
fn invalid_print_arguments_fail_during_compilation() {
    let mut natives = NativeRegistry::new();
    natives
        .register_fn("print", NativeEffect::Effect, capture_print)
        .expect("register print");
    for source in ["print(1)", "print()", "let output = print; output(1)"] {
        let errors = compile_project(
            vec![ScriptSource {
                path: "test.hks".into(),
                namespace: None,
                source: source.into(),
            }],
            &natives.manifest(),
        )
        .expect_err("invalid native calls must not reach execution");
        assert!(
            errors
                .iter()
                .any(|error| error.error.message.contains("expects")
                    || error.error.message.contains("expected")),
            "{errors:?}"
        );
    }
}

#[test]
fn registered_print_accepts_interpolated_strings_and_runs_example_script() {
    let mut natives = NativeRegistry::new();
    natives
        .register_fn("print", NativeEffect::Effect, capture_print)
        .expect("register print");

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/script/main.hks");
    let source = std::fs::read_to_string(&path).expect("read examples/script/main.hks");
    let source_path = path.to_string_lossy().into_owned();
    let project = compile_project(
        vec![ScriptSource {
            path: source_path.clone(),
            namespace: None,
            source,
        }],
        &natives.manifest(),
    )
    .expect("examples/script/main.hks must compile cleanly");

    let entry = project.paths[&source_path];
    let mut vm = LinkedVm::new(project.program, entry).expect("create VM");
    let mut output = Vec::new();
    loop {
        match vm.step().expect("step VM") {
            Some(LinkedVmEvent::Call(call)) => {
                let result = natives.call(&mut output, &call).expect("native call");
                vm.resume(result).expect("resume VM");
            }
            Some(LinkedVmEvent::Statement(_) | LinkedVmEvent::BudgetExhausted) => {}
            Some(LinkedVmEvent::Completed(_)) | None => break,
        }
    }
    assert_eq!(output.first().map(String::as_str), Some("Hello, World"));
}
