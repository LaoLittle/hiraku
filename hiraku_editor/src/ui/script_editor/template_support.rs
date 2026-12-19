//! Approach-A editor adapter combining `hiraku-text` (Typst `TextTemplate` syntax & command
//! metadata) with `hiraku-lsp` (pure HirakuScript `TextTemplate` spans and lexical scope queries).
//!
//! Keeps `hiraku-lsp` completely free of Typst dependencies while giving the code editor
//! full highlighting, completion (`#` commands, `#env.` variables/fields, `#family("` fonts),
//! and hover inside `TextTemplate` strings (`"..."`, `'...'`, `"""..."""`).

use std::collections::BTreeSet;

use hiraku_lsp::{
    CompletionItem, CompletionKind, HighlightKind, HighlightToken, HoverInfo, LanguageService,
    StringDelimiter, TextTemplateSpan,
};
use hiraku_script::span::Span;
use hiraku_text::editor::{
    TemplateCursorContext, TemplateHighlightKind, TemplateHoverTarget, highlight_template,
    template_command_doc, template_commands, template_cursor_context, template_hover_target,
};

/// Decoded contents of a `TextTemplate` string literal paired with an exact byte-offset map
/// back to the raw source document (`raw_offsets.len() == text.len() + 1`).
struct DecodedTemplate {
    text: String,
    raw_offsets: Vec<usize>,
}

impl DecodedTemplate {
    fn decode(source: &str, tpl: TextTemplateSpan) -> Option<Self> {
        let raw = source.get(tpl.content.start..tpl.content.end)?;
        if tpl.delimiter == StringDelimiter::RawTriple {
            let mut raw_offsets = Vec::with_capacity(raw.len() + 1);
            for i in 0..=raw.len() {
                raw_offsets.push(tpl.content.start + i);
            }
            return Some(Self {
                text: raw.to_string(),
                raw_offsets,
            });
        }

        let mut text = String::with_capacity(raw.len());
        let mut raw_offsets = Vec::with_capacity(raw.len() + 1);
        let bytes = raw.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let raw_pos = tpl.content.start + i;
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next = bytes[i + 1];
                match next {
                    b'\\' => {
                        push_mapped(&mut text, &mut raw_offsets, '\\', raw_pos);
                        i += 2;
                    }
                    b'"' => {
                        push_mapped(&mut text, &mut raw_offsets, '"', raw_pos);
                        i += 2;
                    }
                    b'\'' => {
                        push_mapped(&mut text, &mut raw_offsets, '\'', raw_pos);
                        i += 2;
                    }
                    b'n' => {
                        push_mapped(&mut text, &mut raw_offsets, '\n', raw_pos);
                        i += 2;
                    }
                    b'r' => {
                        push_mapped(&mut text, &mut raw_offsets, '\r', raw_pos);
                        i += 2;
                    }
                    b't' => {
                        push_mapped(&mut text, &mut raw_offsets, '\t', raw_pos);
                        i += 2;
                    }
                    b'0' => {
                        push_mapped(&mut text, &mut raw_offsets, '\0', raw_pos);
                        i += 2;
                    }
                    b'u' if i + 2 < bytes.len() && bytes[i + 2] == b'{' => {
                        if let Some(close_rel) = raw[i + 3..].find('}') {
                            let hex = &raw[i + 3..i + 3 + close_rel];
                            if let Ok(code) = u32::from_str_radix(hex, 16)
                                && let Some(ch) = char::from_u32(code)
                            {
                                push_mapped(&mut text, &mut raw_offsets, ch, raw_pos);
                                i = i + 3 + close_rel + 1;
                                continue;
                            }
                        }
                        push_mapped(&mut text, &mut raw_offsets, '\\', raw_pos);
                        i += 1;
                    }
                    _ => {
                        // Preserve unknown escape verbatim so Typst escapes (`\#`, `\*`) stay intact.
                        push_mapped(&mut text, &mut raw_offsets, '\\', raw_pos);
                        i += 1;
                    }
                }
            } else {
                let ch = raw[i..].chars().next()?;
                let len = ch.len_utf8();
                for b_off in 0..len {
                    raw_offsets.push(raw_pos + b_off);
                }
                text.push(ch);
                i += len;
            }
        }
        raw_offsets.push(tpl.content.end);
        Some(Self { text, raw_offsets })
    }

    fn decoded_to_raw(&self, decoded_offset: usize) -> usize {
        let clamped = decoded_offset.min(self.text.len());
        self.raw_offsets[clamped]
    }

    fn raw_to_decoded(&self, raw_offset: usize) -> usize {
        // Find the first decoded offset whose raw position is `>= raw_offset`.
        let mut idx = self.raw_offsets.partition_point(|&r| r < raw_offset);
        if idx > self.text.len() {
            idx = self.text.len();
        }
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn raw_span(&self, decoded_start: usize, decoded_end: usize) -> Span {
        let start = self.decoded_to_raw(decoded_start);
        let end = self.decoded_to_raw(decoded_end).max(start);
        Span::new_with_end(start, end)
    }
}

