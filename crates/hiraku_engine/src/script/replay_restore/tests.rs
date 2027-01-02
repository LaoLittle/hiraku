
use super::*;
use crate::{
    script::{
        capabilities::{StoryEffect, StoryWait},
        replay::{InputKind, boundary},
        story::{
            ScriptBootstrap, ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent,
            compile_story_program, start_story_runtime,
        },
    },
    state::{SaveGameData, StoredValue},
};
use hiraku_script::Value;
use std::{path::PathBuf, sync::Arc};

fn create(vfs: &VfsResource, path: &str) -> Result<StoryRuntime, String> {
    let program = compile_story_program(&vfs.0, path)?;
    StoryRuntime::new(program).map_err(|e| e.to_string())
}

fn fixture(files: &[(&str, &str)]) -> VfsResource {
    fixture_with_settings(files, "settings.hson")
}

fn fixture_with_settings(files: &[(&str, &str)], settings: &str) -> VfsResource {
    let mut builder = hiraku_hdp::PackageBuilder::new();
    for (path, source) in files {
        builder
            .add_file(*path, source.as_bytes())
            .expect("fixture file");
    }
    let package = builder
        .build(hiraku_hdp::PackOptions::default())
        .expect("fixture package");
    let archive = hiraku_hdp::Archive::from_bytes(Arc::<[u8]>::from(package.volumes[0].clone()))
        .expect("fixture archive");
    let store = crate::vfs::HdpArchiveStore::default();
    store
        .publish(Arc::new(archive), PathBuf::from("fixture.hdp"))
        .expect("publish fixture");
    VfsResource(
        crate::vfs::HdpVfs::new_with_config_and_store(
            PathBuf::new(),
            settings,
            "alice.hks",
            store,
        )
        .into(),
    )
}

fn record(files: &[(&str, &str)], advances: usize) -> SaveGameData {
    let vfs = fixture(files);
    let path = "hdp://fixture.hdp/alice.hks";
    let mut story = create(&vfs, path).expect("original runtime");
    let mut journal = crate::script::replay::ReplayJournal::recording(path.into());
    let mut dialogue = String::new();
    let mut continued = 0;
    for _ in 0..1000 {
        let event = story.step().expect("original step");
        let (inputs, incomplete) = story.take_native_trace();
        assert!(!incomplete);
        for (point, value) in inputs {
            journal.input(InputKind::Native, point, value);
        }
        let Some(event) = event else { continue };
        let Some(point) = boundary(path, &mut dialogue, &event).expect("original boundary") else {
            if let StoryRuntimeEvent::TaskEffect { instance, .. } = event {
                story
                    .complete_task_effect(instance)
                    .expect("complete animation");
            }
            continue;
        };
        if matches!(event, StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) {
            if continued == advances {
                journal.destination = Some(point);
                return SaveGameData {
                    resume_script: path.into(),
                    vm_snapshot: Some(story.snapshot().expect("snapshot")),
                    replay: Some(journal),
                    ..Default::default()
                };
            }
            journal.dialogue(&point).expect("record advance");
            story.resume(Value::Unit).expect("advance");
            continued += 1;
        } else if let StoryRuntimeEvent::Choice { .. } = event {
            journal.input(InputKind::Choice, point, StoredValue::Int(1));
            story.resume(Value::Int(1)).expect("select");
        } else if let StoryRuntimeEvent::RandomInt { min, max } = event {
            journal.destination = Some(point);
            let value = journal.random_int(min, max);
            story.resume(Value::Int(value)).expect("random draw");
        } else {
            panic!("unexpected fixture boundary: {event:?}")
        }
    }
    panic!("fixture did not reach destination");
}

