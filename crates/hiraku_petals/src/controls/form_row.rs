//! Labeled form row with optional description, trailing slot, validation badge, Unity-style
//! 2px override indicator bar, non-blocking `inactive_dimmed` visual hint, and reusable trailing
//! `Revert` (`↺`) and purple Blender-Driver `fx` toggle controls.

use bevy::{
    feathers::focus::FocusIndicator,
    input_focus::tab_navigation::TabIndex,
    picking::{cursor::EntityCursor, hover::Hovered},
    prelude::*,
    text::FontWeight,
    ui_widgets::Button,
    window::SystemCursorIcon,
};

use super::helpers::{column, font_from, frame, horizontal, label, set_disabled, visible, widget_font};
use crate::{
    icons::{Icon, LucideIconGlyph, PETALS_LUCIDE_FONT},
    theme::{
        BorderToken, PetalsPalette, PetalsThemeManaged, RADIUS, SMALL_SIZE, SurfaceToken,
        TextToken, WidgetStyle, paint_widget_styles,
    },
};

/// Opacity multiplier applied to [`FormRow`] chrome when `inactive_dimmed` is `true`
/// (indicating `active_when == False` without blocking pointer or keyboard interaction).
pub const FORM_ROW_INACTIVE_OPACITY: f32 = 0.55;

/// Validation state displayed by a [`FormRow`].
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub enum ValidationState {
    #[default]
    Valid,
    Incomplete,
    Warning(String),
    Error(String),
}

/// Axis arrangement for a [`FormRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormRowLayout {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FormRowLabel;

#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FormRowControlSlot;

#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FormRowValidationBadge;

/// Marker component placed on a [`FormRow`]'s 2px left Unity-style override accent bar.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FormRowOverrideBar;

/// Runtime chrome state stored on a [`FormRow`] root entity.
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormRowState {
    /// When `true`, displays a 2px left accent bar and bolds the row label.
    pub override_indicator: bool,
    /// When `true`, dims row label/chrome opacity to [`FORM_ROW_INACTIVE_OPACITY`] (`0.55`)
    /// without blocking pointer or keyboard interaction.
    pub inactive_dimmed: bool,
}

/// Marker component placed on reusable trailing `Revert` (`↺`) icon buttons spawned via
/// [`spawn_revert_button`].
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormRowRevertButton;

/// Marker & active-state component placed on reusable trailing purple `fx` driver toggle pills
/// spawned via [`spawn_driver_toggle_pill`].
#[derive(Component, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormRowDriverToggle {
    pub active: bool,
}

/// Declarative configuration for [`spawn_form_row_with_config`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormRowConfig {
    pub title: String,
    pub layout: FormRowLayout,
    pub description: Option<String>,
    pub trailing: bool,
    pub validation: ValidationState,
    pub override_indicator: bool,
    pub inactive_dimmed: bool,
}

impl FormRowConfig {
    /// Creates a horizontal [`FormRowConfig`] with the given label `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..default()
        }
    }

    pub const fn with_layout(mut self, layout: FormRowLayout) -> Self {
        self.layout = layout;
        self
    }

    pub fn with_description(mut self, description: Option<impl Into<String>>) -> Self {
        self.description = description.map(Into::into);
        self
    }

    pub const fn with_trailing(mut self, trailing: bool) -> Self {
        self.trailing = trailing;
        self
    }

    pub fn with_validation(mut self, validation: ValidationState) -> Self {
        self.validation = validation;
        self
    }

    pub const fn with_override_indicator(mut self, override_indicator: bool) -> Self {
        self.override_indicator = override_indicator;
        self
    }

    pub const fn with_inactive_dimmed(mut self, inactive_dimmed: bool) -> Self {
        self.inactive_dimmed = inactive_dimmed;
        self
    }
}

/// Entity handles for a spawned form row.
#[derive(Component, Clone, Copy, Debug)]
pub struct FormRow {
    pub root: Entity,
    pub override_bar: Entity,
    pub label: Entity,
    pub control: Entity,
    pub description: Entity,
    pub trailing: Option<Entity>,
    pub badge: Entity,
}

/// Spawns a form row with label, control slot, optional description/trailing slot, and validation badge.
pub fn spawn_form_row(
    world: &mut World,
    parent: Entity,
    title: &str,
    layout: FormRowLayout,
    description: Option<&str>,
    trailing: bool,
    validation: &ValidationState,
) -> FormRow {
    spawn_form_row_with_config(
        world,
        parent,
        FormRowConfig {
            title: title.to_string(),
            layout,
            description: description.map(str::to_string),
            trailing,
            validation: validation.clone(),
            override_indicator: false,
            inactive_dimmed: false,
        },
    )
}

