//! Semantic design tokens, reactive theme palette, and widget style sync for `hiraku_petals`.

use bevy::{prelude::*, ui::UiSystems};

/// Default inter-element spacing in logical pixels.
pub const GAP: f32 = 6.0;
/// Default card/container padding in logical pixels.
pub const PADDING: f32 = 10.0;
/// Default corner radius for controls and frames in logical pixels.
pub const RADIUS: f32 = 5.0;
/// Standard body label font size in logical pixels.
pub const BODY_SIZE: f32 = 13.0;
/// Compact / badge / secondary label font size in logical pixels.
pub const SMALL_SIZE: f32 = 11.0;
/// Section title / icon font size in logical pixels.
pub const TITLE_SIZE: f32 = 15.0;

/// Marker placed on every styled UI node owned by `hiraku_petals` so external
/// theme remappers skip them and let `PetalsPlugin` drive colors via [`PetalsPalette`].
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct PetalsThemeManaged;

/// Marker opting an entity out of automatic [`WidgetStyle`] palette resolution
/// (for fixed-contrast swatches or previews).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct PetalsThemeLocked;

/// Ordering set for `Petals` theme application in [`PostUpdate`].
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PetalsThemeSystems {
    /// Applies [`WidgetStyle`] tokens against the current [`PetalsPalette`].
    ApplyWidgetStyles,
}

/// Complete semantic color palette consumed by all `Petals*` controls and [`WidgetStyle`] tokens.
///
/// Hosts update this resource whenever the active color theme changes; every `Petals*` control
/// and [`WidgetStyle`] entity automatically re-applies its visuals on [`Res<PetalsPalette>`] change.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PetalsPalette {
    pub is_dark: bool,

    // Interactive accent & binary control colors
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub track_off: Color,
    pub track_off_hover: Color,
    pub border_off: Color,
    pub border_off_hover: Color,
    pub knob_on: Color,
    pub knob_off: Color,
    pub checkmark: Color,

    // Button & text input interaction colors
    pub button_bg: Color,
    pub button_bg_hover: Color,
    pub button_bg_pressed: Color,
    pub button_bg_disabled: Color,
    pub button_primary_disabled: Color,
    pub button_plain_hover: Color,
    pub button_plain_pressed: Color,
    pub button_text: Color,
    pub button_text_disabled: Color,
    pub button_primary_text: Color,
    pub button_primary_text_disabled: Color,
    pub input_bg: Color,
    pub input_text: Color,
    pub input_text_disabled: Color,
    pub input_cursor: Color,
    pub input_selection: Color,
    pub input_selection_unfocused: Color,

    // Semantic surfaces
    pub workbench: Color,
    pub toolbar: Color,
    pub panel: Color,
    pub header: Color,
    pub card: Color,
    pub field: Color,
    pub hover: Color,
    pub selected: Color,
    pub chip: Color,
    pub pill: Color,
    pub notice: Color,
    pub tip: Color,
    pub warning: Color,
    pub error: Color,
    pub overlay: Color,
    pub dialog: Color,
    pub backdrop: Color,
    pub context_menu_bg: Color,

    // Semantic borders
    pub border_workbench: Color,
    pub border_card: Color,
    pub border_field_assigned: Color,
    pub border_field_unassigned: Color,
    pub border_selected: Color,
    pub border_notice: Color,
    pub border_tip: Color,
    pub border_warning: Color,
    pub border_error: Color,
    pub border_overlay: Color,
    pub border_dialog: Color,

    // Semantic text colors
    pub text_primary: Color,
    pub text_muted: Color,
    pub text_comment: Color,
    pub text_placeholder: Color,
    pub text_accent: Color,
    pub text_success: Color,
    pub text_warning: Color,
    pub text_error: Color,
    pub text_danger: Color,
}

impl Default for PetalsPalette {
    fn default() -> Self {
        Self::dark()
    }
}

