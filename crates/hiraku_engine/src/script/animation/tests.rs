
use super::*;

const PRESETS: &[(&str, Easing)] = &[
    ("linear", Easing::Linear),
    ("smoothStep", Easing::SmoothStep),
    ("spring", Easing::Spring),
    ("easeInQuad", Easing::EaseInQuad),
    ("easeOutQuad", Easing::EaseOutQuad),
    ("easeInOutQuad", Easing::EaseInOutQuad),
    ("easeInCubic", Easing::EaseInCubic),
    ("easeOutCubic", Easing::EaseOutCubic),
    ("easeInOutCubic", Easing::EaseInOutCubic),
    ("easeInQuart", Easing::EaseInQuart),
    ("easeOutQuart", Easing::EaseOutQuart),
    ("easeInOutQuart", Easing::EaseInOutQuart),
    ("easeInQuint", Easing::EaseInQuint),
    ("easeOutQuint", Easing::EaseOutQuint),
    ("easeInOutQuint", Easing::EaseInOutQuint),
    ("easeInSine", Easing::EaseInSine),
    ("easeOutSine", Easing::EaseOutSine),
    ("easeInOutSine", Easing::EaseInOutSine),
    ("easeInExpo", Easing::EaseInExpo),
    ("easeOutExpo", Easing::EaseOutExpo),
    ("easeInOutExpo", Easing::EaseInOutExpo),
    ("easeInCirc", Easing::EaseInCirc),
    ("easeOutCirc", Easing::EaseOutCirc),
    ("easeInOutCirc", Easing::EaseInOutCirc),
    ("easeInBounce", Easing::EaseInBounce),
    ("easeOutBounce", Easing::EaseOutBounce),
    ("easeInOutBounce", Easing::EaseInOutBounce),
    ("easeInBack", Easing::EaseInBack),
    ("easeOutBack", Easing::EaseOutBack),
    ("easeInOutBack", Easing::EaseInOutBack),
    ("easeInElastic", Easing::EaseInElastic),
    ("easeOutElastic", Easing::EaseOutElastic),
    ("easeInOutElastic", Easing::EaseInOutElastic),
];

#[test]
fn all_presets_register_serialize_and_have_exact_endpoints() {
    for &(name, curve) in PRESETS {
        assert_eq!(Easing::named(name).expect("named curve"), curve);
        curve.validate().expect("valid preset");
        assert_eq!(curve.sample(-1.0), 0.0, "{name}");
        assert_eq!(curve.sample(1.0), 1.0, "{name}");
        assert_eq!(curve.sample(2.0), 1.0, "{name}");
        for i in 0..=1000 {
            assert!(curve.sample(i as f32 / 1000.0).is_finite(), "{name}");
        }
        let data = hiraku_script::hson::to_string(&curve).expect("serialize");
        assert_eq!(
            hiraku_script::hson::from_str::<Easing>(&data).expect("restore"),
            curve
        );
        crate::script::story::compile_story_bytecode(
            "easing.hks",
            &format!("camera().zoom(1.2).time(0.8s).easing(.{name})"),
        )
        .expect("registered typed selector");
    }
}

