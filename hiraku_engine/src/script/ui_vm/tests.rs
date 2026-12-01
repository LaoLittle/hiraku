use super::*;

#[test]
fn ui_storage_author_grants_cover_checkers_and_callbacks() {
    let path = "memory://storage-policy.ui.hks";
    let source = r#"import ui.widgets.*
            canvas { button { text("Save") }.onClick {
                storage.save("policy-test")
                storage.load("policy-test")
                storage.delete("policy-test")
            } }
        "#;
    assert!(check_ui_source(path, source).is_empty());
    assert!(
        check_ui_project_sources(vec![hiraku_script::ScriptSource {
            path: path.into(),
            namespace: None,
            source: source.into(),
        }])
        .is_empty()
    );
    let screen = evaluate_ui_component_named(
        path,
        source,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("UI callbacks compile with host-granted queued storage authority");
    let ScreenNode::Button(button) = &screen.children[0] else {
        panic!("storage button")
    };
    let (effects, _) = evaluate_ui_callback(
        button.on_click.as_ref().unwrap(),
        &BTreeMap::new(),
        &crate::ui::UiModels::default(),
    )
    .expect("queued callback runs without performing filesystem mutations");
    assert_eq!(
        effects,
        [
            UiEffect::Save {
                slot: "policy-test".into()
            },
            UiEffect::Load {
                slot: "policy-test".into()
            },
            UiEffect::DeleteSave {
                slot: "policy-test".into()
            },
        ]
    );
}

#[test]
fn reactive_name_fallback_clears_ids_when_custom_names_are_shown() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://names.ui.hks",
        r#"
                import ui.widgets.*
                global var speaker = "alice"
                fn fallback(name: String) -> String {
                    if name == "alice" { return "" }
                    if name == "bob" { return "" }
                    return name
                }
                canvas { text(${fallback(speaker)}) }
            "#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("name UI compiles");
    let ScreenNode::Text(text) = &screen.children[0] else {
        panic!("expected text")
    };
    assert_eq!(text.text, "");
    let mut binding = text.reactive_text.clone().expect("reactive name");
    for (speaker, expected) in [("bob", ""), ("guest", "guest"), ("alice", "")] {
        binding
            .globals
            .insert("speaker".into(), Value::String(speaker.into()));
        assert_eq!(
            evaluate_ui_reactive_binding(&binding, &crate::ui::UiModels::default())
                .expect("name evaluates"),
            Value::String(expected.into())
        );
    }
}

#[test]
fn input_callback_shapes_are_checked_during_offline_compilation() {
    for source in [
        "checkbox(false).onChange { () }",
        "checkbox(false).onChange { value: Int -> () }",
        "checkbox(false).onChange { value: Bool, name: String -> () }",
        "checkbox(false).onChange { value: Bool -> value }",
        "textInput(\"alice\").onCommit { value: String -> value }",
        "slider(0.5, 0.0, 1.0).onCommit { value: Float -> 1 }",
    ] {
        let source = format!("import ui.widgets.*\nscreen {{ {source} }}");
        assert!(
            validate_ui_source("memory://input_callback.ui.hks", &source).is_err(),
            "invalid input callback compiled: {source}"
        );
    }
    for source in [
        "checkbox(false).onChange { value: Bool -> () }",
        "textInput(\"alice\").onChange { value: String -> () }.onCommit { value: String -> () }",
        "slider(0.5, 0.0, 1.0).onChange { value: Float -> () }.onCommit { value: Float -> () }",
    ] {
        let source = format!("import ui.widgets.*\nscreen {{ {source} }}");
        validate_ui_source("memory://input_callback.ui.hks", &source)
            .unwrap_or_else(|error| panic!("valid callback failed: {source}\n{error}"));
    }
}

#[test]
fn nonterminating_click_does_not_execute_during_mount() {
    let screen = evaluate_ui_component_named(
        "memory://callback.ui.hks",
        "import ui.widgets.*\nscreen { button { text(\"Run\") }.onClick { while true {} } }",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("mount does not evaluate onClick");
    let ScreenNode::Button(button) = &screen.children[0] else {
        panic!("expected button")
    };
    let error = evaluate_ui_callback(
        button.on_click.as_ref().expect("callback retained"),
        &BTreeMap::new(),
        &crate::ui::UiModels::default(),
    )
    .expect_err("click budget must terminate evaluation");
    assert!(error.to_string().contains("instruction budget"));
}

#[test]
fn story_text_templates_cross_the_ui_boundary_and_render_in_the_ui_language() {
    let (_directory, vfs) = crate::localization::tests::project(Some("id,original,zh-TW\ncard,你好，#env.name,妳好，#env.name！\n"));
    let ui_source = "import ui.widgets.*\ntype Result = Unit\n@ui global fn card(args: .{ label: TextTemplate }) -> UiNode { screen { text(args.label) } }";
    let story = crate::script::project::compile_library_project(vec![
        hiraku_script::ScriptSource { path: "card.ui.hks".into(), namespace: None, source: ui_source.into() },
        hiraku_script::ScriptSource {
            path: "story.hks".into(), namespace: None,
            source: "var name = \"爱丽丝\"\nui.open(\"card.ui.hks\", .{ label: @id(\"card\") \"你好，#env.name\" })\n".into(),
        },
    ], RenderOptions::plain()).expect("TextTemplate is a UI boundary type");
    let code = crate::script::story::StoryProgram::Project { program: story.program.clone(), entry: story.paths["story.hks"] };
    let mut runtime = crate::script::story::StoryRuntime::new(code).unwrap();
    let arguments = (0..100).find_map(|_| match runtime.step().unwrap() {
        Some(crate::script::story::StoryRuntimeEvent::OpenUi { arguments, .. }) => Some(arguments),
        _ => None,
    }).expect("UI request");
    let sources = ui_project_sources("card.ui.hks", ui_source, Vec::new()).unwrap();
    let manifest = sources.contracts
        .manifest(ui_registry(&UiContext::default()).manifest(), crate::authoring::ScriptDomain::Ui).unwrap();
    let manifest = sources.contracts.entry_manifest(manifest, "card.ui.hks");
    let mut models = crate::ui::UiModels::default();
    models.set_localization(crate::localization::Localization::load(&vfs, Some("zh-TW"), None).unwrap());
    let mut context = UiContext::default();
    context.update_models(&models);
    let screen = evaluate_ui_sources_with_args("card.ui.hks", &sources.sources, context,
        &TextureCatalog::default(), &TermCatalog::default(), &arguments, &manifest).unwrap();
    let [ScreenNode::Text(text)] = screen.children.as_slice() else { panic!("{:?}", screen.children) };
    assert_eq!(hiraku_text::parse(&text.text).unwrap().text, "妳好，爱丽丝！");
}
