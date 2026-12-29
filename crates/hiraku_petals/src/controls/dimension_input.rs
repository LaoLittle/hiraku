//! [`PetalsDimensionInput`] — compact single-row UI layout dimension control (`fit | fill | px | % | vw | vh`).
//!
//! Combines a full-featured [`PetalsScalarInput`] (horizontal drag scrubbing, keyboard editing,
//! soft/hard numeric bounds, raw spelling preservation, optional spatial axis accent) with a
//! compact unit selector pill. When a keyword unit (`Fit` / `Fill`) is active, the numeric field
//! collapses cleanly while preserving the last numeric draft for when the user switches back to
//! `px` / `%` / `vw` / `vh`.

use bevy::{
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    text::FontWeight,
    ui::InteractionDisabled,
    ui_widgets::Activate,
};

use super::{
    dropdown::{DropdownOption, DropdownSelected, DropdownSpec, spawn_dropdown_overlay},
    form_row::ValidationState,
    helpers::{set_disabled, visible, widget_font},
    overlay::{OverlayDismissReason, OverlayDismissed, PetalsOverlaySystems, dismiss_overlay},
    scalar_input::{
        DEFAULT_SCALAR_MAX_DECIMALS, PetalsScalarInputProps, PetalsScalarParts, ScalarDragState,
        ScalarDraftChanged, ScalarEditCancelled, ScalarEditMode, ScalarInputConfig,
        ScalarPrefixAccent, ScalarValueChange, cancel_scalar_edit_session,
        finish_scalar_edit_session, format_scalar_value, format_scalar_value_within_bounds,
        is_scalar_input_active, parse_scalar_text, spawn_scalar_input, sync_scalar_input,
        validate_scalar_text,
    },
};
use crate::theme::{
    PetalsPalette, PetalsThemeManaged, RADIUS, SMALL_SIZE, TextToken, WidgetStyle,
    paint_widget_styles,
};

/// Single-axis UI dimension unit supported by [`PetalsDimensionInput`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum PetalsDimensionUnit {
    /// Intrinsic content sizing (`fit` — hides numeric input).
    Fit,
    /// Full parent axis sizing (`fill` — hides numeric input).
    Fill,
    /// Logical pixels (`px`).
    #[default]
    Px,
    /// Percentage of parent containing block (`%` / `.pct(...)`).
    Pct,
    /// Percentage of output viewport width (`vw`).
    Vw,
    /// Percentage of output viewport height (`vh`).
    Vh,
}

impl PetalsDimensionUnit {
    /// All six dimension units in canonical selector order.
    pub const ALL: [Self; 6] = [
        Self::Fit,
        Self::Fill,
        Self::Px,
        Self::Pct,
        Self::Vw,
        Self::Vh,
    ];

    /// Numeric-only dimension units (excluding keyword-only `Fit` and `Fill`, e.g. for `.position` / `.minSize`).
    pub const NUMERIC_ONLY: [Self; 4] = [Self::Px, Self::Pct, Self::Vw, Self::Vh];

    /// True for keyword units (`Fit`, `Fill`) that do not accept a numeric value.
    #[inline]
    pub const fn is_keyword(self) -> bool {
        matches!(self, Self::Fit | Self::Fill)
    }

    /// True for numeric units (`Px`, `Pct`, `Vw`, `Vh`) that display the scalar input.
    #[inline]
    pub const fn takes_number(self) -> bool {
        !self.is_keyword()
    }

    /// Stable machine identifier (`"fit"`, `"fill"`, `"px"`, `"pct"`, `"vw"`, `"vh"`).
    #[inline]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
            Self::Px => "px",
            Self::Pct => "pct",
            Self::Vw => "vw",
            Self::Vh => "vh",
        }
    }

    /// Compact pill label displayed alongside the scalar field (`"fit"`, `"fill"`, `"px"`, `"%"`, `"vw"`, `"vh"`).
    #[inline]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Fit => "fit",
            Self::Fill => "fill",
            Self::Px => "px",
            Self::Pct => "%",
            Self::Vw => "vw",
            Self::Vh => "vh",
        }
    }

    /// Descriptive label displayed in unit dropdown menus and expanded keyword pills.
    #[inline]
    pub const fn long_label(self) -> &'static str {
        match self {
            Self::Fit => "Fit",
            Self::Fill => "Fill",
            Self::Px => "px",
            Self::Pct => "% Parent",
            Self::Vw => "vw",
            Self::Vh => "vh",
        }
    }

    /// Parses a unit from its stable [`Self::id`] or short label.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "fit" => Some(Self::Fit),
            "fill" => Some(Self::Fill),
            "px" => Some(Self::Px),
            "pct" | "%" | "% parent" => Some(Self::Pct),
            "vw" => Some(Self::Vw),
            "vh" => Some(Self::Vh),
            _ => None,
        }
    }

    /// Returns the next unit after `self` within `allowed`, wrapping to the first entry.
    pub fn next_in(self, allowed: &[Self]) -> Self {
        if allowed.is_empty() {
            return self;
        }
        match allowed.iter().position(|u| *u == self) {
            Some(idx) => allowed[(idx + 1) % allowed.len()],
            None => allowed[0],
        }
    }
}

