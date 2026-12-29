
use super::*;
use crate::{
    script::{
        story::{
            ScriptBootstrap, ScriptRuntimeState, StoryProgram, StoryRuntime, StoryRuntimeEvent,
            capture_runtime_save, compile_story_bytecode, compile_story_fixture,
            start_checkpoint_runtime, start_story_runtime,
        },
        ui::UiPayload,
    },
    state::{SaveGameData, SceneSharedState},
    vfs::VfsResource,
};
use std::{path::PathBuf, sync::Arc};

#[test]
fn stored_values_reject_lossy_nested_data_and_only_exclude_top_level_globals() {
    use hiraku_script::Value;
    let plain = Value::Map(hiraku_script::IndexMap::from([(
        "items".into(),
        Value::List(vec![
            Value::Int(1),
            Value::String("second".into()),
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(i64::MIN)),
            Value::Duration(hiraku_script::ScriptDuration::from_nanos(i64::MAX)),
        ]),
    )]));
    let stored = hks_value_to_stored(&plain).expect("plain nested data");
    assert_eq!(stored_value_to_hks(stored), plain);
    let duration = Value::Duration(hiraku_script::ScriptDuration::from_nanos(1));
    let globals =
        hks_globals_to_stored(&BTreeMap::from([("duration".into(), duration.clone())])).unwrap();
    assert_eq!(stored_value_to_hks(globals["duration"].clone()), duration);
    for unsupported in [
        Value::Unit,
        Value::Symbol("symbol".into()),
        Value::Tuple(vec![Value::Int(1)]),
        Value::Handle { type_id: 1, id: 2 },
        Value::Typed {
            type_id: hiraku_script::symbol::SymbolId(0),
            value: Box::new(Value::Map(hiraku_script::IndexMap::from([(
                "field".into(),
                Value::Int(1),
            )]))),
        },
    ] {
        assert!(hks_value_to_stored(&unsupported).is_err());
        let globals = BTreeMap::from([
            ("plain".into(), plain.clone()),
            ("runtime_only".into(), unsupported.clone()),
        ]);
        let stored = hks_globals_to_stored(&globals).expect("explicit top-level exclusion");
        assert_eq!(stored.len(), 1);
        assert!(stored.contains_key("plain"));
        for nested in [
            Value::List(vec![Value::Int(1), unsupported.clone(), Value::Int(3)]),
            Value::Map(hiraku_script::IndexMap::from([(
                "unsupported".into(),
                unsupported.clone(),
            )])),
        ] {
            assert!(hks_value_to_stored(&nested).is_err());
            let error = hks_globals_to_stored(&BTreeMap::from([("nested".into(), nested)]))
                .expect_err("a nested element or field must never disappear");
            assert!(error.to_string().contains("global `nested`"));
        }
    }
}

#[test]
fn a_changed_linked_module_does_not_replace_the_live_runtime() {
    let old = project::compile_library_project(
        vec![
            hiraku_script::ScriptSource {
                path: "hdp://main.hdp/alice.hks".into(),
                source: "let value = 1".into(),
                namespace: None,
            },
            hiraku_script::ScriptSource {
                path: "hdp://main.hdp/bob.hks".into(),
                source: "let value = 2".into(),
                namespace: None,
            },
        ],
        hiraku_script::RenderOptions::plain(),
    )
    .expect("compile original linked project");
    let entry = old.paths["hdp://main.hdp/alice.hks"];
    let snapshot = StoryRuntime::new(StoryProgram::Project {
        program: old.program,
        entry,
    })
    .expect("original runtime")
    .snapshot()
    .expect("original snapshot");
    let mut package = hiraku_hdp::PackageBuilder::new();
    package
        .add_file("alice.hks", b"let value = 1")
        .expect("add callee");
    package
        .add_file("bob.hks", b"let value = 3")
        .expect("add changed caller");
    let package = package
        .build(hiraku_hdp::PackOptions::default())
        .expect("pack fixture");
    let archive = hiraku_hdp::Archive::from_bytes(Arc::<[u8]>::from(package.volumes[0].clone()))
        .expect("fixture archive");
    let store = crate::vfs::HdpArchiveStore::default();
    store
        .publish(Arc::new(archive), PathBuf::from("main.hdp"))
        .expect("publish fixture");
    let vfs = VfsResource(
        crate::vfs::HdpVfs::new_with_config_and_store(
            PathBuf::new(),
            "settings.hson",
            "startup.hks",
            store,
        )
        .into(),
    );
    let saved = SaveGameData {
        resume_script: "hdp://main.hdp/alice.hks".into(),
        vm_snapshot: Some(snapshot),
        ..Default::default()
    };
    let mut live = ScriptRuntimeState::default();
    live.start_story(
        StoryRuntime::new(
            compile_story_bytecode("memory://active.hks", "let active = 42\nnarrate(\"Alice\")")
                .expect("active bytecode"),
        )
        .expect("active runtime"),
    );
    live.current_script = Some("memory://active.hks".into());
    for _ in 0..32 {
        if live.story().unwrap().is_waiting_for_host_response() {
            break;
        }
        live.story_mut()
            .unwrap()
            .step()
            .expect("reach an actual host boundary");
    }
    let pending = live
        .register_boundary_request()
        .expect("allocate and bind wait");
    live.ui_registry
        .insert("dialogue".into(), "memory://dialogue.hks".into());
    let before = live
        .story()
        .expect("live runtime")
        .snapshot()
        .expect("live snapshot");
    let error = start_story_runtime(
        &vfs,
        &mut live,
        ScriptBootstrap::from_save(&saved).expect("saved checkpoint"),
        &crate::storage::UserSettings::default(),
    )
    .expect_err("caller fingerprint changed");
    assert!(error.contains("fingerprint"));
    assert_eq!(live.current_script.as_deref(), Some("memory://active.hks"));
    assert_eq!(live.pending_request(), Some(pending));
    assert_eq!(live.ui_registry["dialogue"], "memory://dialogue.hks");
    assert_eq!(
        live.story()
            .expect("still running")
            .snapshot()
            .expect("snapshot"),
        before
    );
    live.fail("consumer-visible dispatch failure".into());
    assert!(live.story().is_none());
    assert!(live.retained_story().is_some());
    let error = capture_runtime_save(&live, &SceneSharedState::default())
        .expect_err("a failed session must not become an empty resumable save");
    assert!(
        error
            .to_string()
            .contains("consumer-visible dispatch failure")
    );
    live.start_story(
        StoryRuntime::new(
            compile_story_bytecode("memory://new.hks", "let restarted = true").unwrap(),
        )
        .unwrap(),
    );
    assert!(live.failure().is_none());
    assert!(live.story().is_some());
}

