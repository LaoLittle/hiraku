use super::components::{
    CharComposerScrollArea, CharComposerScrollContent, ComposerConditionalSection,
    ComposerDynamicContainer, ComposerDynamicLabel, ComposerInput, ComposerInputKind,
    ComposerTabVisual,
};
use super::expressions::{on_add_expr_clicked, on_duplicate_expr_clicked, on_rename_expr_clicked};
use super::gltf_video::{gltf_model_pane_scene, gltf_poses_pane_scene, video_poses_pane_scene};
use super::motions::motions_pane_scene;
use super::observers::{
    on_actor_mode_press, on_composer_input_changed, on_composer_tab_press, on_create_char_clicked,
    on_new_char_kind_press, on_right_mode_press, on_toggle_new_char_clicked,
};
use super::parts::{
    on_add_slot_clicked, on_bulk_add_matching_textures_clicked, on_bulk_clear_slots_clicked,
    on_cycle_part_mask_coverage_press, on_cycle_part_mask_mode_press,
    on_cycle_part_mask_visible_press, on_duplicate_editing_part_clicked, on_rename_part_clicked,
    on_save_stack_as_expr_composer_clicked, on_toggle_part_blend_press, on_toggle_part_rect_press,
    on_toggle_part_source_mode_press, on_upsert_part_clicked,
};
use super::state::{CharComposerTab, CharRightMode};
use crate::icons::{self, Icon};
use crate::layout::Tooltip;
use crate::model::character_doc::ActorKind;
use crate::theme::colors;
use crate::ui::widgets::WidgetStyle;
use bevy::feathers::constants::{fonts, size};
use bevy::feathers::font_styles::InheritableFont;
use hiraku_petals::{
    PetalsButton, PetalsButtonVariant, PetalsTextInput, PetalsTextInputContainer, PetalsToolButton,
    petals_caption,
};
use bevy::picking::cursor::EntityCursor;
use bevy::prelude::*;
use bevy::text::FontSourceTemplate;
use bevy::window::SystemCursorIcon;

// ---------------------------------------------------------------------------
// Compact Input Helper
// ---------------------------------------------------------------------------

pub(super) fn compact_input_scene(kind: ComposerInputKind, width: Option<f32>) -> impl Scene {
    let (w, grow, basis, shrink) = match width {
        Some(px_w) => (px(px_w), 0.0_f32, Val::Auto, 0.0_f32),
        None => (Val::Auto, 1.0_f32, px(0), 1.0_f32),
    };
    bsn! {
        @PetalsTextInputContainer
        Node {
            width: w,
            flex_grow: grow,
            flex_basis: basis,
            flex_shrink: shrink,
            min_width: px(0),
            min_height: px(24),
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        WidgetStyle::input_field(true)
        Children [
            @PetalsTextInput
            ComposerInput(kind)
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            on(on_composer_input_changed)
        ]
    }
}

pub(super) fn mini_label(text: &'static str) -> impl Scene {
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(fonts::MONO),
            font_size: FontSize::Px(10.0),
        }
        TextColor({colors::TEXT_MUTED})
    }
}

// ---------------------------------------------------------------------------
// Scene Builders (mounted inside `character_preview::characters_workspace_scene`)
// ---------------------------------------------------------------------------

/// Compact `+ New` button placed beside `+ Import` in the Characters left pane header.
pub fn char_new_button_scene() -> impl Scene {
    bsn! {
        @PetalsToolButton {
            @caption: bsn_list! {
                @{icons::button_icon(Icon::FilePlus, 12.5)}
                --
                Node { margin: UiRect::left(px(4)) }
                @petals_caption("New")
            },
            @variant: PetalsButtonVariant::Normal,
        }
        Tooltip("New Character")
        on(on_toggle_new_char_clicked)
    }
}

