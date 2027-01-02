use super::*;
use bevy::ecs::world::CommandQueue;
use crate::{state::{StoredValue, SceneSharedState}, ui::ScreenNode, scene::dialogue::{DialogueState, DialogueHistoryState}};

fn evaluate(source: &str) -> ScreenSpec {
    crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://dependencies.hks", source, crate::script::ui::UiContext::default(),
        &TextureCatalog::default(), &TermCatalog::default(), &[StoredValue::Map(BTreeMap::new())],
    ).unwrap()
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
        .init_resource::<TextureCatalog>().init_resource::<TermCatalog>()
        .init_resource::<UiStyle>().init_resource::<UiModels>()
        .init_resource::<ScreenUiState>().init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .init_resource::<crate::input::HirakuTextFocus>()
        .insert_resource(UiFonts { regular: Handle::default(), _fonts: vec![] })
        .add_message::<ScriptResponseMessage>().add_message::<PointerClick>()
        .add_message::<crate::scene::widgets::UiCallbackRequest>();
    app
}

fn mount(app: &mut App, screen: &ScreenSpec) -> Entity {
    let assets = app.world().resource::<AssetServer>().clone();
    let fonts = UiFonts { regular: Handle::default(), _fonts: vec![] };
    let mut queue = CommandQueue::default();
    let root = {
        let mut commands = Commands::new(&mut queue, app.world());
        spawn_screen_ui(&mut commands, &assets, &fonts, &UiStyle::default(), screen, true).root
    };
    queue.apply(app.world_mut());
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
    root
}

#[test]
fn transient_geometry_failure_recovers_on_the_next_dependency_change() {
    let screen = evaluate("global var width: Float = 20; box { column {}.size(width, 30) }");
    let ScreenNode::Column(column) = &screen.root_children()[0] else { panic!("column") };
    let mut app = App::new();
    app.init_resource::<UiModels>().add_systems(Update, update_ui_geometry);
    let root = app.world_mut().spawn(crate::scene::widgets::UiLocalState(screen.composition.as_ref().unwrap().globals.clone())).id();
    let entity = app.world_mut().spawn((
        ChildOf(root), Node::default(),
        UiReactiveGeometry {
            base_node: Node::default(),
            layout: column.layout.clone(),
            parent_ctx: Default::default(),
            is_authored_root: false,
            scroll_viewport: None,
            placement_visual: None,
            text_leaf: None,
            button_normal_group: None,
            slots: vec![(
                crate::scene::screen_ui::bindings::ReactiveGeoSlot::Width,
                *column.layout.reactive_width.clone().unwrap(),
                u64::MAX,
            )],
        },
    )).id();
    app.update();
    assert_eq!(app.world().get::<Node>(entity).unwrap().width, px(20));
    app.world_mut().get_mut::<crate::scene::widgets::UiLocalState>(root).unwrap().0.insert("dependencies.width".into(), hiraku_script::Value::Number(-1.0));
    app.update();
    assert_eq!(app.world().get::<Node>(entity).unwrap().width, px(20), "retain last successful geometry");
    app.world_mut().get_mut::<crate::scene::widgets::UiLocalState>(root).unwrap().0.insert("dependencies.width".into(), hiraku_script::Value::Number(80.0));
    app.update();
    assert_eq!(app.world().get::<Node>(entity).unwrap().width, px(80), "failed binding remains subscribed");
}

