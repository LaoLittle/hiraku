//! [`PetalsScalarInput`] / [`PetalsDragValue`] — Feathers-style dual-mode (horizontal drag
//! scrubbing + full keyboard `EditableText` editing) numeric scalar input control.
//!
//! Features:
//! - **Horizontal Drag Scrubbing**: Pressing and dragging horizontally past [`DRAG_THRESHOLD_PX`]
//!   (`|dx| >= 3.0` logical pixels) scrubs the numeric value smoothly without entering text-cursor
//!   focus. Displays `SystemCursorIcon::EwResize` while idle/scrubbing, supports `Shift` (`0.1x`
//!   fine precision) and `Alt`/`Ctrl` (`10x` coarse multiplier), clamps to `[min, max]`, respects
//!   `allow_float` and `step`, and formats cleanly without floating-point noise.
//! - **Keyboard `EditableText` Editing**: Clicking without dragging (`|dx| < 3.0`), double-clicking,
//!   or `Tab`-focusing enters full text editing (`SystemCursorIcon::Text`), supporting digits,
//!   signs, decimals, scientific notation, arrows, `Enter`/blur commit, and `Escape` revert.
//! - **Neutral Body & Optional Spatial Axis Accent**: Keeps body background and outer validation
//!   borders completely neutral; when `prefix_accent: Some(color)` is explicitly supplied (for
//!   spatial `X`/`Y`/`Z` coordinates), renders a subtle `2px` left vertical accent strip and tints
//!   the prefix label while keeping `R`/`G`/`B`/`A` channels and ordinary scalars neutral gray.
//! - **Live vs Atomic Commit Events**: Emits [`ScalarValueChange`] with `committed: false` during
//!   live drag preview and `committed: true` on drag release, arrow step, or `Enter`/blur commit.

use std::collections::HashSet;

use bevy::{
    feathers::{
        constants::{fonts, size},
        focus::FocusWithinIndicator,
    },
    input::{
        ButtonState,
        keyboard::{KeyCode, KeyboardInput},
    },
    input_focus::{
        FocusCause, FocusGained, FocusLost, FocusedInput, InputFocus, tab_navigation::TabIndex,
    },
    picking::{
        cursor::EntityCursor,
        events::{
            PointerCancel, PointerDrag, PointerDragEnd, PointerDragStart, PointerPress,
            PointerRelease,
        },
        hover::Hovered,
        pointer::PointerButton,
    },
    prelude::*,
    text::{
        EditableText, FontSize, FontSourceTemplate, FontWeight, LineBreak, TextCursorStyle,
        TextEdit, TextEditChange, TextReadWriteMode,
    },
    ui::{InteractionDisabled, UiScale, UiSystems},
    ui_widgets::TextInput,
    window::SystemCursorIcon,
};

use super::{
    form_row::ValidationState,
    helpers::{set_disabled, visible, widget_font},
    overlay::PetalsOverlaySystems,
    text_field::{FieldSync, TextField, seed_text_field},
};
use crate::theme::{
    BODY_SIZE, GAP, PetalsPalette, PetalsThemeLocked, PetalsThemeManaged, PetalsThemeSystems,
    RADIUS, SMALL_SIZE,
};

/// Minimum horizontal drag distance in logical pixels before drag scrubbing activates.
///
/// Movements smaller than `3.0` pixels on pointer release are treated as a click to enter
/// keyboard [`EditableText`] editing mode.
pub const DRAG_THRESHOLD_PX: f32 = 3.0;

/// Logical pixels per unit step at `1.0x` modifier speed (`0.5` steps per pixel -> 2px per step).
const PIXELS_PER_UNIT_STEP: f64 = 2.0;

/// Default maximum decimal places retained when formatting scrubbed floating-point values.
pub const DEFAULT_SCALAR_MAX_DECIMALS: u8 = 6;

/// Semantic low-saturation spatial axis accent colors for [`PetalsScalarInput`].
///
/// Apply these **only** to spatial coordinate axes (`X` / `Y` / `Z`). Leave `prefix_accent: None`
/// on ordinary single-value scalars (`scale`, `duration`, `fontSize`, `opacity`, etc.) and
/// `R` / `G` / `B` / `A` color channels so body backgrounds and validation borders stay neutral.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScalarPrefixAccent {
    /// Soft coral (`#E06C75`) for horizontal / X spatial axis.
    X,
    /// Soft mint (`#7EC891`) for vertical / Y spatial axis.
    Y,
    /// Soft sky (`#6CB6EB`) for depth / Z spatial axis.
    Z,
    /// Explicit custom accent color.
    Custom(Color),
}

impl ScalarPrefixAccent {
    /// Soft coral (`#E06C75`) for X spatial axis.
    pub const COLOR_X: Color = Color::srgb(
        0xE0 as f32 / 255.0,
        0x6C as f32 / 255.0,
        0x75 as f32 / 255.0,
    );
    /// Soft mint (`#7EC891`) for Y spatial axis.
    pub const COLOR_Y: Color = Color::srgb(
        0x7E as f32 / 255.0,
        0xC8 as f32 / 255.0,
        0x91 as f32 / 255.0,
    );
    /// Soft sky (`#6CB6EB`) for Z spatial axis.
    pub const COLOR_Z: Color = Color::srgb(
        0x6C as f32 / 255.0,
        0xB6 as f32 / 255.0,
        0xEB as f32 / 255.0,
    );

    /// Resolves this spatial axis accent to a [`Color`].
    pub const fn color(self) -> Color {
        match self {
            Self::X => Self::COLOR_X,
            Self::Y => Self::COLOR_Y,
            Self::Z => Self::COLOR_Z,
            Self::Custom(c) => c,
        }
    }
}

/// Emitted on a [`PetalsScalarInput`] root entity during live drag preview (`committed: false`)
/// and on atomic commit (`committed: true` on drag release, arrow step, `Enter`, or valid blur).
#[derive(EntityEvent, Clone, Debug, PartialEq)]
pub struct ScalarValueChange {
    #[event_target]
    pub entity: Entity,
    pub value: f64,
    pub formatted: String,
    pub committed: bool,
}

/// Emitted on a [`PetalsScalarInput`] root entity whenever the user edits raw text in keyboard
/// mode, carrying the unformatted draft and its live [`ValidationState`].
#[derive(EntityEvent, Clone, Debug, PartialEq, Eq)]
pub struct ScalarDraftChanged {
    #[event_target]
    pub entity: Entity,
    pub text: String,
    pub validation: ValidationState,
}

/// Emitted on a [`PetalsScalarInput`] root entity when `Escape` cancels an active keyboard edit
/// or drag scrub and restores the pre-edit text.
#[derive(EntityEvent, Clone, Debug, PartialEq, Eq)]
pub struct ScalarEditCancelled {
    #[event_target]
    pub entity: Entity,
    pub restored_text: String,
}

/// Active interaction mode of a [`PetalsScalarInput`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
pub enum ScalarEditMode {
    /// Unfocused and ready for drag scrubbing or click-to-edit.
    #[default]
    Idle,
    /// Pointer is pressed on the scrub surface, awaiting [`DRAG_THRESHOLD_PX`] (`|dx| >= 3px`).
    PressPending,
    /// Horizontal drag scrubbing is active (`|dx| >= 3px`).
    Scrubbing,
    /// Keyboard [`EditableText`] editing is active.
    Editing,
}

/// Runtime numeric constraints and visual configuration stored on a [`PetalsScalarInput`] root.
#[derive(Component, Clone, Debug)]
pub struct ScalarInputConfig {
    pub fallback_value: f64,
    pub allow_float: bool,
    pub is_integer: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub soft_min: Option<f64>,
    pub soft_max: Option<f64>,
    pub hard_min: Option<f64>,
    pub hard_max: Option<f64>,
    pub step: Option<f64>,
    pub min_decimals: u8,
    pub max_decimals: u8,
    pub raw_display_text: Option<String>,
    pub prefix_accent: Option<Color>,
    pub validation: ValidationState,
    pub assigned: bool,
}

impl Default for ScalarInputConfig {
    fn default() -> Self {
        Self {
            fallback_value: 0.0,
            allow_float: true,
            is_integer: false,
            min: None,
            max: None,
            soft_min: None,
            soft_max: None,
            hard_min: None,
            hard_max: None,
            step: None,
            min_decimals: 0,
            max_decimals: DEFAULT_SCALAR_MAX_DECIMALS,
            raw_display_text: None,
            prefix_accent: None,
            validation: ValidationState::Valid,
            assigned: true,
        }
    }
}

impl ScalarInputConfig {
    /// Returns `true` when this scalar control operates strictly on integers.
    #[inline]
    pub const fn effective_is_integer(&self) -> bool {
        self.is_integer || !self.allow_float
    }

    /// Returns `true` when floating-point values are permitted.
    #[inline]
    pub const fn effective_allow_float(&self) -> bool {
        !self.effective_is_integer()
    }

    #[inline]
    const fn has_explicit_dual_bounds(&self) -> bool {
        self.soft_min.is_some()
            || self.soft_max.is_some()
            || self.hard_min.is_some()
            || self.hard_max.is_some()
    }

    /// Effective soft lower bound used during normal drag scrubbing.
    #[inline]
    pub const fn effective_soft_min(&self) -> Option<f64> {
        if self.has_explicit_dual_bounds() {
            self.soft_min
        } else {
            self.min
        }
    }

    /// Effective soft upper bound used during normal drag scrubbing.
    #[inline]
    pub const fn effective_soft_max(&self) -> Option<f64> {
        if self.has_explicit_dual_bounds() {
            self.soft_max
        } else {
            self.max
        }
    }

    /// Effective hard lower bound used for keyboard entry, validation, and absolute clamping.
    #[inline]
    pub const fn effective_hard_min(&self) -> Option<f64> {
        if let Some(lo) = self.hard_min {
            Some(lo)
        } else if self.has_explicit_dual_bounds() {
            None
        } else {
            self.min
        }
    }

    /// Effective hard upper bound used for keyboard entry, validation, and absolute clamping.
    #[inline]
    pub const fn effective_hard_max(&self) -> Option<f64> {
        if let Some(hi) = self.hard_max {
            Some(hi)
        } else if self.has_explicit_dual_bounds() {
            None
        } else {
            self.max
        }
    }

    /// Sets symmetric soft and hard bounds (`[min, max]`).
    pub const fn with_range(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        self.min = min;
        self.max = max;
        self.soft_min = min;
        self.soft_max = max;
        self.hard_min = min;
        self.hard_max = max;
        self
    }

    /// Sets comfortable drag-scrubbing soft bounds (`[soft_min, soft_max]`).
    pub const fn with_soft_range(mut self, soft_min: Option<f64>, soft_max: Option<f64>) -> Self {
        self.soft_min = soft_min;
        self.soft_max = soft_max;
        self
    }

    /// Sets hard keyboard/clamping bounds (`[hard_min, hard_max]`).
    pub const fn with_hard_range(mut self, hard_min: Option<f64>, hard_max: Option<f64>) -> Self {
        self.hard_min = hard_min;
        self.hard_max = hard_max;
        self.min = hard_min;
        self.max = hard_max;
        self
    }

    /// Sets both soft drag bounds and hard clamping/validation bounds.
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

    /// Configures strict integer mode (`is_integer: true` disables decimal fractions).
    pub const fn with_integer(mut self, is_integer: bool) -> Self {
        self.is_integer = is_integer;
        self.allow_float = !is_integer;
        self
    }

    /// Preserves an initial verbatim display string (e.g. `"300ms"`, `"0.300s"`, `"1.00"`)
    /// until the user actively edits or drags the control.
    pub fn with_raw_display_text(mut self, raw_display_text: Option<String>) -> Self {
        self.raw_display_text = raw_display_text;
        self
    }
}

/// Runtime drag/edit state tracked on a [`PetalsScalarInput`] root.
#[derive(Component, Clone, Debug, Default)]
pub struct ScalarDragState {
    pub mode: ScalarEditMode,
    pub drag_start_value: f64,
    pub pre_edit_text: String,
    pub pre_edit_raw_display_text: Option<String>,
    pub pre_edit_validation: ValidationState,
    pub(crate) pre_edit_fallback_value: f64,
    pub accumulated_dx: f32,
    pub max_abs_dx: f32,
    pub value_offset: f64,
    pub last_scrub_text: String,
    pub cancel_pending: bool,
    /// Keys already handled by `FocusedInput<KeyboardInput>` in the current frame so the headless
    /// `ButtonInput<KeyCode>` fallback in `Update` never double-steps in real Winit windows.
    pub(crate) focused_keys_handled_this_frame: Vec<KeyCode>,
    /// Keys handled by the headless `ButtonInput<KeyCode>` fallback while still pressed so a
    /// same-press `FocusedInput<KeyboardInput>` event never double-steps either.
    pub(crate) button_fallback_keys_held: Vec<KeyCode>,
}

/// Sub-entity handles attached to a [`PetalsScalarInput`] root and returned by [`spawn_scalar_input`].
#[derive(Component, Clone, Copy, Debug)]
pub struct PetalsScalarParts {
    pub root: Entity,
    pub accent_strip: Entity,
    pub prefix: Entity,
    pub text_input: Entity,
    pub scrubber: Entity,
    pub placeholder: Entity,
    pub suffix: Entity,
}

