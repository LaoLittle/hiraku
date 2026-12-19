//! Core `Petals*` `SceneComponent` widgets and composite desktop controls built on `bevy_ui_widgets`.

pub mod badge;
pub mod button;
pub mod checkbox;
pub mod collapsible_section;
pub mod context_menu;
pub mod disclosure;
pub mod dropdown;
pub mod form_row;
pub mod helpers;
pub mod notice;
pub mod overlay;
pub mod popover;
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
pub use context_menu::{
    CONTEXT_MENU_BORDER, CONTEXT_MENU_DARK_BG, CONTEXT_MENU_HEADER_HEIGHT, CONTEXT_MENU_ICON_GAP,
    CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_LABEL_SIZE, CONTEXT_MENU_MAX_WIDTH,
    CONTEXT_MENU_MIN_WIDTH, CONTEXT_MENU_PADDING, CONTEXT_MENU_RADIUS, CONTEXT_MENU_ROW_COL_GAP,
    CONTEXT_MENU_ROW_GAP, CONTEXT_MENU_ROW_HEIGHT, CONTEXT_MENU_ROW_PAD_X, CONTEXT_MENU_ROW_RADIUS,
    CONTEXT_MENU_SEPARATOR_MARGIN_Y, CONTEXT_MENU_SHORTCUT_MIN_WIDTH, CONTEXT_MENU_SHORTCUT_SIZE,
    ContextMenuActionSelected, ContextMenuItem, ContextMenuRow, ContextMenuSeparator,
    measure_context_menu_size, spawn_context_menu, spawn_context_menu_with_palette,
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
    FormRow, FormRowControlSlot, FormRowLabel, FormRowLayout, FormRowValidationBadge,
    ValidationState, spawn_form_row, update_validation,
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
    input_focus::InputFocus,
    prelude::*,
    ui::UiSystems,
    ui_widgets::CheckboxPlugin,
};

/// Registers interaction observers, overlay escape handling, scroll routing, placeholder sync,
/// and reactive style systems for all `Petals*` controls.
pub struct PetalsControlsPlugin;

impl Plugin for PetalsControlsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<CheckboxPlugin>() {
            app.add_plugins(CheckboxPlugin);
        }
        app.init_resource::<InputFocus>()
            .init_resource::<MouseScrollPixelsPerLine>()
            .init_resource::<OverlayStack>()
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
                disclosure::PetalsDisclosurePlugin,
                switch::PetalsSwitchPlugin,
                text_input::PetalsTextInputPlugin,
            ));
    }
}
