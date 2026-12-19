//! [`PetalsButton`] and [`PetalsToolButton`] — theme-reactive desktop buttons built on `bevy_ui_widgets`.
//!
//! Spawnable declaratively in `bsn!` via `@PetalsButton { ... }` or `@PetalsToolButton { ... }`.
//! Colors react immediately to [`Hovered`], [`Pressed`], [`InteractionDisabled`],
//! [`PetalsButtonVariant`], and [`PetalsPalette`] changes on the same frame with zero flash.

use std::collections::HashSet;

use bevy::{
    app::{Propagate, PropagateOver},
    feathers::{
        constants::{fonts, size},
        focus::FocusIndicator,
        font_styles::InheritableFont,
        rounded_corners::RoundedCorners,
        theme::ThemedText,
    },
    input_focus::tab_navigation::TabIndex,
    picking::{cursor::EntityCursor, hover::Hovered},
    prelude::*,
    text::{FontSourceTemplate, FontWeight},
    ui::{InteractionDisabled, Pressed, UiSystems},
    ui_widgets::Button,
    window::SystemCursorIcon,
};

use crate::theme::{PetalsPalette, PetalsThemeManaged, PetalsThemeSystems, TextToken, WidgetStyle};

/// Visual variant for [`PetalsButton`] and [`PetalsToolButton`].
#[derive(Component, Default, Clone, Copy, Reflect, Debug, PartialEq, Eq)]
#[reflect(Component, Clone, Default)]
pub enum PetalsButtonVariant {
    /// Standard solid desktop button appearance.
    #[default]
    Normal,
    /// Prominent accent call-to-action button.
    Primary,
    /// Borderless / transparent button that highlights on hover or press.
    Plain,
}

impl PetalsButtonVariant {
    /// Returns [`Self::Primary`] when `selected` is true, and [`Self::Normal`] otherwise.
    pub const fn selected(selected: bool) -> Self {
        if selected {
            Self::Primary
        } else {
            Self::Normal
        }
    }
}

/// Renders a themed text caption inside a [`PetalsButton`] or [`PetalsToolButton`].
pub fn petals_caption(text: impl Into<String>) -> impl Scene {
    bsn! {
        Text(text)
        ThemedText
    }
}

/// Renders a muted secondary text label themed via [`TextToken::Muted`].
pub fn petals_label_dim(text: impl Into<String>) -> impl Scene {
    bsn! {
        Text(text)
        TextFont {
            font: FontSourceTemplate::Handle(fonts::REGULAR),
            font_size: size::MEDIUM_FONT,
            weight: FontWeight::NORMAL,
        }
        ~{PropagateOver::<TextFont>::default()}
        WidgetStyle::ink(TextToken::Muted)
    }
}

/// Compact desktop button `SceneComponent`.
///
/// Emits [`bevy::ui_widgets::Activate`] on click or Enter/Space while focused.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsButtonProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsButton;

/// Properties for [`PetalsButton`] and [`PetalsToolButton`].
pub struct PetalsButtonProps {
    /// Caption content rendered horizontally inside the button.
    pub caption: Box<dyn SceneList>,
    /// Visual variant controlling background and foreground colors.
    pub variant: PetalsButtonVariant,
    /// Corner rounding configuration.
    pub corners: RoundedCorners,
}

impl Default for PetalsButtonProps {
    fn default() -> Self {
        Self {
            caption: Box::new(bsn_list! {}),
            variant: PetalsButtonVariant::default(),
            corners: RoundedCorners::default(),
        }
    }
}

impl PetalsButton {
    /// Builds the declarative `Scene` for [`PetalsButton`].
    pub fn scene(props: PetalsButtonProps) -> impl Scene {
        let initial = PetalsPalette::default();
        let (init_bg, init_text) =
            resolve_button_colors(&initial, props.variant, false, false, false);
        bsn! {
            Node {
                height: size::ROW_HEIGHT,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect::horizontal(px(8)),
                border_radius: {props.corners.to_border_radius(4.0)},
            }
            Button
            PetalsButtonFrame
            PetalsThemeManaged
            props.variant
            Hovered
            EntityCursor::System(SystemCursorIcon::Pointer)
            TabIndex(0)
            FocusIndicator
            BackgroundColor(init_bg)
            ~{Propagate(TextColor(init_text))}
            InheritableFont {
                font: fonts::REGULAR,
                font_size: size::MEDIUM_FONT,
                weight: FontWeight::NORMAL,
            }
            Children [
                {props.caption}
            ]
        }
    }
}

/// Compact toolbar / panel-header button `SceneComponent`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsButtonProps)]
#[reflect(Component, Clone, Default)]
pub struct PetalsToolButton;