/// Alias for [`PetalsScalarInput`] matching drag-value naming conventions.
pub type PetalsDragValue = PetalsScalarInput;

/// Alias for [`PetalsScalarInputProps`].
pub type PetalsDragValueProps = PetalsScalarInputProps;

/// Feathers-style draggable + keyboard-editable scalar input `SceneComponent`.
#[derive(SceneComponent, Default, Clone, Reflect)]
#[scene(PetalsScalarInputProps)]
#[reflect(Component, Default, Clone)]
pub struct PetalsScalarInput;

/// Properties for [`PetalsScalarInput`] (usable with `@PetalsScalarInput { ... }` and [`spawn_scalar_input`]).
#[derive(Clone, Debug)]
pub struct PetalsScalarInputProps {
    /// Initial raw text shown in the input (preserves exact draft spelling until scrubbed/edited).
    pub raw_text: String,
    /// Optional explicit verbatim display spelling (e.g. `"300ms"`, `"0.300s"`, `"1.00"`)
    /// preserved without reformatting until the user actively edits or drags the control.
    pub raw_display_text: Option<String>,
    /// Fallback numeric value used if `raw_text` is empty or carries unit suffixes when drag begins.
    pub value: f64,
    /// Whether floating-point values (decimals and scientific notation) are allowed.
    pub allow_float: bool,
    /// When `true`, forces strict integer stepping, dragging, validation, and formatting without decimals.
    pub is_integer: bool,
    /// Optional legacy inclusive minimum bound (used when neither soft nor hard bounds are set).
    pub min: Option<f64>,
    /// Optional legacy inclusive maximum bound (used when neither soft nor hard bounds are set).
    pub max: Option<f64>,
    /// Optional comfortable lower bound for horizontal drag scrubbing.
    pub soft_min: Option<f64>,
    /// Optional comfortable upper bound for horizontal drag scrubbing.
    pub soft_max: Option<f64>,
    /// Optional hard lower bound for direct keyboard entry, validation, and absolute clamping.
    pub hard_min: Option<f64>,
    /// Optional hard upper bound for direct keyboard entry, validation, and absolute clamping.
    pub hard_max: Option<f64>,
    /// Optional step quantum for drag scrubbing and Up/Down arrow stepping.
    pub step: Option<f64>,
    /// Minimum decimal places to retain when formatting float values (`0` -> `"1"`, `1` -> `"1.0"`).
    pub min_decimals: u8,
    /// Maximum decimal places when formatting scrubbed float values (default `6`).
    pub max_decimals: u8,
    /// Optional compact inline prefix label (e.g. `"X"`, `"Y"`, `"R"`, `"G"`, `"B"`, `"A"`).
    pub prefix: Option<String>,
    /// Optional spatial axis accent (`Some(color)` draws a `2px` left strip and tints the prefix;
    /// `None` keeps prefix neutral gray).
    pub prefix_accent: Option<Color>,
    /// Optional compact inline trailing unit suffix label (e.g. `"px"`, `"%"`, `"ms"`, `"s"`).
    pub suffix: Option<String>,
    /// Optional placeholder shown when the text buffer is empty.
    pub placeholder: String,
    /// Whether to render the numeric text in monospace font (default `true`).
    pub mono: bool,
    /// Initial validation state controlling warning/error border highlighting.
    pub validation: ValidationState,
    /// Whether the field is considered assigned (affects neutral border contrast).
    pub assigned: bool,
    /// Whether interaction is disabled.
    pub disabled: bool,
}

impl Default for PetalsScalarInputProps {
    fn default() -> Self {
        Self {
            raw_text: "0".to_string(),
            raw_display_text: None,
            value: 0.0,
            allow_float: true,
            is_integer: false,
            min: None,
            max: None,
            soft_min: None,
            soft_max: None,
            hard_min: None,
            hard_max: None,
            step: None,
            min_decimals: 0,
            max_decimals: DEFAULT_SCALAR_MAX_DECIMALS,
            prefix: None,
            prefix_accent: None,
            suffix: None,
            placeholder: String::new(),
            mono: true,
            validation: ValidationState::Valid,
            assigned: true,
            disabled: false,
        }
    }
}

impl PetalsScalarInputProps {
    /// Creates scalar props seeded from a raw draft string.
    pub fn new(raw_text: impl Into<String>, allow_float: bool) -> Self {
        let raw_text = raw_text.into();
        let value = parse_scalar_text(&raw_text, true)
            .or_else(|| parse_leading_scalar_number(&raw_text))
            .unwrap_or(0.0);
        let assigned = !raw_text.trim().is_empty();
        Self {
            raw_text,
            value,
            allow_float,
            is_integer: !allow_float,
            assigned,
            ..default()
        }
    }

    /// Creates scalar props formatted from a numeric `f64`.
    pub fn from_number(value: f64, allow_float: bool) -> Self {
        let raw_text = format_scalar_value(value, allow_float, 0, DEFAULT_SCALAR_MAX_DECIMALS);
        Self {
            raw_text,
            value,
            allow_float,
            is_integer: !allow_float,
            ..default()
        }
    }

    /// Creates strict integer scalar props from an `i64` (preserving exact integer digits).
    pub fn from_integer(value: i64) -> Self {
        Self {
            raw_text: value.to_string(),
            value: value as f64,
            allow_float: false,
            is_integer: true,
            ..default()
        }
    }

    /// Sets symmetric soft and hard bounds (`[min, max]`, 100% backward-compatible).
    pub fn with_range(mut self, min: Option<f64>, max: Option<f64>) -> Self {
        self.min = min;
        self.max = max;
        self.soft_min = min;
        self.soft_max = max;
        self.hard_min = min;
        self.hard_max = max;
        self
    }

    /// Sets comfortable drag-scrubbing soft bounds (`[soft_min, soft_max]`).
    pub const fn with_soft_range(mut self, soft_min: Option<f64>, soft_max: Option<f64>) -> Self {
        self.soft_min = soft_min;
        self.soft_max = soft_max;
        self
    }

    /// Sets hard keyboard entry, validation, and clamping bounds (`[hard_min, hard_max]`).
    pub const fn with_hard_range(mut self, hard_min: Option<f64>, hard_max: Option<f64>) -> Self {
        self.hard_min = hard_min;
        self.hard_max = hard_max;
        self.min = hard_min;
        self.max = hard_max;
        self
    }

    /// Sets both soft drag bounds and hard keyboard/clamping bounds.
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

    /// Configures strict integer mode (`is_integer: true` disables decimal fractions).
    pub const fn with_integer(mut self, is_integer: bool) -> Self {
        self.is_integer = is_integer;
        self.allow_float = !is_integer;
        self
    }

    /// Sets an optional verbatim raw display string (e.g. `"300ms"`, `"0.300s"`, `"1.00"`)
    /// preserved without reformatting until the user actively edits or drags the control.
    pub fn with_raw_display_text(mut self, raw_display_text: Option<String>) -> Self {
        if let Some(ref s) = raw_display_text {
            self.assigned = !s.trim().is_empty();
        }
        self.raw_display_text = raw_display_text;
        self
    }

    pub(crate) fn initial_display_text(&self) -> String {
        self.raw_display_text
            .clone()
            .unwrap_or_else(|| self.raw_text.clone())
    }

    pub(crate) fn to_config(&self) -> ScalarInputConfig {
        let is_int = self.is_integer || !self.allow_float;
        ScalarInputConfig {
            fallback_value: self.value,
            allow_float: !is_int,
            is_integer: is_int,
            min: self.min,
            max: self.max,
            soft_min: self.soft_min,
            soft_max: self.soft_max,
            hard_min: self.hard_min,
            hard_max: self.hard_max,
            step: self.step,
            min_decimals: self.min_decimals,
            max_decimals: self.max_decimals,
            raw_display_text: self.raw_display_text.clone(),
            prefix_accent: self.prefix_accent,
            validation: self.validation.clone(),
            assigned: self.assigned,
        }
    }

    pub fn with_step(mut self, step: Option<f64>) -> Self {
        self.step = step;
        self
    }

    pub fn with_decimals(mut self, min_decimals: u8, max_decimals: u8) -> Self {
        self.min_decimals = min_decimals;
        self.max_decimals = max_decimals.max(min_decimals);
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

    pub fn with_prefix_accent(mut self, accent: Option<Color>) -> Self {
        self.prefix_accent = accent;
        self
    }

    pub fn with_suffix(mut self, suffix: impl Into<String>) -> Self {
        let s = suffix.into();
        self.suffix = (!s.is_empty()).then_some(s);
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

    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

#[derive(Component, Default, Clone, Copy)]
struct ScalarAccentStrip;

#[derive(Component, Default, Clone, Copy)]
struct ScalarPrefixLabel;

#[derive(Component, Default, Clone, Copy)]
struct ScalarPrefixText;

/// Marker placed on the inner [`EditableText`] entity of a [`PetalsScalarInput`].
#[derive(Component, Default, Clone, Copy)]
pub struct PetalsScalarText;

#[derive(Component, Default, Clone, Copy)]
struct ScalarScrubberOverlay;

#[derive(Component, Default, Clone, Copy)]
struct ScalarPlaceholderLabel;

#[derive(Component, Default, Clone, Copy)]
struct ScalarSuffixLabel;

#[derive(Component, Clone, Default)]
struct ScalarInitialSeed {
    raw_text: String,
    disabled: bool,
}

/// Returns the drag sensitivity multiplier for `Shift` (`0.1x` fine) and `Alt`/`Ctrl` (`10.0x` coarse).
#[inline]
pub fn scalar_modifier_multiplier(shift_fine: bool, alt_or_ctrl_coarse: bool) -> f64 {
    match (shift_fine, alt_or_ctrl_coarse) {
        (true, false) => 0.1,
        (false, true) => 10.0,
        _ => 1.0,
    }
}

/// Computes the base numeric step quantum for drag scrubbing and arrow-key stepping.
pub fn effective_scalar_unit_step(
    allow_float: bool,
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
) -> f64 {
    if let Some(s) = step
        && s.is_finite()
        && s > 0.0
    {
        return if allow_float { s } else { s.round().max(1.0) };
    }
    if !allow_float {
        return 1.0;
    }
    if let (Some(lo), Some(hi)) = (min, max) {
        let span = (hi - lo).abs();
        if span > 0.0 && span <= 2.0 {
            return 0.01;
        }
    }
    0.1
}

/// Parses a finite scalar value from `raw`, enforcing integer spelling when `!allow_float`.
pub fn parse_scalar_text(raw: &str, allow_float: bool) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !allow_float {
        let digits = trimmed.trim_start_matches(['+', '-']);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return trimmed.parse::<i64>().ok().map(|v| v as f64);
    }
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Extracts a leading finite numeric literal from a raw spelling with unit suffix
/// (such as `"300ms"`, `"0.300s"`, `"50%"`, `"18deg"`), returning `None` if no valid number prefix exists.
fn parse_leading_scalar_number(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let unit_trimmed = trimmed
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || matches!(c, '%' | '°' | '×'))
        .trim();
    if unit_trimmed.is_empty() || unit_trimmed.len() == trimmed.len() {
        return None;
    }
    unit_trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn resolve_drag_start_value(current_raw: &str, cfg: &ScalarInputConfig) -> f64 {
    let trimmed = current_raw.trim();
    if trimmed.is_empty() {
        let mut base = cfg.fallback_value;
        if let Some(lo) = cfg.effective_soft_min().or_else(|| cfg.effective_hard_min()) {
            base = base.max(lo);
        }
        if let Some(hi) = cfg.effective_soft_max().or_else(|| cfg.effective_hard_max()) {
            base = base.min(hi);
        }
        return base;
    }
    if cfg.raw_display_text.as_deref().map(str::trim) == Some(trimmed)
        && parse_scalar_text(trimmed, true).is_none()
    {
        return cfg.fallback_value;
    }
    // Preserve full committed precision when the displayed text is simply the formatted
    // presentation of `cfg.fallback_value` (e.g. `0.0000004` displayed as `"0"`).
    if cfg.fallback_value.is_finite() {
        let formatted_fallback = format_scalar_value_within_bounds(
            cfg.fallback_value,
            cfg.effective_allow_float(),
            cfg.min_decimals,
            cfg.max_decimals,
            cfg.effective_hard_min(),
            cfg.effective_hard_max(),
        );
        if trimmed == formatted_fallback {
            return cfg.fallback_value;
        }
    }
    parse_scalar_text(trimmed, true)
        .or_else(|| parse_leading_scalar_number(trimmed))
        .unwrap_or(cfg.fallback_value)
}

/// Validates a raw scalar draft without mutating or reformatting the user's spelling.
pub fn validate_scalar_text(
    raw: &str,
    allow_float: bool,
    min: Option<f64>,
    max: Option<f64>,
) -> ValidationState {
    if matches!(raw, "" | "+" | "-") || (allow_float && matches!(raw, "." | "-." | "+.")) {
        return ValidationState::Incomplete;
    }
    if !allow_float
        && !raw
            .trim_start_matches(['+', '-'])
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        return ValidationState::Error("Expected an integer".into());
    }
    let Ok(n) = raw.parse::<f64>() else {
        if allow_float
            && let Some((head, tail)) = raw.rsplit_once(['e', 'E'])
            && matches!(tail, "" | "+" | "-")
            && head.parse::<f64>().is_ok()
        {
            return ValidationState::Incomplete;
        }
        return ValidationState::Error("Invalid number".into());
    };
    if !n.is_finite() {
        return ValidationState::Error("Expected a finite number".into());
    }
    if let Some(min) = min
        && n < min
    {
        return ValidationState::Error(format!("Minimum {min}"));
    }
    if let Some(max) = max
        && n > max
    {
        return ValidationState::Error(format!("Maximum {max}"));
    }
    ValidationState::Valid
}

/// Eliminates IEEE-754 floating-point representation noise (e.g. `1.2000000000000002` -> `1.2`,
/// `-0.0` -> `0.0`) at up to `max_decimals` decimal places, without overflowing large finite values.
pub fn clean_scalar_float(value: f64, allow_float: bool, max_decimals: u8) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    if value == 0.0 {
        return 0.0;
    }
    if !allow_float {
        let r = value.round();
        return if r == 0.0 { 0.0 } else { r };
    }
    let places = max_decimals.min(12) as i32;
    let factor = 10_f64.powi(places);
    let scaled = value * factor;
    // Guard scale multiplication against overflow to `inf` or loss of fractional significance
    // above 2^52 (where IEEE-754 binary64 values have integer spacing >= 1.0).
    if !scaled.is_finite() || scaled.abs() >= 4_503_599_627_370_496.0 {
        return value;
    }
    let rounded = scaled.round() / factor;
    if !rounded.is_finite() {
        return value;
    }
    if rounded.abs() < 1e-12 {
        0.0
    } else {
        rounded
    }
}

fn format_exact_finite_scalar(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    if normalized == 0.0 {
        return "0".to_string();
    }
    let abs = normalized.abs();
    if normalized.fract() == 0.0 && abs < 9_007_199_254_740_992.0 {
        return format!("{}", normalized as i64);
    }
    if !(1e-9..1e15).contains(&abs) {
        return format!("{normalized:e}");
    }
    format!("{normalized}")
}

/// Formats a numeric scalar cleanly without float noise (e.g. `1.2000000000000002` -> `"1.2"`),
/// using roundtrip-safe scientific notation for huge magnitudes so output is always finite.
pub fn format_scalar_value(
    value: f64,
    allow_float: bool,
    min_decimals: u8,
    max_decimals: u8,
) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let cleaned = clean_scalar_float(value, allow_float, max_decimals.max(min_decimals));
    if !cleaned.is_finite() {
        return format_exact_finite_scalar(value);
    }
    if !allow_float {
        let rounded = cleaned.round();
        let rounded = if rounded == 0.0 { 0.0 } else { rounded };
        if rounded >= i64::MIN as f64 && rounded < 9_223_372_036_854_775_808.0 {
            return format!("{}", rounded as i64);
        }
        if rounded.abs() >= 1e15 {
            return format!("{rounded:e}");
        }
        return format!("{rounded:.0}");
    }
    if cleaned.abs() >= 1e15 {
        return format_exact_finite_scalar(cleaned);
    }
    let max_d = max_decimals.max(min_decimals).min(12) as usize;
    let min_d = (min_decimals as usize).min(max_d);
    if max_d == 0 {
        let r = cleaned.round();
        let r = if r == 0.0 { 0.0 } else { r };
        if r >= i64::MIN as f64 && r < 9_223_372_036_854_775_808.0 {
            return format!("{}", r as i64);
        }
        return format_exact_finite_scalar(r);
    }
    let raw = format!("{cleaned:.max_d$}");
    let Some((int_part, frac_part)) = raw.split_once('.') else {
        return raw;
    };
    let trimmed_frac = frac_part.trim_end_matches('0');
    let keep_len = trimmed_frac.len().max(min_d);
    let int_clean = if int_part == "-0" && keep_len == 0 {
        "0"
    } else if int_part == "-0" && frac_part[..keep_len].bytes().all(|b| b == b'0') {
        "0"
    } else {
        int_part
    };
    if keep_len == 0 {
        int_clean.to_string()
    } else {
        format!("{int_clean}.{}", &frac_part[..keep_len])
    }
}

