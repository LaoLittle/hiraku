use super::*;
use crate::{scene::widgets::UiCallbackRequest, script::{story::ScriptRuntimeState, ui::{UiContext, evaluate_ui_component_named_with_args}}, ui::{OverlayUiState, ScreenUiState}};

#[test]
fn physical_contact_dispatch_respects_mount_ownership_and_never_releases_into_picking() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://gesture.ui.hks", "import ui.widgets.*; canvas {}.onTwoFingerTap {}.onThreeFingerPress {}.onSwipeUp {}",
        UiContext::default(), &Default::default(), &Default::default(), &[crate::state::StoredValue::Map(Default::default())],
    ).expect("gesture screen");
    let mut app = App::new();
    app.init_resource::<bevy::picking::pointer::PointerMap>()
        .init_resource::<ScreenUiState>().init_resource::<OverlayUiState>().init_resource::<ScriptRuntimeState>()
        .insert_resource(HirakuCanvas { image: Handle::default(), size: UVec2::new(800, 600) })
        .insert_resource(HirakuInputTarget(Handle::default()))
        .add_message::<HirakuPointerInput>().add_message::<HirakuScrollInput>().add_message::<PointerInput>()
        .add_message::<PointerScroll>().add_message::<UiCallbackRequest>().add_systems(Update, bridge_virtual_pointers);
    let mut spawn = |z| {
        let world = app.world_mut();
        let root = world.spawn(GlobalZIndex(z)).id();
        multi_touch::mount(&mut world.commands(), root, &screen);
        world.flush();
        root
    };
    let back = spawn(1);
    let front = spawn(2);
    let hidden = spawn(3);
    app.world_mut().entity_mut(hidden).insert(InheritedVisibility::HIDDEN);
    app.world_mut().resource_mut::<OverlayUiState>().roots.extend([("back".into(), back), ("front".into(), front), ("hidden".into(), hidden)]);

    use HirakuPointerPhase::*;
    let send = |app: &mut App, events: &[(u64, HirakuPointerPhase)]| {
        for &(id, phase) in events {
            app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Touch(id), uv: Vec2::splat(0.5), phase });
        }
        app.update();
        let callbacks = app.world_mut().resource_mut::<Messages<UiCallbackRequest>>().drain().map(|req| req.root).collect::<Vec<_>>();
        let releases = app.world_mut().resource_mut::<Messages<PointerInput>>().drain().filter(|e| matches!(e.action, PointerAction::Release(_))).count();
        (callbacks, releases)
    };
    let move_up = |app: &mut App, phase| {
        app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Touch(4), uv: Vec2::new(0.5, 0.25), phase });
        send(app, &[])
    };
    send(&mut app, &[(4, Press)]);
    assert_eq!(move_up(&mut app, Move), (vec![], 0));
    assert_eq!(move_up(&mut app, Release), (vec![front], 0));
    send(&mut app, &[(4, Press)]);
    move_up(&mut app, Move);
    assert_eq!(move_up(&mut app, Cancel), (vec![], 0));
    send(&mut app, &[(4, Press)]);
    move_up(&mut app, Move);
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(back);
    assert_eq!(move_up(&mut app, Release), (vec![], 0));
    app.world_mut().resource_mut::<ScreenUiState>().active_root = None;

    assert_eq!(send(&mut app, &[(0, Press), (1, Press), (0, Release)]), (vec![], 0));
    assert_eq!(send(&mut app, &[(1, Release)]), (vec![front], 0));

    // A root above a modal by Z alone is NOT permitted input.
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(back);
    assert_eq!(send(&mut app, &[(0, Press), (1, Press), (2, Press)]), (vec![back], 0));
    assert_eq!(send(&mut app, &[(1, Release), (0, Release), (2, Release)]), (vec![], 0));

    // Do not deliver a captured release to a replacement modal or story session.
    send(&mut app, &[(7, Press), (8, Press)]);
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(front);
    assert_eq!(send(&mut app, &[(7, Release), (8, Release)]), (vec![], 0));
    send(&mut app, &[(7, Press)]);
    app.world_mut().insert_resource(ScriptRuntimeState::default());
    assert_eq!(send(&mut app, &[(8, Press), (7, Release), (8, Release)]), (vec![], 1));
}
