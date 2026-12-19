//! Compact borderless desktop context menu with hover rows, shortcuts, headers, and separators.

use bevy::{
    feathers::constants::fonts,
    input_focus::tab_navigation::TabIndex,
    picking::{
        cursor::EntityCursor,
        events::{PointerOut, PointerOver},
    },
    prelude::*,
    ui_widgets::Activate,
    window::SystemCursorIcon,
};

use super::{
    helpers::{font_from, set_disabled},
    overlay::{
        Overlay, OverlayDismissReason, clamp_overlay, dismiss_overlay, overlay_viewport,
        spawn_panel,
    },
};
use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{PetalsPalette, PetalsThemeManaged, WidgetStyle},
};

pub const CONTEXT_MENU_MIN_WIDTH: f32 = 164.0;
pub const CONTEXT_MENU_SHORTCUT_MIN_WIDTH: f32 = 224.0;
pub const CONTEXT_MENU_MAX_WIDTH: f32 = 340.0;
pub const CONTEXT_MENU_PADDING: f32 = 4.0;
pub const CONTEXT_MENU_ROW_GAP: f32 = 2.0;
pub const CONTEXT_MENU_BORDER: f32 = 1.0;
pub const CONTEXT_MENU_RADIUS: f32 = 5.0;
pub const CONTEXT_MENU_ROW_HEIGHT: f32 = 25.0;
pub const CONTEXT_MENU_ROW_RADIUS: f32 = 4.0;
pub const CONTEXT_MENU_ROW_PAD_X: f32 = 8.0;
pub const CONTEXT_MENU_ROW_COL_GAP: f32 = 12.0;
pub const CONTEXT_MENU_ICON_GAP: f32 = 7.0;
pub const CONTEXT_MENU_ICON_SIZE: f32 = 12.0;
pub const CONTEXT_MENU_LABEL_SIZE: f32 = 11.5;
pub const CONTEXT_MENU_SHORTCUT_SIZE: f32 = 10.0;
pub const CONTEXT_MENU_HEADER_HEIGHT: f32 = 20.0;
pub const CONTEXT_MENU_SEPARATOR_MARGIN_Y: f32 = 3.0;
pub const CONTEXT_MENU_DARK_BG: Color = Color::srgba(0.12, 0.128, 0.144, 0.97);

/// Entry inside a compact desktop context menu.
#[derive(Clone, Debug)]
pub enum ContextMenuItem {
    Action {
        id: String,
        label: String,
        shortcut: Option<String>,
        icon: Option<Icon>,
        disabled: bool,
        danger: bool,
    },
    Separator,
    Header(String),
}

/// Emitted on the overlay root when a non-disabled context menu action is activated.
#[derive(EntityEvent, Clone, Debug)]
pub struct ContextMenuActionSelected {
    #[event_target]
    pub entity: Entity,
    pub action_id: String,
}

/// Marker component placed on each actionable row in a context menu.
#[derive(Component, Clone, Debug)]
pub struct ContextMenuRow {
    pub action_id: String,
    pub disabled: bool,
}

/// Marker component placed on each horizontal divider inside a context menu.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ContextMenuSeparator;

fn estimate_regular_text_width(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|c| match c {
            'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | ' ' | '.' | ',' | ':' | ';' | '\''
            | '"' | '!' | '|' | '(' | ')' | '[' | ']' => font_size * 0.34,
            'W' | 'M' | 'm' | 'w' | '@' | '%' | '&' | 'G' | 'O' | 'Q' | 'C' | 'D' | 'H' | 'N'
            | 'U' => font_size * 0.72,
            c if c.is_ascii_uppercase() || c.is_ascii_digit() => font_size * 0.62,
            c if c.is_ascii() => font_size * 0.54,
            _ => font_size * 1.05,
        })
        .sum()
}

fn estimate_mono_text_width(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|c| {
            if c.is_ascii() {
                font_size * 0.62
            } else {
                font_size * 1.10
            }
        })
        .sum()
}

