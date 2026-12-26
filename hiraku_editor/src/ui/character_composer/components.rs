use super::state::{CharComposerTab, CharRightMode};
use crate::model::character_doc::ActorKind;
use crate::ui::widgets::ScrollContainer;
use bevy::prelude::*;

// ---------------------------------------------------------------------------
// Marker Components & Control Roles
// ---------------------------------------------------------------------------

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerInputKind {
    #[default]
    NewCharName,
    CharName,
    SlotName,
    PartId,
    PartTexture,
    PartsSearch,
    ExprName,
    ExprRename,
    ExprsSearch,
    ExprMembersSearch,
    MotionId,
    MotionClip,
    TransFrom,
    TransTo,
    TransClip,
    VideoPoseName,
    VideoPoseClip,
    VideoPoseMotion,
    GltfModelPath,
    GltfPoseName,
    GltfMorphSearch,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComposerInput(pub(super) ComposerInputKind);

/// Logical role of each focus-safe [`hiraku_petals::PetalsScalarInput`] in the Character Composer.
#[derive(Component, Default, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ComposerScalarRole {
    #[default]
    CharScale,
    CharOffsetAxis(u8),
    PartOffsetAxis(u8),
    PartLayer,
    PartScale,
    PartPivotAxis(u8),
    PartColorChannel(u8),
    PartRectChannel(u8),
    PartMaskRef,
    DefaultFadeMs,
    MotionSpeed,
    TransEntryFadeMs,
    TransExitFadeMs,
    GltfCamDist,
    GltfCamFov,
    GltfCamLight,
    GltfCamLookAxis(u8),
    GltfCamOffAxis(u8),
    GltfCamResAxis(u8),
    GltfToonOutline,
    GltfToonSoftness,
    GltfMorphWeight {
        pose: String,
        morph: String,
    },
}

/// Persistent host slot in the static Composer scene into which a [`hiraku_petals::PetalsScalarInput`]
/// is mounted once and reconciled in-place via `sync_scalar_input` (never `despawn_children()`!).
#[derive(Component, Default, Clone, Debug, PartialEq, Eq)]
pub(super) struct ComposerScalarSlot(pub(super) ComposerScalarRole);

/// Logical role of each [`hiraku_petals::PetalsColorSwatch`] + anchored [`hiraku_petals::ColorPanelPopover`].
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComposerColorRole {
    /// Layered 2D part RGBA tint & opacity (`Byte255` `0..=255`, `has_alpha: true`).
    #[default]
    PartTintColor,
    /// 3D glTF Toon `shadeColor` (`Float01` `0.0..=1.0`, `has_alpha: false`).
    GltfToonShadeColor,
    /// 3D glTF Toon `outlineColor` (`Float01` `0.0..=1.0`, `has_alpha: false`).
    GltfToonOutlineColor,
}

/// Persistent host slot in the static Composer scene into which a [`hiraku_petals::PetalsColorSwatch`]
/// is mounted once and reconciled in-place via `sync_color_swatch_with_driver`.
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComposerColorSlot(pub(super) ComposerColorRole);

/// Unity-style 2px Override indicator strip paired with a `↺` Revert button for `.char.hson` overrides.
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComposerOverrideRole {
    #[default]
    CharScale,
    CharOffset,
    PartColor,
    PartScale,
    PartPivot,
    DefaultFadeMs,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComposerOverrideBar(pub(super) ComposerOverrideRole);

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ComposerRevertButton(pub(super) ComposerOverrideRole);

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposerDynamicLabel {
    #[default]
    CharDirtyBadge,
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
    CharIdentityBar,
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
#[require(ScrollContainer = crate::ui::character_preview::contained_side_scroll())]
pub(super) struct CharComposerScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CharComposerScrollContent;

#[derive(Component, Clone, Default)]
pub(super) struct RemoveSlotAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct SelectPartForEditAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DuplicatePartAction(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct DeletePartAction(pub(super) String);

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
