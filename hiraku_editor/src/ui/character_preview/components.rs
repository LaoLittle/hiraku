use super::*;

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct CharactersWorkspaceRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharLeftScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharRosterScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharRosterBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharLeftBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharRosterSearchInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharPoseSearchInput;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharStageViewport;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharCanvasImage;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharEmptyLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharMetaLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharBackdropLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharZoomLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharAnimControlsRow;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharPlayPauseIcon;

#[derive(Component, Default, Clone, Copy)]
pub(crate) struct CharLayersScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharLayersBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharLayersHeaderLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharSnippetLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharSnippetDrawerToggle;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharSnippetChevron;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharSnippetCollapsibleBox;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharCopyBtnLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharOptShowLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharOptAtLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharOptScaleLabel;

#[derive(Component, Clone)]
pub(super) struct SelectCharacterChip(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct SelectPoseCategoryChip(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct TogglePoseChip(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct SelectMotionChip(pub(super) String);

#[derive(Component, Clone)]
pub(super) struct RemovePoseAtIndex(pub(super) usize);

// Compact Texture Lightbox markers
#[derive(Component, Default, Clone, Copy)]
pub struct TexturePreviewLightbox;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct LightboxTitleLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct LightboxMetaLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct LightboxImageNode;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct LightboxEmptyLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct LightboxSnippetLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct LightboxCopyBtnLabel;