/// Interaction mode for the compact unit selector pill on [`PetalsDimensionInput`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum DimensionUnitSelectorMode {
    /// Clicking the unit pill opens an anchored dropdown menu listing all allowed units.
    #[default]
    Dropdown,
    /// Clicking the unit pill immediately cycles to the next allowed unit.
    Cycle,
}

/// Marker component placed on the root entity of a [`PetalsDimensionInput`].
#[derive(Component, Default, Clone, Copy, Debug, Reflect)]
#[reflect(Component, Default)]
pub struct PetalsDimensionInput;

/// Emitted on a [`PetalsDimensionInput`] root entity during live drag preview (`committed: false`)
/// and on atomic commits (`committed: true` on drag release, arrow step, `Enter`/blur, or unit change).
#[derive(EntityEvent, Clone, Debug, PartialEq)]
pub struct DimensionValueChange {
    #[event_target]
    pub entity: Entity,
    pub unit: PetalsDimensionUnit,
    /// `Some(number)` for numeric units (`Px`/`Pct`/`Vw`/`Vh`), `None` for keyword units (`Fit`/`Fill`).
    pub value: Option<f64>,
    /// Formatted numeric string (empty for `Fit`/`Fill`).
    pub formatted_number: String,
    pub committed: bool,
}

/// Emitted on a [`PetalsDimensionInput`] root entity whenever the user edits the numeric draft.
#[derive(EntityEvent, Clone, Debug, PartialEq, Eq)]
pub struct DimensionDraftChanged {
    #[event_target]
    pub entity: Entity,
    pub unit: PetalsDimensionUnit,
    pub text: String,
    pub validation: ValidationState,
}

/// Emitted on a [`PetalsDimensionInput`] root entity when `Escape` cancels an active scalar edit.
#[derive(EntityEvent, Clone, Debug, PartialEq, Eq)]
pub struct DimensionEditCancelled {
    #[event_target]
    pub entity: Entity,
    pub unit: PetalsDimensionUnit,
    pub restored_text: String,
}

/// Runtime state stored on a [`PetalsDimensionInput`] root entity.
#[derive(Component, Clone, Debug)]
pub struct DimensionInputState {
    pub unit: PetalsDimensionUnit,
    pub last_numeric_value: f64,
    pub last_numeric_text: String,
    pub allowed_units: Vec<PetalsDimensionUnit>,
    pub selector_mode: DimensionUnitSelectorMode,
    pub disabled: bool,
    pub open_dropdown: Option<Entity>,
    committed_numeric_value: f64,
    committed_numeric_text: String,
    pending_sync: Option<PetalsDimensionInputProps>,
}

/// Sub-entity handles attached to a [`PetalsDimensionInput`] root and returned by [`spawn_dimension_input`].
#[derive(Component, Clone, Copy, Debug)]
pub struct PetalsDimensionParts {
    pub root: Entity,
    pub scalar: PetalsScalarParts,
    pub unit_button: Entity,
    pub unit_label: Entity,
}

/// Configuration properties for [`spawn_dimension_input`] and [`sync_dimension_input`].
#[derive(Clone, Debug)]
pub struct PetalsDimensionInputProps {
    pub unit: PetalsDimensionUnit,
    /// Raw numeric draft text shown when `unit.takes_number()`.
    pub raw_text: String,
    /// Optional verbatim numeric display spelling preserved until edited/dragged (like [`PetalsScalarInputProps`]).
    pub raw_display_text: Option<String>,
    /// Numeric fallback value remembered when toggling between keyword (`Fit`/`Fill`) and numeric units.
    pub value: f64,
    /// Permitted units shown in the selector pill / dropdown (defaults to all 6 units).
    pub allowed_units: Vec<PetalsDimensionUnit>,
    /// Whether clicking the unit pill opens a dropdown or cycles inline.
    pub selector_mode: DimensionUnitSelectorMode,
    /// Optional legacy symmetric bounds (`[min, max]`, overridden when soft/hard bounds are set).
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Comfortable drag-scrubbing soft bounds.
    pub soft_min: Option<f64>,
    pub soft_max: Option<f64>,
    /// Hard keyboard entry, validation, and absolute clamping bounds.
    pub hard_min: Option<f64>,
    pub hard_max: Option<f64>,
    /// Optional step quantum for drag scrubbing and Up/Down stepping.
    pub step: Option<f64>,
    pub min_decimals: u8,
    pub max_decimals: u8,
    /// Optional inline prefix label (e.g. `"W"`, `"H"`, `"X"`, `"Y"`).
    pub prefix: Option<String>,
    /// Optional spatial axis accent color on the scalar field.
    pub prefix_accent: Option<Color>,
    pub placeholder: String,
    pub mono: bool,
    pub validation: ValidationState,
    pub assigned: bool,
    pub disabled: bool,
}

