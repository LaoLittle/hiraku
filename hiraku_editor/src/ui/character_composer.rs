//! Visual **Character & Expression Composer** panel embedded inside the **Characters** workspace tab.
//!
//! Lets authors create characters from scratch, manage slots, attach & position layered parts
//! (texture, slot, X/Y offset, layer z-order, blend mode), and compose named expressions / `basis`
//! purely via GUI with instant `.char.hson` persistence and live standing-art canvas preview.

use bevy::{
    ecs::system::SystemParam,
    feathers::{
        constants::{fonts, size},
        controls::{
            ButtonVariant, FeathersButton, FeathersTextInput, FeathersTextInputContainer,
            FeathersToolButton,
        },
        display::caption,
        font_styles::InheritableFont,
    },
    input::mouse::{MouseScrollUnit, MouseWheel},
    picking::{cursor::EntityCursor, hover::HoverMap},
    prelude::*,
    text::{EditableText, FontSourceTemplate, TextEdit, TextEditChange},
    ui_widgets::Activate,
    window::{RequestRedraw, SystemCursorIcon},
};

use crate::icons::{self, Icon};
use crate::layout::{Tooltip, WorkbenchWorkspaceTab};
use crate::model::{
    EditorProject,
    character_doc::{CharacterDocument, CharacterExpressionDoc, PartBlendMode},
};
use crate::theme::colors;
use crate::ui::character_preview::{CharLayersScrollArea, CharacterPreviewState};
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CharRightMode {
    #[default]
    Layers,
    Composer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CharComposerTab {
    #[default]
    Parts,
    Expressions,
}

#[derive(Resource)]
pub struct CharacterComposerState {
    pub right_mode: CharRightMode,
    pub composer_tab: CharComposerTab,
    pub new_char_open: bool,
    pub new_char_name: String,
    pub pending_seed_new_char: bool,

    pub loaded_char_id: Option<String>,
    pub loaded_char_rel: Option<String>,
    pub doc: Option<CharacterDocument>,

    pub new_slot_name: String,
    pub pending_seed_slot: bool,

    pub part_id: String,
    pub part_texture: String,
    pub part_slot: String,
    pub part_offset_x: String,
    pub part_offset_y: String,
    pub part_layer: String,
    pub part_blend: PartBlendMode,
    pub pending_seed_part: bool,

    pub new_expr_name: String,
    pub pending_seed_expr: bool,
    pub selected_expr: Option<String>,

    pub ui_dirty: bool,
    pub last_project_rev: u64,
}

impl Default for CharacterComposerState {
    fn default() -> Self {
        Self {
            right_mode: CharRightMode::Layers,
            composer_tab: CharComposerTab::Parts,
            new_char_open: false,
            new_char_name: String::new(),
            pending_seed_new_char: false,
            loaded_char_id: None,
            loaded_char_rel: None,
            doc: None,
            new_slot_name: String::new(),
            pending_seed_slot: false,
            part_id: String::new(),
            part_texture: String::new(),
            part_slot: "body".to_string(),
            part_offset_x: "0".to_string(),
            part_offset_y: "0".to_string(),
            part_layer: "0".to_string(),
            part_blend: PartBlendMode::Normal,
            pending_seed_part: false,
            new_expr_name: String::new(),
            pending_seed_expr: false,
            selected_expr: None,
            ui_dirty: true,
            last_project_rev: u64::MAX,
        }
    }
}

impl CharacterComposerState {
    fn load_for_character(&mut self, project: &EditorProject, char_id: &str) {
        if let Some(rel) = CharacterDocument::find_character_file(&project.root, char_id)
            && let Ok(text) = std::fs::read_to_string(project.root.join(&rel))
            && let Ok(doc) = CharacterDocument::parse(&text)
        {
            let first_slot = doc
                .slots
                .first()
                .cloned()
                .unwrap_or_else(|| "body".to_string());
            let first_expr = doc.expressions.keys().next().cloned();
            self.loaded_char_id = Some(char_id.to_string());
            self.loaded_char_rel = Some(rel);
            self.part_slot = first_slot;
            self.selected_expr = first_expr;
            self.doc = Some(doc);
            self.ui_dirty = true;
            return;
        }
        self.loaded_char_id = Some(char_id.to_string());
        self.loaded_char_rel = None;
        self.doc = None;
        self.selected_expr = None;
        self.ui_dirty = true;
    }

    fn save_and_refresh(
        &mut self,
        project: &mut EditorProject,
        preview: &mut CharacterPreviewState,
        log_msg: impl Into<String>,
    ) {
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        match doc.save_to_project(&project.root, self.loaded_char_rel.as_deref()) {
            Ok(rel) => {
                self.loaded_char_rel = Some(rel);
                self.loaded_char_id = Some(doc.name.clone());
                project.refresh_assets();
                preview.invalidate_catalog();
                project.log_info(log_msg);
                self.ui_dirty = true;
            }
            Err(err) => {
                project.log_error(format!("Character save failed: {err}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
struct CharNewBarRoot;

#[derive(Component, Default, Clone, Copy)]
struct CharNewNameInput;

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct CharRightModeTab(CharRightMode);

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct CharComposerTabBtn(CharComposerTab);

#[derive(Component, Default, Clone, Copy)]
struct CharComposerRoot;

#[derive(Component, Default, Clone, Copy)]
struct CharComposerScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CharComposerScrollContent;

#[derive(Component, Default, Clone, Copy)]
struct CharComposerPartsPane;

#[derive(Component, Default, Clone, Copy)]
struct CharComposerExprsPane;

#[derive(Component, Default, Clone, Copy)]
struct CharSlotsList;

#[derive(Component, Default, Clone, Copy)]
struct CharSlotInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPartIdInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPartTexInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPartTexQuickList;

#[derive(Component, Default, Clone, Copy)]
struct CharPartSlotList;

#[derive(Component, Default, Clone, Copy)]
struct CharPartXInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPartYInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPartLayerInput;

#[derive(Component, Default, Clone, Copy)]
struct CharPartBlendBtn;

#[derive(Component, Default, Clone, Copy)]
struct CharPartBlendLabel;

#[derive(Component, Default, Clone, Copy)]
struct CharPartsList;

#[derive(Component, Default, Clone, Copy)]
struct CharExprNameInput;

#[derive(Component, Default, Clone, Copy)]
struct CharExprsList;

#[derive(Component, Default, Clone, Copy)]
struct CharExprDetailBody;

#[derive(Component, Clone, Default)]
struct RemoveSlotAction(String);

#[derive(Component, Clone, Default)]
struct PickPartSlotAction(String);

#[derive(Component, Clone, Default)]
struct PickPartTexAction(String);

#[derive(Component, Clone, Default)]
struct SelectPartForEditAction(String);

#[derive(Component, Clone, Default)]
struct DeletePartAction(String);

#[derive(Component, Clone, Default)]
struct SelectExprAction(String);

#[derive(Component, Clone, Default)]
struct DeleteExprAction(String);

#[derive(Component, Clone, Default)]
struct ToggleExprBasisAction(String);

#[derive(Component, Clone, Default)]
struct SetExprClearSlotAction {
    expr: String,
    slot: Option<String>,
}

#[derive(Component, Clone, Default)]
struct ToggleExprPartAction {
    expr: String,
    part: String,
}

#[derive(Component, Clone, Default)]
struct ToggleExprNestedAction {
    expr: String,
    nested: String,
}

pub fn register_character_composer(app: &mut App) {
    app.init_resource::<CharacterComposerState>().add_systems(
        Update,
        (
            handle_composer_scroll,
            sync_character_composer_doc,
            seed_composer_inputs,
            rebuild_character_composer_ui,
        )
            .chain(),
    );
}

// ---------------------------------------------------------------------------
// Scene Builders (mounted inside `character_preview::characters_workspace_scene`)
// ---------------------------------------------------------------------------

/// Compact `+ New` button placed beside `+ Import` in the Characters left pane header.
pub fn char_new_button_scene() -> impl Scene {
    bsn! {
        @FeathersToolButton {
            @caption: bsn_list! {
                @{icons::button_icon(Icon::FilePlus, 12.5)}
                --
                Node { margin: UiRect::left(px(4)) }
                @caption("New")
            },
            @variant: ButtonVariant::Normal,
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
        CharNewBarRoot
        BackgroundColor({colors::TOOLBAR_BG})
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            Text("New Character ID")
            TextFont {
                font: FontSourceTemplate::Handle(fonts::BOLD),
                font_size: FontSize::Px(10.5),
            }
            TextColor({colors::TEXT_MUTED})
            --
            Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4),
            }
            Children [
                @FeathersTextInputContainer
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(25),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    @FeathersTextInput
                    CharNewNameInput
                    InheritableFont {
                        font: fonts::MONO,
                        font_size: size::COMPACT_FONT,
                    }
                    on(on_new_char_name_changed)
                ]
                --
                @FeathersButton {
                    @caption: bsn! { @caption("Create") },
                    @variant: ButtonVariant::Primary,
                }
                on(on_create_char_clicked)
            ]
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
            CharRightModeTab(CharRightMode::Layers)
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
            CharRightModeTab(CharRightMode::Composer)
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
        CharComposerRoot
        Children [
            // Sub-tab bar: Parts | Expressions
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
                CharComposerTabBtn(CharComposerTab::Parts)
                BackgroundColor({colors::TAB_ACTIVE_BG})
                BorderColor::all(colors::TAB_ACTIVE_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_composer_tab_press)
                Children [
                    Text("Slots & Parts")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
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
                CharComposerTabBtn(CharComposerTab::Expressions)
                BackgroundColor({Color::NONE})
                BorderColor::all(colors::PANEL_BORDER)
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_composer_tab_press)
                Children [
                    Text("Expressions")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.0),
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
                    CharComposerPartsPane
                    Children [
                        // Slots section
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(5),
                        }
                        Children [
                            Text("SLOTS")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_MUTED})
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: px(4),
                                row_gap: px(4),
                            }
                            CharSlotsList
                            --
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Children [
                                @FeathersTextInputContainer
                                Node {
                                    flex_grow: 1.0,
                                    flex_basis: px(0),
                                    min_width: px(0),
                                    min_height: px(24),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BorderColor::all(colors::PANEL_BORDER)
                                Children [
                                    @FeathersTextInput
                                    CharSlotInput
                                    InheritableFont {
                                        font: fonts::MONO,
                                        font_size: size::COMPACT_FONT,
                                    }
                                    on(on_slot_name_changed)
                                ]
                                --
                                @FeathersButton {
                                    @caption: bsn! { @caption("+ Slot") },
                                    @variant: ButtonVariant::Normal,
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
                            Text("ADD / EDIT PART")
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_MUTED})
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
                                Node { width: px(52), flex_shrink: 0.0 }
                                Children [
                                    Text("Part ID")
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                                        font_size: FontSize::Px(10.5),
                                    }
                                    TextColor({colors::TEXT_MUTED})
                                ]
                                --
                                @FeathersTextInputContainer
                                Node {
                                    flex_grow: 1.0,
                                    flex_basis: px(0),
                                    min_width: px(0),
                                    min_height: px(24),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BorderColor::all(colors::PANEL_BORDER)
                                Children [
                                    @FeathersTextInput
                                    CharPartIdInput
                                    InheritableFont {
                                        font: fonts::MONO,
                                        font_size: size::COMPACT_FONT,
                                    }
                                    on(on_part_id_changed)
                                ]
                            ]
                            --
                            // Texture ID
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(6),
                            }
                            Children [
                                Node { width: px(52), flex_shrink: 0.0 }
                                Children [
                                    Text("Texture")
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                                        font_size: FontSize::Px(10.5),
                                    }
                                    TextColor({colors::TEXT_MUTED})
                                ]
                                --
                                @FeathersTextInputContainer
                                Node {
                                    flex_grow: 1.0,
                                    flex_basis: px(0),
                                    min_width: px(0),
                                    min_height: px(24),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BorderColor::all(colors::PANEL_BORDER)
                                Children [
                                    @FeathersTextInput
                                    CharPartTexInput
                                    InheritableFont {
                                        font: fonts::MONO,
                                        font_size: size::COMPACT_FONT,
                                    }
                                    on(on_part_tex_changed)
                                ]
                            ]
                            --
                            // Quick texture picker chips
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                flex_wrap: FlexWrap::Wrap,
                                column_gap: px(3),
                                row_gap: px(3),
                            }
                            CharPartTexQuickList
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
                            CharPartSlotList
                            --
                            // Offset X / Y / Layer / Blend
                            Node {
                                width: percent(100),
                                display: Display::Flex,
                                flex_direction: FlexDirection::Row,
                                align_items: AlignItems::Center,
                                column_gap: px(4),
                            }
                            Children [
                                Text("X")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                                --
                                @FeathersTextInputContainer
                                Node {
                                    flex_grow: 1.0,
                                    flex_basis: px(0),
                                    min_width: px(0),
                                    min_height: px(24),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BorderColor::all(colors::PANEL_BORDER)
                                Children [
                                    @FeathersTextInput
                                    CharPartXInput
                                    InheritableFont {
                                        font: fonts::MONO,
                                        font_size: size::COMPACT_FONT,
                                    }
                                    on(on_part_x_changed)
                                ]
                                --
                                Text("Y")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                                --
                                @FeathersTextInputContainer
                                Node {
                                    flex_grow: 1.0,
                                    flex_basis: px(0),
                                    min_width: px(0),
                                    min_height: px(24),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BorderColor::all(colors::PANEL_BORDER)
                                Children [
                                    @FeathersTextInput
                                    CharPartYInput
                                    InheritableFont {
                                        font: fonts::MONO,
                                        font_size: size::COMPACT_FONT,
                                    }
                                    on(on_part_y_changed)
                                ]
                                --
                                Text("Z")
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.5),
                                }
                                TextColor({colors::TEXT_MUTED})
                                --
                                @FeathersTextInputContainer
                                Node {
                                    width: px(44),
                                    flex_shrink: 0.0,
                                    min_height: px(24),
                                    border: UiRect::all(px(1)),
                                    border_radius: BorderRadius::all(px(4)),
                                }
                                BorderColor::all(colors::PANEL_BORDER)
                                Children [
                                    @FeathersTextInput
                                    CharPartLayerInput
                                    InheritableFont {
                                        font: fonts::MONO,
                                        font_size: size::COMPACT_FONT,
                                    }
                                    on(on_part_layer_changed)
                                ]
                            ]
                            --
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
                                CharPartBlendBtn
                                BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.55)})
                                BorderColor::all(colors::PANEL_BORDER)
                                EntityCursor::System(SystemCursorIcon::Pointer)
                                on(on_toggle_part_blend_press)
                                Children [
                                    Text("Blend: Normal")
                                    CharPartBlendLabel
                                    TextFont {
                                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                                        font_size: FontSize::Px(10.5),
                                    }
                                    TextColor({colors::TEXT_PRIMARY})
                                    Pickable::IGNORE
                                ]
                                --
                                @FeathersButton {
                                    @caption: bsn! { @caption("Save Part") },
                                    @variant: ButtonVariant::Primary,
                                }
                                on(on_upsert_part_clicked)
                            ]
                        ]
                        --
                        // Existing parts list
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(4),
                        }
                        CharPartsList
                    ]
                    --
                    // ---------------------------------------------------------
                    // TAB 2: Expressions Composer
                    // ---------------------------------------------------------
                    Node {
                        width: percent(100),
                        display: Display::None,
                        flex_direction: FlexDirection::Column,
                        row_gap: px(10),
                    }
                    CharComposerExprsPane
                    Children [
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(4),
                        }
                        Children [
                            @FeathersTextInputContainer
                            Node {
                                flex_grow: 1.0,
                                flex_basis: px(0),
                                min_width: px(0),
                                min_height: px(25),
                                border: UiRect::all(px(1)),
                                border_radius: BorderRadius::all(px(4)),
                            }
                            BorderColor::all(colors::PANEL_BORDER)
                            Children [
                                @FeathersTextInput
                                CharExprNameInput
                                InheritableFont {
                                    font: fonts::MONO,
                                    font_size: size::COMPACT_FONT,
                                }
                                on(on_expr_name_changed)
                            ]
                            --
                            @FeathersButton {
                                @caption: bsn! { @caption("+ Expression") },
                                @variant: ButtonVariant::Primary,
                            }
                            on(on_add_expr_clicked)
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
                        CharExprsList
                        --
                        Node {
                            width: percent(100),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(8),
                        }
                        CharExprDetailBody
                    ]
                ]
            ]
        ]
    }
}