#[test]
fn replay_fast_forwards_a_finished_exit_but_never_drops_a_saved_partial_exit() {
    use crate::{script::animation::Easing, state::{ActorExitSnapshot, ActorPlacementSnapshot, ActorPoseSnapshot}};
    use std::time::Duration;
    let files = [("alice.hks", "char(\"alice\").hide().time(1s).easing(.easeInQuad).await()\n\"destination\"")];
    let vfs = fixture(&files);
    let mut save = record(&files, 0);
    let program = crate::script::story::compile_story_program(&vfs.0, &save.resume_script).unwrap();
    let bootstrap = ScriptBootstrap::from_save(&save).unwrap();
    let recovered = prepare(
        &vfs,
        bootstrap,
        &UserSettings::default(),
        Some(program),
        SavedHistorySource::empty(),
        RecoveryMode::Strict,
    )
    .unwrap();
    assert!(recovered.presentation.effects.iter().any(|effect| matches!(effect,
        StoryEffect::HideCharacter { actor_id: Some(actor), duration, .. } if actor == "alice" && duration.is_zero()
    )));

    // The same journal records the dialogue destination, never the frame
    // during an overlapping exit. A missing checkpoint must fail rather than
    // replacing that frame with the endpoint or restarting the animation.
    save.vm_snapshot = None;
    save.scene.actor_exits.insert("alice".into(), ActorExitSnapshot {
        from_alpha: 1.0, duration: Duration::from_secs(1), elapsed: Duration::from_millis(250),
        easing: Easing::EaseInQuad, placement: ActorPlacementSnapshot {
            current: ActorPoseSnapshot { position: [10.0, 0.0], scale: 1.0, rotation: [0.0, 0.0, 0.0, 1.0] },
            trajectory: None,
        },
    });
    let error = start_story_runtime(&vfs, &mut ScriptRuntimeState::default(),
        ScriptBootstrap::from_save(&save).unwrap(), &UserSettings::default()).unwrap_err();
    assert!(error.contains("journal has no elapsed time for the saved actor exit"), "{error}");
}

#[test]
fn retained_callable_cannot_execute_a_different_entrys_region() {
    let files = [
        ("shared_state.hks", "global var shared = .{ count: 0 }\nglobal var callback: () -> Int = { 0 }"),
        ("alice.hks", "let s = @shared_state\nlet state = .{ count: 40 }\ns.shared = state\ns.callback = { state.count += 2; state.count }\nlog(\"ready\")"),
        ("bob.hks", "let s = @shared_state\nglobal let result = s.callback()\nglobal let fromAlias = s.shared.count\nlog(\"done\")"),
    ];
    let vfs = fixture(&files);
    let mut previous = create(&vfs, "hdp://fixture.hdp/alice.hks").unwrap();
    assert!(matches!(previous.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(_)))));
    let bob = "hdp://fixture.hdp/bob.hks";
    let request = crate::script::navigation::NavigationRequest::goto(bob.into()).unwrap();
    let settings = UserSettings::default();
    let entry = crate::script::story::compile_story_program(&vfs.0, bob).unwrap();
    assert!(matches!(StoryRuntime::prepare_navigation(entry, Some(&previous), &request, &settings), Err(e) if e.needs_wider_program()));
    let full = crate::script::project::compile_full_story_program(&vfs.0, bob).unwrap();
    let mut next = StoryRuntime::prepare_navigation(full, Some(&previous), &request, &settings).unwrap();
    next.adopt_session(&mut previous, false);
    assert!(matches!(next.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(text))) if text == "done"));
    assert_eq!(next.export_global("bob.result").unwrap(), Some(Value::Int(42)));
    assert_eq!(next.export_global("bob.fromAlias").unwrap(), Some(Value::Int(42)));
}

#[test]
fn recovered_pictures_load_only_the_final_image_and_do_not_replay_sound() {
    let mut save = record(&[("alice.hks", "\"first\"")], 0);
    let source = r#"
            scene.picture("discarded", "room/old").easing(.easeOut).time(100ms)
            scene.waitPictureReady("discarded").await()
            scene.hidePicture("discarded").time(100ms).easing(.easeIn)
            scene.picture("background", "room/old").at(.rel(50, 50)).transition(.fade).time(1ms)
            scene.picture("background", "room/current").at(.rel(25, 50)).transition(.fade).time(1ms).easing(.smoothStep)
            scene.transformPicture("background").at(.rel(75, 50)).scaleAxes(-1, 0).time(2s)
            sfx("sound/confirm")
            voice("voice/alice")
            "first"
        "#;
    let vfs = fixture(&[("alice.hks", source)]);
    let mut runtime = ScriptRuntimeState::default();
    start_story_runtime(
        &vfs,
        &mut runtime,
        ScriptBootstrap::take_from_save(&mut save).expect("bootstrap"),
        &UserSettings::default(),
    )
    .expect("recover");
    let presentation = runtime
        .recovered_presentation
        .as_ref()
        .expect("reconstruction");
    assert_eq!(presentation.scene.pictures.len(), 1);
    let bg = presentation
        .scene
        .pictures
        .get("background")
        .expect("surviving background picture");
    assert_eq!(bg.path, "room/current");
    assert_eq!(bg.position, [75.0, 50.0]);
    assert_eq!(bg.scale, [-1.0, 0.0]);
    assert!(
        !presentation
            .effects
            .iter()
            .any(|effect| matches!(effect, StoryEffect::Picture(_))),
        "pictures folded into recovered scene must not also emit synthetic Show effects"
    );
    assert_eq!(
        presentation
            .scene
            .dialogue
            .as_ref()
            .expect("destination line")
            .voice,
        "voice/alice"
    );
    assert!(!presentation.effects.iter().any(|effect| matches!(
        effect,
        StoryEffect::PlaySfx { .. } | StoryEffect::PlayVoice { .. } | StoryEffect::WaitPictureReady(_)
    )));
}

