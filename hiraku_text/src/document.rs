use serde::{Deserialize, Serialize};
use std::{num::NonZeroU32, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextStyle {
    pub color: Option<[u8; 4]>,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    /// One-based index into the document's family table, or inherit the UI font.
    #[serde(default)]
    pub family: Option<NonZeroU32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ruby {
    pub start: u32,
    pub end: u32,
    pub reading: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub text: String,
    pub ruby: Vec<Ruby>,
    pub styles: Vec<TextStyle>,
    /// Named font families, in order of first use in the displayed text.
    #[serde(default)]
    pub families: Vec<Arc<str>>,
    /// (Display character offset, number of layout-only returns before it).
    #[serde(default)]
    pub layout_breaks: Vec<(u32, u32)>,
}

impl Document {
    pub fn family(&self, style: TextStyle) -> Option<&Arc<str>> {
        self.families.get((style.family?.get() - 1) as usize)
    }

    pub fn returns_before(&self, index: usize) -> u32 {
        self.layout_breaks.binary_search_by_key(&(index as u32), |&(at, _)| at)
            .map_or(0, |i| self.layout_breaks[i].1)
    }

    fn write_returns(&self, at: usize, output: &mut String) {
        use std::fmt::Write;
        let count = self.returns_before(at);
        if count != 0 {
            write!(output, "#layoutbreak({count})").expect("String write");
        }
    }

    pub fn to_markup(&self) -> String {
        let chars: Vec<char> = self.text.chars().collect();
        let mut output = String::new();
        let mut index = 0;
        while index < chars.len() {
            if let Some(ruby) = self.ruby.iter().find(|ruby| {
                ruby.start as usize == index
                    && ruby.end as usize <= chars.len()
                    && ruby.end > ruby.start
            }) {
                self.write_returns(index, &mut output);
                output.push_str("#ruby(");
                quoted(&mut output, &ruby.reading);
                output.push_str(")[");
                self.write_runs(&chars, index, ruby.end as usize, &mut output, false);
                output.push(']');
                index = ruby.end as usize;
            } else {
                let end = self
                    .ruby
                    .iter()
                    .filter_map(|ruby| {
                        ((ruby.start as usize) > index).then_some(ruby.start as usize)
                    })
                    .min()
                    .unwrap_or(chars.len())
                    .min(chars.len());
                self.write_runs(&chars, index, end, &mut output, true);
                index = end;
            }
        }
        self.write_returns(chars.len(), &mut output);
        output
    }

    fn write_runs(&self, chars: &[char], mut index: usize, end: usize, output: &mut String, mut returns: bool) {
        while index < end {
            if returns {
                self.write_returns(index, output);
            }
            returns = true;
            let style = self.styles.get(index).copied().unwrap_or_default();
            let mut next = index + 1;
            while next < end && self.styles.get(next).copied().unwrap_or_default() == style
                && self.returns_before(next) == 0 {
                next += 1;
            }
            let mut wrappers = 0;
            if let Some(family) = self.family(style) {
                output.push_str("#family(");
                quoted(output, family);
                output.push_str(")[");
                wrappers += 1;
            }
            for (enabled, function) in [
                (style.bold, "strong"),
                (style.italic, "emph"),
                (style.strike, "strike"),
                (style.underline, "underline"),
            ] {
                if enabled {
                    output.push('#');
                    output.push_str(function);
                    output.push('[');
                    wrappers += 1;
                }
            }
            if let Some([r, g, b, a]) = style.color {
                use std::fmt::Write;
                write!(output, "#color(\"#{r:02x}{g:02x}{b:02x}{a:02x}\")[").expect("String write");
                wrappers += 1;
            }
            output.push_str("#text(");
            quoted(output, &chars[index..next].iter().collect::<String>());
            output.push(')');
            output.extend(std::iter::repeat_n(']', wrappers));
            index = next;
        }
    }
    pub fn plain(text: impl Into<String>) -> Self {
        let text = text.into();
        let styles = vec![TextStyle::default(); text.chars().count()];
        Self {
            text,
            families: Vec::new(),
            layout_breaks: Vec::new(),
            ruby: Vec::new(),
            styles,
        }
    }
}

/// Quote plain text as one literal leaf in a rich-text document.
pub fn literal(text: &str) -> String {
    let mut output = String::with_capacity(text.len() + 9);
    output.push_str("#text(");
    quoted(&mut output, text);
    output.push(')');
    output
}

/// Wrap authored markup without allowing a dynamic family name to introduce markup.
pub fn with_family(family: &str, body: &str) -> String {
    let mut output = String::with_capacity(12 + family.len() + body.len());
    output.push_str("#family(");
    quoted(&mut output, family);
    output.push_str(")[");
    output.push_str(body);
    output.push(']');
    output
}

fn quoted(output: &mut String, value: &str) {
    use std::fmt::Write;
    output.push('"');
    for ch in value.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '{' => output.push_str("\\u{7b}"),
            '}' => output.push_str("\\u{7d}"),
            ch if ch.is_control() => {
                write!(output, "\\u{{{:x}}}", ch as u32).expect("String write")
            }
            ch => output.push(ch),
        }
    }
    output.push('"');
}
