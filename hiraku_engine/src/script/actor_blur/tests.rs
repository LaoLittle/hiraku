
use super::*;
#[test]
fn blur_interpolates_and_restores_without_restarting() {
    let mut blur = ActorBlur::new(
        0.0,
        12.0,
        AnimationSpec::Linear(1.0, false),
        Some(crate::script::story::AnimationId::new(
            crate::script::story::ScriptRequestId(1),
        )),
    );
    assert!(!blur.advance(0.5));
    assert_eq!(blur.radius, 6.0);
    let bytes = hiraku_script::hson::to_vec(&blur).expect("encode timeline");
    let mut restored: ActorBlur =
        hiraku_script::hson::from_slice(&bytes).expect("restore timeline");
    assert!(restored.animation_id.is_none());
    assert!(restored.advance(0.5));
    assert_eq!(restored.radius, 12.0);
}
