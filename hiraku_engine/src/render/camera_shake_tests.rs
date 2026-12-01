use super::*;
use crate::{script::story::ScriptRequestId, state::SceneSnapshot, storage::roundtrip_scene};

fn spec() -> CameraShakeSpec {
    CameraShakeSpec { amplitude: [15.0, 8.0], interval: Duration::from_millis(50) }
}

fn persistent() -> CameraShake {
    CameraShake::Persistent { spec: spec(), seed: 42, step: 0, phase: Duration::ZERO }
}

fn id(value: u64) -> AnimationId { AnimationId::new(ScriptRequestId(value)) }

#[test]
fn persistent_checkpoint_preserves_long_running_sample_and_subinterval_phase() {
    let mut live = SceneSnapshot::default();
    let mut track = persistent();
    track.advance(Duration::from_secs(3600 * 24 * 365 * 3));
    track.advance(Duration::from_millis(39));
    live.camera.shake = Some(track);
    let checkpoint = live.clone();
    let mut disk = roundtrip_scene(&checkpoint).unwrap();
    let sample = track.displacement();
    assert_ne!(sample, Vec2::ZERO);
    assert_eq!(disk.camera.shake.unwrap().displacement(), sample);

    live.camera.shake.as_mut().unwrap().advance(Duration::from_millis(11));
    disk.camera.shake.as_mut().unwrap().advance(Duration::from_millis(10));
    assert_eq!(disk.camera.shake.unwrap().displacement(), sample);
    disk.camera.shake.as_mut().unwrap().advance(Duration::from_millis(1));
    assert_eq!(disk.camera.shake, live.camera.shake);
    assert_ne!(disk.camera.shake.unwrap().displacement(), sample);
    assert_eq!(checkpoint.camera.shake, Some(track));
}

#[test]
fn finite_stepped_samples_are_held_until_next_interval_and_clear_at_deadline() {
    let mut finite = CameraShake::Finite {
        amplitude: Vec2::splat(15.0), interval: 0.05, duration: Duration::from_millis(400),
        elapsed: Duration::ZERO, seed: 42, instance: None,
    };
    assert_eq!(finite.displacement(), Vec2::ZERO);
    finite.advance(Duration::from_millis(60));
    let first = finite.displacement();
    assert!(first.abs().cmple(Vec2::splat(15.0)).all());
    finite.advance(Duration::from_millis(20));
    assert_eq!(finite.displacement(), first);
    finite.advance(Duration::from_millis(30));
    assert_ne!(finite.displacement(), first);
    finite.advance(Duration::from_millis(290));
    assert_eq!(finite, CameraShake::Stopped);
    assert_eq!(finite.displacement(), Vec2::ZERO);
}

#[test]
fn stop_restart_and_replacement_complete_only_the_superseded_finite_wait() {
    let mut state = CameraShakeState::default();
    let mut animations = AnimationState::default();
    let mut track = Some(persistent());
    state.set_finite(&mut track, Vec2::ONE, 0.05, Duration::from_secs(1), 44, None, false, Some(id(1)), &mut animations);
    assert!(matches!(track, Some(CameraShake::Finite { .. })));
    assert!(animations.completed.is_empty());
    state.set_persistent(&mut track, Some(spec()), 45, &mut animations);
    assert_eq!(state.animation_id, None);
    assert!(animations.completed.remove(&id(1)));
    track.as_mut().unwrap().advance(Duration::from_millis(100));
    state.set_persistent(&mut track, Some(spec()), 46, &mut animations);
    assert!(matches!(track, Some(CameraShake::Persistent { seed: 46, step: 0, phase: Duration::ZERO, .. })));
    state.set_persistent(&mut track, None, 47, &mut animations);
    assert_eq!(track, Some(CameraShake::Stopped));
    assert!(animations.completed.is_empty());
    state.set_persistent(&mut track, Some(spec()), 48, &mut animations);
    state.set_finite(&mut track, Vec2::ONE, 0.05, Duration::ZERO, 49, None, false, Some(id(2)), &mut animations);
    assert_eq!(track, Some(CameraShake::Stopped));
    assert!(animations.completed.remove(&id(2)));
    state.set_finite(&mut track, Vec2::ONE, 0.05, Duration::from_secs(1), 50, None, false, Some(id(3)), &mut animations);
    state.set_persistent(&mut track, None, 51, &mut animations);
    assert!(animations.completed.remove(&id(3)));
    assert_eq!(state.animation_id, None);
    assert_eq!(track, Some(CameraShake::Stopped));
}

#[test]
fn snapshot_rejects_invalid_shake_clocks_and_amplitudes() {
    for (amplitude, interval, phase) in [
        ([-1.0, 0.0], Duration::from_secs(1), Duration::ZERO),
        ([1.0; 2], Duration::ZERO, Duration::ZERO),
        ([1.0; 2], Duration::from_millis(50), Duration::from_millis(50)),
    ] {
        let mut scene = SceneSnapshot::default();
        scene.camera.shake = Some(CameraShake::Persistent {
            spec: CameraShakeSpec { amplitude, interval }, seed: 1, step: 0, phase,
        });
        assert!(roundtrip_scene(&scene).is_err());
    }
}

#[test]
fn stopping_shake_restores_current_authored_pan_without_touching_zoom_or_depth() {
    let mut app = App::new();
    app.init_resource::<Time>().init_resource::<CameraState>().init_resource::<SceneSharedState>()
        .init_resource::<CameraShakeState>().init_resource::<AnimationState>()
        .add_systems(Update, animate_camera_shake);
    let camera = app.world_mut().spawn((WorldCamera, Transform::from_xyz(0.0, 0.0, 923.0))).id();
    {
        let mut states = app.world_mut().resource_mut::<CameraState>();
        let view = states.view_mut(CameraEffectScope::World);
        view.offset = Vec3::new(20.0, 30.0, -77.0);
        view.zoom = 2.0;
    }
    app.world_mut().resource_mut::<SceneSharedState>().0.camera.shake = Some(persistent());
    app.world_mut().resource_mut::<Time>().advance_by(Duration::from_millis(60));
    app.update();
    let delta = app.world().resource::<SceneSharedState>().0.camera.shake.unwrap().displacement();
    assert_ne!(delta, Vec2::ZERO);
    assert_eq!(app.world().get::<Transform>(camera).unwrap().translation, Vec3::new(20.0 + delta.x, 30.0 + delta.y, 923.0));
    app.world_mut().resource_mut::<CameraState>().view_mut(CameraEffectScope::World).offset.x = 45.0;
    app.world_mut().resource_mut::<SceneSharedState>().0.camera.shake = Some(CameraShake::Stopped);
    app.update();
    assert_eq!(app.world().get::<Transform>(camera).unwrap().translation, Vec3::new(45.0, 30.0, 923.0));
    assert_eq!(app.world().resource::<CameraState>().view(CameraEffectScope::World).zoom, 2.0);
}
