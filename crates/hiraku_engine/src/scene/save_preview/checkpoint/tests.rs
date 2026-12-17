use super::{PendingSlotMutation, request_runtime_save};
use crate::{effect::{custom::{CustomScreenEffectMaterial, CustomScreenEffectPlayer}, transition::{RuleTransitionMaterial, RuleTransitionPlayer}}, scene::{save_preview::{SavePreview, SlotMutationQueue, tick_captures}, AlphaMaskMaterial, AnimationState, BackgroundLayer, DialogueHistoryState, DialogueState, FrontendState, MultiplyMaterial, PendingCharacterShows, PendingMovieWaits, SpriteActor, StageState, VisualTween, WorldSprite, WorldSpriteMaterial}, script::story::ScriptRuntimeState, state::SceneSharedState};
use bevy::{ecs::system::RunSystemOnce, prelude::*, time::TimeUpdateStrategy};
use std::time::{Duration, Instant};

fn isolated(name: &str) -> bool {
    const CHILD: &str = "HIRAKU_PHASE_CAPTURE_CHILD";
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    if std::env::var(CHILD).ok().as_deref() == Some(&name) {
        return true;
    }
    assert!(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env(CHILD, &name)
            .status()
            .unwrap()
            .success()
    );
    false
}

fn app() -> App {
    hiraku_storage::initialize_runtime("phase-capture-fixture", vec![]);
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )))
        .init_asset::<Image>()
        .init_asset::<hiraku_video::VideoAsset>()
        .init_asset::<Mesh>()
        .init_resource::<Assets<AlphaMaskMaterial>>()
        .init_resource::<Assets<MultiplyMaterial>>()
        .init_resource::<Assets<RuleTransitionMaterial>>()
        .init_resource::<Assets<CustomScreenEffectMaterial>>()
        .init_resource::<Assets<WorldSpriteMaterial>>()
        .init_resource::<SceneSharedState>()
        .init_resource::<StageState>()
        .init_resource::<PendingMovieWaits>()
        .init_resource::<hiraku_video::VideoPlayer>()
        .init_resource::<PendingCharacterShows>()
        .init_resource::<DialogueState>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<FrontendState>()
        .init_resource::<AnimationState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<SavePreview>()
        .init_resource::<SlotMutationQueue>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(
            Update,
            tick_captures.in_set(crate::RuntimePhase::Completions),
        )
        .add_systems(
            Update,
            (
                crate::scene::animate_visual_tweens,
                crate::scene::animate_rule_transitions,
                crate::scene::animate_custom_effects,
            )
                .in_set(crate::RuntimePhase::Animate),
        );
    crate::configure_runtime_phases(&mut app);
    crate::register_runtime_capture(&mut app);
    app.world_mut()
        .resource_mut::<ScriptRuntimeState>()
        .current_script = Some("capture.hks".into());
    app.update();
    app
}

fn request(mut commands: Commands, runtime: Res<ScriptRuntimeState>) {
    request_runtime_save(&mut commands, "phase".into(), String::new(), &runtime, Vec::new()).unwrap();
}

fn admit(app: &mut App, root: &std::path::Path) {
    app.world_mut().run_system_once(request).unwrap();
    // The real UI producer is used; redirect its destination before any IO starts.
    let world = app.world_mut();
    world
        .query::<&mut PendingSlotMutation>()
        .single_mut(world)
        .unwrap()
        .root = Some(root.to_owned());
}

fn finish(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.update();
        let world = app.world_mut();
        if world
            .query::<&PendingSlotMutation>()
            .iter(world)
            .next()
            .is_none()
        {
            return;
        }
        assert!(Instant::now() < deadline, "captured save never published");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn read_durable_save(root: &std::path::Path) -> crate::state::SaveGameData {
    let backend = hiraku_storage::BufferedStorage::new(root, "hiraku.save", "sav");
    bevy::tasks::block_on(backend.wait_for_durability()).unwrap();
    let snapshot = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|extension| extension == "sav"))
        .expect("missing durable .sav snapshot");
    crate::storage::decode_save_data(&std::fs::read(snapshot).unwrap()).unwrap()
}

