
use super::*;
use crate::script::story_runtime::{ResponseDisposition, StoryRuntime, StoryRuntimeEvent};
use crate::script::{
    story::{ScriptRequestId, ScriptResponse},
    ui::UiPayload,
};
use hiraku_script::Value;

fn source(path: &str, source: &str) -> ScriptSource {
    ScriptSource {
        path: path.into(),
        namespace: None,
        source: source.into(),
    }
}

fn reply() -> ScriptSource {
    source(
        "ui/reply.ui.hks",
        r#"
            import ui.widgets.*
            type Result = .{ count: Int }
            @ui global fn reply(args: .{ prompt: String, delay: Duration }) -> UiNode {
                canvas {
                    button { text(args.prompt) }.onClick { ui.close(.{ count: 7 }) }
                }.after {}.time(args.delay)
            }
        "#,
    )
}

#[test]
fn component_record_contracts_check_relative_paths_and_declared_roles() {
    for call in [
        r#"ui.open("../ui/reply.ui.hks", .{ prompt: false, delay: 1ms })"#,
        r#"ui.open("../ui/reply.ui.hks", .{ prompt: "Question" })"#,
        r#"ui.open("../ui/reply.ui.hks", .{ prompt: "Question", delay: 1ms, extra: true })"#,
        r#"ui.open(.menu, .{ prompt: "Question", delay: 1 })"#,
        r#"let role: UiRole = .menu; ui.set(.menu, "ui/reply.ui.hks"); ui.set(role, "ui/reply.ui.hks")"#,
    ] {
        let diagnostics = crate::authoring::check_story_sources(vec![
            source("startup.hks", r#"ui.set(.menu, "ui/reply.ui.hks")"#),
            source("scripts/main.hks", call),
            reply(),
        ]);
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == hiraku_script::Severity::Error),
            "invalid component inputs must not acquire an Any escape: {call}"
        );
    }
}