/// Spawns a [`FormRow`] from [`FormRowConfig`], including optional 2px override bar and
/// non-blocking `inactive_dimmed` styling.
pub fn spawn_form_row_with_config(
    world: &mut World,
    parent: Entity,
    config: FormRowConfig,
) -> FormRow {
    let state = FormRowState {
        override_indicator: config.override_indicator,
        inactive_dimmed: config.inactive_dimmed,
    };
    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                flex_direction: FlexDirection::Column,
                ..frame()
            },
            state,
            WidgetStyle::frame(SurfaceToken::Row, BorderToken::Row),
        ))
        .id();
    let override_bar = world
        .spawn((
            ChildOf(root),
            Node {
                display: visible(config.override_indicator),
                position_type: PositionType::Absolute,
                left: px(0.0),
                top: px(2.0),
                bottom: px(2.0),
                width: px(2.0),
                border_radius: BorderRadius::all(px(1.0)),
                ..default()
            },
            FormRowOverrideBar,
            WidgetStyle::surface(SurfaceToken::SwitchOn),
            Pickable::IGNORE,
        ))
        .id();
    let main = world
        .spawn((
            ChildOf(root),
            if config.layout == FormRowLayout::Horizontal {
                horizontal()
            } else {
                column()
            },
        ))
        .id();
    let name = label(world, main, &config.title, TextToken::Primary);
    world.entity_mut(name).insert(FormRowLabel);
    let control = world
        .spawn((
            ChildOf(main),
            FormRowControlSlot,
            Node {
                flex_grow: 1.,
                min_width: px(0),
                flex_wrap: FlexWrap::Wrap,
                ..horizontal()
            },
        ))
        .id();
    let trailing = config
        .trailing
        .then(|| world.spawn((ChildOf(main), horizontal())).id());
    let description = label(
        world,
        root,
        config.description.as_deref().unwrap_or_default(),
        TextToken::Muted,
    );
    let badge = label(world, root, "", TextToken::Warning);
    world.entity_mut(badge).insert(FormRowValidationBadge);
    let row = FormRow {
        root,
        override_bar,
        label: name,
        control,
        description,
        trailing,
        badge,
    };
    world.entity_mut(root).insert(row);
    update_validation(world, row, &config.validation);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    paint_widget_styles(world, root, &palette);
    apply_form_row_chrome_immediate(world, row, state, &palette);
    row
}

/// Updates the validation border, badge text/color, and description visibility for `row`.
pub fn update_validation(world: &mut World, row: FormRow, validation: &ValidationState) {
    let (border, ink, message) = match validation {
        ValidationState::Valid => (BorderToken::Row, TextToken::Muted, ""),
        ValidationState::Incomplete => (BorderToken::Warning, TextToken::Warning, "…"),
        ValidationState::Warning(s) => (BorderToken::Warning, TextToken::Warning, s.as_str()),
        ValidationState::Error(s) => (BorderToken::Error, TextToken::Error, s.as_str()),
    };
    world.entity_mut(row.root).insert((
        validation.clone(),
        WidgetStyle::frame(SurfaceToken::Row, border),
    ));
    world
        .entity_mut(row.badge)
        .insert((Text::new(message), WidgetStyle::ink(ink)));
    world.get_mut::<Node>(row.badge).unwrap().display = visible(!message.is_empty());
    let shown = !world.get::<Text>(row.description).unwrap().is_empty();
    world.get_mut::<Node>(row.description).unwrap().display = visible(shown);
    if let Some(state) = world.get::<FormRowState>(row.root).copied() {
        let palette = world
            .get_resource::<PetalsPalette>()
            .copied()
            .unwrap_or_default();
        apply_form_row_chrome_immediate(world, row, state, &palette);
    }
}

/// Dynamically toggles the 2px left override accent bar and bold label styling on `row_entity`.
pub fn set_override_indicator(world: &mut World, row_entity: Entity, override_indicator: bool) {
    let Some(row) = world.get::<FormRow>(row_entity).copied() else {
        return;
    };
    let mut state = world
        .get::<FormRowState>(row.root)
        .copied()
        .unwrap_or_default();
    state.override_indicator = override_indicator;
    world.entity_mut(row.root).insert(state);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    apply_form_row_chrome_immediate(world, row, state, &palette);
}

/// Dynamically toggles non-blocking `inactive_dimmed` opacity (~`0.55`) on `row_entity` without
/// disabling pointer or keyboard interaction on child controls.
pub fn set_inactive_dimmed(world: &mut World, row_entity: Entity, inactive_dimmed: bool) {
    let Some(row) = world.get::<FormRow>(row_entity).copied() else {
        return;
    };
    let mut state = world
        .get::<FormRowState>(row.root)
        .copied()
        .unwrap_or_default();
    state.inactive_dimmed = inactive_dimmed;
    world.entity_mut(row.root).insert(state);
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    apply_form_row_chrome_immediate(world, row, state, &palette);
}

