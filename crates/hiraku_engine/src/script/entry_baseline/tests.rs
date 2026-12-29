use super::*;
use crate::script::{
    capabilities::StoryEffect,
    navigation::{NavigationKind, NavigationRequest, NavigationReset},
    replay::ReplayJournal,
    story::{
        ScriptBootstrap, StoryProgram, StoryRuntime, StoryRuntimeEvent,
        capture_runtime_save_with_history, compile_story_fixture, start_story_runtime_with_program,
    },
    ui::UiPayload,
};
use crate::state::{MountedUiOverlay, SaveGameData};
use crate::storage::UserSettings;
use crate::vfs::VfsResource;
use hiraku_script::Value;

fn step_to_navigate(story: &mut StoryRuntime) -> NavigationRequest {
    loop {
        match story.step().expect("step story") {
            Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                story.complete_task_effect(instance).expect("complete task effect");
            }
            Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(request))) => return request,
            Some(StoryRuntimeEvent::Effect(_)) => {}
            other => panic!("unexpected story event before navigate: {other:?}"),
        }
    }
}

fn step_to_wait(story: &mut StoryRuntime) {
    loop {
        match story.step().expect("step story") {
            Some(StoryRuntimeEvent::Wait(_)) => return,
            Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                story.complete_task_effect(instance).expect("complete task effect");
            }
            Some(StoryRuntimeEvent::Effect(_)) => {}
            other => panic!("unexpected story event before wait: {other:?}"),
        }
    }
}

fn compile_fixture_with_files(entry: &str, files: &[(&str, &str)]) -> StoryProgram {
    let entry_source = files
        .iter()
        .find(|(path, _)| *path == entry)
        .expect("entry source")
        .1;
    let others: Vec<(&str, &str)> = files
        .iter()
        .copied()
        .filter(|(path, _)| *path != entry)
        .collect();
    compile_story_fixture(entry, entry_source, &others).expect("compile fixture")
}