/// Collapsible inline bar at the top of the Characters left pane for creating a new character.
pub fn char_new_bar_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            padding: UiRect::all(px(8)),
            border: UiRect::bottom(px(1)),
            flex_shrink: 0.0,
        }
        ComposerConditionalSection::NewBar
        BackgroundColor({colors::TOOLBAR_BG})
        BorderColor::all(colors::PANEL_BORDER)
        WidgetStyle::input_field(true)
        Children [
            Text("New Character ID & Actor Mode")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.5),
            }
            TextColor({colors::TEXT_MUTED})
            --
            // Mode pills for new character creation
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @{new_char_kind_pill_scene(ActorKind::Layered2d, "Layered 2D")}
                --
                @{new_char_kind_pill_scene(ActorKind::Video, "Video")}
                --
                @{new_char_kind_pill_scene(ActorKind::Gltf, "3D glTF")}
            ]
            --
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @{compact_input_scene(ComposerInputKind::NewCharName, None)}
                --
                @PetalsButton {
                    @caption: bsn! { @petals_caption("Create") },
                    @variant: PetalsButtonVariant::Primary,
                }
                on(on_create_char_clicked)
            ]
        ]
    }
}

fn new_char_kind_pill_scene(kind: ActorKind, label: &'static str) -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            height: px(22),
            display: Display::Flex,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        ComposerTabVisual::NewCharKind(kind)
        BackgroundColor({Color::NONE})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_new_char_kind_press)
        Children [
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

fn actor_mode_pill_scene(kind: ActorKind, label: &'static str) -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            height: px(22),
            display: Display::Flex,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        ComposerTabVisual::ActorMode(kind)
        BackgroundColor({Color::NONE})
        BorderColor::all(colors::PANEL_BORDER)
        EntityCursor::System(SystemCursorIcon::Pointer)
        on(on_actor_mode_press)
        Children [
            Text(label)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.0),
            }
            TextColor({colors::TEXT_PRIMARY})
            Pickable::IGNORE
        ]
    }
}