/// Alias for [`set_inactive_dimmed`].
pub fn set_form_row_inactive_dimmed(world: &mut World, row_entity: Entity, inactive_dimmed: bool) {
    set_inactive_dimmed(world, row_entity, inactive_dimmed);
}

fn scale_alpha(color: Color, factor: f32) -> Color {
    color.with_alpha((color.alpha() * factor).clamp(0.0, 1.0))
}

fn apply_form_row_chrome_immediate(
    world: &mut World,
    row: FormRow,
    state: FormRowState,
    palette: &PetalsPalette,
) {
    let alpha_factor = if state.inactive_dimmed {
        FORM_ROW_INACTIVE_OPACITY
    } else {
        1.0
    };

    if let Some(mut bar_node) = world.get_mut::<Node>(row.override_bar) {
        bar_node.display = visible(state.override_indicator);
    }
    world
        .entity_mut(row.override_bar)
        .insert(BackgroundColor(scale_alpha(palette.accent, alpha_factor)));

    if let Some(mut font) = world.get_mut::<TextFont>(row.label) {
        font.weight = if state.override_indicator {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        };
    }
    let base_label_color = world
        .get::<WidgetStyle>(row.label)
        .and_then(|s| s.text)
        .unwrap_or(TextToken::Primary)
        .resolve(palette);
    world
        .entity_mut(row.label)
        .insert(TextColor(scale_alpha(base_label_color, alpha_factor)));

    let base_desc_color = world
        .get::<WidgetStyle>(row.description)
        .and_then(|s| s.text)
        .unwrap_or(TextToken::Muted)
        .resolve(palette);
    world
        .entity_mut(row.description)
        .insert(TextColor(scale_alpha(base_desc_color, alpha_factor)));

    if let Some(root_style) = world.get::<WidgetStyle>(row.root).copied() {
        if let Some(border_tok) = root_style.border {
            let col = scale_alpha(border_tok.resolve(palette), alpha_factor);
            world.entity_mut(row.root).insert(BorderColor::all(col));
        }
        if let Some(surface_tok) = root_style.surface {
            let col = scale_alpha(surface_tok.resolve(palette), alpha_factor);
            world.entity_mut(row.root).insert(BackgroundColor(col));
        }
    }
}

/// Reactive `PostUpdate` system ensuring [`FormRowState`] override bar, bold label weight, and
/// `inactive_dimmed` (`0.55`) alpha remain synchronized after [`crate::theme::sync_widget_styles`].
#[allow(clippy::type_complexity)]
pub(crate) fn sync_form_row_chrome_styles(
    mut commands: Commands,
    palette: Res<PetalsPalette>,
    q_rows: Query<(
        Entity,
        &FormRow,
        Ref<FormRowState>,
        Option<Ref<WidgetStyle>>,
    )>,
    q_styles: Query<&WidgetStyle>,
    mut q_nodes: Query<&mut Node>,
    mut q_fonts: Query<&mut TextFont>,
) {
    let palette_changed = palette.is_changed();
    for (root, row, state, root_style) in &q_rows {
        let style_changed = root_style.as_ref().is_some_and(Ref::is_changed);
        if !palette_changed && !state.is_changed() && !style_changed {
            continue;
        }
        let alpha_factor = if state.inactive_dimmed {
            FORM_ROW_INACTIVE_OPACITY
        } else {
            1.0
        };

        if let Ok(mut bar_node) = q_nodes.get_mut(row.override_bar) {
            bar_node.display = visible(state.override_indicator);
        }
        commands
            .entity(row.override_bar)
            .insert(BackgroundColor(scale_alpha(palette.accent, alpha_factor)));

        if let Ok(mut font) = q_fonts.get_mut(row.label) {
            font.weight = if state.override_indicator {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            };
        }

        let label_tok = q_styles
            .get(row.label)
            .ok()
            .and_then(|s| s.text)
            .unwrap_or(TextToken::Primary);
        commands
            .entity(row.label)
            .insert(TextColor(scale_alpha(label_tok.resolve(&palette), alpha_factor)));

        let desc_tok = q_styles
            .get(row.description)
            .ok()
            .and_then(|s| s.text)
            .unwrap_or(TextToken::Muted);
        commands
            .entity(row.description)
            .insert(TextColor(scale_alpha(desc_tok.resolve(&palette), alpha_factor)));

        if let Some(rs) = root_style {
            if let Some(border_tok) = rs.border {
                commands.entity(root).insert(BorderColor::all(scale_alpha(
                    border_tok.resolve(&palette),
                    alpha_factor,
                )));
            }
            if let Some(surface_tok) = rs.surface {
                commands.entity(root).insert(BackgroundColor(scale_alpha(
                    surface_tok.resolve(&palette),
                    alpha_factor,
                )));
            }
        }
    }
}