/// Formats `value` at `[min_decimals, max_decimals]`, escalating precision when rounding at
/// `max_decimals` would produce a string that parses outside `[hard_min, hard_max]` (R2-P1-14).
pub(super) fn format_scalar_value_within_bounds(
    value: f64,
    allow_float: bool,
    min_decimals: u8,
    max_decimals: u8,
    hard_min: Option<f64>,
    hard_max: Option<f64>,
) -> String {
    let candidate = format_scalar_value(value, allow_float, min_decimals, max_decimals);
    if !allow_float || !value.is_finite() {
        return candidate;
    }
    let within_bounds = |v: f64| {
        v.is_finite()
            && hard_min.is_none_or(|lo| v >= lo)
            && hard_max.is_none_or(|hi| v <= hi)
    };
    if !within_bounds(value) {
        return candidate;
    }
    if parse_scalar_text(&candidate, true).is_some_and(within_bounds) {
        return candidate;
    }
    let base_max = max_decimals.max(min_decimals).min(12);
    for d in (base_max + 1)..=12 {
        let wider = format_scalar_value(value, true, min_decimals, d);
        if parse_scalar_text(&wider, true).is_some_and(within_bounds) {
            return wider;
        }
    }
    format_exact_finite_scalar(value)
}

/// Computes the scrubbed numeric value from `start_value` and accumulated `value_offset`,
/// applying step quantization, fine-precision override, `[min, max]` clamping, and float denoising.
#[allow(clippy::too_many_arguments)]
pub fn compute_scalar_drag_value(
    start_value: f64,
    value_offset: f64,
    allow_float: bool,
    min: Option<f64>,
    max: Option<f64>,
    step: Option<f64>,
    fine_precision: bool,
    max_decimals: u8,
) -> f64 {
    compute_scalar_drag_value_with_bounds(
        start_value,
        value_offset,
        allow_float,
        min,
        max,
        min,
        max,
        step,
        fine_precision,
        max_decimals,
    )
}

/// Computes the scrubbed numeric value with separate soft drag bounds (`[soft_min, soft_max]`)
/// and hard clamping bounds (`[hard_min, hard_max]`).
///
/// Normal drag scrubbing clamps within `[soft_min, soft_max]`, **except** when `start_value`
/// already started outside a soft bound (e.g. `1.5` when `soft = 0.0..=1.0, hard = 0.0..=4.0`),
/// in which case starting to drag never snap-jumps back to the soft bound while always clamping
/// unconditionally to `[hard_min, hard_max]`.
#[allow(clippy::too_many_arguments)]
pub fn compute_scalar_drag_value_with_bounds(
    start_value: f64,
    value_offset: f64,
    allow_float: bool,
    soft_min: Option<f64>,
    soft_max: Option<f64>,
    hard_min: Option<f64>,
    hard_max: Option<f64>,
    step: Option<f64>,
    fine_precision: bool,
    max_decimals: u8,
) -> f64 {
    let quantized_offset = if !allow_float {
        let q = step
            .filter(|s| s.is_finite() && *s >= 1.0)
            .map(|s| s.round())
            .unwrap_or(1.0);
        let q_eff = if fine_precision { 1.0 } else { q };
        (value_offset / q_eff).round() * q_eff
    } else if let Some(s) = step
        && s.is_finite()
        && s > 0.0
    {
        let q_eff = if fine_precision { s * 0.1 } else { s };
        (value_offset / q_eff).round() * q_eff
    } else {
        value_offset
    };

    let mut next = start_value + quantized_offset;
    if !next.is_finite() {
        next = if next.is_nan() {
            if start_value.is_finite() {
                start_value
            } else {
                0.0
            }
        } else if next.is_sign_positive() {
            hard_max.unwrap_or(f64::MAX)
        } else {
            hard_min.unwrap_or(f64::MIN)
        };
    }
    if !allow_float {
        next = next.round();
    }
    if let Some(s_lo) = soft_min
        && start_value >= s_lo
    {
        next = next.max(s_lo);
    }
    if let Some(s_hi) = soft_max
        && start_value <= s_hi
    {
        next = next.min(s_hi);
    }
    if let Some(h_lo) = hard_min {
        next = next.max(h_lo);
    }
    if let Some(h_hi) = hard_max {
        next = next.min(h_hi);
    }
    let mut cleaned = clean_scalar_float(next, allow_float, max_decimals);
    // Reapply hard bounds after quantization so rounding at `max_decimals` can never exceed
    // `[hard_min, hard_max]` (e.g. `1.006` at 2 decimals must not round up to `1.01`).
    if let Some(h_lo) = hard_min
        && cleaned < h_lo
    {
        cleaned = if allow_float {
            h_lo
        } else {
            let ceil = h_lo.ceil();
            if hard_max.is_none_or(|hi| ceil <= hi) {
                ceil
            } else {
                h_lo
            }
        };
    }
    if let Some(h_hi) = hard_max
        && cleaned > h_hi
    {
        cleaned = if allow_float {
            h_hi
        } else {
            let floor = h_hi.floor();
            if hard_min.is_none_or(|lo| floor >= lo) {
                floor
            } else {
                h_hi
            }
        };
    }
    if cleaned == 0.0 {
        0.0
    } else {
        cleaned
    }
}

impl PetalsScalarInput {
    /// Builds the declarative `Scene` for [`PetalsScalarInput`].
    pub fn scene(props: PetalsScalarInputProps) -> impl Scene {
        let palette = PetalsPalette::default();
        let has_strip = props.prefix_accent.is_some();
        let strip_display = visible(has_strip);
        let strip_color = props
            .prefix_accent
            .map(|c| c.with_alpha(0.88))
            .unwrap_or(Color::NONE);

        let prefix_display = visible(props.prefix.is_some());
        let prefix_str = props.prefix.clone().unwrap_or_default();
        let prefix_color = props.prefix_accent.unwrap_or(palette.text_muted);

        let suffix_display = visible(props.suffix.is_some());
        let suffix_str = props.suffix.clone().unwrap_or_default();

        let raw_seed = props.initial_display_text();
        let placeholder_display = visible(raw_seed.is_empty() && !props.placeholder.is_empty());
        let placeholder_str = props.placeholder.clone();

        let font_path = if props.mono {
            fonts::MONO
        } else {
            fonts::REGULAR
        };
        let border_color = resolve_scalar_border(
            &palette,
            &props.validation,
            false,
            false,
            props.assigned,
            props.disabled,
        );
        let config = props.to_config();
        let is_disabled = props.disabled;
        let init_cursor = if is_disabled {
            SystemCursorIcon::NotAllowed
        } else {
            SystemCursorIcon::EwResize
        };

        bsn! {
            Node {
                min_height: size::ROW_HEIGHT,
                min_width: px(44.0),
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4.0),
                padding: UiRect {
                    left: px(if has_strip { 0.0 } else { 6.0 }),
                    right: px(6.0),
                    top: px(2.0),
                    bottom: px(2.0),
                },
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                overflow: Overflow::clip(),
            }
            PetalsScalarInput
            ~{config}
            ScalarDragState
            PetalsThemeManaged
            FocusWithinIndicator
            Hovered
            BackgroundColor({palette.input_bg})
            BorderColor::all(border_color)
            Children [
                Node {
                    display: strip_display,
                    width: px(2.0),
                    align_self: AlignSelf::Stretch,
                    flex_shrink: 0.0,
                    margin: UiRect::right(px(2.0)),
                }
                ScalarAccentStrip
                PetalsThemeLocked
                BackgroundColor(strip_color)
                Pickable::IGNORE
                --
                Node {
                    display: prefix_display,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    padding: UiRect::horizontal(px(2.0)),
                    flex_shrink: 0.0,
                }
                ScalarPrefixLabel
                EntityCursor::System(init_cursor)
                on(on_scrubber_press)
                on(on_scrubber_release)
                on(on_scrubber_drag_start)
                on(on_scrubber_drag)
                on(on_scrubber_drag_end)
                on(on_scrubber_drag_cancel)
                Children [
                    Text(prefix_str)
                    ScalarPrefixText
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(SMALL_SIZE),
                        weight: FontWeight::SEMIBOLD,
                    }
                    TextColor(prefix_color)
                    PetalsThemeManaged
                    Pickable::IGNORE
                ]
                --
                Node {
                    flex_grow: 1.0,
                    min_width: px(20.0),
                    align_self: AlignSelf::Stretch,
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                }
                PetalsScalarText
                PetalsThemeManaged
                TextInput
                EditableText {
                    cursor_width: 0.3,
                }
                TextReadWriteMode::Static
                TextCursorStyle
                TextLayout {
                    linebreak: LineBreak::NoWrap,
                }
                TabIndex(0)
                TextFont {
                    font: FontSourceTemplate::Handle(font_path),
                    font_size: FontSize::Px(BODY_SIZE),
                    weight: FontWeight::NORMAL,
                }
                TextColor({palette.input_text})
                FieldSync {
                    last_committed: {raw_seed.clone()},
                    pending_seed: None,
                }
                ScalarInitialSeed {
                    raw_text: raw_seed,
                    disabled: is_disabled,
                }
                EntityCursor::System(init_cursor)
                on(on_scalar_text_edited)
                on(on_scalar_focus_gained)
                on(on_scalar_focus_lost)
                on(on_scalar_focused_key)
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0.0),
                        right: px(0.0),
                        top: px(0.0),
                        bottom: px(0.0),
                    }
                    ScalarScrubberOverlay
                    EntityCursor::System(init_cursor)
                    on(on_scrubber_press)
                    on(on_scrubber_release)
                    on(on_scrubber_drag_start)
                    on(on_scrubber_drag)
                    on(on_scrubber_drag_end)
                    on(on_scrubber_drag_cancel)
                    --
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(2.0),
                        top: px(2.0),
                        display: placeholder_display,
                    }
                    ScalarPlaceholderLabel
                    Text(placeholder_str)
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(SMALL_SIZE),
                        weight: FontWeight::NORMAL,
                    }
                    TextColor({palette.text_placeholder})
                    PetalsThemeManaged
                    Pickable::IGNORE
                ]
                --
                Node {
                    display: suffix_display,
                    align_items: AlignItems::Center,
                    flex_shrink: 0.0,
                    padding: UiRect::left(px(2.0)),
                }
                ScalarSuffixLabel
                Pickable::IGNORE
                Children [
                    Text(suffix_str)
                    TextFont {
                        font: FontSourceTemplate::Handle(fonts::REGULAR),
                        font_size: FontSize::Px(SMALL_SIZE),
                        weight: FontWeight::NORMAL,
                    }
                    TextColor({palette.text_muted})
                    PetalsThemeManaged
                    Pickable::IGNORE
                ]
            ]
        }
    }
}

