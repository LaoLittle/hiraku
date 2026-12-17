#[test]
fn keyframe_images_overlay_instead_of_participating_in_flex_layout() {
    use super::*;
    for (x, y, width, height) in [(0.0, 0.0, 2560.0, 1440.0), (440.0, 240.0, 1380.0, 730.0)] {
        let mut node = Node::default();
        apply_screen_layout(
            &mut node,
            &ScreenLayout {
                keyframes: vec![crate::ui::UiKeyframe::Rect(0.0, x, y, width, height, 1.0)],
                ..default()
            },
        );
        assert_eq!(node.position_type, PositionType::Absolute);
        assert_eq!(node.flex_shrink, 0.0);
        assert_eq!(node.left, px(x as f32));
        assert_eq!(node.top, px(y as f32));
        assert_eq!(node.width, px(width as f32));
        assert_eq!(node.height, px(height as f32));
    }
}

use std::time::Duration;



use super::*;
use crate::{
    script::ui::{UiContext, evaluate_ui_component_named_with_args},
    state::StoredValue,
};
use std::collections::HashMap;

#[test]
fn closing_modal_restores_parent_entity_and_its_story_wait() {
    let mut world = World::new();
    let title = world.spawn_empty().id();
    let phone = world.spawn_empty().id();
    let settings = world.spawn_empty().id();
    let request = ScriptRequestId(42);
    let mut state = ScreenUiState {
        active_root: Some(settings),
        stack: vec![(title, Some(request)), (phone, None)],
        ..default()
    };
    let overlays = OverlayUiState {
        roots: HashMap::from([("dialogue".into(), title)]),
        ..default()
    };
    assert!(state.accepts_input(settings, &overlays));
    assert!(!state.accepts_input(phone, &overlays));
    assert!(!state.accepts_input(title, &overlays));
    close_screen_ui(&mut world.commands(), &mut state);
    world.flush();
    assert!(world.get_entity(settings).is_err());
    assert!(world.get_entity(phone).is_ok());
    assert_eq!(state.active_root, Some(phone));
    assert_eq!(state.waiting, None);
    assert_eq!(
        world.get::<GlobalZIndex>(phone).expect("active layer").0,
        SCREEN_MODAL_ACTIVE_Z + SCREEN_MODAL_STRIDE
    );

    close_screen_ui(&mut world.commands(), &mut state);
    world.flush();
    assert!(world.get_entity(phone).is_err());
    assert_eq!(state.active_root, Some(title));
    assert_eq!(state.waiting, Some(request));
    assert!(state.stack.is_empty());

    clear_screen_ui(&mut world.commands(), &mut state);
    world.flush();
    assert!(world.get_entity(title).is_err());
    assert_eq!(state.waiting, None);
}

#[test]
fn initially_empty_screen_recomposes_when_host_model_changes() {
    let model = |visible| {
        StoredValue::Map(BTreeMap::from([(
            "visible".into(),
            StoredValue::Bool(visible),
        )]))
    };
    let screen = evaluate_ui_component_named_with_args(
        "memory://dialogue.hks",
        "canvas { if dialogue.visible { text(\"Alice\") } }",
        UiContext::new(BTreeMap::from([("dialogue".into(), model(false))])),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("empty UI is valid");
    assert!(screen.children.is_empty());
    let renderer = screen.composition.expect("composition");
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<TextureCatalog>()
        .init_resource::<TermCatalog>()
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_systems(Update, recompose_screen_ui);
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            crate::scene::widgets::UiLocalState(renderer.globals.clone()),
            ScreenComposition {
                rendered: renderer.globals.clone(),
                renderer,
            },
        ))
        .id();
    for visible in [true, false, true] {
        app.world_mut()
            .resource_mut::<UiModels>()
            .set("dialogue", model(visible));
        app.update();
        let mut text = app.world_mut().query::<&Text>();
        assert_eq!(
            text.iter(app.world())
                .map(|text| text.0.as_str())
                .collect::<Vec<_>>(),
            if visible { vec!["Alice"] } else { vec![] },
        );
    }
    let child = app.world().get::<Children>(root).expect("visible children")[0];
    app.update();
    assert_eq!(
        app.world().get::<Children>(root).expect("stable children")[0],
        child
    );

    // Recomposition before the first layout must keep InitialScrollAnchor instead of
    // copying an unanchored (0, 0) ScrollPosition; after anchor removal, preserve scroll.
    let mut world = World::new();
    let scroll_root = world.spawn_empty().id();
    let old_anchored = world
        .spawn((
            ScreenUiScrollable { speed: 80.0 },
            crate::ui::InitialScrollAnchor(crate::ui::ScrollAnchor::Bottom),
            ScrollPosition::default(),
        ))
        .id();
    world.entity_mut(scroll_root).add_child(old_anchored);
    let next_anchored = world
        .spawn((
            ScreenUiScrollable { speed: 80.0 },
            crate::ui::InitialScrollAnchor(crate::ui::ScrollAnchor::Bottom),
            ScrollPosition::default(),
        ))
        .id();
    preserve_scroll_positions(&mut world, scroll_root, &[next_anchored]);
    assert!(
        world
            .get::<crate::ui::InitialScrollAnchor>(next_anchored)
            .is_some(),
        "unapplied InitialScrollAnchor must survive recomposition"
    );

    world
        .entity_mut(old_anchored)
        .remove::<crate::ui::InitialScrollAnchor>()
        .insert(ScrollPosition(Vec2::new(0.0, 240.0)));
    let next_scrolled = world
        .spawn((
            ScreenUiScrollable { speed: 80.0 },
            crate::ui::InitialScrollAnchor(crate::ui::ScrollAnchor::Bottom),
            ScrollPosition::default(),
        ))
        .id();
    preserve_scroll_positions(&mut world, scroll_root, &[next_scrolled]);
    assert!(
        world
            .get::<crate::ui::InitialScrollAnchor>(next_scrolled)
            .is_none()
    );
    assert_eq!(
        world.get::<ScrollPosition>(next_scrolled).unwrap().0,
        Vec2::new(0.0, 240.0)
    );
}

