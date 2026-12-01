
use super::*;

#[test]
fn persistent_jitter_timed_steps_and_update_steps_resume_exactly() {
    for (interval, expected_step) in [(Duration::from_millis(20), 2), (Duration::ZERO, 3)] {
        let spec = JitterSpec::new(5.0, -3.0, interval).unwrap();
        let seed = JitterState::owner_seed(b'A', "left");
        let mut motion = ActorMotion::stationary();
        JitterState::install(&mut motion.jitter, spec, seed);
        for ms in [15, 5, 25, 0] {
            motion.jitter.as_mut().unwrap().advance(Duration::from_millis(ms));
        }
        let expected = [5.0 * jitter_sample(seed, expected_step, 0), -3.0 * jitter_sample(seed, expected_step, 1)];
        assert_eq!(motion.displayed_offset(), expected);

        let bytes = hiraku_script::hson::to_vec(&motion).unwrap();
        let mut restored: ActorMotion = hiraku_script::hson::from_slice(&bytes).unwrap();
        JitterState::install(&mut restored.jitter, spec, seed);
        assert_eq!(restored.displayed_offset(), expected);
        for motion in [&mut motion, &mut restored] {
            motion.jitter.as_mut().unwrap().advance(Duration::from_secs(600));
        }
        assert_eq!(motion.displayed_offset(), restored.displayed_offset());
        assert_ne!(motion.displayed_offset(), expected);
        restored.stop();
        assert_eq!(restored.displayed_offset(), [0.0; 2]);
        assert_ne!(motion.displayed_offset(), restored.displayed_offset());
    }
    assert!(JitterSpec::new(f64::INFINITY, 0.0, Duration::ZERO).is_err());
    let spec = JitterSpec::new(1.0, 1.0, Duration::from_millis(20)).unwrap();
    let sample = |domain, owner, chunks: &[u64]| {
        let mut track = None;
        JitterState::install(&mut track, spec, JitterState::owner_seed(domain, owner));
        let mut track = track.unwrap();
        for &ms in chunks { track.advance(Duration::from_millis(ms)); }
        track.sample()
    };
    assert_eq!(sample(b'A', "left", &[1, 19, 21]), sample(b'A', "left", &[41]));
    assert_ne!(sample(b'A', "left", &[41]), sample(b'A', "right", &[41]));
    assert_ne!(sample(b'A', "left", &[41]), sample(b'P', "left", &[41]));
}

#[test]
fn oscillation_samples_axes_independently_and_restores_without_phase_reset() {
    let mut wave = ActorMotion::new(
        1,
        ActorOffset {
            target: [0.0; 2],
            animation: AnimationSpec::Linear(0.25, false),
            oscillation: Some(ActorOscillation::Sine {
                amplitude: [5.0, 5.0],
                period: [0.1, 0.02],
            }),
        },
        [10.0, 20.0],
    );
    wave.transition.validate().expect("valid oscillator");
    wave.advance(0.005);
    assert!((wave.offset[1] - 25.0).abs() < 0.0001);
    assert!(wave.offset[0] > 10.0 && wave.offset[0] < 15.0);
    let bytes = hiraku_script::hson::to_string(&wave).expect("snapshot");
    let mut restored: ActorMotion = hiraku_script::hson::from_str(&bytes).expect("restore");
    wave.advance(0.01);
    restored.advance(0.01);
    assert_eq!(restored.offset, wave.offset);
    wave.finish();
    restored.advance(10.0);
    assert_eq!(restored.offset, [10.0, 20.0]);
    assert_eq!(restored.offset, wave.offset);
    assert!(restored.finished);
}

#[test]
fn invalid_wave_periods_fail_and_stop_removes_transient_displacement() {
    let mut motion = ActorMotion::new(
        1,
        ActorOffset {
            target: [0.0; 2],
            animation: AnimationSpec::Linear(1.0, false),
            oscillation: Some(ActorOscillation::Sine {
                amplitude: [5.0; 2],
                period: [0.1; 2],
            }),
        },
        [0.0; 2],
    );
    motion.advance(0.025);
    motion.stop();
    assert_eq!(motion.offset, [0.0; 2]);
    let mut invalid = motion.transition;
    invalid.oscillation = Some(ActorOscillation::Sine {
        amplitude: [5.0; 2],
        period: [0.0, 0.1],
    });
    assert!(invalid.validate().is_err());
}

#[test]
fn stopped_motion_keeps_sampled_pose_after_restore_and_finish() {
    let mut motion = ActorMotion::new(
        1,
        ActorOffset {
            oscillation: None,
            target: [0.0, 20.0],
            animation: AnimationSpec::Linear(1.0, false),
        },
        [0.0; 2],
    );
    motion.advance(0.25);
    motion.stop();
    assert_eq!(motion.offset, [0.0, 5.0]);
    let bytes = hiraku_script::hson::to_vec(&motion).expect("serialize stopped motion");
    let mut restored: ActorMotion =
        hiraku_script::hson::from_slice(&bytes).expect("restore stopped motion");
    restored.advance(1.0);
    restored.finish();
    assert_eq!(restored.offset, [0.0, 5.0]);
    assert!(restored.finished);
}
#[test]
fn zero_duration_and_invalid_animation() {
    let mut transition = ActorOffset {
        oscillation: None,
        target: [1.0, 2.0],
        animation: AnimationSpec::Linear(0.0, false),
    };
    let mut motion = ActorMotion::new(2, transition, [0.0; 2]);
    motion.advance(0.0);
    assert_eq!(motion.offset, [1.0, 2.0]);
    assert!(motion.finished);
    for seconds in [-1.0, f64::NAN, f64::INFINITY] {
        transition.animation = AnimationSpec::Linear(seconds, false);
        assert!(transition.validate().is_err());
    }
    transition.animation = AnimationSpec::Linear(1.0, true);
    assert!(transition.validate().is_err());
}
