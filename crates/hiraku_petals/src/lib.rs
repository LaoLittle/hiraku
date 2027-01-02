//! **Hiraku Petals** — compact, desktop-first Bevy 0.20 UI widget toolkit.
//!
//! Modeled after `bevy_feathers`'s `SceneComponent` + `FromTemplate` + `bsn!` +
//! `bevy_ui_widgets` pattern while keeping a clean, domain-free design system
//! independent of any application model.

pub mod controls;
pub mod icons;
#[cfg(test)]
mod tests;
pub mod theme;

pub use controls::{
    BoundaryPolicy, COLOR_CHANNEL_MASK_A, COLOR_CHANNEL_MASK_ALL, COLOR_CHANNEL_MASK_B,
    COLOR_CHANNEL_MASK_G, COLOR_CHANNEL_MASK_R, COLOR_CHANNEL_MASK_RGB, CollapsibleSection,
    CollapsibleSectionBody, ColorChannelDriverBadge, ColorPanelCancelled, ColorPanelChange,
    ColorPanelPopover, ColorSwatchDriverDot, ContextMenuActionSelected, ContextMenuItem,
    ContextMenuRow, ContextMenuSeparator, DEFAULT_COLOR_PRESETS_RGB, DEFAULT_SCALAR_MAX_DECIMALS,
    DRAG_THRESHOLD_PX, DROPDOWN_FILTER_THRESHOLD, DimensionDraftChanged, DimensionEditCancelled,
    DimensionInputState, DimensionUnitSelectorMode, DimensionValueChange, Dropdown, DropdownOption,
    DropdownRow, DropdownSelected, DropdownSpec, FORM_ROW_INACTIVE_OPACITY, FieldSync, FormRow, FormRowConfig,
    FormRowControlSlot, FormRowDriverToggle, FormRowLabel, FormRowLayout, FormRowOverrideBar,
    FormRowRevertButton, FormRowState, FormRowValidationBadge, InlineNoticeSpec, NoticeSeverity,
    Overlay, OverlayDismissReason, OverlayDismissed, OverlayEntry, OverlayStack,
    OverlayViewportResolver, PetalsBadge, PetalsBadgeProps, PetalsButton, PetalsButtonProps,
    PetalsButtonVariant, PetalsCheckbox, PetalsCheckboxProps, PetalsChip, PetalsChipProps,
    PetalsCollapsible, PetalsCollapsibleProps, PetalsCollapsibleState, PetalsCollapsibleToggled,
    PetalsColorPanel, PetalsColorPanelLocks, PetalsColorPanelParts, PetalsColorPanelProps,
    PetalsColorPanelState, PetalsColorSwatch, PetalsColorSwatchParts, PetalsColorSwatchProps,
    PetalsColorSwatchState, PetalsControlsPlugin, PetalsDimensionInput, PetalsDimensionInputProps,
    PetalsDimensionParts, PetalsDimensionUnit, PetalsDisclosureToggle, PetalsDragValue,
    PetalsDragValueProps, PetalsNotice, PetalsNoticeProps, PetalsOverlaySystems,
    PetalsScalarInput, PetalsScalarInputProps, PetalsScalarParts, PetalsScalarText,
    PetalsSectionCard, PetalsSectionCardProps, PetalsSvColorPlane, PetalsSwitch,
    PetalsSwitchProps, PetalsTextInput, PetalsTextInputContainer, PetalsTextInputContainerProps,
    PetalsTextInputProps, PetalsToolButton, PillBadgeSpec, PillTone, PopoverPlacement,
    QuickPickActivated, QuickPickItem, ScalarDragState, ScalarDraftChanged, ScalarEditCancelled,
    ScalarEditMode, ScalarInputConfig, ScalarPrefixAccent, ScalarValueChange, ScrollAxis,
    ScrollContainer, ScrollExtent, SectionCard, SectionCardSpec, SectionParts, SectionToggled,
    SegmentChip, SegmentOption, SegmentSelected, SvColorPlaneMaterial, SvColorPlaneValue,
    TextField, TextFieldCommitted, VIEWPORT_MARGIN, ValidationState, clamp_overlay,
    clean_scalar_float, color_panel_popover_size, compute_popover_position,
    compute_scalar_drag_value, compute_scalar_drag_value_with_bounds, cycle_dimension_unit,
    default_overlay_viewport, dismiss_overlay, display_to_rgba_channel, effective_scalar_unit_step,
    escape_overlays, format_color_hex, format_scalar_value, hsva_to_rgba,
    is_dimension_input_active, is_scalar_input_active, measure_context_menu_size, on_scroll_container_pointer_scroll, overlay_viewport,
    parse_color_hex, parse_scalar_text, petals_caption, petals_label_dim, rgba_channel_to_display,
    rgba_to_hsva, scalar_modifier_multiplier, scroll_area_bundle, seed_text_field,
    set_color_swatch_driven_channel, set_dimension_unit, set_driver_toggle_active, set_form_row_inactive_dimmed,
    set_inactive_dimmed, set_override_indicator, set_segment_selection, should_emit_text_edit,
    spawn_anchored_popover, spawn_collapsible_section, spawn_color_panel,
    spawn_color_panel_popover, spawn_color_swatch, spawn_context_menu,
    spawn_context_menu_with_palette, spawn_dimension_input, spawn_driver_toggle_pill, spawn_dropdown_overlay,
    spawn_form_row, spawn_form_row_with_config, spawn_inline_notice, spawn_multiline_text_field,
    spawn_panel, spawn_pill_badge, spawn_quick_pick_chips, spawn_revert_button,
    spawn_scalar_input, spawn_section_card, spawn_segmented_chips, spawn_text_field,
    spawn_vertical_scroll_area, sync_color_panel, sync_color_swatch, sync_color_swatch_with_driver,
    sync_dimension_input, sync_scalar_input, try_commit_panel_hex, update_validation,
    validate_scalar_text,
};
pub use icons::{
    Icon, LucideIconGlyph, PETALS_LUCIDE_FONT, petals_button_icon, petals_button_icon_colored,
    petals_icon,
};
pub use theme::{
    BODY_SIZE, BorderToken, GAP, PADDING, PetalsPalette, PetalsThemeLocked, PetalsThemeManaged,
    PetalsThemePlugin, PetalsThemeSystems, RADIUS, SMALL_SIZE, SurfaceToken, TITLE_SIZE, TextToken,
    WidgetStyle, paint_widget_styles, sync_widget_styles,
};