#[test]
fn generic_button_states_and_root_modifiers_reach_the_mounted_ui() {
    let screen = evaluate("column { button { row { text(\"idle\") } }.hovered { column { text(\"hover\") } }.pressed { text(\"down\") } }.padding(9).gap(7).size(640, 480).position(12, 16)");
    let mut app = app();
    app.add_systems(Update, handle_screen_buttons);
    let root = mount(&mut app, &screen);
    let viewport = app.world().get::<Children>(root).unwrap()[0];
    let content = app.world().get::<Children>(viewport).unwrap()[0];
    let layout = app.world().get::<Node>(content).unwrap();
    assert_eq!((layout.width, layout.height, layout.left, layout.top), (px(640), px(480), px(12), px(16)));
    assert_eq!(layout.padding, UiRect::all(px(9)));
    assert_eq!(layout.row_gap, px(7));
    let button = app.world_mut().query_filtered::<Entity, With<UiButtonContent>>().single(app.world()).unwrap();
    app.world_mut().entity_mut(button).insert(PickingInteraction::None);
    for interaction in [PickingInteraction::None, PickingInteraction::Hovered, PickingInteraction::Pressed] {
        *app.world_mut().get_mut::<PickingInteraction>(button).unwrap() = interaction;
        app.update();
        let content = app.world().get::<UiButtonContent>(button).unwrap();
        let expected = match interaction {
            PickingInteraction::None => content.normal,
            PickingInteraction::Hovered => content.hovered.unwrap(),
            PickingInteraction::Pressed => content.pressed.unwrap(),
        };
        for group in [Some(content.normal), content.hovered, content.pressed].into_iter().flatten() {
            assert_eq!(*app.world().get::<Visibility>(group).unwrap(), if group == expected { Visibility::Inherited } else { Visibility::Hidden });
            assert_eq!(app.world().get::<Node>(group).unwrap().display, Display::Flex);
        }
        assert_eq!(app.world().get::<Node>(content.normal).unwrap().position_type, PositionType::Relative);
        assert_eq!(app.world().get::<Node>(content.hovered.unwrap()).unwrap().position_type, PositionType::Absolute);
        assert_eq!(app.world().get::<Node>(content.pressed.unwrap()).unwrap().position_type, PositionType::Absolute);
    }
    app.world_mut().get_mut::<ScreenUiButton>(button).unwrap().enabled = false;
    app.update();
    let content = app.world().get::<UiButtonContent>(button).unwrap();
    assert_eq!(*app.world().get::<Visibility>(content.normal).unwrap(), Visibility::Inherited);
    assert_eq!(*app.world().get::<Visibility>(content.pressed.unwrap()).unwrap(), Visibility::Hidden);
}

