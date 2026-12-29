use std::{
    borrow::Cow,
    collections::HashMap,
    num::{NonZeroU16, NonZeroU32},
};

use crate::{Document, Ruby, TextError, TextStyle, library::ContentNode};

const MAX_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 64;

pub(crate) fn render_document(content: &ContentNode) -> Result<Document, TextError> {
    let mut output = Document::default();
    append_content(
        content,
        0,
        RenderCtx::default(),
        &mut Expansion::default(),
        &mut output,
    )?;
    Ok(output)
}

#[derive(Clone, Copy)]
struct RenderCtx<'a> {
    style: TextStyle,
    family: Option<&'a str>,
    scale: f64,
    baseline_em: f64,
    case_upper: Option<bool>,
    compact_from: Option<usize>,
    single_line: bool,
}

impl Default for RenderCtx<'_> {
    fn default() -> Self {
        Self {
            style: TextStyle::default(),
            family: None,
            scale: 1.0,
            baseline_em: 0.0,
            case_upper: None,
            compact_from: None,
            single_line: false,
        }
    }
}

#[derive(Default)]
struct Expansion<'a> {
    families: HashMap<&'a str, NonZeroU32>,
    bytes: usize,
}

impl Expansion<'_> {
    fn charge(&mut self, bytes: usize) -> Result<(), TextError> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > MAX_BYTES {
            return Err(TextError::new(
                "expanded rich text exceeds the 64 KiB limit",
                0..0,
            ));
        }
        Ok(())
    }
}

fn append_content<'a>(
    content: &'a ContentNode,
    depth: usize,
    mut ctx: RenderCtx<'a>,
    state: &mut Expansion<'a>,
    output: &mut Document,
) -> Result<(), TextError> {
    if depth > MAX_DEPTH {
        return Err(TextError::new("rich text nesting limit exceeded", 0..0));
    }
    match content {
        ContentNode::Empty | ContentNode::Placeholder => Ok(()),
        ContentNode::Sequence(children) => {
            for child in children {
                append_content(child, depth + 1, ctx, state, output)?;
            }
            Ok(())
        }
        ContentNode::LayoutBreak(count) => {
            state.charge(*count as usize)?;
            if ctx.compact_from.is_none() {
                let index = output.styles.len() as u32;
                if let Some((_, existing)) = output
                    .layout_breaks
                    .last_mut()
                    .filter(|(at, _)| *at == index)
                {
                    *existing += *count;
                } else {
                    output.layout_breaks.push((index, *count));
                }
            }
            Ok(())
        }
        ContentNode::Text(raw) => emit_leaf_text(raw.as_str(), ctx, state, output),
        ContentNode::Linebreak => emit_leaf_text("\n", ctx, state, output),
        ContentNode::Compact(body) => {
            ctx.compact_from.get_or_insert(output.text.len());
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::SingleLine(body) => {
            ctx.single_line = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Strong(body) => {
            ctx.style.bold = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Emph(body) => {
            ctx.style.italic = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Strike(body) => {
            ctx.style.strike = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Underline(body) => {
            ctx.style.underline = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Overline(body) => {
            ctx.style.overline = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Smallcaps(body) => {
            ctx.style.smallcaps = true;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Highlight { rgba, body } => {
            ctx.style.highlight = *rgba;
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Color { rgba, body } => {
            ctx.style.color = Some(*rgba);
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Family { name, body } => {
            ctx.family = Some(name.as_str());
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::StyledText {
            fill,
            font,
            bold,
            italic,
            size_factor,
            baseline_em,
            body,
        } => {
            if let Some(fill) = fill {
                ctx.style.color = *fill;
            }
            if let Some(font) = font {
                ctx.family = Some(font.as_str());
            }
            if let Some(bold) = bold {
                ctx.style.bold = *bold;
            }
            if let Some(italic) = italic {
                ctx.style.italic = *italic;
            }
            let outer_scale = ctx.scale;
            if let Some(shift) = baseline_em {
                ctx.baseline_em = (ctx.baseline_em + outer_scale * shift).clamp(-4.0, 4.0);
                let permille = (ctx.baseline_em * 1000.0).round().clamp(-4000.0, 4000.0) as i16;
                ctx.style.baseline_permille = permille;
            }
            if let Some(factor) = size_factor {
                ctx.scale = (outer_scale * factor).clamp(0.25, 4.0);
                let permille = (ctx.scale * 1000.0).round().clamp(250.0, 4000.0) as u16;
                ctx.style.size_scale_permille = if permille == 1000 {
                    None
                } else {
                    NonZeroU16::new(permille)
                };
            }
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Case { upper, body } => {
            ctx.case_upper = Some(*upper);
            append_content(body, depth + 1, ctx, state, output)
        }
        ContentNode::Ruby {
            reading,
            body,
            range,
        } => {
            let start = output.styles.len() as u32;
            let byte_start = output.text.len();
            let ruby_count = output.ruby.len();
            append_content(body, depth + 1, ctx, state, output)?;
            let base = &output.text[byte_start..];
            if base.is_empty() || base.contains(['\n', '\r']) || output.ruby.len() != ruby_count {
                return Err(TextError::new(
                    "ruby requires nonempty single-line base; nested ruby is disabled",
                    range.clone(),
                ));
            }
            state.charge(reading.len())?;
            output.ruby.push(Ruby {
                start,
                end: output.styles.len() as u32,
                reading: reading.clone(),
            });
            Ok(())
        }
    }
}

fn emit_leaf_text<'a>(
    raw: &str,
    mut ctx: RenderCtx<'a>,
    state: &mut Expansion<'a>,
    output: &mut Document,
) -> Result<(), TextError> {
    let text: Cow<'_, str> = match ctx.case_upper {
        None => Cow::Borrowed(raw),
        Some(true) => Cow::Owned(raw.to_uppercase()),
        Some(false) => Cow::Owned(raw.to_lowercase()),
    };
    state.charge(text.len())?;
    let count = if (ctx.single_line || ctx.compact_from.is_some()) && text.contains('\n') {
        let mut count = 0;
        for ch in text.chars() {
            if ch == '\n'
                && (ctx.single_line
                    || ctx.compact_from.is_some_and(|start| {
                        output.text.len() > start && output.text.ends_with('\n')
                    }))
            {
                continue;
            }
            output.text.push(ch);
            count += 1;
        }
        count
    } else {
        output.text.push_str(&text);
        text.chars().count()
    };
    if count != 0 {
        if let Some(name) = ctx.family {
            let id = if let Some(&id) = state.families.get(name) {
                id
            } else {
                state.charge(name.len())?;
                output.families.push(name.into());
                let id = NonZeroU32::new(output.families.len() as u32)
                    .expect("one family per character at most");
                state.families.insert(name, id);
                id
            };
            ctx.style.family = Some(id);
        }
        output.styles.extend(std::iter::repeat_n(ctx.style, count));
    }
    Ok(())
}
