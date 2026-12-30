use super::*;

fn mount(source: &str) -> ScreenSpec {
    evaluate_ui_component_named_with_args(
        "memory://cache.hks", source, UiContext::default(),
        &TextureCatalog::default(), &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    ).unwrap()
}

#[test]
fn mount_state_remains_private_when_sources_change() {
    let source = "global var name = \"alice\"; box { textInput(name).onChange { value: String -> name = value } }";
    let first = mount(source);
    let second = mount(source);
    let left = first.composition.as_ref().unwrap();
    let ScreenNode::Input(input) = &first.root_children()[0] else { panic!("input") };
    let (_, local) = evaluate_ui_callback_with_args(
        input.on_change.as_ref().unwrap(), &BTreeMap::new(), &crate::ui::UiModels::default(),
        vec![Value::String("bob".into())],
    ).unwrap();
    let updated = left.render(&local, &TextureCatalog::default(), &TermCatalog::default()).unwrap();
    let ScreenNode::Input(updated) = &updated.root_children()[0] else { panic!("updated input") };
    assert_eq!(updated.value, StoredValue::String("bob".into()));
    let ScreenNode::Input(untouched) = &second.root_children()[0] else { panic!("second input") };
    assert_eq!(untouched.value, StoredValue::String("alice".into()));
    let third = mount(source);
    let ScreenNode::Input(fresh) = &third.root_children()[0] else { panic!("fresh input") };
    assert_eq!(fresh.value, StoredValue::String("alice".into()));
    let changed = mount(&source.replace("alice", "carol"));
    let ScreenNode::Input(changed) = &changed.root_children()[0] else { panic!("changed input") };
    assert_eq!(changed.value, StoredValue::String("carol".into()));
}