// ---------------------------------------------------------------------------
// Observers
// ---------------------------------------------------------------------------

fn on_toggle_new_char_clicked(
    _: On<Activate>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    composer.new_char_open = !composer.new_char_open;
    if composer.new_char_open {
        composer.new_char_name.clear();
        composer.pending_seed_new_char = true;
    }
    composer.ui_dirty = true;
    redraw.write(RequestRedraw);
}

fn on_new_char_name_changed(
    _: On<TextEditChange>,
    q_input: Single<&EditableText, With<CharNewNameInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.new_char_name = q_input.value().to_string();
}

fn on_create_char_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let raw = composer.new_char_name.trim();
    let name = if raw.is_empty() {
        format!("character_{}", project.assets.engine_catalog.characters.len() + 1)
    } else {
        raw.to_string()
    };
    let doc = CharacterDocument::new_empty(name.clone());
    match doc.save_to_project(&project.root, None) {
        Ok(rel) => {
            composer.new_char_open = false;
            composer.new_char_name.clear();
            composer.loaded_char_id = Some(name.clone());
            composer.loaded_char_rel = Some(rel.clone());
            composer.doc = Some(doc);
            composer.right_mode = CharRightMode::Composer;
            composer.composer_tab = CharComposerTab::Parts;
            composer.part_id.clear();
            composer.part_texture.clear();
            composer.part_slot = "body".to_string();
            composer.part_offset_x = "0".to_string();
            composer.part_offset_y = "0".to_string();
            composer.part_layer = "0".to_string();
            composer.part_blend = PartBlendMode::Normal;
            composer.pending_seed_part = true;
            composer.selected_expr = None;
            composer.ui_dirty = true;

            project.refresh_assets();
            preview.selected_character = Some(name.clone());
            preview.selected_poses.clear();
            preview.invalidate_catalog();
            project.log_info(format!("Created character `{name}` ({rel})"));
            redraw.write(RequestRedraw);
        }
        Err(err) => {
            project.log_error(format!("Failed to create character: {err}"));
        }
    }
}