#[test]
fn entry_snapshot_roundtrip_across_modified_script_preserves_aliases_and_mounted_ui_resets() {
    let settings = UserSettings::default();
    let ui_file = ("ui/hud.hks", "global fn main(p: Unit) -> UiNode { box {} }");
    let shared_lib = (
        "shared.hks",
        r#"
            struct Bag { count: Int }
            global var primary: Bag = .{ count: 1 }
            global var alias: Bag = primary
            global let hud = ui.mount(@ui.hud.main, ()).commit()
        "#,
    );

    for reset in [
        NavigationReset::None,
        NavigationReset::Presentation,
        NavigationReset::Session,
    ] {
        let reset_kw = match reset {
            NavigationReset::None => "none",
            NavigationReset::Presentation => "presentation",
            NavigationReset::Session => "session",
        };
        let startup_src = format!(
            r#"
                let shared = @shared
                shared.primary.count = 7
                shared.hud.await()
                story.goto(@chapter01, .{{ reset: .{reset_kw}, preload: false }})
            "#
        );
        let chapter_v1 = r#"
            let shared = @shared
            "original line"
        "#;
        // Modified destination script: adds local variable, changes dialogue,
        // mutates aliased object through `primary` and inspects `alias` + `hud.exists()`.
        let chapter_v2 = r#"
            let shared = @shared
            global var saw_alias: Int = 0
            global var hud_alive: Bool = false
            global var unmounted: Bool = false
            shared.primary.count = shared.primary.count + 5
            saw_alias = shared.alias.count
            hud_alive = shared.hud.exists()
            if hud_alive {
                shared.hud.unmount().await()
                unmounted = !shared.hud.exists()
            }
            "modified line after update"
        "#;

        let startup_prog = compile_fixture_with_files(
            "startup.hks",
            &[
                ("startup.hks", &startup_src),
                ("chapter01.hks", chapter_v1),
                shared_lib,
                ui_file,
            ],
        );
        let chapter_v1_prog = compile_fixture_with_files(
            "chapter01.hks",
            &[
                ("startup.hks", &startup_src),
                ("chapter01.hks", chapter_v1),
                shared_lib,
                ui_file,
            ],
        );
        let chapter_v2_prog = compile_fixture_with_files(
            "chapter01.hks",
            &[
                ("startup.hks", &startup_src),
                ("chapter01.hks", chapter_v2),
                shared_lib,
                ui_file,
            ],
        );

        let mut startup = StoryRuntime::new(startup_prog).expect("startup runtime");
        startup
            .set_globals(crate::script::capabilities::engine_globals(&settings))
            .expect("engine globals");
        let nav = step_to_navigate(&mut startup);
        assert_eq!(nav.kind, NavigationKind::Goto);
        assert_eq!(nav.reset, reset);

        let mut dest = StoryRuntime::prepare_navigation(
            chapter_v1_prog,
            Some(&startup),
            &nav,
            &settings,
        )
        .expect("prepare navigation");
        if reset == NavigationReset::Session {
            dest.inherit_reset_identities(&startup);
        } else {
            dest.adopt_session(&mut startup, reset == NavigationReset::Presentation);
            let _ = dest.take_scope_restorations().count();
        }

        let entry_snapshot = dest
            .export_entry_snapshot()
            .expect("export clean entry snapshot");

        // Validate overlay descriptor agreement against ui_overlay.live.
        let mut overlays = BTreeMap::new();
        if reset == NavigationReset::None {
            let live_ops: Vec<u64> = entry_snapshot.host.mounted_ui_operations().collect();
            assert_eq!(live_ops.len(), 1, "goto(.none) must retain live MountedUi op");
            let key = crate::script::capabilities::ui_overlay::mounted_ui_key(live_ops[0]);
            // Missing descriptor must be rejected.
            assert!(entry_snapshot.validate_mounted_overlays(&overlays).is_err());
            overlays.insert(
                key,
                MountedUiOverlay {
                    component: "ui/hud.hks".into(),
                    arguments: vec![UiPayload::plain(&Value::Map(Default::default())).unwrap()],
                },
            );
            assert!(entry_snapshot.validate_mounted_overlays(&overlays).is_ok());
            // Spurious descriptor without live owner must be rejected.
            overlays.insert(
                "__mounted.9999".into(),
                MountedUiOverlay {
                    component: "ui/hud.hks".into(),
                    arguments: Vec::new(),
                },
            );
            assert!(entry_snapshot.validate_mounted_overlays(&overlays).is_err());
        } else {
            assert_eq!(
                entry_snapshot.host.mounted_ui_operations().count(),
                0,
                "reset({reset:?}) must invalidate live MountedUi ops"
            );
            assert!(entry_snapshot.validate_mounted_overlays(&overlays).is_ok());
        }

        // Now import the exported entry snapshot into the MODIFIED chapter01 v2 build!
        let mut imported = StoryRuntime::from_entry_snapshot(
            chapter_v2_prog,
            &entry_snapshot,
            [1280.0, 720.0],
        )
        .expect("import entry snapshot into modified script");
        assert_eq!(imported.canvas_size(), [1280.0, 720.0]);
        step_to_wait(&mut imported);

        match reset {
            NavigationReset::None => {
                // 7 + 5 = 12 observed through the aliased global `shared.alias`.
                assert_eq!(
                    imported.export_global("chapter01.saw_alias").unwrap(),
                    Some(Value::Int(12))
                );
                assert_eq!(
                    imported.export_global("chapter01.hud_alive").unwrap(),
                    Some(Value::Bool(true))
                );
                assert_eq!(
                    imported.export_global("chapter01.unmounted").unwrap(),
                    Some(Value::Bool(true))
                );
            }
            NavigationReset::Presentation => {
                // Globals and heap aliases survive, but MountedUi handle is invalidated (not resurrected).
                assert_eq!(
                    imported.export_global("chapter01.saw_alias").unwrap(),
                    Some(Value::Int(12))
                );
                assert_eq!(
                    imported.export_global("chapter01.hud_alive").unwrap(),
                    Some(Value::Bool(false))
                );
                assert_eq!(
                    imported.export_global("chapter01.unmounted").unwrap(),
                    Some(Value::Bool(false))
                );
            }
            NavigationReset::Session => {
                // Fresh session re-initializes shared.primary to 1 (+ 5 = 6) and mounts a fresh HUD.
                assert_eq!(
                    imported.export_global("chapter01.saw_alias").unwrap(),
                    Some(Value::Int(6))
                );
                assert_eq!(
                    imported.export_global("chapter01.hud_alive").unwrap(),
                    Some(Value::Bool(true))
                );
                assert_eq!(
                    imported.export_global("chapter01.unmounted").unwrap(),
                    Some(Value::Bool(true))
                );
                assert!(
                    entry_snapshot.host.operation_limit() >= 1,
                    "session reset preserves monotonic operation high-water mark"
                );
            }
        }
    }
}

