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