impl Default for PetalsDimensionInputProps {
    fn default() -> Self {
        Self {
            unit: PetalsDimensionUnit::Px,
            raw_text: "0".to_string(),
            raw_display_text: None,
            value: 0.0,
            allowed_units: PetalsDimensionUnit::ALL.to_vec(),
            selector_mode: DimensionUnitSelectorMode::Dropdown,
            min: None,
            max: None,
            soft_min: None,
            soft_max: None,
            hard_min: None,
            hard_max: None,
            step: Some(1.0),
            min_decimals: 0,
            max_decimals: DEFAULT_SCALAR_MAX_DECIMALS,
            prefix: None,
            prefix_accent: None,
            placeholder: String::new(),
            mono: true,
            validation: ValidationState::Valid,
            assigned: true,
            disabled: false,
        }
    }
}

impl PetalsDimensionInputProps {
    /// Creates dimension props from a unit and raw numeric draft string.
    pub fn new(unit: PetalsDimensionUnit, raw_text: impl Into<String>) -> Self {
        let raw_text = raw_text.into();
        let value = parse_scalar_text(&raw_text, true).unwrap_or(0.0);
        let assigned = unit.is_keyword() || !raw_text.trim().is_empty();
        Self {
            unit,
            raw_text,
            value,
            assigned,
            ..default()
        }
    }

    /// Creates numeric dimension props formatted cleanly from `value`.
    pub fn from_number(unit: PetalsDimensionUnit, value: f64) -> Self {
        let raw_text = format_scalar_value(value, true, 0, DEFAULT_SCALAR_MAX_DECIMALS);
        Self {
            unit,
            raw_text,
            value,
            ..default()
        }
    }

    /// Creates keyword dimension props (`Fit` or `Fill`), remembering `fallback_numeric` for switching back.
    pub fn keyword(unit: PetalsDimensionUnit, fallback_numeric: f64) -> Self {
        let raw_text = format_scalar_value(fallback_numeric, true, 0, DEFAULT_SCALAR_MAX_DECIMALS);
        Self {
            unit,
            raw_text,
            value: fallback_numeric,
            ..default()
        }
    }

    pub fn with_allowed_units(mut self, units: impl Into<Vec<PetalsDimensionUnit>>) -> Self {
        self.allowed_units = units.into();
        self
    }

    pub const fn with_selector_mode(mut self, mode: DimensionUnitSelectorMode) -> Self {
        self.selector_mode = mode;
        self
    }

    pub const fn with_range(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        self.min = min;
        self.max = max;
        self.soft_min = min;
        self.soft_max = max;
        self.hard_min = min;
        self.hard_max = max;
        self
    }

    pub const fn with_soft_range(mut self, soft_min: Option<f64>, soft_max: Option<f64>) -> Self {
        self.soft_min = soft_min;
        self.soft_max = soft_max;
        self
    }

    pub const fn with_hard_range(mut self, hard_min: Option<f64>, hard_max: Option<f64>) -> Self {
        self.hard_min = hard_min;
        self.hard_max = hard_max;
        self.min = hard_min;
        self.max = hard_max;
        self
    }

    pub const fn with_bounds(
        mut self,
        soft_min: Option<f64>,
        soft_max: Option<f64>,
        hard_min: Option<f64>,
        hard_max: Option<f64>,
    ) -> Self {
        self.soft_min = soft_min;
        self.soft_max = soft_max;
        self.hard_min = hard_min;
        self.hard_max = hard_max;
        self.min = hard_min;
        self.max = hard_max;
        self
    }

    pub const fn with_step(mut self, step: Option<f64>) -> Self {
        self.step = step;
        self
    }

    pub fn with_decimals(mut self, min_decimals: u8, max_decimals: u8) -> Self {
        self.min_decimals = min_decimals;
        self.max_decimals = max_decimals.max(min_decimals);
        self
    }