#[test]
fn capture_barrier_gates_execution_captures_baseline_and_never_blocks_on_unsuitable_presentation() {
    let code = compile_fixture_with_files(
        "startup.hks",
        &[("startup.hks", "global var ran: Bool = false\nran = true\n\"Hello\"")],
    );
    let story = StoryRuntime::new(code.clone()).expect("story");
    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);
    runtime.replay = Some(ReplayJournal::recording("startup.hks".into()));
    runtime.current_script = Some("startup.hks".into());
    runtime.schedule_entry_capture("startup.hks".into());

    // Pre-populate history & seek to verify EntryHistoryAnchor tail + EntrySeekAnchor point_id.
    let mut history = DialogueHistoryState::default();
    history.push(DialogueSnapshot {
        speaker: "Alice".into(),
        text: "I think".into(),
        ..Default::default()
    });
    history.seek.armed = true;
    assert!(history.seek.settle(crate::script::story::ScriptRequestId(1), false, 1));
    history.seek.points.push(Arc::new(SaveGameData {
        seek_cursor: history.seek.capture_cursor(),
        ..Default::default()
    }));
    history.seek.origin_armed = true;

    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(history)
        .init_resource::<SceneSharedState>()
        .add_systems(Update, capture_script_entry_baseline);

    assert!(app.world().resource::<ScriptRuntimeState>().entry_capture_pending());
    app.update();

    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert!(
        !runtime.entry_capture_pending(),
        "capture barrier must clear pending capture"
    );
    let baseline = runtime
        .entry_baseline
        .as_ref()
        .expect("baseline captured at clean entry")
        .clone();
    assert_eq!(baseline.format, SCRIPT_ENTRY_BASELINE_FORMAT);
    assert_eq!(baseline.entry_script, "startup.hks");
    assert_eq!(baseline.replay_start.event_index, 0);
    assert_eq!(baseline.history.history_end, 1);
    let tail = baseline.history.tail.as_ref().expect("frozen tail");
    assert_eq!(tail.id, 1);
    assert_eq!(tail.entry.text, "I think");
    assert_eq!(baseline.seek.last_point_id, Some(1));
    assert!(!baseline.seek.armed);
    assert!(baseline.seek.origin_armed);

    // Mutating history afterwards (as ContinueDialogue does) must not alter the frozen tail.
    app.world_mut()
        .resource_mut::<DialogueHistoryState>()
        .entries
        .last_mut()
        .unwrap()
        .text
        .push_str(" the culprit is Bob.");
    assert_eq!(baseline.history.tail.as_ref().unwrap().entry.text, "I think");

    // Unsuitable presentation (exit_crossfade_pending) must clear pending_entry_capture
    // and set entry_baseline = None so gameplay is never blocked.
    app.world_mut()
        .resource_mut::<SceneSharedState>()
        .0
        .exit_crossfade_pending = true;
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .schedule_entry_capture("startup.hks".into());
    app.update();
    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert!(!runtime.entry_capture_pending());
    assert!(runtime.entry_baseline.is_none());
}

