use super::state::{
    CharComposerTab, CharRightMode, CharacterComposerState, PartMaskEditorMode, PartSourceMode,
};

#[test]
fn composer_state_defaults_and_mode_toggles_roundtrip() {
    let state = CharacterComposerState::default();
    assert_eq!(state.right_mode, CharRightMode::Layers);
    assert_eq!(state.composer_tab, CharComposerTab::Parts);
    assert!(state.doc.is_none());
    assert!(state.pending_dialog.is_none());

    let source = state.part_source_mode;
    assert_eq!(source, PartSourceMode::Texture);
    assert_eq!(source.toggle(), PartSourceMode::Path);
    assert_eq!(source.toggle().toggle(), source);

    let mask = state.part_mask_mode;
    assert_eq!(mask, PartMaskEditorMode::Off);
    assert_eq!(mask.next(), PartMaskEditorMode::Write);
    assert_eq!(mask.next().next(), PartMaskEditorMode::Read);
    assert_eq!(mask.next().next().next(), mask);
}
