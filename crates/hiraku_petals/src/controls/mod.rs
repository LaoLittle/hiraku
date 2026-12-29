//! Core `Petals*` `SceneComponent` widgets and composite desktop controls built on `bevy_ui_widgets`.

pub mod badge;
pub mod button;
pub mod checkbox;
pub mod collapsible_section;
pub mod color_panel;
pub mod context_menu;
pub mod dimension_input;
pub mod disclosure;
pub mod dropdown;
pub mod form_row;
pub mod helpers;
pub mod notice;
pub mod overlay;
pub mod popover;
pub mod scalar_input;
pub mod scroll_container;
pub mod section_card;
pub mod segmented;
pub mod switch;
pub mod text_field;
pub mod text_input;

pub use badge::{PetalsBadge, PetalsBadgeProps, PillBadgeSpec, PillTone, spawn_pill_badge};
pub use button::{
    PetalsButton, PetalsButtonProps, PetalsButtonVariant, PetalsToolButton, petals_caption,
    petals_label_dim,
};
pub use checkbox::{PetalsCheckbox, PetalsCheckboxProps};
pub use collapsible_section::{
    CollapsibleSection, CollapsibleSectionBody, SectionParts, SectionToggled,
    spawn_collapsible_section,
};
pub use color_panel::{
    COLOR_CHANNEL_MASK_A, COLOR_CHANNEL_MASK_ALL, COLOR_CHANNEL_MASK_B, COLOR_CHANNEL_MASK_G,
    COLOR_CHANNEL_MASK_R, COLOR_CHANNEL_MASK_RGB, ColorChannelDriverBadge, ColorPanelCancelled,
    ColorPanelChange, ColorPanelPopover, ColorSwatchDriverDot, DEFAULT_COLOR_PRESETS_RGB,
    PetalsColorPanel, PetalsColorPanelLocks, PetalsColorPanelParts, PetalsColorPanelProps,
    PetalsColorPanelState, PetalsColorSwatch, PetalsColorSwatchParts, PetalsColorSwatchProps,
    PetalsColorSwatchState, PetalsSvColorPlane, SV_COLOR_PLANE_SHADER_EMBEDDED_PATH,
    SvColorPlaneMaterial, SvColorPlaneValue, color_panel_popover_size, display_to_rgba_channel,
    format_color_hex, hsva_to_rgba, parse_color_hex, rgba_channel_to_display, rgba_to_hsva,
    set_color_swatch_driven_channel, spawn_color_panel, spawn_color_panel_popover,
    spawn_color_swatch, sync_color_panel, sync_color_swatch, sync_color_swatch_with_driver,
    try_commit_panel_hex,
};
pub use context_menu::{
    CONTEXT_MENU_BORDER, CONTEXT_MENU_DARK_BG, CONTEXT_MENU_HEADER_HEIGHT, CONTEXT_MENU_ICON_GAP,
    CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_LABEL_SIZE, CONTEXT_MENU_MAX_WIDTH,
    CONTEXT_MENU_MIN_WIDTH, CONTEXT_MENU_PADDING, CONTEXT_MENU_RADIUS, CONTEXT_MENU_ROW_COL_GAP,
    CONTEXT_MENU_ROW_GAP, CONTEXT_MENU_ROW_HEIGHT, CONTEXT_MENU_ROW_PAD_X, CONTEXT_MENU_ROW_RADIUS,
    CONTEXT_MENU_SEPARATOR_MARGIN_Y, CONTEXT_MENU_SHORTCUT_MIN_WIDTH, CONTEXT_MENU_SHORTCUT_SIZE,
    ContextMenuActionSelected, ContextMenuItem, ContextMenuRow, ContextMenuSeparator,
    measure_context_menu_size, spawn_context_menu, spawn_context_menu_with_palette,
};
pub use dimension_input::{
    DimensionDraftChanged, DimensionEditCancelled, DimensionInputState, DimensionUnitSelectorMode,
    DimensionValueChange, PetalsDimensionInput, PetalsDimensionInputProps, PetalsDimensionParts,
    PetalsDimensionUnit, cycle_dimension_unit, is_dimension_input_active, set_dimension_unit,
    spawn_dimension_input, sync_dimension_input,
};
pub use disclosure::{
    PetalsCollapsible, PetalsCollapsibleProps, PetalsCollapsibleState, PetalsCollapsibleToggled,
    PetalsDisclosureToggle,
};
pub use dropdown::{
    DROPDOWN_FILTER_THRESHOLD, Dropdown, DropdownOption, DropdownRow, DropdownSelected,
    DropdownSpec, spawn_dropdown_overlay,
};
pub use form_row::{
    FORM_ROW_INACTIVE_OPACITY, FormRow, FormRowConfig, FormRowControlSlot, FormRowDriverToggle,
    FormRowLabel, FormRowLayout, FormRowOverrideBar, FormRowRevertButton, FormRowState,
    FormRowValidationBadge, ValidationState, set_driver_toggle_active,
    set_form_row_inactive_dimmed, set_inactive_dimmed, set_override_indicator,
    spawn_driver_toggle_pill, spawn_form_row, spawn_form_row_with_config, spawn_revert_button,
    update_validation,
};
pub use notice::{
    InlineNoticeSpec, NoticeSeverity, PetalsNotice, PetalsNoticeProps, spawn_inline_notice,
};
pub use overlay::{
    Overlay, OverlayDismissReason, OverlayDismissed, OverlayEntry, OverlayStack,
    OverlayViewportResolver, PetalsOverlaySystems, VIEWPORT_MARGIN, clamp_overlay,
    default_overlay_viewport, dismiss_overlay, escape_overlays, overlay_viewport, spawn_panel,
};
pub use popover::{PopoverPlacement, compute_popover_position, spawn_anchored_popover};
pub use scalar_input::{
    DEFAULT_SCALAR_MAX_DECIMALS, DRAG_THRESHOLD_PX, PetalsDragValue, PetalsDragValueProps,
    PetalsScalarInput, PetalsScalarInputProps, PetalsScalarParts, PetalsScalarText,
    ScalarDragState, ScalarDraftChanged, ScalarEditCancelled, ScalarEditMode, ScalarInputConfig,
    ScalarPrefixAccent, ScalarValueChange, clean_scalar_float, compute_scalar_drag_value,
    compute_scalar_drag_value_with_bounds, effective_scalar_unit_step, format_scalar_value,
    is_scalar_input_active, parse_scalar_text, scalar_modifier_multiplier, spawn_scalar_input,
    sync_scalar_input, validate_scalar_text,
};
pub use scroll_container::{
    BoundaryPolicy, ScrollAxis, ScrollContainer, ScrollExtent, on_scroll_container_pointer_scroll,
    scroll_area_bundle, spawn_vertical_scroll_area,
};
pub use section_card::{
    PetalsSectionCard, PetalsSectionCardProps, SectionCard, SectionCardSpec, spawn_section_card,
};
pub use segmented::{
    PetalsChip, PetalsChipProps, QuickPickActivated, QuickPickItem, SegmentChip, SegmentOption,
    SegmentSelected, set_segment_selection, spawn_quick_pick_chips, spawn_segmented_chips,
};
pub use switch::{PetalsSwitch, PetalsSwitchProps};
pub use text_field::{
    FieldSync, TextField, TextFieldCommitted, seed_text_field, should_emit_text_edit, spawn_input,
    spawn_multiline_text_field, spawn_text_field, sync_placeholders,
};
pub use text_input::{
    PetalsTextInput, PetalsTextInputContainer, PetalsTextInputContainerProps, PetalsTextInputProps,
};