#[test]
fn exact_save_load_resave_preserves_entry_baseline() {
    let root = std::env::temp_dir().join(format!("hiraku-baseline-save-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let source = "global var score: Int = 10\n\"Line one\"\nscore = 20\n\"Line two\"";
    std::fs::write(root.join("chapter.hks"), source).unwrap();
    let vfs = VfsResource(Arc::new(crate::vfs::HdpVfs::new(root.clone())));
    let program = crate::script::story::compile_story_program(&vfs.0, "chapter.hks").unwrap();
    let settings = UserSettings::default();

    let mut story = StoryRuntime::new(program.clone()).unwrap();
    story
        .set_globals(crate::script::capabilities::engine_globals(&settings))
        .unwrap();
    let entry_session = story.export_entry_snapshot().expect("export entry");
    let mut journal = ReplayJournal::recording("chapter.hks".into());
    let anchor = journal.anchor();
    let baseline = Arc::new(ScriptEntryBaseline {
        format: SCRIPT_ENTRY_BASELINE_FORMAT,
        entry_script: "chapter.hks".into(),
        session: entry_session,
        scene: SceneSnapshot::default(),
        ui_registry: BTreeMap::from([("dialogue".into(), "ui/dialogue.hks".into())]),
        mounted_ui_overlays: BTreeMap::new(),
        replay_start: anchor.clone(),
        history: EntryHistoryAnchor::default(),
        seek: EntrySeekAnchor::default(),
    });

    step_to_wait(&mut story);
    journal.destination = Some(crate::script::replay::ReplayPoint {
        script: "chapter.hks".into(),
        signature: "dialogue:Line one".into(),
    });

    let mut runtime = ScriptRuntimeState::default();
    runtime.start_story(story);
    runtime.entry_baseline = Some(baseline.clone());
    runtime.replay = Some(journal);
    runtime.current_script = Some("chapter.hks".into());
    runtime.ui_registry = BTreeMap::from([("dialogue".into(), "ui/dialogue.hks".into())]);

    let shared = SceneSharedState::default();
    let history = DialogueHistoryState::default();

    // Save -> encode -> decode -> restore -> resave -> encode -> decode.
    let saved = capture_runtime_save_with_history(&runtime, &shared, &history).expect("save 1");
    assert!(saved.entry_baseline.is_some());
    let encoded = crate::storage::encode_save_data(&saved);
    let mut decoded = crate::storage::decode_save_data(&encoded).expect("decode 1");
    assert!(decoded.entry_baseline.is_some());
    assert_eq!(
        decoded.entry_baseline.as_ref().unwrap().entry_script,
        "chapter.hks"
    );
    assert_eq!(
        decoded.entry_baseline.as_ref().unwrap().replay_start,
        anchor
    );

    let bootstrap = ScriptBootstrap::take_from_save(&mut decoded).expect("bootstrap");
    let mut restored_runtime = ScriptRuntimeState::default();
    start_story_runtime_with_program(&vfs, &mut restored_runtime, bootstrap, &settings, Some(program))
        .expect("exact checkpoint restore");
    assert!(
        restored_runtime.entry_baseline.is_some(),
        "exact checkpoint restore must preserve entry_baseline"
    );
    // Drain the re-enqueued wait boundary so the restored runtime is back at a clean snapshot boundary.
    step_to_wait(restored_runtime.story_mut().unwrap());

    let resaved =
        capture_runtime_save_with_history(&restored_runtime, &shared, &history).expect("save 2");
    let reencoded = crate::storage::encode_save_data(&resaved);
    let redecoded = crate::storage::decode_save_data(&reencoded).expect("decode 2");
    let preserved = redecoded
        .entry_baseline
        .as_ref()
        .expect("entry_baseline must survive load + resave");
    assert_eq!(preserved.entry_script, "chapter.hks");
    assert_eq!(preserved.replay_start, anchor);
    assert_eq!(preserved.session, baseline.session);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn from_entry_snapshot_reports_needs_wider_program_when_destination_closure_misses_retained_type() {
    let settings = UserSettings::default();
    let cb_lib = (
        "cb_lib.hks",
        r#"
            global fn make_adder(base: Int) -> (Int) -> Int {
                { x: Int -> base + x }
            }
        "#,
    );
    let startup_src = r#"
        let cb_lib = @cb_lib
        global var adder = cb_lib.make_adder(10)
        story.goto(@chapter01, .{ reset: .none, preload: false })
    "#;
    let chapter_narrow_src = r#"
        global var y: Int = 1
        "narrow chapter"
    "#;
    let chapter_wide_src = r#"
        let cb_lib = @cb_lib
        global var y: Int = cb_lib.make_adder(1)(2)
        "wide chapter"
    "#;

    let startup_prog = compile_fixture_with_files(
        "startup.hks",
        &[
            ("startup.hks", startup_src),
            ("chapter01.hks", chapter_wide_src),
            cb_lib,
        ],
    );
    let chapter_wide_prog = compile_fixture_with_files(
        "chapter01.hks",
        &[
            ("startup.hks", startup_src),
            ("chapter01.hks", chapter_wide_src),
            cb_lib,
        ],
    );
    let chapter_narrow_prog =
        compile_fixture_with_files("chapter01.hks", &[("chapter01.hks", chapter_narrow_src)]);

    let mut startup = StoryRuntime::new(startup_prog).expect("startup");
    startup
        .set_globals(crate::script::capabilities::engine_globals(&settings))
        .unwrap();
    let nav = step_to_navigate(&mut startup);
    let mut dest = StoryRuntime::prepare_navigation(
        chapter_wide_prog.clone(),
        Some(&startup),
        &nav,
        &settings,
    )
    .expect("prepare");
    dest.adopt_session(&mut startup, false);
    let _ = dest.take_scope_restorations().count();
    let entry_snapshot = dest.export_entry_snapshot().expect("export entry");

    // Importing into a narrower closure missing `cb_lib` must signal `needs_wider_program()`.
    let err = StoryRuntime::from_entry_snapshot(
        chapter_narrow_prog,
        &entry_snapshot,
        [1280.0, 720.0],
    )
    .err()
    .expect("narrow closure must reject missing callable owner module");
    assert!(
        err.needs_wider_program(),
        "expected needs_wider_program() == true, got: {err}"
    );

    // Retrying with the wider closure succeeds.
    let mut wide =
        StoryRuntime::from_entry_snapshot(chapter_wide_prog, &entry_snapshot, [1280.0, 720.0])
            .expect("wider closure must import cleanly");
    step_to_wait(&mut wide);
}
