//! Editor widgets and domain-coupled form controls layered on top of `hiraku_petals`.

pub mod collapsible_section;
pub mod context_menu;
pub mod dialog_shell;
pub mod dropdown;
pub mod form_row;
pub mod inline_notice;
pub mod overlay;
pub mod pill_badges;
pub mod popover;
pub mod property_form;
pub mod property_input;
pub mod scroll_container;
pub mod section_card;
pub mod segmented_chips;
#[cfg(test)]
mod tests;
pub mod text_field;
pub mod tokens;
pub mod value_controls;

pub use collapsible_section::{
    CollapsibleSection, CollapsibleSectionBody, SectionParts, SectionToggled,
    spawn_collapsible_section,
};
pub use context_menu::{ContextMenuActionSelected, ContextMenuItem, spawn_context_menu};
pub use dialog_shell::{
    DialogCloseReason, DialogCloseRequested, DialogHost, DialogShell, spawn_dialog_shell,
    sync_dialog_shells,
};
pub use dropdown::{
    DROPDOWN_FILTER_THRESHOLD, Dropdown, DropdownOption, DropdownRow, DropdownSelected,
    DropdownSpec, spawn_dropdown_overlay,
};
pub use form_row::{
    FormRow, FormRowControlSlot, FormRowLabel, FormRowLayout, FormRowValidationBadge,
    ValidationState, spawn_form_row, update_validation,
};
pub use inline_notice::{InlineNoticeSpec, NoticeSeverity, spawn_inline_notice};
pub use overlay::{
    Overlay, OverlayDismissReason, OverlayDismissed, OverlayEntry, OverlayStack, VIEWPORT_MARGIN,
    clamp_overlay, dismiss_overlay, overlay_viewport,
};
pub use pill_badges::{PillBadgeSpec, PillTone, spawn_pill_badge};
pub use popover::{
    ColorPanelPopover, PopoverPlacement, color_panel_popover_size, compute_popover_position,
    spawn_anchored_popover, spawn_color_panel_popover,
};
pub use property_form::{
    AutocompleteContext, BoolToggleStyle, PickerKind, PropertyBinding, PropertyControl,
    PropertyEdit, PropertyEdited, PropertyForm, PropertyFormState, PropertyKey,
    PropertyPickerRequested, PropertyRow, PropertySection, PropertyState,
    mount_or_reconcile_property_form,
};
pub use scroll_container::{
    BoundaryPolicy, ScrollAxis, ScrollContainer, ScrollExtent, on_scroll_container_pointer_scroll,
    scroll_area_bundle, spawn_vertical_scroll_area,
};
pub use section_card::{SectionCard, SectionCardSpec, spawn_section_card};
pub use segmented_chips::{
    QuickPickActivated, QuickPickItem, SegmentChip, SegmentOption, SegmentSelected,
    set_segment_selection, spawn_quick_pick_chips, spawn_segmented_chips,
};
pub use text_field::{
    FieldSync, TextField, TextFieldCommitted, seed_text_field, should_emit_text_edit,
    spawn_multiline_text_field, spawn_text_field,
};
pub use tokens::{
    BODY_SIZE, BorderToken, GAP, PADDING, RADIUS, SMALL_SIZE, SurfaceToken, TITLE_SIZE, TextToken,
    ThemeTokenManaged, WidgetStyle,
};
pub use value_controls::{NumberConstraints, validate_number_raw};
pub use hiraku_petals::{
    ColorPanelCancelled, ColorPanelChange, PetalsColorPanel, PetalsColorPanelParts,
    PetalsColorPanelProps, PetalsColorPanelState, PetalsColorSwatch, PetalsColorSwatchParts, PetalsColorSwatchProps,
    PetalsColorSwatchState, PetalsDragValue, PetalsDragValueProps, PetalsScalarInput,
    PetalsScalarInputProps, PetalsScalarParts, PetalsScalarText, ScalarDragState,
    ScalarDraftChanged, ScalarEditCancelled, ScalarEditMode, ScalarInputConfig, ScalarPrefixAccent,
    ScalarValueChange, clean_scalar_float, compute_scalar_drag_value, display_to_rgba_channel,
    format_color_hex, format_scalar_value, is_scalar_input_active, parse_color_hex,
    parse_scalar_text, rgba_channel_to_display, spawn_color_panel, spawn_color_swatch,
    spawn_scalar_input, sync_color_panel, sync_color_swatch, sync_scalar_input,
};

use crate::ui::multi_window::DialogOpenUpdateSet;
use bevy::prelude::*;
use hiraku_petals::{
    OverlayViewportResolver, PetalsControlsPlugin, PetalsOverlaySystems, PetalsThemePlugin,
};

#[allow(unused_imports)]
pub(crate) use crate::icons::Icon;
#[allow(unused_imports)]
pub(crate) use hiraku_petals::controls::helpers::{
    button, column, font_from, frame, glyph, horizontal, is_within, label, set_disabled, visible,
    widget_font,
};

pub struct EditorWidgetsPlugin;

impl Plugin for EditorWidgetsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<PetalsThemePlugin>() {
            app.add_plugins(PetalsThemePlugin);
        }
        if !app.is_plugin_added::<PetalsControlsPlugin>() {
            app.add_plugins(PetalsControlsPlugin);
        }
        app.insert_resource(OverlayViewportResolver(overlay::overlay_viewport))
            .configure_sets(
                Update,
                PetalsOverlaySystems::Escape.in_set(DialogOpenUpdateSet),
            )
            .add_systems(
                Update,
                (dialog_shell::escape_dialogs, sync_dialog_shells)
                    .chain()
                    .after(PetalsOverlaySystems::Escape)
                    .in_set(DialogOpenUpdateSet),
            )
            .add_systems(Update, property_form::retry_after_blur);
    }
}