#[test]
fn entry_contracts_follow_external_role_bindings_and_component_imports_only() {
    let sources = vec![
        source("chapter.hks", "let reply = ui.open(.menu, .{ prompt: \"Question\" }); let answer: String = reply.answer"),
        source("startup.hks", r#"ui.set(.menu, "ui/reply.ui.hks")"#),
        source("ui/reply.ui.hks", "import ui.widgets.*; import shared.forms.Reply; type Result = Reply; @ui global fn main(args: .{ prompt: String }) -> UiNode { canvas {} }"),
        source("lib/types.hks", "module shared.forms; global struct Reply { answer: String }"),
        source("ui/unvisited.ui.hks", "type Result = MissingType"),
        source("unfinished.hks", "global fn unfinished("),
    ];
    let mut index = RuntimeUiContracts::from_sources(&sources);
    let manifest = index.story_manifest(&sources, &[0], crate::script::capabilities::story_manifest()).unwrap();
    let open = hiraku_script::native::stable_builtin_id("ui.open");
    let signature = manifest.literal_signature("chapter.hks", open, "menu").unwrap();
    assert!(matches!(signature.result, ScriptType::Struct { .. }));
    assert!(matches!(&signature.parameters[1], ScriptType::Record(fields) if fields.get("prompt") == Some(&ScriptType::String)));
    assert!(manifest.literal_signature("startup.hks", hiraku_script::native::stable_builtin_id("ui.set"), "ui/reply.ui.hks").is_none());
    crate::script::project::compile_library_project_with_manifest(vec![sources[0].clone()], None, &manifest).unwrap();
    assert!(index.ui_project_sources(&sources, "ui/unvisited.ui.hks").is_err());
    assert!(UiContracts::prepare(&sources).is_err());
}

#[test]
fn ui_checks_story_library_neutrality_only_for_reachable_imports() {
    let sources = vec![
        source("ui/safe.ui.hks", "import ui.widgets.*; canvas {}"),
        source("ui/unsafe.ui.hks", "import ui.widgets.*; import save.status; canvas {}"),
        source("lib/status.hks", r#"module save.status; global fn occupied() -> Bool { storage.exists("slot") }"#),
    ];
    let mut index = RuntimeUiContracts::from_sources(&sources);
    let safe = index.ui_project_sources(&sources, "ui/safe.ui.hks").unwrap();
    assert!(!safe.sources.iter().any(|source| source.path == "lib/status.hks"));
    let error = index.ui_project_sources(&sources, "ui/unsafe.ui.hks").err().unwrap();
    assert!(error.contains("non-neutral Story library `lib/status.hks`"), "{error}");
}

#[test]
fn malformed_nominal_result_preserves_the_request_until_a_valid_reply() {
    let project = crate::script::project::compile_library_project_checked(vec![
            source("main.hks", r#"
                global var answer: Int = 0
                let response = ui.open("ui/reply.ui.hks", .{ prompt: "Question", delay: 0.000000001s })
                answer = response.count
                log(answer.toString())
            "#),
            reply(),
        ]).unwrap();
    let native = project.program.native_manifest.clone();
    let signature = native
        .literal_signature(
            "main.hks",
            hiraku_script::native::stable_builtin_id("ui.open"),
            "ui/reply.ui.hks",
        )
        .unwrap();
    let ScriptType::Struct { name, .. } = signature.result else {
        panic!("component Result remains nominal")
    };
    let reply_value = |count| Value::Typed {
        type_id: name,
        value: Box::new(Value::Map(BTreeMap::from([("count".into(), count)]))),
    };
    let invalid = UiPayload::encode(
        &reply_value(Value::String("wrong".into())),
        native.symbols(),
    )
    .unwrap();
    let valid = UiPayload::encode(&reply_value(Value::Int(7)), native.symbols()).unwrap();
    let entry = project.paths["main.hks"];
    let mut runtime = StoryRuntime::new(crate::script::project::StoryProgram::Project {
        program: project.program,
        entry,
    })
    .unwrap();
    let expected_input = UiPayload::plain(&Value::Map(BTreeMap::from([
        ("prompt".into(), Value::String("Question".into())),
        (
            "delay".into(),
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(1)),
        ),
    ])))
    .unwrap();
    assert!(
        matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::OpenUi { arguments, .. })
            if arguments.as_slice() == std::slice::from_ref(&expected_input))
    );
    let request = ScriptRequestId(7);
    runtime.bind_boundary_request(request).unwrap();
    let before = runtime.snapshot().unwrap();
    let malformed: UiPayload = hiraku_script::hson::from_str("[1, 2, 3]").unwrap();
    for response in [
        ScriptResponse::Continue,
        ScriptResponse::Choice(crate::state::StoredValue::Int(0)),
        ScriptResponse::UiResult(malformed),
        ScriptResponse::UiResult(invalid),
    ] {
        if let ScriptResponse::UiResult(payload) = &response {
            assert!(!runtime.prepare_ui_response(request, payload));
        }
        assert_eq!(
            runtime.consume_response(request, &response).unwrap(),
            ResponseDisposition::Rejected
        );
        assert_eq!(runtime.pending_request(), Some(request));
        assert_eq!(runtime.snapshot().unwrap(), before);
    }
    assert!(!runtime.prepare_ui_response(ScriptRequestId(8), &valid));
    assert!(runtime.prepare_ui_response(request, &valid));
    assert_eq!(
        runtime.snapshot().unwrap(),
        before,
        "preparation cannot resume execution"
    );
    assert_eq!(
        runtime.export_global("answer").unwrap(),
        Some(Value::Int(0))
    );
    let different = UiPayload::encode(&reply_value(Value::Int(8)), native.symbols()).unwrap();
    assert_eq!(
        runtime
            .consume_response(request, &ScriptResponse::UiResult(different))
            .unwrap(),
        ResponseDisposition::Rejected
    );
    assert_eq!(
        runtime
            .consume_response(request, &ScriptResponse::UiResult(valid))
            .unwrap(),
        ResponseDisposition::BoundaryResumed
    );
    assert!(
        matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(super::super::capabilities::StoryEffect::Log(value))) if value == "7")
    );
    assert_eq!(runtime.export_globals().unwrap()["answer"], Value::Int(7));
}