/// Right-pane header mode switcher (`Layers` | `Compose`).
pub fn char_right_mode_tabs_scene() -> impl Scene {
    bsn! {
        Node {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: px(3),
            flex_shrink: 0.0,
        }
        Children [
            Node {
                padding: UiRect::axes(px(7), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            ComposerTabVisual::RightMode(CharRightMode::Layers)
            BackgroundColor({colors::TAB_ACTIVE_BG})
            BorderColor::all(colors::TAB_ACTIVE_BORDER)
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_right_mode_press)
            Children [
                Text("Layers")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
            --
            Node {
                padding: UiRect::axes(px(7), px(2)),
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            ComposerTabVisual::RightMode(CharRightMode::Composer)
            BackgroundColor({Color::NONE})
            BorderColor::all(Color::NONE)
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(on_right_mode_press)
            Children [
                Text("Compose")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.5),
                }
                TextColor({colors::TEXT_PRIMARY})
                Pickable::IGNORE
            ]
        ]
    }
}

/// Scrollable Character & Expression Composer body mounted inside the Characters right pane.
pub fn char_composer_panel_scene() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            flex_grow: 1.0,
            flex_basis: px(0),
            min_height: px(0),
            display: Display::None,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Stretch,
            overflow: Overflow::clip(),
        }
        ComposerConditionalSection::ComposerRoot
        Children [
            // Actor Mode selector bar: Layered 2D | Video | 3D glTF
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(px(8), px(6)),
                row_gap: px(4),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::PANEL_HEADER_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Text("ACTOR MODE")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(9.5),
                }
                TextColor({colors::TEXT_MUTED})
                --
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    column_gap: px(4),
                }
                Children [
                    @{actor_mode_pill_scene(ActorKind::Layered2d, "Layered 2D")}
                    --
                    @{actor_mode_pill_scene(ActorKind::Video, "Video")}
                    --
                    @{actor_mode_pill_scene(ActorKind::Gltf, "3D glTF")}
                ]
            ]
            --
            // Sub-tab bar: Tab 1 (Slots & Parts / Model & Cam) | Tab 2 (Expressions / Poses / Morph Poses) | Motions
            Node {
                width: percent(100),
                flex_shrink: 0.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                padding: UiRect::axes(px(8), px(6)),
                column_gap: px(4),
                border: UiRect::bottom(px(1)),
            }
            BackgroundColor({colors::TOOLBAR_BG})
            BorderColor::all(colors::PANEL_BORDER)
            Children [
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    height: px(24),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ComposerConditionalSection::Tab1Btn
                ComposerTabVisual::ComposerTab(CharComposerTab::Parts)
                BackgroundColor({colors::TAB_ACTIVE_BG})
                BorderColor::all(colors::TAB_ACTIVE_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_composer_tab_press)
                Children [
                    Text("Slots & Parts")
                    ComposerDynamicLabel::Tab1Label
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
                --
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    height: px(24),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ComposerTabVisual::ComposerTab(CharComposerTab::Expressions)
                BackgroundColor({Color::NONE})
                BorderColor::all(colors::PANEL_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_composer_tab_press)
                Children [
                    Text("Expressions")
                    ComposerDynamicLabel::Tab2Label
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
                --
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    height: px(24),
                    display: Display::Flex,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                ComposerTabVisual::ComposerTab(CharComposerTab::Motions)
                BackgroundColor({Color::NONE})
                BorderColor::all(colors::PANEL_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_composer_tab_press)
                Children [
                    Text("Motions")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            ]
            --
            // Scrollable composer body
            Node {
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                padding: UiRect::all(px(8)),
            }
            CharComposerScrollArea
            ScrollPosition::default()
            Pickable::default()
            Children [
                Node {
                    width: percent(100),
                    flex_shrink: 0.0,
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    row_gap: px(10),
                }
                CharComposerScrollContent
                Children [
                    // ---------------------------------------------------------
                    // TAB 1: Slots & Parts
                    // ---------------------------------------------------------
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(10),
                    }
                    ComposerConditionalSection::PartsPane
                    Children [
                        // Slots section
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(5),
                        }
                        Children [
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::SpaceBetween,
                            }
                            Children [
                                Text("SLOTS")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({colors::TEXT_MUTED})
                                --
                                @PetalsToolButton {
                                    @caption: bsn! { @petals_caption("Bulk Clear Slots") },
                                    @variant: PetalsButtonVariant::Plain,
                                }
                                Tooltip("Generate clear/<slot> expressions for all declared slots")
                                on(on_bulk_clear_slots_clicked)
                            ]
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: px(4),
                                row_gap: px(4),
                            }
                            ComposerDynamicContainer::SlotsList
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Children [
                                @{compact_input_scene(ComposerInputKind::SlotName, None)}
                                --
                                @PetalsButton {
                                    @caption: bsn! { @petals_caption("+ Slot") },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                on(on_add_slot_clicked)
                            ]
                        ]
                        --
                        // Add / Edit Part card
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            padding: UiRect::all(px(8)),
                            row_gap: px(6),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(5)),
                        }
                        BackgroundColor({colors::TOOLBAR_BG})
                        BorderColor::all(colors::PANEL_BORDER)
                        Children [
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::SpaceBetween,
                            }
                            Children [
                                Text("ADD / EDIT PART")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::BOLD),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({colors::TEXT_MUTED})
                                --
                                Node {
                                    display: Display::None,
                                    flex_direction: FlexDirection::Row,
                                    align_items: AlignItems::Center,
                                    column_gap: px(4),
                                }
                                ComposerConditionalSection::PartEditActionsRow
                                Children [
                                    @PetalsToolButton {
                                        @caption: bsn! { @petals_caption("Rename") },
                                        @variant: PetalsButtonVariant::Normal,
                                    }
                                    Tooltip("Rename selected part to current Part ID and update expressions")
                                    on(on_rename_part_clicked)
                                    --
                                    @PetalsToolButton {
                                        @caption: bsn! { @petals_caption("Dup") },
                                        @variant: PetalsButtonVariant::Normal,
                                    }
                                    Tooltip("Duplicate currently selected part")
                                    on(on_duplicate_editing_part_clicked)
                                ]
                            ]
                            --
                            // Part ID
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                            }
                            Children [
                                Node { width: px(54), flex_shrink: 0.0 }
                                Children [
                                    Text("Part ID")
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                                        font_size: FontSize::Px(10.5),
                                    }
                                    TextColor({colors::TEXT_MUTED})
                                ]
                                --
                                @{compact_input_scene(ComposerInputKind::PartId, None)}
                            ]
                            --
                            // Texture vs Path toggle + input
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                            }
                            Children [
                                Node {
                                    width: px(54),
                                    height: px(22),
                                    flex_shrink: 0.0,
                                    display: Display::Flex,
                                    justify_content: JustifyContent::Center,
                                    align_items: AlignItems::Center,
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                                BorderColor::all(colors::PANEL_BORDER)
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                Tooltip("Toggle between Texture Catalog ID and Direct Relative Path")
                                on(on_toggle_part_source_mode_press)
                                Children [
                                    Text("Texture")
                                    ComposerDynamicLabel::PartSource
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::BOLD),
                                        font_size: FontSize::Px(10.0),
                                    }
                                    TextColor({colors::TEXT_PRIMARY})
                                    Pickable::IGNORE
                                ]
                                --
                                @{compact_input_scene(ComposerInputKind::PartTexture, None)}
                            ]
                            --
                            // Quick texture picker chips + bulk add (shown in Texture mode)
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                                row_gap: px(4),
                            }
                            ComposerConditionalSection::PartTexQuickRow
                            Children [
                                Node {
                                    width: percent(100),
                                    display: Display::Flex,
                                    flex_direction: FlexDirection::Row,
                                    flex_wrap: FlexWrap::Wrap,
                                    column_gap: px(3),
                                    row_gap: px(3),
                                }
                                ComposerDynamicContainer::PartTexQuickList
                                --
                                Node {
                                    width: percent(100),
                                    display: Display::Flex,
                                    flex_direction: FlexDirection::Row,
                                    justify_content: JustifyContent::FlexEnd,
                                }
                                Children [
                                    @PetalsToolButton {
                                        @caption: bsn! { @petals_caption("+ Bulk Add Matching Textures") },
                                        @variant: PetalsButtonVariant::Plain,
                                    }
                                    Tooltip("Add up to 24 textures matching current filter as parts in selected slot")
                                    on(on_bulk_add_matching_textures_clicked)
                                ]
                            ]
                            --
                            // Slot picker pills
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: px(4),
                                row_gap: px(4),
                            }
                            ComposerDynamicContainer::PartSlotList
                            --
                            // Offset X / Y / Layer Z
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Children [
                                @{mini_label("X")}
                                --
                                @{compact_input_scene(ComposerInputKind::PartOffsetX, None)}
                                --
                                @{mini_label("Y")}
                                --
                                @{compact_input_scene(ComposerInputKind::PartOffsetY, None)}
                                --
                                @{mini_label("Z")}
                                --
                                @{compact_input_scene(ComposerInputKind::PartLayer, Some(44.0))}
                            ]
                            --
                            // Color RGBA (0..255)
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(3),
                            }
                            Children [
                                @{mini_label("RGBA")}
                                --
                                @{compact_input_scene(ComposerInputKind::PartColorR, None)}
                                --
                                @{compact_input_scene(ComposerInputKind::PartColorG, None)}
                                --
                                @{compact_input_scene(ComposerInputKind::PartColorB, None)}
                                --
                                @{compact_input_scene(ComposerInputKind::PartColorA, None)}
                            ]
                            --
                            // Rect toggle + x, y, w, h
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Children [
                                Node {
                                    height: px(22),
                                    padding: UiRect::horizontal(px(7)),
                                    display: Display::Flex,
                                    align_items: AlignItems::Center,
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                                BorderColor::all(colors::PANEL_BORDER)
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                Tooltip("Toggle optional atlas crop rect [x, y, w, h]")
                                on(on_toggle_part_rect_press)
                                Children [
                                    Text("Rect: Off")
                                    ComposerDynamicLabel::PartRectToggle
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                                        font_size: FontSize::Px(10.0),
                                    }
                                    TextColor({colors::TEXT_PRIMARY})
                                    Pickable::IGNORE
                                ]
                                --
                                Node {
                                    flex_grow: 1.0,
                                    flex_basis: px(0),
                                    min_width: px(0),
                                    display: Display::None,
                                    flex_direction: FlexDirection::Row,
                                    align_items: AlignItems::Center,
                                    column_gap: px(3),
                                }
                                ComposerConditionalSection::PartRectRow
                                Children [
                                    @{compact_input_scene(ComposerInputKind::PartRectX, None)}
                                    --
                                    @{compact_input_scene(ComposerInputKind::PartRectY, None)}
                                    --
                                    @{compact_input_scene(ComposerInputKind::PartRectW, None)}
                                    --
                                    @{compact_input_scene(ComposerInputKind::PartRectH, None)}
                                ]
                            ]
                            --
                            // Mask editor (Off / Write / Read + ref, visible, coverage)
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Column,
                                row_gap: px(4),
                            }
                            Children [
                                Node {
                                    width: percent(100),
                                    display: Display::Flex,
                                    flex_direction: FlexDirection::Row,
                                    align_items: AlignItems::Center,
                                    flex_wrap: FlexWrap::Wrap,
                                    column_gap: px(4),
                                    row_gap: px(4),
                                }
                                Children [
                                    Node {
                                        height: px(22),
                                        padding: UiRect::horizontal(px(7)),
                                        display: Display::Flex,
                                        align_items: AlignItems::Center,
                                        border: UiRect::all(px(1)),
                                        border_radius: BorderRadius::all(px(4)),
                                    }
                                    BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                                    BorderColor::all(colors::PANEL_BORDER)
                                    EntityCursor::System(SystemCursorIcon::Pointer)
                                    Tooltip("Cycle stencil/alpha mask mode: Off / Write / Read")
                                    on(on_cycle_part_mask_mode_press)
                                    Children [
                                        Text("Mask: Off")
                                        ComposerDynamicLabel::PartMaskKind
                                        TextFont {
                                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                                            font_size: FontSize::Px(10.0),
                                        }
                                        TextColor({colors::TEXT_PRIMARY})
                                        Pickable::IGNORE
                                    ]
                                    --
                                    Node {
                                        display: Display::None,
                                        flex_direction: FlexDirection::Row,
                                        align_items: AlignItems::Center,
                                        flex_wrap: FlexWrap::Wrap,
                                        column_gap: px(4),
                                        row_gap: px(4),
                                    }
                                    ComposerConditionalSection::PartMaskFieldsRow
                                    Children [
                                        @{mini_label("ref")}
                                        --
                                        @{compact_input_scene(ComposerInputKind::PartMaskRef, Some(36.0))}
                                        --
                                        Node {
                                            height: px(22),
                                            padding: UiRect::horizontal(px(6)),
                                            display: Display::Flex,
                                            align_items: AlignItems::Center,
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(4)),
                                        }
                                        BackgroundColor({colors::PANEL_BG})
                                        BorderColor::all(colors::PANEL_BORDER)
                                        EntityCursor::System(SystemCursorIcon::Pointer)
                                        Tooltip("Toggle mask writer color visibility (Default / Hidden / Visible)")
                                        on(on_cycle_part_mask_visible_press)
                                        Children [
                                            Text("Vis: Default")
                                            ComposerDynamicLabel::PartMaskVisible
                                            TextFont {
                                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                                font_size: FontSize::Px(9.5),
                                            }
                                            TextColor({colors::TEXT_PRIMARY})
                                            Pickable::IGNORE
                                        ]
                                        --
                                        Node {
                                            height: px(22),
                                            padding: UiRect::horizontal(px(6)),
                                            display: Display::Flex,
                                            align_items: AlignItems::Center,
                                            border: UiRect::all(px(1)),
                                            border_radius: BorderRadius::all(px(4)),
                                        }
                                        BackgroundColor({colors::PANEL_BG})
                                        BorderColor::all(colors::PANEL_BORDER)
                                        EntityCursor::System(SystemCursorIcon::Pointer)
                                        Tooltip("Cycle mask coverage: Default (Stencil) / Stencil / Alpha")
                                        on(on_cycle_part_mask_coverage_press)
                                        Children [
                                            Text("Cov: Stencil")
                                            ComposerDynamicLabel::PartMaskCoverage
                                            TextFont {
                                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                                font_size: FontSize::Px(9.5),
                                            }
                                            TextColor({colors::TEXT_PRIMARY})
                                            Pickable::IGNORE
                                        ]
                                    ]
                                ]
                            ]
                            --
                            // Blend + Save Part
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                justify_content: JustifyContent::SpaceBetween,
                                column_gap: px(6),
                            }
                            Children [
                                Node {
                                    height: px(24),
                                    padding: UiRect::horizontal(px(8)),
                                    display: Display::Flex,
                                    align_items: AlignItems::Center,
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                                BorderColor::all(colors::PANEL_BORDER)
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                on(on_toggle_part_blend_press)
                                Children [
                                    Text("Blend: Normal")
                                    ComposerDynamicLabel::PartBlend
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                                        font_size: FontSize::Px(10.5),
                                    }
                                    TextColor({colors::TEXT_PRIMARY})
                                    Pickable::IGNORE
                                ]
                                --
                                @PetalsButton {
                                    @caption: bsn! { @petals_caption("Save Part") },
                                    @variant: PetalsButtonVariant::Primary,
                                }
                                on(on_upsert_part_clicked)
                            ]
                        ]
                        --
                        // Parts search & slot filter bar
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(5),
                        }
                        Children [
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(5),
                            }
                            Children [
                                @{icons::icon(Icon::Search, 11.5, colors::TEXT_MUTED)}
                                --
                                @{compact_input_scene(ComposerInputKind::PartsSearch, None)}
                            ]
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: px(3),
                                row_gap: px(3),
                            }
                            ComposerDynamicContainer::PartsSlotFilterList
                        ]
                        --
                        // Existing parts list
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(4),
                        }
                        ComposerDynamicContainer::PartsList
                    ]
                    --
                    // ---------------------------------------------------------
                    // TAB 2: Expressions Composer
                    // ---------------------------------------------------------
                    Node {
                        width: percent(100),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(8),
                    }
                    ComposerConditionalSection::ExprsPane
                    Children [
                        // Add expression row
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        Children [
                            @{compact_input_scene(ComposerInputKind::ExprName, None)}
                            --
                            @PetalsButton {
                                @caption: bsn! { @petals_caption("+ Expression") },
                                @variant: PetalsButtonVariant::Primary,
                            }
                            on(on_add_expr_clicked)
                        ]
                        --
                        // Bulk authoring buttons: Bulk Clear Slots | Save Stack as Expression
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                            row_gap: px(4),
                        }
                        Children [
                            @PetalsToolButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Sparkles, 11.5)}
                                    --
                                    Node { margin: UiRect::left(px(4)) }
                                    @petals_caption("Bulk Clear Slots")
                                },
                                @variant: PetalsButtonVariant::Normal,
                            }
                            Tooltip("Generate clear/<slot> expressions for all declared slots")
                            on(on_bulk_clear_slots_clicked)
                            --
                            @PetalsToolButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Save, 11.5)}
                                    --
                                    Node { margin: UiRect::left(px(4)) }
                                    @petals_caption("Save Stack as Expression")
                                },
                                @variant: PetalsButtonVariant::Normal,
                            }
                            Tooltip("Create a new expression from the Active Pose Stack")
                            on(on_save_stack_as_expr_composer_clicked)
                        ]
                        --
                        // Search expressions input
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                        }
                        Children [
                            @{icons::icon(Icon::Search, 11.5, colors::TEXT_MUTED)}
                            --
                            @{compact_input_scene(ComposerInputKind::ExprsSearch, None)}
                        ]
                        --
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: px(4),
                            row_gap: px(4),
                        }
                        ComposerDynamicContainer::ExprsList
                        --
                        // Selected expression static rename/dup + members search bar
                        Node {
                            width: percent(100),
                            display: Display::None,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(6),
                        }
                        ComposerConditionalSection::ExprSelectedControls
                        Children [
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Children [
                                @{compact_input_scene(ComposerInputKind::ExprRename, None)}
                                --
                                @PetalsToolButton {
                                    @caption: bsn! { @petals_caption("Rename") },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                Tooltip("Rename selected expression and update all references")
                                on(on_rename_expr_clicked)
                                --
                                @PetalsToolButton {
                                    @caption: bsn! { @petals_caption("Dup") },
                                    @variant: PetalsButtonVariant::Normal,
                                }
                                Tooltip("Duplicate selected expression")
                                on(on_duplicate_expr_clicked)
                            ]
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(5),
                            }
                            Children [
                                @{mini_label("Filter")}
                                --
                                @{compact_input_scene(ComposerInputKind::ExprMembersSearch, None)}
                            ]
                        ]
                        --
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(8),
                        }
                        ComposerDynamicContainer::ExprDetailBody
                    ]
                    --
                    @{gltf_model_pane_scene()}
                    --
                    @{gltf_poses_pane_scene()}
                    --
                    @{video_poses_pane_scene()}
                    --
                    @{motions_pane_scene()}
                ]
            ]
        ]
    }
}