use bevy::{
    input::mouse::MouseScrollPixelsPerLine,
    input_focus::{InputFocus, InputFocusVisible},
    picking::hover::PointerCaptureMap,
    prelude::*,
    ui::{UiScale, UiSystems},
    ui_widgets::{CheckboxPlugin, SliderPlugin},
};

/// Registers interaction observers, overlay escape handling, scroll routing, placeholder sync,
/// and reactive style systems for all `Petals*` controls.
pub struct PetalsControlsPlugin;

impl Plugin for PetalsControlsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<CheckboxPlugin>() {
            app.add_plugins(CheckboxPlugin);
        }
        if !app.is_plugin_added::<SliderPlugin>() {
            app.add_plugins(SliderPlugin);
        }
        app.init_resource::<InputFocus>()
            .init_resource::<InputFocusVisible>()
            .init_resource::<MouseScrollPixelsPerLine>()
            .init_resource::<OverlayStack>()
            .init_resource::<PointerCaptureMap>()
            .init_resource::<UiScale>()
            .add_observer(on_scroll_container_pointer_scroll)
            .add_systems(
                Update,
                overlay::escape_overlays.in_set(PetalsOverlaySystems::Escape),
            )
            .add_systems(
                PostUpdate,
                text_field::sync_placeholders.before(UiSystems::Prepare),
            )
            .add_plugins((
                button::PetalsButtonPlugin,
                checkbox::PetalsCheckboxPlugin,
                color_panel::PetalsColorPanelPlugin,
                dimension_input::PetalsDimensionInputPlugin,
                disclosure::PetalsDisclosurePlugin,
                scalar_input::PetalsScalarInputPlugin,
                switch::PetalsSwitchPlugin,
                text_input::PetalsTextInputPlugin,
            ));
    }
}
