//! Visual **Character & Expression Composer** panel embedded inside the **Characters** workspace tab.
//!
//! Lets authors create characters from scratch, manage slots, attach & position layered parts
//! (texture or direct path, slot, X/Y offset, layer z-order, blend mode, RGBA color, atlas rect,
//! and stencil/alpha mask), and compose named expressions / `basis` / `default_expression`
//! purely via GUI with fast single-character `.char.hson` persistence and live standing-art preview.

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
    input_focus::InputFocus,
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
    character_doc::{
        CharacterDocument, CharacterExpressionDoc, CharacterPartDoc, PartBlendMode,
        PartMaskCoverage, PartMaskDoc, PartMaskKind,
    },
};
use crate::theme::colors;
use crate::ui::character_preview::{CharLayersScrollArea, CharacterPreviewState};
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};

const MAX_VISIBLE_COMPOSER_CHIPS: usize = 96;
const MAX_QUICK_TEXTURE_CHIPS: usize = 12;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartSourceMode {
    #[default]
    Texture,
    Path,
}

impl PartSourceMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Texture => "Texture",
            Self::Path => "Path",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Texture => Self::Path,
            Self::Path => Self::Texture,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartMaskEditorMode {
    #[default]
    Off,
    Write,
    Read,
}

impl PartMaskEditorMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Write => "Write",
            Self::Read => "Read",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Write,
            Self::Write => Self::Read,
            Self::Read => Self::Off,
        }
    }

    pub fn as_kind(self) -> Option<PartMaskKind> {
        match self {
            Self::Off => None,
            Self::Write => Some(PartMaskKind::Write),
            Self::Read => Some(PartMaskKind::Read),
        }
    }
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

    pub editing_part_id: Option<String>,
    pub part_id: String,
    pub part_source_mode: PartSourceMode,
    pub part_texture: String,
    pub part_slot: String,
    pub part_offset_x: String,
    pub part_offset_y: String,
    pub part_layer: String,
    pub part_blend: PartBlendMode,
    pub part_color_r: String,
    pub part_color_g: String,
    pub part_color_b: String,
    pub part_color_a: String,
    pub part_rect_enabled: bool,
    pub part_rect_x: String,
    pub part_rect_y: String,
    pub part_rect_w: String,
    pub part_rect_h: String,
    pub part_mask_mode: PartMaskEditorMode,
    pub part_mask_ref: String,
    pub part_mask_visible: Option<bool>,
    pub part_mask_coverage: Option<PartMaskCoverage>,
    pub pending_seed_part: bool,

    pub parts_search: String,
    pub parts_slot_filter: Option<String>,

    pub new_expr_name: String,
    pub pending_seed_expr: bool,
    pub selected_expr: Option<String>,
    pub expr_rename_input: String,
    pub pending_seed_expr_rename: bool,
    pub exprs_search: String,
    pub expr_members_search: String,
    pub expr_parts_slot_filter: Option<String>,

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
            editing_part_id: None,
            part_id: String::new(),
            part_source_mode: PartSourceMode::Texture,
            part_texture: String::new(),
            part_slot: "body".to_string(),
            part_offset_x: "0".to_string(),
            part_offset_y: "0".to_string(),
            part_layer: "0".to_string(),
            part_blend: PartBlendMode::Normal,
            part_color_r: "255".to_string(),
            part_color_g: "255".to_string(),
            part_color_b: "255".to_string(),
            part_color_a: "255".to_string(),
            part_rect_enabled: false,
            part_rect_x: "0".to_string(),
            part_rect_y: "0".to_string(),
            part_rect_w: "0".to_string(),
            part_rect_h: "0".to_string(),
            part_mask_mode: PartMaskEditorMode::Off,
            part_mask_ref: "1".to_string(),
            part_mask_visible: None,
            part_mask_coverage: None,
            pending_seed_part: false,
            parts_search: String::new(),
            parts_slot_filter: None,
            new_expr_name: String::new(),
            pending_seed_expr: false,
            selected_expr: None,
            expr_rename_input: String::new(),
            pending_seed_expr_rename: false,
            exprs_search: String::new(),
            expr_members_search: String::new(),
            expr_parts_slot_filter: None,
            ui_dirty: true,
            last_project_rev: u64::MAX,
        }
    }
}

impl CharacterComposerState {
    fn reset_part_form(&mut self, default_slot: String) {
        self.editing_part_id = None;
        self.part_id.clear();
        self.part_source_mode = PartSourceMode::Texture;
        self.part_texture.clear();
        self.part_slot = default_slot;
        self.part_offset_x = "0".to_string();
        self.part_offset_y = "0".to_string();
        self.part_layer = "0".to_string();
        self.part_blend = PartBlendMode::Normal;
        self.part_color_r = "255".to_string();
        self.part_color_g = "255".to_string();
        self.part_color_b = "255".to_string();
        self.part_color_a = "255".to_string();
        self.part_rect_enabled = false;
        self.part_rect_x = "0".to_string();
        self.part_rect_y = "0".to_string();
        self.part_rect_w = "0".to_string();
        self.part_rect_h = "0".to_string();
        self.part_mask_mode = PartMaskEditorMode::Off;
        self.part_mask_ref = "1".to_string();
        self.part_mask_visible = None;
        self.part_mask_coverage = None;
        self.pending_seed_part = true;
    }

    fn load_part_into_form(&mut self, id: &str, part: &CharacterPartDoc) {
        self.editing_part_id = Some(id.to_string());
        self.part_id = id.to_string();
        if let Some(ref tex) = part.texture {
            self.part_source_mode = PartSourceMode::Texture;
            self.part_texture = tex.clone();
        } else if let Some(ref path) = part.path {
            self.part_source_mode = PartSourceMode::Path;
            self.part_texture = path.clone();
        } else {
            self.part_source_mode = PartSourceMode::Texture;
            self.part_texture.clear();
        }
        self.part_slot = part.slot.clone().unwrap_or_default();
        self.part_offset_x = format!("{}", part.offset[0]);
        self.part_offset_y = format!("{}", part.offset[1]);
        self.part_layer = format!("{}", part.layer);
        self.part_blend = part.blend;
        self.part_color_r = part.color[0].to_string();
        self.part_color_g = part.color[1].to_string();
        self.part_color_b = part.color[2].to_string();
        self.part_color_a = part.color[3].to_string();
        if let Some(r) = part.rect {
            self.part_rect_enabled = true;
            self.part_rect_x = format!("{}", r[0]);
            self.part_rect_y = format!("{}", r[1]);
            self.part_rect_w = format!("{}", r[2]);
            self.part_rect_h = format!("{}", r[3]);
        } else {
            self.part_rect_enabled = false;
            self.part_rect_x = "0".to_string();
            self.part_rect_y = "0".to_string();
            self.part_rect_w = "0".to_string();
            self.part_rect_h = "0".to_string();
        }
        if let Some(m) = part.mask {
            self.part_mask_mode = match m.kind {
                PartMaskKind::Write => PartMaskEditorMode::Write,
                PartMaskKind::Read => PartMaskEditorMode::Read,
            };
            self.part_mask_ref = m.reference.to_string();
            self.part_mask_visible = m.visible;
            self.part_mask_coverage = m.coverage;
        } else {
            self.part_mask_mode = PartMaskEditorMode::Off;
            self.part_mask_ref = "1".to_string();
            self.part_mask_visible = None;
            self.part_mask_coverage = None;
        }
        self.pending_seed_part = true;
    }