#[test]
fn hover_tracks_the_picked_subtree_across_recomposition_without_capturing_clicks() {
    use bevy::picking::{backend::{HitData, PointerHits}, pointer::{PointerId, PointerInput, PointerMap}};
    use crate::{scene::widgets::UiCallbackRequest, ui::HoverHandler};
    let screen = evaluate(r#"        global var extra = false
        global var inside = false
        box {
            if extra { text("heading") }
            column { button { text("child") } }.onHoverChange { hovered: Bool -> inside = hovered }
        }"#);
    let plan = &screen.composition.as_ref().unwrap().document.plan;
    assert!(!plan.structural_globals.contains("dependencies.inside"));
    let mut app = app();
    app.init_resource::<PointerMap>().add_message::<PointerHits>().add_message::<PointerInput>()
        .add_systems(Update, (crate::scene::ui_hover::changes::dispatch, recompose_screen_ui).chain());
    let root = mount(&mut app, &screen);
    app.world_mut().spawn(PointerId::Mouse);
    app.world_mut().spawn(PointerId::Touch(7));
    let group = app.world_mut().query_filtered::<Entity, With<HoverHandler>>().single(app.world()).unwrap();
    let button = app.world_mut().query_filtered::<Entity, With<ScreenUiButton>>().single(app.world()).unwrap();
    let policy = app.world().get::<Pickable>(group).unwrap();
    assert!(!policy.should_block_lower && !policy.is_hoverable);
    let blocker = app.world_mut().spawn(Pickable::default()).id();
    let frame = |app: &mut App, samples: &[(PointerId, &[Entity])]| {
        for &(pointer, hits) in samples {
            app.world_mut().write_message(PointerHits::new(pointer, hits.iter().enumerate()
                .map(|(i, &entity)| (entity, HitData::new(root, i as f32, None, None))).collect(), 0.0));
        }
        app.update();
        app.world_mut().resource_mut::<Messages<UiCallbackRequest>>().drain()
            .map(|request| {
                let (_, globals) = crate::script::ui::evaluate_ui_callback_with_args(
                    &request.callback, &BTreeMap::new(), &UiModels::default(), request.arguments,
                ).unwrap();
                globals["dependencies.inside"].clone()
            }).collect::<Vec<_>>()
    };
    let mouse = PointerId::Mouse;
    let touch = PointerId::Touch(7);
    assert!(frame(&mut app, &[(mouse, &[blocker, group])]).is_empty());
    assert_eq!(frame(&mut app, &[(mouse, &[group])]), [hiraku_script::Value::Bool(true)]);
    assert!(frame(&mut app, &[(mouse, &[button]), (touch, &[group])]).is_empty());
    app.world_mut().get_mut::<crate::scene::widgets::UiLocalState>(root).unwrap().0
        .insert("dependencies.extra".into(), hiraku_script::Value::Bool(true));
    assert!(frame(&mut app, &[(touch, &[group])]).is_empty());
    let next = app.world_mut().query_filtered::<Entity, With<HoverHandler>>().single(app.world()).unwrap();
    assert_ne!(next, group);
    assert!(frame(&mut app, &[(touch, &[next])]).is_empty());
    // Press state alone is not hover (including a captured drag outside).
    app.world_mut().entity_mut(next).insert(PickingInteraction::Pressed);
    assert_eq!(frame(&mut app, &[]), [hiraku_script::Value::Bool(false)]);
    assert!(frame(&mut app, &[]).is_empty());
}

#[test]
fn clock_observers_schedule_a_deadline_but_keep_exact_duration_samples() {
    let clock = StoredValue::Map(BTreeMap::from([
        ("elapsedSeconds".into(), StoredValue::Duration(hiraku_script::ScriptDuration::from_nanos(0))),
        ("unixSeconds".into(), StoredValue::Duration(hiraku_script::ScriptDuration::from_nanos(0))),
    ]));
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://clock.hks", "box { text(time.elapsedSeconds.toString()) }",
        crate::script::ui::UiContext::new(BTreeMap::from([("time".into(), clock)])),
        &TextureCatalog::default(), &TermCatalog::default(), &[StoredValue::Map(BTreeMap::new())],
    ).unwrap();
    let renderer = screen.composition.unwrap();
    let mut app = App::new();
    app.init_resource::<Time>().init_resource::<SceneSharedState>().init_resource::<DialogueState>()
        .init_resource::<DialogueHistoryState>().init_resource::<UserSettings>().init_resource::<UiModels>()
        .init_resource::<crate::redraw::RuntimeRedrawDeadline>()
        .add_message::<bevy::window::RequestRedraw>().add_systems(Update, update_builtin_ui_models);
    let observer = app.world_mut().spawn(ScreenComposition { rendered: renderer.globals.clone(), renderer }).id();
    for nanos in [123_456_789, 1] {
        app.world_mut().resource_mut::<Time>().advance_by(std::time::Duration::from_nanos(nanos));
        let expected = app.world().resource::<Time>().elapsed().as_nanos() as i64;
        app.update();
        assert_eq!(app.world().resource::<UiModels>().get("time.elapsedSeconds"), Some(&StoredValue::Duration(hiraku_script::ScriptDuration::from_nanos(expected))));
        assert!(app.world_mut().resource_mut::<crate::redraw::RuntimeRedrawDeadline>().take().is_some());
        assert!(app.world().resource::<Messages<bevy::window::RequestRedraw>>().is_empty(), "clock observation never requests another immediate frame");
    }
    app.world_mut().entity_mut(observer).remove::<ScreenComposition>();
    app.update();
    let unchanged = app.world().resource::<UiModels>().revision();
    app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.fast_forward = true;
    app.update();
    assert_eq!(app.world().resource::<UiModels>().revision(), unchanged, "playback is not an input-permission dependency");
    app.world_mut().resource_mut::<SceneSharedState>().0.input_mode.permissions.advance = false;
    app.update();
    assert_eq!(app.world().resource::<UiModels>().get("input.advance"), Some(&StoredValue::Bool(false)));
}