fn on_right_mode_press(
    mut press: On<PointerPress>,
    q_tabs: Query<&CharRightModeTab>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(tab) = q_tabs.get(press.event_target()) {
        composer.right_mode = tab.0;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_composer_tab_press(
    mut press: On<PointerPress>,
    q_tabs: Query<&CharComposerTabBtn>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(tab) = q_tabs.get(press.event_target()) {
        composer.composer_tab = tab.0;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_slot_name_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharSlotInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.new_slot_name = q.value().to_string();
}

fn on_add_slot_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let slot = composer.new_slot_name.trim().to_string();
    if slot.is_empty() {
        return;
    }
    let added = composer.doc.as_mut().is_some_and(|d| d.add_slot(&slot));
    if added {
        composer.new_slot_name.clear();
        composer.pending_seed_slot = true;
        composer.part_slot = slot.clone();
        composer.save_and_refresh(&mut project, &mut preview, format!("Added slot `{slot}`"));
    }
}

fn on_remove_slot_press(
    mut press: On<PointerPress>,
    q: Query<&RemoveSlotAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let slot = act.0.clone();
        if composer.doc.as_mut().is_some_and(|d| d.remove_slot(&slot)) {
            composer.save_and_refresh(&mut project, &mut preview, format!("Removed slot `{slot}`"));
        }
        press.propagate(false);
    }
}

fn on_part_id_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharPartIdInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.part_id = q.value().to_string();
}