    fn build_part_mask_from_form(&self) -> Option<PartMaskDoc> {
        let kind = self.part_mask_mode.as_kind()?;
        let reference = self.part_mask_ref.trim().parse::<u8>().unwrap_or(1);
        Some(PartMaskDoc {
            kind,
            reference,
            visible: self.part_mask_visible,
            coverage: self.part_mask_coverage,
        })
    }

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
            self.reset_part_form(first_slot);
            self.parts_slot_filter = None;
            self.expr_parts_slot_filter = None;
            self.selected_expr = first_expr.clone();
            self.expr_rename_input = first_expr.unwrap_or_default();
            self.pending_seed_expr_rename = true;
            self.doc = Some(doc);
            self.ui_dirty = true;
            return;
        }
        self.loaded_char_id = Some(char_id.to_string());
        self.loaded_char_rel = None;
        self.doc = None;
        self.editing_part_id = None;
        self.selected_expr = None;
        self.expr_rename_input.clear();
        self.pending_seed_expr_rename = true;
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
                self.loaded_char_rel = Some(rel.clone());
                self.loaded_char_id = Some(doc.name.clone());
                project.refresh_single_character(&rel);
                preview.reload_catalog_keep_images();
                project.log_info(log_msg);
                self.ui_dirty = true;
            }
            Err(err) => {
                project.log_error(format!("Character save failed: {err}"));
            }
        }
    }

    /// Captures the active preview pose stack as a new composed expression in the active character.
    pub(crate) fn save_pose_stack_as_expression(
        &mut self,
        project: &mut EditorProject,
        preview: &mut CharacterPreviewState,
    ) {
        if self.doc.is_none()
            && let Some(cid) = preview.selected_character.clone()
        {
            self.load_for_character(project, &cid);
        }
        if preview.selected_poses.is_empty() {
            project.log_warn("Stack at least one pose in the preview before saving as an expression");
            return;
        }
        let target_name = self.new_expr_name.clone();
        let stack = preview.selected_poses.clone();
        let result = self
            .doc
            .as_mut()
            .ok_or_else(|| "no character document loaded".to_string())
            .and_then(|doc| doc.create_expression_from_pose_stack(&target_name, &stack));
        match result {
            Ok(created) => {
                self.new_expr_name.clear();
                self.pending_seed_expr = true;
                self.selected_expr = Some(created.clone());
                self.expr_rename_input = created.clone();
                self.pending_seed_expr_rename = true;
                self.right_mode = CharRightMode::Composer;
                self.composer_tab = CharComposerTab::Expressions;
                preview.selected_poses = vec![created.clone()];
                self.save_and_refresh(
                    project,
                    preview,
                    format!("Saved pose stack as expression `{created}`"),
                );
            }
            Err(err) => {
                project.log_warn(format!("Save pose stack failed: {err}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Marker Components
// ---------------------------------------------------------------------------

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerInputKind {
    #[default]
    NewCharName,
    SlotName,
    PartId,
    PartTexture,
    PartOffsetX,
    PartOffsetY,
    PartLayer,
    PartColorR,
    PartColorG,
    PartColorB,
    PartColorA,
    PartRectX,
    PartRectY,
    PartRectW,
    PartRectH,
    PartMaskRef,
    PartsSearch,
    ExprName,
    ExprRename,
    ExprsSearch,
    ExprMembersSearch,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
struct ComposerInput(ComposerInputKind);

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerDynamicLabel {
    #[default]
    PartSource,
    PartBlend,
    PartRectToggle,
    PartMaskKind,
    PartMaskVisible,
    PartMaskCoverage,
}

#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerConditionalSection {
    #[default]
    NewBar,
    ComposerRoot,
    PartsPane,
    ExprsPane,
    PartTexQuickRow,
    PartRectRow,
    PartMaskFieldsRow,
    PartEditActionsRow,
    ExprSelectedControls,
}

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct CharRightModeTab(CharRightMode);

#[derive(Component, Default, Clone, Copy, PartialEq, Eq)]
struct CharComposerTabBtn(CharComposerTab);

#[derive(Component, Default, Clone, Copy)]
struct CharComposerScrollArea;

#[derive(Component, Default, Clone, Copy)]
struct CharComposerScrollContent;

#[derive(Component, Default, Clone, Copy)]
struct CharSlotsList;

#[derive(Component, Default, Clone, Copy)]
struct CharPartTexQuickList;

#[derive(Component, Default, Clone, Copy)]
struct CharPartSlotList;

#[derive(Component, Default, Clone, Copy)]
struct CharPartsSlotFilterList;

#[derive(Component, Default, Clone, Copy)]
struct CharPartsList;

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
struct DuplicatePartAction(String);

#[derive(Component, Clone, Default)]
struct DeletePartAction(String);

#[derive(Component, Clone, Default)]
struct FilterPartsSlotAction(Option<String>);

#[derive(Component, Clone, Default)]
struct FilterExprPartsSlotAction(Option<String>);

#[derive(Component, Clone, Default)]
struct SelectExprAction(String);

#[derive(Component, Clone, Default)]
struct DeleteExprAction(String);

#[derive(Component, Clone, Default)]
struct ToggleExprBasisAction(String);

#[derive(Component, Clone, Default)]
struct ToggleExprDefaultAction(String);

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
// Compact Input Helper
// ---------------------------------------------------------------------------

fn compact_input_scene(kind: ComposerInputKind, width: Option<f32>) -> impl Scene {
    let (w, grow, basis, shrink) = match width {
        Some(px_w) => (px(px_w), 0.0_f32, Val::Auto, 0.0_f32),
        None => (Val::Auto, 1.0_f32, px(0), 1.0_f32),
    };
    bsn! {
        @FeathersTextInputContainer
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
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            @FeathersTextInput
            ComposerInput(kind)
            InheritableFont {
                font: fonts::MONO,
                font_size: size::COMPACT_FONT,
            }
            on(on_composer_input_changed)
        ]
    }
}

fn mini_label(text: &'static str) -> impl Scene {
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
        ComposerConditionalSection::NewBar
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
                @{compact_input_scene(ComposerInputKind::NewCharName, None)}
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
        ComposerConditionalSection::ComposerRoot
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
                                @FeathersToolButton {
                                    @caption: bsn! { @caption("Bulk Clear Slots") },
                                    @variant: ButtonVariant::Plain,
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
                                @{compact_input_scene(ComposerInputKind::SlotName, None)}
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
                                    @FeathersToolButton {
                                        @caption: bsn! { @caption("Rename") },
                                        @variant: ButtonVariant::Normal,
                                    }
                                    Tooltip("Rename selected part to current Part ID and update expressions")
                                    on(on_rename_part_clicked)
                                    --
                                    @FeathersToolButton {
                                        @caption: bsn! { @caption("Dup") },
                                        @variant: ButtonVariant::Normal,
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
                                CharPartTexQuickList
                                --
                                Node {
                                    width: percent(100),
                                    display: Display::Flex,
                                    flex_direction: FlexDirection::Row,
                                    justify_content: JustifyContent::FlexEnd,
                                }
                                Children [
                                    @FeathersToolButton {
                                        @caption: bsn! { @caption("+ Bulk Add Matching Textures") },
                                        @variant: ButtonVariant::Plain,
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
                            CharPartSlotList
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
                                @FeathersButton {
                                    @caption: bsn! { @caption("Save Part") },
                                    @variant: ButtonVariant::Primary,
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
                            CharPartsSlotFilterList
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
                            @FeathersButton {
                                @caption: bsn! { @caption("+ Expression") },
                                @variant: ButtonVariant::Primary,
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
                            @FeathersToolButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Sparkles, 11.5)}
                                    --
                                    Node { margin: UiRect::left(px(4)) }
                                    @caption("Bulk Clear Slots")
                                },
                                @variant: ButtonVariant::Normal,
                            }
                            Tooltip("Generate clear/<slot> expressions for all declared slots")
                            on(on_bulk_clear_slots_clicked)
                            --
                            @FeathersToolButton {
                                @caption: bsn_list! {
                                    @{icons::button_icon(Icon::Save, 11.5)}
                                    --
                                    Node { margin: UiRect::left(px(4)) }
                                    @caption("Save Stack as Expression")
                                },
                                @variant: ButtonVariant::Normal,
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
                        CharExprsList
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
                                @FeathersToolButton {
                                    @caption: bsn! { @caption("Rename") },
                                    @variant: ButtonVariant::Normal,
                                }
                                Tooltip("Rename selected expression and update all references")
                                on(on_rename_expr_clicked)
                                --
                                @FeathersToolButton {
                                    @caption: bsn! { @caption("Dup") },
                                    @variant: ButtonVariant::Normal,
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

fn on_composer_input_changed(
    change: On<TextEditChange>,
    focus: Res<InputFocus>,
    q_inputs: Query<(&ComposerInput, &EditableText)>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if focus.get() != Some(change.event_target()) {
        return;
    }
    let Ok((input, editable)) = q_inputs.get(change.event_target()) else {
        return;
    };
    let kind = input.0;
    let next = editable.value().to_string();
    match kind {
        ComposerInputKind::NewCharName => composer.new_char_name = next,
        ComposerInputKind::SlotName => composer.new_slot_name = next,
        ComposerInputKind::PartId => composer.part_id = next,
        ComposerInputKind::PartTexture => {
            if composer.part_texture != next {
                composer.part_texture = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::PartOffsetX => composer.part_offset_x = next,
        ComposerInputKind::PartOffsetY => composer.part_offset_y = next,
        ComposerInputKind::PartLayer => composer.part_layer = next,
        ComposerInputKind::PartColorR => composer.part_color_r = next,
        ComposerInputKind::PartColorG => composer.part_color_g = next,
        ComposerInputKind::PartColorB => composer.part_color_b = next,
        ComposerInputKind::PartColorA => composer.part_color_a = next,
        ComposerInputKind::PartRectX => composer.part_rect_x = next,
        ComposerInputKind::PartRectY => composer.part_rect_y = next,
        ComposerInputKind::PartRectW => composer.part_rect_w = next,
        ComposerInputKind::PartRectH => composer.part_rect_h = next,
        ComposerInputKind::PartMaskRef => composer.part_mask_ref = next,
        ComposerInputKind::PartsSearch => {
            if composer.parts_search != next {
                composer.parts_search = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::ExprName => composer.new_expr_name = next,
        ComposerInputKind::ExprRename => composer.expr_rename_input = next,
        ComposerInputKind::ExprsSearch => {
            if composer.exprs_search != next {
                composer.exprs_search = next;
                composer.ui_dirty = true;
            }
        }
        ComposerInputKind::ExprMembersSearch => {
            if composer.expr_members_search != next {
                composer.expr_members_search = next;
                composer.ui_dirty = true;
            }
        }
    }
}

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

fn on_create_char_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let raw = composer.new_char_name.trim();
    let name = if raw.is_empty() {
        format!(
            "character_{}",
            project.assets.engine_catalog.characters.len() + 1
        )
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
            composer.reset_part_form("body".to_string());
            composer.selected_expr = None;
            composer.expr_rename_input.clear();
            composer.pending_seed_expr_rename = true;
            composer.ui_dirty = true;

            project.refresh_single_character(&rel);
            preview.selected_character = Some(name.clone());
            preview.selected_poses.clear();
            preview.reload_catalog_keep_images();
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
            if composer.parts_slot_filter.as_deref() == Some(slot.as_str()) {
                composer.parts_slot_filter = None;
            }
            if composer.expr_parts_slot_filter.as_deref() == Some(slot.as_str()) {
                composer.expr_parts_slot_filter = None;
            }
            composer.save_and_refresh(&mut project, &mut preview, format!("Removed slot `{slot}`"));
        }
        press.propagate(false);
    }
}

fn on_bulk_clear_slots_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let added = composer
        .doc
        .as_mut()
        .map(CharacterDocument::generate_slot_clear_expressions)
        .unwrap_or(0);
    if added > 0 {
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Generated {added} slot clear expression(s)"),
        );
    } else {
        project.log_info("All declared slots already have clear/<slot> expressions");
    }
}

fn on_save_stack_as_expr_composer_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    composer.save_pose_stack_as_expression(&mut project, &mut preview);
}

fn on_toggle_part_source_mode_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_source_mode = composer.part_source_mode.toggle();
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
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
        composer.part_source_mode = PartSourceMode::Texture;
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

fn on_bulk_add_matching_textures_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let query = composer.part_texture.trim().to_string();
    let tex_ids: Vec<String> = project
        .assets
        .matching_texture_ids(&query, 24)
        .into_iter()
        .map(ToString::to_string)
        .collect();
    if tex_ids.is_empty() {
        project.log_warn("No matching textures found to bulk-add");
        return;
    }
    let slot = {
        let s = composer.part_slot.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    let layer = composer.part_layer.trim().parse::<f32>().unwrap_or(0.0);
    let added = composer
        .doc
        .as_mut()
        .map(|doc| doc.bulk_add_parts_from_textures(&tex_ids, slot.as_deref(), layer))
        .unwrap_or(0);
    if added > 0 {
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Bulk-added {added} part(s) from matching textures"),
        );
    } else {
        project.log_info("All matching textures are already attached as parts");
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

fn on_toggle_part_rect_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_rect_enabled = !composer.part_rect_enabled;
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_cycle_part_mask_mode_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_mask_mode = composer.part_mask_mode.next();
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_cycle_part_mask_visible_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_mask_visible = match composer.part_mask_visible {
        None => Some(false),
        Some(false) => Some(true),
        Some(true) => None,
    };
    composer.ui_dirty = true;
    press.propagate(false);
    redraw.write(RequestRedraw);
}

fn on_cycle_part_mask_coverage_press(
    mut press: On<PointerPress>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    composer.part_mask_coverage = match composer.part_mask_coverage {
        None => Some(PartMaskCoverage::Alpha),
        Some(PartMaskCoverage::Alpha) => Some(PartMaskCoverage::Stencil),
        Some(PartMaskCoverage::Stencil) => None,
    };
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
    let source_val = composer.part_texture.trim().to_string();
    if source_val.is_empty() {
        project.log_warn(match composer.part_source_mode {
            PartSourceMode::Texture => "Select or enter a texture ID for the part",
            PartSourceMode::Path => "Enter a relative image path for the part",
        });
        return;
    }
    let part_id = {
        let raw = composer.part_id.trim();
        if raw.is_empty() {
            source_val
                .rsplit('/')
                .next()
                .unwrap_or(&source_val)
                .trim_end_matches(".png")
                .trim_end_matches(".webp")
                .to_string()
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
    let color = [
        composer.part_color_r.trim().parse::<u8>().unwrap_or(255),
        composer.part_color_g.trim().parse::<u8>().unwrap_or(255),
        composer.part_color_b.trim().parse::<u8>().unwrap_or(255),
        composer.part_color_a.trim().parse::<u8>().unwrap_or(255),
    ];
    let rect = composer.part_rect_enabled.then(|| {
        [
            composer.part_rect_x.trim().parse::<f32>().unwrap_or(0.0),
            composer.part_rect_y.trim().parse::<f32>().unwrap_or(0.0),
            composer.part_rect_w.trim().parse::<f32>().unwrap_or(0.0),
            composer.part_rect_h.trim().parse::<f32>().unwrap_or(0.0),
        ]
    });
    let mask = composer.build_part_mask_from_form();
    let source_mode = composer.part_source_mode;

    if let Some(doc) = composer.doc.as_mut() {
        let mut part = doc.parts.get(&part_id).cloned().unwrap_or_default();
        match source_mode {
            PartSourceMode::Texture => {
                part.texture = Some(source_val);
                part.path = None;
            }
            PartSourceMode::Path => {
                part.texture = None;
                part.path = Some(source_val);
            }
        }
        part.slot = slot;
        part.offset = [ox, oy];
        part.layer = layer;
        part.blend = blend;
        part.color = color;
        part.rect = rect;
        part.mask = mask;
        doc.upsert_part(part_id.clone(), part);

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
            composer.expr_rename_input = "Default".to_string();
            composer.pending_seed_expr_rename = true;
        }
        composer.editing_part_id = Some(part_id.clone());
        composer.part_id = part_id.clone();
        composer.pending_seed_part = true;
        composer.save_and_refresh(&mut project, &mut preview, format!("Saved part `{part_id}`"));
    }
}

fn on_rename_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(old_id) = composer.editing_part_id.clone() else {
        return;
    };
    let new_id = composer.part_id.trim().to_string();
    if new_id.is_empty() || new_id == old_id {
        project.log_warn("Enter a different Part ID before renaming");
        return;
    }
    if composer
        .doc
        .as_mut()
        .is_some_and(|d| d.rename_part(&old_id, &new_id))
    {
        composer.editing_part_id = Some(new_id.clone());
        composer.part_id = new_id.clone();
        composer.pending_seed_part = true;
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Renamed part `{old_id}` -> `{new_id}`"),
        );
    } else {
        project.log_warn(format!("Could not rename part `{old_id}` to `{new_id}`"));
    }
}

fn on_duplicate_editing_part_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(src_id) = composer.editing_part_id.clone() else {
        return;
    };
    let duplicated = composer
        .doc
        .as_mut()
        .and_then(|d| d.duplicate_part(&src_id, None));
    if let Some(new_id) = duplicated {
        if let Some(part) = composer.doc.as_ref().and_then(|d| d.parts.get(&new_id).cloned()) {
            composer.load_part_into_form(&new_id, &part);
        }
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Duplicated part `{src_id}` -> `{new_id}`"),
        );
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
        composer.load_part_into_form(&act.0, &part);
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_duplicate_part_press(
    mut press: On<PointerPress>,
    q: Query<&DuplicatePartAction>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        let src_id = act.0.clone();
        if let Some(new_id) = composer
            .doc
            .as_mut()
            .and_then(|d| d.duplicate_part(&src_id, None))
        {
            if let Some(part) = composer.doc.as_ref().and_then(|d| d.parts.get(&new_id).cloned()) {
                composer.load_part_into_form(&new_id, &part);
            }
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Duplicated part `{src_id}` -> `{new_id}`"),
            );
        }
        press.propagate(false);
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
            if composer.editing_part_id.as_deref() == Some(id.as_str()) {
                composer.editing_part_id = None;
            }
            composer.save_and_refresh(&mut project, &mut preview, format!("Removed part `{id}`"));
        }
        press.propagate(false);
    }
}

fn on_filter_parts_slot_press(
    mut press: On<PointerPress>,
    q: Query<&FilterPartsSlotAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.parts_slot_filter = act.0.clone();
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
}

fn on_filter_expr_parts_slot_press(
    mut press: On<PointerPress>,
    q: Query<&FilterExprPartsSlotAction>,
    mut composer: ResMut<CharacterComposerState>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    if let Ok(act) = q.get(press.event_target()) {
        composer.expr_parts_slot_filter = act.0.clone();
        composer.ui_dirty = true;
        press.propagate(false);
        redraw.write(RequestRedraw);
    }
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
        composer.expr_rename_input = name.clone();
        composer.pending_seed_expr_rename = true;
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

fn on_rename_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(old_name) = composer.selected_expr.clone() else {
        return;
    };
    let new_name = composer.expr_rename_input.trim().to_string();
    if new_name.is_empty() || new_name == old_name {
        project.log_warn("Enter a new expression name before renaming");
        return;
    }
    if composer
        .doc
        .as_mut()
        .is_some_and(|d| d.rename_expression(&old_name, &new_name))
    {
        composer.selected_expr = Some(new_name.clone());
        composer.expr_rename_input = new_name.clone();
        composer.pending_seed_expr_rename = true;
        for pose in &mut preview.selected_poses {
            if pose == &old_name {
                *pose = new_name.clone();
            }
        }
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Renamed expression `{old_name}` -> `{new_name}`"),
        );
    } else {
        project.log_warn(format!(
            "Could not rename expression `{old_name}` to `{new_name}`"
        ));
    }
}

fn on_duplicate_expr_clicked(
    _: On<Activate>,
    mut project: ResMut<EditorProject>,
    mut preview: ResMut<CharacterPreviewState>,
    mut composer: ResMut<CharacterComposerState>,
) {
    let Some(src_name) = composer.selected_expr.clone() else {
        return;
    };
    if let Some(new_name) = composer
        .doc
        .as_mut()
        .and_then(|d| d.duplicate_expression(&src_name, None))
    {
        composer.selected_expr = Some(new_name.clone());
        composer.expr_rename_input = new_name.clone();
        composer.pending_seed_expr_rename = true;
        preview.selected_poses = vec![new_name.clone()];
        composer.save_and_refresh(
            &mut project,
            &mut preview,
            format!("Duplicated expression `{src_name}` -> `{new_name}`"),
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
        composer.expr_rename_input = act.0.clone();
        composer.pending_seed_expr_rename = true;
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
                let next_sel = composer
                    .doc
                    .as_ref()
                    .and_then(|d| d.expressions.keys().next().cloned());
                composer.selected_expr = next_sel.clone();
                composer.expr_rename_input = next_sel.unwrap_or_default();
                composer.pending_seed_expr_rename = true;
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

fn on_toggle_expr_default_press(
    mut press: On<PointerPress>,
    q: Query<&ToggleExprDefaultAction>,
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
            .is_some_and(|d| d.toggle_default_expression(&name))
        {
            composer.save_and_refresh(
                &mut project,
                &mut preview,
                format!("Updated default_expression for `{name}`"),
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
        map.keys()
            .any(|&e| e == scroll_ent || parents.iter_ancestors(e).any(|a| a == scroll_ent))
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
            composer.editing_part_id = None;
            composer.selected_expr = None;
            composer.expr_rename_input.clear();
            composer.pending_seed_expr_rename = true;
            composer.ui_dirty = true;
        }
    }
}

fn seed_composer_inputs(
    mut composer: ResMut<CharacterComposerState>,
    mut q_inputs: Query<(&ComposerInput, &mut EditableText)>,
) {
    let any_pending = composer.pending_seed_new_char
        || composer.pending_seed_slot
        || composer.pending_seed_part
        || composer.pending_seed_expr
        || composer.pending_seed_expr_rename;
    if !any_pending {
        return;
    }

    let seed = |ed: &mut EditableText, val: &str| {
        ed.queue_edit(TextEdit::SelectAll);
        ed.queue_edit(TextEdit::Insert(val.to_string().into()));
    };

    for (input, mut ed) in &mut q_inputs {
        match input.0 {
            ComposerInputKind::NewCharName if composer.pending_seed_new_char => {
                seed(&mut ed, &composer.new_char_name);
            }
            ComposerInputKind::SlotName if composer.pending_seed_slot => {
                seed(&mut ed, &composer.new_slot_name);
            }
            ComposerInputKind::PartId if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_id);
            }
            ComposerInputKind::PartTexture if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_texture);
            }
            ComposerInputKind::PartOffsetX if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_offset_x);
            }
            ComposerInputKind::PartOffsetY if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_offset_y);
            }
            ComposerInputKind::PartLayer if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_layer);
            }
            ComposerInputKind::PartColorR if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_r);
            }
            ComposerInputKind::PartColorG if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_g);
            }
            ComposerInputKind::PartColorB if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_b);
            }
            ComposerInputKind::PartColorA if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_color_a);
            }
            ComposerInputKind::PartRectX if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_x);
            }
            ComposerInputKind::PartRectY if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_y);
            }
            ComposerInputKind::PartRectW if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_w);
            }
            ComposerInputKind::PartRectH if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_rect_h);
            }
            ComposerInputKind::PartMaskRef if composer.pending_seed_part => {
                seed(&mut ed, &composer.part_mask_ref);
            }
            ComposerInputKind::ExprName if composer.pending_seed_expr => {
                seed(&mut ed, &composer.new_expr_name);
            }
            ComposerInputKind::ExprRename if composer.pending_seed_expr_rename => {
                seed(&mut ed, &composer.expr_rename_input);
            }
            _ => {}
        }
    }

    composer.pending_seed_new_char = false;
    composer.pending_seed_slot = false;
    composer.pending_seed_part = false;
    composer.pending_seed_expr = false;
    composer.pending_seed_expr_rename = false;
}