#[test]
fn changed_bytecode_replays_choices_random_draws_and_local_captures() {
    let source = r#"
            global var result = randomInt(1, 100)
            var answer = 0
            choice {
                option("Alice") { answer = 1 }
                option("Bob") { answer = 2 }
            }
            result += answer
            "first"
            "second"
        "#;
    let save = record(&[("alice.hks", source)], 1);
    let changed = format!("let unused = 17\n{source}");
    let vfs = fixture(&[("alice.hks", &changed)]);
    let mut live = ScriptRuntimeState::default();
    start_story_runtime(
        &vfs,
        &mut live,
        ScriptBootstrap::from_save(&save).expect("bootstrap"),
        &UserSettings::default(),
    )
    .expect("replay changed bytecode");
    let value = live
        .story()
        .expect("recovered runtime")
        .export_global("alice.result")
        .expect("export result")
        .expect("result initialized");
    let draw = save
        .replay
        .as_ref()
        .expect("journal")
        .events
        .iter()
        .find_map(|event| match event {
            crate::script::replay::ReplayEvent::Input {
                kind: InputKind::Random,
                value: StoredValue::Int(value),
                ..
            } => Some(*value),
            _ => None,
        })
        .expect("recorded random draw");
    assert_eq!(value, Value::Int(draw + 2));
    assert!(matches!(
        live.story_mut()
            .expect("runtime")
            .step()
            .expect("restored boundary"),
        Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance))
    ));
}

#[test]
fn replay_rebuilds_changed_script_call_stack() {
    let alice = "global var result = 0\nstory.call(@bob)\nresult += 1\n\"after call\"";
    let bob = "global var calleeResult = 7\n\"inside call\"";
    let old = fixture(&[("alice.hks", alice), ("bob.hks", bob)]);
    let path = "hdp://fixture.hdp/alice.hks";
    let mut caller = create(&old, path).expect("caller");
    let mut navigation = false;
    for _ in 0..100 {
        if matches!(
            caller.step().expect("caller step"),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(_)))
        ) {
            navigation = true;
            break;
        }
    }
    assert!(navigation);
    caller
        .enter_call("hdp://fixture.hdp/bob.hks")
        .expect("enter linked callee");
    let mut callee = caller;
    let mut dialogue = String::new();
    let mut journal = crate::script::replay::ReplayJournal::recording(path.into());
    for _ in 0..100 {
        let Some(event) = callee.step().expect("callee step") else {
            continue;
        };
        if let Some(point) =
            boundary("hdp://fixture.hdp/bob.hks", &mut dialogue, &event).expect("boundary")
        {
            journal.destination = Some(point);
            break;
        }
    }
    let save = SaveGameData {
        resume_script: path.into(),
        vm_snapshot: Some(callee.snapshot().expect("callee snapshot")),
        replay: Some(journal),
        ..Default::default()
    };
    let changed = format!("let unused = 1\n{alice}");
    let vfs = fixture(&[("alice.hks", &changed), ("bob.hks", bob)]);
    let mut live = ScriptRuntimeState::default();
    start_story_runtime(
        &vfs,
        &mut live,
        ScriptBootstrap::from_save(&save).expect("bootstrap"),
        &UserSettings::default(),
    )
    .expect("recover caller too");
    assert_eq!(
        live.current_script.as_deref(),
        Some("hdp://fixture.hdp/bob.hks")
    );
    assert_eq!(live.story().unwrap().call_paths(), vec![path.to_owned()]);
    assert_eq!(
        live.story()
            .expect("callee")
            .export_global("bob.calleeResult")
            .expect("export result"),
        Some(Value::Int(7))
    );
}

