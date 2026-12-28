//! Editor design tokens, extensible theme registry, and live Dark / Bright / Follow-System
//! theme engine layered on top of official `bevy_feathers`.
//!
//! Custom themes are architecturally supported via [`ThemeId::Custom`], [`EditorPalette`], and
//! [`ThemeManager::register_theme`], while currently only built-in `Dark` and `Bright` palettes
//! (plus `FollowSystem` resolution) are exposed in the editor UI.

use std::collections::HashMap;

use bevy::{
    app::Propagate,
    feathers::{
        dark_theme::create_dark_theme,
        palette as feathers_palette,
        theme::{
            InheritableThemeTextColor, SurfaceLevel, ThemeBackgroundColor, ThemeBorderColor,
            ThemeContext, ThemeProps, ThemeTextColor, ThemedText, UiTheme,
        },
        tokens::{self, semantic},
    },
    prelude::*,
    ui::UiSystems,
    window::{PrimaryWindow, RequestRedraw, WindowTheme, WindowThemeChanged},
};

use crate::model::CommandKind;

/// User-selected theme mode persisted in `hub.hson`.
///
/// Built-in modes are `Dark`, `Bright`, and `FollowSystem`. Custom theme loading will attach via
/// [`ThemeId::Custom`] and [`ThemeManager::register_theme`] in a future release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemePreference {
    #[default]
    Dark,
    Bright,
    FollowSystem,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::Dark, Self::Bright, Self::FollowSystem];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Bright => "bright",
            Self::FollowSystem => "system",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bright" | "light" => Self::Bright,
            "system" | "follow_system" | "follow-system" | "auto" => Self::FollowSystem,
            _ => Self::Dark,
        }
    }
}

/// Resolved concrete theme identifier (reserved `Custom` variant for future user/plugin themes).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeId {
    #[default]
    Dark,
    Bright,
    /// Reserved extension point for future custom theme definitions (not yet exposed in UI).
    #[allow(dead_code)]
    Custom(String),
}

/// Complete semantic color palette for an editor theme.
///
/// Future custom themes can construct or deserialize an [`EditorPalette`] and register it into
/// [`ThemeManager`] without changing any UI widget code.
#[derive(Clone, Debug, PartialEq)]
pub struct EditorPalette {
    pub id: ThemeId,
    pub name: String,
    pub is_dark: bool,

    // Core workbench surfaces
    pub workspace_bg: Color,
    pub toolbar_bg: Color,
    pub panel_bg: Color,
    pub panel_header_bg: Color,
    pub panel_border: Color,
    pub splitter_bg: Color,
    pub splitter_hover: Color,

    // Hub start screen surfaces
    pub hub_canvas_bg: Color,
    pub hub_card_bg: Color,
    pub hub_card_border: Color,
    pub hub_sidebar_active: Color,
    pub hub_sidebar_hover: Color,
    pub hub_row_hover: Color,
    pub hub_row_border: Color,
    pub hub_modal_bg: Color,
    pub hub_modal_border: Color,

    // Interactive rows & tabs
    pub row_hover: Color,
    pub row_selected_bg: Color,
    pub row_selected_border: Color,
    pub row_playing_bg: Color,
    pub row_playing_border: Color,
    pub field_unassigned_text: Color,
    pub field_assigned_border: Color,
    pub field_unassigned_border: Color,
    pub tab_active_bg: Color,
    pub tab_inactive_bg: Color,
    pub tab_active_border: Color,

    // Story flow graph
    pub graph_bg: Color,
    pub graph_grid_minor: Color,
    pub graph_grid_major: Color,
    pub graph_node_bg: Color,
    pub graph_node_border: Color,
    pub graph_folder_bg: Color,
    pub graph_port_bg: Color,
    pub wire_direct: Color,

    // Typography & guides
    pub text_primary: Color,
    pub text_muted: Color,
    pub text_comment: Color,
    pub indent_guide: Color,

    // Code editor & syntax palette
    pub code_bg: Color,
    pub code_gutter_bg: Color,
    pub code_active_line_bg: Color,
    pub code_selection_bg: Color,
    pub code_highlight_module_bg: Color,
    pub code_highlight_module_border: Color,
    pub code_highlight_fn_bg: Color,
    pub code_highlight_fn_border: Color,
    pub code_highlight_write_bg: Color,
    pub code_highlight_write_border: Color,
    pub code_highlight_read_bg: Color,
    pub code_highlight_read_border: Color,
    pub code_bracket_match_bg: Color,
    pub code_bracket_match_border: Color,
    pub code_bracket_mismatch_bg: Color,
    pub code_bracket_mismatch_border: Color,
    pub code_caret: Color,
    pub syn_plain: Color,
    pub syn_keyword: Color,
    pub syn_type: Color,
    pub syn_function: Color,
    pub syn_method: Color,
    pub syn_variable: Color,
    pub syn_property: Color,
    pub syn_module: Color,
    pub syn_string: Color,
    pub syn_interpolation: Color,
    pub syn_number: Color,
    pub syn_duration: Color,
    pub syn_boolean: Color,
    pub syn_comment: Color,
    pub syn_operator: Color,
    pub syn_punctuation: Color,
    pub syn_error: Color,
    pub inlay_type_fg: Color,
    pub inlay_param_fg: Color,
}

impl EditorPalette {
    /// Built-in dark IDE palette (matches the canonical `colors::*` constants).
    pub fn dark() -> Self {
        Self {
            id: ThemeId::Dark,
            name: "Dark".to_string(),
            is_dark: true,

            workspace_bg: colors::WORKSPACE_BG,
            toolbar_bg: colors::TOOLBAR_BG,
            panel_bg: colors::PANEL_BG,
            panel_header_bg: colors::PANEL_HEADER_BG,
            panel_border: colors::PANEL_BORDER,
            splitter_bg: colors::SPLITTER_BG,
            splitter_hover: colors::SPLITTER_HOVER,

            hub_canvas_bg: colors::HUB_CANVAS_BG,
            hub_card_bg: colors::HUB_CARD_BG,
            hub_card_border: colors::HUB_CARD_BORDER,
            hub_sidebar_active: colors::HUB_SIDEBAR_ACTIVE,
            hub_sidebar_hover: colors::HUB_SIDEBAR_HOVER,
            hub_row_hover: colors::HUB_ROW_HOVER,
            hub_row_border: colors::HUB_ROW_BORDER,
            hub_modal_bg: colors::HUB_MODAL_BG,
            hub_modal_border: colors::HUB_MODAL_BORDER,

            row_hover: colors::ROW_HOVER,
            row_selected_bg: colors::ROW_SELECTED_BG,
            row_selected_border: colors::ROW_SELECTED_BORDER,
            row_playing_bg: colors::ROW_PLAYING_BG,
            row_playing_border: colors::ROW_PLAYING_BORDER,
            field_unassigned_text: colors::FIELD_UNASSIGNED_TEXT,
            field_assigned_border: colors::FIELD_ASSIGNED_BORDER,
            field_unassigned_border: colors::FIELD_UNASSIGNED_BORDER,
            tab_active_bg: colors::TAB_ACTIVE_BG,
            tab_inactive_bg: colors::TAB_INACTIVE_BG,
            tab_active_border: colors::TAB_ACTIVE_BORDER,

            graph_bg: colors::GRAPH_BG,
            graph_grid_minor: colors::GRAPH_GRID_MINOR,
            graph_grid_major: colors::GRAPH_GRID_MAJOR,
            graph_node_bg: colors::GRAPH_NODE_BG,
            graph_node_border: colors::GRAPH_NODE_BORDER,
            graph_folder_bg: colors::GRAPH_FOLDER_BG,
            graph_port_bg: colors::GRAPH_PORT_BG,
            wire_direct: colors::WIRE_DIRECT,

            text_primary: colors::TEXT_PRIMARY,
            text_muted: colors::TEXT_MUTED,
            text_comment: colors::TEXT_COMMENT,
            indent_guide: colors::INDENT_GUIDE,

            code_bg: colors::CODE_BG,
            code_gutter_bg: colors::CODE_GUTTER_BG,
            code_active_line_bg: colors::CODE_ACTIVE_LINE_BG,
            code_selection_bg: colors::CODE_SELECTION_BG,
            code_highlight_module_bg: colors::CODE_HIGHLIGHT_MODULE_BG,
            code_highlight_module_border: colors::CODE_HIGHLIGHT_MODULE_BORDER,
            code_highlight_fn_bg: colors::CODE_HIGHLIGHT_FN_BG,
            code_highlight_fn_border: colors::CODE_HIGHLIGHT_FN_BORDER,
            code_highlight_write_bg: colors::CODE_HIGHLIGHT_WRITE_BG,
            code_highlight_write_border: colors::CODE_HIGHLIGHT_WRITE_BORDER,
            code_highlight_read_bg: colors::CODE_HIGHLIGHT_READ_BG,
            code_highlight_read_border: colors::CODE_HIGHLIGHT_READ_BORDER,
            code_bracket_match_bg: colors::CODE_BRACKET_MATCH_BG,
            code_bracket_match_border: colors::CODE_BRACKET_MATCH_BORDER,
            code_bracket_mismatch_bg: colors::CODE_BRACKET_MISMATCH_BG,
            code_bracket_mismatch_border: colors::CODE_BRACKET_MISMATCH_BORDER,
            code_caret: colors::CODE_CARET,
            syn_plain: colors::SYN_PLAIN,
            syn_keyword: colors::SYN_KEYWORD,
            syn_type: colors::SYN_TYPE,
            syn_function: colors::SYN_FUNCTION,
            syn_method: colors::SYN_METHOD,
            syn_variable: colors::SYN_VARIABLE,
            syn_property: colors::SYN_PROPERTY,
            syn_module: colors::SYN_MODULE,
            syn_string: colors::SYN_STRING,
            syn_interpolation: colors::SYN_INTERPOLATION,
            syn_number: colors::SYN_NUMBER,
            syn_duration: colors::SYN_DURATION,
            syn_boolean: colors::SYN_BOOLEAN,
            syn_comment: colors::SYN_COMMENT,
            syn_operator: colors::SYN_OPERATOR,
            syn_punctuation: colors::SYN_PUNCTUATION,
            syn_error: colors::SYN_ERROR,
            inlay_type_fg: colors::SYN_INLAY_TYPE,
            inlay_param_fg: colors::SYN_INLAY_PARAM,
        }
    }