#[test]
fn looping_ui_audio_dies_with_its_owner_not_other_sounds() {
    let mut app = App::new();
    app.add_systems(Update, cleanup_ui_sounds);
    let root = app.world_mut().spawn(ScreenUiRoot).id();
    let sound = app.world_mut().spawn(UiSoundOwner(root)).id();
    let unrelated = app.world_mut().spawn_empty().id();
    app.update();
    assert!(app.world().entities().contains(sound));
    app.world_mut().despawn(root);
    app.update();
    assert!(!app.world().entities().contains(sound));
    assert!(app.world().entities().contains(unrelated));
}

#[test]
fn timed_overlay_operation_completes_only_after_its_root_is_removed() {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<OverlayUiState>()
        .add_message::<ScriptResponseMessage>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, expire_overlays);
    let root = app
        .world_mut()
        .spawn((
            ScreenUiRoot,
            OverlayLifetime(Timer::new(Duration::from_nanos(1), TimerMode::Once)),
        ))
        .id();
    let done = crate::script::story::ScriptRequestId(2);
    app.world_mut().spawn(OverlayOperationWait {
        root: Some(root),
        done,
        until_removed: true,
    });
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::ZERO);
    app.update();
    assert!(app.world().get_entity(root).is_ok());
    assert!(
        app.world()
            .resource::<Messages<ScriptResponseMessage>>()
            .is_empty()
    );
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(Duration::from_nanos(1));
    app.update();
    assert!(app.world().get_entity(root).is_err());
    app.update();
    let responses: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ScriptResponseMessage>>()
        .drain()
        .collect();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].request, done);
}

#[test]
fn reactive_opacity_updates_in_place_without_structural_recomposition() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://opacity.hks",
        "global var alpha: Float = 0.25\ncanvas { text(\"Hello\").opacity(alpha) }",
        UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("reactive opacity UI is valid");
    let composition = screen.composition.as_ref().expect("composition");
    assert!(
        !composition
            .document
            .plan
            .structural_globals
            .iter()
            .any(|g| g.ends_with("alpha")),
        "reactive opacity must not make `alpha` a structural global: {:?}",
        composition.document.plan.structural_globals
    );

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<UiStyle>()
        .init_resource::<UiModels>()
        .insert_resource(UiFonts {
            regular: Handle::default(),
            _fonts: vec![],
        })
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, update_ui_reactive_bindings);

    let spawned = {
        let world = app.world_mut();
        let asset_server = world.resource::<AssetServer>().clone();
        let ui_fonts = world.resource::<UiFonts>().clone();
        let ui_style = world.resource::<UiStyle>().clone();
        let mut commands = world.commands();
        let spawned = spawn_screen_ui(
            &mut commands,
            &asset_server,
            &ui_fonts,
            &ui_style,
            &screen,
            false,
        );
        world.flush();
        spawned
    };

    let (text_entity, initial_opacity) = {
        let mut q = app
            .world_mut()
            .query::<(Entity, &crate::scene::ui_keyframes::Opacity, &crate::ui::UiReactiveOpacityBinding)>();
        let (entity, opacity, _) = q.single(app.world()).expect("reactive opacity entity");
        (entity, opacity.0)
    };
    assert!((initial_opacity - 0.25).abs() < 1e-4);

    // Mutate local state directly (as `.onUpdate` does) and verify Opacity updates in place.
    {
        let mut local = app
            .world_mut()
            .get_mut::<crate::scene::widgets::UiLocalState>(spawned.root)
            .expect("local state");
        let key = local
            .0
            .keys()
            .find(|k| k.ends_with("alpha"))
            .cloned()
            .expect("alpha global");
        local.0.insert(key, hiraku_script::Value::Number(0.8));
    }
    app.update();
    let updated = app
        .world()
        .get::<crate::scene::ui_keyframes::Opacity>(text_entity)
        .expect("opacity component")
        .0;
    assert!((updated - 0.8).abs() < 1e-4, "expected 0.8, got {updated}");
}

#[test]
fn ui_visuals_finish_emits_choice_response_when_choice_index_is_set() {
    let mut app = App::new();
    app.init_resource::<ScreenUiState>()
        .add_message::<ScriptResponseMessage>();
    let root = app.world_mut().spawn(ScreenUiRoot).id();
    let request = ScriptRequestId(77);
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
    app.world_mut().resource_mut::<ScreenUiState>().waiting = Some(request);

    let payload = crate::script::ui::UiPayload::plain(&hiraku_script::Value::Int(1)).expect("payload");
    let mut system_state: bevy::ecs::system::SystemState<(
        Commands,
        ResMut<ScreenUiState>,
        MessageWriter<ScriptResponseMessage>,
    )> = bevy::ecs::system::SystemState::new(app.world_mut());
    {
        let (mut commands, mut screen, mut responses) = system_state.get_mut(app.world_mut()).unwrap();
        crate::scene::ui_visuals::finish(&mut commands, &mut screen, &mut responses, payload, true, Some(1));
    }
    system_state.apply(app.world_mut());

    let responses: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<ScriptResponseMessage>>()
        .drain()
        .collect();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].request, request);
    assert!(matches!(
        &responses[0].response,
        ScriptResponse::Choice(StoredValue::Int(1))
    ));
}