#[test]
fn directional_curves_are_symmetric_and_polynomial_values_are_exact() {
    for (input, output, in_out) in [
        (
            Easing::EaseInQuad,
            Easing::EaseOutQuad,
            Easing::EaseInOutQuad,
        ),
        (
            Easing::EaseInCubic,
            Easing::EaseOutCubic,
            Easing::EaseInOutCubic,
        ),
        (
            Easing::EaseInQuart,
            Easing::EaseOutQuart,
            Easing::EaseInOutQuart,
        ),
        (
            Easing::EaseInQuint,
            Easing::EaseOutQuint,
            Easing::EaseInOutQuint,
        ),
        (
            Easing::EaseInSine,
            Easing::EaseOutSine,
            Easing::EaseInOutSine,
        ),
        (
            Easing::EaseInExpo,
            Easing::EaseOutExpo,
            Easing::EaseInOutExpo,
        ),
        (
            Easing::EaseInCirc,
            Easing::EaseOutCirc,
            Easing::EaseInOutCirc,
        ),
        (
            Easing::EaseInBounce,
            Easing::EaseOutBounce,
            Easing::EaseInOutBounce,
        ),
        (
            Easing::EaseInBack,
            Easing::EaseOutBack,
            Easing::EaseInOutBack,
        ),
        (
            Easing::EaseInElastic,
            Easing::EaseOutElastic,
            Easing::EaseInOutElastic,
        ),
    ] {
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            assert!(
                (input.sample(t) - (1.0 - output.sample(1.0 - t))).abs() < 0.00001,
                "{input:?}"
            );
            assert!(
                (in_out.sample(t) + in_out.sample(1.0 - t) - 1.0).abs() < 0.00001,
                "{in_out:?}"
            );
        }
        assert!((in_out.sample(0.5) - 0.5).abs() < 0.00001);
    }
    assert_eq!(Easing::EaseInCubic.sample(0.5), 0.125);
    assert_eq!(Easing::EaseOutQuart.sample(0.5), 0.9375);
    assert_eq!(Easing::EaseInQuint.sample(0.5), 0.03125);
    assert!((Easing::EaseInExpo.sample(0.5) - 0.03125).abs() < 0.000001);
    assert!((Easing::EaseOutCirc.sample(0.5) - 0.8660254).abs() < 0.000001);
    assert!(Easing::EaseInBack.sample(0.25) < 0.0);
    assert!(Easing::EaseOutBack.sample(0.75) > 1.0);
    assert!((1..100).any(|i| Easing::EaseOutElastic.sample(i as f32 / 100.0) > 1.0));
    assert!((1..100).any(|i| Easing::Spring.sample(i as f32 / 100.0) > 1.0));
}

#[test]
fn cubic_bezier_solves_time_and_preserves_overshoot() {
    let curve = Easing::CubicBezier(0.25, 0.1, 0.25, 1.0);
    assert!((curve.sample(0.5) - 0.8024034).abs() < 0.00001);
    assert_eq!(curve.sample(0.0), 0.0);
    assert_eq!(curve.sample(1.0), 1.0);
    for curve in [
        Easing::CubicBezier(0.0, 0.0, 0.0, 0.0),
        Easing::CubicBezier(1.0, 1.0, 1.0, 1.0),
    ] {
        assert!((curve.sample(0.25) - 0.25).abs() < 0.00001);
    }
    assert!(Easing::CubicBezier(0.2, 1.5, 0.8, 1.5).sample(0.5) > 1.0);
    for invalid in [
        Easing::CubicBezier(-0.1, 0.0, 1.0, 1.0),
        Easing::CubicBezier(0.0, 0.0, 1.1, 1.0),
        Easing::CubicBezier(0.0, f64::NAN, 1.0, 1.0),
    ] {
        assert!(invalid.validate().is_err());
    }
}

#[test]
fn independent_parameters_commute_and_serialize() {
    let curve = Easing::CubicBezier(0.25, 0.1, 0.25, 1.0);
    let base = AnimationSpec::Linear(0.3, false);
    let first = base
        .with_time(2.0)
        .expect("time")
        .with_easing(curve)
        .expect("curve");
    let second = base
        .with_easing(curve)
        .expect("curve")
        .with_time(2.0)
        .expect("time");
    assert_eq!(first, second);
    let data = hiraku_script::hson::to_string(&first).expect("serialize");
    let restored: AnimationSpec = hiraku_script::hson::from_str(&data).expect("restore");
    assert_eq!(restored, first);
    assert_eq!(restored.sample(0.5), first.sample(0.5));
    for seconds in [-1.0, f64::NAN, f64::INFINITY, 3601.0] {
        assert!(base.with_time(seconds).is_err());
    }
}

#[test]
fn smooth_step_uses_cubic_progress_and_preserves_repeat_duration() {
    let animation = AnimationSpec::SmoothStep(0.4, false);
    assert_eq!(animation.sample(0.25), 0.15625);
    assert_eq!(animation.sample(-1.0), 0.0);
    assert_eq!(animation.sample(2.0), 1.0);
    assert_eq!(animation.repeat_forever().duration(), 0.4);
    assert!(animation.repeat_forever().repeats());
}