    pub fn with_raw_display_text(mut self, raw_display_text: Option<String>) -> Self {
        if let Some(ref raw) = raw_display_text
            && !raw.trim().is_empty()
        {
            self.assigned = true;
        }
        self.raw_display_text = raw_display_text;
        self
    }

    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        let p = prefix.into();
        self.prefix = (!p.is_empty()).then_some(p);
        self
    }

    pub fn with_axis_accent(mut self, accent: ScalarPrefixAccent) -> Self {
        self.prefix_accent = Some(accent.color());
        self
    }

    pub const fn with_prefix_accent(mut self, accent: Option<Color>) -> Self {
        self.prefix_accent = accent;
        self
    }

    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn with_validation(mut self, validation: ValidationState) -> Self {
        self.validation = validation;
        self
    }

    pub const fn with_assigned(mut self, assigned: bool) -> Self {
        self.assigned = assigned;
        self
    }

    pub const fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    fn normalized_allowed_units(&self) -> Vec<PetalsDimensionUnit> {
        let mut units = Vec::with_capacity(self.allowed_units.len().max(1));
        for &u in &self.allowed_units {
            if !units.contains(&u) {
                units.push(u);
            }
        }
        if units.is_empty() {
            units.push(self.unit);
        }
        units
    }

    fn to_scalar_props(&self) -> PetalsScalarInputProps {
        PetalsScalarInputProps {
            raw_text: self.raw_text.clone(),
            raw_display_text: self.raw_display_text.clone(),
            value: self.value,
            allow_float: true,
            is_integer: false,
            min: self.min,
            max: self.max,
            soft_min: self.soft_min,
            soft_max: self.soft_max,
            hard_min: self.hard_min,
            hard_max: self.hard_max,
            step: self.step,
            min_decimals: self.min_decimals,
            max_decimals: self.max_decimals,
            prefix: self.prefix.clone(),
            prefix_accent: self.prefix_accent,
            suffix: None,
            placeholder: self.placeholder.clone(),
            mono: self.mono,
            validation: self.validation.clone(),
            assigned: self.assigned,
            disabled: self.disabled,
        }
    }
}

fn pill_text_for_unit(unit: PetalsDimensionUnit) -> &'static str {
    if unit.is_keyword() {
        unit.long_label()
    } else {
        unit.short_label()
    }
}

/// Spawns a single-row [`PetalsDimensionInput`] under `parent` (safe in headless unit-test worlds
/// as well as full workbench apps).
pub fn spawn_dimension_input(
    world: &mut World,
    parent: Entity,
    props: PetalsDimensionInputProps,
) -> PetalsDimensionParts {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let allowed_units = props.normalized_allowed_units();
    let effective_unit = if allowed_units.contains(&props.unit) {
        props.unit
    } else {
        allowed_units[0]
    };
    let initial_display_text = props
        .raw_display_text
        .clone()
        .unwrap_or_else(|| props.raw_text.clone());

    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4.0),
                flex_grow: 1.0,
                min_width: px(0.0),
                ..default()
            },
            PetalsDimensionInput,
            DimensionInputState {
                unit: effective_unit,
                last_numeric_value: props.value,
                last_numeric_text: initial_display_text.clone(),
                allowed_units,
                selector_mode: props.selector_mode,
                disabled: props.disabled,
                open_dropdown: None,
                committed_numeric_value: props.value,
                committed_numeric_text: initial_display_text,
                pending_sync: None,
            },
            PetalsThemeManaged,
        ))
        .id();

    let scalar = spawn_scalar_input(world, root, props.to_scalar_props());
    if let Some(mut scalar_node) = world.get_mut::<Node>(scalar.root) {
        scalar_node.display = visible(effective_unit.takes_number());
    }

    let is_keyword = effective_unit.is_keyword();
    let unit_button = world
        .spawn((
            ChildOf(root),
            bevy::ui_widgets::Button,
            TabIndex(0),
            Node {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                min_height: px(24.0),
                min_width: px(34.0),
                flex_grow: if is_keyword { 1.0 } else { 0.0 },
                flex_shrink: 0.0,
                padding: UiRect::axes(px(6.0), px(2.0)),
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                ..default()
            },
            WidgetStyle::chip(is_keyword),
        ))
        .id();

    let mut pill_font = widget_font(world, false, SMALL_SIZE);
    pill_font.weight = FontWeight::MEDIUM;
    let ink = if props.disabled {
        TextToken::Muted
    } else if is_keyword {
        TextToken::Accent
    } else {
        TextToken::Primary
    };
    let unit_label = world
        .spawn((
            ChildOf(unit_button),
            Text::new(pill_text_for_unit(effective_unit)),
            pill_font,
            WidgetStyle::ink(ink),
            Pickable::IGNORE,
        ))
        .id();

    paint_widget_styles(world, unit_button, &palette);
    set_disabled(world, root, props.disabled);
    set_disabled(world, unit_button, props.disabled);

    let parts = PetalsDimensionParts {
        root,
        scalar,
        unit_button,
        unit_label,
    };
    world.entity_mut(root).insert(parts);

    // Forward embedded PetalsScalarInput events to the PetalsDimensionInput root.
    world
        .entity_mut(scalar.root)
        .observe(
            move |ev: On<ScalarValueChange>,
                  mut q_state: Query<&mut DimensionInputState>,
                  mut commands: Commands| {
                let Ok(mut state) = q_state.get_mut(root) else {
                    return;
                };
                // Enforce unit policy before committing or forwarding any numeric change (R2-P1-13).
                if !state.allowed_units.is_empty() && !state.allowed_units.contains(&state.unit) {
                    let replacement = state
                        .allowed_units
                        .iter()
                        .copied()
                        .find(|u| u.takes_number())
                        .unwrap_or(state.allowed_units[0]);
                    state.unit = replacement;
                    let disabled = state.disabled;
                    commands.queue(move |world: &mut World| {
                        if let Some(parts) = world.get::<PetalsDimensionParts>(root).copied() {
                            apply_unit_visuals(world, parts, replacement, disabled);
                        }
                    });
                }
                state.last_numeric_value = ev.value;
                state.last_numeric_text = ev.formatted.clone();
                if ev.committed {
                    state.committed_numeric_value = ev.value;
                    state.committed_numeric_text = ev.formatted.clone();
                    state.pending_sync = None;
                }
                if state.unit.is_keyword() {
                    return;
                }
                let unit = state.unit;
                commands.trigger(DimensionValueChange {
                    entity: root,
                    unit,
                    value: Some(ev.value),
                    formatted_number: ev.formatted.clone(),
                    committed: ev.committed,
                });
            },
        )
        .observe(
            move |ev: On<ScalarDraftChanged>,
                  q_state: Query<&DimensionInputState>,
                  mut commands: Commands| {
                let Ok(state) = q_state.get(root) else {
                    return;
                };
                if state.unit.is_keyword() {
                    return;
                }
                commands.trigger(DimensionDraftChanged {
                    entity: root,
                    unit: state.unit,
                    text: ev.text.clone(),
                    validation: ev.validation.clone(),
                });
            },
        )
        .observe(
            move |ev: On<ScalarEditCancelled>,
                  mut q_state: Query<&mut DimensionInputState>,
                  mut commands: Commands| {
                let Ok(mut state) = q_state.get_mut(root) else {
                    return;
                };
                // Restore authoritative numeric state unconditionally from the pre-edit committed
                // snapshot; never reparse rounded presentation text during rollback (R2-P1-15).
                state.last_numeric_value = state.committed_numeric_value;
                state.last_numeric_text = state.committed_numeric_text.clone();
                let has_pending_sync = state.pending_sync.is_some();
                let unit = state.unit;
                if has_pending_sync {
                    commands.queue(move |world: &mut World| {
                        reconcile_pending_dimension_sync(world, root);
                    });
                }
                if unit.is_keyword() {
                    return;
                }
                commands.trigger(DimensionEditCancelled {
                    entity: root,
                    unit,
                    restored_text: ev.restored_text.clone(),
                });
            },
        );

    // Handle unit selector pill activation (Cycle inline or open Dropdown overlay).
    world.entity_mut(unit_button).observe(
        move |ev: On<Activate>,
              q_disabled: Query<(), With<InteractionDisabled>>,
              mut commands: Commands| {
            if q_disabled.contains(ev.entity) {
                return;
            }
            commands.queue(move |world: &mut World| {
                activate_dimension_unit_pill(world, root);
            });
        },
    );

    parts
}

