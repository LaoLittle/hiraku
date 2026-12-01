
use super::*;
#[test]
fn color_progress_restores_without_restarting() {
    let mut tint = ActorTint::new(
        [1.0; 4],
        [1.0, 0.0, 0.0, 0.5],
        AnimationSpec::Linear(1.0, false),
        Some(crate::script::story::AnimationId::new(
            crate::script::story::ScriptRequestId(1),
        )),
    );
    assert!(!tint.advance(0.5));
    assert_eq!(tint.color, [1.0, 0.5, 0.5, 0.75]);
    let bytes = hiraku_script::bhson::to_vec(&tint).expect("encode");
    let mut restored: ActorTint = hiraku_script::bhson::from_slice(&bytes).expect("restore");
    restored.validate().expect("valid tint");
    assert!(restored.animation_id.is_none());
    assert!(restored.advance(0.5));
    assert_eq!(restored.color, [1.0, 0.0, 0.0, 0.5]);
}

#[test]
fn scene_storage_roundtrip_preserves_tint_and_validates_channels() {
    let mut tint = ActorTint::new(
        [1.0; 4],
        [1.0, 0.0, 0.0, 0.5],
        AnimationSpec::Linear(1.0, false),
        None,
    );
    tint.advance(0.5);
    let scene = crate::state::SceneSnapshot::from(crate::state::SceneSnapshotData {
        actor_tints: std::collections::BTreeMap::from([("alice".into(), tint)]),
        ..Default::default()
    });
    let restored = crate::storage::roundtrip_scene(&scene).expect("restore scene");
    assert_eq!(restored.actor_tints["alice"].color, [1.0, 0.5, 0.5, 0.75]);
    assert_eq!(restored.actor_tints["alice"].elapsed, 0.5);
    let mut invalid = restored;
    invalid.actor_tints.get_mut("alice").unwrap().target[0] = 2.0;
    assert!(crate::storage::roundtrip_scene(&invalid).is_err());
}