/// Computes the exact compact panel dimensions for a list of [`ContextMenuItem`]s.
pub fn measure_context_menu_size(items: &[ContextMenuItem]) -> Vec2 {
    let chrome_y = (CONTEXT_MENU_BORDER + CONTEXT_MENU_PADDING) * 2.0;
    let items_h: f32 = items
        .iter()
        .map(|item| match item {
            ContextMenuItem::Action { .. } => CONTEXT_MENU_ROW_HEIGHT,
            ContextMenuItem::Separator => 1.0 + CONTEXT_MENU_SEPARATOR_MARGIN_Y * 2.0,
            ContextMenuItem::Header(_) => CONTEXT_MENU_HEADER_HEIGHT,
        })
        .sum();
    let gaps_h = (items.len().saturating_sub(1) as f32) * CONTEXT_MENU_ROW_GAP;
    let height = chrome_y + items_h + gaps_h;

    let base_chrome_x =
        (CONTEXT_MENU_BORDER + CONTEXT_MENU_PADDING + CONTEXT_MENU_ROW_PAD_X) * 2.0;
    let mut has_shortcuts = false;
    let mut max_row_w = CONTEXT_MENU_MIN_WIDTH;

    for item in items {
        match item {
            ContextMenuItem::Separator => {}
            ContextMenuItem::Header(title) => {
                let w = base_chrome_x + estimate_regular_text_width(title, 10.5) + 6.0;
                max_row_w = max_row_w.max(w);
            }
            ContextMenuItem::Action {
                label,
                shortcut,
                icon,
                ..
            } => {
                let icon_w = if icon.is_some() {
                    CONTEXT_MENU_ICON_SIZE + CONTEXT_MENU_ICON_GAP
                } else {
                    0.0
                };
                let label_w = estimate_regular_text_width(label, CONTEXT_MENU_LABEL_SIZE);
                let shortcut_w = shortcut
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        has_shortcuts = true;
                        CONTEXT_MENU_ROW_COL_GAP
                            + 12.0
                            + estimate_mono_text_width(s, CONTEXT_MENU_SHORTCUT_SIZE)
                    })
                    .unwrap_or(0.0);
                let row_w = base_chrome_x + icon_w + label_w + shortcut_w + 4.0;
                max_row_w = max_row_w.max(row_w);
            }
        }
    }

    let min_w = if has_shortcuts {
        CONTEXT_MENU_SHORTCUT_MIN_WIDTH
    } else {
        CONTEXT_MENU_MIN_WIDTH
    };
    let width = max_row_w.max(min_w).min(CONTEXT_MENU_MAX_WIDTH).ceil();
    Vec2::new(width, height)
}

fn on_context_menu_row_over(
    over: On<PointerOver>,
    palette: Option<Res<PetalsPalette>>,
    mut q_row: Query<(&ContextMenuRow, &mut BackgroundColor)>,
) {
    if let Ok((row, mut bg)) = q_row.get_mut(over.event_target())
        && !row.disabled
    {
        bg.0 = palette
            .as_ref()
            .map(|p| p.hover)
            .unwrap_or(PetalsPalette::dark().hover);
    }
}

fn on_context_menu_row_out(
    out: On<PointerOut>,
    mut q_bg: Query<&mut BackgroundColor, With<ContextMenuRow>>,
) {
    if let Ok(mut bg) = q_bg.get_mut(out.event_target()) {
        bg.0 = Color::NONE;
    }
}

/// Spawns a compact borderless context menu using the current [`PetalsPalette`] resource.
pub fn spawn_context_menu(
    world: &mut World,
    anchor: Entity,
    position: Vec2,
    items: Vec<ContextMenuItem>,
) -> Overlay {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    spawn_context_menu_with_palette(world, anchor, position, items, &palette)
}

