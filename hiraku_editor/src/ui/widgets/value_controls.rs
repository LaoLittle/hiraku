use super::*;
use crate::model::{DurationUnit, PointKind, ValueSourceMode};

/// Validate the spelling without normalizing or round-tripping the draft.
pub fn validate_number_raw(
    raw: &str,
    allow_float: bool,
    min: Option<f64>,
    max: Option<f64>,
) -> ValidationState {
    if matches!(raw, "" | "+" | "-") || allow_float && matches!(raw, "." | "-." | "+.") {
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

#[derive(Component, Clone, Copy, Debug)]
pub struct NumberConstraints {
    pub allow_float: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
}

#[derive(Component, Clone, Copy)]
pub(super) enum TextRole {
    Value,
    Axis(bool),
    Channel(usize),
}
impl TextRole {
    pub fn edit(self, text: String) -> PropertyEdit {
        match self {
            Self::Value => PropertyEdit::Text(text),
            Self::Axis(is_y) => PropertyEdit::PointAxis { is_y, text },
            Self::Channel(index) => PropertyEdit::RgbaChannel { index, text },
        }
    }
}

#[derive(Component, Clone)]
pub(super) enum Action {
    Edit(PropertyEdit),
    Picker(PickerKind, String),
}
pub(super) enum Part {
    Input {
        role: TextRole,
        value: String,
        mono: bool,
        hint: String,
        lines: Option<usize>,
        completion: Option<AutocompleteContext>,
        number: Option<NumberConstraints>,
    },
    Button {
        caption: String,
        active: bool,
        action: Action,
        pill: bool,
    },
    Switch {
        checked: bool,
        action: Action,
    },
    Checkbox {
        checked: bool,
        action: Action,
    },
    Segments {
        selected: String,
        options: Vec<SegmentOption>,
        edits: Vec<PropertyEdit>,
    },
    Preview([f32; 4]),
    Read(String, bool),
}
fn input(value: &str, role: TextRole, hint: &str) -> Part {
    Part::Input {
        role,
        value: value.into(),
        mono: true,
        hint: hint.into(),
        lines: None,
        completion: None,
        number: None,
    }
}
fn choices<T: Copy>(
    selected: T,
    items: &[T],
    name: fn(T) -> &'static str,
    edit: fn(T) -> PropertyEdit,
) -> Part {
    Part::Segments {
        selected: name(selected).into(),
        options: items
            .iter()
            .map(|&item| SegmentOption {
                id: name(item).into(),
                label: name(item).into(),
                ..default()
            })
            .collect(),
        edits: items.iter().copied().map(edit).collect(),
    }
}
pub(super) fn parts(control: &PropertyControl, out: &mut Vec<Part>) {
    use PropertyControl::*;
    match control {
        Text {
            value,
            mono,
            placeholder,
            autocomplete,
        } => out.push(Part::Input {
            role: TextRole::Value,
            value: value.clone(),
            mono: *mono,
            hint: placeholder.clone(),
            lines: None,
            completion: autocomplete.clone(),
            number: None,
        }),
        MultilineText {
            value,
            max_visible_lines,
            placeholder,
        } => out.push(Part::Input {
            role: TextRole::Value,
            value: value.clone(),
            mono: false,
            hint: placeholder.clone(),
            lines: Some(*max_visible_lines),
            completion: None,
            number: None,
        }),
        Number {
            raw_text,
            allow_float,
            min,
            max,
            step,
        } => out.push(Part::Input {
            role: TextRole::Value,
            value: raw_text.clone(),
            mono: true,
            hint: String::new(),
            lines: None,
            completion: None,
            number: Some(NumberConstraints {
                allow_float: *allow_float,
                min: *min,
                max: *max,
                step: *step,
            }),
        }),
        BoolToggle { checked, style } => match style {
            BoolToggleStyle::PillSwitch => out.push(Part::Switch {
                checked: *checked,
                action: Action::Edit(PropertyEdit::Bool(!checked)),
            }),
            BoolToggleStyle::Checkbox => out.push(Part::Checkbox {
                checked: *checked,
                action: Action::Edit(PropertyEdit::Bool(!checked)),
            }),
        },
        Picker {
            current,
            placeholder,
            kind,
        } => out.push(Part::Button {
            caption: if current.is_empty() {
                placeholder
            } else {
                current
            }
            .clone(),
            active: !current.is_empty(),
            action: Action::Picker(kind.clone(), current.clone()),
            pill: false,
        }),
        NullableToggle {
            is_null_or_omitted,
            active_label,
            null_label,
        } => out.push(Part::Segments {
            selected: if *is_null_or_omitted {
                "null"
            } else {
                "active"
            }
            .into(),
            options: vec![
                SegmentOption {
                    id: "active".into(),
                    label: active_label.clone(),
                    ..default()
                },
                SegmentOption {
                    id: "null".into(),
                    label: null_label.clone(),
                    ..default()
                },
            ],
            edits: vec![
                PropertyEdit::NullableSet(false),
                PropertyEdit::NullableSet(true),
            ],
        }),
        SegmentedEnum { selected, options } => out.push(Part::Segments {
            selected: selected.clone(),
            options: options.clone(),
            edits: options
                .iter()
                .map(|o| PropertyEdit::Select(o.id.clone()))
                .collect(),
        }),
        DurationField { magnitude, unit } => {
            out.push(input(magnitude, TextRole::Value, ""));
            out.push(choices(
                *unit,
                &[DurationUnit::Ms, DurationUnit::Sec],
                DurationUnit::suffix,
                PropertyEdit::DurationUnit,
            ));
        }
        Point2DField { kind, x, y } => {
            out.push(choices(
                *kind,
                &[PointKind::Pos, PointKind::Rel],
                PointKind::prefix,
                PropertyEdit::PointKind,
            ));
            out.push(input(x, TextRole::Axis(false), "X"));
            out.push(input(y, TextRole::Axis(true), "Y"));
        }
        RgbaColorField {
            channels,
            has_alpha,
            is_byte_range,
            preview,
        } => {
            out.push(Part::Preview(*preview));
            for (index, value) in channels
                .iter()
                .take(if *has_alpha { 4 } else { 3 })
                .enumerate()
            {
                let mut field = input(value, TextRole::Channel(index), ["R", "G", "B", "A"][index]);
                if let Part::Input { number, .. } = &mut field {
                    *number = Some(NumberConstraints {
                        allow_float: !*is_byte_range,
                        min: Some(0.),
                        max: Some(if *is_byte_range { 255. } else { 1. }),
                        step: None,
                    });
                }
                out.push(field);
            }
        }
        ExprOrLiteral {
            mode,
            inner,
            raw_expr,
        } => {
            out.push(choices(
                *mode,
                &ValueSourceMode::ALL,
                ValueSourceMode::short_label,
                PropertyEdit::SourceMode,
            ));
            if *mode == ValueSourceMode::Literal {
                parts(inner, out)
            } else {
                out.push(input(raw_expr, TextRole::Value, mode.short_label()));
            }
        }
        ReadOnly { text, mono } => out.push(Part::Read(text.clone(), *mono)),
    }
}