fn push_mapped(text: &mut String, raw_offsets: &mut Vec<usize>, ch: char, raw_pos: usize) {
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);
    for _ in 0..encoded.len() {
        raw_offsets.push(raw_pos);
    }
    text.push_str(encoded);
}

fn map_template_highlight_kind(kind: TemplateHighlightKind) -> HighlightKind {
    match kind {
        TemplateHighlightKind::IdTag => HighlightKind::Comment,
        TemplateHighlightKind::EnvRef => HighlightKind::StringInterpolation,
        TemplateHighlightKind::Command => HighlightKind::Function,
        TemplateHighlightKind::ArgString => HighlightKind::Duration,
        TemplateHighlightKind::ArgNumber => HighlightKind::Number,
        TemplateHighlightKind::MarkupDelimiter => HighlightKind::Punctuation,
        TemplateHighlightKind::Escape => HighlightKind::Operator,
    }
}

/// Overlays `hiraku-text` Typst syntax highlight spans onto `HighlightKind::String` tokens
/// corresponding to `TextTemplate` literals, leaving plain strings and `${...}` untouched.
pub(super) fn overlay_template_highlights(
    source: &str,
    base: Vec<HighlightToken>,
    templates: &[TextTemplateSpan],
) -> Vec<HighlightToken> {
    if templates.is_empty() || base.is_empty() {
        return base;
    }

    let mut out = Vec::with_capacity(base.len() + templates.len() * 4);
    let mut tpl_idx = 0usize;

    for tok in base {
        if tok.kind != HighlightKind::String {
            out.push(tok);
            continue;
        }
        while tpl_idx < templates.len() && templates[tpl_idx].literal.end <= tok.span.start {
            tpl_idx += 1;
        }
        let Some(&tpl) = templates.get(tpl_idx) else {
            out.push(tok);
            continue;
        };
        if tpl.literal.start >= tok.span.end || tpl.content.start >= tpl.content.end {
            out.push(tok);
            continue;
        }
        // Only overlay if this `String` token covers the template literal.
        let Some(decoded) = DecodedTemplate::decode(source, tpl) else {
            out.push(tok);
            continue;
        };
        let sub_spans = highlight_template(&decoded.text);
        if sub_spans.is_empty() {
            out.push(tok);
            continue;
        }

        let mut cursor = tok.span.start;
        for sub in sub_spans {
            let raw = decoded.raw_span(sub.start, sub.end);
            let start = raw.start.max(tok.span.start).min(tok.span.end);
            let end = raw.end.max(start).min(tok.span.end);
            if start <= cursor && end <= cursor {
                continue;
            }
            let start = start.max(cursor);
            if cursor < start {
                out.push(HighlightToken {
                    span: Span::new_with_end(cursor, start),
                    kind: HighlightKind::String,
                });
            }
            if start < end {
                out.push(HighlightToken {
                    span: Span::new_with_end(start, end),
                    kind: map_template_highlight_kind(sub.kind),
                });
                cursor = end;
            }
        }
        if cursor < tok.span.end {
            out.push(HighlightToken {
                span: Span::new_with_end(cursor, tok.span.end),
                kind: HighlightKind::String,
            });
        }
    }

    out
}

/// Finds the `TextTemplateSpan` whose inner content contains `cursor` (inclusive).
pub(super) fn template_at_offset(
    templates: &[TextTemplateSpan],
    offset: usize,
) -> Option<TextTemplateSpan> {
    let idx = templates.partition_point(|t| t.content.end < offset);
    let tpl = *templates.get(idx)?;
    if offset >= tpl.content.start && offset <= tpl.content.end {
        Some(tpl)
    } else {
        None
    }
}

/// Returns `true` if `cursor` lies inside a `TextTemplate` at an active completion trigger
/// (`#`, `#env.`, `#family("`).
pub(super) fn cursor_has_template_completion_trigger(
    source: &str,
    cursor: usize,
    templates: &[TextTemplateSpan],
) -> bool {
    let Some(tpl) = template_at_offset(templates, cursor) else {
        return false;
    };
    let Some(decoded) = DecodedTemplate::decode(source, tpl) else {
        return false;
    };
    let decoded_cursor = decoded.raw_to_decoded(cursor);
    !matches!(
        template_cursor_context(&decoded.text, decoded_cursor),
        TemplateCursorContext::None
    )
}