/// Spawns a compact borderless context menu styled directly from `palette`.
pub fn spawn_context_menu_with_palette(
    world: &mut World,
    anchor: Entity,
    position: Vec2,
    items: Vec<ContextMenuItem>,
    palette: &PetalsPalette,
) -> Overlay {
    let (camera, viewport) = overlay_viewport(world, anchor);
    let size = measure_context_menu_size(&items);
    let rect = clamp_overlay(position, size, viewport);
    let overlay = spawn_panel(world, anchor, camera, rect);
    let entity = overlay.root;

    let popup_bg = if palette.is_dark {
        CONTEXT_MENU_DARK_BG
    } else {
        palette.panel
    };
    let popup_border = palette.border_workbench;

    world
        .entity_mut(overlay.panel)
        .remove::<(WidgetStyle, PetalsThemeManaged)>()
        .insert((
            Node {
                position_type: PositionType::Absolute,
                left: px(rect.min.x),
                top: px(rect.min.y),
                width: px(rect.width()),
                min_width: px(CONTEXT_MENU_MIN_WIDTH),
                height: px(rect.height()),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(px(CONTEXT_MENU_PADDING)),
                row_gap: px(CONTEXT_MENU_ROW_GAP),
                border: UiRect::all(px(CONTEXT_MENU_BORDER)),
                border_radius: BorderRadius::all(px(CONTEXT_MENU_RADIUS)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(popup_bg),
            BorderColor::all(popup_border),
        ));

    for item in items {
        match item {
            ContextMenuItem::Separator => {
                world.spawn((
                    ChildOf(overlay.panel),
                    ContextMenuSeparator,
                    Node {
                        width: percent(100),
                        height: px(1),
                        flex_shrink: 0.0,
                        margin: UiRect::vertical(px(CONTEXT_MENU_SEPARATOR_MARGIN_Y)),
                        ..default()
                    },
                    BackgroundColor(popup_border),
                    Pickable::IGNORE,
                ));
            }
            ContextMenuItem::Header(title) => {
                let header = world
                    .spawn((
                        ChildOf(overlay.panel),
                        Node {
                            width: percent(100),
                            height: px(CONTEXT_MENU_HEADER_HEIGHT),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            padding: UiRect::horizontal(px(CONTEXT_MENU_ROW_PAD_X)),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id();
                let header_font = font_from(world, fonts::BOLD, 10.5);
                world.spawn((
                    ChildOf(header),
                    Text::new(title),
                    TextLayout::no_wrap(),
                    header_font,
                    TextColor(palette.text_muted),
                    Pickable::IGNORE,
                ));
            }
            ContextMenuItem::Action {
                id,
                label: title,
                shortcut,
                icon,
                disabled,
                danger,
            } => {
                let item_color = if disabled {
                    palette.text_muted
                } else if danger {
                    palette.text_danger
                } else {
                    palette.text_primary
                };

                let row = world
                    .spawn((
                        ChildOf(overlay.panel),
                        ContextMenuRow {
                            action_id: id.clone(),
                            disabled,
                        },
                        bevy::ui_widgets::Button,
                        TabIndex(0),
                        Node {
                            width: percent(100),
                            height: px(CONTEXT_MENU_ROW_HEIGHT),
                            flex_shrink: 0.0,
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::SpaceBetween,
                            padding: UiRect::horizontal(px(CONTEXT_MENU_ROW_PAD_X)),
                            column_gap: px(CONTEXT_MENU_ROW_COL_GAP),
                            border_radius: BorderRadius::all(px(CONTEXT_MENU_ROW_RADIUS)),
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                    ))
                    .id();
                set_disabled(world, row, disabled);

                let left = world
                    .spawn((
                        ChildOf(row),
                        Node {
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(CONTEXT_MENU_ICON_GAP),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id();

                if let Some(ic) = icon {
                    let icon_font = font_from(world, PETALS_LUCIDE_FONT, CONTEXT_MENU_ICON_SIZE);
                    world.spawn((
                        ChildOf(left),
                        Text::new(String::from(ic.unicode())),
                        TextLayout::no_wrap(),
                        icon_font,
                        TextColor(item_color),
                        LucideIconGlyph,
                        Pickable::IGNORE,
                    ));
                }

                let label_font = font_from(world, fonts::REGULAR, CONTEXT_MENU_LABEL_SIZE);
                world.spawn((
                    ChildOf(left),
                    Text::new(title),
                    TextLayout::no_wrap(),
                    label_font,
                    TextColor(item_color),
                    Pickable::IGNORE,
                ));

                if let Some(key) = shortcut.filter(|s| !s.is_empty()) {
                    let shortcut_font = font_from(world, fonts::MONO, CONTEXT_MENU_SHORTCUT_SIZE);
                    world.spawn((
                        ChildOf(row),
                        Text::new(key),
                        TextLayout::no_wrap(),
                        shortcut_font,
                        TextColor(palette.text_muted),
                        Pickable::IGNORE,
                    ));
                }

                if !disabled {
                    world
                        .entity_mut(row)
                        .insert(EntityCursor::System(SystemCursorIcon::Pointer))
                        .observe(on_context_menu_row_over)
                        .observe(on_context_menu_row_out)
                        .observe(move |_: On<Activate>, mut commands: Commands| {
                            commands.trigger(ContextMenuActionSelected {
                                entity,
                                action_id: id.clone(),
                            });
                            commands.queue(move |world: &mut World| {
                                dismiss_overlay(world, entity, OverlayDismissReason::SelectionMade)
                            });
                        });
                }
            }
        }
    }

    overlay
}
