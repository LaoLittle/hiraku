use super::*;

#[test]
fn ui_storage_author_grants_cover_checkers_and_callbacks() {
    let path = "memory://storage_policy.hks";
    let source = r#"            box { button { text("Save") }.onClick {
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
    let ScreenNode::Button(button) = &screen.root_children()[0] else {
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
fn check_ui_entry_ignores_unrelated_story_and_ui_modules() {
    let sources = vec![
        hiraku_script::ScriptSource {
            path: "startup.hks".into(),
            namespace: None,
            source: "notARealNative()".into(),
        },
        hiraku_script::ScriptSource {
            path: "ui/common.hks".into(),
            namespace: None,
            source: "global fn label(t: String) -> UiNode { text(t) }".into(),
        },
        hiraku_script::ScriptSource {
            path: "ui/title.hks".into(),
            namespace: None,
            source: r#"
                global fn main() -> UiNode {
                    box {
                        button { @common.label("Start") }.onClick { story.goto(@super.startup) }
                    }
                }
            "#
            .into(),
        },
        hiraku_script::ScriptSource {
            path: "ui/broken.hks".into(),
            namespace: None,
            source: "global fn broken() -> UiNode { unknownWidget() }".into(),
        },
    ];
    let diags = check_ui_entry_project_source("ui/title.hks", &sources);
    assert!(
        diags.is_empty(),
        "single-entry UI check should succeed without checking unrelated modules: {diags:?}"
    );
}

#[test]
fn reactive_name_fallback_clears_ids_when_custom_names_are_shown() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://names.hks",
        r#"
                global var speaker = "alice"
                fn fallback(name: String) -> String {
                    if name == "alice" { return "" }
                    if name == "bob" { return "" }
                    return name
                }
                box { text(fallback(speaker)) }
            "#,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("name UI compiles");
    let ScreenNode::Text(text) = &screen.root_children()[0] else {
        panic!("expected text")
    };
    assert_eq!(text.text, "");
    let mut binding = text.reactive_text.clone().expect("reactive name");
    for (speaker, expected) in [("bob", ""), ("guest", "guest"), ("alice", "")] {
        binding
            .globals
            .insert("names.speaker".into(), Value::String(speaker.into()));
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
        let source = format!("box {{ {source} }}");
        assert!(
            validate_ui_source("memory://input_callback.hks", &source).is_err(),
            "invalid input callback compiled: {source}"
        );
    }
    for source in [
        "checkbox(false).onChange { value: Bool -> () }",
        "textInput(\"alice\").onChange { value: String -> () }.onCommit { value: String -> () }",
        "slider(0.5, 0.0, 1.0).onChange { value: Float -> () }.onCommit { value: Float -> () }",
    ] {
        let source = format!("box {{ {source} }}");
        validate_ui_source("memory://input_callback.hks", &source)
            .unwrap_or_else(|error| panic!("valid callback failed: {source}\n{error}"));
    }
}

#[test]
fn nonterminating_click_does_not_execute_during_mount() {
    let screen = evaluate_ui_component_named(
        "memory://callback.hks",
        "box { button { text(\"Run\") }.onClick { while true {} } }",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("mount does not evaluate onClick");
    let ScreenNode::Button(button) = &screen.root_children()[0] else {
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
    let ui_source = "@:context(modal: Modal<.{ label: TextTemplate }, Unit>) global fn card() -> UiNode { column { text(modal.props.label); button { text(\"OK\") }.onClick { modal.closer.close(()) } } }";
    let story = crate::script::project::compile_library_project(vec![
        hiraku_script::ScriptSource { path: "card.hks".into(), namespace: None, source: ui_source.into() },
        hiraku_script::ScriptSource {
            path: "story.hks".into(), namespace: None,
            source: "var name = \"爱丽丝\"\nui.open(@card.card, .{ label: \"#id[card]你好，#env.name\" })\n".into(),
        },
    ], RenderOptions::plain()).expect("TextTemplate is a UI boundary type");
    let code = crate::script::story::StoryProgram::Project { program: story.program.clone(), entry: story.paths["story.hks"] };
    let mut runtime = crate::script::story::StoryRuntime::new(code).unwrap();
    let arguments = (0..100).find_map(|_| match runtime.step().unwrap() {
        Some(crate::script::story::StoryRuntimeEvent::OpenUi { arguments, .. }) => Some(arguments),
        _ => None,
    }).expect("UI request");
    let sources = ui_project_sources("card.hks", ui_source, Vec::new()).unwrap();
    let manifest = ui_registry(&UiContext::default()).manifest();
    let mut models = crate::ui::UiModels::default();
    models.set_localization(crate::localization::Localization::load(&vfs, Some("zh-TW"), None).unwrap());
    let mut context = UiContext::default();
    context.update_models(&models);
    let screen = evaluate_ui_sources_with_args("card.hks", &sources.sources, context,
        &TextureCatalog::default(), &TermCatalog::default(), &arguments, &manifest).unwrap();
    let ScreenNode::Text(text) = &screen.root_children()[0] else { panic!("{:?}", screen.root_children()) };
    assert_eq!(hiraku_text::parse(&text.text).unwrap().text, "妳好，爱丽丝！");
}

#[test]
fn direct_ui_helper_with_close_callback_executes_body_while_ui_open_targets_stay_stubbed() {
    let shared_grid = r#"
global var page: Int = 3

global fn renderGrid(initialPage: Int, closer: Closer<Unit>) -> UiNode {
    var shown = initialPage
    if shown == 0 { shown = page }
    column {
        text("Page #env.shown")
        button { text("Delete") }.onClick {
            ui.open(@confirm.ask, .{ label: "Delete?" })
            ()
        }
        button { text("Back") }.onClick { closer.close(()) }
    }
}
"#;
    let load_screen = r#"
let .{ renderGrid } = @shared_grid

@:context(modal: Modal<Unit, Unit>)
global fn main() -> UiNode {
    renderGrid(0, modal.closer)
}
"#;
    // Referenced ONLY via `ui.open(@confirm.ask, ...)` from `shared-grid.hks`:
    // its screen-local initializer must NOT run when `ui/load.hks::main` mounts.
    let confirm_screen = r#"
global var must_not_init: Int = panic("ui.open target initializer must stay stubbed")

@:context(modal: Modal<.{ label: String }, Bool>)
global fn ask() -> UiNode {
    column {
        text(modal.props.label)
        button { text("Yes") }.onClick { modal.closer.close(true) }
        button { text("No") }.onClick { modal.closer.close(false) }
    }
}
"#;
    let title_screen = r#"
@:context(modal: Modal<Unit, Unit>)
global fn main() -> UiNode {
    column {
        button { text("Load") }.onClick { ui.open(@load.main, ()) }
        button { text("Close") }.onClick { modal.closer.close(()) }
    }
}
"#;

    let project_sources = vec![
        hiraku_script::ScriptSource {
            path: "ui/shared-grid.hks".into(),
            namespace: None,
            source: shared_grid.into(),
        },
        hiraku_script::ScriptSource {
            path: "ui/load.hks".into(),
            namespace: None,
            source: load_screen.into(),
        },
        hiraku_script::ScriptSource {
            path: "ui/confirm.hks".into(),
            namespace: None,
            source: confirm_screen.into(),
        },
        hiraku_script::ScriptSource {
            path: "ui/title.hks".into(),
            namespace: None,
            source: title_screen.into(),
        },
    ];

    // 1. Both full-project and single-entry UI checks must pass cleanly.
    let all_diags = check_ui_project_sources(project_sources.clone());
    assert!(all_diags.is_empty(), "expected 0 project UI diagnostics, got: {all_diags:?}");
    let load_diags = check_ui_entry_project_source("ui/load.hks", &project_sources);
    assert!(load_diags.is_empty(), "expected 0 load UI diagnostics, got: {load_diags:?}");
    let title_diags = check_ui_entry_project_source("ui/title.hks", &project_sources);
    assert!(title_diags.is_empty(), "expected 0 title UI diagnostics, got: {title_diags:?}");

    // 2. Runtime evaluation of `ui/load.hks::main` must execute `renderGrid` (never an
    //    `unreachable()` stub), read `shared-grid`'s `global var page = 3`, and NOT run
    //    `confirm.hks`'s screen-local initializer.
    let compiled = ui_project_sources("ui/load.hks", load_screen, project_sources).unwrap();
    let manifest = ui_registry(&UiContext::default()).manifest();
    let screen = evaluate_ui_sources_with_args(
        "ui/load.hks",
        &compiled.sources,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
        &manifest,
    )
    .expect("ui/load.hks::main must execute imported renderGrid without hitting unreachable()");
    let ScreenNode::Text(text) = &screen.root_children()[0] else {
        panic!("expected rendered text node from renderGrid, got {:?}", screen.root_children());
    };
    assert_eq!(hiraku_text::parse(&text.text).unwrap().text, "Page 3");
}

#[test]
fn choice_options_respects_explicit_align_and_defaults_to_stretch() {
    let mut choice_model = BTreeMap::new();
    choice_model.insert("prompt".into(), crate::state::StoredValue::String("Pick one".into()));
    choice_model.insert(
        "options".into(),
        crate::state::StoredValue::Array(vec![
            crate::state::StoredValue::String("Option A".into()),
            crate::state::StoredValue::String("Option B".into()),
        ]),
    );
    let mut story = BTreeMap::new();
    story.insert("choice".into(), crate::state::StoredValue::Map(choice_model));
    let ctx = UiContext::new(story);

    let centered_src = r#"
box {
    column {
        choiceOptions { index: Int, label: String ->
            button(index) { text(label) }.size(720, 72)
        }.gap(18).align(.center)
    }.gap(28).fill().align(.center).justify(.center)
}
"#;
    let screen = evaluate_ui_component_named(
        "memory://choice_centered.hks",
        centered_src,
        ctx.clone(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("centered choice screen evaluates");
    let ScreenNode::Column(outer) = &screen.root_children()[0] else {
        panic!("expected outer column");
    };
    let ScreenNode::Column(choice_col) = &outer.children[0] else {
        panic!("expected choiceOptions column");
    };
    assert_eq!(choice_col.layout.align, Some(crate::ui::Align::Center));

    let uncentered_src = r#"
box {
    column {
        choiceOptions { index: Int, label: String ->
            button(index) { text(label) }
        }.gap(18)
    }.size(960, 520)
}
"#;
    let uncentered_screen = evaluate_ui_component_named(
        "memory://choice_stretch.hks",
        uncentered_src,
        ctx,
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("uncentered choice screen evaluates");
    let ScreenNode::Column(outer2) = &uncentered_screen.root_children()[0] else {
        panic!("expected outer column");
    };
    let ScreenNode::Column(choice_col2) = &outer2.children[0] else {
        panic!("expected choiceOptions column");
    };
    assert_eq!(choice_col2.layout.align, Some(crate::ui::Align::Stretch));
}

#[test]
fn preferences_render_scale_query_setter_and_reactive_dependency() {
    use crate::storage::{PreferenceChange, UserSettings};

    let mut prefs = UserSettings::default();
    prefs.render_scale = 1.5;
    let ctx = UiContext::default().with_preferences(prefs);

    let source = r#"
box {
    text({ f"{preferences.renderScale()}" })
    button { text("2x") }.onClick { preferences.setRenderScale(2.0) }
}
"#;
    let screen = evaluate_ui_component_named(
        "memory://render_scale_prefs.hks",
        source,
        ctx,
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("renderScale UI screen evaluates");

    let ScreenNode::Text(label) = &screen.root_children()[0] else {
        panic!("expected text node");
    };
    assert_eq!(label.text, "1.5");
    let reactive = label.reactive_text.as_ref().expect("reactive text binding");
    assert!(
        reactive.dependencies.contains("\0service/preferences"),
        "preferences.renderScale() must register reactive dependency on preferences service"
    );

    let ScreenNode::Button(btn) = &screen.root_children()[1] else {
        panic!("expected button node");
    };
    let (effects, _) = evaluate_ui_callback(
        btn.on_click.as_ref().expect("onClick callback"),
        &BTreeMap::new(),
        &crate::ui::UiModels::default(),
    )
    .expect("setRenderScale(2.0) callback evaluates");
    assert_eq!(
        effects,
        [crate::ui::UiEffect::SetPreference(
            PreferenceChange::RenderScale(2.0)
        )]
    );

    // Invalid scales must fail cleanly when invoked in UI callbacks.
    for bad in ["0.0", "-1.0", "10.0"] {
        let bad_src = format!(
            "box {{ button {{ text(\"bad\") }}.onClick {{ preferences.setRenderScale({bad}) }} }}"
        );
        let bad_screen = evaluate_ui_component_named(
            "memory://bad_render_scale.hks",
            &bad_src,
            UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
        )
        .expect("screen with invalid setRenderScale callback compiles");
        let ScreenNode::Button(bad_btn) = &bad_screen.root_children()[0] else {
            panic!("expected button node");
        };
        let err = evaluate_ui_callback(
            bad_btn.on_click.as_ref().expect("onClick callback"),
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
        );
        assert!(err.is_err(), "expected setRenderScale({bad}) to fail");
    }
}

#[test]
fn ui_text_interpolation_enforces_display_and_rejects_uncalled_methods() {
    use crate::script::capabilities::system_time::TestClockGuard;

    let _guard = TestClockGuard::fixed(1_798_881_335_000, 480);
    let ok_src = r#"
struct Tag { name: String }
extend Tag: Display {
    fn toString(self) -> String { f"[{self.name}]" }
}
global fn view() -> UiNode {
    let now = time.local()
    let tag = Tag.{ name: "Clock" }
    box {
        text(f"{tag} {now}")
    }
}
"#;
    let screen = evaluate_ui_component_named(
        "memory://ui_display_ok.hks",
        ok_src,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
    )
    .expect("UI component with Display interpolation compiles and renders");
    let rendered = format!("{screen:?}");
    assert!(
        rendered.contains("[Clock] 2027-01-02T17:15:35+08:00"),
        "expected Display-formatted UI text, got: {rendered}"
    );

    for (bad_src, expected) in [
        (
            "global fn view() -> UiNode { let maybe: Int? = 1; box { text(f\"{maybe}\") } }",
            "does not conform to `Display`",
        ),
        (
            "global fn view() -> UiNode { let now = time.local(); box { text(f\"{now.toUtc}\") } }",
            "`toUtc` is a method of `DateTime`; call it as `now.toUtc()`",
        ),
        (
            "global fn view() -> UiNode { let now = time.local(); box { text(f\"{now.nonexistent}\") } }",
            "type `DateTime` has no field or property `nonexistent`",
        ),
    ] {
        let err = evaluate_ui_component_named(
            "memory://ui_display_bad.hks",
            bad_src,
            UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
        )
        .expect_err("invalid UI interpolation must fail to compile");
        assert!(
            err.to_string().contains(expected),
            "for `{bad_src}`, expected `{expected}`, got: {err}"
        );
    }
}
