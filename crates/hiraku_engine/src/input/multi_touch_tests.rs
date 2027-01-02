use super::*;
use crate::{scene::widgets::UiCallbackRequest, script::{story::ScriptRuntimeState, ui::{UiContext, evaluate_ui_component_named_with_args}}, ui::{OverlayUiState, ScreenUiState}};

#[test]
fn physical_contact_dispatch_respects_mount_ownership_and_never_releases_into_picking() {
    let screen = evaluate_ui_component_named_with_args(
        "memory://gesture.hks", "box {}.onTwoFingerTap {}.onThreeFingerPress {}.onSwipeUp {}",
        UiContext::default(), &Default::default(), &Default::default(), &[crate::state::StoredValue::Map(Default::default())],
    ).expect("gesture screen");
    let mut app = App::new();
    app.init_resource::<bevy::picking::pointer::PointerMap>()
        .init_resource::<ScreenUiState>().init_resource::<OverlayUiState>().init_resource::<ScriptRuntimeState>()
        .insert_resource(HirakuCanvas::new(Handle::default(), UVec2::new(800, 600)))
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

#[test]
fn same_frame_reproject_before_move_or_release_prevents_spurious_swipe_and_scroll() {
    use crate::scene::widgets::UiCallbackKind;
    use bevy::picking::{backend::HitData, hover::HoverMap};

    let screen = evaluate_ui_component_named_with_args(
        "memory://same_frame_reproject.hks",
        "box {}.onTwoFingerTap {}.onSwipeLeft {}.onSwipeRight {}.onSwipeUp {}.onSwipeDown {}",
        UiContext::default(),
        &Default::default(),
        &Default::default(),
        &[crate::state::StoredValue::Map(Default::default())],
    )
    .expect("gesture screen");

    let mut app = App::new();
    app.init_resource::<bevy::picking::pointer::PointerMap>()
        .init_resource::<HoverMap>()
        .init_resource::<ScreenUiState>()
        .init_resource::<OverlayUiState>()
        .init_resource::<ScriptRuntimeState>()
        .insert_resource(HirakuCanvas::new(Handle::default(), UVec2::new(1280, 720)))
        .insert_resource(HirakuInputTarget(Handle::default()))
        .add_message::<HirakuPointerInput>()
        .add_message::<HirakuScrollInput>()
        .add_message::<PointerInput>()
        .add_message::<PointerScroll>()
        .add_message::<UiCallbackRequest>()
        .add_systems(Update, bridge_virtual_pointers);

    let root = app.world_mut().spawn(GlobalZIndex(1)).id();
    {
        let mut cmds = app.world_mut().commands();
        multi_touch::mount(&mut cmds, root, &screen);
    }
    app.world_mut().flush();
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);

    // 1. Same-frame [Reproject, Move (0px duplicate or +3px nudge)] followed by Release must NOT
    //    accumulate the 640px presentation jump as a swipe.
    let f1 = HirakuPointerId::Touch(1);
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f1,
        uv: Vec2::new(0.625, 0.5),
        phase: HirakuPointerPhase::Press,
    });
    app.update();

    // Presentation rect shifts stationary finger to uv.x = 0.125 (-640px jump) in the SAME frame
    // as a small +3px physical TouchPhase::Moved.
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f1,
        uv: Vec2::new(0.125, 0.5),
        phase: HirakuPointerPhase::Reproject,
    });
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f1,
        uv: Vec2::new(0.125 + 3.0 / 1280.0, 0.5),
        phase: HirakuPointerPhase::Move,
    });
    app.update();
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f1,
        uv: Vec2::new(0.125 + 3.0 / 1280.0, 0.5),
        phase: HirakuPointerPhase::Release,
    });
    app.update();
    assert!(
        app.world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .filter(|r| r.kind == UiCallbackKind::Input)
            .next()
            .is_none(),
        "same-frame Reproject + small Move must not trigger a swipe callback"
    );

    // 2. Same-frame [Reproject, Release] across a 640px presentation jump must NOT fire a swipe!
    let f2 = HirakuPointerId::Touch(2);
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f2,
        uv: Vec2::new(0.625, 0.5),
        phase: HirakuPointerPhase::Press,
    });
    app.update();
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f2,
        uv: Vec2::new(0.125, 0.5),
        phase: HirakuPointerPhase::Reproject,
    });
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f2,
        uv: Vec2::new(0.125, 0.5),
        phase: HirakuPointerPhase::Release,
    });
    app.update();
    assert!(
        app.world_mut()
            .resource_mut::<Messages<UiCallbackRequest>>()
            .drain()
            .filter(|r| r.kind == UiCallbackKind::Input)
            .next()
            .is_none(),
        "same-frame Reproject + Release must not trigger a swipe callback"
    );

    // 3. Same-frame [Reproject, Move (+3px)] over a ScrollPosition node must rebase origin/last
    //    before Move runs in that frame, emitting zero PointerScroll events.
    let scroller = app
        .world_mut()
        .spawn((
            Node {
                overflow: Overflow::scroll_y(),
                ..default()
            },
            ScrollPosition::default(),
        ))
        .id();
    let f3 = HirakuPointerId::Touch(3);
    app.world_mut()
        .resource_mut::<HoverMap>()
        .0
        .entry(f3.picking_id())
        .or_default()
        .insert(scroller, HitData::new(scroller, 0.0, None, None));
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f3,
        uv: Vec2::new(0.5, 0.2),
        phase: HirakuPointerPhase::Press,
    });
    app.update();
    app.world_mut().resource_mut::<Messages<PointerScroll>>().clear();

    app.world_mut().write_message(HirakuPointerInput {
        pointer: f3,
        uv: Vec2::new(0.5, 0.8),
        phase: HirakuPointerPhase::Reproject,
    });
    app.world_mut().write_message(HirakuPointerInput {
        pointer: f3,
        uv: Vec2::new(0.5, 0.8 + 3.0 / 720.0),
        phase: HirakuPointerPhase::Move,
    });
    app.update();
    assert!(
        app.world().resource::<Messages<PointerScroll>>().is_empty(),
        "same-frame Reproject + 3px Move must stay below the 8px scroll threshold"
    );
}