#[test]
fn ui_time_queries_preserve_backward_compat_and_lazy_redraw_scheduling() {
    use crate::script::capabilities::system_time::{TestClockController, TestClockGuard};

    // 2026-07-05T22:30:45.789Z, UTC+9 -> local 2026-07-06 07:30:45 (ISO Mon=1)
    let initial_ms = 1_783_290_645_789_i64;
    let (clock, _guard) = TestClockController::new(initial_ms, 540);

    let ui_source = r#"
global fn view() -> UiNode {
    let loc = time.local()
    let u = time.utc()
    let ms = time.unixMillis()
    box {
        text(f"{loc.year}-{loc.month}-{loc.day} {loc.hour}:{loc.minute}:{loc.second} wd={loc.weekday} off={loc.utcOffsetMinutes}")
        text(f"{u.year}-{u.month}-{u.day} {u.hour}:{u.minute}:{u.second} off={u.utcOffsetMinutes} ms={ms}")
        text(f"iso={loc} same={loc == u}")
        text(f"compat={time.elapsedSeconds.toString()}/{time.unixSeconds.toString()}")
    }
}
"#;
    let screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://ui_time.hks",
        ui_source,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("UI component using both legacy time fields and new time.* queries compiles and renders");

    let rendered_debug = format!("{screen:?}");
    assert!(
        rendered_debug.contains("2026-7-6 7:30:45 wd=1 off=540"),
        "expected local wall-clock text in rendered UI: {rendered_debug}"
    );
    assert!(
        rendered_debug.contains("2026-7-5 22:30:45 off=0 ms=1783290645789"),
        "expected UTC wall-clock & millis text in rendered UI: {rendered_debug}"
    );
    assert!(
        rendered_debug.contains("iso=2026-07-06T07:30:45.789+09:00 same=true"),
        "expected DateTime toString/equality text in rendered UI: {rendered_debug}"
    );
    assert!(
        rendered_debug.contains("compat="),
        "expected backward-compatible elapsedSeconds/unixSeconds text in rendered UI: {rendered_debug}"
    );

    // Screen observing `time.local()` only (without reading `time.elapsedSeconds`) MUST schedule
    // a 1-second redraw deadline and update `models` without requesting immediate redraws.
    let local_only = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://ui_time_local_only.hks",
        r#"global fn view() -> UiNode { box { text({ time.local().second.toString() }) } }"#,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("reactive time.local() UI compiles");
    let local_renderer = local_only.composition.unwrap();
    assert!(local_renderer.observes_service("time"));

    // Screen NOT reading `time` at all must emit 0 redraw deadlines and 0 idle redraws.
    let static_screen = crate::script::ui::evaluate_ui_component_named_with_args(
        "memory://static_no_time.hks",
        r#"global fn view() -> UiNode { box { text("static") } }"#,
        crate::script::ui::UiContext::default(),
        &TextureCatalog::default(),
        &TermCatalog::default(),
        &[StoredValue::Map(BTreeMap::new())],
    )
    .expect("static UI compiles");
    let static_renderer = static_screen.composition.unwrap();
    assert!(!static_renderer.observes_service("time"));
    assert!(!static_renderer.document.plan.read_globals.contains("time"));

    let mut app = App::new();
    app.edit_schedule(Update, |schedule| {
        schedule.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
    });
    app.init_resource::<Time>()
        .init_resource::<SceneSharedState>()
        .init_resource::<DialogueState>()
        .init_resource::<DialogueHistoryState>()
        .init_resource::<UserSettings>()
        .init_resource::<UiModels>()
        .init_resource::<crate::redraw::RuntimeRedrawDeadline>()
        .add_message::<bevy::window::RequestRedraw>()
        .add_systems(Update, update_builtin_ui_models);

    // Mount only the static screen first: zero deadlines, zero redraw messages after initial seed.
    let static_entity = app
        .world_mut()
        .spawn(ScreenComposition {
            rendered: static_renderer.globals.clone(),
            renderer: static_renderer,
        })
        .id();
    app.update();
    assert!(
        app.world_mut()
            .resource_mut::<crate::redraw::RuntimeRedrawDeadline>()
            .take()
            .is_none(),
        "screen not observing time must not schedule clock redraw deadlines"
    );
    assert!(
        app.world()
            .resource::<Messages<bevy::window::RequestRedraw>>()
            .is_empty()
    );
    let rev_before_idle = app.world().resource::<UiModels>().revision();
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_millis(250));
    app.update();
    assert_eq!(
        app.world().resource::<UiModels>().revision(),
        rev_before_idle,
        "static screen must not dirty UiModels on clock ticks"
    );
    assert!(
        app.world_mut()
            .resource_mut::<crate::redraw::RuntimeRedrawDeadline>()
            .take()
            .is_none()
    );

    // Now mount the `time.local()` observer: deadline is scheduled and unixSeconds reflects test clock.
    app.world_mut().entity_mut(static_entity).despawn();
    let _observer = app
        .world_mut()
        .spawn(ScreenComposition {
            rendered: local_renderer.globals.clone(),
            renderer: local_renderer,
        })
        .id();
    clock.advance_millis(1_000);
    app.world_mut()
        .resource_mut::<Time>()
        .advance_by(std::time::Duration::from_millis(100));
    app.update();
    assert!(
        app.world_mut()
            .resource_mut::<crate::redraw::RuntimeRedrawDeadline>()
            .take()
            .is_some(),
        "time.local() observer must schedule lazy 1-second redraw deadline"
    );
    assert!(
        app.world()
            .resource::<Messages<bevy::window::RequestRedraw>>()
            .is_empty(),
        "time.local() observer must not request immediate frame redraw"
    );
    assert_eq!(
        app.world().resource::<UiModels>().get("time.unixSeconds"),
        Some(&StoredValue::Duration(
            hiraku_script::ScriptDuration::from_nanos((initial_ms + 1_000) * 1_000_000)
        ))
    );

    // Verify TestClockGuard fixed override restores cleanly on drop.
    {
        let _inner = TestClockGuard::fixed(1_700_000_000_000, 0);
        assert_eq!(
            crate::script::capabilities::system_time::now_unix_millis(),
            1_700_000_000_000
        );
    }
    assert_eq!(
        crate::script::capabilities::system_time::now_unix_millis(),
        initial_ms + 1_000
    );
}