/// Spawns a compact trailing `Revert` (`↺`, [`Icon::RotateCcw`]) icon button under `parent`
/// (typically `row.trailing.unwrap()`).
///
/// Emits [`bevy::ui_widgets::Activate`] when clicked or activated via keyboard.
pub fn spawn_revert_button(world: &mut World, parent: Entity, disabled: bool) -> Entity {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let btn = world
        .spawn((
            ChildOf(parent),
            Node {
                width: px(22.0),
                height: px(22.0),
                min_width: px(22.0),
                min_height: px(22.0),
                padding: UiRect::all(px(2.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                flex_shrink: 0.0,
                ..default()
            },
            Button,
            FormRowRevertButton,
            TabIndex(0),
            Hovered::default(),
            FocusIndicator,
            PetalsThemeManaged,
            EntityCursor::System(if disabled {
                SystemCursorIcon::NotAllowed
            } else {
                SystemCursorIcon::Pointer
            }),
            WidgetStyle::frame(SurfaceToken::Chip, BorderToken::Chip),
        ))
        .id();

    let icon_font = font_from(world, PETALS_LUCIDE_FONT, 12.5);
    world.spawn((
        ChildOf(btn),
        Text::new(String::from(Icon::RotateCcw.unicode())),
        icon_font,
        LucideIconGlyph,
        WidgetStyle::ink(if disabled {
            TextToken::Placeholder
        } else {
            TextToken::Muted
        }),
        Pickable::IGNORE,
    ));

    paint_widget_styles(world, btn, &palette);
    set_disabled(world, btn, disabled);
    btn
}

/// Spawns a compact trailing purple Blender-Driver `fx` toggle pill button under `parent`
/// (typically `row.trailing.unwrap()`).
///
/// When `active` is `true`, renders with [`SurfaceToken::Driver`], [`BorderToken::Driver`], and
/// [`TextToken::Driver`]; when `false`, renders as a neutral muted chip. Emits
/// [`bevy::ui_widgets::Activate`] when clicked or activated via keyboard.
pub fn spawn_driver_toggle_pill(
    world: &mut World,
    parent: Entity,
    active: bool,
    disabled: bool,
) -> Entity {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let mut fx_font = widget_font(world, true, SMALL_SIZE);
    fx_font.weight = FontWeight::SEMIBOLD;

    let btn = world
        .spawn((
            ChildOf(parent),
            Node {
                height: px(20.0),
                min_height: px(20.0),
                padding: UiRect::axes(px(6.0), px(1.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(10.0)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                flex_shrink: 0.0,
                ..default()
            },
            Button,
            FormRowDriverToggle { active },
            TabIndex(0),
            Hovered::default(),
            FocusIndicator,
            PetalsThemeManaged,
            EntityCursor::System(if disabled {
                SystemCursorIcon::NotAllowed
            } else {
                SystemCursorIcon::Pointer
            }),
            WidgetStyle::driver_pill(active),
        ))
        .id();

    let ink = if active {
        TextToken::Driver
    } else if disabled {
        TextToken::Placeholder
    } else {
        TextToken::Muted
    };
    world.spawn((
        ChildOf(btn),
        Text::new("fx"),
        fx_font,
        WidgetStyle::ink(ink),
        Pickable::IGNORE,
    ));

    paint_widget_styles(world, btn, &palette);
    set_disabled(world, btn, disabled);
    btn
}

/// Updates the `active` purple driver state of a [`FormRowDriverToggle`] pill button in-place.
pub fn set_driver_toggle_active(world: &mut World, button_entity: Entity, active: bool) {
    let disabled = world
        .get::<bevy::ui::InteractionDisabled>(button_entity)
        .is_some();
    world
        .entity_mut(button_entity)
        .insert((FormRowDriverToggle { active }, WidgetStyle::driver_pill(active)));
    let ink = if active {
        TextToken::Driver
    } else if disabled {
        TextToken::Placeholder
    } else {
        TextToken::Muted
    };
    if let Some(children) = world.get::<Children>(button_entity).map(|c| c.to_vec()) {
        for child in children {
            if world.get::<Text>(child).is_some() {
                world.entity_mut(child).insert(WidgetStyle::ink(ink));
            }
        }
    }
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    paint_widget_styles(world, button_entity, &palette);
}