    /// Built-in bright (light) IDE palette with high-contrast slate ink and crisp surfaces.
    pub fn bright() -> Self {
        Self {
            id: ThemeId::Bright,
            name: "Bright".to_string(),
            is_dark: false,

            workspace_bg: Color::srgb(0.925, 0.935, 0.952),
            toolbar_bg: Color::srgb(0.955, 0.962, 0.975),
            panel_bg: Color::srgb(0.985, 0.988, 0.994),
            panel_header_bg: Color::srgb(0.945, 0.953, 0.966),
            panel_border: Color::srgb(0.81, 0.835, 0.875),
            splitter_bg: Color::srgb(0.895, 0.908, 0.930),
            splitter_hover: Color::srgb(0.16, 0.46, 0.88),

            hub_canvas_bg: Color::srgb(0.935, 0.944, 0.960),
            hub_card_bg: Color::srgb(0.992, 0.994, 0.998),
            hub_card_border: Color::srgb(0.83, 0.85, 0.885),
            hub_sidebar_active: Color::srgb(0.86, 0.915, 0.985),
            hub_sidebar_hover: Color::srgb(0.915, 0.932, 0.960),
            hub_row_hover: Color::srgb(0.93, 0.945, 0.970),
            hub_row_border: Color::srgb(0.87, 0.888, 0.918),
            hub_modal_bg: Color::srgb(0.99, 0.993, 0.998),
            hub_modal_border: Color::srgb(0.79, 0.82, 0.865),

            row_hover: Color::srgb(0.915, 0.932, 0.958),
            row_selected_bg: Color::srgb(0.835, 0.905, 0.990),
            row_selected_border: Color::srgb(0.18, 0.48, 0.90),
            row_playing_bg: Color::srgba(0.94, 0.80, 0.24, 0.28),
            row_playing_border: Color::srgb(0.76, 0.58, 0.08),
            field_unassigned_text: Color::srgb(0.50, 0.54, 0.62),
            field_assigned_border: Color::srgb(0.56, 0.68, 0.84),
            field_unassigned_border: Color::srgb(0.84, 0.86, 0.895),
            tab_active_bg: Color::srgb(0.84, 0.91, 0.992),
            tab_inactive_bg: Color::srgb(0.935, 0.944, 0.958),
            tab_active_border: Color::srgb(0.18, 0.48, 0.90),

            graph_bg: Color::srgb(0.942, 0.950, 0.964),
            graph_grid_minor: Color::srgba(0.76, 0.79, 0.84, 0.45),
            graph_grid_major: Color::srgba(0.66, 0.70, 0.77, 0.62),
            graph_node_bg: Color::srgb(0.995, 0.996, 1.0),
            graph_node_border: Color::srgb(0.76, 0.79, 0.845),
            graph_folder_bg: Color::srgb(0.955, 0.964, 0.978),
            graph_port_bg: Color::srgb(0.92, 0.932, 0.952),
            wire_direct: Color::srgba(0.32, 0.37, 0.46, 0.85),

            text_primary: Color::srgb(0.11, 0.13, 0.18),
            text_muted: Color::srgb(0.38, 0.42, 0.50),
            text_comment: Color::srgb(0.46, 0.50, 0.58),
            indent_guide: Color::srgb(0.82, 0.845, 0.885),

            code_bg: Color::srgb(0.992, 0.994, 0.998),
            code_gutter_bg: Color::srgb(0.955, 0.962, 0.974),
            code_active_line_bg: Color::srgba(0.20, 0.46, 0.86, 0.08),
            code_selection_bg: Color::srgba(0.18, 0.50, 0.92, 0.24),
            code_highlight_module_bg: Color::srgba(0.08, 0.58, 0.40, 0.14),
            code_highlight_module_border: Color::srgba(0.08, 0.56, 0.38, 0.48),
            code_highlight_fn_bg: Color::srgba(0.14, 0.46, 0.88, 0.14),
            code_highlight_fn_border: Color::srgba(0.14, 0.46, 0.88, 0.48),
            code_highlight_write_bg: Color::srgba(0.18, 0.42, 0.84, 0.18),
            code_highlight_write_border: Color::srgba(0.18, 0.42, 0.84, 0.52),
            code_highlight_read_bg: Color::srgba(0.36, 0.44, 0.58, 0.12),
            code_highlight_read_border: Color::srgba(0.36, 0.44, 0.58, 0.32),
            code_bracket_match_bg: Color::srgba(0.22, 0.52, 0.92, 0.16),
            code_bracket_match_border: Color::srgba(0.18, 0.48, 0.88, 0.62),
            code_bracket_mismatch_bg: Color::srgba(0.86, 0.22, 0.22, 0.18),
            code_bracket_mismatch_border: Color::srgba(0.84, 0.18, 0.18, 0.72),
            code_caret: Color::srgb(0.10, 0.34, 0.78),
            syn_plain: Color::srgb(0.12, 0.14, 0.20),
            syn_keyword: Color::srgb(0.56, 0.18, 0.68),
            syn_type: Color::srgb(0.08, 0.50, 0.46),
            syn_function: Color::srgb(0.10, 0.38, 0.78),
            syn_method: Color::srgb(0.12, 0.44, 0.76),
            syn_variable: Color::srgb(0.14, 0.17, 0.24),
            syn_property: Color::srgb(0.16, 0.42, 0.62),
            syn_module: Color::srgb(0.06, 0.52, 0.36),
            syn_string: Color::srgb(0.68, 0.28, 0.10),
            syn_interpolation: Color::srgb(0.66, 0.40, 0.04),
            syn_number: Color::srgb(0.16, 0.50, 0.20),
            syn_duration: Color::srgb(0.58, 0.38, 0.06),
            syn_boolean: Color::srgb(0.76, 0.16, 0.48),
            syn_comment: Color::srgb(0.45, 0.50, 0.58),
            syn_operator: Color::srgb(0.24, 0.29, 0.38),
            syn_punctuation: Color::srgb(0.34, 0.39, 0.48),
            syn_error: Color::srgb(0.82, 0.14, 0.14),
            inlay_type_fg: Color::srgb(0.22, 0.48, 0.52),
            inlay_param_fg: Color::srgb(0.42, 0.41, 0.55),
        }
    }