/// Imperatively spawns a [`PetalsScalarInput`] under `parent` without requiring `AssetServer` or
/// `ScenePlugin` (safe in minimal headless unit-test worlds as well as full workbench apps).
pub fn spawn_scalar_input(
    world: &mut World,
    parent: Entity,
    props: PetalsScalarInputProps,
) -> PetalsScalarParts {
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let has_strip = props.prefix_accent.is_some();
    let strip_color = props
        .prefix_accent
        .map(|c| c.with_alpha(0.88))
        .unwrap_or(Color::NONE);
    let prefix_color = props.prefix_accent.unwrap_or(palette.text_muted);
    let init_cursor = EntityCursor::System(if props.disabled {
        SystemCursorIcon::NotAllowed
    } else {
        SystemCursorIcon::EwResize
    });
    let border_color = resolve_scalar_border(
        &palette,
        &props.validation,
        false,
        false,
        props.assigned,
        props.disabled,
    );

    let text_font = widget_font(world, props.mono, BODY_SIZE);
    let mut prefix_font = widget_font(world, false, SMALL_SIZE);
    prefix_font.weight = FontWeight::SEMIBOLD;
    let small_font = widget_font(world, false, SMALL_SIZE);
    let initial_display = props.initial_display_text();
    let config = props.to_config();

    let root = world
        .spawn((
            ChildOf(parent),
            Node {
                min_height: px(24.0),
                min_width: px(44.0),
                flex_grow: 1.0,
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: px(4.0),
                padding: UiRect {
                    left: px(if has_strip { 0.0 } else { GAP }),
                    right: px(GAP),
                    top: px(2.0),
                    bottom: px(2.0),
                },
                border: UiRect::all(px(1.0)),
                border_radius: BorderRadius::all(px(RADIUS)),
                overflow: Overflow::clip(),
                ..default()
            },
            PetalsScalarInput,
            config,
            ScalarDragState::default(),
            PetalsThemeManaged,
            FocusWithinIndicator,
            Hovered::default(),
            BackgroundColor(palette.input_bg),
            BorderColor::all(border_color),
        ))
        .id();

    let accent_strip = world
        .spawn((
            ChildOf(root),
            Node {
                display: visible(has_strip),
                width: px(2.0),
                align_self: AlignSelf::Stretch,
                flex_shrink: 0.0,
                margin: UiRect::right(px(2.0)),
                ..default()
            },
            ScalarAccentStrip,
            PetalsThemeLocked,
            BackgroundColor(strip_color),
            Pickable::IGNORE,
        ))
        .id();

    let prefix = world
        .spawn((
            ChildOf(root),
            Node {
                display: visible(props.prefix.is_some()),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                padding: UiRect::horizontal(px(2.0)),
                flex_shrink: 0.0,
                ..default()
            },
            ScalarPrefixLabel,
            init_cursor.clone(),
        ))
        .observe(on_scrubber_press)
        .observe(on_scrubber_release)
        .observe(on_scrubber_drag_start)
        .observe(on_scrubber_drag)
        .observe(on_scrubber_drag_end)
        .observe(on_scrubber_drag_cancel)
        .id();

    world.spawn((
        ChildOf(prefix),
        ScalarPrefixText,
        Text::new(props.prefix.unwrap_or_default()),
        prefix_font,
        TextColor(prefix_color),
        PetalsThemeManaged,
        Pickable::IGNORE,
    ));

    let mut editable = EditableText::new(&initial_display);
    editable.allow_newlines = false;
    editable.visible_lines = Some(1.0);

    let text_input = world
        .spawn((
            ChildOf(root),
            Node {
                flex_grow: 1.0,
                min_width: px(20.0),
                align_self: AlignSelf::Stretch,
                align_items: AlignItems::Center,
                overflow: Overflow::clip(),
                ..default()
            },
            PetalsScalarText,
            PetalsThemeManaged,
            TextInput,
            editable,
            if props.disabled {
                TextReadWriteMode::ReadOnly
            } else {
                TextReadWriteMode::Static
            },
            TextCursorStyle {
                color: palette.input_cursor,
                selection_color: palette.input_selection,
                unfocused_selection_color: palette.input_selection_unfocused,
                ..default()
            },
            TextLayout {
                linebreak: LineBreak::NoWrap,
                ..default()
            },
            TabIndex(0),
            text_font,
            TextColor(if props.disabled {
                palette.input_text_disabled
            } else {
                palette.input_text
            }),
            FieldSync {
                last_committed: initial_display.clone(),
                pending_seed: None,
            },
            init_cursor.clone(),
        ))
        .observe(on_scalar_text_edited)
        .observe(on_scalar_focus_gained)
        .observe(on_scalar_focus_lost)
        .observe(on_scalar_focused_key)
        .id();

    let scrubber = world
        .spawn((
            ChildOf(text_input),
            Node {
                position_type: PositionType::Absolute,
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..default()
            },
            ScalarScrubberOverlay,
            init_cursor,
        ))
        .observe(on_scrubber_press)
        .observe(on_scrubber_release)
        .observe(on_scrubber_drag_start)
        .observe(on_scrubber_drag)
        .observe(on_scrubber_drag_end)
        .observe(on_scrubber_drag_cancel)
        .id();

    let placeholder = world
        .spawn((
            ChildOf(text_input),
            Node {
                position_type: PositionType::Absolute,
                left: px(2.0),
                top: px(2.0),
                display: visible(initial_display.is_empty() && !props.placeholder.is_empty()),
                ..default()
            },
            ScalarPlaceholderLabel,
            Text::new(props.placeholder),
            small_font.clone(),
            TextColor(palette.text_placeholder),
            PetalsThemeManaged,
            Pickable::IGNORE,
        ))
        .id();

    world
        .entity_mut(text_input)
        .insert(TextField { placeholder });

    let suffix = world
        .spawn((
            ChildOf(root),
            Node {
                display: visible(props.suffix.is_some()),
                align_items: AlignItems::Center,
                flex_shrink: 0.0,
                padding: UiRect::left(px(2.0)),
                ..default()
            },
            ScalarSuffixLabel,
            Pickable::IGNORE,
        ))
        .id();

    world.spawn((
        ChildOf(suffix),
        Text::new(props.suffix.unwrap_or_default()),
        small_font,
        TextColor(palette.text_muted),
        PetalsThemeManaged,
        Pickable::IGNORE,
    ));

    let parts = PetalsScalarParts {
        root,
        accent_strip,
        prefix,
        text_input,
        scrubber,
        placeholder,
        suffix,
    };
    world.entity_mut(root).insert(parts);
    set_disabled(world, root, props.disabled);
    set_disabled(world, text_input, props.disabled);
    parts
}

/// Returns `true` while `scalar_root` is actively pressed, being drag-scrubbed, or focused for
/// keyboard typing — indicating external reconciliation should NOT overwrite its live text buffer.
pub fn is_scalar_input_active(world: &World, scalar_root: Entity) -> bool {
    if let Some(drag) = world.get::<ScalarDragState>(scalar_root)
        && drag.mode != ScalarEditMode::Idle
    {
        return true;
    }
    if let Some(parts) = world.get::<PetalsScalarParts>(scalar_root)
        && let Some(focused) = world.get_resource::<InputFocus>().and_then(InputFocus::get)
        && focused == parts.text_input
    {
        return true;
    }
    false
}

/// Resolves any active edit or scrub session on `scalar_root` before an enclosing composite
/// control (such as [`super::dimension_input::PetalsDimensionInput`]) switches units.
///
/// - If the scalar is idle, returns `Ok(None)`.
/// - If an active keyboard edit has an unchanged draft, exits editing cleanly and returns `Ok(None)`.
/// - If an active keyboard edit has a valid modified draft, commits it into the scalar's state,
///   exits editing cleanly, and returns `Ok(Some((value, trimmed_text)))`.
/// - If an active keyboard edit has an invalid/incomplete modified draft, updates validation state
///   and returns `Err(validation)` without tearing down the user's edit session.
pub(super) fn finish_scalar_edit_session(
    world: &mut World,
    scalar_root: Entity,
) -> Result<Option<(f64, String)>, ValidationState> {
    if !is_scalar_input_active(world, scalar_root) {
        return Ok(None);
    }
    let Some(parts) = world.get::<PetalsScalarParts>(scalar_root).copied() else {
        return Ok(None);
    };
    let disabled = world.get::<InteractionDisabled>(scalar_root).is_some();
    let (mode, pre_edit_text) = world
        .get::<ScalarDragState>(scalar_root)
        .map(|d| (d.mode, d.pre_edit_text.clone()))
        .unwrap_or((ScalarEditMode::Idle, String::new()));
    let focused = world
        .get_resource::<InputFocus>()
        .and_then(InputFocus::get)
        == Some(parts.text_input);

    let exit_edit_world = |world: &mut World| {
        if let Some(mut drag) = world.get_mut::<ScalarDragState>(scalar_root) {
            drag.mode = ScalarEditMode::Idle;
        }
        let cursor = EntityCursor::System(if disabled {
            SystemCursorIcon::NotAllowed
        } else {
            SystemCursorIcon::EwResize
        });
        world
            .entity_mut(parts.scrubber)
            .insert((Pickable::default(), cursor.clone()));
        world.entity_mut(parts.text_input).insert((
            if disabled {
                TextReadWriteMode::ReadOnly
            } else {
                TextReadWriteMode::Static
            },
            cursor,
        ));
        if let Some(mut focus) = world.get_resource_mut::<InputFocus>()
            && focus.get() == Some(parts.text_input)
        {
            focus.clear();
        }
    };

    if mode != ScalarEditMode::Editing && !focused {
        exit_edit_world(world);
        return Ok(None);
    }

    let raw = world
        .get::<EditableText>(parts.text_input)
        .map(|e| e.value().to_string())
        .unwrap_or_default();
    if raw == pre_edit_text {
        exit_edit_world(world);
        return Ok(None);
    }

    let (allow_float, hard_min, hard_max) = world
        .get::<ScalarInputConfig>(scalar_root)
        .map(|cfg| {
            (
                cfg.effective_allow_float(),
                cfg.effective_hard_min(),
                cfg.effective_hard_max(),
            )
        })
        .unwrap_or((true, None, None));

    let trimmed = raw.trim().to_string();
    let validation = validate_scalar_text(&trimmed, allow_float, hard_min, hard_max);
    if validation != ValidationState::Valid {
        if let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(scalar_root) {
            cfg.validation = validation.clone();
        }
        return Err(validation);
    }

    let Some(mut parsed) = parse_scalar_text(&trimmed, allow_float) else {
        let err = ValidationState::Error("Invalid number".into());
        if let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(scalar_root) {
            cfg.validation = err.clone();
        }
        return Err(err);
    };
    if let Some(lo) = hard_min {
        parsed = parsed.max(lo);
    }
    if let Some(hi) = hard_max {
        parsed = parsed.min(hi);
    }
    if !allow_float {
        parsed = parsed.round();
    }

    if let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(scalar_root) {
        cfg.raw_display_text = None;
        cfg.fallback_value = parsed;
        cfg.validation = ValidationState::Valid;
        cfg.assigned = !trimmed.is_empty();
    }
    if let Ok((mut editable, mut sync)) = world
        .entity_mut(parts.text_input)
        .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
    {
        if raw != trimmed {
            seed_text_field(&mut editable, &mut sync, trimmed.clone());
        } else {
            sync.last_committed.clone_from(&trimmed);
        }
    }
    if let Some(mut drag) = world.get_mut::<ScalarDragState>(scalar_root) {
        drag.pre_edit_text.clone_from(&trimmed);
        drag.pre_edit_raw_display_text = None;
        drag.pre_edit_validation = ValidationState::Valid;
        drag.pre_edit_fallback_value = parsed;
    }
    exit_edit_world(world);
    Ok(Some((parsed, trimmed)))
}

