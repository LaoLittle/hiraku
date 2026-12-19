//! [`PetalsTextInputContainer`] and [`PetalsTextInput`] — declarative `bsn!` text input controls
//! with reactive [`PetalsPalette`] styling, border theming, and cursor/selection color sync.

use std::collections::HashSet;

use bevy::{
    app::{Propagate, PropagateOver},
    feathers::{
        constants::{fonts, size},
        focus::FocusWithinIndicator,
        font_styles::InheritableFont,
        theme::ThemedText,
    },
    input_focus::tab_navigation::TabIndex,
    picking::cursor::EntityCursor,
    prelude::*,
    text::{
        EditableText, FontSourceTemplate, FontWeight, LineBreak, TextCursorStyle,
        TextReadWriteMode,
    },
    ui::{InteractionDisabled, UiSystems},
    ui_widgets::TextInput,
    window::SystemCursorIcon,
};

use crate::theme::{PetalsPalette, PetalsThemeLocked, PetalsThemeManaged, PetalsThemeSystems};

/// Decorative frame around a [`PetalsTextInput`], allowing icons or buttons alongside the input.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsTextInputContainerProps)]
#[reflect(Component, Default, Clone)]
pub struct PetalsTextInputContainer;

/// Properties for [`PetalsTextInputContainer`].
#[derive(Default, Clone, Copy, Debug)]
pub struct PetalsTextInputContainerProps {
    /// When `true`, uses the theme's accent selection border instead of the standard panel border.
    pub accent_border: bool,
}

#[derive(Component, Default, Clone, Copy, Reflect)]
#[reflect(Component, Default, Clone)]
struct PetalsTextInputBorder {
    accent: bool,
}

impl PetalsTextInputContainer {
    /// Builds the declarative `Scene` for [`PetalsTextInputContainer`].
    pub fn scene(props: PetalsTextInputContainerProps) -> impl Scene {
        let initial = PetalsPalette::default();
        let border = resolve_container_border(&initial, props.accent_border);
        let accent = props.accent_border;
        bsn! {
            Node {
                height: size::ROW_HEIGHT,
                display: Display::Flex,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                padding: UiRect {
                    right: px(3.0),
                    left: px(3.0),
                },
                flex_grow: 1.0,
                border_radius: {BorderRadius::all(px(4.0))},
                column_gap: px(4),
            }
            PetalsTextInputContainer
            PetalsTextInputBorder { accent: accent }
            PetalsThemeManaged
            FocusWithinIndicator
            BackgroundColor({initial.input_bg})
            BorderColor::all(border)
            ~{Propagate(TextColor(initial.input_text))}
            InheritableFont {
                font: fonts::REGULAR,
                font_size: size::COMPACT_FONT,
                weight: FontWeight::NORMAL,
            }
        }
    }
}

/// Declarative text input `SceneComponent` meant to be placed inside [`PetalsTextInputContainer`].
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsTextInputProps)]
#[reflect(Component, Default, Clone)]
pub struct PetalsTextInput;

/// Properties for [`PetalsTextInput`].
#[derive(Default, Clone, Debug)]
pub struct PetalsTextInputProps {
    /// Optional fixed visible width in character columns.
    pub visible_width: Option<f32>,
    /// Optional maximum character limit.
    pub max_characters: Option<usize>,
}

impl PetalsTextInput {
    /// Builds the declarative `Scene` for [`PetalsTextInput`].
    pub fn scene(props: PetalsTextInputProps) -> impl Scene {
        let flex_grow = if props.visible_width.is_some() {
            0.0_f32
        } else {
            1.0_f32
        };
        let visible_width = props.visible_width;
        let max_characters = props.max_characters;
        bsn! {
            Node {
                flex_grow: flex_grow,
            }
            PetalsTextInput
            PetalsThemeManaged
            TextInput
            EditableText {
                cursor_width: 0.3,
                visible_width: visible_width,
                max_characters: max_characters,
            }
            ThemedText
            TextLayout {
                linebreak: LineBreak::NoWrap,
            }
            TabIndex(0)
            TextFont {
                font: FontSourceTemplate::Handle(fonts::REGULAR),
                font_size: size::COMPACT_FONT,
                weight: FontWeight::NORMAL,
            }
            ~{PropagateOver::<TextFont>::default()}
            EntityCursor::System(SystemCursorIcon::Text)
            TextCursorStyle
        }
    }
}