#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
struct ComposerUiQueries<'w, 's> {
    sections: Query<
        'w,
        's,
        (&'static ComposerConditionalSection, &'static mut Node),
        Without<CharLayersScrollArea>,
    >,
    layers_scroll: Query<
        'w,
        's,
        &'static mut Node,
        (With<CharLayersScrollArea>, Without<ComposerConditionalSection>),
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
    labels: Query<'w, 's, (&'static ComposerDynamicLabel, &'static mut Text)>,
    slots_list: Query<'w, 's, Entity, With<CharSlotsList>>,
    tex_quick: Query<'w, 's, Entity, With<CharPartTexQuickList>>,
    part_slot_list: Query<'w, 's, Entity, With<CharPartSlotList>>,
    parts_slot_filter: Query<'w, 's, Entity, With<CharPartsSlotFilterList>>,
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

    let in_composer = composer.right_mode == CharRightMode::Composer;
    let has_editing_part = composer
        .editing_part_id
        .as_deref()
        .is_some_and(|id| composer.doc.as_ref().is_some_and(|d| d.parts.contains_key(id)));
    let has_selected_expr = composer.selected_expr.as_deref().is_some_and(|name| {
        composer
            .doc
            .as_ref()
            .is_some_and(|d| d.expressions.contains_key(name))
    });

