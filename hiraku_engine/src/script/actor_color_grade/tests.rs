use super::*;

#[test]
fn color_grade_progress_restores_without_restarting() {
    let target = ColorGradeSpec {
        overlay: [111.0 / 255.0, 63.0 / 255.0, 63.0 / 255.0, 0.75],
        brightness: -0.1,
        contrast: -0.25,
    };
    let mut grade = ActorColorGrade::new(
        ColorGradeSpec::default(),
        target,
        AnimationSpec::Linear(1.0, false),
        Some(crate::script::story::AnimationId::new(
            crate::script::story::ScriptRequestId(1),
        )),
    );
    assert!(!grade.advance(0.5));
    assert!((grade.grade.overlay[0] - target.overlay[0]).abs() < 1e-6);
    assert!((grade.grade.overlay[3] - 0.375).abs() < 1e-6);
    assert!((grade.grade.brightness - -0.05).abs() < 1e-6);
    assert!((grade.grade.contrast - -0.125).abs() < 1e-6);
    let bytes = hiraku_script::bhson::to_vec(&grade).expect("encode");
    let mut restored: ActorColorGrade = hiraku_script::bhson::from_slice(&bytes).expect("restore");
    restored.validate().expect("valid grade");
    assert!(restored.animation_id.is_none());
    assert!(restored.advance(0.5));
    assert_eq!(restored.grade, target);
}

#[test]
fn scene_storage_roundtrip_preserves_color_grade_and_validates_bounds() {
    let target = ColorGradeSpec {
        overlay: [0.0, 38.0 / 255.0, 181.0 / 255.0, 165.0 / 255.0],
        brightness: -0.1,
        contrast: -0.25,
    };
    let mut grade = ActorColorGrade::new(
        ColorGradeSpec::default(),
        target,
        AnimationSpec::Linear(1.0, false),
        None,
    );
    grade.advance(1.0);
    let scene = crate::state::SceneSnapshot::from(crate::state::SceneSnapshotData {
        actor_color_grades: std::collections::BTreeMap::from([("thim".into(), grade)]),
        ..Default::default()
    });
    let restored = crate::storage::roundtrip_scene(&scene).expect("restore scene");
    assert_eq!(restored.actor_color_grades["thim"].grade, target);
    let mut invalid = restored;
    invalid
        .actor_color_grades
        .get_mut("thim")
        .unwrap()
        .target
        .contrast = -1.5;
    assert!(crate::storage::roundtrip_scene(&invalid).is_err());
}