fn resolve_container_border(palette: &PetalsPalette, accent: bool) -> Color {
    if accent {
        palette.border_selected.with_alpha(0.65)
    } else {
        palette.border_workbench
    }
}

pub(super) struct PetalsTextInputPlugin;

impl Plugin for PetalsTextInputPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (update_text_input_container_styles, update_text_input_styles)
                .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                .before(UiSystems::Prepare),
        );
    }
}

#[allow(clippy::type_complexity)]
fn update_text_input_container_styles(
    palette: Res<PetalsPalette>,
    mut q_containers: Query<
        (
            Entity,
            Option<&PetalsTextInputBorder>,
            &mut BackgroundColor,
            Option<&mut BorderColor>,
            Option<&Propagate<TextColor>>,
            Has<PetalsThemeLocked>,
        ),
        With<PetalsTextInputContainer>,
    >,
    q_added: Query<Entity, Added<PetalsTextInputContainer>>,
    mut commands: Commands,
) {
    let palette_changed = palette.is_changed();
    let mut dirty = HashSet::new();
    if !palette_changed {
        for e in &q_added {
            dirty.insert(e);
        }
        if dirty.is_empty() {
            return;
        }
    }

    for (entity, border_cfg, mut bg, border_color, propagated_text, locked) in &mut q_containers {
        if !palette_changed && !dirty.contains(&entity) {
            continue;
        }
        if bg.0 != palette.input_bg {
            bg.0 = palette.input_bg;
        }
        if !locked
            && let Some(mut bc) = border_color
        {
            let next_border = BorderColor::all(resolve_container_border(
                &palette,
                border_cfg.is_some_and(|c| c.accent),
            ));
            if *bc != next_border {
                *bc = next_border;
            }
        }
        if propagated_text.is_none_or(|p| p.0.0 != palette.input_text) {
            commands
                .entity(entity)
                .insert(Propagate(TextColor(palette.input_text)));
        }
    }
}

#[allow(clippy::type_complexity)]
fn update_text_input_styles(
    palette: Res<PetalsPalette>,
    mut q_inputs: Query<
        (
            Entity,
            Has<InteractionDisabled>,
            &mut TextCursorStyle,
            Option<&EntityCursor>,
        ),
        With<PetalsTextInput>,
    >,
    q_changed: Query<
        Entity,
        (
            With<PetalsTextInput>,
            Or<(Added<PetalsTextInput>, Added<InteractionDisabled>)>,
        ),
    >,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut commands: Commands,
) {
    let palette_changed = palette.is_changed();
    let any_removed = !removed_disabled.is_empty();
    let mut dirty = HashSet::new();
    if !palette_changed {
        for e in &q_changed {
            dirty.insert(e);
        }
        if any_removed {
            for e in removed_disabled.read() {
                dirty.insert(e);
            }
        }
        if dirty.is_empty() {
            return;
        }
    } else {
        removed_disabled.clear();
    }

    for (entity, disabled, mut cursor_style, cursor) in &mut q_inputs {
        if !palette_changed && !dirty.contains(&entity) {
            continue;
        }
        cursor_style.color = palette.input_cursor;
        cursor_style.selection_color = palette.input_selection;
        cursor_style.unfocused_selection_color = palette.input_selection_unfocused;

        let expected_cursor = EntityCursor::System(if disabled {
            SystemCursorIcon::NotAllowed
        } else {
            SystemCursorIcon::Text
        });
        if cursor != Some(&expected_cursor) {
            commands.entity(entity).insert(expected_cursor);
        }
        if disabled {
            commands.entity(entity).insert((
                TextReadWriteMode::ReadOnly,
                TextColor(palette.input_text_disabled),
            ));
        } else {
            commands.entity(entity).insert(TextReadWriteMode::Editable);
        }
    }
}
