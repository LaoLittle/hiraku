//! Format specifiers for `f"{expr:spec}"` format strings.
//!
//! Grammar (validated at parse time):
//! `[[fill]align][+][0][width][.precision][type]` where `align` is one of
//! `<`, `>`, `^` and `type` is one of `d`, `x`, `X`, `f`, `%`.
//!
//! Semantics follow Python's format mini-language for this subset:
//! numbers align right and strings align left by default; `0` zero-pads a
//! number after its sign; `f` and `%` default to six decimal places; a
//! precision without a type rounds a `Float` or truncates a `String`.
use serde::{Deserialize, Serialize};

/// Width and precision are bounded so a format string cannot request
/// unbounded output from a single interpolation.
pub const MAX_FORMAT_WIDTH: u16 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatAlign {
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatKind {
    /// `d`: a decimal integer.
    Decimal,
    /// `x`: lowercase hexadecimal integer.
    LowerHex,
    /// `X`: uppercase hexadecimal integer.
    UpperHex,
    /// `f`: fixed-point number.
    Fixed,
    /// `%`: a number multiplied by 100, fixed-point, followed by `%`.
    Percent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FormatSpec {
    pub fill: char,
    pub align: Option<FormatAlign>,
    pub plus: bool,
    pub zero: bool,
    pub width: Option<u16>,
    pub precision: Option<u16>,
    pub kind: Option<FormatKind>,
}

impl FormatSpec {
    /// Parse a specifier (the text after the top-level `:`).
    pub fn parse(spec: &str) -> Result<Self, String> {
        let invalid = |detail: &str| format!("invalid format specifier `{spec}`: {detail}");
        let chars = spec.chars().collect::<Vec<_>>();
        let mut index = 0usize;
        let mut result = FormatSpec {
            fill: ' ',
            align: None,
            plus: false,
            zero: false,
            width: None,
            precision: None,
            kind: None,
        };
        let align_of = |ch: char| match ch {
            '<' => Some(FormatAlign::Left),
            '>' => Some(FormatAlign::Right),
            '^' => Some(FormatAlign::Center),
            _ => None,
        };
        if chars.len() >= 2
            && let Some(align) = align_of(chars[1])
        {
            if matches!(chars[0], '{' | '}') {
                return Err(invalid("a fill character cannot be `{` or `}`"));
            }
            result.fill = chars[0];
            result.align = Some(align);
            index = 2;
        } else if let Some(align) = chars.first().copied().and_then(align_of) {
            result.align = Some(align);
            index = 1;
        }
        if chars.get(index) == Some(&'+') {
            result.plus = true;
            index += 1;
        }
        if chars.get(index) == Some(&'0') {
            result.zero = true;
            index += 1;
        }
        let digits = |index: &mut usize| -> Result<Option<u16>, String> {
            let start = *index;
            while chars.get(*index).is_some_and(char::is_ascii_digit) {
                *index += 1;
            }
            if start == *index {
                return Ok(None);
            }
            let text = chars[start..*index].iter().collect::<String>();
            match text.parse::<u32>() {
                Ok(value) if value <= u32::from(MAX_FORMAT_WIDTH) => Ok(Some(value as u16)),
                _ => Err(invalid(&format!(
                    "width and precision must not exceed {MAX_FORMAT_WIDTH}"
                ))),
            }
        };
        result.width = digits(&mut index)?;
        if chars.get(index) == Some(&'.') {
            index += 1;
            result.precision = Some(
                digits(&mut index)?.ok_or_else(|| invalid("expected digits after `.`"))?,
            );
        }
        if let Some(ch) = chars.get(index) {
            result.kind = Some(match ch {
                'd' => FormatKind::Decimal,
                'x' => FormatKind::LowerHex,
                'X' => FormatKind::UpperHex,
                'f' => FormatKind::Fixed,
                '%' => FormatKind::Percent,
                other => {
                    return Err(invalid(&format!(
                        "unknown format type `{other}`; expected one of `d`, `x`, `X`, `f`, `%`"
                    )));
                }
            });
            index += 1;
        }
        if index != chars.len() {
            return Err(invalid("unexpected trailing characters"));
        }
        if result.precision.is_some()
            && matches!(
                result.kind,
                Some(FormatKind::Decimal | FormatKind::LowerHex | FormatKind::UpperHex)
            )
        {
            return Err(invalid("precision is not allowed for integer format types"));
        }
        Ok(result)
    }

    /// Whether this specifier requires a numeric operand.
    pub fn requires_number(&self) -> bool {
        self.kind.is_some() || self.plus || self.zero
    }

    /// Whether this specifier requires an integer operand.
    pub fn requires_integer(&self) -> bool {
        matches!(
            self.kind,
            Some(FormatKind::Decimal | FormatKind::LowerHex | FormatKind::UpperHex)
        )
    }
}

/// A scalar operand of a format specifier.
pub enum FormatOperand<'a> {
    Int(i64),
    UInt(u64),
    Float(f64),
    Text(&'a str),
}

pub fn apply(spec: &FormatSpec, operand: FormatOperand<'_>) -> Result<String, &'static str> {
    let (sign, body, numeric) = match operand {
        FormatOperand::Text(text) => {
            if spec.requires_number() {
                return Err("format specifier requires a numeric value");
            }
            let body = match spec.precision {
                Some(limit) => text.chars().take(limit as usize).collect(),
                None => text.to_owned(),
            };
            (String::new(), body, false)
        }
        FormatOperand::Int(value) => {
            let negative = value < 0;
            let magnitude = value.unsigned_abs();
            let body = integer_body(spec, magnitude, negative, value as f64)?;
            (sign_text(spec, negative), body, true)
        }
        FormatOperand::UInt(value) => {
            let body = integer_body(spec, value, false, value as f64)?;
            (sign_text(spec, false), body, true)
        }
        FormatOperand::Float(value) => {
            if spec.requires_integer() {
                return Err("integer format specifier requires an Int or UInt value");
            }
            let negative = value.is_sign_negative() && value != 0.0 && !value.is_nan();
            let magnitude = value.abs();
            let body = float_body(spec, magnitude);
            (sign_text(spec, negative), body, true)
        }
    };
    let width = spec.width.unwrap_or(0) as usize;
    let length = sign.chars().count() + body.chars().count();
    if length >= width {
        return Ok(sign + &body);
    }
    let padding = width - length;
    if numeric && spec.zero && spec.align.is_none() {
        return Ok(format!("{sign}{}{body}", "0".repeat(padding)));
    }
    let align = spec.align.unwrap_or(if numeric {
        FormatAlign::Right
    } else {
        FormatAlign::Left
    });
    let fill = |count: usize| spec.fill.to_string().repeat(count);
    Ok(match align {
        FormatAlign::Left => format!("{sign}{body}{}", fill(padding)),
        FormatAlign::Right => format!("{}{sign}{body}", fill(padding)),
        FormatAlign::Center => {
            let left = padding / 2;
            format!("{}{sign}{body}{}", fill(left), fill(padding - left))
        }
    })
}

fn sign_text(spec: &FormatSpec, negative: bool) -> String {
    if negative {
        "-".into()
    } else if spec.plus {
        "+".into()
    } else {
        String::new()
    }
}

fn integer_body(
    spec: &FormatSpec,
    magnitude: u64,
    _negative: bool,
    as_float: f64,
) -> Result<String, &'static str> {
    Ok(match spec.kind {
        None | Some(FormatKind::Decimal) => {
            if let Some(precision) = spec.precision.filter(|_| spec.kind.is_none()) {
                format!("{:.*}", precision as usize, as_float.abs())
            } else {
                magnitude.to_string()
            }
        }
        Some(FormatKind::LowerHex) => format!("{magnitude:x}"),
        Some(FormatKind::UpperHex) => format!("{magnitude:X}"),
        Some(FormatKind::Fixed | FormatKind::Percent) => float_body(spec, as_float.abs()),
    })
}

fn float_body(spec: &FormatSpec, magnitude: f64) -> String {
    match spec.kind {
        Some(FormatKind::Percent) => {
            format!("{:.*}%", spec.precision.unwrap_or(6) as usize, magnitude * 100.0)
        }
        Some(FormatKind::Fixed) => format!("{:.*}", spec.precision.unwrap_or(6) as usize, magnitude),
        _ => match spec.precision {
            Some(precision) => format!("{:.*}", precision as usize, magnitude),
            None => magnitude.to_string(),
        },
    }
}

/// Reserved callee spelling for a specified interpolation. `#` cannot start
/// an HKS identifier, so user code cannot name or shadow it.
pub const SPEC_CALLEE: &str = "#format";

/// `{expr:spec}` is represented as `#format(expr, "spec")` inside the
/// interpolation list of an `ExprKind::String`; typed lowering consumes it.
pub fn spec_call(expression: crate::Expr, spec: String, literal: crate::Span) -> crate::Expr {
    use crate::{Argument, Expr, ExprKind};
    let span = expression.span;
    Expr {
        kind: ExprKind::Call {
            callee: Box::new(Expr {
                kind: ExprKind::Ident(SPEC_CALLEE.into()),
                span,
            }),
            type_arguments: Vec::new(),
            arguments: vec![
                Argument {
                    label: None,
                    value: expression,
                    span,
                    trailing: false,
                },
                Argument {
                    label: None,
                    value: Expr {
                        kind: ExprKind::String {
                            value: spec,
                            env: Vec::new(),
                            interpolations: Vec::new(),
                        },
                        span: literal,
                    },
                    span: literal,
                    trailing: false,
                },
            ],
            trailing_block: None,
        },
        span,
    }
}

/// Recognize an interpolation produced by [`spec_call`].
pub fn as_spec_call(expression: &crate::Expr) -> Option<(&crate::Expr, &str)> {
    use crate::ExprKind;
    let ExprKind::Call { callee, arguments, .. } = &expression.kind else {
        return None;
    };
    if !matches!(&callee.kind, ExprKind::Ident(name) if name == SPEC_CALLEE) {
        return None;
    }
    let [value, spec] = arguments.as_slice() else {
        return None;
    };
    let ExprKind::String { value: spec, .. } = &spec.value.kind else {
        return None;
    };
    Some((&value.value, spec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(spec: &str, operand: FormatOperand<'_>) -> String {
        apply(&FormatSpec::parse(spec).unwrap(), operand).unwrap()
    }

    #[test]
    fn integer_float_and_text_specifiers() {
        assert_eq!(fmt("02", FormatOperand::Int(7)), "07");
        assert_eq!(fmt("03", FormatOperand::Int(-7)), "-07");
        assert_eq!(fmt("+", FormatOperand::Int(5)), "+5");
        assert_eq!(fmt("04x", FormatOperand::Int(255)), "00ff");
        assert_eq!(fmt("X", FormatOperand::UInt(48879)), "BEEF");
        assert_eq!(fmt(".1", FormatOperand::Float(0.25)), "0.2");
        assert_eq!(fmt(".2f", FormatOperand::Float(3.14159)), "3.14");
        assert_eq!(fmt(".1%", FormatOperand::Float(0.256)), "25.6%");
        assert_eq!(fmt(">8", FormatOperand::Text("hi")), "      hi");
        assert_eq!(fmt("*^6", FormatOperand::Text("hi")), "**hi**");
        assert_eq!(fmt("5", FormatOperand::Int(42)), "   42");
        assert_eq!(fmt("5", FormatOperand::Text("ab")), "ab   ");
        assert_eq!(fmt(".3", FormatOperand::Text("abcdef")), "abc");
        assert_eq!(fmt("+.1f", FormatOperand::Float(-2.0)), "-2.0");
    }

    #[test]
    fn invalid_specifiers_and_operands_are_rejected() {
        assert!(FormatSpec::parse("q").is_err());
        assert!(FormatSpec::parse(".x").is_err());
        assert!(FormatSpec::parse(".2d").is_err());
        assert!(FormatSpec::parse("99999").is_err());
        assert!(apply(&FormatSpec::parse("d").unwrap(), FormatOperand::Float(1.5)).is_err());
        assert!(apply(&FormatSpec::parse("02").unwrap(), FormatOperand::Text("a")).is_err());
    }
}