#[test]
fn saved_scene_contains_same_frame_tweens_and_completed_background_effects() {
    if !isolated("saved_scene_contains_same_frame_tweens_and_completed_background_effects") {
        return;
    }
    for kind in ["rule", "custom"] {
        let mut app = app();
        let root = std::env::temp_dir().join(format!("hiraku-phase-save-{}", uuid::Uuid::new_v4()));
        let actor = app
            .world_mut()
            .spawn((
                SpriteActor {
                    id: "portrait".into(),
                    path: "portrait.png".into(),
                },
                WorldSprite::from_color(Color::WHITE, Vec2::ONE),
                Transform::from_xyz(12.0, 0.0, crate::scene::STAGE_Z_SPRITE),
                Visibility::Visible,
                VisualTween {
                    from_alpha: Some(1.0),
                    to_alpha: Some(0.25),
                    from_translation: Some(Vec3::new(12.0, 0.0, crate::scene::STAGE_Z_SPRITE)),
                    to_translation: Some(Vec3::new(84.0, 0.0, crate::scene::STAGE_Z_SPRITE)),
                    from_scale: None,
                    to_scale: None,
                    timer: Timer::new(Duration::from_millis(100), TimerMode::Once),
                    animation_id: None,
                    despawn_on_finish: false,
                },
            ))
            .id();
        let previous = app
            .world_mut()
            .spawn(BackgroundLayer {
                path: "previous.png".into(),
            })
            .id();
        app.world_mut().resource_mut::<StageState>().background = Some(previous);
        if kind == "rule" {
            let transition = app
                .world_mut()
                .spawn(RuleTransitionPlayer {
                    material: default(),
                    target_path: "committed.png".into(),
                    target_image: default(),
                    previous_background: previous,
                    timer: Timer::new(Duration::from_millis(100), TimerMode::Once),
                    animation_id: None,
                })
                .id();
            app.world_mut().resource_mut::<StageState>().transition = Some(transition);
        } else {
            let effect = app
                .world_mut()
                .spawn(CustomScreenEffectPlayer {
                    material: default(),
                    target_path: Some("committed.png".into()),
                    target_image: Some(default()),
                    previous_background: Some(previous),
                    timer: Timer::new(Duration::from_millis(100), TimerMode::Once),
                    animation_id: None,
                })
                .id();
            app.world_mut().resource_mut::<StageState>().screen_effect = Some(effect);
        }
        admit(&mut app, &root);
        app.update();
        // A later live mutation must not bleed into the immutable captured save.
        app.world_mut()
            .get_mut::<Transform>(actor)
            .unwrap()
            .translation
            .x = 999.0;
        finish(&mut app);
        let saved = read_durable_save(&root);
        assert_eq!(saved.scene.sprites[0].x, 84.0, "{kind}");
        assert_eq!(saved.scene.sprites[0].alpha, 0.25, "{kind}");
        assert_eq!(
            saved.scene.background.as_ref().unwrap().path,
            "committed.png",
            "{kind}"
        );
        assert_eq!(
            app.world().resource::<SceneSharedState>().0.sprites[0].x,
            999.0
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn slot_waits_only_for_unrepresentable_compound_exit_frames() {
    if !isolated("slot_waits_only_for_unrepresentable_compound_exit_frames") { return; }
    let mut app = app();
    let root = std::env::temp_dir().join(format!("hiraku-exit-save-{}", uuid::Uuid::new_v4()));
    let part = app.world_mut().spawn((
        SpriteActor { id: "character::alice::face".into(), path: "face.png".into() },
        crate::scene::CharacterPartVisual { base_alpha: 1.0, rect: None },
        WorldSprite::from_color(Color::WHITE, Vec2::ONE), Transform::default(), Visibility::Visible,
        VisualTween {
            from_alpha: Some(0.0), to_alpha: Some(1.0), from_translation: None, to_translation: None,
            from_scale: None, to_scale: None, timer: Timer::new(Duration::from_secs(1), TimerMode::Once),
            animation_id: None, despawn_on_finish: false,
        },
    )).id();
    app.world_mut().resource_mut::<StageState>().character_exiting.insert("alice".into());
    admit(&mut app, &root);
    app.update();
    let world = app.world_mut();
    assert!(world.query::<&PendingSlotMutation>().single(world).unwrap().snapshot.is_some());
    let error = crate::script::story::capture_runtime_save(world.resource(), world.resource()).unwrap_err();
    assert!(error.to_string().contains("during an expression crossfade"));
    world.entity_mut(part).remove::<VisualTween>();
    app.update();
    let world = app.world_mut();
    assert!(world.query::<&PendingSlotMutation>().single(world).unwrap().input.is_some());
    finish(&mut app);
    let saved = read_durable_save(&root);
    assert!(!saved.scene.exit_crossfade_pending);
    assert!(saved.scene.sprites.iter().any(|sprite| sprite.id == "character::alice::face"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn replacing_the_session_before_capture_cannot_publish_the_old_save_intent() {
    if !isolated("replacing_the_session_before_capture_cannot_publish_the_old_save_intent") {
        return;
    }
    let mut app = app();
    let root = std::env::temp_dir().join(format!("hiraku-retired-save-{}", uuid::Uuid::new_v4()));
    admit(&mut app, &root);
    app.insert_resource(ScriptRuntimeState::default());
    finish(&mut app);
    assert!(!root.exists(), "retired session published a checkpoint");
    assert!(app.world().resource::<FrontendState>().notice.is_none());
    assert!(
        crate::storage::storage_ready(),
        "retired intent retained Writing"
    );
}