/// Returns `true` when the embedded scalar input is being edited/scrubbed OR the unit selector
/// dropdown is currently open — indicating external sync should preserve live user interaction.
pub fn is_dimension_input_active(world: &World, dim_root: Entity) -> bool {
    if let Some(state) = world.get::<DimensionInputState>(dim_root)
        && state.open_dropdown.is_some()
    {
        return true;
    }
    if let Some(parts) = world.get::<PetalsDimensionParts>(dim_root)
        && is_scalar_input_active(world, parts.scalar.root)
    {
        return true;
    }
    false
}

/// Updates a mounted [`PetalsDimensionInput`] in-place while preserving active user edits
/// and enforcing updated unit and hard-bound policies coherently (R2-P1-13).
pub fn sync_dimension_input(
    world: &mut World,
    dim_root: Entity,
    props: &PetalsDimensionInputProps,
) {
    let Some(parts) = world.get::<PetalsDimensionParts>(dim_root).copied() else {
        return;
    };
    let allowed_units = props.normalized_allowed_units();
    let effective_unit = if allowed_units.contains(&props.unit) {
        props.unit
    } else {
        allowed_units[0]
    };

    // Dismiss any open unit dropdown immediately when its option list, selector mode, or disabled
    // state has become obsolete so stale/disallowed choices can never remain open.
    if let Some((prev_allowed, open_dropdown)) = world
        .get::<DimensionInputState>(dim_root)
        .map(|s| (s.allowed_units.clone(), s.open_dropdown))
        && let Some(overlay) = open_dropdown
        && (prev_allowed != allowed_units
            || props.disabled
            || props.selector_mode != DimensionUnitSelectorMode::Dropdown)
    {
        if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root) {
            state.open_dropdown = None;
        }
        dismiss_overlay(world, overlay, OverlayDismissReason::Programmatic);
    }

    let mut active = is_dimension_input_active(world, dim_root);
    let scalar_active = is_scalar_input_active(world, parts.scalar.root);

    // If active editing is underway on a unit that is no longer permitted by `allowed_units`,
    // immediately transition to an allowed unit (exiting scalar edit if only keywords remain).
    let mut reconciled_active_unit: Option<PetalsDimensionUnit> = None;
    if active {
        if let Some(current_unit) = world.get::<DimensionInputState>(dim_root).map(|s| s.unit)
            && !allowed_units.contains(&current_unit)
        {
            let replacement = if scalar_active {
                if effective_unit.takes_number() {
                    effective_unit
                } else {
                    allowed_units
                        .iter()
                        .copied()
                        .find(|u| u.takes_number())
                        .unwrap_or(effective_unit)
                }
            } else {
                effective_unit
            };
            if replacement.is_keyword() && scalar_active {
                cancel_scalar_edit_session(world, parts.scalar.root);
                active = is_dimension_input_active(world, dim_root);
            } else {
                reconciled_active_unit = Some(replacement);
            }
        }
    }

    if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root) {
        state.allowed_units = allowed_units;
        state.selector_mode = props.selector_mode;
        state.disabled = props.disabled;
        if !active {
            state.unit = effective_unit;
            let display_text = props
                .raw_display_text
                .clone()
                .unwrap_or_else(|| props.raw_text.clone());
            state.last_numeric_value = props.value;
            state.last_numeric_text = display_text.clone();
            state.committed_numeric_value = props.value;
            state.committed_numeric_text = display_text;
            state.pending_sync = None;
        } else {
            if let Some(next_unit) = reconciled_active_unit {
                state.unit = next_unit;
            }
            state.pending_sync = Some(props.clone());
        }
    }

    if !active {
        sync_scalar_input(world, parts.scalar.root, &props.to_scalar_props());
        apply_unit_visuals(world, parts, effective_unit, props.disabled);
    } else {
        // Enforce updated numeric constraints immediately without clobbering the user's live draft
        // text or pre-edit committed fallback.
        if let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(parts.scalar.root) {
            cfg.min = props.min;
            cfg.max = props.max;
            cfg.soft_min = props.soft_min;
            cfg.soft_max = props.soft_max;
            cfg.hard_min = props.hard_min;
            cfg.hard_max = props.hard_max;
            cfg.step = props.step;
            cfg.min_decimals = props.min_decimals;
            cfg.max_decimals = props.max_decimals;
        }
        let is_editing = world
            .get::<ScalarDragState>(parts.scalar.root)
            .is_some_and(|d| d.mode == ScalarEditMode::Editing);
        if is_editing
            && let Some(raw) = world
                .get::<bevy::text::EditableText>(parts.scalar.text_input)
                .map(|e| e.value().to_string())
            && let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(parts.scalar.root)
        {
            cfg.validation = validate_scalar_text(
                raw.trim(),
                cfg.effective_allow_float(),
                cfg.effective_hard_min(),
                cfg.effective_hard_max(),
            );
        }
        if let Some(next_unit) = reconciled_active_unit {
            apply_unit_visuals(world, parts, next_unit, props.disabled);
        }
        set_disabled(world, parts.scalar.root, props.disabled);
        set_disabled(world, parts.scalar.text_input, props.disabled);
    }
    set_disabled(world, dim_root, props.disabled);
    set_disabled(world, parts.unit_button, props.disabled);
}

