use super::*;
use crate::scene::{
    AnimationState, PendingCharacterShows, StageState, VisualTween,
    character::poll_pending_character_shows, character_composite::advance_group_fades,
};
use crate::script::story::{capture_runtime_save, compile_story_bytecode};
use crate::state::SaveGameData;

const SCRIPT: &str = "poses.hks";

fn character_app(fixture: &TempFixtureDir, source: &str) -> App {
    let mut app = build_visual_chain_app(&fixture.0, SCRIPT, source);
    register_alice(&mut app);
    // Clearing a slot retires the outgoing part without loading a replacement.
    app.world_mut()
        .resource_mut::<crate::character::CharacterCatalog>()
        .characters
        .get_mut("alice")
        .unwrap()
        .expressions
        .insert(
            "clear".into(),
            crate::character::CharacterExpressionDefinition {
                slot: Some(1),
                parts: Vec::new(),
                expressions: Vec::new(),
            },
        );
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        Duration::from_millis(10),
    ))
    .add_systems(
        Update,
        (poll_pending_character_shows, advance_group_fades)
            .chain()
            .after(crate::scene::process_script_commands)
            .before(crate::scene::animate_visual_tweens),
    );
    app
}

fn story(app: &App) -> &StoryRuntime {
    let runtime = app.world().resource::<ScriptRuntimeState>();
    assert!(!runtime.is_failed(), "{:?}", runtime.failure());
    runtime.story().unwrap()
}

fn reload(fixture: &TempFixtureDir, source: &str, save: SaveGameData) -> App {
    let bytes = crate::storage::encode_save_data(&save);
    let decoded = crate::storage::decode_save_data(&bytes).unwrap();
    let code = compile_story_bytecode(&decoded.resume_script, source).unwrap();
    let mut restored = StoryRuntime::restore(code, decoded.vm_snapshot.unwrap()).unwrap();
    if let Some(boundary) = restored.restored_boundary_event() {
        restored.enqueue_event(boundary);
    }
    let mut app = character_app(fixture, source);
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .start_story(restored);
    crate::scene::snapshot::restore_for_test(&mut app, decoded.scene);
    app.add_systems(
        Update,
        crate::scene::character::reconcile_restored_characters.before(drive_story_runtime),
    );
    app
}

fn assert_hidden(app: &App) {
    let world = app.world();
    assert_eq!(story(app).active_character_shows(), 0);
    assert!(world.resource::<AnimationState>().waits.is_empty());
    assert!(world.resource::<PendingCharacterShows>().items.is_empty());
    let stage = world.resource::<StageState>();
    assert!(stage.character_active_parts.is_empty());
    assert!(stage.character_exiting.is_empty());
    for &entity in stage.sprites.values() {
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Hidden));
        assert!(world.get::<VisualTween>(entity).is_none());
    }
    let scene = &world.resource::<SceneSharedState>().0;
    assert!(scene.sprites.is_empty() && scene.actor_exits.is_empty());
}