    /// Surface, border, guide, and highlight color slots in deterministic order.
    ///
    /// Kept strictly separate from [`Self::text_slots`] so light-mode surface colors (e.g.
    /// `bright.workspace_bg`) can never collide with dark-mode ink colors (e.g. `dark.text_primary`)
    /// during live theme switches.
    fn surface_slots(&self) -> [Color; 53] {
        [
            self.workspace_bg,
            self.toolbar_bg,
            self.panel_bg,
            self.panel_header_bg,
            self.panel_border,
            self.splitter_bg,
            self.splitter_hover,
            self.hub_canvas_bg,
            self.hub_card_bg,
            self.hub_card_border,
            self.hub_sidebar_active,
            self.hub_sidebar_hover,
            self.hub_row_hover,
            self.hub_row_border,
            self.hub_modal_bg,
            self.hub_modal_border,
            self.row_hover,
            self.row_selected_bg,
            self.row_selected_border,
            self.row_playing_bg,
            self.row_playing_border,
            self.field_assigned_border,
            self.field_unassigned_border,
            self.tab_active_bg,
            self.tab_inactive_bg,
            self.tab_active_border,
            self.graph_bg,
            self.graph_grid_minor,
            self.graph_grid_major,
            self.graph_node_bg,
            self.graph_node_border,
            self.graph_folder_bg,
            self.graph_port_bg,
            self.wire_direct,
            self.indent_guide,
            self.code_bg,
            self.code_gutter_bg,
            self.code_active_line_bg,
            self.code_selection_bg,
            self.code_highlight_module_bg,
            self.code_highlight_module_border,
            self.code_highlight_fn_bg,
            self.code_highlight_fn_border,
            self.code_highlight_write_bg,
            self.code_highlight_write_border,
            self.code_highlight_read_bg,
            self.code_highlight_read_border,
            self.code_bracket_match_bg,
            self.code_bracket_match_border,
            self.code_bracket_mismatch_bg,
            self.code_bracket_mismatch_border,
            self.code_caret,
            self.text_muted,
        ]
    }

    /// Typography and syntax-ink color slots in deterministic order.
    fn text_slots(&self) -> [Color; 23] {
        [
            self.text_primary,
            self.text_muted,
            self.text_comment,
            self.field_unassigned_text,
            self.syn_plain,
            self.syn_keyword,
            self.syn_type,
            self.syn_function,
            self.syn_method,
            self.syn_variable,
            self.syn_property,
            self.syn_module,
            self.syn_string,
            self.syn_interpolation,
            self.syn_number,
            self.syn_duration,
            self.syn_boolean,
            self.syn_comment,
            self.syn_operator,
            self.syn_punctuation,
            self.syn_error,
            self.inlay_type_fg,
            self.inlay_param_fg,
        ]
    }

    /// Builds a matching `bevy_feathers::theme::ThemeProps` for official Feathers controls.
    pub fn to_feathers_theme(&self) -> ThemeProps {
        if self.is_dark {
            return create_dark_theme();
        }
        let mut props = create_dark_theme();
        let accent = Color::srgb(0.18, 0.48, 0.90);
        let accent_hover = Color::srgb(0.14, 0.42, 0.84);
        let accent_pressed = Color::srgb(0.10, 0.36, 0.78);
        let solid = Color::srgb(0.895, 0.910, 0.935);
        let solid_hover = Color::srgb(0.845, 0.868, 0.905);
        let solid_pressed = Color::srgb(0.795, 0.825, 0.870);
        let field = Color::srgb(0.995, 0.996, 1.0);
        let field_hover = Color::srgb(0.970, 0.978, 0.990);
        let field_pressed = Color::srgb(0.948, 0.960, 0.980);
        let item_hover = Color::srgb(0.905, 0.922, 0.950);
        let item_pressed = Color::srgb(0.855, 0.882, 0.925);

        let overrides = [
            (semantic::SURFACE_WINDOW, self.workspace_bg),
            (semantic::SURFACE_PANE_BODY, self.panel_bg),
            (semantic::SURFACE_PANE_HEADER, self.panel_header_bg),
            (semantic::SURFACE_SUBPANE_BODY, self.panel_bg),
            (semantic::SURFACE_SUBPANE_HEADER, self.panel_header_bg),
            (semantic::SURFACE_GROUP, self.graph_port_bg),
            (semantic::SURFACE_DIALOG, self.panel_bg),
            (semantic::SURFACE_MENU, self.panel_bg),
            (semantic::BORDER_DEFAULT, self.panel_border),
            (semantic::TEXT_DEFAULT, self.text_primary),
            (semantic::TEXT_DIM, self.text_muted),
            (semantic::TEXT_DISABLED, self.text_primary.with_alpha(0.38)),
            (semantic::TEXT_ON_ACCENT, feathers_palette::WHITE),
            (semantic::FILL_ACCENT_DEFAULT, accent),
            (semantic::FILL_ACCENT_HOVER, accent_hover),
            (semantic::FILL_ACCENT_PRESSED, accent_pressed),
            (semantic::FILL_ACCENT_DISABLED, solid.with_alpha(0.65)),
            (semantic::FILL_SOLID_DEFAULT, solid),
            (semantic::FILL_SOLID_HOVER, solid_hover),
            (semantic::FILL_SOLID_PRESSED, solid_pressed),
            (semantic::FILL_SOLID_DISABLED, solid.with_alpha(0.55)),
            (semantic::FILL_ITEM_DEFAULT, Color::NONE),
            (semantic::FILL_ITEM_HOVER, item_hover),
            (semantic::FILL_ITEM_PRESSED, item_pressed),
            (semantic::FILL_FIELD_DEFAULT, field),
            (semantic::FILL_FIELD_HOVER, field_hover),
            (semantic::FILL_FIELD_PRESSED, field_pressed),
            (semantic::FOCUS_RING, accent.with_alpha(0.45)),
        ];
        for (k, v) in overrides {
            props.semantic_base.insert(k, v);
        }

        // Update surface-level overrides for light mode so nested groups stay crisp.
        for level in [
            SurfaceLevel::Highest,
            SurfaceLevel::Higher,
            SurfaceLevel::Floating,
        ] {
            if let Some(map) = props.semantic_overrides.get_mut(&level) {
                map.insert(semantic::FILL_SOLID_DEFAULT, solid);
                map.insert(semantic::FILL_SOLID_HOVER, solid_hover);
                map.insert(semantic::FILL_SOLID_PRESSED, solid_pressed);
                map.insert(semantic::FILL_SOLID_DISABLED, solid.with_alpha(0.55));
                map.insert(semantic::FILL_FIELD_DEFAULT, field);
                map.insert(semantic::FILL_FIELD_HOVER, field_hover);
                map.insert(semantic::FILL_FIELD_PRESSED, field_pressed);
                map.insert(semantic::FILL_ITEM_HOVER, item_hover);
                map.insert(semantic::FILL_ITEM_PRESSED, item_pressed);
            }
        }

        // In Bright mode, normal buttons, text inputs, menu items & list rows sit on light fills
        // and therefore require dark ink (`TEXT_DEFAULT`), while primary buttons keep white ink.
        props
            .token_assignments
            .insert(tokens::BUTTON_TEXT, semantic::TEXT_DEFAULT);
        props
            .token_assignments
            .insert(tokens::TEXT_INPUT_TEXT, semantic::TEXT_DEFAULT);
        props
            .token_assignments
            .insert(tokens::MENUITEM_TEXT, semantic::TEXT_DEFAULT);
        props
            .token_assignments
            .insert(tokens::LISTROW_TEXT, semantic::TEXT_DEFAULT);
        props
            .token_assignments
            .insert(tokens::SLIDER_TEXT, semantic::TEXT_DEFAULT);

        props
    }