impl PetalsToolButton {
    /// Builds the declarative `Scene` for [`PetalsToolButton`].
    pub fn scene(props: PetalsButtonProps) -> impl Scene {
        bsn! {
            @PetalsButton {
                @caption: {props.caption},
                @variant: {props.variant},
                @corners: {props.corners},
            }
            Node {
                padding: UiRect::horizontal(px(4)),
                min_width: size::ROW_HEIGHT,
            }
        }
    }
}

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Clone, Default)]
struct PetalsButtonFrame;

pub(super) struct PetalsButtonPlugin;

impl Plugin for PetalsButtonPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            update_button_styles
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

fn resolve_button_colors(
    palette: &PetalsPalette,
    variant: PetalsButtonVariant,
    disabled: bool,
    pressed: bool,
    hovered: bool,
) -> (Color, Color) {
    let bg = match (variant, disabled, pressed, hovered) {
        (PetalsButtonVariant::Normal, true, _, _) => palette.button_bg_disabled,
        (PetalsButtonVariant::Normal, false, true, _) => palette.button_bg_pressed,
        (PetalsButtonVariant::Normal, false, false, true) => palette.button_bg_hover,
        (PetalsButtonVariant::Normal, false, false, false) => palette.button_bg,
        (PetalsButtonVariant::Primary, true, _, _) => palette.button_primary_disabled,
        (PetalsButtonVariant::Primary, false, true, _) => palette.accent_pressed,
        (PetalsButtonVariant::Primary, false, false, true) => palette.accent_hover,
        (PetalsButtonVariant::Primary, false, false, false) => palette.accent,
        (PetalsButtonVariant::Plain, true, _, _) => Color::NONE,
        (PetalsButtonVariant::Plain, false, true, _) => palette.button_plain_pressed,
        (PetalsButtonVariant::Plain, false, false, true) => palette.button_plain_hover,
        (PetalsButtonVariant::Plain, false, false, false) => Color::NONE,
    };

    let text = match (variant, disabled) {
        (PetalsButtonVariant::Primary, true) => palette.button_primary_text_disabled,
        (PetalsButtonVariant::Primary, false) => palette.button_primary_text,
        (PetalsButtonVariant::Normal | PetalsButtonVariant::Plain, true) => {
            palette.button_text_disabled
        }
        (PetalsButtonVariant::Normal | PetalsButtonVariant::Plain, false) => palette.button_text,
    };

    (bg, text)
}

#[allow(clippy::type_complexity)]
fn update_button_styles(
    palette: Res<PetalsPalette>,
    mut q_buttons: Query<
        (
            Entity,
            &PetalsButtonVariant,
            Has<InteractionDisabled>,
            Has<Pressed>,
            &Hovered,
            &mut BackgroundColor,
            Option<&Propagate<TextColor>>,
            Option<&EntityCursor>,
        ),
        With<PetalsButtonFrame>,
    >,
    q_changed: Query<
        Entity,
        (
            With<PetalsButtonFrame>,
            Or<(
                Added<PetalsButtonFrame>,
                Changed<Hovered>,
                Changed<PetalsButtonVariant>,
                Added<Pressed>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    mut removed_pressed: RemovedComponents<Pressed>,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut commands: Commands,
) {
    let palette_changed = palette.is_changed();
    let any_removed = !removed_pressed.is_empty() || !removed_disabled.is_empty();
    let mut dirty = HashSet::new();

    if !palette_changed {
        for e in &q_changed {
            dirty.insert(e);
        }
        if any_removed {
            for e in removed_pressed.read() {
                dirty.insert(e);
            }
            for e in removed_disabled.read() {
                dirty.insert(e);
            }
        }
        if dirty.is_empty() {
            return;
        }
    } else {
        removed_pressed.clear();
        removed_disabled.clear();
    }

    for (entity, variant, disabled, pressed, hovered, mut bg, propagated_text, cursor) in
        &mut q_buttons
    {
        if !palette_changed && !dirty.contains(&entity) {
            continue;
        }
        let (next_bg, next_text) =
            resolve_button_colors(&palette, *variant, disabled, pressed, hovered.0);
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }
        if propagated_text.is_none_or(|p| p.0.0 != next_text) {
            commands.entity(entity).insert(Propagate(TextColor(next_text)));
        }
        let expected_cursor = EntityCursor::System(if disabled {
            SystemCursorIcon::NotAllowed
        } else {
            SystemCursorIcon::Pointer
        });
        if cursor != Some(&expected_cursor) {
            commands.entity(entity).insert(expected_cursor);
        }
    }
}
