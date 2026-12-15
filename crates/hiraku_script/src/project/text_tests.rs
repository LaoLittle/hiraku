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
fn auto_hash_salt_and_explicit_ids_reach_native_with_only_referenced_env_values() {
    let registry = registry();
    let story = r##"global var player = .{ name: "Alice", level: 3 }
let unrelated = "secret"
narrate("#env.player.name, level #env.player.level")
narrate("same")
narrate("same")
narrate("#id(1)same")
narrate("#id(\"intro.001\")#env.player.name, level #env.player.level")
"##;
    let mut texts = TranslatableTextCollector::default();
    let project = compile_project_with_hir_pass(
        vec![source("story.hks", story)],
        &registry.manifest(),
        &mut texts,
    )
    .expect("compiles");
    let expected_auto_env = crate::hir::auto_text_id("story.hks", "#env.player.name, level #env.player.level", 1);
    let expected_same_1 = crate::hir::auto_text_id("story.hks", "same", 1);
    let expected_same_2 = crate::hir::auto_text_id("story.hks", "same", 2);
    let expected_salt = crate::hir::salted_text_id("story.hks", "same", 1);
    assert_eq!(expected_auto_env, crate::hir::auto_text_id("hdp://main.hdp/story.hks", "#env.player.name, level #env.player.level", 1));
    assert_ne!(expected_same_1, expected_same_2);
    assert_ne!(expected_same_1, expected_salt);
    let output = run(project, "story.hks", &registry);
    let captures = BTreeMap::from([
        ("player.level".to_owned(), Value::Int(3)),
        ("player.name".to_owned(), Value::String("Alice".into())),
    ]);
    assert_eq!(
        output,
        [
            TemplateValue {
                source: "#env.player.name, level #env.player.level".into(),
                captures: captures.clone().into(),
                id: Some(expected_auto_env.clone()),
            },
            TemplateValue {
                source: "same".into(),
                captures: BTreeMap::new().into(),
                id: Some(expected_same_1.clone()),
            },
            TemplateValue {
                source: "same".into(),
                captures: BTreeMap::new().into(),
                id: Some(expected_same_2.clone()),
            },
            TemplateValue {
                source: "same".into(),
                captures: BTreeMap::new().into(),
                id: Some(expected_salt.clone()),
            },
            TemplateValue {
                source: "#env.player.name, level #env.player.level".into(),
                captures: captures.into(),
                id: Some("intro.001".into()),
            },
        ]
    );
    let collected = &texts.modules["story.hks"];
    assert_eq!(collected.len(), 5);
    assert_eq!(collected[0].id.as_deref(), Some(expected_auto_env.as_str()));
    assert_eq!(collected[0].env_paths, ["player.name", "player.level"]);
    assert_eq!(collected[3].source, "same");
    assert_eq!(collected[4].id.as_deref(), Some("intro.001"));
    assert_eq!(collected[4].source, "#env.player.name, level #env.player.level");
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
fn interpolated_literals_are_strings_and_legacy_at_id_is_rejected() {
    let registry = registry();
    let project = compile_project(
        vec![source("story.hks", "let n = 1\nnarrate(\"count ${n}\")")],
        &registry.manifest(),
    )
    .expect("interpolated text compiles");
    assert_eq!(run(project, "story.hks", &registry), [TemplateValue::from("count 1")]);
    for (body, expected) in [
        ("narrate(@id(\"count.1\") \"hello\")", "`@id(...)` has been removed"),
        ("narrate(\"#id(\\\"\\\")hello\")", "must not be empty"),
    ] {
        let errors = errors(vec![source("story.hks", body)], false);
        assert!(errors.iter().any(|error| error.contains(expected)), "{body}: {errors:?}");
    }
}

#[test]
fn required_ids_auto_hash_plain_text_and_reject_interpolated_text() {
    let errors = errors(vec![source("story.hks", "let n = 1\nnarrate(\"count ${n}\")")], true);
    assert!(errors.iter().any(|error| error.contains("read values with `#env.path`")), "{errors:?}");
    let mut policy = ProjectLinkPolicy::default();
    policy.require_text_ids(true);
    compile_project_with_policy(
        vec![source("story.hks", "narrate(\"hello\")\n\"narration\"")],
        &registry().manifest(),
        &policy,
    )
    .expect("plain text auto-hashes and compiles");
}

#[test]
fn an_id_repeats_only_the_same_text_within_and_across_modules() {
    let errors_within = errors(
        vec![source("a.hks", "narrate('#id(\"dup\")one')\nnarrate('#id(\"dup\")two')")],
        false,
    );
    assert!(errors_within.iter().any(|error| error.contains("text id `dup` already marks different text")), "{errors_within:?}");
    let errors_across = errors(
        vec![
            source("a.hks", "narrate('#id(\"dup\")one')"),
            source("b.hks", "narrate('#id(\"dup\")two')"),
        ],
        false,
    );
    assert!(errors_across.iter().any(|error| error.contains("already marks different text in `a.hks`")), "{errors_across:?}");
    compile_project_with_policy(
        vec![
            source("a.hks", "narrate('#id(\"name\")Alice')\nnarrate('#id(\"name\")Alice')"),
            source("b.hks", "narrate('#id(\"name\")Alice')"),
        ],
        &registry().manifest(),
        &ProjectLinkPolicy::default(),
    )
    .expect("one text may be marked wherever it appears");
}