fn on_part_tex_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharPartTexInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let next = q.value().to_string();
    if composer.part_texture != next {
        composer.part_texture = next;
        composer.ui_dirty = true;
    }
}

fn on_part_x_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharPartXInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.part_offset_x = q.value().to_string();
}

fn on_part_y_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharPartYInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.part_offset_y = q.value().to_string();
}

fn on_part_layer_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharPartLayerInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.part_layer = q.value().to_string();
}

fn on_pick_part_slot_press(
    mut press: On<PointerPress>,
    q: Query<&PickPartSlotAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.part_slot = act.0.clone();
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_pick_part_tex_press(
    mut press: On<PointerPress>,
    q: Query<&PickPartTexAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.part_texture = act.0.clone();
        if composer.part_id.trim().is_empty() {
            let tail = act.0.rsplit('/').next().unwrap_or(&act.0);
            composer.part_id = tail.to_string();
        }
        composer.pending_seed_part = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_toggle_part_blend_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_blend = composer.part_blend.toggle();
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_upsert_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let tex = composer.part_texture.trim().to_string();
    if tex.is_empty() {
        project.log_warn("Select or enter a texture ID for the part");
        return;
    }
    let part_id = {
        let raw = composer.part_id.trim();
        if raw.is_empty() {
            tex.rsplit('/').next().unwrap_or(&tex).to_string()
        } else {
            raw.to_string()
        }
    };
    let slot = {
        let s = composer.part_slot.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    let ox = composer.part_offset_x.trim().parse::<f32>().unwrap_or(0.0);
    let oy = composer.part_offset_y.trim().parse::<f32>().unwrap_or(0.0);
    let layer = composer.part_layer.trim().parse::<f32>().unwrap_or(0.0);
    let blend = composer.part_blend;

    if let Some(doc) = composer.doc.as_mut() {
        let mut part = doc.parts.get(&part_id).cloned().unwrap_or_default();
        part.texture = Some(tex);
        part.path = None;
        part.slot = slot;
        part.offset = [ox, oy];
        part.layer = layer;
        part.blend = blend;
        doc.upsert_part(part_id.clone(), part);

        // If this is the very first part and no Default expression exists yet, create one in basis
        // so the canvas shows the character right away.
        if doc.expressions.is_empty() {
            doc.upsert_expression(
                "Default".to_string(),
                CharacterExpressionDoc {
                    slot: None,
                    parts: vec![part_id.clone()],
                    expressions: Vec::new(),
                },
            );
            doc.toggle_basis_expression("Default");
            composer.selected_expr = Some("Default".to_string());
        }
        composer.part_id = part_id.clone();
        composer.pending_seed_part = true;
        composer.save_and_refresh(&mut project, &mut preview, format!("Saved part `{part_id}`"));
    }
}

fn on_select_part_for_edit_press(
    mut press: On<PointerPress>,
    q: Query<&SelectPartForEditAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target())
        && let Some(doc) = composer.doc.as_ref()
        && let Some(part) = doc.parts.get(&act.0).cloned()
    {
        composer.part_id = act.0.clone();
        composer.part_texture = part.texture.or(part.path).unwrap_or_default();
        composer.part_slot = part.slot.unwrap_or_default();
        composer.part_offset_x = format!("{}", part.offset[0]);
        composer.part_offset_y = format!("{}", part.offset[1]);
        composer.part_layer = format!("{}", part.layer);
        composer.part_blend = part.blend;
        composer.pending_seed_part = true;
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_delete_part_press(
    mut press: On<PointerPress>,
    q: Query<&DeletePartAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let id = act.0.clone();
        if composer.doc.as_mut().is_some_and(|d| d.remove_part(&id)) {
            composer.save_and_refresh(&mut project, &mut preview, format!("Removed part `{id}`"));
        }
        press.propagate(false);
    }
}

fn on_expr_name_changed(
    _: On<TextEditChange>,
    q: Single<&EditableText, With<CharExprNameInput>>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.new_expr_name = q.value().to_string();
}

fn on_add_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let name = composer.new_expr_name.trim().to_string();
    if name.is_empty() {
        return;
    }
    if let Some(doc) = composer.doc.as_mut() {
        if !doc.expressions.contains_key(&name) {
            doc.upsert_expression(name.clone(), CharacterExpressionDoc::default());
        }
        composer.selected_expr = Some(name.clone());
        composer.new_expr_name.clear();
        composer.pending_seed_expr = true;
        preview.selected_poses = vec![name.clone()];
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Created expression `{name}`"),
        );
    }
}