    if let Ok(mut n) = ui.layers_scroll.single_mut() {
        n.display = if in_composer {
            Display::None
        } else {
            Display::Flex
        };
    }

    for (&section, mut node) in &mut ui.sections {
        let show = match section {
            ComposerConditionalSection::NewBar => composer.new_char_open,
            ComposerConditionalSection::ComposerRoot => in_composer,
            ComposerConditionalSection::PartsPane => composer.composer_tab == CharComposerTab::Parts,
            ComposerConditionalSection::ExprsPane => {
                composer.composer_tab == CharComposerTab::Expressions
            }
            ComposerConditionalSection::PartTexQuickRow => {
                composer.part_source_mode == PartSourceMode::Texture
            }
            ComposerConditionalSection::PartRectRow => composer.part_rect_enabled,
            ComposerConditionalSection::PartMaskFieldsRow => {
                composer.part_mask_mode != PartMaskEditorMode::Off
            }
            ComposerConditionalSection::PartEditActionsRow => has_editing_part,
            ComposerConditionalSection::ExprSelectedControls => has_selected_expr,
        };
        node.display = if show { Display::Flex } else { Display::None };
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

    for (&kind, mut lbl) in &mut ui.labels {
        lbl.0 = match kind {
            ComposerDynamicLabel::PartSource => composer.part_source_mode.label().to_string(),
            ComposerDynamicLabel::PartBlend => format!("Blend: {}", composer.part_blend.label()),
            ComposerDynamicLabel::PartRectToggle => {
                if composer.part_rect_enabled {
                    "Rect: On".to_string()
                } else {
                    "Rect: Off".to_string()
                }
            }
            ComposerDynamicLabel::PartMaskKind => {
                format!("Mask: {}", composer.part_mask_mode.label())
            }
            ComposerDynamicLabel::PartMaskVisible => match composer.part_mask_visible {
                None => "Vis: Default".to_string(),
                Some(false) => "Vis: Hidden".to_string(),
                Some(true) => "Vis: True".to_string(),
            },
            ComposerDynamicLabel::PartMaskCoverage => match composer.part_mask_coverage {
                None => "Cov: Default".to_string(),
                Some(cov) => format!("Cov: {}", cov.label()),
            },
        };
    }

    if !in_composer {
        return;
    }

    for ent in ui
        .slots_list
        .iter()
        .chain(ui.tex_quick.iter())
        .chain(ui.part_slot_list.iter())
        .chain(ui.parts_slot_filter.iter())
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

    // 2. Quick texture picker chips (top-K borrowed matches via AssetCatalogIndex, zero full clone)
    if composer.part_source_mode == PartSourceMode::Texture
        && let Ok(tex_ent) = ui.tex_quick.single()
    {
        for tex_id in project
            .assets
            .matching_texture_ids(&composer.part_texture, MAX_QUICK_TEXTURE_CHIPS)
        {
            let active = tex_id == composer.part_texture;
            let owned_id = tex_id.to_string();
            let label = owned_id.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    PickPartTexAction({owned_id})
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
        }
    }

    // 3. Part slot selector pills (None + declared slots)
    if let Ok(slot_pick_ent) = ui.part_slot_list.single() {
        let none_active = composer.part_slot.trim().is_empty();
        let none_chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                PickPartSlotAction({String::new()})
                BackgroundColor({if none_active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                BorderColor::all(if none_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_pick_part_slot_press)
                Children [
                    Text("slot: none")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::MONO),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({if none_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(slot_pick_ent).add_child(none_chip);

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

    // 4. Parts slot filter pills + filtered/capped parts list
    if let Ok(filter_ent) = ui.parts_slot_filter.single() {
        let all_active = composer.parts_slot_filter.is_none();
        let all_chip = commands
            .spawn_scene(bsn! {
                Node {
                    padding: UiRect::axes(px(6), px(2)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(4)),
                }
                FilterPartsSlotAction({None})
                BackgroundColor({if all_active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                BorderColor::all(if all_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                EntityCursor::System(SystemCursorIcon::Pointer)
                on(on_filter_parts_slot_press)
                Children [
                    Text("All")
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(9.5),
                    }
                    TextColor({if all_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                    Pickable::IGNORE
                ]
            })
            .id();
        commands.entity(filter_ent).add_child(all_chip);

        for slot in &doc.slots {
            let active = composer.parts_slot_filter.as_deref() == Some(slot.as_str());
            let label = slot.clone();
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(6), px(2)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                    }
                    FilterPartsSlotAction({Some(slot.clone())})
                    BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_filter_parts_slot_press)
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
            commands.entity(filter_ent).add_child(chip);
        }
    }

    if let Ok(parts_ent) = ui.parts_list.single() {
        let needle = composer.parts_search.trim().to_ascii_lowercase();
        let matching_parts: Vec<(&String, &CharacterPartDoc)> = doc
            .parts
            .iter()
            .filter(|(pid, part)| {
                if let Some(ref slot_filter) = composer.parts_slot_filter
                    && part.slot.as_deref() != Some(slot_filter.as_str())
                {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                pid.to_ascii_lowercase().contains(&needle)
                    || part
                        .texture
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                    || part
                        .path
                        .as_deref()
                        .is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
                    || part
                        .slot
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&needle))
            })
            .collect();

        let total_matches = matching_parts.len();
        let header_text = if total_matches == doc.parts.len() {
            format!("PARTS ({})", doc.parts.len())
        } else {
            format!("PARTS ({}/{})", total_matches, doc.parts.len())
        };
        let header = commands
            .spawn_scene(bsn! {
                Text({header_text})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(parts_ent).add_child(header);

        for (pid, part) in matching_parts.iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let active = composer.editing_part_id.as_deref() == Some(pid.as_str());
            let edit_id = (*pid).clone();
            let dup_id = (*pid).clone();
            let del_id = (*pid).clone();
            let title = (*pid).clone();
            let mut badges = Vec::new();
            if part.blend == PartBlendMode::Multiply {
                badges.push("MUL".to_string());
            }
            if part.path.is_some() && part.texture.is_none() {
                badges.push("PATH".to_string());
            }
            if part.rect.is_some() {
                badges.push("RECT".to_string());
            }
            if let Some(m) = part.mask {
                let k = match m.kind {
                    PartMaskKind::Write => "W",
                    PartMaskKind::Read => "R",
                };
                badges.push(format!("M:{k}#{}", m.reference));
            }
            if part.color != [255, 255, 255, 255] {
                badges.push(format!("a={}", part.color[3]));
            }
            let badge_str = if badges.is_empty() {
                String::new()
            } else {
                format!(" [{}]", badges.join(" "))
            };
            let meta = format!(
                "{} · ({:.0},{:.0}) z={:.0}{} · {}",
                part.slot.as_deref().unwrap_or("-"),
                part.offset[0],
                part.offset[1],
                part.layer,
                badge_str,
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
                        column_gap: px(4),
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
                        DuplicatePartAction({dup_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Duplicate part")
                        on(on_duplicate_part_press)
                        Children [
                            @{icons::icon(Icon::Copy, 11.0, colors::TEXT_MUTED)}
                        ]
                        --
                        Node { padding: UiRect::all(px(2)) }
                        DeletePartAction({del_id})
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Delete part")
                        on(on_delete_part_press)
                        Children [
                            @{icons::icon(Icon::Trash2, 11.5, colors::ERROR_RED.with_alpha(0.85))}
                        ]
                    ]
                })
                .id();
            commands.entity(parts_ent).add_child(row);
        }

        if total_matches > MAX_VISIBLE_COMPOSER_CHIPS {
            let extra = total_matches - MAX_VISIBLE_COMPOSER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Text({format!("+{extra} more parts — search or pick a slot to narrow")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(parts_ent).add_child(hint);
        }
    }

    // 5. Expressions list chips (filtered + capped at 48, selected expression prioritized)
    if let Ok(exprs_ent) = ui.exprs_list.single() {
        let needle = composer.exprs_search.trim().to_ascii_lowercase();
        let matching: Vec<&String> = doc
            .expressions
            .keys()
            .filter(|name| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
            .collect();
        let total_expr_matches = matching.len();

        for expr_name in matching.into_iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let selected = composer.selected_expr.as_deref() == Some(expr_name.as_str());
            let in_basis = doc.basis.iter().any(|b| b == expr_name);
            let is_default = doc.default_expression.as_deref() == Some(expr_name.as_str());
            let label = match (in_basis, is_default) {
                (true, true) => format!("★◆ {expr_name}"),
                (true, false) => format!("★ {expr_name}"),
                (false, true) => format!("◆ {expr_name}"),
                (false, false) => expr_name.clone(),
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

        if total_expr_matches > MAX_VISIBLE_COMPOSER_CHIPS {
            let extra = total_expr_matches - MAX_VISIBLE_COMPOSER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Node { width: percent(100), padding: UiRect::top(px(2)) }
                    Children [
                        Text({format!("+{extra} more expressions — search to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    ]
                })
                .id();
            commands.entity(exprs_ent).add_child(hint);
        }
    }

    // 6. Selected expression detail editor (Basis + Default + Slot Clear + Parts + Sub-Expressions)
    if let Ok(detail_ent) = ui.expr_detail.single()
        && let Some(sel_name) = composer.selected_expr.as_deref()
        && let Some(expr) = doc.expressions.get(sel_name)
    {
        let in_basis = doc.basis.iter().any(|b| b == sel_name);
        let is_default = doc.default_expression.as_deref() == Some(sel_name);
        let basis_id = sel_name.to_string();
        let default_id = sel_name.to_string();
        let header = commands
            .spawn_scene(bsn! {
                Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    row_gap: px(4),
                    column_gap: px(4),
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
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(4),
                    }
                    Children [
                        Node {
                            padding: UiRect::axes(px(6), px(3)),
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
                        --
                        Node {
                            padding: UiRect::axes(px(6), px(3)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                        }
                        ToggleExprDefaultAction({default_id})
                        BackgroundColor({if is_default { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if is_default { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        Tooltip("Toggle default_expression fallback when basis is empty")
                        on(on_toggle_expr_default_press)
                        Children [
                            Text({if is_default { "◆ Default" } else { "Set Default" }})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::BOLD),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({colors::TEXT_PRIMARY})
                            Pickable::IGNORE
                        ]
                    ]
                ]
            })
            .id();
        commands.entity(detail_ent).add_child(header);

        // Clear Slot row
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

        // Parts checklist with slot filter pills + search + 48 chip cap (checked prioritized first)
        let parts_hdr = commands
            .spawn_scene(bsn! {
                Text({format!("PARTS IN EXPRESSION ({} active)", expr.parts.len())})
                TextFont {
                    font: FontSourceTemplate::Handle(fonts::BOLD),
                    font_size: FontSize::Px(10.0),
                }
                TextColor({colors::TEXT_MUTED})
            })
            .id();
        commands.entity(detail_ent).add_child(parts_hdr);

        if !doc.slots.is_empty() {
            let slot_bar = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(3),
                    row_gap: px(3),
                    ..default()
                })
                .id();
            let all_active = composer.expr_parts_slot_filter.is_none();
            let all_pill = commands
                .spawn_scene(bsn! {
                    Node {
                        padding: UiRect::axes(px(5), px(1)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(3)),
                    }
                    FilterExprPartsSlotAction({None})
                    BackgroundColor({if all_active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                    BorderColor::all(if all_active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_filter_expr_parts_slot_press)
                    Children [
                        Text("All")
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(9.0),
                        }
                        TextColor({if all_active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                        Pickable::IGNORE
                    ]
                })
                .id();
            commands.entity(slot_bar).add_child(all_pill);

            for slot in &doc.slots {
                let active = composer.expr_parts_slot_filter.as_deref() == Some(slot.as_str());
                let lbl = slot.clone();
                let pill = commands
                    .spawn_scene(bsn! {
                        Node {
                            padding: UiRect::axes(px(5), px(1)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(3)),
                        }
                        FilterExprPartsSlotAction({Some(slot.clone())})
                        BackgroundColor({if active { colors::TAB_ACTIVE_BG } else { colors::PANEL_BG }})
                        BorderColor::all(if active { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_filter_expr_parts_slot_press)
                        Children [
                            Text({lbl})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(9.0),
                            }
                            TextColor({if active { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    })
                    .id();
                commands.entity(slot_bar).add_child(pill);
            }
            commands.entity(detail_ent).add_child(slot_bar);
        }

        let member_needle = composer.expr_members_search.trim().to_ascii_lowercase();
        let mut filtered_parts: Vec<(&String, &CharacterPartDoc, bool)> = doc
            .parts
            .iter()
            .filter_map(|(pid, part)| {
                let checked = expr.parts.iter().any(|p| p == pid);
                if let Some(ref slot_filter) = composer.expr_parts_slot_filter
                    && part.slot.as_deref() != Some(slot_filter.as_str())
                {
                    return None;
                }
                if !member_needle.is_empty()
                    && !pid.to_ascii_lowercase().contains(&member_needle)
                    && !part
                        .slot
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&member_needle))
                {
                    return None;
                }
                Some((pid, part, checked))
            })
            .collect();
        // Keep parts in strictly stable alphabetical order so toggling checkboxes never reorders buttons.
        filtered_parts.sort_by(|a, b| a.0.cmp(b.0));

        let total_part_chips = filtered_parts.len();
        let parts_wrap = commands
            .spawn(Node {
                width: percent(100),
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                justify_content: JustifyContent::SpaceBetween,
                row_gap: px(4),
                ..default()
            })
            .id();
        for (pid, part, checked) in filtered_parts.into_iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
            let lbl = format!("{} [{}]", pid, part.slot.as_deref().unwrap_or("-"));
            let mark = if checked { "✓" } else { "+" };
            let chip = commands
                .spawn_scene(bsn! {
                    Node {
                        width: percent(48.8),
                        height: px(24),
                        display: Display::Flex,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: px(5),
                        padding: UiRect::horizontal(px(6)),
                        border: UiRect::all(px(1)),
                        border_radius: BorderRadius::all(px(4)),
                        overflow: Overflow::clip(),
                    }
                    ToggleExprPartAction { expr: {sel_name.to_string()}, part: {pid.clone()} }
                    BackgroundColor({if checked { colors::TAB_ACTIVE_BG } else { colors::GRAPH_PORT_BG.with_alpha(0.4) }})
                    BorderColor::all(if checked { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                    EntityCursor::System(SystemCursorIcon::Pointer)
                    on(on_toggle_expr_part_press)
                    Children [
                        Node {
                            width: px(10),
                            flex_shrink: 0.0,
                            justify_content: JustifyContent::Center,
                        }
                        Pickable::IGNORE
                        Children [
                            Text({mark})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                        --
                        Node {
                            flex_grow: 1.0,
                            min_width: px(0),
                            overflow: Overflow::clip(),
                        }
                        Pickable::IGNORE
                        Children [
                            Text({lbl})
                            TextFont {
                                font: FontSourceTemplate::Handle(fonts::MONO),
                                font_size: FontSize::Px(10.0),
                            }
                            TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                            Pickable::IGNORE
                        ]
                    ]
                })
                .id();
            commands.entity(parts_wrap).add_child(chip);
        }
        commands.entity(detail_ent).add_child(parts_wrap);

        if total_part_chips > MAX_VISIBLE_COMPOSER_CHIPS {
            let extra = total_part_chips - MAX_VISIBLE_COMPOSER_CHIPS;
            let hint = commands
                .spawn_scene(bsn! {
                    Text({format!("+{extra} more parts — filter above to narrow")})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(hint);
        }

        // Nested sub-expressions checklist (filtered + 48 chip cap, checked prioritized first)
        if doc.expressions.len() > 1 {
            let nested_hdr = commands
                .spawn_scene(bsn! {
                    Text({format!("SUB-EXPRESSIONS ({} active)", expr.expressions.len())})
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::BOLD),
                        font_size: FontSize::Px(10.0),
                    }
                    TextColor({colors::TEXT_MUTED})
                })
                .id();
            commands.entity(detail_ent).add_child(nested_hdr);

            let mut filtered_nested: Vec<(&String, bool)> = doc
                .expressions
                .keys()
                .filter(|other| {
                    other.as_str() != sel_name
                        && (member_needle.is_empty()
                            || other.to_ascii_lowercase().contains(&member_needle))
                })
                .map(|other| {
                    let checked = expr.expressions.iter().any(|e| e == other);
                    (other, checked)
                })
                .collect();
            // Keep sub-expressions in strictly stable order so toggling never reorders chips.
            filtered_nested.sort_by(|a, b| a.0.cmp(b.0));

            let total_nested = filtered_nested.len();
            let nested_wrap = commands
                .spawn(Node {
                    width: percent(100),
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    justify_content: JustifyContent::SpaceBetween,
                    row_gap: px(4),
                    ..default()
                })
                .id();
            for (other, checked) in filtered_nested.into_iter().take(MAX_VISIBLE_COMPOSER_CHIPS) {
                let mark = if checked { "✓" } else { "+" };
                let chip = commands
                    .spawn_scene(bsn! {
                        Node {
                            width: percent(48.8),
                            height: px(24),
                            display: Display::Flex,
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: px(5),
                            padding: UiRect::horizontal(px(6)),
                            border: UiRect::all(px(1)),
                            border_radius: BorderRadius::all(px(4)),
                            overflow: Overflow::clip(),
                        }
                        ToggleExprNestedAction { expr: {sel_name.to_string()}, nested: {other.clone()} }
                        BackgroundColor({if checked { colors::TAB_ACTIVE_BG } else { Color::NONE }})
                        BorderColor::all(if checked { colors::TAB_ACTIVE_BORDER } else { colors::PANEL_BORDER })
                        EntityCursor::System(SystemCursorIcon::Pointer)
                        on(on_toggle_expr_nested_press)
                        Children [
                            Node {
                                width: px(10),
                                flex_shrink: 0.0,
                                justify_content: JustifyContent::Center,
                            }
                            Pickable::IGNORE
                            Children [
                                Text({mark})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::MONO),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                Pickable::IGNORE
                            ]
                            --
                            Node {
                                flex_grow: 1.0,
                                min_width: px(0),
                                overflow: Overflow::clip(),
                            }
                            Pickable::IGNORE
                            Children [
                                Text({other.clone()})
                                TextFont {
                                    font: FontSourceTemplate::Handle(fonts::REGULAR),
                                    font_size: FontSize::Px(10.0),
                                }
                                TextColor({if checked { colors::TEXT_PRIMARY } else { colors::TEXT_MUTED }})
                                Pickable::IGNORE
                            ]
                        ]
                    })
                    .id();
                commands.entity(nested_wrap).add_child(chip);
            }
            commands.entity(detail_ent).add_child(nested_wrap);

            if total_nested > MAX_VISIBLE_COMPOSER_CHIPS {
                let extra = total_nested - MAX_VISIBLE_COMPOSER_CHIPS;
                let hint = commands
                    .spawn_scene(bsn! {
                        Text({format!("+{extra} more sub-expressions — filter above to narrow")})
                        TextFont {
                            font: FontSourceTemplate::Handle(fonts::REGULAR),
                            font_size: FontSize::Px(10.0),
                        }
                        TextColor({colors::TEXT_MUTED})
                    })
                    .id();
                commands.entity(detail_ent).add_child(hint);
            }
        }
    }
}
