use super::state::UiPreviewState;
use crate::model::ui_document::{UiInsertWidgetKind, UiScreenTemplate};
use crate::ui::widgets::{
    BoundaryPolicy, FieldSync, ScrollAxis, ScrollContainer, ScrollExtent,
};
use bevy::prelude::Component;
use std::ops::Range;

fn ui_side_pane_scroll() -> ScrollContainer {
    ScrollContainer {
        axis: ScrollAxis::Vertical,
        boundary: BoundaryPolicy::Contain,
        extent: ScrollExtent::Computed,
    }
}

fn ui_nested_bubble_scroll() -> ScrollContainer {
    ScrollContainer {
        axis: ScrollAxis::Vertical,
        boundary: BoundaryPolicy::BubbleAtEdge,
        extent: ScrollExtent::Computed,
    }
}

fn empty_field_sync() -> FieldSync {
    FieldSync {
        last_committed: String::new(),
        pending_seed: None,
    }
}

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct UiEditorWorkspaceRoot;

#[derive(Component, Default, Clone, Copy)]
#[require(ScrollContainer = ui_side_pane_scroll())]
pub(super) struct UiLeftScrollArea;

#[derive(Component, Default, Clone, Copy)]
#[require(ScrollContainer = ui_nested_bubble_scroll())]
pub(super) struct UiScreensListScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiLeftBody;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiCenterHeaderLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiZoomLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiModeToggleLabel;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiVisualViewport;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiCanvasStageRoot;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiCodePane;

#[derive(Component, Default, Clone, Copy)]
#[require(FieldSync = empty_field_sync())]
pub(super) struct UiCodeEditorInput;

#[derive(Component, Default, Clone, Copy)]
#[require(ScrollContainer = ui_side_pane_scroll())]
pub(super) struct UiInspectorScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct UiInspectorBody;

#[derive(Component, Clone, Default)]
pub(super) struct SelectUiDocChip(pub(super) String);

#[derive(Component, Clone, Default)]
pub(super) struct SelectUiEntryChip(pub(super) String);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CreateCustomUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct RenameUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct DuplicateUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct DeleteUiScreenBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct PreviewStateChip(pub(super) UiPreviewState);

#[derive(Component, Clone, Copy)]
pub(super) struct CreateUiTemplateBtn(pub(super) UiScreenTemplate);

impl Default for CreateUiTemplateBtn {
    fn default() -> Self {
        Self(UiScreenTemplate::Dialogue)
    }
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct SelectUiWidgetRow(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiCanvasWidgetBox(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiCanvasResizeHandle(pub(super) usize);

#[derive(Component, Clone, Copy)]
pub(super) struct InsertUiWidgetBtn(pub(super) UiInsertWidgetKind);

impl Default for InsertUiWidgetBtn {
    fn default() -> Self {
        Self(UiInsertWidgetKind::Image)
    }
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct ToggleOnClickCodeModeBtn;

#[derive(Component, Clone, Default)]
pub(super) struct AddUiModifierChip(pub(super) String);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct RemoveUiModifierBtn(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiModifierValueInput(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiModifierScalarInput(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiModifierColorChannelInput {
    pub(super) modifier_index: usize,
    pub(super) channel_index: usize,
    pub(super) has_alpha: bool,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiModifierColorSwatch {
    pub(super) modifier_index: usize,
    pub(super) has_alpha: bool,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiToggleModifierRawModeBtn(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiInspectorScalarField(pub(super) UiFieldKind);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiInspectorColorSwatch;

#[derive(Component, Clone, Default)]
pub(super) struct QuickModifierPresetChip {
    pub(super) modifier_index: usize,
    pub(super) value: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct RemoveEntryParamBtn(pub(super) String);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct AddEntryParamBtn;

#[derive(Component, Clone, Default)]
pub(super) struct RemoveOutlineSpanBtn(pub(super) Range<usize>);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct AddModuleImportBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct AddStateVarBtn;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct AddHelperFnBtn;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum UiDraftField {
    #[default]
    CustomScreenName,
    TextureFilter,
    ParamName,
    ParamType,
    ImportNames,
    ImportModule,
    VarName,
    VarType,
    VarInit,
    HelperName,
    HelperParams,
    HelperRet,
    HelperBody,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiDraftInput(pub(super) UiDraftField);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum UiFieldKind {
    #[default]
    PosX,
    PosY,
    Width,
    Height,
    Content,
    FontSize,
    ColorRgba,
    Visible,
    Enabled,
    ButtonImage,
    HoveredButtonImage,
    OnClick,
    OnClickSaveSlot,
    OnClickSaveTitle,
    OnClickProfileKey,
    OnClickProfileVal,
    OnClickOpenProps,
    OnClickCloseVal,
    OnClickSfxTrack,
    OnClickBgmTrack,
    OnClickStateVar,
    OnClickStateVal,
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiFieldInput(pub(super) UiFieldKind);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct UiCallbackParamInput(pub(super) usize);

#[derive(Component, Clone, Default)]
pub(super) struct UiFieldSeed(pub(super) String);