fn on_select_expr_press(
    mut press: On<PointerPress>,
    q: Query<&SelectExprAction>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.selected_expr = Some(act.0.clone());
        composer.ui_dirty = true;
        preview.selected_poses = vec![act.0.clone()];
        preview.mark_render_dirty();
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_delete_expr_press(
    mut press: On<PointerPress>,
    q: Query<&DeleteExprAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.remove_expression(&name))
        {
            if composer.selected_expr.as_deref() == Some(name.as_str()) {
                composer.selected_expr = composer
                    .doc
                    .as_ref()
                    .and_then(|d| d.expressions.keys().next().cloned());
            }
            preview.selected_poses.retain(|p| p != &name);
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Removed expression `{name}`"),
            );
        }
        press.propagate(false);
    }
}

fn on_toggle_expr_basis_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprBasisAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let name = act.0.clone();
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.toggle_basis_expression(&name))
        {
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated basis for `{name}`"),
            );
        }
        press.propagate(false);
    }
}

fn on_set_expr_clear_slot_press(
    mut press: On<PointerPress>,
    q: Query<&SetExprClearSlotAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let expr_name = act.expr.clone();
        let slot = act.slot.clone();
        if let Some(doc) = composer.doc.as_mut()
            && let Some(expr) = doc.expressions.get_mut(&expr_name)
        {
            expr.slot = slot;
            if expr.slot.is_some() {
                expr.parts.clear();
                expr.expressions.clear();
            }
            preview.selected_poses = vec![expr_name.clone()];
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated expression `{expr_name}`"),
            );
        }
        press.propagate(false);
    }
}

fn on_toggle_expr_part_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprPartAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let expr_name = act.expr.clone();
        let part_id = act.part.clone();
        if composer
            .doc
            .as_mut()
            .is_some_and(|d| d.toggle_part_in_expression(&expr_name, &part_id))
        {
            preview.selected_poses = vec![expr_name.clone()];
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated expression `{expr_name}`"),
            );
        }
        press.propagate(false);
    }
}

fn on_toggle_expr_nested_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprNestedAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let expr_name = act.expr.clone();
        let nested = act.nested.clone();
        if let Some(doc) = composer.doc.as_mut()
            && let Some(expr) = doc.expressions.get_mut(&expr_name)
        {
            if let Some(pos) = expr.expressions.iter().position(|e| e == &nested) {
                expr.expressions.remove(pos);
            } else {
                expr.slot = None;
                expr.expressions.push(nested);
            }
            preview.selected_poses = vec![expr_name.clone()];
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated expression `{expr_name}`"),
            );
        }
        press.propagate(false);
    }
}

// ---------------------------------------------------------------------------
// Systems
// ---------------------------------------------------------------------------

fn handle_composer_scroll(
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    composer: Res<CharacterComposerState>,
    hover_map: Res<HoverMap>,
    parents: Query<&ChildOf>,
    mut wheel: MessageReader<MouseWheel>,
    mut q_scroll: Query<(Entity, &ComputedNode, &mut ScrollPosition), With<CharComposerScrollArea>>,
    q_body: Query<&ComputedNode, (With<CharComposerScrollContent>, Without<CharComposerScrollArea>)>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let visible = *workspace_tab == WorkbenchWorkspaceTab::Characters
        || multi_window.is_detached(DetachablePanel::Characters);
    if !visible || composer.right_mode != CharRightMode::Composer {
        return;
    }
    let mut delta_y = 0.0f32;
    for ev in wheel.read() {
        delta_y += match ev.unit {
            MouseScrollUnit::Line => ev.y * 28.0,
            MouseScrollUnit::Pixel => ev.y,
        };
    }
    if delta_y.abs() < f32::EPSILON {
        return;
    }
    let Ok((scroll_ent, scroll_comp, mut scroll_pos)) = q_scroll.single_mut() else {
        return;
    };
    let hovered = hover_map.values().any(|map| {
        map.keys().any(|&e| {
            e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent)
        })
    });
    if hovered {
        let vp_h = (scroll_comp.size().y * scroll_comp.inverse_scale_factor() - 16.0).max(1.0);
        let content_h = q_body
            .single()
            .ok()
            .map(|b| b.size().y * b.inverse_scale_factor())
            .unwrap_or(0.0);
        let max_scroll = (content_h - vp_h).max(0.0);
        let next = (scroll_pos.y - delta_y).clamp(0.0, max_scroll);
        if (next - scroll_pos.y).abs() > 0.01 {
            scroll_pos.y = next;
            redraw.write(RequestRedraw);
        }
    }
}