    /// Projects this editor palette onto the domain-free [`hiraku_petals::PetalsPalette`]
    /// consumed by all `Petals*` controls and semantic [`WidgetStyle`] tokens.
    pub fn to_petals_palette(&self) -> hiraku_petals::PetalsPalette {
        let (
            accent,
            accent_hover,
            accent_pressed,
            button_bg,
            button_bg_hover,
            button_bg_pressed,
            button_bg_disabled,
            button_primary_disabled,
            button_plain_hover,
            button_plain_pressed,
            input_bg,
        ) = if self.is_dark {
            (
                Color::srgb(0.24, 0.52, 0.94),
                Color::srgb(0.30, 0.58, 0.98),
                Color::srgb(0.19, 0.44, 0.84),
                Color::srgb(0.24, 0.255, 0.285),
                Color::srgb(0.295, 0.315, 0.35),
                Color::srgb(0.20, 0.215, 0.24),
                Color::srgba(0.22, 0.235, 0.26, 0.55),
                Color::srgba(0.24, 0.52, 0.94, 0.40),
                Color::srgba(0.32, 0.35, 0.42, 0.40),
                Color::srgba(0.26, 0.29, 0.36, 0.55),
                self.code_bg,
            )
        } else {
            let solid = Color::srgb(0.895, 0.910, 0.935);
            (
                Color::srgb(0.18, 0.48, 0.90),
                Color::srgb(0.14, 0.42, 0.84),
                Color::srgb(0.10, 0.36, 0.78),
                solid,
                Color::srgb(0.845, 0.868, 0.905),
                Color::srgb(0.795, 0.825, 0.870),
                solid.with_alpha(0.55),
                solid.with_alpha(0.65),
                Color::srgb(0.905, 0.922, 0.950),
                Color::srgb(0.855, 0.882, 0.925),
                Color::srgb(0.995, 0.996, 1.0),
            )
        };

        hiraku_petals::PetalsPalette {
            is_dark: self.is_dark,

            accent,
            accent_hover,
            accent_pressed,
            track_off: self.graph_port_bg,
            track_off_hover: self.row_hover,
            border_off: self.panel_border,
            border_off_hover: self.tab_active_border,
            knob_on: Color::WHITE,
            knob_off: self.text_muted,
            checkmark: Color::WHITE,

            button_bg,
            button_bg_hover,
            button_bg_pressed,
            button_bg_disabled,
            button_primary_disabled,
            button_plain_hover,
            button_plain_pressed,
            button_text: self.text_primary,
            button_text_disabled: self.text_primary.with_alpha(0.38),
            button_primary_text: Color::WHITE,
            button_primary_text_disabled: Color::srgba(1.0, 1.0, 1.0, 0.48),
            input_bg,
            input_text: self.text_primary,
            input_text_disabled: self.text_primary.with_alpha(0.38),
            input_cursor: self.code_caret,
            input_selection: self.code_selection_bg,
            input_selection_unfocused: self.code_selection_bg.with_alpha(0.24),

            workbench: self.workspace_bg,
            toolbar: self.toolbar_bg,
            panel: self.panel_bg,
            header: self.panel_header_bg,
            card: self.hub_card_bg,
            field: self.code_bg,
            hover: self.row_hover,
            selected: self.row_selected_bg,
            chip: self.tab_inactive_bg,
            pill: self.hub_sidebar_active,
            notice: self.code_highlight_fn_bg,
            tip: self.code_highlight_module_bg,
            warning: self.row_playing_bg,
            error: self.code_bracket_mismatch_bg,
            overlay: self.hub_modal_bg,
            dialog: self.hub_modal_bg,
            backdrop: self.workspace_bg.with_alpha(0.72),
            context_menu_bg: if self.is_dark {
                hiraku_petals::controls::CONTEXT_MENU_DARK_BG
            } else {
                self.panel_bg
            },

            border_workbench: self.panel_border,
            border_card: self.hub_card_border,
            border_field_assigned: self.field_assigned_border,
            border_field_unassigned: self.field_unassigned_border,
            border_selected: self.row_selected_border,
            border_notice: self.code_highlight_fn_border,
            border_tip: self.code_highlight_module_border,
            border_warning: self.row_playing_border,
            border_error: self.code_bracket_mismatch_border,
            border_overlay: self.hub_modal_border,
            border_dialog: self.hub_modal_border,

            text_primary: self.text_primary,
            text_muted: self.text_muted,
            text_comment: self.text_comment,
            text_placeholder: self.field_unassigned_text,
            text_accent: self.syn_function,
            text_success: self.syn_module,
            text_warning: self.syn_interpolation,
            text_error: self.syn_error,
            text_danger: if self.is_dark {
                colors::ERROR_RED
            } else {
                self.syn_error
            },
        }
    }
}

/// Central theme manager & extensible registry resource.
#[derive(Resource, Clone, Debug)]
pub struct ThemeManager {
    pub preference: ThemePreference,
    pub system_is_dark: bool,
    pub active_id: ThemeId,
    pub active: EditorPalette,
    registry: HashMap<ThemeId, EditorPalette>,
    pub revision: u64,
}

impl Default for ThemeManager {
    fn default() -> Self {
        Self::new(ThemePreference::Dark)
    }
}

impl ThemeManager {
    pub fn new(preference: ThemePreference) -> Self {
        let dark = EditorPalette::dark();
        let bright = EditorPalette::bright();
        let mut registry = HashMap::new();
        registry.insert(ThemeId::Dark, dark.clone());
        registry.insert(ThemeId::Bright, bright);
        let system_is_dark = detect_os_dark_mode();
        let active_id = resolve_theme_id(preference, system_is_dark);
        let active = registry.get(&active_id).cloned().unwrap_or(dark);
        Self {
            preference,
            system_is_dark,
            active_id,
            active,
            registry,
            revision: 1,
        }
    }

    /// Reserved extension point for registering custom themes in the future.
    #[allow(dead_code)]
    pub fn register_theme(&mut self, palette: EditorPalette) {
        self.registry.insert(palette.id.clone(), palette);
    }

    /// Looks up any registered theme palette by ID.
    #[allow(dead_code)]
    pub fn palette(&self, id: &ThemeId) -> Option<&EditorPalette> {
        self.registry.get(id)
    }

    /// Sets the user preference (`Dark`, `Bright`, `FollowSystem`) and re-resolves the active palette.
    pub fn set_preference(&mut self, pref: ThemePreference) -> bool {
        if self.preference == pref {
            return false;
        }
        self.preference = pref;
        self.recompute_active()
    }

    /// Updates the detected OS dark/light state (relevant when `preference == FollowSystem`).
    pub fn set_system_is_dark(&mut self, is_dark: bool) -> bool {
        if self.system_is_dark == is_dark {
            return false;
        }
        self.system_is_dark = is_dark;
        if self.preference == ThemePreference::FollowSystem {
            self.recompute_active()
        } else {
            false
        }
    }

    fn recompute_active(&mut self) -> bool {
        let next_id = resolve_theme_id(self.preference, self.system_is_dark);
        if next_id == self.active_id {
            return false;
        }
        if let Some(pal) = self.registry.get(&next_id).cloned() {
            self.active_id = next_id;
            self.active = pal;
            self.revision = self.revision.wrapping_add(1);
            true
        } else {
            false
        }
    }
}

fn resolve_theme_id(pref: ThemePreference, system_is_dark: bool) -> ThemeId {
    match pref {
        ThemePreference::Dark => ThemeId::Dark,
        ThemePreference::Bright => ThemeId::Bright,
        ThemePreference::FollowSystem => {
            if system_is_dark {
                ThemeId::Dark
            } else {
                ThemeId::Bright
            }
        }
    }
}

/// Best-effort startup detection of OS dark mode before winit delivers `WindowThemeChanged`.
pub fn detect_os_dark_mode() -> bool {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            return text.trim().eq_ignore_ascii_case("dark");
        }
        false
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Build the editor's initial `UiTheme` for a given preference.
pub fn editor_theme_for(pref: ThemePreference) -> ThemeProps {
    let mgr = ThemeManager::new(pref);
    mgr.active.to_feathers_theme()
}

/// Build the editor's default `UiTheme` (dark theme).
#[allow(dead_code)]
pub fn editor_theme() -> ThemeProps {
    create_dark_theme()
}