fn reconcile_pending_dimension_sync(world: &mut World, dim_root: Entity) {
    if is_dimension_input_active(world, dim_root) {
        return;
    }
    let pending = world
        .get_mut::<DimensionInputState>(dim_root)
        .and_then(|mut s| s.pending_sync.take());
    if let Some(props) = pending {
        sync_dimension_input(world, dim_root, &props);
    }
}

fn reconcile_pending_dimension_sync_system(world: &mut World) {
    let candidates: Vec<Entity> = world
        .query_filtered::<(Entity, &DimensionInputState), With<PetalsDimensionInput>>()
        .iter(world)
        .filter_map(|(entity, state)| state.pending_sync.is_some().then_some(entity))
        .collect();
    for entity in candidates {
        reconcile_pending_dimension_sync(world, entity);
    }
}

pub(super) struct PetalsDimensionInputPlugin;

impl Plugin for PetalsDimensionInputPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            reconcile_pending_dimension_sync_system.after(PetalsOverlaySystems::Escape),
        );
    }
}

/// Programmatically switches the active unit of `dim_root` (if permitted by `allowed_units` and
/// not disabled), updates visibility and pill visuals, and emits [`DimensionValueChange`] with
/// `committed: true`. Returns `true` if the unit changed.
pub fn set_dimension_unit(
    world: &mut World,
    dim_root: Entity,
    next_unit: PetalsDimensionUnit,
) -> bool {
    let Some(parts) = world.get::<PetalsDimensionParts>(dim_root).copied() else {
        return false;
    };
    let Some((current_unit, allowed, disabled, mut numeric_val, last_text)) = world
        .get::<DimensionInputState>(dim_root)
        .map(|s| {
            (
                s.unit,
                s.allowed_units.clone(),
                s.disabled,
                s.last_numeric_value,
                s.last_numeric_text.clone(),
            )
        })
    else {
        return false;
    };
    if disabled || next_unit == current_unit || !allowed.contains(&next_unit) {
        return false;
    }

    // Resolve any active embedded scalar edit session before switching units (P1-20).
    let mut last_text = last_text;
    match finish_scalar_edit_session(world, parts.scalar.root) {
        Ok(Some((draft_val, draft_text))) => {
            numeric_val = draft_val;
            last_text = draft_text;
        }
        Ok(None) => {}
        Err(_) => {
            return false;
        }
    }

    let (hard_min, hard_max, min_dec, max_dec) = world
        .get::<ScalarInputConfig>(parts.scalar.root)
        .map(|cfg| {
            (
                cfg.effective_hard_min(),
                cfg.effective_hard_max(),
                cfg.min_decimals,
                cfg.max_decimals,
            )
        })
        .unwrap_or((None, None, 0, DEFAULT_SCALAR_MAX_DECIMALS));

    let mut clamped = false;
    if next_unit.takes_number() {
        if !numeric_val.is_finite() {
            numeric_val = 0.0;
            clamped = true;
        }
        if let Some(lo) = hard_min
            && numeric_val < lo
        {
            numeric_val = lo;
            clamped = true;
        }
        if let Some(hi) = hard_max
            && numeric_val > hi
        {
            numeric_val = hi;
            clamped = true;
        }
    }

    let formatted = if next_unit.takes_number() {
        format_scalar_value_within_bounds(numeric_val, true, min_dec, max_dec, hard_min, hard_max)
    } else {
        String::new()
    };

    // Preserve display spelling only when not clamped and numerically identical (P2-08).
    let emitted_text = if next_unit.takes_number() {
        let trimmed_last = last_text.trim();
        let retains_spelling = !clamped
            && !trimmed_last.is_empty()
            && parse_scalar_text(trimmed_last, true).is_some_and(|parsed| {
                let forbids_negative_sign =
                    hard_min.is_some_and(|lo| lo >= 0.0) && trimmed_last.starts_with('-');
                !forbids_negative_sign && parsed == numeric_val
            });
        if retains_spelling {
            last_text.clone()
        } else {
            formatted
        }
    } else {
        String::new()
    };

    if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root) {
        state.unit = next_unit;
        state.last_numeric_value = numeric_val;
        state.committed_numeric_value = numeric_val;
        state.pending_sync = None;
        if next_unit.takes_number() {
            state.last_numeric_text = emitted_text.clone();
            state.committed_numeric_text = emitted_text.clone();
        } else {
            state.last_numeric_text = last_text;
            state.committed_numeric_text = state.last_numeric_text.clone();
        }
    }

    apply_unit_visuals(world, parts, next_unit, disabled);

    if next_unit.takes_number() {
        if let Some(cfg) = world.get::<ScalarInputConfig>(parts.scalar.root).cloned() {
            let sync_props = PetalsScalarInputProps {
                raw_text: emitted_text.clone(),
                raw_display_text: Some(emitted_text.clone()),
                value: numeric_val,
                allow_float: cfg.allow_float,
                is_integer: cfg.is_integer,
                min: cfg.min,
                max: cfg.max,
                soft_min: cfg.soft_min,
                soft_max: cfg.soft_max,
                hard_min: cfg.hard_min,
                hard_max: cfg.hard_max,
                step: cfg.step,
                min_decimals: cfg.min_decimals,
                max_decimals: cfg.max_decimals,
                prefix: None,
                prefix_accent: cfg.prefix_accent,
                suffix: None,
                placeholder: String::new(),
                mono: true,
                validation: ValidationState::Valid,
                assigned: true,
                disabled,
            };
            // Only update the scalar text/fallback without wiping prefix/placeholder.
            if let Some(mut scalar_cfg) = world.get_mut::<ScalarInputConfig>(parts.scalar.root) {
                scalar_cfg.fallback_value = sync_props.value;
                scalar_cfg.raw_display_text = sync_props.raw_display_text.clone();
                scalar_cfg.validation = ValidationState::Valid;
                scalar_cfg.assigned = true;
            }
            if let Ok((mut editable, mut sync)) = world
                .entity_mut(parts.scalar.text_input)
                .get_components_mut::<(&mut bevy::text::EditableText, &mut super::text_field::FieldSync)>()
            {
                super::text_field::seed_text_field(&mut editable, &mut sync, sync_props.raw_text);
            }
        }
    }

    world.trigger(DimensionValueChange {
        entity: dim_root,
        unit: next_unit,
        value: next_unit.takes_number().then_some(numeric_val),
        formatted_number: emitted_text,
        committed: true,
    });
    true
}