fn sync_character_composer_doc(
    project: Res<EditorProject>,
    preview: Res<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if composer.last_project_rev != project.revision {
        composer.last_project_rev = project.revision;
        composer.ui_dirty = true;
    }
    if preview.selected_character != composer.loaded_char_id {
        if let Some(ref cid) = preview.selected_character {
            composer.load_for_character(&project, cid);
        } else {
            composer.loaded_char_id = None;
            composer.loaded_char_rel = None;
            composer.doc = None;
            composer.selected_expr = None;
            composer.ui_dirty = true;
        }
    }
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct ComposerInputQueries<'w, 's> {
    new_char: Query<'w, 's, &'static mut EditableText, With<CharNewNameInput>>,
    slot: Query<
        'w,
        's,
        &'static mut EditableText,
        (With<CharSlotInput>, Without<CharNewNameInput>),
    >,
    part_id: Query<
        'w,
        's,
        &'static mut EditableText,
        (
            With<CharPartIdInput>,
            Without<CharNewNameInput>,
            Without<CharSlotInput>,
        ),
    >,
    part_tex: Query<
        'w,
        's,
        &'static mut EditableText,
        (
            With<CharPartTexInput>,
            Without<CharNewNameInput>,
            Without<CharSlotInput>,
            Without<CharPartIdInput>,
        ),
    >,
    part_x: Query<
        'w,
        's,
        &'static mut EditableText,
        (
            With<CharPartXInput>,
            Without<CharNewNameInput>,
            Without<CharSlotInput>,
            Without<CharPartIdInput>,
            Without<CharPartTexInput>,
        ),
    >,
    part_y: Query<
        'w,
        's,
        &'static mut EditableText,
        (
            With<CharPartYInput>,
            Without<CharNewNameInput>,
            Without<CharSlotInput>,
            Without<CharPartIdInput>,
            Without<CharPartTexInput>,
            Without<CharPartXInput>,
        ),
    >,
    part_layer: Query<
        'w,
        's,
        &'static mut EditableText,
        (
            With<CharPartLayerInput>,
            Without<CharNewNameInput>,
            Without<CharSlotInput>,
            Without<CharPartIdInput>,
            Without<CharPartTexInput>,
            Without<CharPartXInput>,
            Without<CharPartYInput>,
        ),
    >,
    expr_name: Query<
        'w,
        's,
        &'static mut EditableText,
        (
            With<CharExprNameInput>,
            Without<CharNewNameInput>,
            Without<CharSlotInput>,
            Without<CharPartIdInput>,
            Without<CharPartTexInput>,
            Without<CharPartXInput>,
            Without<CharPartYInput>,
            Without<CharPartLayerInput>,
        ),
    >,
}

fn seed_composer_inputs(
    mut composer: ResMut<CharacterComposerState>,
    mut inputs: ComposerInputQueries,
) {
    let seed = |ed: &mut EditableText, val: &str| {
        ed.queue_edit(TextEdit::SelectAll);
        ed.queue_edit(TextEdit::Insert(val.to_string().into()));
    };
    if composer.pending_seed_new_char
        && let Ok(mut ed) = inputs.new_char.single_mut()
    {
        seed(&mut ed, &composer.new_char_name);
        composer.pending_seed_new_char = false;
    }
    if composer.pending_seed_slot
        && let Ok(mut ed) = inputs.slot.single_mut()
    {
        seed(&mut ed, &composer.new_slot_name);
        composer.pending_seed_slot = false;
    }
    if composer.pending_seed_part {
        if let Ok(mut ed) = inputs.part_id.single_mut() {
            seed(&mut ed, &composer.part_id);
        }
        if let Ok(mut ed) = inputs.part_tex.single_mut() {
            seed(&mut ed, &composer.part_texture);
        }
        if let Ok(mut ed) = inputs.part_x.single_mut() {
            seed(&mut ed, &composer.part_offset_x);
        }
        if let Ok(mut ed) = inputs.part_y.single_mut() {
            seed(&mut ed, &composer.part_offset_y);
        }
        if let Ok(mut ed) = inputs.part_layer.single_mut() {
            seed(&mut ed, &composer.part_layer);
        }
        composer.pending_seed_part = false;
    }
    if composer.pending_seed_expr
        && let Ok(mut ed) = inputs.expr_name.single_mut()
    {
        seed(&mut ed, &composer.new_expr_name);
        composer.pending_seed_expr = false;
    }
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct ComposerUiQueries<'w, 's> {
    new_bar: Query<'w, 's, &'static mut Node, With<CharNewBarRoot>>,
    layers_scroll: Query<
        'w,
        's,
        &'static mut Node,
        (With<CharLayersScrollArea>, Without<CharNewBarRoot>),
    >,
    composer_root: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<CharComposerRoot>,
            Without<CharNewBarRoot>,
            Without<CharLayersScrollArea>,
        ),
    >,
    parts_pane: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<CharComposerPartsPane>,
            Without<CharNewBarRoot>,
            Without<CharLayersScrollArea>,
            Without<CharComposerRoot>,
        ),
    >,
    exprs_pane: Query<
        'w,
        's,
        &'static mut Node,
        (
            With<CharComposerExprsPane>,
            Without<CharNewBarRoot>,
            Without<CharLayersScrollArea>,
            Without<CharComposerRoot>,
            Without<CharComposerPartsPane>,
        ),
    >,
    right_tabs: Query<
        'w,
        's,
        (
            &'static CharRightModeTab,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        Without<CharComposerTabBtn>,
    >,
    sub_tabs: Query<
        'w,
        's,
        (
            &'static CharComposerTabBtn,
            &'static mut BackgroundColor,
            &'static mut BorderColor,
        ),
        Without<CharRightModeTab>,
    >,
    blend_label: Query<'w, 's, &'static mut Text, With<CharPartBlendLabel>>,
    slots_list: Query<'w, 's, Entity, With<CharSlotsList>>,
    tex_quick: Query<'w, 's, Entity, With<CharPartTexQuickList>>,
    part_slot_list: Query<'w, 's, Entity, With<CharPartSlotList>>,
    parts_list: Query<'w, 's, Entity, With<CharPartsList>>,
    exprs_list: Query<'w, 's, Entity, With<CharExprsList>>,
    expr_detail: Query<'w, 's, Entity, With<CharExprDetailBody>>,
}

fn rebuild_character_composer_ui(
    project: Res<EditorProject>,
    mut composer: ResMut<CharacterComposerState>,
    mut ui: ComposerUiQueries,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    if !composer.ui_dirty {
        return;
    }
    composer.ui_dirty = false;
    redraw.write(RequestRedraw);

    if let Ok(mut n) = ui.new_bar.single_mut() {
        n.display = if composer.new_char_open {
            Display::Flex
        } else {
            Display::None
        };
    }

    let in_composer = composer.right_mode == CharRightMode::Composer;
    if let Ok(mut n) = ui.layers_scroll.single_mut() {
        n.display = if in_composer {
            Display::None
        } else {
            Display::Flex
        };
    }
    if let Ok(mut n) = ui.composer_root.single_mut() {
        n.display = if in_composer {
            Display::Flex
        } else {
            Display::None
        };
    }

    for (tab, mut bg, mut border) in &mut ui.right_tabs {
        let active = tab.0 == composer.right_mode;
        bg.0 = if active {
            colors::TAB_ACTIVE_BG
        } else {
            Color::NONE
        };
        *border = BorderColor::all(if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            Color::NONE
        });
    }
    for (tab, mut bg, mut border) in &mut ui.sub_tabs {
        let active = tab.0 == composer.composer_tab;
        bg.0 = if active {
            colors::TAB_ACTIVE_BG
        } else {
            Color::NONE
        };
        *border = BorderColor::all(if active {
            colors::TAB_ACTIVE_BORDER
        } else {
            colors::PANEL_BORDER
        });
    }

    if let Ok(mut n) = ui.parts_pane.single_mut() {
        n.display = if composer.composer_tab == CharComposerTab::Parts {
            Display::Flex
        } else {
            Display::None
        };
    }
    if let Ok(mut n) = ui.exprs_pane.single_mut() {
        n.display = if composer.composer_tab == CharComposerTab::Expressions {
            Display::Flex
        } else {
            Display::None
        };
    }

    if let Ok(mut lbl) = ui.blend_label.single_mut() {
        lbl.0 = format!("Blend: {}", composer.part_blend.label());
    }

    if !in_composer {
        return;
    }

    // Clear all dynamic containers
    for ent in ui
        .slots_list
        .iter()
        .chain(ui.tex_quick.iter())
        .chain(ui.part_slot_list.iter())
        .chain(ui.parts_list.iter())
        .chain(ui.exprs_list.iter())
        .chain(ui.expr_detail.iter())
    {
        commands.entity(ent).despawn_children();
    }

    let Some(doc) = composer.doc.as_ref() else {
        if let Ok(parts_ent) = ui.parts_list.single() {
            let msg = commands
                .spawn_scene(bsn! {
                    Text("Select or create a character to compose parts & expressions.")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(11.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(parts_ent).add_child(msg);
        }
        return;
    };

    // 1. Slots chips
    if let Ok(slots_ent) = ui.slots_list.single() {
        for slot in &doc.slots {
            let label = slot.clone();
            let remove_id = slot.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor({colors::GRAPH_PORT_BG.with_alpha(0.65)})
                    BorderColor::all(colors::PANEL_BORDER)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.5),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                        --
                        Node { padding: UiRect::horizontal(px(2)) }
                        RemoveSlotAction({remove_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_remove_slot_press)
                        Children [
                            @{icons::icon(Icon::X, 10.0, colors::TEXT_MUTED)}
                        ]
                    ]
                })
                .id();
            commands.entity(slots_ent).add_child(chip);
        }
    }

    // 2. Quick texture picker chips (up to 12 matching textures)
    if let Ok(tex_ent) = ui.tex_quick.single() {
        let query = composer.part_texture.trim().to_ascii_lowercase();
        let mut shown = 0usize;
        for tex in &project.assets.engine_catalog.textures {
            if !query.is_empty() && !tex.id.to_ascii_lowercase().contains(&query) {
                continue;
            }
            let active = tex.id == composer.part_texture;
            let tex_id = tex.id.clone();
            let label = tex.id.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickPartTexAction({tex_id})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_part_tex_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(9.5),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(tex_ent).add_child(chip);
            shown += 1;
            if shown >= 12 {
                break;
            }
        }
    }

    // 3. Part slot selector pills
    if let Ok(slot_pick_ent) = ui.part_slot_list.single() {
        for slot in &doc.slots {
            let active = composer.part_slot == *slot;
            let slot_id = slot.clone();
            let label = format!("slot: {slot}");
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    PickPartSlotAction({slot_id})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_pick_part_slot_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(slot_pick_ent).add_child(chip);
        }
    }

    // 4. Existing parts list
    if let Ok(parts_ent) = ui.parts_list.single() {
        let header = commands
            .spawn_scene(bsn! {
                Text({format!("PARTS ({})", doc.parts.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(parts_ent).add_child(header);

        for (pid, part) in &doc.parts {
            let active = composer.part_id == *pid;
            let edit_id = pid.clone();
            let del_id = pid.clone();
            let title = pid.clone();
            let meta = format!(
                "{} · ({:.0},{:.0}) z={:.0} · {}",
                part.slot.as_deref().unwrap_or("-"),
                part.offset[0],
                part.offset[1],
                part.layer,
                part.texture.as_deref().or(part.path.as_deref()).unwrap_or("-"),
            );
            let row = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(100),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        padding: UiRect::axes(px(7), px(4)),
                        column_gap: px(6),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    SelectPartForEditAction({edit_id})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.45) }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_part_for_edit_press)
                    Children [
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Column,
                            row_gap: px(1),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({title})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(11.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            TextLayout { linebreak: LineBreak::NoWrap }
                            --
                            Text({meta})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.5),
                            }
                            TextColor({colors::TEXT_MUTED})
                            TextLayout { linebreak: LineBreak::NoWrap }
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DeletePartAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_part_press)
                        Children [
                            @{icons::icon(Icon::Trash2, 11.5, colors::ERROR_RED.with_alpha(0.85))}
                        ]
                    ]
                })
                .id();
            commands.entity(parts_ent).add_child(row);
        }
    }

    // 5. Expressions list chips
    if let Ok(exprs_ent) = ui.exprs_list.single() {
        for expr_name in doc.expressions.keys() {
            let selected = composer.selected_expr.as_deref() == Some(expr_name.as_str());
            let in_basis = doc.basis.iter().any(|b| b == expr_name);
            let label = if in_basis {
                format!("★ {expr_name}")
            } else {
                expr_name.clone()
            };
            let sel_id = expr_name.clone();
            let del_id = expr_name.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    SelectExprAction({sel_id})
                    BackgroundColor({if selected { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.5) }})
                    BorderColor::all(if selected { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_select_expr_press)
                    Children [
                        Text({label})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(11.0),
                        }
                        TextColor({if selected { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                        --
                        Node { padding: UiRect::horizontal(px(2)) }
                        DeleteExprAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_delete_expr_press)
                        Children [
                            @{icons::icon(Icon::X, 10.0, colors::TEXT_MUTED)}
                        ]
                    ]
                })
                .id();
            commands.entity(exprs_ent).add_child(chip);
        }
    }

    // 6. Selected expression detail editor (Basis toggle + Slot Clear + Part membership + Nested exprs)
    if let Ok(detail_ent) = ui.expr_detail.single()
        && let Some(sel_name) = composer.selected_expr.as_deref()
        && let Some(expr) = doc.expressions.get(sel_name)
    {
        let in_basis = doc.basis.iter().any(|b| b == sel_name);
        let basis_id = sel_name.to_string();
        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    padding: UiRect::axes(px(8), px(6)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(5)),
                }
                BackgroundColor({colors::TOOLBAR_BG})
                BorderColor::all(colors::PANEL_BORDER)
                Children [
                    Text({format!("Expression: {sel_name}")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(11.5),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    --
                    Node {
                        padding: UiRect::axes(px(7), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    ToggleExprBasisAction({basis_id})
                    BackgroundColor({if in_basis { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                    BorderColor::all(if in_basis { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_expr_basis_press)
                    Children [
                        Text({if in_basis { "★ In Basis" } else { "Set Basis" }})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::BOLD),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                ]
            })
            .id();
        commands.entity(detail_ent).add_child(header);

        // Clear Slot row (optional, for Expressions like `Eyes-Off` / `Sweat-Off`)
        let clear_label = commands
            .spawn_scene(bsn! {
                Text("CLEAR SLOT (OPTIONAL)")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(detail_ent).add_child(clear_label);

        let clear_wrap = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
                ..default()
            })
            .id();
        let none_active = expr.slot.is_none();
        let none_chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                SetExprClearSlotAction { expr: {sel_name.to_string()}, slot: {None} }
                BackgroundColor({if none_active { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                BorderColor::all(if none_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_set_expr_clear_slot_press)
                Children [
                    Text("None")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_PRIMARY})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(clear_wrap).add_child(none_chip);
        for slot in &doc.slots {
            let active = expr.slot.as_deref() == Some(slot.as_str());
            let slot_lbl = format!("Clear {slot}");
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    SetExprClearSlotAction { expr: {sel_name.to_string()}, slot: {Some(slot.clone())} }
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_set_expr_clear_slot_press)
                    Children [
                        Text({slot_lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_PRIMARY})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(clear_wrap).add_child(chip);
        }
        commands.entity(detail_ent).add_child(clear_wrap);

        // Parts checklist
        let parts_hdr = commands
            .spawn_scene(bsn! {
                Text("PARTS IN EXPRESSION")
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(detail_ent).add_child(parts_hdr);

        let parts_wrap = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(4),
                row_gap: px(4),
                ..default()
            })
            .id();
        for (pid, part) in &doc.parts {
            let checked = expr.parts.iter().any(|p| p == pid);
            let lbl = format!(
                "{} {} [{}]",
                if checked { "✓" } else { "+" },
                pid,
                part.slot.as_deref().unwrap_or("-")
            );
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(3)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    ToggleExprPartAction { expr: {sel_name.to_string()}, part: {pid.clone()} }
                    BackgroundColor({if checked { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.4) }})
                    BorderColor::all(if checked { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_expr_part_press)
                    Children [
                        Text({lbl})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::MONO),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(parts_wrap).add_child(chip);
        }
        commands.entity(detail_ent).add_child(parts_wrap);

        // Nested sub-expressions checklist (only if > 1 expression exists)
        if doc.expressions.len() > 1 {
            let nested_hdr = commands
                .spawn_scene(bsn! {
                    Text("SUB-EXPRESSIONS")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(nested_hdr);

            let nested_wrap = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(4),
                    row_gap: px(4),
                    ..default()
                })
                .id();
            for other in doc.expressions.keys() {
                if other == sel_name {
                    continue;
                }
                let checked = expr.expressions.iter().any(|e| e == other);
                let lbl = format!("{} {}", if checked { "✓" } else { "+" }, other);
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(6), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        ToggleExprNestedAction { expr: {sel_name.to_string()}, nested: {other.clone()} }
                        BackgroundColor({if checked { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if checked { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_expr_nested_press)
                        Children [
                            Text({lbl})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::REGULAR),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(nested_wrap).add_child(chip);
            }
            commands.entity(detail_ent).add_child(nested_wrap);
        }
    }
}