/// Computes `TextTemplate`-specific completions (`#` commands, `#env.` visible scope variables and
/// fields via `LanguageService::complete_expression_at`, and `#family("` project fonts).
pub(super) fn complete_in_template(
    source: &str,
    cursor: usize,
    templates: &[TextTemplateSpan],
    service: &mut LanguageService,
    uri: &str,
    font_paths: &[String],
) -> Option<Vec<CompletionItem>> {
    let tpl = template_at_offset(templates, cursor)?;
    let decoded = DecodedTemplate::decode(source, tpl)?;
    let decoded_cursor = decoded.raw_to_decoded(cursor);

    match template_cursor_context(&decoded.text, decoded_cursor) {
        TemplateCursorContext::None => None,
        TemplateCursorContext::CommandPrefix {
            replace_start,
            replace_end,
            prefix,
        } => {
            let replacement = decoded.raw_span(replace_start, replace_end);
            let prefix_lower = prefix.to_ascii_lowercase();
            let mut items = Vec::new();
            for cmd in template_commands() {
                if !prefix_lower.is_empty()
                    && !cmd.name.to_ascii_lowercase().starts_with(&prefix_lower)
                {
                    continue;
                }
                let insert_text = if tpl.delimiter == StringDelimiter::Double {
                    cmd.insert_text.replace('"', "\\\"")
                } else {
                    cmd.insert_text.to_string()
                };
                items.push(CompletionItem {
                    label: format!("#{}", cmd.name),
                    insert_text,
                    detail: format!("{} — {}", cmd.signature, cmd.detail),
                    kind: CompletionKind::Function,
                    replacement,
                    additional_edits: Vec::new(),
                });
            }
            Some(items)
        }
        TemplateCursorContext::EnvPath {
            replace_start,
            replace_end,
            qualifier,
            prefix,
        } => {
            let replacement = decoded.raw_span(replace_start, replace_end);
            let expr = match &qualifier {
                Some(q) => format!("{q}.{prefix}"),
                None => prefix.clone(),
            };
            let raw_items = service.complete_expression_at(uri, tpl.literal, &expr);
            let items: Vec<CompletionItem> = raw_items
                .into_iter()
                .filter(|item| {
                    if qualifier.is_some() {
                        item.kind == CompletionKind::Field
                    } else {
                        matches!(item.kind, CompletionKind::Variable | CompletionKind::Field)
                    }
                })
                .map(|mut item| {
                    item.replacement = replacement;
                    item.additional_edits.clear();
                    item
                })
                .collect();
            Some(items)
        }
        TemplateCursorContext::FamilyArg {
            replace_start,
            replace_end,
            prefix,
        } => {
            let replacement = decoded.raw_span(replace_start, replace_end);
            let prefix_lower = prefix.to_ascii_lowercase();
            let mut families = BTreeSet::new();
            for path in font_paths {
                if let Some(stem) = std::path::Path::new(path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    && !stem.is_empty()
                {
                    families.insert(stem.to_string());
                    if let Some((base, _)) = stem.split_once('-')
                        && !base.is_empty()
                    {
                        families.insert(base.to_string());
                    }
                }
            }
            let items: Vec<CompletionItem> = families
                .into_iter()
                .filter(|name| {
                    prefix_lower.is_empty() || name.to_ascii_lowercase().contains(&prefix_lower)
                })
                .map(|name| CompletionItem {
                    insert_text: name.clone(),
                    label: name,
                    detail: "Project font family".into(),
                    kind: CompletionKind::Field,
                    replacement,
                    additional_edits: Vec::new(),
                })
                .collect();
            Some(items)
        }
    }
}

/// Computes hover info for a built-in `hiraku-text` command or `#env.path` inside a `TextTemplate`.
pub(super) fn hover_in_template(
    source: &str,
    offset: usize,
    templates: &[TextTemplateSpan],
    service: &mut LanguageService,
    uri: &str,
) -> Option<HoverInfo> {
    let tpl = template_at_offset(templates, offset)?;
    let decoded = DecodedTemplate::decode(source, tpl)?;
    let decoded_offset = decoded.raw_to_decoded(offset);

    match template_hover_target(&decoded.text, decoded_offset)? {
        TemplateHoverTarget::Command { name, start, end } => {
            let cmd = template_command_doc(&name)?;
            Some(HoverInfo {
                span: decoded.raw_span(start, end),
                signature: cmd.signature.to_string(),
                documentation: Some(cmd.doc.to_string()),
            })
        }
        TemplateHoverTarget::EnvPath { path, start, end } => {
            let mut info = service.hover_expression_at(uri, tpl.literal, &path)?;
            info.span = decoded.raw_span(start, end);
            Some(info)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_lsp::DocumentKind;

    #[test]
    fn overlays_typst_highlights_with_escaped_double_quotes_and_single_quotes() {
        let mut service = LanguageService::default();
        let src = "let x = \"#ff0000\"\n\"#id[k1]你好 #ruby(\\\"アリス\\\")[Alice] #(env.name)\"\n'#color(\"#ff6666\")[警告]'\n";
        let snap = service.open_or_update("test.hks", DocumentKind::Hks, src);
        let merged = overlay_template_highlights(src, snap.highlights, &snap.text_templates);

        // Plain `let x = "#ff0000"` must stay a single `String` token!
        let plain_start = src.find("\"#ff0000\"").unwrap();
        let plain_end = plain_start + "\"#ff0000\"".len();
        assert!(
            merged
                .iter()
                .any(|t| t.span.start == plain_start && t.span.end == plain_end && t.kind == HighlightKind::String),
            "plain string should not receive Typst overlay: {merged:?}"
        );

        // Escaped double-quoted template highlights `#id[k1]`, `#ruby`, and `#(env.name)` at exact raw offsets.
        let id_pos = src.find("#id[k1]").unwrap();
        assert!(merged.iter().any(|t| {
            t.span.start == id_pos
                && t.span.end == id_pos + "#id[k1]".len()
                && t.kind == HighlightKind::Comment
        }));
        let ruby_pos = src.find("#ruby").unwrap();
        assert!(merged.iter().any(|t| {
            t.span.start == ruby_pos
                && t.span.end == ruby_pos + "#ruby".len()
                && t.kind == HighlightKind::Function
        }));
        let env_pos = src.find("#(env.name)").unwrap();
        assert!(merged.iter().any(|t| {
            t.span.start == env_pos
                && t.span.end == env_pos + "#(env.name)".len()
                && t.kind == HighlightKind::StringInterpolation
        }));

        // Single-quoted template highlights `#color`.
        let color_pos = src.find("#color").unwrap();
        assert!(merged.iter().any(|t| {
            t.span.start == color_pos
                && t.span.end == color_pos + "#color".len()
                && t.kind == HighlightKind::Function
        }));

        // Output stays sorted and non-overlapping.
        for pair in merged.windows(2) {
            assert!(pair[0].end_le(&pair[1]), "overlap: {pair:?}");
        }
    }

    trait SpanOrder {
        fn end_le(&self, other: &Self) -> bool;
    }
    impl SpanOrder for HighlightToken {
        fn end_le(&self, other: &Self) -> bool {
            self.span.end <= other.span.start
        }
    }

    #[test]
    fn completes_commands_env_fields_and_fonts_and_hovers_in_template() {
        let mut service = LanguageService::default();
        let src = r##"struct Player {
    name: String,
    hp: Int,
}
fn scene(player: Player) {
    let chapter = 1
    "Hi #ru"
    "HP #env.player."
    "Font #family(\"No"
    "#ruby(\"a\")[b] #env.player.hp"
}
"##;
        let snap = service.open_or_update("scene.hks", DocumentKind::Hks, src);
        let templates = snap.text_templates.clone();
        let fonts = vec!["fonts/NotoSansSC-Regular.ttf".to_string()];

        // 1. `#ru` inside double-quoted string escapes quotes in `insert_text`
        let ru_cursor = src.find("#ru\"").unwrap() + 3;
        let cmds = complete_in_template(src, ru_cursor, &templates, &mut service, "scene.hks", &fonts)
            .expect("command completions");
        let ruby = cmds.iter().find(|i| i.label == "#ruby").expect("#ruby item");
        assert_eq!(ruby.insert_text, "ruby(\\\"\\\")[]");

        // 2. `#env.player.` completes struct fields `name` and `hp`
        let env_cursor = src.find("#env.player.\"").unwrap() + "#env.player.".len();
        let env_items =
            complete_in_template(src, env_cursor, &templates, &mut service, "scene.hks", &fonts)
                .expect("env completions");
        assert!(env_items.iter().any(|i| i.label == "name"));
        assert!(env_items.iter().any(|i| i.label == "hp"));

        // 3. `#family(\"No` completes font family from project catalog
        let fam_cursor = src.find("No\"").unwrap() + 2;
        let fam_items =
            complete_in_template(src, fam_cursor, &templates, &mut service, "scene.hks", &fonts)
                .expect("family completions");
        assert!(fam_items.iter().any(|i| i.label == "NotoSansSC"));

        // 4. Hover `#ruby` and `#env.player.hp`
        let ruby_hover_pos = src.find("#ruby(\\\"a\\\")").unwrap() + 2;
        let ruby_hover =
            hover_in_template(src, ruby_hover_pos, &templates, &mut service, "scene.hks")
                .expect("hover #ruby");
        assert!(ruby_hover.signature.contains("#ruby"));

        let hp_hover_pos = src.find("#env.player.hp").unwrap() + 6;
        let hp_hover = hover_in_template(src, hp_hover_pos, &templates, &mut service, "scene.hks")
            .expect("hover #env.player.hp");
        assert!(hp_hover.signature.contains("Int"));
    }
}