/// Cycles `dim_root` to the next unit in its `allowed_units` list and returns the new unit if changed.
pub fn cycle_dimension_unit(world: &mut World, dim_root: Entity) -> Option<PetalsDimensionUnit> {
    let (current, allowed) = world
        .get::<DimensionInputState>(dim_root)
        .map(|s| (s.unit, s.allowed_units.clone()))?;
    let next = current.next_in(&allowed);
    set_dimension_unit(world, dim_root, next).then_some(next)
}

fn apply_unit_visuals(
    world: &mut World,
    parts: PetalsDimensionParts,
    unit: PetalsDimensionUnit,
    disabled: bool,
) {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let is_keyword = unit.is_keyword();

    if let Some(mut scalar_node) = world.get_mut::<Node>(parts.scalar.root) {
        scalar_node.display = visible(unit.takes_number());
    }
    if let Some(mut btn_node) = world.get_mut::<Node>(parts.unit_button) {
        btn_node.flex_grow = if is_keyword { 1.0 } else { 0.0 };
    }
    if let Some(mut style) = world.get_mut::<WidgetStyle>(parts.unit_button) {
        *style = WidgetStyle::chip(is_keyword);
    }
    if let Some(mut text) = world.get_mut::<Text>(parts.unit_label) {
        let next = pill_text_for_unit(unit);
        if text.0 != next {
            text.0 = next.to_string();
        }
    }
    let ink = if disabled {
        TextToken::Muted
    } else if is_keyword {
        TextToken::Accent
    } else {
        TextToken::Primary
    };
    if let Some(mut style) = world.get_mut::<WidgetStyle>(parts.unit_label) {
        *style = WidgetStyle::ink(ink);
    }
    paint_widget_styles(world, parts.unit_button, &palette);
}