/// Convert a Bevy sRGB `Color` into a linear RGBA `Vec4` suitable for `UiMaterial` fragment shaders.
pub fn color_to_linear_vec4(color: Color) -> Vec4 {
    let lin = color.to_linear();
    Vec4::new(lin.red, lin.green, lin.blue, lin.alpha)
}

/// Marker component opting an entity out of automatic theme color remapping.
///
/// Used on visual theme thumbnail preview swatches and fixed-contrast badges so Dark/Bright
/// miniature previews stay faithful regardless of which editor theme is currently active.
#[derive(Component, Default, Clone, Copy, Debug)]
#[require(hiraku_petals::PetalsThemeLocked)]
pub struct ThemeLockedColor;

/// Colors are resolved from explicit semantic slots, independent of their previous RGB.
pub type ThemeTokenManaged = hiraku_petals::PetalsThemeManaged;

pub use crate::ui::widgets::tokens::{BorderToken, SurfaceToken, TextToken, WidgetStyle};

#[derive(Resource)]
struct ThemeSyncTracker {
    last_revision: u64,
    prev_palette: EditorPalette,
    dark_canonical: EditorPalette,
}

impl Default for ThemeSyncTracker {
    fn default() -> Self {
        Self {
            last_revision: 0,
            prev_palette: EditorPalette::dark(),
            dark_canonical: EditorPalette::dark(),
        }
    }
}

pub struct EditorThemePlugin;

impl Plugin for EditorThemePlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<hiraku_petals::PetalsThemePlugin>() {
            app.add_plugins(hiraku_petals::PetalsThemePlugin);
        }
        app.init_resource::<ThemeSyncTracker>()
            .add_systems(Update, track_system_window_theme)
            .add_systems(
                PostUpdate,
                sync_editor_theme_colors
                    .before(hiraku_petals::PetalsThemeSystems::ApplyWidgetStyles)
                    .before(UiSystems::Prepare),
            );
    }
}

fn track_system_window_theme(
    mut events: MessageReader<WindowThemeChanged>,
    q_primary: Query<&Window, With<PrimaryWindow>>,
    mut theme: ResMut<ThemeManager>,
) {
    let mut detected: Option<bool> = None;
    for ev in events.read() {
        detected = Some(ev.theme == WindowTheme::Dark);
    }
    if detected.is_none()
        && let Ok(win) = q_primary.single()
        && let Some(wt) = win.window_theme
    {
        detected = Some(wt == WindowTheme::Dark);
    }
    if let Some(is_dark) = detected {
        theme.set_system_is_dark(is_dark);
    }
}

fn remap_color_in_slices(color: Color, from_arr: &[Color], to_arr: &[Color]) -> Option<Color> {
    let src = color.to_srgba();
    if src.alpha < 0.001 {
        return None;
    }
    const CHANNEL_TOLERANCE: f32 = 0.009;
    let mut best: Option<(f32, Srgba, Srgba)> = None;
    for (fc, tc) in from_arr.iter().zip(to_arr.iter()) {
        let f = fc.to_srgba();
        let dr = src.red - f.red;
        let dg = src.green - f.green;
        let db = src.blue - f.blue;
        if dr.abs() < CHANNEL_TOLERANCE
            && dg.abs() < CHANNEL_TOLERANCE
            && db.abs() < CHANNEL_TOLERANCE
        {
            let dist_sq = dr * dr + dg * dg + db * db;
            if best.is_none_or(|(best_d, _, _)| dist_sq < best_d) {
                best = Some((dist_sq, f, tc.to_srgba()));
            }
        }
    }
    let (_, f, t) = best?;
    let alpha = if (src.alpha - f.alpha).abs() < 0.02 {
        t.alpha
    } else {
        src.alpha
    };
    Some(Color::srgba(t.red, t.green, t.blue, alpha))
}

fn remap_surface_color(color: Color, from: &EditorPalette, to: &EditorPalette) -> Option<Color> {
    remap_color_in_slices(color, &from.surface_slots(), &to.surface_slots())
}

fn remap_text_color(color: Color, from: &EditorPalette, to: &EditorPalette) -> Option<Color> {
    remap_color_in_slices(color, &from.text_slots(), &to.text_slots())
}