/// Builds a bridge app with a two-finger-tap screen and a committed default UI camera, then
/// presses touch `A` (single contact, reaches picking) and replaces the default UI camera with
/// one whose target never commits so subsequent host input defers.
fn deferred_overflow_app() -> (App, Entity) {
    use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
    let screen = evaluate_ui_component_named_with_args(
        "memory://deferred_overflow.hks", "box {}.onTwoFingerTap {}",
        UiContext::default(), &Default::default(), &Default::default(), &[crate::state::StoredValue::Map(Default::default())],
    ).expect("gesture screen");
    let canvas = HirakuCanvas::new(Handle::default(), UVec2::new(1280, 720));
    let rt = RenderTarget::Image(canvas.image_render_target());
    let mut app = App::new();
    app.init_resource::<bevy::picking::pointer::PointerMap>()
        .init_resource::<ScreenUiState>().init_resource::<OverlayUiState>().init_resource::<ScriptRuntimeState>()
        .insert_resource(canvas)
        .insert_resource(HirakuInputTarget(Handle::default()))
        .add_message::<HirakuPointerInput>().add_message::<HirakuScrollInput>().add_message::<PointerInput>()
        .add_message::<PointerScroll>().add_message::<UiCallbackRequest>().add_systems(Update, bridge_virtual_pointers);
    let root = app.world_mut().spawn(GlobalZIndex(1)).id();
    multi_touch::mount(&mut app.world_mut().commands(), root, &screen);
    app.world_mut().flush();
    app.world_mut().resource_mut::<ScreenUiState>().active_root = Some(root);
    let cam = app.world_mut().spawn((IsDefaultUiCamera, rt.clone(), Camera {
        computed: ComputedCameraValues {
            target_info: Some(RenderTargetInfo { physical_size: UVec2::new(1280, 720), scale_factor: 1.0 }),
            ..default()
        },
        ..default()
    })).id();
    app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Touch(1), uv: Vec2::splat(0.5), phase: HirakuPointerPhase::Press });
    app.update();
    let pressed = app.world_mut().resource_mut::<Messages<PointerInput>>().drain()
        .filter(|e| matches!(e.action, PointerAction::Press(_))).count();
    assert_eq!(pressed, 1, "touch A must reach picking as a normal single contact");
    app.world_mut().entity_mut(cam).despawn();
    app.world_mut().spawn((IsDefaultUiCamera, rt, Camera::default()));
    (app, root)
}