#[test]
fn fast_forward_button_applies_its_displayed_action_after_press_interrupts_playback() {
    let model = |enabled| StoredValue::Map(BTreeMap::from([
        ("fastForwardEnabled".into(), StoredValue::Bool(enabled)),
    ]));
    for enabled in [true, false] {
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://printer.hks",
            r#"            global fn main(args: .{}) -> UiNode {
                let start = dialogue.fastForwardEnabled == false
                box { button {
                    if dialogue.fastForwardEnabled { text("stop") } else { text("start") }
                }.onClick { preferences.setFastForward(start) } }
            }"#,
            crate::script::ui::UiContext::new(BTreeMap::from([("dialogue".into(), model(enabled))])),
            &TextureCatalog::default(), &TermCatalog::default(), &[StoredValue::Map(BTreeMap::new())],
        ).unwrap();
        let mut app = app();
        app.add_systems(Update, recompose_screen_ui);
        app.world_mut().resource_mut::<UiModels>().set("dialogue", model(enabled));
        mount(&mut app, &screen);
        let button = app.world_mut().query_filtered::<Entity, With<crate::scene::RuntimeMenuButton>>()
            .single(app.world()).unwrap();
        app.world_mut().entity_mut(button).insert(PickingInteraction::Pressed);
        app.world_mut().resource_mut::<UiModels>().set("dialogue", model(false));
        app.update();
        app.update();
        let callback = &app.world().get::<crate::scene::RuntimeMenuButton>(button).unwrap().callback;
        let (effects, _) = crate::script::ui::evaluate_ui_callback_with_args(
            callback, &BTreeMap::new(), app.world().resource::<UiModels>(), vec![],
        ).unwrap();
        assert_eq!(effects, [crate::ui::UiEffect::SetFastForward(!enabled)]);
    }
}