/// Exits any active edit or scrub session on `scalar_root` without committing the live draft.
pub(super) fn cancel_scalar_edit_session(world: &mut World, scalar_root: Entity) {
    let Some(parts) = world.get::<PetalsScalarParts>(scalar_root).copied() else {
        return;
    };
    let disabled = world.get::<InteractionDisabled>(scalar_root).is_some();
    if let Some(mut drag) = world.get_mut::<ScalarDragState>(scalar_root) {
        let was_scrubbing = drag.mode == ScalarEditMode::Scrubbing;
        let pre_fallback = drag.pre_edit_fallback_value;
        drag.mode = ScalarEditMode::Idle;
        drag.cancel_pending = false;
        if was_scrubbing
            && let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(scalar_root)
        {
            cfg.fallback_value = pre_fallback;
        }
    }
    let cursor = EntityCursor::System(if disabled {
        SystemCursorIcon::NotAllowed
    } else {
        SystemCursorIcon::EwResize
    });
    world
        .entity_mut(parts.scrubber)
        .insert((Pickable::default(), cursor.clone()));
    world.entity_mut(parts.text_input).insert((
        if disabled {
            TextReadWriteMode::ReadOnly
        } else {
            TextReadWriteMode::Static
        },
        cursor,
    ));
    if let Some(mut focus) = world.get_resource_mut::<InputFocus>()
        && focus.get() == Some(parts.text_input)
    {
        focus.clear();
    }
}

/// Updates a mounted [`PetalsScalarInput`] in-place (constraints, prefix, axis accent, suffix,
/// validation state, disabled state) while preserving live user text whenever active/focused.
pub fn sync_scalar_input(
    world: &mut World,
    scalar_root: Entity,
    props: &PetalsScalarInputProps,
) {
    let Some(parts) = world.get::<PetalsScalarParts>(scalar_root).copied() else {
        return;
    };
    let palette = world
        .get_resource::<PetalsPalette>()
        .copied()
        .unwrap_or_default();
    let active = is_scalar_input_active(world, scalar_root);

    if let Some(mut cfg) = world.get_mut::<ScalarInputConfig>(scalar_root) {
        let is_int = props.is_integer || !props.allow_float;
        cfg.fallback_value = props.value;
        cfg.allow_float = !is_int;
        cfg.is_integer = is_int;
        cfg.min = props.min;
        cfg.max = props.max;
        cfg.soft_min = props.soft_min;
        cfg.soft_max = props.soft_max;
        cfg.hard_min = props.hard_min;
        cfg.hard_max = props.hard_max;
        cfg.step = props.step;
        cfg.min_decimals = props.min_decimals;
        cfg.max_decimals = props.max_decimals;
        cfg.prefix_accent = props.prefix_accent;
        if !active {
            cfg.raw_display_text = props.raw_display_text.clone();
            cfg.validation = props.validation.clone();
        }
        cfg.assigned = props.assigned;
    }

    let has_strip = props.prefix_accent.is_some();
    if let Some(mut root_node) = world.get_mut::<Node>(scalar_root) {
        root_node.padding.left = px(if has_strip { 0.0 } else { GAP });
    }
    if let Some(mut strip_node) = world.get_mut::<Node>(parts.accent_strip) {
        strip_node.display = visible(has_strip);
    }
    if let Some(mut strip_bg) = world.get_mut::<BackgroundColor>(parts.accent_strip) {
        strip_bg.0 = props
            .prefix_accent
            .map(|c| c.with_alpha(0.88))
            .unwrap_or(Color::NONE);
    }

    if let Some(mut prefix_node) = world.get_mut::<Node>(parts.prefix) {
        prefix_node.display = visible(props.prefix.is_some());
    }
    if let Some(prefix_children) = world.get::<Children>(parts.prefix).map(|c| c.to_vec())
        && let Some(&label_ent) = prefix_children.first()
    {
        if let Some(mut text) = world.get_mut::<Text>(label_ent) {
            let next = props.prefix.as_deref().unwrap_or_default();
            if text.0 != next {
                text.0 = next.to_string();
            }
        }
        if let Some(mut color) = world.get_mut::<TextColor>(label_ent) {
            color.0 = props.prefix_accent.unwrap_or(palette.text_muted);
        }
    }

    if let Some(mut suffix_node) = world.get_mut::<Node>(parts.suffix) {
        suffix_node.display = visible(props.suffix.is_some());
    }
    if let Some(suffix_children) = world.get::<Children>(parts.suffix).map(|c| c.to_vec())
        && let Some(&label_ent) = suffix_children.first()
        && let Some(mut text) = world.get_mut::<Text>(label_ent)
    {
        let next = props.suffix.as_deref().unwrap_or_default();
        if text.0 != next {
            text.0 = next.to_string();
        }
    }

    if let Some(mut ph_text) = world.get_mut::<Text>(parts.placeholder)
        && ph_text.0 != props.placeholder
    {
        ph_text.0.clone_from(&props.placeholder);
    }

    if !active {
        let display_seed = props.initial_display_text();
        if let Ok((mut editable, mut sync)) = world
            .entity_mut(parts.text_input)
            .get_components_mut::<(&mut EditableText, &mut FieldSync)>()
        {
            seed_text_field(&mut editable, &mut sync, display_seed.clone());
        }
        if let Some(mut ph_node) = world.get_mut::<Node>(parts.placeholder) {
            ph_node.display = visible(display_seed.is_empty() && !props.placeholder.is_empty());
        }
    }

    set_disabled(world, scalar_root, props.disabled);
    set_disabled(world, parts.text_input, props.disabled);
}

fn resolve_scalar_border(
    palette: &PetalsPalette,
    validation: &ValidationState,
    focused: bool,
    hovered: bool,
    assigned: bool,
    disabled: bool,
) -> Color {
    match validation {
        ValidationState::Error(_) => return palette.border_error,
        ValidationState::Warning(_) | ValidationState::Incomplete => return palette.border_warning,
        ValidationState::Valid => {}
    }
    if disabled {
        return palette.border_field_unassigned;
    }
    if focused {
        return palette.border_selected;
    }
    if hovered {
        return palette.border_off_hover.with_alpha(0.75);
    }
    if assigned {
        palette.border_field_assigned
    } else {
        palette.border_field_unassigned
    }
}

fn find_scalar_root(
    from: Entity,
    q_parents: &Query<&ChildOf>,
    q_roots: &Query<(), With<PetalsScalarInput>>,
) -> Option<Entity> {
    if q_roots.contains(from) {
        return Some(from);
    }
    q_parents
        .iter_ancestors(from)
        .find(|ancestor| q_roots.contains(*ancestor))
}

fn on_init_scalar_scene_seed(
    add: On<Add<ScalarInitialSeed>>,
    mut q_seed: Query<(&ScalarInitialSeed, &mut EditableText, &ChildOf)>,
    q_children: Query<&Children>,
    q_strip: Query<(), With<ScalarAccentStrip>>,
    q_prefix: Query<(), With<ScalarPrefixLabel>>,
    q_scrubber: Query<(), With<ScalarScrubberOverlay>>,
    q_placeholder: Query<(), With<ScalarPlaceholderLabel>>,
    q_suffix: Query<(), With<ScalarSuffixLabel>>,
    mut commands: Commands,
) {
    let text_ent = add.entity;
    let Ok((seed, mut editable, &ChildOf(root))) = q_seed.get_mut(text_ent) else {
        return;
    };
    editable.allow_newlines = false;
    editable.visible_lines = Some(1.0);
    editable.pending_edits.clear();
    editable.editor_mut().set_text(&seed.raw_text);
    let disabled = seed.disabled;
    commands.entity(text_ent).remove::<ScalarInitialSeed>();

    if disabled {
        commands.entity(root).insert(InteractionDisabled);
        commands
            .entity(text_ent)
            .insert((InteractionDisabled, TextReadWriteMode::ReadOnly));
    }

    // Wire PetalsScalarParts if children are already attached.
    if let Ok(root_children) = q_children.get(root) {
        let accent_strip = root_children.iter().find(|e| q_strip.contains(*e));
        let prefix = root_children.iter().find(|e| q_prefix.contains(*e));
        let suffix = root_children.iter().find(|e| q_suffix.contains(*e));
        let text_children = q_children.get(text_ent).ok();
        let scrubber = text_children
            .and_then(|c| c.iter().find(|e| q_scrubber.contains(*e)));
        let placeholder = text_children
            .and_then(|c| c.iter().find(|e| q_placeholder.contains(*e)));

        if let (Some(accent_strip), Some(prefix), Some(scrubber), Some(placeholder), Some(suffix)) =
            (accent_strip, prefix, scrubber, placeholder, suffix)
        {
            commands
                .entity(text_ent)
                .insert(TextField { placeholder });
            commands.entity(root).insert(PetalsScalarParts {
                root,
                accent_strip,
                prefix,
                text_input: text_ent,
                scrubber,
                placeholder,
                suffix,
            });
        }
    }
}