impl PetalsPalette {
    /// Built-in dark desktop design palette.
    pub const fn dark() -> Self {
        let workspace = Color::srgb(0.085, 0.088, 0.096);
        let panel_border = Color::srgb(0.21, 0.22, 0.24);
        let modal_bg = Color::srgb(0.112, 0.118, 0.132);
        let modal_border = Color::srgb(0.22, 0.235, 0.27);
        let text_muted = Color::srgb(0.56, 0.59, 0.65);

        Self {
            is_dark: true,

            accent: Color::srgb(0.24, 0.52, 0.94),
            accent_hover: Color::srgb(0.30, 0.58, 0.98),
            accent_pressed: Color::srgb(0.19, 0.44, 0.84),
            track_off: Color::srgb(0.11, 0.116, 0.128),
            track_off_hover: Color::srgb(0.175, 0.185, 0.205),
            border_off: panel_border,
            border_off_hover: Color::srgb(0.35, 0.65, 0.98),
            knob_on: Color::WHITE,
            knob_off: text_muted,
            checkmark: Color::WHITE,

            button_bg: Color::srgb(0.24, 0.255, 0.285),
            button_bg_hover: Color::srgb(0.295, 0.315, 0.35),
            button_bg_pressed: Color::srgb(0.20, 0.215, 0.24),
            button_bg_disabled: Color::srgba(0.22, 0.235, 0.26, 0.55),
            button_primary_disabled: Color::srgba(0.24, 0.52, 0.94, 0.40),
            button_plain_hover: Color::srgba(0.32, 0.35, 0.42, 0.40),
            button_plain_pressed: Color::srgba(0.26, 0.29, 0.36, 0.55),
            button_text: Color::srgb(0.92, 0.93, 0.95),
            button_text_disabled: Color::srgba(0.92, 0.93, 0.95, 0.38),
            button_primary_text: Color::WHITE,
            button_primary_text_disabled: Color::srgba(1.0, 1.0, 1.0, 0.48),
            input_bg: Color::srgb(0.098, 0.103, 0.114),
            input_text: Color::srgb(0.92, 0.93, 0.95),
            input_text_disabled: Color::srgba(0.92, 0.93, 0.95, 0.38),
            input_cursor: Color::srgb(0.86, 0.92, 1.0),
            input_selection: Color::srgba(0.24, 0.49, 0.84, 0.45),
            input_selection_unfocused: Color::srgba(0.45, 0.48, 0.54, 0.30),

            workbench: workspace,
            toolbar: Color::srgb(0.11, 0.115, 0.125),
            panel: Color::srgb(0.125, 0.13, 0.142),
            header: Color::srgb(0.145, 0.152, 0.165),
            card: Color::srgb(0.094, 0.098, 0.110),
            field: Color::srgb(0.098, 0.103, 0.114),
            hover: Color::srgb(0.175, 0.185, 0.205),
            selected: Color::srgb(0.16, 0.24, 0.36),
            chip: Color::srgb(0.13, 0.135, 0.148),
            pill: Color::srgb(0.155, 0.168, 0.198),
            notice: Color::srgba(0.28, 0.58, 0.92, 0.22),
            tip: Color::srgba(0.24, 0.72, 0.54, 0.22),
            warning: Color::srgba(0.46, 0.44, 0.16, 0.26),
            error: Color::srgba(0.92, 0.28, 0.28, 0.24),
            overlay: modal_bg,
            dialog: modal_bg,
            backdrop: Color::srgba(0.085, 0.088, 0.096, 0.72),
            context_menu_bg: Color::srgba(0.12, 0.128, 0.144, 0.97),

            border_workbench: panel_border,
            border_card: Color::srgb(0.155, 0.165, 0.188),
            border_field_assigned: Color::srgb(0.30, 0.36, 0.46),
            border_field_unassigned: Color::srgb(0.18, 0.19, 0.21),
            border_selected: Color::srgb(0.32, 0.62, 0.98),
            border_notice: Color::srgba(0.45, 0.74, 0.98, 0.55),
            border_tip: Color::srgba(0.44, 0.84, 0.66, 0.55),
            border_warning: Color::srgb(0.76, 0.72, 0.28),
            border_error: Color::srgba(0.98, 0.42, 0.42, 0.78),
            border_overlay: modal_border,
            border_dialog: modal_border,

            text_primary: Color::srgb(0.92, 0.93, 0.95),
            text_muted,
            text_comment: Color::srgb(0.50, 0.53, 0.58),
            text_placeholder: Color::srgb(0.42, 0.45, 0.50),
            text_accent: Color::srgb(0.45, 0.74, 0.98),
            text_success: Color::srgb(0.44, 0.84, 0.66),
            text_warning: Color::srgb(0.95, 0.78, 0.44),
            text_error: Color::srgb(0.96, 0.42, 0.42),
            text_danger: Color::srgb(0.94, 0.40, 0.40),
        }
    }

