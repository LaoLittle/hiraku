//! Composite controls. Spawn directly in exclusive systems or queue a World closure.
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
pub use popover::{PopoverPlacement, compute_popover_position, spawn_anchored_popover};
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

use crate::{
    icons::{Icon, LUCIDE_FONT, LucideIconGlyph},
    ui::multi_window::DialogOpenUpdateSet,
};
use bevy::{
    feathers::constants::fonts,
    input::mouse::MouseScrollPixelsPerLine,
    input_focus::{InputFocus, tab_navigation::TabIndex},
    prelude::*,
    text::{FontSize, FontSource},
    ui::{InteractionDisabled, UiSystems},
};

pub struct EditorWidgetsPlugin;
impl Plugin for EditorWidgetsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InputFocus>()
            .init_resource::<MouseScrollPixelsPerLine>()
            .init_resource::<OverlayStack>()
            .add_observer(on_scroll_container_pointer_scroll)
            .add_systems(
                Update,
                (
                    overlay::escape_overlays,
                    dialog_shell::escape_dialogs,
                    sync_dialog_shells,
                )
                    .chain()
                    .in_set(DialogOpenUpdateSet),
            )
            .add_systems(Update, property_form::retry_after_blur)
            .add_systems(
                PostUpdate,
                text_field::sync_placeholders.before(UiSystems::Prepare),
            );
    }
}

fn visible(show: bool) -> Display {
    if show { Display::Flex } else { Display::None }
}
fn column() -> Node {
    Node {
        flex_direction: FlexDirection::Column,
        row_gap: px(GAP),
        ..default()
    }
}
fn horizontal() -> Node {
    Node {
        column_gap: px(GAP),
        row_gap: px(GAP),
        align_items: AlignItems::Center,
        ..default()
    }
}
fn frame() -> Node {
    Node {
        column_gap: px(GAP),
        row_gap: px(GAP),
        padding: UiRect::axes(px(GAP), px(4)),
        border: UiRect::all(px(1)),
        border_radius: BorderRadius::all(px(RADIUS)),
        ..default()
    }
}
fn button(world: &mut World, parent: Entity, active: bool, disabled: bool) -> Entity {
    let e = world
        .spawn((
            ChildOf(parent),
            bevy::ui_widgets::Button,
            TabIndex(0),
            Node {
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                min_height: px(26),
                flex_shrink: 0.,
                ..frame()
            },
            WidgetStyle::chip(active),
        ))
        .id();
    set_disabled(world, e, disabled);
    e
}
fn set_disabled(world: &mut World, entity: Entity, disabled: bool) {
    if disabled {
        world.entity_mut(entity).insert(InteractionDisabled);
    } else {
        world.entity_mut(entity).remove::<InteractionDisabled>();
    }
}
fn is_within(world: &World, mut node: Entity, ancestor: Entity) -> bool {
    while node != ancestor {
        let Some(parent) = world.get::<ChildOf>(node) else {
            return false;
        };
        node = parent.parent();
    }
    true
}

fn font_from(world: &World, path: &'static str, size: f32) -> TextFont {
    let font = world
        .get_resource::<AssetServer>()
        .map(|assets| FontSource::Handle(assets.load(path)))
        .unwrap_or_default();
    TextFont {
        font,
        font_size: FontSize::Px(size),
        ..default()
    }
}
fn widget_font(world: &World, mono: bool, size: f32) -> TextFont {
    font_from(world, if mono { fonts::MONO } else { fonts::REGULAR }, size)
}
fn label(world: &mut World, parent: Entity, text: &str, ink: TextToken) -> Entity {
    let font = widget_font(world, false, BODY_SIZE);
    world
        .spawn((
            ChildOf(parent),
            Text::new(text),
            font,
            WidgetStyle::ink(ink),
            Pickable::IGNORE,
        ))
        .id()
}
fn glyph(world: &mut World, parent: Entity, icon: Icon, ink: TextToken) -> Entity {
    let font = font_from(world, LUCIDE_FONT, TITLE_SIZE);
    world
        .spawn((
            ChildOf(parent),
            Text::new(String::from(icon.unicode())),
            font,
            LucideIconGlyph,
            WidgetStyle::ink(ink),
            Pickable::IGNORE,
        ))
        .id()
}