fn ensure_scalar_parts_system(
    q_missing: Query<(Entity, &Children), (With<PetalsScalarInput>, Without<PetalsScalarParts>)>,
    q_children: Query<&Children>,
    q_strip: Query<(), With<ScalarAccentStrip>>,
    q_prefix: Query<(), With<ScalarPrefixLabel>>,
    q_text: Query<(), With<PetalsScalarText>>,
    q_scrubber: Query<(), With<ScalarScrubberOverlay>>,
    q_placeholder: Query<(), With<ScalarPlaceholderLabel>>,
    q_suffix: Query<(), With<ScalarSuffixLabel>>,
    mut commands: Commands,
) {
    for (root, children) in &q_missing {
        let accent_strip = children.iter().find(|e| q_strip.contains(*e));
        let prefix = children.iter().find(|e| q_prefix.contains(*e));
        let text_input = children.iter().find(|e| q_text.contains(*e));
        let suffix = children.iter().find(|e| q_suffix.contains(*e));
        let Some(text_ent) = text_input else {
            continue;
        };
        let Ok(text_children) = q_children.get(text_ent) else {
            continue;
        };
        let scrubber = text_children.iter().find(|e| q_scrubber.contains(*e));
        let placeholder = text_children.iter().find(|e| q_placeholder.contains(*e));
        if let (Some(accent_strip), Some(prefix), Some(scrubber), Some(placeholder), Some(suffix)) =
            (accent_strip, prefix, scrubber, placeholder, suffix)
        {
            commands
                .entity(text_ent)
                .insert(TextField { placeholder });
            commands.entity(root).insert(PetalsScalarParts {
                root,
                accent_strip,
                prefix,
                text_input: text_ent,
                scrubber,
                placeholder,
                suffix,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn on_scrubber_press(
    mut press: On<PointerPress>,
    q_parents: Query<&ChildOf>,
    q_roots_marker: Query<(), With<PetalsScalarInput>>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, Has<InteractionDisabled>)>,
    mut focus: Option<ResMut<InputFocus>>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary {
        return;
    }
    let Some(root) = find_scalar_root(press.event_target(), &q_parents, &q_roots_marker) else {
        return;
    };
    let Ok((parts, cfg, mut drag, root_disabled)) = q_roots.get_mut(root) else {
        return;
    };
    let Ok((mut editable, text_disabled)) = q_texts.get_mut(parts.text_input) else {
        return;
    };
    if root_disabled || text_disabled {
        press.propagate(false);
        return;
    }
    if drag.mode == ScalarEditMode::Editing && press.event_target() == parts.scrubber {
        // Already editing text: let pointer events pass straight through to EditableText.
        return;
    }

    press.propagate(false);
    if press.count >= 2 {
        enter_keyboard_edit_mode(
            cfg,
            &mut drag,
            &mut editable,
            parts,
            focus.as_deref_mut(),
            &mut commands,
        );
        return;
    }
    let current_raw = editable.value().to_string();
    let base_val = resolve_drag_start_value(&current_raw, cfg);

    drag.mode = ScalarEditMode::PressPending;
    drag.drag_start_value = base_val;
    drag.pre_edit_text = current_raw;
    drag.pre_edit_raw_display_text = cfg.raw_display_text.clone();
    drag.pre_edit_validation = cfg.validation.clone();
    drag.pre_edit_fallback_value = cfg.fallback_value;
    drag.accumulated_dx = 0.0;
    drag.max_abs_dx = 0.0;
    drag.value_offset = 0.0;
    drag.last_scrub_text.clear();
    drag.cancel_pending = false;

    commands
        .entity(parts.text_input)
        .insert(TextReadWriteMode::Static);
}

#[allow(clippy::too_many_arguments)]
fn on_scrubber_drag_start(
    mut drag_start: On<PointerDragStart>,
    q_parents: Query<&ChildOf>,
    q_roots_marker: Query<(), With<PetalsScalarInput>>,
    q_roots: Query<(&ScalarDragState, Has<InteractionDisabled>)>,
) {
    let Some(root) = find_scalar_root(drag_start.event_target(), &q_parents, &q_roots_marker)
    else {
        return;
    };
    let Ok((drag, disabled)) = q_roots.get(root) else {
        return;
    };
    if disabled || drag.mode != ScalarEditMode::Editing {
        drag_start.propagate(false);
    }
}

#[allow(clippy::too_many_arguments)]
fn on_scrubber_drag(
    mut drag_ev: On<PointerDrag>,
    q_parents: Query<&ChildOf>,
    q_roots_marker: Query<(), With<PetalsScalarInput>>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync, Has<InteractionDisabled>)>,
    ui_scale: Option<Res<UiScale>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut focus: Option<ResMut<InputFocus>>,
    mut commands: Commands,
) {
    let Some(root) = find_scalar_root(drag_ev.event_target(), &q_parents, &q_roots_marker) else {
        return;
    };
    let Ok((parts, mut cfg, mut drag, root_disabled)) = q_roots.get_mut(root) else {
        return;
    };
    let Ok((mut editable, mut sync, text_disabled)) = q_texts.get_mut(parts.text_input) else {
        return;
    };
    if root_disabled || text_disabled {
        drag_ev.propagate(false);
        return;
    }
    if drag.mode == ScalarEditMode::Editing && drag_ev.event_target() == parts.scrubber {
        return;
    }
    drag_ev.propagate(false);

    let scale = ui_scale.map(|s| s.0.max(0.01)).unwrap_or(1.0);
    let dx = drag_ev.delta.x / scale;
    let prev_abs = drag.accumulated_dx.abs();
    drag.accumulated_dx += dx;
    drag.max_abs_dx = drag
        .max_abs_dx
        .max(drag.accumulated_dx.abs())
        .max((drag_ev.distance.x / scale).abs());

    let effective_dx = if drag.mode == ScalarEditMode::Scrubbing {
        dx
    } else if drag.max_abs_dx >= DRAG_THRESHOLD_PX {
        drag.mode = ScalarEditMode::Scrubbing;
        if let Some(ref mut f) = focus
            && f.get() == Some(parts.text_input)
        {
            f.clear();
        }
        // Only apply movement beyond the 3px threshold on the activation tick so there is zero jump.
        let excess = (drag.accumulated_dx.abs() - DRAG_THRESHOLD_PX.max(prev_abs)).max(0.0);
        excess * drag.accumulated_dx.signum()
    } else {
        return;
    };

    let allow_float = cfg.effective_allow_float();
    let soft_min = cfg.effective_soft_min();
    let soft_max = cfg.effective_soft_max();
    let hard_min = cfg.effective_hard_min();
    let hard_max = cfg.effective_hard_max();
    let (shift, coarse) = modifier_flags(keys.as_deref());
    let mult = scalar_modifier_multiplier(shift, coarse);
    let unit_step = effective_scalar_unit_step(
        allow_float,
        soft_min.or(hard_min),
        soft_max.or(hard_max),
        cfg.step,
    );
    let step_per_px = unit_step / PIXELS_PER_UNIT_STEP;
    drag.value_offset += (effective_dx as f64) * step_per_px * mult;

    let scrubbed = compute_scalar_drag_value_with_bounds(
        drag.drag_start_value,
        drag.value_offset,
        allow_float,
        soft_min,
        soft_max,
        hard_min,
        hard_max,
        cfg.step,
        shift && !coarse,
        cfg.max_decimals,
    );
    let formatted = format_scalar_value_within_bounds(
        scrubbed,
        allow_float,
        cfg.min_decimals,
        cfg.max_decimals,
        hard_min,
        hard_max,
    );

    cfg.raw_display_text = None;
    cfg.validation = ValidationState::Valid;
    cfg.fallback_value = scrubbed;
    cfg.assigned = true;
    seed_text_field(&mut editable, &mut sync, formatted.clone());

    if drag.last_scrub_text != formatted {
        drag.last_scrub_text.clone_from(&formatted);
        commands.trigger(ScalarValueChange {
            entity: root,
            value: scrubbed,
            formatted,
            committed: false,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn on_scrubber_drag_end(
    mut drag_end: On<PointerDragEnd>,
    q_parents: Query<&ChildOf>,
    q_roots_marker: Query<(), With<PetalsScalarInput>>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync)>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut commands: Commands,
) {
    let Some(root) = find_scalar_root(drag_end.event_target(), &q_parents, &q_roots_marker) else {
        return;
    };
    let Ok((parts, mut cfg, mut drag, disabled)) = q_roots.get_mut(root) else {
        return;
    };
    if disabled {
        drag.mode = ScalarEditMode::Idle;
        drag_end.propagate(false);
        return;
    }
    if drag.mode == ScalarEditMode::Scrubbing {
        drag_end.propagate(false);
        let allow_float = cfg.effective_allow_float();
        let (shift, coarse) = modifier_flags(keys.as_deref());
        let hard_min = cfg.effective_hard_min();
        let hard_max = cfg.effective_hard_max();
        let final_val = compute_scalar_drag_value_with_bounds(
            drag.drag_start_value,
            drag.value_offset,
            allow_float,
            cfg.effective_soft_min(),
            cfg.effective_soft_max(),
            hard_min,
            hard_max,
            cfg.step,
            shift && !coarse,
            cfg.max_decimals,
        );
        let formatted = format_scalar_value_within_bounds(
            final_val,
            allow_float,
            cfg.min_decimals,
            cfg.max_decimals,
            hard_min,
            hard_max,
        );
        cfg.raw_display_text = None;
        cfg.validation = ValidationState::Valid;
        cfg.fallback_value = final_val;
        if let Ok((mut editable, mut sync)) = q_texts.get_mut(parts.text_input) {
            seed_text_field(&mut editable, &mut sync, formatted.clone());
        }
        drag.pre_edit_fallback_value = final_val;
        drag.mode = ScalarEditMode::Idle;
        commands.trigger(ScalarValueChange {
            entity: root,
            value: final_val,
            formatted,
            committed: true,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn on_scrubber_release(
    mut release: On<PointerRelease>,
    q_parents: Query<&ChildOf>,
    q_roots_marker: Query<(), With<PetalsScalarInput>>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync, Has<InteractionDisabled>)>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut focus: Option<ResMut<InputFocus>>,
    mut commands: Commands,
) {
    if release.button != PointerButton::Primary {
        return;
    }
    let Some(root) = find_scalar_root(release.event_target(), &q_parents, &q_roots_marker) else {
        return;
    };
    let Ok((parts, mut cfg, mut drag, root_disabled)) = q_roots.get_mut(root) else {
        return;
    };
    let Ok((mut editable, mut sync, text_disabled)) = q_texts.get_mut(parts.text_input) else {
        return;
    };
    if root_disabled || text_disabled {
        drag.mode = ScalarEditMode::Idle;
        release.propagate(false);
        return;
    }

    match drag.mode {
        ScalarEditMode::Editing => {
            // Clicking the prefix badge while already editing keeps focus in text_input.
        }
        ScalarEditMode::Scrubbing => {
            // Finalize scrub if PointerRelease arrived without PointerDragEnd.
            release.propagate(false);
            let allow_float = cfg.effective_allow_float();
            let (shift, coarse) = modifier_flags(keys.as_deref());
            let hard_min = cfg.effective_hard_min();
            let hard_max = cfg.effective_hard_max();
            let final_val = compute_scalar_drag_value_with_bounds(
                drag.drag_start_value,
                drag.value_offset,
                allow_float,
                cfg.effective_soft_min(),
                cfg.effective_soft_max(),
                hard_min,
                hard_max,
                cfg.step,
                shift && !coarse,
                cfg.max_decimals,
            );
            let formatted = format_scalar_value_within_bounds(
                final_val,
                allow_float,
                cfg.min_decimals,
                cfg.max_decimals,
                hard_min,
                hard_max,
            );
            cfg.raw_display_text = None;
            cfg.validation = ValidationState::Valid;
            cfg.fallback_value = final_val;
            seed_text_field(&mut editable, &mut sync, formatted.clone());
            drag.pre_edit_fallback_value = final_val;
            drag.mode = ScalarEditMode::Idle;
            commands.trigger(ScalarValueChange {
                entity: root,
                value: final_val,
                formatted,
                committed: true,
            });
        }
        ScalarEditMode::PressPending | ScalarEditMode::Idle => {
            // Movement stayed strictly below DRAG_THRESHOLD_PX (|dx| < 3px): enter keyboard editing!
            release.propagate(false);
            if drag.max_abs_dx < DRAG_THRESHOLD_PX {
                enter_keyboard_edit_mode(
                    &cfg,
                    &mut drag,
                    &mut editable,
                    parts,
                    focus.as_deref_mut(),
                    &mut commands,
                );
            } else {
                drag.mode = ScalarEditMode::Idle;
            }
        }
    }
}

fn on_scrubber_drag_cancel(
    mut cancel: On<PointerCancel>,
    q_parents: Query<&ChildOf>,
    q_roots_marker: Query<(), With<PetalsScalarInput>>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync)>,
    mut commands: Commands,
) {
    let Some(root) = find_scalar_root(cancel.event_target(), &q_parents, &q_roots_marker) else {
        return;
    };
    let Ok((parts, mut cfg, mut drag)) = q_roots.get_mut(root) else {
        return;
    };
    cancel.propagate(false);
    if drag.mode == ScalarEditMode::Scrubbing {
        let restored = drag.pre_edit_text.clone();
        if let Ok((mut editable, mut sync)) = q_texts.get_mut(parts.text_input) {
            seed_text_field(&mut editable, &mut sync, restored.clone());
        }
        cfg.raw_display_text = drag.pre_edit_raw_display_text.clone();
        cfg.validation = restore_pre_edit_validation(&restored, &cfg, &drag.pre_edit_validation);
        cfg.fallback_value = drag.pre_edit_fallback_value;
        drag.mode = ScalarEditMode::Idle;
        commands.trigger(ScalarEditCancelled {
            entity: root,
            restored_text: restored,
        });
    } else if drag.mode == ScalarEditMode::PressPending {
        drag.mode = ScalarEditMode::Idle;
    }
}

fn restore_pre_edit_validation(
    restored: &str,
    cfg: &ScalarInputConfig,
    pre_edit_validation: &ValidationState,
) -> ValidationState {
    if cfg.raw_display_text.as_deref() == Some(restored)
        || parse_leading_scalar_number(restored).is_some()
    {
        return pre_edit_validation.clone();
    }
    validate_scalar_text(
        restored.trim(),
        cfg.effective_allow_float(),
        cfg.effective_hard_min(),
        cfg.effective_hard_max(),
    )
}

fn enter_keyboard_edit_mode(
    cfg: &ScalarInputConfig,
    drag: &mut ScalarDragState,
    editable: &mut EditableText,
    parts: &PetalsScalarParts,
    focus: Option<&mut InputFocus>,
    commands: &mut Commands,
) {
    drag.mode = ScalarEditMode::Editing;
    drag.pre_edit_text = editable.value().to_string();
    drag.pre_edit_raw_display_text = cfg.raw_display_text.clone();
    drag.pre_edit_validation = cfg.validation.clone();
    drag.pre_edit_fallback_value = cfg.fallback_value;
    drag.cancel_pending = false;

    commands.entity(parts.scrubber).insert(Pickable::IGNORE);
    commands.entity(parts.text_input).insert((
        TextReadWriteMode::Editable,
        EntityCursor::System(SystemCursorIcon::Text),
    ));
    editable.queue_edit(TextEdit::SelectAll);
    if let Some(f) = focus {
        f.set(parts.text_input, FocusCause::Navigated);
    }
}

fn exit_keyboard_edit_mode(
    drag: &mut ScalarDragState,
    parts: &PetalsScalarParts,
    disabled: bool,
    commands: &mut Commands,
) {
    drag.mode = ScalarEditMode::Idle;
    let cursor = EntityCursor::System(if disabled {
        SystemCursorIcon::NotAllowed
    } else {
        SystemCursorIcon::EwResize
    });
    commands
        .entity(parts.scrubber)
        .insert((Pickable::default(), cursor.clone()));
    commands.entity(parts.text_input).insert((
        if disabled {
            TextReadWriteMode::ReadOnly
        } else {
            TextReadWriteMode::Static
        },
        cursor,
    ));
}

fn on_scalar_focus_gained(
    gained: On<FocusGained>,
    q_parents: Query<&ChildOf>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    q_texts: Query<(&EditableText, Has<InteractionDisabled>)>,
    mut focus: Option<ResMut<InputFocus>>,
    mut commands: Commands,
) {
    let text_ent = gained.event_target();
    let Ok(&ChildOf(root)) = q_parents.get(text_ent) else {
        return;
    };
    let Ok((parts, cfg, mut drag, root_disabled)) = q_roots.get_mut(root) else {
        return;
    };
    let Ok((editable, text_disabled)) = q_texts.get(text_ent) else {
        return;
    };
    if root_disabled || text_disabled {
        if let Some(ref mut f) = focus {
            f.clear();
        }
        return;
    }
    if drag.mode != ScalarEditMode::Scrubbing && drag.mode != ScalarEditMode::Editing {
        drag.mode = ScalarEditMode::Editing;
        drag.pre_edit_text = editable.value().to_string();
        drag.pre_edit_raw_display_text = cfg.raw_display_text.clone();
        drag.pre_edit_validation = cfg.validation.clone();
        drag.pre_edit_fallback_value = cfg.fallback_value;
        drag.cancel_pending = false;
        commands.entity(parts.scrubber).insert(Pickable::IGNORE);
        commands.entity(parts.text_input).insert((
            TextReadWriteMode::Editable,
            EntityCursor::System(SystemCursorIcon::Text),
        ));
    }
}

fn on_scalar_focus_lost(
    lost: On<FocusLost>,
    q_parents: Query<&ChildOf>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync, Has<InteractionDisabled>)>,
    mut commands: Commands,
) {
    let text_ent = lost.event_target();
    let Ok(&ChildOf(root)) = q_parents.get(text_ent) else {
        return;
    };
    let Ok((parts, mut cfg, mut drag, root_disabled)) = q_roots.get_mut(root) else {
        return;
    };
    let Ok((mut editable, mut sync, text_disabled)) = q_texts.get_mut(text_ent) else {
        return;
    };
    let disabled = root_disabled || text_disabled;

    if drag.cancel_pending {
        drag.cancel_pending = false;
        exit_keyboard_edit_mode(&mut drag, parts, disabled, &mut commands);
        return;
    }

    if drag.mode == ScalarEditMode::Editing {
        commit_keyboard_edit_if_valid(
            root,
            parts,
            &mut cfg,
            &mut drag,
            &mut editable,
            &mut sync,
            disabled,
            false,
            &mut commands,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn on_scalar_focused_key(
    mut key_ev: On<FocusedInput<KeyboardInput>>,
    q_parents: Query<&ChildOf>,
    mut q_roots: Query<(
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync, Has<InteractionDisabled>)>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut focus: Option<ResMut<InputFocus>>,
    mut overlay_stack: Option<ResMut<super::overlay::OverlayStack>>,
    mut commands: Commands,
) {
    if key_ev.input.state != ButtonState::Pressed {
        return;
    }
    let text_ent = key_ev.event_target();
    let Ok(&ChildOf(root)) = q_parents.get(text_ent) else {
        return;
    };
    let Ok((parts, mut cfg, mut drag, root_disabled)) = q_roots.get_mut(root) else {
        return;
    };
    let Ok((mut editable, mut sync, text_disabled)) = q_texts.get_mut(text_ent) else {
        return;
    };
    let disabled = root_disabled || text_disabled;
    if disabled {
        return;
    }

    let key_code = key_ev.input.key_code;
    if !key_ev.input.repeat
        && let Some(pos) = drag
            .button_fallback_keys_held
            .iter()
            .position(|k| *k == key_code)
    {
        drag.button_fallback_keys_held.remove(pos);
        key_ev.propagate(false);
        return;
    }

    let mark_focused_handled = |drag: &mut ScalarDragState, code: KeyCode| {
        if !drag.focused_keys_handled_this_frame.contains(&code) {
            drag.focused_keys_handled_this_frame.push(code);
        }
    };

    match key_code {
        KeyCode::Enter | KeyCode::NumpadEnter => {
            mark_focused_handled(&mut drag, KeyCode::Enter);
            mark_focused_handled(&mut drag, KeyCode::NumpadEnter);
            key_ev.propagate(false);
            let committed_ok = commit_keyboard_edit_if_valid(
                root,
                parts,
                &mut cfg,
                &mut drag,
                &mut editable,
                &mut sync,
                disabled,
                true,
                &mut commands,
            );
            if committed_ok
                && let Some(ref mut f) = focus
                && f.get() == Some(text_ent)
            {
                f.clear();
            }
        }
        KeyCode::Escape => {
            mark_focused_handled(&mut drag, KeyCode::Escape);
            if let Some(ref mut stack) = overlay_stack {
                stack.escape_consumed_by_control = true;
            }
            key_ev.propagate(false);
            cancel_keyboard_edit(
                root,
                parts,
                &mut cfg,
                &mut drag,
                &mut editable,
                &mut sync,
                disabled,
                focus.as_deref_mut(),
                &mut commands,
            );
        }
        KeyCode::ArrowUp | KeyCode::ArrowDown => {
            mark_focused_handled(&mut drag, key_code);
            let dir = if key_code == KeyCode::ArrowUp {
                1.0
            } else {
                -1.0
            };
            if step_scalar_by_arrow(
                root,
                &mut cfg,
                &mut editable,
                &mut sync,
                dir,
                keys.as_deref(),
                &mut commands,
            ) {
                // Keep `pre_edit_text` synced to the newly committed arrow-stepped value so a
                // subsequent Escape or blur preserves the committed step.
                drag.pre_edit_text = editable.value().to_string();
                drag.pre_edit_raw_display_text = None;
                drag.pre_edit_validation = ValidationState::Valid;
                drag.pre_edit_fallback_value = cfg.fallback_value;
                key_ev.propagate(false);
            }
        }
        _ => {}
    }
}

/// Handles `ButtonInput<KeyCode>` (`Enter`, `Escape`, `ArrowUp`, `ArrowDown`) as a headless
/// fallback ONLY when `FocusedInput<KeyboardInput>` did not already process the key in the current
/// frame, plus programmatic `InputFocus` transitions.
#[allow(clippy::too_many_arguments)]
fn sync_scalar_keyboard_and_focus_system(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut focus: Option<ResMut<InputFocus>>,
    mut overlay_stack: Option<ResMut<super::overlay::OverlayStack>>,
    mut q_roots: Query<(
        Entity,
        &PetalsScalarParts,
        &mut ScalarInputConfig,
        &mut ScalarDragState,
        Has<InteractionDisabled>,
    )>,
    mut q_texts: Query<(&mut EditableText, &mut FieldSync, Has<InteractionDisabled>)>,
    mut commands: Commands,
) {
    let focused_ent = focus.as_ref().and_then(|f| f.get());

    for (root, parts, mut cfg, mut drag, root_disabled) in &mut q_roots {
        if let Some(ref k) = keys {
            drag.button_fallback_keys_held
                .retain(|code| k.pressed(*code) && !k.just_pressed(*code));
        } else {
            drag.button_fallback_keys_held.clear();
        }
        let handled_via_focused = std::mem::take(&mut drag.focused_keys_handled_this_frame);

        let Ok((mut editable, mut sync, text_disabled)) = q_texts.get_mut(parts.text_input) else {
            continue;
        };
        let disabled = root_disabled || text_disabled;
        let is_focused = focused_ent == Some(parts.text_input);

        if is_focused && !disabled && drag.mode == ScalarEditMode::Idle {
            // Programmatic focus or Tab navigation without FocusGained observer firing yet.
            drag.mode = ScalarEditMode::Editing;
            drag.pre_edit_text = editable.value().to_string();
            drag.pre_edit_raw_display_text = cfg.raw_display_text.clone();
            drag.pre_edit_validation = cfg.validation.clone();
            drag.pre_edit_fallback_value = cfg.fallback_value;
            drag.cancel_pending = false;
            commands.entity(parts.scrubber).insert(Pickable::IGNORE);
            commands.entity(parts.text_input).insert((
                TextReadWriteMode::Editable,
                EntityCursor::System(SystemCursorIcon::Text),
            ));
        } else if !is_focused && drag.mode == ScalarEditMode::Editing {
            if drag.cancel_pending {
                drag.cancel_pending = false;
                exit_keyboard_edit_mode(&mut drag, parts, disabled, &mut commands);
            } else {
                commit_keyboard_edit_if_valid(
                    root,
                    parts,
                    &mut cfg,
                    &mut drag,
                    &mut editable,
                    &mut sync,
                    disabled,
                    false,
                    &mut commands,
                );
            }
            continue;
        }

        if !is_focused || disabled {
            if drag.mode == ScalarEditMode::Scrubbing
                && !disabled
                && !handled_via_focused.contains(&KeyCode::Escape)
                && keys.as_ref().is_some_and(|k| k.just_pressed(KeyCode::Escape))
            {
                if let Some(ref mut stack) = overlay_stack {
                    stack.escape_consumed_by_control = true;
                }
                let restored = drag.pre_edit_text.clone();
                seed_text_field(&mut editable, &mut sync, restored.clone());
                cfg.raw_display_text = drag.pre_edit_raw_display_text.clone();
                cfg.validation =
                    restore_pre_edit_validation(&restored, &cfg, &drag.pre_edit_validation);
                cfg.fallback_value = drag.pre_edit_fallback_value;
                drag.mode = ScalarEditMode::Idle;
                commands.trigger(ScalarEditCancelled {
                    entity: root,
                    restored_text: restored,
                });
            }
            continue;
        }
        let Some(ref k) = keys else {
            continue;
        };

        if k.just_pressed(KeyCode::Escape) && !handled_via_focused.contains(&KeyCode::Escape) {
            drag.button_fallback_keys_held.push(KeyCode::Escape);
            if let Some(ref mut stack) = overlay_stack {
                stack.escape_consumed_by_control = true;
            }
            cancel_keyboard_edit(
                root,
                parts,
                &mut cfg,
                &mut drag,
                &mut editable,
                &mut sync,
                disabled,
                focus.as_deref_mut(),
                &mut commands,
            );
        } else if (k.just_pressed(KeyCode::Enter) || k.just_pressed(KeyCode::NumpadEnter))
            && !handled_via_focused.contains(&KeyCode::Enter)
            && !handled_via_focused.contains(&KeyCode::NumpadEnter)
        {
            if k.just_pressed(KeyCode::Enter) {
                drag.button_fallback_keys_held.push(KeyCode::Enter);
            }
            if k.just_pressed(KeyCode::NumpadEnter) {
                drag.button_fallback_keys_held.push(KeyCode::NumpadEnter);
            }
            let committed_ok = commit_keyboard_edit_if_valid(
                root,
                parts,
                &mut cfg,
                &mut drag,
                &mut editable,
                &mut sync,
                disabled,
                true,
                &mut commands,
            );
            if committed_ok
                && let Some(ref mut f) = focus
                && f.get() == Some(parts.text_input)
            {
                f.clear();
            }
        } else if k.just_pressed(KeyCode::ArrowUp)
            && !handled_via_focused.contains(&KeyCode::ArrowUp)
        {
            drag.button_fallback_keys_held.push(KeyCode::ArrowUp);
            if step_scalar_by_arrow(
                root,
                &mut cfg,
                &mut editable,
                &mut sync,
                1.0,
                Some(k.as_ref()),
                &mut commands,
            ) {
                drag.pre_edit_text = editable.value().to_string();
                drag.pre_edit_raw_display_text = None;
                drag.pre_edit_validation = ValidationState::Valid;
                drag.pre_edit_fallback_value = cfg.fallback_value;
            }
        } else if k.just_pressed(KeyCode::ArrowDown)
            && !handled_via_focused.contains(&KeyCode::ArrowDown)
        {
            drag.button_fallback_keys_held.push(KeyCode::ArrowDown);
            if step_scalar_by_arrow(
                root,
                &mut cfg,
                &mut editable,
                &mut sync,
                -1.0,
                Some(k.as_ref()),
                &mut commands,
            ) {
                drag.pre_edit_text = editable.value().to_string();
                drag.pre_edit_raw_display_text = None;
                drag.pre_edit_validation = ValidationState::Valid;
                drag.pre_edit_fallback_value = cfg.fallback_value;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn commit_keyboard_edit_if_valid(
    root: Entity,
    parts: &PetalsScalarParts,
    cfg: &mut ScalarInputConfig,
    drag: &mut ScalarDragState,
    editable: &mut EditableText,
    sync: &mut FieldSync,
    disabled: bool,
    explicit_enter: bool,
    commands: &mut Commands,
) -> bool {
    let raw = editable.value().to_string();
    let trimmed = raw.trim().to_string();

    // Until the user actively edits the control, preserve `raw_display_text` / unedited spelling
    // verbatim (e.g. `"300ms"`, `"0.300s"`, `"1.00"`) without premature reformatting or errors.
    if !explicit_enter && raw == drag.pre_edit_text {
        exit_keyboard_edit_mode(drag, parts, disabled, commands);
        return true;
    }
    if explicit_enter
        && raw == drag.pre_edit_text
        && (cfg.raw_display_text.as_deref() == Some(raw.as_str())
            || parse_leading_scalar_number(&trimmed).is_some())
    {
        exit_keyboard_edit_mode(drag, parts, disabled, commands);
        return true;
    }

    let allow_float = cfg.effective_allow_float();
    let hard_min = cfg.effective_hard_min();
    let hard_max = cfg.effective_hard_max();
    let validation = validate_scalar_text(&trimmed, allow_float, hard_min, hard_max);
    cfg.validation = validation.clone();

    if validation == ValidationState::Valid
        && let Some(mut parsed) = parse_scalar_text(&trimmed, allow_float)
    {
        if let Some(lo) = hard_min {
            parsed = parsed.max(lo);
        }
        if let Some(hi) = hard_max {
            parsed = parsed.min(hi);
        }
        if !allow_float {
            parsed = parsed.round();
        }
        let changed = trimmed != drag.pre_edit_text;
        if changed {
            cfg.raw_display_text = None;
        }
        cfg.fallback_value = parsed;
        cfg.assigned = !trimmed.is_empty();
        if raw != trimmed {
            seed_text_field(editable, sync, trimmed.clone());
        } else {
            sync.last_committed.clone_from(&trimmed);
        }
        drag.pre_edit_text.clone_from(&trimmed);
        drag.pre_edit_raw_display_text = cfg.raw_display_text.clone();
        drag.pre_edit_validation = ValidationState::Valid;
        drag.pre_edit_fallback_value = parsed;
        exit_keyboard_edit_mode(drag, parts, disabled, commands);
        if changed || explicit_enter {
            commands.trigger(ScalarValueChange {
                entity: root,
                value: parsed,
                formatted: trimmed,
                committed: true,
            });
        }
        true
    } else {
        if !explicit_enter {
            // Blur while draft is invalid/incomplete (§7.2): restore the last committed valid
            // text/value cleanly and notify listeners to roll back any live preview transaction!
            let restored = drag.pre_edit_text.clone();
            let draft_changed = raw != restored;
            seed_text_field(editable, sync, restored.clone());
            cfg.raw_display_text = drag.pre_edit_raw_display_text.clone();
            cfg.validation = restore_pre_edit_validation(&restored, cfg, &drag.pre_edit_validation);
            cfg.fallback_value = drag.pre_edit_fallback_value;
            cfg.assigned = !restored.trim().is_empty();
            exit_keyboard_edit_mode(drag, parts, disabled, commands);
            if draft_changed {
                commands.trigger(ScalarEditCancelled {
                    entity: root,
                    restored_text: restored,
                });
            }
        }
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn cancel_keyboard_edit(
    root: Entity,
    parts: &PetalsScalarParts,
    cfg: &mut ScalarInputConfig,
    drag: &mut ScalarDragState,
    editable: &mut EditableText,
    sync: &mut FieldSync,
    disabled: bool,
    focus: Option<&mut InputFocus>,
    commands: &mut Commands,
) {
    let restored = drag.pre_edit_text.clone();
    drag.cancel_pending = true;
    seed_text_field(editable, sync, restored.clone());
    cfg.raw_display_text = drag.pre_edit_raw_display_text.clone();
    cfg.validation = restore_pre_edit_validation(&restored, cfg, &drag.pre_edit_validation);
    cfg.fallback_value = drag.pre_edit_fallback_value;
    cfg.assigned = !restored.trim().is_empty();
    exit_keyboard_edit_mode(drag, parts, disabled, commands);
    if let Some(f) = focus
        && f.get() == Some(parts.text_input)
    {
        f.clear();
    }
    commands.trigger(ScalarEditCancelled {
        entity: root,
        restored_text: restored,
    });
}

fn step_scalar_by_arrow(
    root: Entity,
    cfg: &mut ScalarInputConfig,
    editable: &mut EditableText,
    sync: &mut FieldSync,
    direction: f64,
    keys: Option<&ButtonInput<KeyCode>>,
    commands: &mut Commands,
) -> bool {
    let current_raw = editable.value().to_string();
    let allow_float = cfg.effective_allow_float();
    let Some(current) = parse_scalar_text(&current_raw, allow_float).or_else(|| {
        if cfg.raw_display_text.as_deref() == Some(current_raw.as_str()) {
            Some(cfg.fallback_value)
        } else {
            parse_leading_scalar_number(&current_raw)
        }
    }) else {
        return false;
    };
    let hard_min = cfg.effective_hard_min();
    let hard_max = cfg.effective_hard_max();
    let soft_min = cfg.effective_soft_min();
    let soft_max = cfg.effective_soft_max();
    let (shift, coarse) = modifier_flags(keys);
    let mult = scalar_modifier_multiplier(shift, coarse);
    let step = effective_scalar_unit_step(
        allow_float,
        soft_min.or(hard_min),
        soft_max.or(hard_max),
        cfg.step,
    );
    let next = compute_scalar_drag_value_with_bounds(
        current,
        direction * step * mult,
        allow_float,
        hard_min,
        hard_max,
        hard_min,
        hard_max,
        cfg.step,
        shift && !coarse,
        cfg.max_decimals,
    );
    let formatted = format_scalar_value_within_bounds(
        next,
        allow_float,
        cfg.min_decimals,
        cfg.max_decimals,
        hard_min,
        hard_max,
    );
    cfg.raw_display_text = None;
    cfg.validation = ValidationState::Valid;
    cfg.fallback_value = next;
    cfg.assigned = true;
    seed_text_field(editable, sync, formatted.clone());
    commands.trigger(ScalarValueChange {
        entity: root,
        value: next,
        formatted,
        committed: true,
    });
    true
}

fn on_scalar_text_edited(
    ev: On<TextEditChange>,
    q_parents: Query<&ChildOf>,
    mut q_roots: Query<(&mut ScalarInputConfig, &ScalarDragState), With<PetalsScalarInput>>,
    mut q_texts: Query<(&EditableText, &mut FieldSync)>,
    focus: Option<Res<InputFocus>>,
    mut commands: Commands,
) {
    let text_ent = ev.event_target();
    let Ok(&ChildOf(root)) = q_parents.get(text_ent) else {
        return;
    };
    let Ok((mut cfg, drag)) = q_roots.get_mut(root) else {
        return;
    };
    if drag.mode == ScalarEditMode::Scrubbing || drag.cancel_pending {
        return;
    }
    let Ok((editable, mut sync)) = q_texts.get_mut(text_ent) else {
        return;
    };
    if editable.is_composing() {
        return;
    }
    let current = editable.value().to_string();
    if sync.pending_seed.take().as_ref() == Some(&current) {
        return;
    }
    let is_focused = focus
        .as_ref()
        .and_then(|f| f.get())
        .is_some_and(|f| f == text_ent);
    if !is_focused && drag.mode != ScalarEditMode::Editing {
        return;
    }
    if current == sync.last_committed {
        return;
    }
    sync.last_committed.clone_from(&current);

    let validation = validate_scalar_text(
        current.trim(),
        cfg.effective_allow_float(),
        cfg.effective_hard_min(),
        cfg.effective_hard_max(),
    );
    cfg.validation = validation.clone();
    cfg.assigned = !current.trim().is_empty();
    commands.trigger(ScalarDraftChanged {
        entity: root,
        text: current,
        validation,
    });
}

fn modifier_flags(keys: Option<&ButtonInput<KeyCode>>) -> (bool, bool) {
    let Some(k) = keys else {
        return (false, false);
    };
    let shift = k.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let coarse = k.any_pressed([
        KeyCode::AltLeft,
        KeyCode::AltRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
    ]);
    (shift, coarse)
}

pub(super) struct PetalsScalarInputPlugin;

impl Plugin for PetalsScalarInputPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_init_scalar_scene_seed)
            .add_systems(
                Update,
                (
                    ensure_scalar_parts_system,
                    sync_scalar_keyboard_and_focus_system,
                )
                    .chain()
                    .before(PetalsOverlaySystems::Escape),
            )
            .add_systems(
                PostUpdate,
                update_scalar_input_styles
                    .in_set(PetalsThemeSystems::ApplyWidgetStyles)
                    .before(UiSystems::Prepare),
            );
    }
}

#[allow(clippy::type_complexity)]
fn update_scalar_input_styles(
    palette: Res<PetalsPalette>,
    focus: Option<Res<InputFocus>>,
    mut q_roots: Query<
        (
            Entity,
            &PetalsScalarParts,
            &ScalarInputConfig,
            &ScalarDragState,
            &Hovered,
            Has<InteractionDisabled>,
            &mut BackgroundColor,
            &mut BorderColor,
            Has<PetalsThemeLocked>,
        ),
        With<PetalsScalarInput>,
    >,
    q_changed: Query<
        Entity,
        (
            With<PetalsScalarInput>,
            Or<(
                Added<PetalsScalarInput>,
                Added<PetalsScalarParts>,
                Changed<ScalarInputConfig>,
                Changed<ScalarDragState>,
                Changed<Hovered>,
                Added<InteractionDisabled>,
            )>,
        ),
    >,
    mut removed_disabled: RemovedComponents<InteractionDisabled>,
    mut q_text_styles: Query<
        (
            &mut TextColor,
            &mut TextCursorStyle,
            Has<InteractionDisabled>,
        ),
        (With<PetalsScalarText>, Without<ScalarPlaceholderLabel>, Without<ScalarSuffixLabel>),
    >,
    mut q_placeholder_colors: Query<
        &mut TextColor,
        (With<ScalarPlaceholderLabel>, Without<PetalsScalarText>, Without<ScalarSuffixLabel>),
    >,
    q_prefix_containers: Query<&Children, With<ScalarPrefixLabel>>,
    mut q_prefix_texts: Query<
        &mut TextColor,
        (
            With<ScalarPrefixText>,
            Without<PetalsScalarText>,
            Without<ScalarPlaceholderLabel>,
        ),
    >,
    mut q_suffix_colors: Query<
        (&Children, Has<ScalarSuffixLabel>),
        With<ScalarSuffixLabel>,
    >,
    mut q_plain_text_colors: Query<
        &mut TextColor,
        (
            Without<PetalsScalarText>,
            Without<ScalarPlaceholderLabel>,
            Without<ScalarPrefixText>,
            Without<PetalsThemeLocked>,
        ),
    >,
    mut commands: Commands,
) {
    let palette_changed = palette.is_changed();
    let focus_changed = focus.as_ref().is_some_and(|f| f.is_changed());
    let focused_ent = focus.as_ref().and_then(|f| f.get());

    let mut dirty = HashSet::new();
    if !palette_changed && !focus_changed {
        for e in &q_changed {
            dirty.insert(e);
        }
        for e in removed_disabled.read() {
            dirty.insert(e);
        }
        if dirty.is_empty() {
            return;
        }
    } else {
        removed_disabled.clear();
    }

    for (entity, parts, cfg, drag, hovered, root_disabled, mut bg, mut border, locked) in
        &mut q_roots
    {
        if !palette_changed && !focus_changed && !dirty.contains(&entity) {
            continue;
        }

        let text_disabled = q_text_styles
            .get(parts.text_input)
            .is_ok_and(|(_, _, d)| d);
        let disabled = root_disabled || text_disabled;
        let is_focused =
            focused_ent == Some(parts.text_input) || drag.mode == ScalarEditMode::Editing;
        let is_scrubbing = drag.mode == ScalarEditMode::Scrubbing;

        let next_bg = if disabled {
            palette.input_bg.with_alpha(0.6)
        } else if is_scrubbing {
            palette.hover
        } else {
            palette.input_bg
        };
        if bg.0 != next_bg {
            bg.0 = next_bg;
        }

        if !locked {
            let border_col = resolve_scalar_border(
                &palette,
                &cfg.validation,
                is_focused || is_scrubbing,
                hovered.0,
                cfg.assigned,
                disabled,
            );
            let next_border = BorderColor::all(border_col);
            if *border != next_border {
                *border = next_border;
            }
        }

        if let Ok((mut text_color, mut cursor_style, _)) = q_text_styles.get_mut(parts.text_input) {
            let expected_ink = if disabled {
                palette.input_text_disabled
            } else {
                palette.input_text
            };
            if text_color.0 != expected_ink {
                text_color.0 = expected_ink;
            }
            cursor_style.color = palette.input_cursor;
            cursor_style.selection_color = palette.input_selection;
            cursor_style.unfocused_selection_color = palette.input_selection_unfocused;
        }

        if let Ok(mut ph_color) = q_placeholder_colors.get_mut(parts.placeholder)
            && ph_color.0 != palette.text_placeholder
        {
            ph_color.0 = palette.text_placeholder;
        }

        if let Ok((suffix_children, _)) = q_suffix_colors.get_mut(parts.suffix) {
            for child in suffix_children.iter() {
                if let Ok(mut c) = q_plain_text_colors.get_mut(child)
                    && c.0 != palette.text_muted
                {
                    c.0 = palette.text_muted;
                }
            }
        }

        if let Ok(prefix_children) = q_prefix_containers.get(parts.prefix) {
            let expected_prefix_ink = cfg.prefix_accent.unwrap_or(palette.text_muted);
            for child in prefix_children.iter() {
                if let Ok(mut c) = q_prefix_texts.get_mut(child)
                    && c.0 != expected_prefix_ink
                {
                    c.0 = expected_prefix_ink;
                }
            }
        }

        let idle_cursor = EntityCursor::System(if disabled {
            SystemCursorIcon::NotAllowed
        } else {
            SystemCursorIcon::EwResize
        });
        commands.entity(parts.prefix).insert(idle_cursor.clone());
        if drag.mode != ScalarEditMode::Editing {
            commands
                .entity(parts.scrubber)
                .insert((Pickable::default(), idle_cursor.clone()));
            commands.entity(parts.text_input).insert((
                if disabled {
                    TextReadWriteMode::ReadOnly
                } else {
                    TextReadWriteMode::Static
                },
                idle_cursor,
            ));
        }
    }
}