pub mod prelude {
    pub use crate::controls::{
        COLOR_CHANNEL_MASK_A, COLOR_CHANNEL_MASK_ALL, COLOR_CHANNEL_MASK_B, COLOR_CHANNEL_MASK_G,
        COLOR_CHANNEL_MASK_R, COLOR_CHANNEL_MASK_RGB, ColorChannelDriverBadge, ColorPanelCancelled,
        ColorPanelChange, ColorPanelPopover, ColorSwatchDriverDot, DimensionDraftChanged,
        DimensionEditCancelled, DimensionInputState, DimensionUnitSelectorMode,
        DimensionValueChange, FORM_ROW_INACTIVE_OPACITY,
        FormRowConfig, FormRowDriverToggle, FormRowOverrideBar, FormRowRevertButton, FormRowState,
        PetalsBadge, PetalsBadgeProps, PetalsButton, PetalsButtonProps, PetalsButtonVariant,
        PetalsCheckbox, PetalsCheckboxProps, PetalsChip, PetalsChipProps, PetalsCollapsible,
        PetalsCollapsibleProps, PetalsCollapsibleState, PetalsCollapsibleToggled, PetalsColorPanel,
        PetalsColorPanelLocks, PetalsColorPanelParts, PetalsColorPanelProps, PetalsColorSwatch,
        PetalsColorSwatchProps, PetalsDimensionInput, PetalsDimensionInputProps,
        PetalsDimensionParts, PetalsDimensionUnit, PetalsDisclosureToggle, PetalsDragValue, PetalsDragValueProps,
        PetalsNotice, PetalsNoticeProps, PetalsScalarInput, PetalsScalarInputProps,
        PetalsScalarParts, PetalsSectionCard, PetalsSectionCardProps, PetalsSwitch,
        PetalsSwitchProps, PetalsTextInput, PetalsTextInputContainer,
        PetalsTextInputContainerProps, PetalsTextInputProps, PetalsToolButton, ScalarDraftChanged,
        ScalarEditCancelled, ScalarEditMode, ScalarPrefixAccent, ScalarValueChange, petals_caption,
        petals_label_dim, set_color_swatch_driven_channel, set_dimension_unit,
        set_driver_toggle_active, set_form_row_inactive_dimmed, set_inactive_dimmed,
        set_override_indicator, spawn_color_panel, spawn_color_panel_popover, spawn_color_swatch,
        spawn_dimension_input, spawn_driver_toggle_pill, spawn_form_row_with_config,
        spawn_revert_button, spawn_scalar_input, sync_color_panel, sync_color_swatch,
        sync_color_swatch_with_driver, sync_dimension_input, sync_scalar_input,
    };
    pub use crate::icons::{
        Icon, LucideIconGlyph, petals_button_icon, petals_button_icon_colored, petals_icon,
    };
    pub use crate::theme::{
        BorderToken, PetalsPalette, PetalsThemeLocked, PetalsThemeManaged, SurfaceToken, TextToken,
        WidgetStyle,
    };
}

use bevy::{asset::io::embedded::EmbeddedAssetRegistry, prelude::*};
use std::path::{Path, PathBuf};

/// Core plugin registering the version-locked Lucide icon font from `lucide-icons`,
/// semantic theme palette/style sync, and interactive control systems for all `Petals*` widgets.
pub struct PetalsPlugin;

impl Plugin for PetalsPlugin {
    fn build(&self, app: &mut App) {
        if let Some(embedded) = app.world().get_resource::<EmbeddedAssetRegistry>() {
            embedded.insert_asset(
                PathBuf::new(),
                Path::new(icons::PETALS_LUCIDE_EMBEDDED_PATH),
                lucide_icons::LUCIDE_FONT_BYTES,
            );
        }
        if app.world().contains_resource::<AssetServer>()
            && !app.world().contains_resource::<Assets<Font>>()
        {
            app.init_asset::<Font>();
        }
        if !app.is_plugin_added::<theme::PetalsThemePlugin>() {
            app.add_plugins(theme::PetalsThemePlugin);
        }
        if !app.is_plugin_added::<controls::PetalsControlsPlugin>() {
            app.add_plugins(controls::PetalsControlsPlugin);
        }
    }
}