#[test]
fn font_query_only_exposes_families_from_the_captured_renderer() {
    let screen = mount(r#"        box {
            let families = fonts.fixedPitchFamilies("preview")
            if count(families) > 0 { text("preview").fontFamily(item(families, 0)) }
        }"#);
    assert!(screen.root_children().is_empty());
    let composition = screen.composition.unwrap();
    let mut models = crate::ui::UiModels::default();
    const FAMILY: &str = "Printer's \"Mono\"";
    models.fixed_pitch_families = crate::fonts::embedded_test_family(FAMILY);
    models.invalidate_service("fonts");
    assert!(composition.models_changed(&models));
    let composition = composition.with_models(&models);
    assert!(!composition.models_changed(&models));
    let rendered = composition.render(&Default::default(), &TextureCatalog::default(), &TermCatalog::default()).unwrap();
    assert!(matches!(rendered.root_children(), [ScreenNode::Text(text)] if text.layout.font_family.as_deref() == Some(FAMILY)));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn rendered_profile_subscriptions_follow_values_and_branch_keys() {
    // Profile storage is process-wide. Never read/write the developer's
    // profile or change the working directory of other tests.
    const CHILD: &str = "HIRAKU_UI_PROFILE_SUBSCRIPTIONS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let root = std::env::temp_dir().join(format!("hiraku-ui-profile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let test = format!("{}::rendered_profile_subscriptions_follow_values_and_branch_keys",
            module_path!().split_once("::").unwrap().1);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"]).current_dir(&root).env(CHILD, "1").status();
        std::fs::remove_dir_all(root).unwrap();
        assert!(status.unwrap().success());
        return;
    }
    use crate::storage::profile;
    let mut current = mount(r#"        box {
            if profile.read("alternate") ?: default() {
                if (profile.read<Int>("count") ?: default()) > 0 { text("Counted") }
            } else {
                let language = profile.read("language") ?: "en"
                let opacity = profile.read("opacity") ?: 0.5
                let visible = profile.read("visible") ?: true
                if language == "en" && opacity == 0.5 && visible { text("Visible") }
            }
        }"#).composition.unwrap();
    let mut models = crate::ui::UiModels::default();
    let mut publish = |key: &str, value: Value, changed: bool| {
        profile::write_object(key, &value, &Default::default()).unwrap();
        models.invalidate_service("profile");
        assert_eq!(current.models_changed(&models), changed, "{key}");
        if changed {
            current = current.with_models(&models)
                .render(&BTreeMap::new(), &TextureCatalog::default(), &TermCatalog::default())
                .unwrap().composition.unwrap();
        }
    };
    publish("hiraku/read/story/0", Value::Int(1), false);
    publish("count", Value::Int(3), false);
    publish("language", Value::String("en".into()), true); // missing -> present invalidates once
    publish("language", Value::String("en".into()), false); // unchanged scalar does not re-render
    publish("language", Value::String("jp".into()), true);
    publish("opacity", Value::Number(0.0), true);
    publish("visible", Value::Bool(false), true);
    publish("alternate", Value::Bool(true), true);
    publish("language", Value::String("cn".into()), false);
    publish("count", Value::Int(0), true);

    let initial = mount(r#"        global var alternate = false
        box { if alternate { if (profile.read<Int>("visible") ?: default()) > 0 { text("Counted") } } }
    "#).composition.unwrap();
    let local = BTreeMap::from([("cache.alternate".into(), Value::Bool(true))]);
    let attempted = std::sync::Arc::new(initial.with_models(&models));
    assert!(attempted.render(&local, &TextureCatalog::default(), &TermCatalog::default()).is_err());
    let failed = attempted.failed_render();
    assert!(!failed.models_changed(&models));
    profile::write_int("visible", 2).unwrap();
    models.invalidate_service("profile");
    assert!(failed.models_changed(&models), "a failed branch can recover when its new key is fixed");
    assert!(failed.with_models(&models).render(&local, &TextureCatalog::default(), &TermCatalog::default()).is_ok());
}

#[test]
fn profile_probe_memoizes_clean_and_cold_revisions() {
    use super::evaluation::{ProfileReads, ProfileSubscription};
    let mut reads = ProfileReads::default();
    reads.record("shared".into(), None);
    reads.record("shared".into(), None);
    let ProfileSubscription::Observed(snapshot) = reads.into() else { panic!("observed key") };
    assert!(!snapshot.changed(1, |key| { assert_eq!(key, "shared"); Ok(None) }));
    assert!(!snapshot.changed(1, |_| panic!("same clean revision probed twice")));
    assert!(snapshot.changed(2, |_| Ok(Some(Value::Int(0)))), "missing -> present changes subscription");
    assert!(snapshot.changed(3, |_| Err(NativeError::WouldBlock)));
    assert!(snapshot.changed(3, |_| panic!("same cold revision probed twice")));
}

#[test]
fn entries_select_only_their_dependencies_and_reuse_preparation() {
    let root = std::env::temp_dir().join(format!(
        "hiraku_ui_dep_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let ui_dir = root.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(
        ui_dir.join("shared_menu.hks"),
        "let labels = @labels\nglobal fn menu() -> UiNode { box { text(labels.label()) } }",
    )
    .unwrap();
    std::fs::write(
        ui_dir.join("shared_title.hks"),
        "global fn title() -> UiNode { box { text(\"title\") } }",
    )
    .unwrap();
    std::fs::write(
        ui_dir.join("labels.hks"),
        "global fn label() -> String { \"shared\" }",
    )
    .unwrap();
    let vfs = crate::vfs::HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
    let first = crate::script::project::ui_project_sources(&vfs, "ui.shared_menu::menu").unwrap();
    let second =
        crate::script::project::ui_project_sources(&vfs, "ui.shared_title::title").unwrap();
    let reopened =
        crate::script::project::ui_project_sources(&vfs, "ui.shared_menu::menu").unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &reopened));
    for (project, entry, other) in [
        (&first, "ui/shared_menu.hks", "ui/shared_title.hks"),
        (&second, "ui/shared_title.hks", "ui/shared_menu.hks"),
    ] {
        let paths = project
            .sources
            .iter()
            .map(|source| source.path.as_str())
            .collect::<Vec<_>>();
        assert!(paths.contains(&entry), "{paths:?}");
        assert_eq!(paths.contains(&"ui/labels.hks"), entry == "ui/shared_menu.hks");
        assert!(!paths.contains(&other), "{paths:?}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pure_state_ui_recomposes_in_frame_while_profile_reading_ui_uses_the_io_path() {
    // Only composition-time host storage reads require the asynchronous path.
    // The profile branches below are never taken, so no test touches storage.
    let pure = mount(r#"        global var count = 0
        global var label = "a"
        box {
            text(label)
            if count > 0 { text("counted") }
            button { text("Add") }.onClick { count = count + 1; label = "b" }
        }"#).composition.unwrap();
    assert!(!pure.requires_io(), "state-only UIs must recompose synchronously");
    let local = BTreeMap::from([("cache.count".into(), Value::Int(2))]);
    pure.render(&local, &TextureCatalog::default(), &TermCatalog::default())
        .expect("pure recomposition renders in-frame");

    let callbacks_only = mount(r#"        global var count = 0
        box {
            button { text("save") }.onClick { profile.write("count", count); count = profile.read<Int>("count") ?: 0 }
        }"#).composition.unwrap();
    assert!(!callbacks_only.requires_io(), "handler-only storage access must not gate recomposition");

    let reading = mount(r#"        global var show = false
        box { if show { text(profile.read("language") ?: "en") } }"#).composition.unwrap();
    assert!(reading.requires_io(), "composition-time profile reads keep the I/O path");
}

#[test]
fn ui_callback_captures_only_transitively_reached_globals() {
    let source = r#"
global var glyphAge: Duration = 0s
global var iconFaderMask: List<Int> = [1, 2, 3, 4, 5]
global var clicks: Int = 0

fn bumpClicks() {
    clicks = clicks + 1
}

box {
    button { text("Prev") }
        .enabled(history.canPreviousScene)
        .onClick { sfx("ui/ok") }
    button { text("Bump") }
        .onClick { bumpClicks() }
}.onUpdate { dt: Duration ->
    glyphAge = glyphAge + dt
}
"#;
    let context = UiContext::new(BTreeMap::from([
        ("history".into(), crate::scene::initial_history_model(None)),
    ]));
    let screen = evaluate_ui_component_named_with_args(
        "memory://cb_scope.hks",
        source,
        context,
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("screen renders");

    let on_update = screen.on_update.as_ref().expect("onUpdate callback");
    assert!(
        on_update.required_globals.contains("cb_scope.glyphAge"),
        "onUpdate must capture glyphAge: {:?}",
        on_update.required_globals
    );
    assert!(
        !on_update.required_globals.contains("history"),
        "onUpdate must NOT capture unrelated `history`: {:?}",
        on_update.required_globals
    );
    assert!(
        !on_update.required_globals.contains("cb_scope.iconFaderMask"),
        "onUpdate must NOT capture unrelated `iconFaderMask`: {:?}",
        on_update.required_globals
    );
    assert!(
        !on_update.required_globals.contains("cb_scope.clicks"),
        "onUpdate must NOT capture unrelated `clicks`: {:?}",
        on_update.required_globals
    );

    let ScreenNode::Button(prev_btn) = &screen.root_children()[0] else {
        panic!("expected prev button");
    };
    let prev_click = prev_btn.on_click.as_ref().expect("prev onClick");
    assert!(
        prev_click.required_globals.is_empty(),
        "sfx-only onClick must capture zero globals, got: {:?}",
        prev_click.required_globals
    );
    assert!(prev_click.globals.is_empty());

    let ScreenNode::Button(bump_btn) = &screen.root_children()[1] else {
        panic!("expected bump button");
    };
    let bump_click = bump_btn.on_click.as_ref().expect("bump onClick");
    assert_eq!(
        bump_click.required_globals.as_ref(),
        &std::collections::BTreeSet::from(["cb_scope.clicks".to_string()])
    );
    let (_, updated) = evaluate_ui_callback_with_args(
        bump_click,
        &BTreeMap::new(),
        &crate::ui::UiModels::default(),
        Vec::new(),
    )
    .expect("bump click executes");
    assert_eq!(updated.get("cb_scope.clicks"), Some(&Value::Int(1)));
}

#[test]
fn closure_children_and_reactive_binding_preserve_mutations_and_minimal_dependencies() {
    let source = r#"
global var seq: Int = 0
global var bag = .{ count: 10 }
global var bigUnused: List<Int> = [1, 2, 3, 4]

box {
    column {
        seq = seq + 1
        bag.count = bag.count + 1
        text(f"first:{seq}:{bag.count}")
    }
    column {
        seq = seq + 1
        bag.count = bag.count + 1
        text(f"second:{seq}:{bag.count}")
    }
    button { text("Seek") }.enabled(history.canPreviousScene)
    text(dialogue.text)
}
"#;
    let mut models = crate::ui::UiModels::default();
    models.set(
        "dialogue",
        StoredValue::Map(BTreeMap::from([(
            "text".into(),
            StoredValue::String("hello".into()),
        )])),
    );
    models.set(
        "history",
        StoredValue::Map(BTreeMap::from([
            ("canPreviousScene".into(), StoredValue::Bool(false)),
            ("entries".into(), StoredValue::Array(Vec::new())),
        ])),
    );
    let mut context = UiContext::default();
    context.update_models(&models);
    let screen = evaluate_ui_component_named_with_args(
        "memory://closure_mut.hks",
        source,
        context,
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("screen with mutating closures renders");

    let children = screen.root_children();
    let ScreenNode::Column(first_col) = &children[0] else {
        panic!("expected first column");
    };
    let ScreenNode::Text(first_text) = &first_col.children[0] else {
        panic!("expected first text");
    };
    assert_eq!(first_text.text, "first:1:11");

    let ScreenNode::Column(second_col) = &children[1] else {
        panic!("expected second column");
    };
    let ScreenNode::Text(second_text) = &second_col.children[0] else {
        panic!("expected second text");
    };
    assert_eq!(second_text.text, "second:2:12");

    let ScreenNode::Button(seek_btn) = &children[2] else {
        panic!("expected seek button");
    };
    let mut seek_binding = seek_btn
        .reactive_enabled
        .as_ref()
        .expect("reactive enabled binding")
        .clone();
    assert_eq!(
        seek_binding.dependencies,
        std::collections::BTreeSet::from(["history".to_string()])
    );
    assert!(!seek_binding.globals.contains_key("dialogue"));
    assert!(!seek_binding.globals.contains_key("closure_mut.bigUnused"));

    // Verify refresh_ui_property_models + UiPropertyEvaluator::evaluate stay in sync
    // across model revisions without redundant conversion.
    let evaluator = UiPropertyEvaluator::default();
    assert!(refresh_ui_property_models(&mut seek_binding, &models) || seek_binding.synced_models_revision == models.revision());
    assert_eq!(
        evaluator.evaluate(&seek_binding, &models).unwrap(),
        Value::Bool(false)
    );
    // Repeated refresh at same revision is a no-op.
    assert!(!refresh_ui_property_models(&mut seek_binding, &models));

    models.set(
        "history",
        StoredValue::Map(BTreeMap::from([
            ("canPreviousScene".into(), StoredValue::Bool(true)),
            ("entries".into(), StoredValue::Array(Vec::new())),
        ])),
    );
    assert!(refresh_ui_property_models(&mut seek_binding, &models));
    assert_eq!(seek_binding.synced_models_revision, models.revision());
    assert_eq!(
        evaluator.evaluate(&seek_binding, &models).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn reused_render_vm_isolates_reactive_bindings_and_preserves_nested_closure_mutations() {
    // Interleave mutating nested closures with reactive bindings that allocate local
    // mutable records and read the live owned globals.
    let source = r#"
global var seq: Int = 0
global var bag = .{ count: 10 }

global fn view() -> UiNode {
    box {
        column {
            seq = seq + 1
            bag.count = bag.count + 2
            text({
                var local = .{ v: bag.count }
                local.v = local.v + seq
                return f"step1:{local.v}"
            }).visible(bag.count >= 12)
        }
        column {
            seq = seq + 1
            bag.count = bag.count + 3
            text(f"step2:{seq}:{bag.count}").opacity(
                if seq == 2 { 0.75 } else { 0.25 }
            )
        }
    }
}
"#;
    let first = evaluate_ui_component_named_with_args(
        "memory://reused_vm.hks",
        source,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[],
    )
    .expect("first render succeeds");

    let children = first.root_children();
    let ScreenNode::Column(col1) = &children[0] else {
        panic!("expected col1");
    };
    let ScreenNode::Text(t1) = &col1.children[0] else {
        panic!("expected t1");
    };
    assert_eq!(t1.text, "step1:13");
    assert!(!t1.layout.hidden);

    let ScreenNode::Column(col2) = &children[1] else {
        panic!("expected col2");
    };
    let ScreenNode::Text(t2) = &col2.children[0] else {
        panic!("expected t2");
    };
    assert_eq!(t2.text, "step2:2:15");
    assert_eq!(t2.layout.opacity, Some(0.75));

    // Recompose the same mounted composition (exercises skipping already-initialized
    // module initializer while preserving accumulated owned globals).
    let comp = first.composition.as_ref().expect("composition");
    let second = comp
        .render(
            &BTreeMap::new(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
        )
        .expect("recompose succeeds");
    let children2 = second.root_children();
    let ScreenNode::Column(col1_2) = &children2[0] else {
        panic!("expected col1_2");
    };
    let ScreenNode::Text(t1_2) = &col1_2.children[0] else {
        panic!("expected t1_2");
    };
    assert_eq!(t1_2.text, "step1:20");
    let ScreenNode::Column(col2_2) = &children2[1] else {
        panic!("expected col2_2");
    };
    let ScreenNode::Text(t2_2) = &col2_2.children[0] else {
        panic!("expected t2_2");
    };
    assert_eq!(t2_2.text, "step2:4:20");
    assert_eq!(t2_2.layout.opacity, Some(0.25));

    // Reactive binding attempting to mutate an owned global record must fail cleanly
    // with a read-only runtime error under the reused render VM.
    let bad_source = r#"
global var bag = .{ count: 1 }
box {
    text({
        bag.count = 99
        return f"{bag.count}"
    })
}
"#;
    let err = evaluate_ui_component_named_with_args(
        "memory://reused_vm_bad.hks",
        bad_source,
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect_err("reactive binding mutating owned global record must fail");
    assert!(
        err.to_string().contains("read-only"),
        "expected read-only error, got: {err}"
    );
}
