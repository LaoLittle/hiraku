//! Editor design tokens and color helpers layered on top of official `bevy_feathers` dark theme.

use bevy::feathers::dark_theme::create_dark_theme;
use bevy::feathers::theme::ThemeProps;
use bevy::prelude::*;

use crate::model::CommandKind;

/// Build the editor's `UiTheme` starting from Bevy's official Feathers dark theme.
pub fn editor_theme() -> ThemeProps {
    create_dark_theme()
}

/// Convert a Bevy sRGB `Color` into a linear RGBA `Vec4` suitable for `UiMaterial` fragment shaders.
pub fn color_to_linear_vec4(color: Color) -> Vec4 {
    let lin = color.to_linear();
    Vec4::new(lin.red, lin.green, lin.blue, lin.alpha)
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
    pub const SYN_BOOLEAN: Color = Color::srgb(0.86, 0.58, 0.44);
    pub const SYN_COMMENT: Color = Color::srgb(0.46, 0.50, 0.56);
    pub const SYN_OPERATOR: Color = Color::srgb(0.74, 0.78, 0.84);
    pub const SYN_PUNCTUATION: Color = Color::srgb(0.62, 0.66, 0.72);
    pub const SYN_ERROR: Color = Color::srgb(0.96, 0.42, 0.42);
}

pub fn command_accent(kind: CommandKind) -> Color {
    match kind {
        CommandKind::Comment => colors::TEXT_COMMENT,
        CommandKind::Dialogue => Color::srgb(0.45, 0.76, 0.98),
        CommandKind::Background => Color::srgb(0.92, 0.76, 0.42),
        CommandKind::Character => Color::srgb(0.95, 0.62, 0.38),
        CommandKind::Audio => Color::srgb(0.76, 0.58, 0.96),
        CommandKind::Choice | CommandKind::ChoiceOption => Color::srgb(0.68, 0.50, 0.96),
        CommandKind::Wait => Color::srgb(0.44, 0.84, 0.78),
        CommandKind::Navigate => Color::srgb(0.45, 0.84, 0.50),
        CommandKind::Variable => Color::srgb(0.84, 0.66, 0.96),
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