/// Runs the bounded deferral window to its fail-safe flush and returns the flushed picking input.
fn flush_deferred(app: &mut App) -> Vec<PointerInput> {
    for frame in 0..=8 {
        app.update();
        let flushed: Vec<_> = app.world_mut().resource_mut::<Messages<PointerInput>>().drain().collect();
        if !flushed.is_empty() {
            assert_eq!(frame, 8, "input must stay deferred until the fail-safe deadline");
            return flushed;
        }
    }
    panic!("deferred input never flushed");
}

/// A fresh single tap must reach picking as a Release (not be swallowed as the second finger of
/// a two-finger gesture because touch `A` is stranded in the multi-touch contact set).
fn assert_single_tap_not_captured(app: &mut App) {
    for phase in [HirakuPointerPhase::Press, HirakuPointerPhase::Release] {
        app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Touch(3), uv: Vec2::splat(0.5), phase });
    }
    app.update();
    let releases = app.world_mut().resource_mut::<Messages<PointerInput>>().drain()
        .filter(|e| e.pointer_id == HirakuPointerId::Touch(3).picking_id() && matches!(e.action, PointerAction::Release(_))).count();
    assert_eq!(releases, 1, "touch A must not remain in the multi-touch contact set after replay");
    assert!(app.world_mut().resource_mut::<Messages<UiCallbackRequest>>().drain().next().is_none());
}

#[test]
fn deferred_overflow_of_moves_never_discards_a_queued_release() {
    let (mut app, _) = deferred_overflow_app();
    app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Touch(1), uv: Vec2::splat(0.5), phase: HirakuPointerPhase::Release });
    for i in 0..(MAX_DEFERRED_INPUT_SAMPLES + 64) {
        let u = (i as f32 + 1.0) / (MAX_DEFERRED_INPUT_SAMPLES as f32 + 128.0);
        app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Pointer(0), uv: Vec2::new(u, 0.25), phase: HirakuPointerPhase::Move });
    }
    let flushed = flush_deferred(&mut app);
    let touch_a = HirakuPointerId::Touch(1).picking_id();
    assert!(
        flushed.iter().any(|e| e.pointer_id == touch_a && matches!(e.action, PointerAction::Release(_))),
        "queued Release for pressed touch A must survive the move flood"
    );
    let moves = flushed.iter().filter(|e| e.pointer_id == HirakuPointerId::Pointer(0).picking_id()).count();
    assert!(moves <= MAX_DEFERRED_INPUT_SAMPLES, "moves must coalesce within the bound, got {moves}");
    assert_single_tap_not_captured(&mut app);
}

#[test]
fn deferred_overflow_of_lifecycle_events_cancels_affected_pointers() {
    let (mut app, _) = deferred_overflow_app();
    // A's Release followed by a tap flood with nothing coalescible: faithful replay is impossible.
    app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Touch(1), uv: Vec2::splat(0.5), phase: HirakuPointerPhase::Release });
    for i in 0..(MAX_DEFERRED_INPUT_SAMPLES + 64) {
        let phase = if i % 2 == 0 { HirakuPointerPhase::Press } else { HirakuPointerPhase::Release };
        app.world_mut().write_message(HirakuPointerInput { pointer: HirakuPointerId::Pointer(9), uv: Vec2::splat(0.75), phase });
    }
    let flushed = flush_deferred(&mut app);
    let touch_a = HirakuPointerId::Touch(1).picking_id();
    assert!(
        flushed.iter().any(|e| e.pointer_id == touch_a && matches!(e.action, PointerAction::Cancel | PointerAction::Release(_))),
        "pressed touch A must be explicitly cancelled when its Release was discarded"
    );
    let taps = flushed.iter().filter(|e| e.pointer_id == HirakuPointerId::Pointer(9).picking_id() && matches!(e.action, PointerAction::Press(_))).count();
    assert!(taps > 0 && taps <= MAX_DEFERRED_INPUT_SAMPLES, "retained taps must stay bounded, got {taps}");
    assert_single_tap_not_captured(&mut app);
}
