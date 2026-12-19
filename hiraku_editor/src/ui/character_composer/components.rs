use super::state::{CharComposerTab, CharRightMode};
use crate::model::character_doc::ActorKind;
use bevy::prelude::*;

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerInputKind {
    #[default]
    NewCharName,
    SlotName,
    PartId,
    PartTexture,
    PartOffsetX,
    PartOffsetY,
    PartLayer,
    PartColorR,
    PartColorG,
    PartColorB,
    PartColorA,
    PartRectX,
    PartRectY,
    PartRectW,
    PartRectH,
    PartMaskRef,
    PartsSearch,
    ExprName,
    ExprRename,
    ExprsSearch,
    ExprMembersSearch,
    // Multi-mode Motions & Transitions inputs
    DefaultFadeMs,
    MotionId,
    MotionClip,
    MotionSpeed,
    TransFrom,
    TransTo,
    TransClip,
    TransEntryFade,
    TransExitFade,
    // Video Poses inputs
    VideoPoseName,
    VideoPoseClip,
    VideoPoseMotion,
    // 3D glTF inputs
    GltfModelPath,
    GltfCamDist,
    GltfCamFov,
    GltfCamLookX,
    GltfCamLookY,
    GltfCamLookZ,
    GltfCamOffX,
    GltfCamOffY,
    GltfCamResW,
    GltfCamResH,
    GltfCamLight,
    GltfToonOutline,
    GltfToonSoftness,
    GltfPoseName,
    GltfMorphSearch,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComposerInput(pub(super) ComposerInputKind);

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerDynamicLabel {
    #[default]
    PartSource,
    PartBlend,
    PartRectToggle,
    PartMaskKind,
    PartMaskVisible,
    PartMaskCoverage,
    Tab1Label,
    Tab2Label,
    MotionLooped,
    MotionLayout,
    GltfInspectStatus,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerConditionalSection {
    #[default]
    NewBar,
    ComposerRoot,
    Tab1Btn,
    PartsPane,
    ExprsPane,
    GltfModelPane,
    GltfToonParamsRow,
    GltfPosesPane,
    VideoPosesPane,
    MotionsPane,
    VideoMotionImportRow,
    VideoTransImportRow,
    PartTexQuickRow,
    PartRectRow,
    PartMaskFieldsRow,
    PartEditActionsRow,
    ExprSelectedControls,
}

/// Unified tab/pill visual highlight component so one mutable `(BackgroundColor, BorderColor)`
/// query drives all mode/tab pills without Bevy ECS `B0001` query conflicts.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerTabVisual {
    RightMode(CharRightMode),
    ComposerTab(CharComposerTab),
    ActorMode(ActorKind),
    NewCharKind(ActorKind),
    GltfShadingMode(bool),
}

impl Default for ComposerTabVisual {
    fn default() -> Self {
        Self::RightMode(CharRightMode::Layers)
    }
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerDynamicContainer {
    #[default]
    SlotsList,
    PartTexQuickList,
    PartSlotList,
    PartsSlotFilterList,
    PartsList,
    ExprsList,
    ExprDetailBody,
    GltfModelQuickList,
    GltfPosesList,
    GltfPoseDetailBody,
    VideoPosesList,
    VideoPoseClipQuickList,
    MotionsClipQuickList,
    MotionsList,
    TransFromQuickList,
    TransToQuickList,
    TransClipQuickList,
    TransitionsList,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharComposerScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharComposerScrollContent;

#[derive(Component, Clone, Default)]
pub(super) struct RemoveSlotAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct PickPartSlotAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct PickPartTexAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct SelectPartForEditAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DuplicatePartAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DeletePartAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct FilterPartsSlotAction(pub(super) Option<String>);

#[derive(Component, Clone, Default)]
pub(super) struct FilterExprPartsSlotAction(pub(super) Option<String>);

#[derive(Component, Clone, Default)]
pub(super) struct SelectExprAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DeleteExprAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct ToggleExprBasisAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct ToggleExprDefaultAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct SetExprClearSlotAction {
    pub(super) expr: String,
    pub(super) slot: Option<String>,
}

#[derive(Component, Clone, Default)]
pub(super) struct ToggleExprPartAction {
    pub(super) expr: String,
    pub(super) part: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct ToggleExprNestedAction {
    pub(super) expr: String,
    pub(super) nested: String,
}

// Multi-mode actor actions
#[derive(Component, Clone, Default)]
pub(super) struct PickGltfModelAction(pub(super) String);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ApplyGltfCamPresetAction {
    pub(super) distance: f32,
    pub(super) fov_deg: f32,
    pub(super) look_y: f32,
}

#[derive(Component, Clone, Default)]
pub(super) struct SelectGltfPoseAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DeleteGltfPoseAction(pub(super) String);

#[derive(Component, Default, Clone)]
pub(super) struct SetGltfMorphWeightAction {
    pub(super) pose: String,
    pub(super) morph: String,
    pub(super) weight: f32,
}

#[derive(Component, Default, Clone)]
pub(super) struct ToggleGltfNodeVisibilityAction {
    pub(super) pose: String,
    pub(super) node: String,
    pub(super) hide: bool,
}

#[derive(Component, Clone, Default)]
pub(super) struct PickVideoPoseClipAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DeleteVideoPoseAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct PickMotionClipAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct SelectMotionForEditAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct ToggleDefaultMotionAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DeleteMotionAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct PickTransFromAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct PickTransToAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct PickTransClipAction(pub(super) String);

#[derive(Component, Default, Clone, Copy)]
pub(super) struct DeleteTransitionAction(pub(super) usize);