#[test]
fn mounted_restore_seeds_before_teardown_but_never_duplicates_an_active_initial_mount() {
    let vfs = VfsResource(
        crate::vfs::HdpVfs::new_with_config_and_store(
            PathBuf::new(),
            "settings.hson",
            "startup.hks",
            crate::vfs::HdpArchiveStore::default(),
        )
        .into(),
    );
    let code = compile_story_fixture(
        "memory://mounted_restore.hks",
        r#"
            let mounted = ui.mount(@ui.notice.main, ())
            mounted.await()
            mounted.unmount().time(0.000000001s).await()
        "#,
        &[("ui/notice.hks", "global fn main(p: Unit) -> UiNode { box {} }")],
    )
    .unwrap();
    for ready in [false, true] {
        let mut story = StoryRuntime::new(code.clone()).unwrap();
        let initial = story.step().unwrap().unwrap();
        let StoryRuntimeEvent::TaskEffect { instance, .. } = initial else {
            panic!("initial mount")
        };
        assert_eq!(story.step().unwrap(), None);
        let pending = if ready {
            story.complete_task_effect(instance).unwrap();
            let removal = story.step().unwrap().unwrap();
            assert!(matches!(
                removal,
                StoryRuntimeEvent::TaskEffect {
                    effect: capabilities::StoryEffect::UnmountUiOverlay { .. },
                    ..
                }
            ));
            assert_eq!(story.step().unwrap(), None);
            removal
        } else {
            initial
        };
        let bootstrap = ScriptBootstrap {
            startup_script: "memory://mounted_restore.hks".into(),
            snapshot: Some(story.snapshot().unwrap()),
            mounted_ui_overlays: BTreeMap::from([(
                "__mounted.1".into(),
                crate::state::MountedUiOverlay {
                    component: "ui/notice.hks".into(),
                    arguments: vec![
                        UiPayload::plain(&hiraku_script::Value::Map(hiraku_script::IndexMap::new())).unwrap(),
                    ],
                },
            )]),
            replay: None,
            requires_exit_checkpoint: false,
            values: BTreeMap::new(),
            pending_ui_screen: None,
            pending_ui_arguments: Vec::new(),
            ui_registry: BTreeMap::new(),
            entry_baseline: None,
        };
        let mut runtime = ScriptRuntimeState::default();
        start_checkpoint_runtime(
            &vfs,
            &mut runtime,
            bootstrap,
            &crate::storage::UserSettings::default(),
            code.clone().into(),
        )
        .unwrap();
        assert!(
            runtime.mounted_ui_overlays.is_empty(),
            "presentation is reconstructed, not mistaken for existing roots"
        );
        let story = runtime.story_mut().unwrap();
        if ready {
            assert!(
                matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(
                    capabilities::StoryEffect::MountUiOverlay { name, .. }
                )) if name == "__mounted.1")
            );
        }
        assert_eq!(story.step().unwrap(), Some(pending));
        assert_eq!(story.step().unwrap(), None);
    }
}
