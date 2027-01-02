
use super::*;
use crate::script::execution_runtime::{ExecutionEvent, ExecutionRuntime};

fn rendered_argument(call: &hiraku_script::BuiltinCall) -> &str {
    call.arguments
        .iter()
        .find_map(|argument| match &argument.value {
            Value::String(value) => Some(value.as_str()),
            Value::TextTemplate(value) => Some(value.source.as_str()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected text argument in {call:?}"))
}

#[test]
fn imported_env_paths_capture_authored_keys_for_translation() {
    for (binding, path) in [
        ("let characters = @characters", "characters.actor.name"),
        ("let .{ actor } = @characters", "actor.name"),
    ] {
        let project = crate::script::project::compile_library_project(
            vec![
                hiraku_script::ScriptSource {
                    path: "characters.hks".into(),
                    namespace: None,
                    source: "global let actor = .{ name: \"Alice\" }".into(),
                },
                hiraku_script::ScriptSource {
                    path: "story.hks".into(),
                    namespace: None,
                    source: format!("{binding}\nnarrate(\"#id[story.001]#env.{path}\")"),
                },
            ],
            hiraku_script::RenderOptions::plain(),
        )
        .unwrap();
        let mut runtime = ExecutionRuntime::new(crate::script::story::StoryProgram::Project {
            entry: project.paths["story.hks"],
            program: project.program,
        })
        .unwrap();
        let call = (0..200)
            .find_map(|_| match runtime.step().unwrap() {
                Some(ExecutionEvent::Call { call, .. }) => Some(call),
                _ => None,
            })
            .expect("narration");
        assert_eq!(hiraku_text::parse(rendered_argument(&call)).unwrap().text, "Alice");
        let records = runtime.take_text_records();
        let [record] = records.as_slice() else { panic!("one text record") };
        assert_eq!(record.text.key.as_deref(), Some("story.001"));
        assert_eq!(record.text.context.values.keys().collect::<Vec<_>>(), [path]);
        let translated = record
            .text
            .render_with(|_, _| Ok(format!("Translated #env.{path}")))
            .unwrap();
        assert_eq!(translated.text, "Translated Alice");
    }
}

#[test]
fn story_templates_capture_local_values_before_host_dispatch() {
    let program = crate::script::story::compile_story_bytecode(
        "memory://alice.hks",
        r##"fn line(a: Int, unused: Int) { narrate("#let v = env.a;It's #v") }
line(1, 2)
"##,
    )
    .expect("story compiles");
    let mut runtime = ExecutionRuntime::new(program).expect("runtime");
    let call = (0..500)
        .find_map(|_| match runtime.step().expect("story evaluates") {
            Some(ExecutionEvent::Call { call, .. }) => Some(call),
            _ => None,
        })
        .expect("narration");
    assert_eq!(hiraku_text::parse(rendered_argument(&call)).expect("render").text, "It's 1");
    let records = runtime.take_text_records();
    let captured = records
        .iter()
        .find(|record| record.text.source.contains("env.a"))
        .expect("original source survives wrapper evaluation");
    assert_eq!(
        captured.text.context.values.keys().collect::<Vec<_>>(),
        ["a"],
        "only referenced values are captured"
    );
    assert_eq!(
        captured
            .text
            .render_with(|_, _| Ok("Translated #env.a".into()))
            .expect("translation uses captured local")
            .text,
        "Translated 1"
    );
}

#[test]
fn translated_lines_keep_values_frozen_at_issue_time() {
    use crate::script::story::{StoryRuntime, StoryRuntimeEvent};
    let code = crate::script::story::compile_story_bytecode(
        "capture_cache.hks",
        r#"
            global var player = .{ name: "Alice" }
            let alias = player
            narrate("First #env.player.name")
            alias.name = "Bob"
            narrate("Second #env.player.name")
            fn line(player: String) { narrate("Third #env.player") }
            line("Carol")
        "#,
    )
    .expect("compile");
    let mut runtime = StoryRuntime::new(code).expect("runtime");
    let mut texts = Vec::new();
    let mut completed = false;
    for _ in 0..1000 {
        let event = runtime.step().expect("evaluate");
        texts.extend(
            runtime
                .take_text_records()
                .into_iter()
                .map(|record| record.text),
        );
        match event {
            Some(StoryRuntimeEvent::Completed(_)) => {
                completed = true;
                break;
            }
            Some(StoryRuntimeEvent::Wait(_)) => runtime.resume(Value::Unit).expect("advance"),
            Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                runtime
                    .complete_task_effect(instance)
                    .expect("complete effect");
            }
            Some(StoryRuntimeEvent::Effect(_)) | None => {}
            event => panic!("unexpected {event:?}"),
        }
    }
    assert!(completed);
    let bytes = hiraku_script::hson::to_vec(&texts).expect("save captured text");
    let texts: Vec<LocalizableText> =
        hiraku_script::hson::from_slice(&bytes).expect("restore captured text");
    for (source, translation, expected) in [
        ("First #env.player.name", "#env.player.name", "Alice"),
        ("Second #env.player.name", "#env.player.name", "Bob"),
        ("Third #env.player", "#env.player", "Carol"),
    ] {
        let text = texts
            .iter()
            .find(|text| text.source == source)
            .expect("recorded line");
        assert_eq!(
            text.render_with(|_, _| Ok(translation.into()))
                .expect("translate")
                .text,
            expected
        );
    }
}

#[test]
fn dialogue_templates_and_fstrings_enforce_display_and_render_localized_values() {
    use crate::script::capabilities::system_time::TestClockGuard;
    use crate::script::story::{StoryRuntime, StoryRuntimeEvent};

    // 2027-01-02T09:15:35Z at UTC+8 -> 2027-01-02T17:15:35+08:00
    let _guard = TestClockGuard::fixed(1_798_881_335_000, 480);
    let source = r##"
struct Title { label: String }
extend Title: Display {
    fn toString(self) -> String { f"<{self.label}>" }
}
global let stamp = time.local()
global let badge = Title.{ label: "Captain" }
"Alice": "#id[line.env]Saved #env.stamp by #env.badge"
"Alice": f"Now {stamp} ({badge})"
"##;
    let code = crate::script::story::compile_story_bytecode("display_dialogue.hks", source)
        .expect("Display dialogue compiles");
    let mut runtime = StoryRuntime::new(code).expect("story runtime");
    let mut spoken = Vec::new();
    let mut records = Vec::new();
    for _ in 0..128 {
        match runtime.step().expect("step") {
            Some(StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Say {
                text,
                ..
            })) => {
                spoken.push(text);
                records.extend(runtime.take_text_records());
            }
            Some(StoryRuntimeEvent::Wait(_)) => runtime.resume(Value::Unit).expect("advance"),
            Some(StoryRuntimeEvent::Completed(_)) => break,
            Some(_) | None => {}
        }
    }
    let plain: Vec<String> = spoken
        .iter()
        .map(|line| hiraku_text::parse(line).expect("parse rendered markup").text)
        .collect();
    assert_eq!(
        plain,
        vec![
            "Saved 2027-01-02T17:15:35+08:00 by <Captain>",
            "Now 2027-01-02T17:15:35+08:00 (<Captain>)",
        ]
    );
    let localized = records
        .iter()
        .find(|r| r.text.key.as_deref() == Some("line.env"))
        .expect("recorded localized #env line")
        .text
        .render_with(|_, _| Ok("保存于 #env.stamp (#env.badge)".into()))
        .expect("localized render");
    assert_eq!(localized.text, "保存于 2027-01-02T17:15:35+08:00 (<Captain>)");

    // Non-Display types must fail compile on both dialogue f-strings and `#env`.
    for bad in [
        "let maybe: Int? = 1\n\"Alice\": f\"v={maybe}\"",
        "global let maybe: Int? = 1\n\"Alice\": \"v=#env.maybe\"",
    ] {
        let err = crate::script::story::compile_story_bytecode("bad_display.hks", bad)
            .expect_err("non-Display dialogue interpolation must fail");
        assert!(
            err.to_string().contains("does not conform to `Display`"),
            "{bad}: {err}"
        );
    }
}
