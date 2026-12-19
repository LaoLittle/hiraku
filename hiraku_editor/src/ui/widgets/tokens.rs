use crate::theme::EditorPalette;
pub use crate::theme::ThemeTokenManaged;
use bevy::prelude::*;

pub const GAP: f32 = 6.;
pub const PADDING: f32 = 10.;
pub const RADIUS: f32 = 5.;
pub const BODY_SIZE: f32 = 13.;
pub const SMALL_SIZE: f32 = 11.;
pub const TITLE_SIZE: f32 = 15.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceToken {
    Workbench,
    Toolbar,
    Panel,
    Header,
    Card,
    Field,
    Row,
    Hover,
    Selected,
    Chip,
    SelectedChip,
    Pill,
    Notice,
    Tip,
    Warning,
    Error,
    Overlay,
    Dialog,
    Backdrop,
    SwitchOn,
    SwitchOff,
    SwitchKnobOn,
    SwitchKnobOff,
}
impl SurfaceToken {
    pub fn resolve(self, p: &EditorPalette) -> Color {
        match self {
            Self::Workbench => p.workspace_bg,
            Self::Toolbar => p.toolbar_bg,
            Self::Panel => p.panel_bg,
            Self::Header => p.panel_header_bg,
            Self::Card => p.hub_card_bg,
            Self::Field => p.code_bg,
            Self::Row => Color::NONE,
            Self::Hover => p.row_hover,
            Self::Selected | Self::SelectedChip => p.row_selected_bg,
            Self::Chip => p.tab_inactive_bg,
            Self::Pill => p.hub_sidebar_active,
            Self::Notice => p.code_highlight_fn_bg,
            Self::Tip => p.code_highlight_module_bg,
            Self::Warning => p.row_playing_bg,
            Self::Error => p.code_bracket_mismatch_bg,
            Self::Overlay | Self::Dialog => p.hub_modal_bg,
            Self::Backdrop => p.workspace_bg.with_alpha(0.72),
            Self::SwitchOn => Color::srgb(0.24, 0.52, 0.94),
            Self::SwitchOff => p.graph_port_bg,
            Self::SwitchKnobOn => Color::WHITE,
            Self::SwitchKnobOff => p.text_muted,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderToken {
    Workbench,
    Card,
    FieldAssigned,
    FieldUnassigned,
    Row,
    Selected,
    Chip,
    Pill,
    Notice,
    Tip,
    Warning,
    Error,
    Overlay,
    Dialog,
    SwitchOn,
}
impl BorderToken {
    pub fn resolve(self, p: &EditorPalette) -> Color {
        match self {
            Self::Workbench | Self::Chip | Self::Pill => p.panel_border,
            Self::Card => p.hub_card_border,
            Self::FieldAssigned => p.field_assigned_border,
            Self::FieldUnassigned => p.field_unassigned_border,
            Self::Row => Color::NONE,
            Self::Selected => p.row_selected_border,
            Self::Notice => p.code_highlight_fn_border,
            Self::Tip => p.code_highlight_module_border,
            Self::Warning => p.row_playing_border,
            Self::Error => p.code_bracket_mismatch_border,
            Self::Overlay | Self::Dialog => p.hub_modal_border,
            Self::SwitchOn => Color::srgb(0.24, 0.52, 0.94),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextToken {
    Primary,
    Muted,
    Comment,
    Placeholder,
    Accent,
    Success,
    Warning,
    Error,
}
impl TextToken {
    pub fn resolve(self, p: &EditorPalette) -> Color {
        match self {
            Self::Primary => p.text_primary,
            Self::Muted => p.text_muted,
            Self::Comment => p.text_comment,
            Self::Placeholder => p.field_unassigned_text,
            Self::Accent => p.syn_function,
            Self::Success => p.syn_module,
            Self::Warning => p.syn_interpolation,
            Self::Error => p.syn_error,
        }
    }
}
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[require(ThemeTokenManaged)]
pub struct WidgetStyle {
    pub surface: Option<SurfaceToken>,
    pub border: Option<BorderToken>,
    pub text: Option<TextToken>,
}
impl WidgetStyle {
    pub fn frame(surface: SurfaceToken, border: BorderToken) -> Self {
        Self {
            surface: Some(surface),
            border: Some(border),
            text: None,
        }
    }
    pub fn ink(text: TextToken) -> Self {
        Self {
            text: Some(text),
            ..default()
        }
    }
    pub fn card() -> Self {
        Self::frame(SurfaceToken::Card, BorderToken::Card)
    }
    pub fn input_field(assigned: bool) -> Self {
        Self::frame(
            SurfaceToken::Field,
            if assigned {
                BorderToken::FieldAssigned
            } else {
                BorderToken::FieldUnassigned
            },
        )
    }
    pub fn chip(selected: bool) -> Self {
        if selected {
            Self::frame(SurfaceToken::SelectedChip, BorderToken::Selected)
        } else {
            Self::frame(SurfaceToken::Chip, BorderToken::Chip)
        }
    }
    pub fn overlay_panel() -> Self {
        Self::frame(SurfaceToken::Overlay, BorderToken::Overlay)
    }
    pub fn dialog() -> Self {
        Self::frame(SurfaceToken::Dialog, BorderToken::Dialog)
    }
}
