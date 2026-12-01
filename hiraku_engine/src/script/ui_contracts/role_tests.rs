
use super::*;
use crate::script::story::{StoryProgram, StoryRuntime, StoryRuntimeEvent, UNIT_UI_FIXTURE};
use hiraku_script::Value;

#[test]
fn role_replacement_preserves_the_declared_input_and_result_contract() {
    const STRING_UI: &str = r#"
            import ui.widgets.*
            type Result = String
            @ui global fn main(args: .{}) -> UiNode {
                canvas { button { text("Select") }.onClick { ui.close("selected") } }
            }
        "#;
    let sources = |second: &str| {
        [
            (
                "main.hks",
                r#"
                ui.set(.menu, "ui/first.ui.hks")
                ui.set(.menu, "ui/second.ui.hks")
                global let selected = ui.open(.menu, .{})
            "#,
            ),
            ("ui/first.ui.hks", STRING_UI),
            ("ui/second.ui.hks", second),
        ]
        .into_iter()
        .map(|(path, source)| ScriptSource {
            path: path.into(),
            namespace: None,
            source: source.into(),
        })
        .collect()
    };
    let project =
        crate::script::project::compile_library_project_checked(sources(STRING_UI)).unwrap();
    let entry = project.paths["main.hks"];
    let mut runtime = StoryRuntime::new(StoryProgram::Project {
        program: project.program,
        entry,
    })
    .unwrap();
    for _ in 0..8 {
        if matches!(
            runtime.step().unwrap(),
            Some(StoryRuntimeEvent::OpenUi { .. })
        ) {
            break;
        }
    }
    runtime.resume(Value::String("selected".into())).unwrap();
    for _ in 0..8 {
        if runtime.step().unwrap().is_none() {
            break;
        }
    }
    assert_eq!(
        runtime.export_global("selected").unwrap(),
        Some(Value::String("selected".into()))
    );
    let errors = crate::authoring::check_story_sources(sources(UNIT_UI_FIXTURE));
    assert!(errors.iter().any(|diagnostic| {
        diagnostic.severity == hiraku_script::Severity::Error
            && diagnostic
                .labels
                .iter()
                .any(|label| label.source.as_str() == "main.hks")
    }));
}
