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

#[derive(Component, Clone, Copy, Debug)]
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

#[derive(Clone, Debug)]
pub(super) struct ScalarPartSpec {
    pub role: TextRole,
    pub raw_text: String,
    pub constraints: NumberConstraints,
    pub prefix: Option<&'static str>,
    pub prefix_accent: Option<ScalarPrefixAccent>,
    pub suffix: Option<&'static str>,
    pub placeholder: String,
}

#[derive(Component, Clone, Debug)]
pub(super) struct ColorPreviewSpec {
    pub rgba: [f32; 4],
    pub has_alpha: bool,
    pub is_byte_range: bool,
    pub locked_channels: [Option<String>; 4],
    pub has_driven_channel: bool,
}

pub(super) enum Part {
    Input {
        role: TextRole,
        value: String,
        mono: bool,
        hint: String,
        lines: Option<usize>,
        completion: Option<AutocompleteContext>,
    },
    Scalar(ScalarPartSpec),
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
    Preview(ColorPreviewSpec),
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
        }),
        Number {
            raw_text,
            allow_float,
            min,
            max,
            step,
        } => out.push(Part::Scalar(ScalarPartSpec {
            role: TextRole::Value,
            raw_text: raw_text.clone(),
            constraints: NumberConstraints {
                allow_float: *allow_float,
                min: *min,
                max: *max,
                step: *step,
            },
            prefix: None,
            prefix_accent: None,
            suffix: None,
            placeholder: String::new(),
        })),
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
            let step = match unit {
                DurationUnit::Ms => 10.0,
                DurationUnit::Sec => 0.05,
            };
            out.push(Part::Scalar(ScalarPartSpec {
                role: TextRole::Value,
                raw_text: magnitude.clone(),
                constraints: NumberConstraints {
                    allow_float: true,
                    min: Some(0.0),
                    max: None,
                    step: Some(step),
                },
                prefix: None,
                prefix_accent: None,
                suffix: None,
                placeholder: String::new(),
            }));
            out.push(choices(
                *unit,
                &[DurationUnit::Ms, DurationUnit::Sec],
                DurationUnit::suffix,
                PropertyEdit::DurationUnit,
            ));
        }
        Point2DField { kind, x, y } => {
            let step = match kind {
                PointKind::Pos => 1.0,
                PointKind::Rel => 0.5,
            };
            out.push(choices(
                *kind,
                &[PointKind::Pos, PointKind::Rel],
                PointKind::prefix,
                PropertyEdit::PointKind,
            ));
            out.push(Part::Scalar(ScalarPartSpec {
                role: TextRole::Axis(false),
                raw_text: x.clone(),
                constraints: NumberConstraints {
                    allow_float: true,
                    min: None,
                    max: None,
                    step: Some(step),
                },
                prefix: Some("X"),
                prefix_accent: Some(ScalarPrefixAccent::X),
                suffix: None,
                placeholder: "0".into(),
            }));
            out.push(Part::Scalar(ScalarPartSpec {
                role: TextRole::Axis(true),
                raw_text: y.clone(),
                constraints: NumberConstraints {
                    allow_float: true,
                    min: None,
                    max: None,
                    step: Some(step),
                },
                prefix: Some("Y"),
                prefix_accent: Some(ScalarPrefixAccent::Y),
                suffix: None,
                placeholder: "0".into(),
            }));
        }
        RgbaColorField {
            channels,
            has_alpha,
            is_byte_range,
            preview,
            channel_mask,
        } => {
            let active_count = if *has_alpha { 4 } else { 3 };
            let locked_channels: [Option<String>; 4] = std::array::from_fn(|i| {
                if i < active_count && (*channel_mask & (1u8 << i)) == 0 {
                    Some(channels[i].trim().to_string())
                } else {
                    None
                }
            });
            let has_driven_channel = locked_channels.iter().any(Option::is_some);
            out.push(Part::Preview(ColorPreviewSpec {
                rgba: *preview,
                has_alpha: *has_alpha,
                is_byte_range: *is_byte_range,
                locked_channels,
                has_driven_channel,
            }));
            let max = if *is_byte_range { 255.0 } else { 1.0 };
            let step = if *is_byte_range { 1.0 } else { 0.01 };
            for (index, value) in channels
                .iter()
                .take(if *has_alpha { 4 } else { 3 })
                .enumerate()
            {
                if (*channel_mask & (1u8 << index)) == 0 {
                    out.push(Part::Read(
                        format!("{}: fx({})", ["R", "G", "B", "A"][index], value.trim()),
                        true,
                    ));
                } else {
                    out.push(Part::Scalar(ScalarPartSpec {
                        role: TextRole::Channel(index),
                        raw_text: value.clone(),
                        constraints: NumberConstraints {
                            allow_float: !*is_byte_range,
                            min: Some(0.0),
                            max: Some(max),
                            step: Some(step),
                        },
                        prefix: Some(["R", "G", "B", "A"][index]),
                        // Keep R/G/B/A prefixes neutral gray per #521 so they never clash with the swatch.
                        prefix_accent: None,
                        suffix: None,
                        placeholder: String::new(),
                    }));
                }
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