fn remap_border(border: &mut BorderColor, from: &EditorPalette, to: &EditorPalette) -> bool {
    let mut changed = false;
    for side in [
        &mut border.top,
        &mut border.right,
        &mut border.bottom,
        &mut border.left,
    ] {
        if let Some(next) = remap_surface_color(*side, from, to) {
            *side = next;
            changed = true;
        }
    }
    changed
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn sync_editor_theme_colors(
    mut commands: Commands,
    theme: Res<ThemeManager>,
    mut tracker: ResMut<ThemeSyncTracker>,
    mut ui_theme: ResMut<UiTheme>,
    mut clear_color: ResMut<ClearColor>,
    mut petals_palette: Option<ResMut<hiraku_petals::PetalsPalette>>,
    q_inheritable_text: Query<(Entity, &InheritableThemeTextColor, Option<&ThemeContext>)>,
    mut p_bg: ParamSet<(
        Query<
            &mut BackgroundColor,
            (
                Without<ThemeBackgroundColor>,
                Without<ThemeLockedColor>,
                Without<ThemeTokenManaged>,
            ),
        >,
        Query<
            &mut BackgroundColor,
            (
                Changed<BackgroundColor>,
                Without<ThemeBackgroundColor>,
                Without<ThemeLockedColor>,
                Without<ThemeTokenManaged>,
            ),
        >,
    )>,
    mut p_border: ParamSet<(
        Query<
            &mut BorderColor,
            (
                Without<ThemeBorderColor>,
                Without<ThemeLockedColor>,
                Without<ThemeTokenManaged>,
            ),
        >,
        Query<
            &mut BorderColor,
            (
                Changed<BorderColor>,
                Without<ThemeBorderColor>,
                Without<ThemeLockedColor>,
                Without<ThemeTokenManaged>,
            ),
        >,
    )>,
    mut p_text: ParamSet<(
        Query<
            &mut TextColor,
            (
                Without<ThemeTextColor>,
                Without<ThemedText>,
                Without<ThemeLockedColor>,
                Without<ThemeTokenManaged>,
            ),
        >,
        Query<
            &mut TextColor,
            (
                Changed<TextColor>,
                Without<ThemeTextColor>,
                Without<ThemedText>,
                Without<ThemeLockedColor>,
                Without<ThemeTokenManaged>,
            ),
        >,
    )>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let switched = tracker.last_revision != theme.revision;
    if switched {
        tracker.last_revision = theme.revision;
        ui_theme.0 = theme.active.to_feathers_theme();
        clear_color.0 = theme.active.workspace_bg;
        if let Some(petals) = petals_palette.as_deref_mut() {
            *petals = theme.active.to_petals_palette();
        }

        // `bevy_feathers::theme::update_theme` refreshes `ThemeBackgroundColor`,
        // `ThemeBorderColor`, and `ThemeTextColor`, but does NOT re-propagate
        // `InheritableThemeTextColor` (used by `FeathersButton`, `FeathersToolButton`, and
        // `FeathersTextInputContainer`). Re-propagate it here so button/input text updates
        // instantaneously on Dark <-> Bright switches across all primary and secondary windows.
        for (ent, InheritableThemeTextColor(token), ctx) in &q_inheritable_text {
            let context = ctx.map(|tc| tc.0).unwrap_or(SurfaceLevel::Base);
            let color = ui_theme.0.context_color(token, context);
            commands.entity(ent).insert(Propagate(TextColor(color)));
        }

        let from = &tracker.prev_palette;
        let to = &theme.active;
        if from.id != to.id {
            for mut bg in &mut p_bg.p0() {
                if let Some(next) = remap_surface_color(bg.0, from, to) {
                    bg.0 = next;
                }
            }
            for mut border in &mut p_border.p0() {
                remap_border(&mut border, from, to);
            }
            for mut text in &mut p_text.p0() {
                if let Some(next) = remap_text_color(text.0, from, to) {
                    text.0 = next;
                }
            }
        }
        tracker.prev_palette = theme.active.clone();
        redraw.write(RequestRedraw);
        return;
    }

    // While a non-dark theme (e.g. Bright) is active, remap any freshly spawned or mutated UI
    // nodes that wrote canonical dark `colors::*` constants before this frame renders.
    if theme.active_id != ThemeId::Dark {
        let from = &tracker.dark_canonical;
        let to = &theme.active;
        for mut bg in &mut p_bg.p1() {
            if let Some(next) = remap_surface_color(bg.0, from, to) {
                bg.0 = next;
            }
        }
        for mut border in &mut p_border.p1() {
            remap_border(&mut border, from, to);
        }
        for mut text in &mut p_text.p1() {
            if let Some(next) = remap_text_color(text.0, from, to) {
                text.0 = next;
            }
        }
    }
}

pub mod colors {
    use bevy::prelude::*;

    pub const WORKSPACE_BG: Color = Color::srgb(0.085, 0.088, 0.096);
    pub const TOOLBAR_BG: Color = Color::srgb(0.11, 0.115, 0.125);
    pub const PANEL_BG: Color = Color::srgb(0.125, 0.13, 0.142);
    pub const PANEL_HEADER_BG: Color = Color::srgb(0.145, 0.152, 0.165);
    pub const PANEL_BORDER: Color = Color::srgb(0.21, 0.22, 0.24);
    pub const SPLITTER_BG: Color = Color::srgb(0.075, 0.078, 0.085);
    pub const SPLITTER_HOVER: Color = Color::srgb(0.28, 0.56, 0.92);

    // Hub Start Screen palette tokens
    pub const HUB_CANVAS_BG: Color = Color::srgb(0.067, 0.071, 0.078);
    pub const HUB_CARD_BG: Color = Color::srgb(0.094, 0.098, 0.110);
    pub const HUB_CARD_BORDER: Color = Color::srgb(0.155, 0.165, 0.188);
    pub const HUB_SIDEBAR_ACTIVE: Color = Color::srgb(0.155, 0.168, 0.198);
    pub const HUB_SIDEBAR_HOVER: Color = Color::srgb(0.125, 0.135, 0.158);
    pub const HUB_ROW_HOVER: Color = Color::srgb(0.125, 0.133, 0.152);
    pub const HUB_ROW_BORDER: Color = Color::srgb(0.135, 0.143, 0.162);
    pub const HUB_MODAL_BG: Color = Color::srgb(0.112, 0.118, 0.132);
    pub const HUB_MODAL_BORDER: Color = Color::srgb(0.22, 0.235, 0.27);

    pub const ROW_HOVER: Color = Color::srgb(0.175, 0.185, 0.205);
    pub const ROW_SELECTED_BG: Color = Color::srgb(0.16, 0.24, 0.36);
    pub const ROW_SELECTED_BORDER: Color = Color::srgb(0.32, 0.62, 0.98);
    pub const ROW_PLAYING_BG: Color = Color::srgba(0.46, 0.44, 0.16, 0.26);
    pub const ROW_PLAYING_BORDER: Color = Color::srgb(0.76, 0.72, 0.28);

    pub const FIELD_UNASSIGNED_TEXT: Color = Color::srgb(0.42, 0.45, 0.50);
    pub const FIELD_ASSIGNED_BORDER: Color = Color::srgb(0.30, 0.36, 0.46);
    pub const FIELD_UNASSIGNED_BORDER: Color = Color::srgb(0.18, 0.19, 0.21);

    pub const TAB_ACTIVE_BG: Color = Color::srgb(0.165, 0.245, 0.365);
    pub const TAB_INACTIVE_BG: Color = Color::srgb(0.13, 0.135, 0.148);
    pub const TAB_ACTIVE_BORDER: Color = Color::srgb(0.35, 0.65, 0.98);

    pub const GRAPH_BG: Color = Color::srgb(0.082, 0.086, 0.094);
    pub const GRAPH_GRID_MINOR: Color = Color::srgba(0.15, 0.158, 0.172, 0.42);
    pub const GRAPH_GRID_MAJOR: Color = Color::srgba(0.22, 0.232, 0.252, 0.58);
    pub const GRAPH_NODE_BG: Color = Color::srgb(0.145, 0.152, 0.165);
    pub const GRAPH_NODE_BORDER: Color = Color::srgb(0.26, 0.275, 0.30);
    pub const GRAPH_NODE_ACTIVE_BORDER: Color = Color::srgb(0.42, 0.78, 0.45);
    pub const GRAPH_NODE_SELECTED_BORDER: Color = Color::srgb(0.34, 0.64, 0.98);
    pub const GRAPH_FOLDER_BG: Color = Color::srgb(0.132, 0.14, 0.152);
    pub const GRAPH_PORT_BG: Color = Color::srgb(0.11, 0.116, 0.128);

    pub const WIRE_DIRECT: Color = Color::srgba(0.68, 0.72, 0.80, 0.86);
    pub const WIRE_CONDITIONAL: Color = Color::srgba(0.42, 0.85, 0.50, 0.94);
    pub const WIRE_CALL: Color = Color::srgba(0.38, 0.76, 0.98, 0.94);
    pub const CALL_CYAN: Color = Color::srgb(0.38, 0.76, 0.98);
    pub const TEXT_PRIMARY: Color = Color::srgb(0.92, 0.93, 0.95);
    pub const TEXT_MUTED: Color = Color::srgb(0.56, 0.59, 0.65);
    pub const TEXT_COMMENT: Color = Color::srgb(0.50, 0.53, 0.58);
    pub const INDENT_GUIDE: Color = Color::srgb(0.26, 0.28, 0.32);

    pub const PLAY_GREEN: Color = Color::srgb(0.42, 0.82, 0.46);
    pub const PAUSE_AMBER: Color = Color::srgb(0.92, 0.72, 0.32);
    pub const ERROR_RED: Color = Color::srgb(0.94, 0.40, 0.40);
    pub const DIRTY_DOT: Color = Color::srgb(0.95, 0.75, 0.32);

    pub const CMD_PARALLEL: Color = Color::srgb(0.28, 0.82, 0.88);
    pub const CMD_SEQUENCE: Color = Color::srgb(0.70, 0.56, 0.96);
    pub const CMD_AWAIT: Color = Color::srgb(0.36, 0.84, 0.76);
    pub const CMD_ACTION: Color = Color::srgb(0.56, 0.78, 0.96);
    pub const CMD_DECLARATION: Color = Color::srgb(0.56, 0.60, 0.68);

    // Code Editor syntax highlighting palette (refined dark IDE colors)
    pub const CODE_BG: Color = Color::srgb(0.098, 0.103, 0.114);
    pub const CODE_GUTTER_BG: Color = Color::srgb(0.088, 0.092, 0.102);
    pub const CODE_ACTIVE_LINE_BG: Color = Color::srgba(0.24, 0.30, 0.42, 0.22);
    pub const CODE_SELECTION_BG: Color = Color::srgba(0.24, 0.49, 0.84, 0.42);
    pub const CODE_HIGHLIGHT_MODULE_BG: Color = Color::srgba(0.24, 0.72, 0.54, 0.22);
    pub const CODE_HIGHLIGHT_MODULE_BORDER: Color = Color::srgba(0.44, 0.84, 0.66, 0.55);
    pub const CODE_HIGHLIGHT_FN_BG: Color = Color::srgba(0.28, 0.58, 0.92, 0.22);
    pub const CODE_HIGHLIGHT_FN_BORDER: Color = Color::srgba(0.45, 0.74, 0.98, 0.55);
    pub const CODE_HIGHLIGHT_WRITE_BG: Color = Color::srgba(0.32, 0.56, 0.88, 0.24);
    pub const CODE_HIGHLIGHT_WRITE_BORDER: Color = Color::srgba(0.54, 0.76, 0.98, 0.52);
    pub const CODE_HIGHLIGHT_READ_BG: Color = Color::srgba(0.56, 0.64, 0.78, 0.16);
    pub const CODE_HIGHLIGHT_READ_BORDER: Color = Color::srgba(0.68, 0.74, 0.86, 0.34);
    pub const CODE_BRACKET_MATCH_BG: Color = Color::srgba(0.38, 0.62, 0.96, 0.22);
    pub const CODE_BRACKET_MATCH_BORDER: Color = Color::srgba(0.56, 0.78, 1.0, 0.65);
    pub const CODE_BRACKET_MISMATCH_BG: Color = Color::srgba(0.92, 0.28, 0.28, 0.24);
    pub const CODE_BRACKET_MISMATCH_BORDER: Color = Color::srgba(0.98, 0.42, 0.42, 0.78);
    pub const CODE_CARET: Color = Color::srgb(0.86, 0.92, 1.0);
    pub const SYN_PLAIN: Color = Color::srgb(0.86, 0.88, 0.92);
    pub const SYN_KEYWORD: Color = Color::srgb(0.78, 0.56, 0.92);
    pub const SYN_TYPE: Color = Color::srgb(0.36, 0.80, 0.74);
    pub const SYN_FUNCTION: Color = Color::srgb(0.45, 0.74, 0.98);
    pub const SYN_METHOD: Color = Color::srgb(0.50, 0.82, 0.98);
    pub const SYN_VARIABLE: Color = Color::srgb(0.88, 0.90, 0.94);
    pub const SYN_PROPERTY: Color = Color::srgb(0.64, 0.84, 0.96);
    pub const SYN_MODULE: Color = Color::srgb(0.44, 0.84, 0.66);
    pub const SYN_STRING: Color = Color::srgb(0.85, 0.64, 0.48);
    pub const SYN_INTERPOLATION: Color = Color::srgb(0.95, 0.78, 0.44);
    pub const SYN_NUMBER: Color = Color::srgb(0.72, 0.84, 0.60);
    pub const SYN_DURATION: Color = Color::srgb(0.84, 0.76, 0.48);
    pub const SYN_BOOLEAN: Color = Color::srgb(0.92, 0.46, 0.68);
    pub const SYN_COMMENT: Color = Color::srgb(0.46, 0.50, 0.56);
    pub const SYN_OPERATOR: Color = Color::srgb(0.74, 0.78, 0.84);
    pub const SYN_PUNCTUATION: Color = Color::srgb(0.62, 0.66, 0.72);
    pub const SYN_ERROR: Color = Color::srgb(0.96, 0.42, 0.42);
    pub const SYN_INLAY_TYPE: Color = Color::srgb(0.40, 0.63, 0.66);
    pub const SYN_INLAY_PARAM: Color = Color::srgb(0.58, 0.57, 0.70);
}

pub fn command_accent(kind: CommandKind) -> Color {
    match kind {
        CommandKind::Comment => colors::TEXT_COMMENT,
        CommandKind::Dialogue => Color::srgb(0.45, 0.76, 0.98),
        CommandKind::Background => Color::srgb(0.92, 0.76, 0.42),
        CommandKind::Picture => Color::srgb(0.95, 0.68, 0.36),
        CommandKind::Character => Color::srgb(0.95, 0.62, 0.38),
        CommandKind::Camera => Color::srgb(0.46, 0.82, 0.94),
        CommandKind::Stage => Color::srgb(0.62, 0.72, 0.98),
        CommandKind::Effect => Color::srgb(0.92, 0.54, 0.86),
        CommandKind::Movie => Color::srgb(0.92, 0.48, 0.56),
        CommandKind::Audio => Color::srgb(0.76, 0.58, 0.96),
        CommandKind::Choice | CommandKind::ChoiceOption => Color::srgb(0.68, 0.50, 0.96),
        CommandKind::Wait => Color::srgb(0.44, 0.84, 0.78),
        CommandKind::Navigate => Color::srgb(0.45, 0.84, 0.50),
        CommandKind::Variable => Color::srgb(0.84, 0.66, 0.96),
        CommandKind::Storage => Color::srgb(0.56, 0.82, 0.64),
        CommandKind::Ui => Color::srgb(0.66, 0.74, 0.86),
        CommandKind::ControlFlow => Color::srgb(0.92, 0.56, 0.68),
        CommandKind::Parallel => colors::CMD_PARALLEL,
        CommandKind::Sequence => colors::CMD_SEQUENCE,
        CommandKind::AwaitTask => colors::CMD_AWAIT,
        CommandKind::Action => colors::CMD_ACTION,
        CommandKind::Declaration => colors::CMD_DECLARATION,
        CommandKind::Raw => Color::srgb(0.68, 0.71, 0.76),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_tokens_survive_palette_collisions() {
        let mut app = App::new();
        app.insert_resource(ThemeManager::default())
            .insert_resource(UiTheme(editor_theme()))
            .insert_resource(ClearColor::default())
            .add_message::<WindowThemeChanged>()
            .add_message::<RequestRedraw>()
            .add_plugins(EditorThemePlugin);
        let entity = app
            .world_mut()
            .spawn(WidgetStyle {
                text: Some(TextToken::Primary),
                ..WidgetStyle::card()
            })
            .id();
        let check = |app: &mut App| {
            app.update();
            let world = app.world();
            let p = &world.resource::<ThemeManager>().active;
            let target = world.entity(entity);
            assert!(target.contains::<ThemeTokenManaged>());
            assert_eq!(target.get::<BackgroundColor>().unwrap().0, p.hub_card_bg);
            assert_eq!(target.get::<BorderColor>().unwrap().top, p.hub_card_border);
            assert_eq!(target.get::<TextColor>().unwrap().0, p.text_primary);
        };
        check(&mut app);
        app.world_mut()
            .resource_mut::<ThemeManager>()
            .set_preference(ThemePreference::Bright);
        check(&mut app);
        {
            let mut theme = app.world_mut().resource_mut::<ThemeManager>();
            theme.active.id = ThemeId::Custom("High contrast".into());
            theme.active_id = theme.active.id.clone();
            theme.active.hub_card_bg = colors::PANEL_BG;
            theme.active.hub_card_border = colors::WORKSPACE_BG;
            theme.active.text_primary = colors::TEXT_MUTED;
            theme.revision += 1;
        }
        check(&mut app);
        check(&mut app);
        app.world_mut()
            .entity_mut(entity)
            .insert(WidgetStyle::chip(true));
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(entity).unwrap().0,
            app.world()
                .resource::<ThemeManager>()
                .active
                .row_selected_bg
        );
    }

    fn relative_luminance(c: Color) -> f32 {
        let lin = c.to_linear();
        0.2126 * lin.red + 0.7152 * lin.green + 0.0722 * lin.blue
    }

    fn contrast_ratio(a: Color, b: Color) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn theme_manager_switches_dark_bright_follow_system_and_supports_custom_registry() {
        let mut mgr = ThemeManager::new(ThemePreference::Dark);
        assert_eq!(mgr.active_id, ThemeId::Dark);
        assert!(mgr.active.is_dark);

        assert!(mgr.set_preference(ThemePreference::Bright));
        assert_eq!(mgr.active_id, ThemeId::Bright);
        assert!(!mgr.active.is_dark);

        // FollowSystem resolves according to system_is_dark.
        mgr.system_is_dark = true;
        assert!(mgr.set_preference(ThemePreference::FollowSystem));
        assert_eq!(mgr.active_id, ThemeId::Dark);
        assert!(mgr.set_system_is_dark(false));
        assert_eq!(mgr.active_id, ThemeId::Bright);

        // Bidirectional surface & text color remapping preserves exact dark/bright tokens.
        let dark = EditorPalette::dark();
        let bright = EditorPalette::bright();
        let mapped_bg = remap_surface_color(colors::PANEL_BG, &dark, &bright).unwrap();
        assert_eq!(mapped_bg, bright.panel_bg);
        let roundtrip_bg = remap_surface_color(mapped_bg, &bright, &dark).unwrap();
        assert_eq!(roundtrip_bg, colors::PANEL_BG);

        let mapped_text = remap_text_color(colors::TEXT_PRIMARY, &dark, &bright).unwrap();
        assert_eq!(mapped_text, bright.text_primary);
        let roundtrip_text = remap_text_color(mapped_text, &bright, &dark).unwrap();
        assert_eq!(roundtrip_text, colors::TEXT_PRIMARY);

        // Regression guard (Bug B): dark `TEXT_PRIMARY` (`srgb(0.92, 0.93, 0.95)`) must NEVER
        // collide with `bright.workspace_bg` (`srgb(0.925, 0.935, 0.952)`) when switching
        // Bright -> Dark on the same frame that freshly-spawned dark text is emitted.
        assert_eq!(
            remap_text_color(colors::TEXT_PRIMARY, &bright, &dark),
            None,
            "freshly spawned dark TEXT_PRIMARY must not be remapped to black"
        );

        // Reserved custom theme registration API works cleanly.
        let mut custom = EditorPalette::dark();
        custom.id = ThemeId::Custom("solarized".to_string());
        custom.name = "Solarized".to_string();
        mgr.register_theme(custom);
        assert!(
            mgr.palette(&ThemeId::Custom("solarized".to_string()))
                .is_some()
        );
    }

    #[test]
    fn inlay_hint_tokens_are_distinct_legible_and_remap_without_collision() {
        let dark = EditorPalette::dark();
        let bright = EditorPalette::bright();
        assert_eq!(dark.inlay_type_fg, colors::SYN_INLAY_TYPE);
        assert_eq!(dark.inlay_param_fg, colors::SYN_INLAY_PARAM);

        for palette in [&dark, &bright] {
            let type_ratio = contrast_ratio(palette.inlay_type_fg, palette.code_bg);
            let param_ratio = contrast_ratio(palette.inlay_param_fg, palette.code_bg);
            let plain_ratio = contrast_ratio(palette.syn_plain, palette.code_bg);
            assert!(
                type_ratio >= 4.5 && type_ratio < plain_ratio,
                "{} inlay_type_fg contrast ({type_ratio:.2}) must be legible (>=4.5) yet softer than syn_plain ({plain_ratio:.2})",
                palette.name
            );
            assert!(
                param_ratio >= 4.5 && param_ratio < plain_ratio,
                "{} inlay_param_fg contrast ({param_ratio:.2}) must be legible (>=4.5) yet softer than syn_plain ({plain_ratio:.2})",
                palette.name
            );

            // Ensure inlay tokens never collide (within CHANNEL_TOLERANCE = 0.009) with real syntax tokens.
            let check_distinct = |a: Color, b: Color, label: &str| {
                let sa = a.to_srgba();
                let sb = b.to_srgba();
                let max_channel_diff = (sa.red - sb.red)
                    .abs()
                    .max((sa.green - sb.green).abs())
                    .max((sa.blue - sb.blue).abs());
                assert!(
                    max_channel_diff >= 0.03,
                    "{} {label} too close in sRGB: {sa:?} vs {sb:?}",
                    palette.name
                );
            };
            check_distinct(palette.inlay_type_fg, palette.syn_type, "inlay_type vs syn_type");
            check_distinct(palette.inlay_type_fg, palette.inlay_param_fg, "inlay_type vs inlay_param");
            check_distinct(palette.inlay_param_fg, palette.syn_variable, "inlay_param vs syn_variable");
            check_distinct(palette.inlay_param_fg, palette.syn_plain, "inlay_param vs syn_plain");
        }

        // Bidirectional Dark <-> Bright remapping must hit exact inlay slots without colliding.
        assert_eq!(
            remap_text_color(colors::SYN_INLAY_TYPE, &dark, &bright),
            Some(bright.inlay_type_fg)
        );
        assert_eq!(
            remap_text_color(bright.inlay_type_fg, &bright, &dark),
            Some(colors::SYN_INLAY_TYPE)
        );
        assert_eq!(
            remap_text_color(colors::SYN_INLAY_PARAM, &dark, &bright),
            Some(bright.inlay_param_fg)
        );
        assert_eq!(
            remap_text_color(bright.inlay_param_fg, &bright, &dark),
            Some(colors::SYN_INLAY_PARAM)
        );
    }

    #[test]
    fn dark_and_bright_palettes_meet_legible_contrast_ratios() {
        for palette in [EditorPalette::dark(), EditorPalette::bright()] {
            for surface in [
                palette.workspace_bg,
                palette.toolbar_bg,
                palette.panel_bg,
                palette.panel_header_bg,
                palette.hub_card_bg,
                palette.code_bg,
            ] {
                let primary_ratio = contrast_ratio(palette.text_primary, surface);
                assert!(
                    primary_ratio >= 7.0,
                    "{} primary text contrast too low: {primary_ratio:.2}",
                    palette.name
                );
                let muted_ratio = contrast_ratio(palette.text_muted, surface);
                assert!(
                    muted_ratio >= 3.2,
                    "{} muted text contrast too low: {muted_ratio:.2}",
                    palette.name
                );
            }
        }
    }

    #[test]
    fn editor_theme_plugin_remaps_live_ui_propagates_feathers_text_and_respects_locked_swatches() {
        let mut app = App::new();
        app.insert_resource(ThemeManager::new(ThemePreference::Dark))
            .insert_resource(UiTheme(editor_theme_for(ThemePreference::Dark)))
            .insert_resource(ClearColor(colors::WORKSPACE_BG))
            .add_message::<WindowThemeChanged>()
            .add_message::<RequestRedraw>()
            .add_plugins(EditorThemePlugin);

        let ent = app
            .world_mut()
            .spawn((
                BackgroundColor(colors::PANEL_BG),
                BorderColor::all(colors::PANEL_BORDER),
                TextColor(colors::TEXT_PRIMARY),
            ))
            .id();
        let locked_swatch = app
            .world_mut()
            .spawn((
                BackgroundColor(colors::PANEL_BG),
                TextColor(colors::TEXT_PRIMARY),
                ThemeLockedColor,
            ))
            .id();
        let feathers_btn = app
            .world_mut()
            .spawn(InheritableThemeTextColor(tokens::BUTTON_TEXT))
            .id();

        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(ent).unwrap().0,
            colors::PANEL_BG
        );

        // Switch to Bright theme: existing UI nodes remap automatically, locked swatches stay
        // dark, and Feathers button inheritable text propagates Bright's dark ink.
        app.world_mut()
            .resource_mut::<ThemeManager>()
            .set_preference(ThemePreference::Bright);
        app.update();
        let bright = EditorPalette::bright();
        assert_eq!(
            app.world().get::<BackgroundColor>(ent).unwrap().0,
            bright.panel_bg
        );
        assert_eq!(
            app.world().get::<TextColor>(ent).unwrap().0,
            bright.text_primary
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(locked_swatch).unwrap().0,
            colors::PANEL_BG
        );
        assert_eq!(
            app.world().get::<TextColor>(locked_swatch).unwrap().0,
            colors::TEXT_PRIMARY
        );
        assert_eq!(
            app.world()
                .get::<Propagate<TextColor>>(feathers_btn)
                .unwrap()
                .0
                .0,
            bright.text_primary
        );

        // Newly spawned dark-token node while Bright is active also remaps on the same frame.
        let ent2 = app
            .world_mut()
            .spawn(BackgroundColor(colors::PANEL_BG))
            .id();
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(ent2).unwrap().0,
            bright.panel_bg
        );

        // Switch back to Dark AND spawn a fresh Settings text node with dark TEXT_PRIMARY on
        // the exact same frame (reproduces Bug B): text must stay white, never black!
        app.world_mut()
            .resource_mut::<ThemeManager>()
            .set_preference(ThemePreference::Dark);
        let freshly_rebuilt_settings_text =
            app.world_mut().spawn(TextColor(colors::TEXT_PRIMARY)).id();
        app.update();
        assert_eq!(
            app.world().get::<BackgroundColor>(ent).unwrap().0,
            colors::PANEL_BG
        );
        assert_eq!(
            app.world().get::<BackgroundColor>(ent2).unwrap().0,
            colors::PANEL_BG
        );
        assert_eq!(
            app.world().get::<TextColor>(ent).unwrap().0,
            colors::TEXT_PRIMARY
        );
        assert_eq!(
            app.world()
                .get::<TextColor>(freshly_rebuilt_settings_text)
                .unwrap()
                .0,
            colors::TEXT_PRIMARY
        );
        // Feathers button inheritable text switches back from dark ink to dark-theme light ink!
        let dark_btn_text = app
            .world()
            .get::<Propagate<TextColor>>(feathers_btn)
            .unwrap()
            .0
            .0;
        assert!(
            relative_luminance(dark_btn_text) > 0.5,
            "Dark theme button text should be light, got {dark_btn_text:?}"
        );
    }
}
