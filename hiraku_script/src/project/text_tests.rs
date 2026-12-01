use super::*;
use crate::native::NativeRegistry;
use crate::runtime::TemplateValue;
use crate::{NativeEffect, TextTemplate, TranslatableTextCollector, Value};

fn source(path: &str, source: &str) -> ScriptSource {
    ScriptSource {
        path: path.into(),
        source: source.into(),
        namespace: None,
    }
}

fn registry() -> NativeRegistry<Vec<TemplateValue>> {
    let mut registry = NativeRegistry::new();
    registry
        .register_fn(
            "narrate",
            NativeEffect::Effect,
            |output: &mut Vec<TemplateValue>, text: TextTemplate| {
                output.push(text.0);
                Ok(())
            },
        )
        .expect("narrate");
    registry
}

fn run(project: CompiledProject, path: &str, registry: &NativeRegistry<Vec<TemplateValue>>) -> Vec<TemplateValue> {
    let mut vm = crate::LinkedVm::new(project.program, project.paths[path]).expect("VM");
    let mut output = Vec::new();
    loop {
        match vm.step().expect("step") {
            Some(crate::LinkedVmEvent::Call(call)) => {
                let value = registry.call(&mut output, &call).expect("native call");
                vm.resume(value).expect("resume");
            }
            Some(crate::LinkedVmEvent::Completed(_)) => return output,
            _ => {}
        }
    }
}

fn errors(sources: Vec<ScriptSource>, require_ids: bool) -> Vec<String> {
    let mut policy = ProjectLinkPolicy::default();
    policy.require_text_ids(require_ids);
    compile_project_with_policy(sources, &registry().manifest(), &policy)
        .expect_err("text is rejected")
        .into_iter()
        .map(|error| error.error.message)
        .collect()
}

#[test]
fn id_literal_reaches_native_with_only_referenced_env_values() {
    let registry = registry();
    let story = r##"global var player = .{ name: "Alice", level: 3 }
let unrelated = "secret"
narrate(@id("intro.001") "#env.player.name, level #env.player.level")
"##;
    let mut texts = TranslatableTextCollector::default();
    let project = compile_project_with_hir_pass(
        vec![source("story.hks", story)],
        &registry.manifest(),
        &mut texts,
    )
    .expect("compiles");
    assert_eq!(
        run(project, "story.hks", &registry),
        [TemplateValue {
            source: "#env.player.name, level #env.player.level".into(),
            captures: BTreeMap::from([
                ("player.level".to_owned(), Value::Int(3)),
                ("player.name".to_owned(), Value::String("Alice".into())),
            ])
            .into(),
            id: Some("intro.001".into()),
        }]
    );
    let [text] = texts.modules["story.hks"].as_slice() else {
        panic!("one translatable literal")
    };
    assert_eq!(text.id.as_deref(), Some("intro.001"));
    assert_eq!(&story[text.id_span.expect("id span").range()], "@id(\"intro.001\")");
    assert_eq!(
        &story[text.span.range()],
        "\"#env.player.name, level #env.player.level\""
    );
    assert_eq!(text.env_paths, ["player.name", "player.level"]);
}

#[test]
fn env_paths_must_name_visible_scalar_fields() {
    let prelude = "global var player = .{ name: \"Alice\", tags: [\"a\"] }\n";
    for (body, expected) in [
        ("narrate(\"#env.missing\")", "unknown identifier `missing`"),
        ("narrate(\"#env.player.age\")", "age"),
        ("narrate(\"#env.player\")", "text can show only"),
        ("narrate(\"#env.player.tags\")", "text can show only"),
        ("narrate(\"#env.player.name.len()\")", "invalid rich text"),
    ] {
        let errors = errors(vec![source("story.hks", &format!("{prelude}{body}"))], false);
        assert!(errors.iter().any(|error| error.contains(expected)), "{body}: {errors:?}");
    }
}

#[test]
fn interpolated_literals_are_strings_and_cannot_carry_ids() {
    let registry = registry();
    let project = compile_project(
        vec![source("story.hks", "let n = 1\nnarrate(\"count ${n}\")")],
        &registry.manifest(),
    )
    .expect("interpolated text compiles");
    assert_eq!(run(project, "story.hks", &registry), [TemplateValue::from("count 1")]);
    for (body, expected) in [
        ("let n = 1\nnarrate(@id(\"count.1\") \"count ${n}\")", "`@id` cannot mark a `${...}` literal"),
        ("let label: String = @id(\"label.1\") \"plain\"", "plain String"),
    ] {
        let errors = errors(vec![source("story.hks", body)], false);
        assert!(errors.iter().any(|error| error.contains(expected)), "{body}: {errors:?}");
    }
}

#[test]
fn required_ids_reject_unmarked_and_interpolated_text() {
    for (body, expected) in [
        ("narrate(\"hello\")", "requires a stable `@id"),
        ("let n = 1\nnarrate(\"count ${n}\")", "read values with `#env.path`"),
    ] {
        let errors = errors(vec![source("story.hks", body)], true);
        assert!(errors.iter().any(|error| error.contains(expected)), "{body}: {errors:?}");
    }
    let mut policy = ProjectLinkPolicy::default();
    policy.require_text_ids(true);
    compile_project_with_policy(
        vec![source("story.hks", "narrate(@id(\"hello.1\") \"hello\")\n@id(\"hello.2\") \"narration\"")],
        &registry().manifest(),
        &policy,
    )
    .expect("marked text compiles");
}

#[test]
fn an_id_repeats_only_the_same_text_within_and_across_modules() {
    let errors_within = errors(
        vec![source("a.hks", "narrate(@id(\"dup\") \"one\")\nnarrate(@id(\"dup\") \"two\")")],
        false,
    );
    assert!(errors_within.iter().any(|error| error.contains("text id `dup` already marks different text")), "{errors_within:?}");
    let errors_across = errors(
        vec![
            source("a.hks", "narrate(@id(\"dup\") \"one\")"),
            source("b.hks", "narrate(@id(\"dup\") \"two\")"),
        ],
        false,
    );
    assert!(errors_across.iter().any(|error| error.contains("already marks different text in `a.hks`")), "{errors_across:?}");
    compile_project_with_policy(
        vec![
            source("a.hks", "narrate(@id(\"name\") \"Alice\")\nnarrate(@id(\"name\") \"Alice\")"),
            source("b.hks", "narrate(@id(\"name\") \"Alice\")"),
        ],
        &registry().manifest(),
        &ProjectLinkPolicy::default(),
    )
    .expect("one text may be marked wherever it appears");
}
