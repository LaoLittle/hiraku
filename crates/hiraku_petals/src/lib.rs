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
    BoundaryPolicy, CollapsibleSection, CollapsibleSectionBody, ContextMenuActionSelected,
    ContextMenuItem, ContextMenuRow, ContextMenuSeparator, DROPDOWN_FILTER_THRESHOLD, Dropdown,
    DropdownOption, DropdownRow, DropdownSelected, DropdownSpec, FieldSync, FormRow,
    FormRowControlSlot, FormRowLabel, FormRowLayout, FormRowValidationBadge, InlineNoticeSpec,
    NoticeSeverity, Overlay, OverlayDismissReason, OverlayDismissed, OverlayEntry, OverlayStack,
    OverlayViewportResolver, PetalsBadge, PetalsBadgeProps, PetalsButton, PetalsButtonProps,
    PetalsButtonVariant, PetalsCheckbox, PetalsCheckboxProps, PetalsChip, PetalsChipProps,
    PetalsCollapsible, PetalsCollapsibleProps, PetalsCollapsibleState, PetalsCollapsibleToggled,
    PetalsControlsPlugin, PetalsDisclosureToggle, PetalsNotice, PetalsNoticeProps,
    PetalsOverlaySystems, PetalsSectionCard, PetalsSectionCardProps, PetalsSwitch,
    PetalsSwitchProps, PetalsTextInput,
    PetalsTextInputContainer, PetalsTextInputContainerProps, PetalsTextInputProps,
    PetalsToolButton, PillBadgeSpec, PillTone, PopoverPlacement, QuickPickActivated,
    QuickPickItem, ScrollAxis, ScrollContainer, ScrollExtent, SectionCard, SectionCardSpec,
    SectionParts, SectionToggled, SegmentChip, SegmentOption, SegmentSelected, TextField,
    TextFieldCommitted, VIEWPORT_MARGIN, ValidationState, clamp_overlay, compute_popover_position,
    default_overlay_viewport, dismiss_overlay, escape_overlays, measure_context_menu_size,
    on_scroll_container_pointer_scroll, overlay_viewport, petals_caption, petals_label_dim,
    scroll_area_bundle,
    seed_text_field, set_segment_selection, should_emit_text_edit, spawn_anchored_popover,
    spawn_collapsible_section, spawn_context_menu, spawn_context_menu_with_palette,
    spawn_dropdown_overlay, spawn_form_row, spawn_inline_notice, spawn_multiline_text_field,
    spawn_panel, spawn_pill_badge, spawn_quick_pick_chips, spawn_section_card,
    spawn_segmented_chips, spawn_text_field, spawn_vertical_scroll_area, update_validation,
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
        PetalsBadge, PetalsBadgeProps, PetalsButton, PetalsButtonProps, PetalsButtonVariant,
        PetalsCheckbox, PetalsCheckboxProps, PetalsChip, PetalsChipProps, PetalsCollapsible,
        PetalsCollapsibleProps, PetalsCollapsibleState, PetalsCollapsibleToggled,
        PetalsDisclosureToggle, PetalsNotice, PetalsNoticeProps, PetalsSectionCard,
        PetalsSectionCardProps, PetalsSwitch, PetalsSwitchProps, PetalsTextInput,
        PetalsTextInputContainer, PetalsTextInputContainerProps, PetalsTextInputProps,
        PetalsToolButton, petals_caption, petals_label_dim,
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
        if app.world().contains_resource::<AssetServer>() {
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
