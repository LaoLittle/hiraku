//! Editor adapter for `hiraku_petals` compact context menus, syncing active `ThemeManager`
//! palette immediately even when spawned before the next theme sync frame.

use crate::theme::{EditorPalette, ThemeManager};
use bevy::prelude::*;

pub use hiraku_petals::controls::context_menu::{
    CONTEXT_MENU_BORDER, CONTEXT_MENU_DARK_BG, CONTEXT_MENU_HEADER_HEIGHT, CONTEXT_MENU_ICON_GAP,
    CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_LABEL_SIZE, CONTEXT_MENU_MAX_WIDTH,
    CONTEXT_MENU_MIN_WIDTH, CONTEXT_MENU_PADDING, CONTEXT_MENU_RADIUS, CONTEXT_MENU_ROW_COL_GAP,
    CONTEXT_MENU_ROW_GAP, CONTEXT_MENU_ROW_HEIGHT, CONTEXT_MENU_ROW_PAD_X, CONTEXT_MENU_ROW_RADIUS,
    CONTEXT_MENU_SEPARATOR_MARGIN_Y, CONTEXT_MENU_SHORTCUT_MIN_WIDTH, CONTEXT_MENU_SHORTCUT_SIZE,
    ContextMenuActionSelected, ContextMenuItem, ContextMenuRow, ContextMenuSeparator,
    measure_context_menu_size, spawn_context_menu_with_palette,
};
use hiraku_petals::Overlay;

pub fn spawn_context_menu(
    world: &mut World,
    anchor: Entity,
    position: Vec2,
    items: Vec<ContextMenuItem>,
) -> Overlay {
    let palette = world
        .get_resource::<ThemeManager>()
        .map(|tm| tm.active.to_petals_palette())
        .or_else(|| world.get_resource::<hiraku_petals::PetalsPalette>().copied())
        .unwrap_or_else(|| EditorPalette::dark().to_petals_palette());
    spawn_context_menu_with_palette(world, anchor, position, items, &palette)
}