    /// Subtle translucent purple fill for Blender-style expression driver pills (`fx`).
    pub const fn driver_surface(&self) -> Color {
        if self.is_dark {
            Color::srgba(0.56, 0.30, 0.92, 0.24)
        } else {
            Color::srgba(0.52, 0.24, 0.88, 0.14)
        }
    }

    /// Purple accent border for Blender-style expression driver pills (`fx`).
    pub const fn driver_border(&self) -> Color {
        if self.is_dark {
            Color::srgba(0.68, 0.44, 0.98, 0.72)
        } else {
            Color::srgba(0.52, 0.24, 0.88, 0.58)
        }
    }

    /// Readable purple ink for Blender-style expression driver labels (`fx: expr`).
    pub const fn driver_text(&self) -> Color {
        if self.is_dark {
            Color::srgb(0.84, 0.70, 1.00)
        } else {
            Color::srgb(0.42, 0.16, 0.76)
        }
    }

    /// Solid purple indicator dot for swatches with at least one driven channel.
    pub const fn driver_dot(&self) -> Color {
        if self.is_dark {
            Color::srgb(0.74, 0.46, 0.98)
        } else {
            Color::srgb(0.56, 0.26, 0.90)
        }
    }
}

/// Semantic surface fill token resolved against [`PetalsPalette`].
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
    Driver,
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
    pub fn resolve(self, p: &PetalsPalette) -> Color {
        match self {
            Self::Workbench => p.workbench,
            Self::Toolbar => p.toolbar,
            Self::Panel => p.panel,
            Self::Header => p.header,
            Self::Card => p.card,
            Self::Field => p.field,
            Self::Row => Color::NONE,
            Self::Hover => p.hover,
            Self::Selected | Self::SelectedChip => p.selected,
            Self::Chip => p.chip,
            Self::Pill => p.pill,
            Self::Driver => p.driver_surface(),
            Self::Notice => p.notice,
            Self::Tip => p.tip,
            Self::Warning => p.warning,
            Self::Error => p.error,
            Self::Overlay => p.overlay,
            Self::Dialog => p.dialog,
            Self::Backdrop => p.backdrop,
            Self::SwitchOn => p.accent,
            Self::SwitchOff => p.track_off,
            Self::SwitchKnobOn => p.knob_on,
            Self::SwitchKnobOff => p.knob_off,
        }
    }
}

/// Semantic border color token resolved against [`PetalsPalette`].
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
    Driver,
    Notice,
    Tip,
    Warning,
    Error,
    Overlay,
    Dialog,
    SwitchOn,
}

impl BorderToken {
    pub fn resolve(self, p: &PetalsPalette) -> Color {
        match self {
            Self::Workbench | Self::Chip | Self::Pill => p.border_workbench,
            Self::Driver => p.driver_border(),
            Self::Card => p.border_card,
            Self::FieldAssigned => p.border_field_assigned,
            Self::FieldUnassigned => p.border_field_unassigned,
            Self::Row => Color::NONE,
            Self::Selected => p.border_selected,
            Self::Notice => p.border_notice,
            Self::Tip => p.border_tip,
            Self::Warning => p.border_warning,
            Self::Error => p.border_error,
            Self::Overlay => p.border_overlay,
            Self::Dialog => p.border_dialog,
            Self::SwitchOn => p.accent,
        }
    }
}