#[test]
fn overlapping_pose_swaps_complete_all_tracks_and_stay_hidden_after_load() {
    let fixture = TempFixtureDir::new("pose_swaps");
    for (pose, swap_ms, hide_ms) in [
        ("surprised", 300, 0),
        ("surprised", 300, 80),
        ("surprised", 0, 0),
        ("clear", 300, 0),
        ("clear", 0, 80),
    ] {
        // The first reveal warms the shared image. The following two shows
        // exercise part fades, independent of the asynchronous image load.
        let source = format!(
            r#"
            let alice = char("alice")
            alice.pose("happy").show().time(0ms).await()
            alice.pose("sad").at(.pos(100, 0)).show().time(300ms)
            delay().time(30ms).await()
            alice.pose("{pose}").at(.pos(100, 0)).show().time({swap_ms}ms)
            delay().time(30ms).await()
            alice.hide().time({hide_ms}ms).await()
            "After hide"
        "#
        );
        let mut app = character_app(&fixture, &source);
        let mut tracks = std::collections::HashSet::new();
        let mut fades = std::collections::HashSet::new();
        let mut saw_exit = false;
        for _ in 0..500 {
            app.update();
            let world = app.world();
            let stage = world.resource::<StageState>();
            saw_exit |= stage.character_exiting.contains("alice");
            let animations = world.resource::<AnimationState>();
            for wait in &animations.waits {
                tracks.extend(wait.ids.iter().copied());
            }
            for &part in stage.sprites.values() {
                if let Some(tween) = world.get::<VisualTween>(part)
                    && let Some(id) = tween.animation_id
                {
                    assert!(!animations.completed.contains(&id));
                    assert!(tween.timer.elapsed() < Duration::from_millis(300));
                    fades.insert(id);
                }
            }
            if tracks.len() == 6
                && !stage.character_exiting.contains("alice")
                && stage.character_active_parts.contains_key("alice")
            {
                let sad = stage.sprites["character::alice::slot-001-sad"];
                if swap_ms == 0 {
                    assert!(world.get::<VisualTween>(sad).is_none());
                }
                assert!(
                    fades.iter().any(|id| animations.completed.contains(id)),
                    "the previous fade must finish at replacement, before hide"
                );
            }
            if world.resource::<DialogueState>().waiting.is_some() {
                break;
            }
            if !world.resource::<PendingCharacterShows>().items.is_empty() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(app.world().resource::<DialogueState>().waiting.is_some());
        assert_eq!(saw_exit, hide_ms != 0);
        assert_eq!(fades.len(), if swap_ms == 0 { 1 } else { 2 });
        assert_eq!(tracks.len(), 6, "three shows with two tracks each");
        let animations = app.world().resource::<AnimationState>();
        assert!(tracks.iter().all(|id| animations.completed.contains(id)));
        assert_hidden(&app);
        let save = capture_runtime_save(app.world().resource(), app.world().resource()).unwrap();
        let mut loaded = reload(&fixture, &source, save);
        for _ in 0..4 {
            loaded.update();
            assert_hidden(&loaded);
        }
        assert!(
            loaded
                .world()
                .resource::<StageState>()
                .character_roots
                .is_empty()
        );
    }
}

#[test]
fn video_show_without_a_clip_then_same_batch_hide_releases_both_tracks() {
    let fixture = TempFixtureDir::new("video_hide");
    let mut app = character_app(
        &fixture,
        r#"
        let alice = char("alice")
        alice.show().time(300ms)
        alice.hide().time(0ms).await()
        "After hide"
    "#,
    );
    app.init_resource::<crate::scene::actor_video::VideoActorRuntime>()
        .init_resource::<crate::scene::actor_video::OffscreenLayerPool>();
    let mut catalog = app
        .world_mut()
        .resource_mut::<crate::character::CharacterCatalog>();
    let actor = catalog.characters.get_mut("alice").unwrap();
    actor.kind = crate::character::CharacterKind::Video;
    actor.video = Some(default());
    for _ in 0..4 {
        app.update();
    }
    assert!(app.world().resource::<DialogueState>().waiting.is_some());
    assert_hidden(&app);
}

#[test]
fn restored_exit_reconnects_placement_without_revealing_the_actor() {
    let fixture = TempFixtureDir::new("restore_exit");
    let source = r#"
        let alice = char("alice")
        alice.show().time(0ms).await()
        alice.at(.pos(100, 0)).show().time(300ms)
        delay().time(50ms).await()
        alice.hide().time(150ms).await()
        "After hide"
    "#;
    let mut app = character_app(&fixture, source);
    for _ in 0..500 {
        app.update();
        if app
            .world()
            .resource::<SceneSharedState>()
            .0
            .actor_exits
            .contains_key("alice")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let save = capture_runtime_save(app.world().resource(), app.world().resource()).unwrap();
    assert!(
        save.scene.actor_exits["alice"]
            .placement
            .trajectory
            .is_some()
    );
    assert_eq!(story(&app).active_character_shows(), 1);
    let mut loaded = reload(&fixture, source, save);
    loaded.update();
    assert!(
        loaded
            .world()
            .resource::<StageState>()
            .character_exiting
            .contains("alice")
    );
    let waits = &loaded.world().resource::<AnimationState>().waits;
    assert_eq!(waits.len(), 1);
    assert_eq!(
        waits[0].ids,
        [crate::script::story::AnimationId::new(waits[0].done).placement()]
    );
    for _ in 0..500 {
        loaded.update();
        if loaded.world().resource::<DialogueState>().waiting.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(loaded.world().resource::<DialogueState>().waiting.is_some());
    assert_hidden(&loaded);
}

#[test]
fn legacy_shows_after_completed_hide_retire_but_initial_loading_show_replays() {
    let fixture = TempFixtureDir::new("legacy_shows");
    for hide in [true, false] {
        let source = format!(
            r#"
            let alice = char("alice")
            alice.pose("happy").show().time(300ms)
            alice.pose("sad").show().time(300ms)
            {}
            "Checkpoint"
        "#,
            if hide {
                "alice.hide().time(0ms).await()"
            } else {
                ""
            }
        );
        let mut live = StoryRuntime::new(compile_story_bytecode(SCRIPT, &source).unwrap()).unwrap();
        // Reproduce old checkpoints by delivering only the hide receipt.
        while let Some(event) = live.step().unwrap() {
            if let StoryRuntimeEvent::TaskEffect {
                instance,
                effect: StoryEffect::HideCharacter { .. },
                ..
            } = event
            {
                live.complete_task_effect(instance).unwrap();
            }
        }
        assert_eq!(live.active_character_shows(), 2);
        let mut loaded = reload(
            &fixture,
            &source,
            SaveGameData {
                resume_script: SCRIPT.into(),
                vm_snapshot: Some(live.snapshot().unwrap()),
                ..default()
            },
        );
        for _ in 0..4 {
            loaded.update();
        }
        let stage = loaded.world().resource::<StageState>();
        if hide {
            assert_hidden(&loaded);
            assert!(stage.character_roots.is_empty());
        } else {
            assert!(
                stage.character_active_parts["alice"]
                    .iter()
                    .any(|id| id.ends_with("sad"))
            );
            assert!(story(&loaded).active_character_shows() > 0);
        }
    }
}