fn activate_dimension_unit_pill(world: &mut World, dim_root: Entity) {
    let Some(parts) = world.get::<PetalsDimensionParts>(dim_root).copied() else {
        return;
    };
    let Some((current_unit, allowed_units, selector_mode, disabled, open_dropdown)) = world
        .get::<DimensionInputState>(dim_root)
        .map(|s| {
            (
                s.unit,
                s.allowed_units.clone(),
                s.selector_mode,
                s.disabled,
                s.open_dropdown,
            )
        })
    else {
        return;
    };
    if disabled
        || allowed_units.is_empty()
        || (allowed_units.len() == 1 && allowed_units[0] == current_unit)
    {
        return;
    }

    match selector_mode {
        DimensionUnitSelectorMode::Cycle => {
            cycle_dimension_unit(world, dim_root);
        }
        DimensionUnitSelectorMode::Dropdown => {
            if let Some(overlay) = open_dropdown {
                if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root) {
                    state.open_dropdown = None;
                }
                dismiss_overlay(world, overlay, OverlayDismissReason::Programmatic);
                return;
            }

            let options = allowed_units
                .iter()
                .map(|&unit| DropdownOption {
                    id: unit.id().to_string(),
                    label: unit.long_label().to_string(),
                    badge: (unit.short_label() != unit.long_label())
                        .then(|| unit.short_label().to_string()),
                    ..default()
                })
                .collect();

            let dd = spawn_dropdown_overlay(
                world,
                parts.unit_button,
                DropdownSpec {
                    options,
                    selected: Some(current_unit.id().to_string()),
                    width: 148.0,
                    max_height: 260.0,
                },
            );
            let overlay_root = dd.root;
            if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root) {
                state.open_dropdown = Some(overlay_root);
            }

            world
                .entity_mut(overlay_root)
                .observe(move |ev: On<DropdownSelected>, mut commands: Commands| {
                    let chosen = PetalsDimensionUnit::from_id(&ev.option_id);
                    commands.queue(move |world: &mut World| {
                        if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root)
                            && state.open_dropdown == Some(overlay_root)
                        {
                            state.open_dropdown = None;
                        }
                        if let Some(unit) = chosen {
                            set_dimension_unit(world, dim_root, unit);
                        }
                    });
                })
                .observe(move |ev: On<OverlayDismissed>, mut commands: Commands| {
                    let reason = ev.reason;
                    commands.queue(move |world: &mut World| {
                        if let Some(mut state) = world.get_mut::<DimensionInputState>(dim_root)
                            && state.open_dropdown == Some(overlay_root)
                        {
                            state.open_dropdown = None;
                        }
                        if reason != OverlayDismissReason::SelectionMade {
                            reconcile_pending_dimension_sync(world, dim_root);
                        }
                    });
                });
        }
    }
}