#[test]
fn replay_restore_strips_stale_picture_clips_across_clear_and_hide() {
    let mut save = record(&[("alice.hks", "\"done\"")], 0);
    let source = r#"
        scene.clipRect("win", 640, 360)
        scene.picture("stale_clear", "room/a")
        scene.clipPicture("stale_clear", "win")
        scene.clearPictures()
        scene.picture("stale_clear", "room/b")

        scene.picture("stale_hide", "room/a")
        scene.clipPicture("stale_hide", "win")
        scene.picture("kept", "room/a")
        scene.clipPicture("kept", "win")
        scene.hidePicture("stale_hide").time(200ms)
        scene.picture("stale_hide", "room/c")
        "done"
    "#;
    let vfs = fixture(&[("alice.hks", source)]);
    let mut runtime = ScriptRuntimeState::default();
    start_story_runtime(
        &vfs,
        &mut runtime,
        ScriptBootstrap::take_from_save(&mut save).expect("bootstrap"),
        &UserSettings::default(),
    )
    .expect("recover");
    let presentation = runtime
        .recovered_presentation
        .as_ref()
        .expect("reconstruction");
    assert!(presentation.scene.clips.picture_region("kept").is_some());
    assert!(presentation.scene.clips.picture_region("stale_clear").is_none());
    assert!(presentation.scene.clips.picture_region("stale_hide").is_none());
    assert!(
        !presentation
            .effects
            .iter()
            .any(|effect| matches!(effect, StoryEffect::Clip(_))),
        "clips folded into recovered scene must not also emit residual Clip effects"
    );
}

#[test]
fn recorded_date_time_survives_save_payload_and_replays_against_a_moved_clock() {
    use crate::script::capabilities::system_time::TestClockController;

    // 2027-01-02T09:15:35.250Z at UTC+8.
    let (clock, _guard) = TestClockController::new(1_798_881_335_250, 480);
    let source = r#"
            global var stamp = time.local()
            global var iso = stamp.toString()
            global var parts = (stamp.year, stamp.month, stamp.day, stamp.hour, stamp.weekday)
            "first"
            "second"
        "#;
    let recorded = record(&[("alice.hks", source)], 1);
    let journal = recorded.replay.as_ref().expect("journal");
    assert!(journal.complete, "DateTime native results must keep the journal complete");
    assert!(journal.events.iter().any(|event| matches!(
        event,
        crate::script::replay::ReplayEvent::Input { kind: InputKind::Native, .. }
    )));

    // Persist through the execution payload (storage/payload.rs) and reload.
    let bytes = crate::storage::encode_save_data(&recorded);
    let save = crate::storage::decode_save_data(&bytes).expect("decode save payload");
    assert_eq!(save.replay, recorded.replay, "journal must round-trip through the save payload");

    // Move the wall clock and timezone; changed bytecode forces journal replay.
    clock.set(1_900_000_000_000, -300);
    let changed = format!("let unused = 17\n{source}");
    let vfs = fixture(&[("alice.hks", &changed)]);
    let mut live = ScriptRuntimeState::default();
    start_story_runtime(
        &vfs,
        &mut live,
        ScriptBootstrap::from_save(&save).expect("bootstrap"),
        &UserSettings::default(),
    )
    .expect("replay DateTime journal");
    let story = live.story().expect("recovered runtime");
    let export = |name: &str| {
        story
            .export_global(name)
            .expect("export global")
            .expect("global initialized")
    };
    assert_eq!(
        export("alice.iso"),
        Value::String("2027-01-02T17:15:35.250+08:00".into())
    );
    assert_eq!(
        export("alice.parts"),
        Value::Tuple(vec![
            Value::Int(2027),
            Value::Int(1),
            Value::Int(2),
            Value::Int(17),
            Value::Int(6),
        ])
    );
    let Value::Typed { value, .. } = export("alice.stamp") else {
        panic!("replayed stamp must be a DateTime struct");
    };
    let Value::Map(fields) = value.as_ref() else {
        panic!("DateTime payload must be a field map");
    };
    assert_eq!(fields.get("unixMillis"), Some(&Value::Int(1_798_881_335_250)));
    assert_eq!(fields.get("utcOffsetMinutes"), Some(&Value::Int(480)));
}