/// Semantic text color token resolved against [`PetalsPalette`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextToken {
    Primary,
    Muted,
    Comment,
    Placeholder,
    Accent,
    Driver,
    Success,
    Warning,
    Error,
}

impl TextToken {
    pub fn resolve(self, p: &PetalsPalette) -> Color {
        match self {
            Self::Primary => p.text_primary,
            Self::Muted => p.text_muted,
            Self::Comment => p.text_comment,
            Self::Placeholder => p.text_placeholder,
            Self::Accent => p.text_accent,
            Self::Driver => p.driver_text(),
            Self::Success => p.text_success,
            Self::Warning => p.text_warning,
            Self::Error => p.text_error,
        }
    }
}

/// Declarative semantic style slots resolved automatically against [`PetalsPalette`].
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[require(PetalsThemeManaged)]
pub struct WidgetStyle {
    pub surface: Option<SurfaceToken>,
    pub border: Option<BorderToken>,
    pub text: Option<TextToken>,
}

impl WidgetStyle {
    pub fn surface(surface: SurfaceToken) -> Self {
        Self {
            surface: Some(surface),
            ..default()
        }
    }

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

    pub fn driver_pill(active: bool) -> Self {
        if active {
            Self::frame(SurfaceToken::Driver, BorderToken::Driver)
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

/// Immediately resolves [`WidgetStyle`] tokens across `root` and all descendants against `palette`
/// so newly spawned subtrees render with exact colors on their very first frame.
pub fn paint_widget_styles(world: &mut World, root: Entity, palette: &PetalsPalette) {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter());
        }
        if world.get::<PetalsThemeLocked>(entity).is_some() {
            continue;
        }
        let Some(style) = world.get::<WidgetStyle>(entity).copied() else {
            continue;
        };
        let mut target = world.entity_mut(entity);
        if let Some(token) = style.surface {
            target.insert(BackgroundColor(token.resolve(palette)));
        }
        if let Some(token) = style.border {
            target.insert(BorderColor::all(token.resolve(palette)));
        }
        if let Some(token) = style.text {
            target.insert(TextColor(token.resolve(palette)));
        }
    }
}

/// Plugin registering [`PetalsPalette`] and reactive [`WidgetStyle`] synchronization.
///
/// Safe to guard with `app.is_plugin_added::<PetalsThemePlugin>()` when host theme plugins
/// want `WidgetStyle` resolution even in minimal unit-test apps without the full `PetalsPlugin`.
pub struct PetalsThemePlugin;

impl Plugin for PetalsThemePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PetalsPalette>().add_systems(
            PostUpdate,
            (
                sync_widget_styles,
                crate::controls::form_row::sync_form_row_chrome_styles,
            )
                .chain()
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

/// Keeps every entity carrying [`WidgetStyle`] synchronized with [`PetalsPalette`].
pub fn sync_widget_styles(
    mut commands: Commands,
    palette: Res<PetalsPalette>,
    styles: Query<(Entity, Ref<WidgetStyle>), Without<PetalsThemeLocked>>,
) {
    let switched = palette.is_changed();
    for (entity, style) in &styles {
        if !switched && !style.is_changed() {
            continue;
        }
        let mut target = commands.entity(entity);
        if let Some(token) = style.surface {
            target.insert(BackgroundColor(token.resolve(&palette)));
        }
        if let Some(token) = style.border {
            target.insert(BorderColor::all(token.resolve(&palette)));
        }
        if let Some(token) = style.text {
            target.insert(TextColor(token.resolve(&palette)));
        }
    }
}
