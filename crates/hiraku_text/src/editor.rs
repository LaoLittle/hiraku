//! Pure, LSP-independent editor analysis for Hiraku's `hiraku_typst` `TextTemplate` markup.
//!
//! Provides syntax highlighting spans, built-in command metadata, cursor completion context,
//! and hover target extraction directly from [`crate::syntax`] and [`crate::library`].

use crate::{
    library,
    syntax::{self, Expr, Markup, MarkupItem},
};

/// Semantic highlight category for a byte range inside a `TextTemplate` string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TemplateHighlightKind {
    /// Localization anchor such as `#id[hero.intro]` or `#id("hero.intro")`.
    IdTag,
    /// Captured script variable read such as `#env.player.name` or `#(env.count)`.
    EnvRef,
    /// Built-in rich-text command name such as `#ruby`, `#color`, `#br`, `#let`.
    Command,
    /// Quoted string argument inside a command call (e.g. `"#ff6666"`, `"reading"`).
    ArgString,
    /// Numeric argument inside a command call (e.g. `2` in `#layoutbreak(2)`).
    ArgNumber,
    /// Structural markup delimiter (`[`, `]`, `(`, `)`, `,`, `:`, `;`).
    MarkupDelimiter,
    /// Backslash escape sequence (`\#`, `\\`, `\[`, `\]`, `\u{...}`, etc.).
    Escape,
}

/// A highlighted byte range relative to the decoded `TextTemplate` source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemplateHighlightSpan {
    pub start: usize,
    pub end: usize,
    pub kind: TemplateHighlightKind,
}

/// Static documentation and completion metadata for one `hiraku-text` directive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemplateCommandDoc {
    pub name: &'static str,
    pub signature: &'static str,
    pub insert_text: &'static str,
    pub detail: &'static str,
    pub doc: &'static str,
}

/// Cursor completion context inside a decoded `TextTemplate` string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateCursorContext {
    /// Cursor is right after `#` or typing a command name (e.g. `#`, `#ru`).
    /// `replace_start..replace_end` covers the identifier prefix *after* `#`.
    CommandPrefix {
        replace_start: usize,
        replace_end: usize,
        prefix: String,
    },
    /// Cursor is inside an `#env.` / `#(env.` / `env.` path read.
    /// `replace_start..replace_end` covers the final segment being typed.
    EnvPath {
        replace_start: usize,
        replace_end: usize,
        qualifier: Option<String>,
        prefix: String,
    },
    /// Cursor is inside `#family("...")` string argument.
    /// `replace_start..replace_end` covers the current font-name text inside quotes.
    FamilyArg {
        replace_start: usize,
        replace_end: usize,
        prefix: String,
    },
    /// Cursor is in ordinary prose with no special template completion trigger.
    None,
}

/// Hover target inside a decoded `TextTemplate` string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateHoverTarget {
    /// Hovering a built-in command or `#id[...]` directive.
    Command {
        name: String,
        start: usize,
        end: usize,
    },
    /// Hovering an `#env.path` / `#(env.path)` variable reference.
    EnvPath {
        path: String,
        start: usize,
        end: usize,
    },
}

const TEMPLATE_COMMANDS: &[TemplateCommandDoc] = &[
    TemplateCommandDoc {
        name: "env",
        signature: "#env.<path> / #(env.<path>)",
        insert_text: "env.",
        detail: "Captured script variable",
        doc: "Inserts a script variable or struct field captured into this text template. Use `#(env.path)` when immediately followed by CJK characters or identifier text.",
    },
    TemplateCommandDoc {
        name: "id",
        signature: "#id[key]",
        insert_text: "id[]",
        detail: "Localization key",
        doc: "Pins a stable localization key (`[A-Za-z0-9._:-]`) so translations survive wording edits and identical lines can be disambiguated.",
    },
    TemplateCommandDoc {
        name: "ruby",
        signature: "#ruby(reading)[body]",
        insert_text: "ruby(\"\")[]",
        detail: "Furigana / ruby annotation",
        doc: "Renders phonetic reading (`reading`) above `body`.",
    },
    TemplateCommandDoc {
        name: "color",
        signature: "#color(color)[body]",
        insert_text: "color(\"#\")[]",
        detail: "Inline text color",
        doc: "Overrides the text color for `body` using `#RRGGBB[AA]` hex notation or a Typst color (`red`, `rgb(...)`, `luma(...)`, `oklab(...)`, `oklch(...)`).",
    },
    TemplateCommandDoc {
        name: "family",
        signature: "#family(\"Font Name\")[body]",
        insert_text: "family(\"\")[]",
        detail: "Scoped font family",
        doc: "Switches the font family for `body` while preserving weight and outer styles.",
    },
    TemplateCommandDoc {
        name: "strong",
        signature: "#strong[body]",
        insert_text: "strong[]",
        detail: "Bold emphasis",
        doc: "Renders `body` with bold font weight (alias: `#b[body]`).",
    },
    TemplateCommandDoc {
        name: "b",
        signature: "#b[body]",
        insert_text: "b[]",
        detail: "Bold emphasis (shorthand)",
        doc: "Shorthand alias for `#strong[body]`; renders `body` with bold font weight.",
    },
    TemplateCommandDoc {
        name: "emph",
        signature: "#emph[body]",
        insert_text: "emph[]",
        detail: "Italic emphasis",
        doc: "Renders `body` in italic style (alias: `#i[body]`).",
    },
    TemplateCommandDoc {
        name: "i",
        signature: "#i[body]",
        insert_text: "i[]",
        detail: "Italic emphasis (shorthand)",
        doc: "Shorthand alias for `#emph[body]`; renders `body` in italic style.",
    },
    TemplateCommandDoc {
        name: "underline",
        signature: "#underline[body]",
        insert_text: "underline[]",
        detail: "Underline decoration",
        doc: "Draws an underline beneath `body`.",
    },
    TemplateCommandDoc {
        name: "strike",
        signature: "#strike[body]",
        insert_text: "strike[]",
        detail: "Strikethrough decoration",
        doc: "Draws a strikethrough line across `body`.",
    },
    TemplateCommandDoc {
        name: "br",
        signature: "#br",
        insert_text: "br",
        detail: "Explicit line break",
        doc: "Inserts an explicit line break at this position.",
    },
    TemplateCommandDoc {
        name: "linebreak",
        signature: "#linebreak()",
        insert_text: "linebreak()",
        detail: "Line break function",
        doc: "Inserts an explicit line break (function form of `#br`).",
    },
    TemplateCommandDoc {
        name: "layoutbreak",
        signature: "#layoutbreak(count)",
        insert_text: "layoutbreak(1)",
        detail: "Layout-only line break",
        doc: "Inserts `count` print-layout line breaks without counting toward dialogue typewriter characters.",
    },
    TemplateCommandDoc {
        name: "compact",
        signature: "#compact[body]",
        insert_text: "compact[]",
        detail: "Compact inline spacing",
        doc: "Renders `body` with tighter inline character/kerning spacing.",
    },
    TemplateCommandDoc {
        name: "singleline",
        signature: "#singleline[body]",
        insert_text: "singleline[]",
        detail: "Prevent line wrapping",
        doc: "Keeps `body` together on a single line without soft wrapping.",
    },
    TemplateCommandDoc {
        name: "text",
        signature: "#text(size: ..., fill: ..., font: ..., weight: ..., style: ..., baseline: ...)[body]",
        insert_text: "text()",
        detail: "Styled inline text or scalar conversion",
        doc: "Styles `body` (`fill`, `font`, `weight`, `style`, relative `size`, `baseline`) or converts a single scalar/symbol argument to inline text.",
    },
    TemplateCommandDoc {
        name: "list",
        signature: "#list(..items, marker: \"• \", indent: \"\")",
        insert_text: "list([])",
        detail: "Explicit bullet list",
        doc: "Renders variadic items prefixed by `indent + marker` on separate lines.",
    },
    TemplateCommandDoc {
        name: "enum",
        signature: "#enum(..items, start: 1, numbering: \"1.\", indent: \"\")",
        insert_text: "enum([])",
        detail: "Explicit numbered list",
        doc: "Renders variadic numbered items (`\"1.\"`, zero-padded `\"01.\"`, `\"1)\"`, `\"a.\"`, `\"I.\"`) on separate lines.",
    },
    TemplateCommandDoc {
        name: "sub",
        signature: "#sub[body]",
        insert_text: "sub[]",
        detail: "Subscript text",
        doc: "Renders `body` at reduced font scale (`0.7em`) with a downward baseline shift (`+0.2em`).",
    },
    TemplateCommandDoc {
        name: "super",
        signature: "#super[body]",
        insert_text: "super[]",
        detail: "Superscript text",
        doc: "Renders `body` at reduced font scale (`0.7em`) with an upward baseline shift (`-0.35em`).",
    },
    TemplateCommandDoc {
        name: "highlight",
        signature: "#highlight(fill: color)[body]",
        insert_text: "highlight[]",
        detail: "Inline background highlight",
        doc: "Highlights `body` with an inline background color (defaulting to soft yellow `#fffd11a0`).",
    },
    TemplateCommandDoc {
        name: "overline",
        signature: "#overline[body]",
        insert_text: "overline[]",
        detail: "Overline decoration",
        doc: "Draws an overline above `body`.",
    },
    TemplateCommandDoc {
        name: "smallcaps",
        signature: "#smallcaps[body]",
        insert_text: "smallcaps[]",
        detail: "Small capitals",
        doc: "Styles lowercase letters in `body` as small capitals while preserving original text characters.",
    },
    TemplateCommandDoc {
        name: "upper",
        signature: "#upper[body]",
        insert_text: "upper[]",
        detail: "Uppercase transform",
        doc: "Transforms text inside `body` to uppercase while preserving nested styles and ruby.",
    },
    TemplateCommandDoc {
        name: "lower",
        signature: "#lower[body]",
        insert_text: "lower[]",
        detail: "Lowercase transform",
        doc: "Transforms text inside `body` to lowercase while preserving nested styles and ruby.",
    },
    TemplateCommandDoc {
        name: "h",
        signature: "#h(amount)",
        insert_text: "h(1em)",
        detail: "Inline horizontal spacing",
        doc: "Inserts proportional Unicode inline spacing (`1em`, `0.5em`, `0.2em`, or an integer space count).",
    },
    TemplateCommandDoc {
        name: "rgb",
        signature: "#rgb(\"#RRGGBB\") / #rgb(r, g, b, a)",
        insert_text: "rgb(\"#\")",
        detail: "sRGB color constructor",
        doc: "Constructs an sRGB color from a hex string or 3–4 integer (`0..=255`), percentage (`0%..=100%`), or float (`0.0..=1.0`) channels.",
    },
    TemplateCommandDoc {
        name: "luma",
        signature: "#luma(lightness)",
        insert_text: "luma()",
        detail: "Grayscale color constructor",
        doc: "Constructs a grayscale color from lightness (and optional alpha).",
    },
    TemplateCommandDoc {
        name: "oklab",
        signature: "#oklab(l, a, b, alpha)",
        insert_text: "oklab()",
        detail: "Oklab perceptual color",
        doc: "Constructs a perceptual Oklab color and converts it to sRGB.",
    },
    TemplateCommandDoc {
        name: "oklch",
        signature: "#oklch(l, c, h, alpha)",
        insert_text: "oklch()",
        detail: "Oklch perceptual color",
        doc: "Constructs a perceptual Oklch color (`h` in `deg` or `rad`) and converts it to sRGB.",
    },
    TemplateCommandDoc {
        name: "sym",
        signature: "#sym.<name>",
        insert_text: "sym.",
        detail: "Typst Unicode symbol module",
        doc: "Inserts a named Typst Unicode symbol such as `#sym.dash.em`, `#sym.heart`, `#sym.music`, or `#sym.dots`.",
    },
    TemplateCommandDoc {
        name: "let",
        signature: "#let name = value;",
        insert_text: "let ",
        detail: "Local text constant binding",
        doc: "Binds a scoped constant (color, symbol, content block, or `#env` field) for reuse within the current rich-text block.",
    },
];

/// Returns metadata for all built-in directives supported in Hiraku text templates.
pub fn template_commands() -> &'static [TemplateCommandDoc] {
    TEMPLATE_COMMANDS
}

/// Looks up documentation metadata for a built-in directive by name (without leading `#`).
pub fn template_command_doc(name: &str) -> Option<&'static TemplateCommandDoc> {
    TEMPLATE_COMMANDS.iter().find(|cmd| cmd.name == name)
}

/// Computes sorted, non-overlapping highlight spans for a decoded `TextTemplate` string.
///
/// Safe to call on incomplete or syntactically invalid input while the user is typing.
pub fn highlight_template(source: &str) -> Vec<TemplateHighlightSpan> {
    if source.is_empty() || source.len() > 64 * 1024 {
        return Vec::new();
    }
    let parsed = syntax::parse(source);
    let mut out = Vec::new();
    walk_markup(&parsed.markup, &mut out);
    normalize_spans(&mut out, source.len());
    out
}

/// Determines the template completion context at `byte_offset` inside a decoded `TextTemplate`.
pub fn template_cursor_context(source: &str, byte_offset: usize) -> TemplateCursorContext {
    if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
        return TemplateCursorContext::None;
    }
    if source.len() > 64 * 1024 {
        return TemplateCursorContext::None;
    }

    let lex_state = scan_cursor_lexical_state(source, byte_offset);
    match lex_state {
        CursorLexState::Comment => TemplateCursorContext::None,
        CursorLexState::CodeString {
            content_start,
            is_family_arg,
        } => {
            if is_family_arg && content_start <= byte_offset {
                let replace_end = source[byte_offset..]
                    .find(['"', ')', '\n'])
                    .map_or(byte_offset, |rel| byte_offset + rel);
                TemplateCursorContext::FamilyArg {
                    replace_start: content_start,
                    replace_end,
                    prefix: source[content_start..byte_offset].to_string(),
                }
            } else {
                TemplateCursorContext::None
            }
        }
        CursorLexState::Code { hash_command_start } => {
            // 1. Check `env.` path completion inside genuine code mode.
            if let Some(ctx) = detect_env_path_in_code(source, byte_offset) {
                return ctx;
            }
            // 2. Check `#` or `#prefix` command completion when directly after `#` in markup.
            if let Some(ident_start) = hash_command_start {
                let prefix = &source[ident_start..byte_offset];
                if prefix.chars().all(is_ident_char) {
                    let replace_end = byte_offset
                        + source[byte_offset..]
                            .find(|ch: char| !is_ident_char(ch))
                            .unwrap_or(source.len() - byte_offset);
                    return TemplateCursorContext::CommandPrefix {
                        replace_start: ident_start,
                        replace_end,
                        prefix: prefix.to_string(),
                    };
                }
            }
            TemplateCursorContext::None
        }
        CursorLexState::Markup => TemplateCursorContext::None,
    }
}

/// Finds the hoverable command or `#env.path` reference covering `byte_offset`.
pub fn template_hover_target(source: &str, byte_offset: usize) -> Option<TemplateHoverTarget> {
    if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
        return None;
    }
    if source.is_empty() || source.len() > 64 * 1024 {
        return None;
    }
    let parsed = syntax::parse(source);
    let mut targets = Vec::new();
    collect_hover_markup(&parsed.markup, &mut targets);
    targets
        .iter()
        .find(|t| {
            let (s, e) = hover_range(t);
            byte_offset >= s && byte_offset < e
        })
        .or_else(|| {
            targets.iter().find(|t| {
                let (s, e) = hover_range(t);
                byte_offset > 0 && byte_offset == e && s < e
            })
        })
        .cloned()
}

fn hover_range(target: &TemplateHoverTarget) -> (usize, usize) {
    match target {
        TemplateHoverTarget::Command { start, end, .. }
        | TemplateHoverTarget::EnvPath { start, end, .. } => (*start, *end),
    }
}

fn collect_hover_markup(markup: &Markup, out: &mut Vec<TemplateHoverTarget>) {
    for item in &markup.items {
        if let MarkupItem::HashExpr {
            hash_range, expr, ..
        } = item
        {
            collect_hover_hash_expr(hash_range.start, expr, out);
        }
    }
}

fn collect_hover_hash_expr(hash_start: usize, expr: &Expr, out: &mut Vec<TemplateHoverTarget>) {
    match expr {
        Expr::Ident(ident) => {
            if (library::is_func(&ident.name) || ident.name == "br" || ident.name == "sym")
                && template_command_doc(&ident.name).is_some()
            {
                out.push(TemplateHoverTarget::Command {
                    name: ident.name.clone(),
                    start: hash_start,
                    end: ident.range.end,
                });
            }
        }
        Expr::FieldAccess { range, .. } => {
            if let Some(path) = extract_ast_field_path(expr, "env") {
                if !path.is_empty() {
                    out.push(TemplateHoverTarget::EnvPath {
                        path,
                        start: hash_start,
                        end: range.end,
                    });
                }
            } else if is_rooted_field_chain(expr, "sym") {
                out.push(TemplateHoverTarget::Command {
                    name: "sym".to_string(),
                    start: hash_start,
                    end: range.end,
                });
            } else {
                collect_hover_code(expr, out);
            }
        }
        Expr::Parenthesized { expr: inner, .. } => {
            if let Some(path) = extract_ast_field_path(inner, "env") {
                if !path.is_empty() {
                    let r = inner.range();
                    out.push(TemplateHoverTarget::EnvPath {
                        path,
                        start: r.start,
                        end: r.end,
                    });
                }
            } else if is_rooted_field_chain(inner, "sym") {
                let r = inner.range();
                out.push(TemplateHoverTarget::Command {
                    name: "sym".to_string(),
                    start: r.start,
                    end: r.end,
                });
            } else {
                collect_hover_code(inner, out);
            }
        }
        Expr::FuncCall {
            callee,
            args,
            range,
        } => {
            if let Expr::Ident(ident) = callee.as_ref() {
                if ident.name == "id" {
                    out.push(TemplateHoverTarget::Command {
                        name: "id".to_string(),
                        start: hash_start,
                        end: range.end,
                    });
                    return;
                }
                if library::is_func(&ident.name) && template_command_doc(&ident.name).is_some() {
                    out.push(TemplateHoverTarget::Command {
                        name: ident.name.clone(),
                        start: hash_start,
                        end: ident.range.end,
                    });
                }
                for arg in &args.items {
                    collect_hover_code(&arg.value, out);
                }
            } else {
                collect_hover_code(callee, out);
                for arg in &args.items {
                    collect_hover_code(&arg.value, out);
                }
            }
        }
        Expr::LetBinding {
            let_range, init, ..
        } => {
            if template_command_doc("let").is_some() {
                out.push(TemplateHoverTarget::Command {
                    name: "let".to_string(),
                    start: hash_start,
                    end: let_range.end,
                });
            }
            if let Some(init) = init {
                collect_hover_code(init, out);
            }
        }
        _ => collect_hover_code(expr, out),
    }
}

fn collect_hover_code(expr: &Expr, out: &mut Vec<TemplateHoverTarget>) {
    match expr {
        Expr::ContentBlock { body, .. } => collect_hover_markup(body, out),
        Expr::FieldAccess { range, .. } => {
            if let Some(path) = extract_ast_field_path(expr, "env") {
                if !path.is_empty() {
                    out.push(TemplateHoverTarget::EnvPath {
                        path,
                        start: range.start,
                        end: range.end,
                    });
                }
            } else if is_rooted_field_chain(expr, "sym") {
                out.push(TemplateHoverTarget::Command {
                    name: "sym".to_string(),
                    start: range.start,
                    end: range.end,
                });
            }
        }
        Expr::FuncCall { callee, args, .. } => {
            if let Expr::Ident(ident) = callee.as_ref() {
                if library::is_func(&ident.name) && template_command_doc(&ident.name).is_some() {
                    out.push(TemplateHoverTarget::Command {
                        name: ident.name.clone(),
                        start: ident.range.start,
                        end: ident.range.end,
                    });
                }
            } else {
                collect_hover_code(callee, out);
            }
            for arg in &args.items {
                collect_hover_code(&arg.value, out);
            }
        }
        Expr::Unary { expr: inner, .. } | Expr::Parenthesized { expr: inner, .. } => {
            collect_hover_code(inner, out);
        }
        Expr::LetBinding {
            init: Some(init), ..
        } => collect_hover_code(init, out),
        Expr::Ident(_)
        | Expr::Bool { .. }
        | Expr::None { .. }
        | Expr::Auto { .. }
        | Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Numeric { .. }
        | Expr::Str { .. }
        | Expr::LetBinding { init: None, .. }
        | Expr::Error { .. } => {}
    }
}

fn extract_ast_field_path(expr: &Expr, root: &str) -> Option<String> {
    let mut fields = Vec::new();
    let mut current = expr;
    loop {
        match current {
            Expr::FieldAccess { target, field, .. } => {
                fields.push(field.name.as_str());
                current = target;
            }
            Expr::Ident(ident) if ident.name == root => break,
            _ => return None,
        }
    }
    fields.reverse();
    Some(fields.join("."))
}

fn walk_markup(markup: &Markup, out: &mut Vec<TemplateHighlightSpan>) {
    for item in &markup.items {
        match item {
            MarkupItem::Text(_) => {}
            MarkupItem::Escape { range, .. } => {
                out.push(TemplateHighlightSpan {
                    start: range.start,
                    end: range.end,
                    kind: TemplateHighlightKind::Escape,
                });
            }
            MarkupItem::HashExpr {
                hash_range,
                expr,
                semi_range,
            } => {
                handle_hash_expr(hash_range.start, hash_range.end, expr, out);
                if let Some(semi) = semi_range {
                    out.push(TemplateHighlightSpan {
                        start: semi.start,
                        end: semi.end,
                        kind: TemplateHighlightKind::MarkupDelimiter,
                    });
                }
            }
        }
    }
}

fn handle_hash_expr(
    hash_start: usize,
    hash_end: usize,
    expr: &Expr,
    out: &mut Vec<TemplateHighlightSpan>,
) {
    match expr {
        Expr::Error { .. } => {
            // Bare trailing `#` while user is mid-typing a command.
            out.push(TemplateHighlightSpan {
                start: hash_start,
                end: hash_end,
                kind: TemplateHighlightKind::Command,
            });
        }
        Expr::Ident(ident) => {
            if ident.name == "env" {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: ident.range.end,
                    kind: TemplateHighlightKind::EnvRef,
                });
            } else if library::is_func(&ident.name) || ident.name == "br" || ident.name == "sym" {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: ident.range.end,
                    kind: TemplateHighlightKind::Command,
                });
            } else {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: hash_end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
            }
        }
        Expr::FieldAccess { range, .. } => {
            if is_rooted_field_chain(expr, "env") {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: range.end,
                    kind: TemplateHighlightKind::EnvRef,
                });
            } else if is_rooted_field_chain(expr, "sym") {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: range.end,
                    kind: TemplateHighlightKind::Command,
                });
            } else {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: hash_end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
                walk_code(expr, out);
            }
        }
        Expr::Parenthesized {
            expr: inner,
            range,
            ..
        } => {
            if is_rooted_field_chain(inner, "env") {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: range.end,
                    kind: TemplateHighlightKind::EnvRef,
                });
            } else if is_rooted_field_chain(inner, "sym") {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: range.end,
                    kind: TemplateHighlightKind::Command,
                });
            } else {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: hash_end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
                walk_code(expr, out);
            }
        }
        Expr::FuncCall {
            callee,
            args,
            range,
        } => {
            if let Expr::Ident(ident) = callee.as_ref() {
                if ident.name == "id" {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: range.end,
                        kind: TemplateHighlightKind::IdTag,
                    });
                    return;
                }
                if library::is_func(&ident.name) {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: ident.range.end,
                        kind: TemplateHighlightKind::Command,
                    });
                } else {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: hash_end,
                        kind: TemplateHighlightKind::MarkupDelimiter,
                    });
                }
                walk_call_args(args, out);
            } else {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: hash_end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
                walk_code(callee, out);
                walk_call_args(args, out);
            }
        }
        Expr::LetBinding {
            let_range, init, ..
        } => {
            out.push(TemplateHighlightSpan {
                start: hash_start,
                end: let_range.end,
                kind: TemplateHighlightKind::Command,
            });
            if let Some(init) = init {
                walk_code(init, out);
            }
        }
        _ => {
            out.push(TemplateHighlightSpan {
                start: hash_start,
                end: hash_end,
                kind: TemplateHighlightKind::MarkupDelimiter,
            });
            walk_code(expr, out);
        }
    }
}

fn walk_call_args(args: &syntax::CallArgs, out: &mut Vec<TemplateHighlightSpan>) {
    for delim in &args.delim_ranges {
        out.push(TemplateHighlightSpan {
            start: delim.start,
            end: delim.end,
            kind: TemplateHighlightKind::MarkupDelimiter,
        });
    }
    for arg in &args.items {
        if let Some(colon) = &arg.colon_range {
            out.push(TemplateHighlightSpan {
                start: colon.start,
                end: colon.end,
                kind: TemplateHighlightKind::MarkupDelimiter,
            });
        }
        walk_code(&arg.value, out);
    }
}

fn walk_code(expr: &Expr, out: &mut Vec<TemplateHighlightSpan>) {
    match expr {
        Expr::ContentBlock {
            open_range,
            body,
            close_range,
            ..
        } => {
            out.push(TemplateHighlightSpan {
                start: open_range.start,
                end: open_range.end,
                kind: TemplateHighlightKind::MarkupDelimiter,
            });
            walk_markup(body, out);
            if let Some(close) = close_range {
                out.push(TemplateHighlightSpan {
                    start: close.start,
                    end: close.end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
            }
        }
        Expr::FieldAccess { range, .. } if is_rooted_field_chain(expr, "env") => {
            out.push(TemplateHighlightSpan {
                start: range.start,
                end: range.end,
                kind: TemplateHighlightKind::EnvRef,
            });
        }
        Expr::FieldAccess { range, .. } if is_rooted_field_chain(expr, "sym") => {
            out.push(TemplateHighlightSpan {
                start: range.start,
                end: range.end,
                kind: TemplateHighlightKind::Command,
            });
        }
        Expr::FieldAccess { target, .. } => {
            walk_code(target, out);
        }
        Expr::FuncCall { callee, args, .. } => {
            if let Expr::Ident(ident) = callee.as_ref() {
                if library::is_func(&ident.name) {
                    out.push(TemplateHighlightSpan {
                        start: ident.range.start,
                        end: ident.range.end,
                        kind: TemplateHighlightKind::Command,
                    });
                }
            } else {
                walk_code(callee, out);
            }
            walk_call_args(args, out);
        }
        Expr::Str { range, .. } => {
            out.push(TemplateHighlightSpan {
                start: range.start,
                end: range.end,
                kind: TemplateHighlightKind::ArgString,
            });
        }
        Expr::Int { range, .. } | Expr::Float { range, .. } | Expr::Numeric { range, .. } => {
            out.push(TemplateHighlightSpan {
                start: range.start,
                end: range.end,
                kind: TemplateHighlightKind::ArgNumber,
            });
        }
        Expr::Unary {
            expr: inner, range, ..
        } => {
            if matches!(
                inner.as_ref(),
                Expr::Int { .. } | Expr::Float { .. } | Expr::Numeric { .. }
            ) {
                out.push(TemplateHighlightSpan {
                    start: range.start,
                    end: range.end,
                    kind: TemplateHighlightKind::ArgNumber,
                });
            } else {
                walk_code(inner, out);
            }
        }
        Expr::Parenthesized {
            open_range,
            expr: inner,
            close_range,
            ..
        } => {
            out.push(TemplateHighlightSpan {
                start: open_range.start,
                end: open_range.end,
                kind: TemplateHighlightKind::MarkupDelimiter,
            });
            walk_code(inner, out);
            if let Some(close) = close_range {
                out.push(TemplateHighlightSpan {
                    start: close.start,
                    end: close.end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
            }
        }
        Expr::LetBinding { init: Some(init), .. } => walk_code(init, out),
        Expr::Ident(_)
        | Expr::Bool { .. }
        | Expr::None { .. }
        | Expr::Auto { .. }
        | Expr::LetBinding { init: None, .. }
        | Expr::Error { .. } => {}
    }
}

fn is_rooted_field_chain(expr: &Expr, root: &str) -> bool {
    let mut current = expr;
    while let Expr::FieldAccess { target, .. } = current {
        current = target;
    }
    matches!(current, Expr::Ident(ident) if ident.name == root)
}

fn normalize_spans(spans: &mut Vec<TemplateHighlightSpan>, len: usize) {
    spans.retain(|s| s.start < s.end && s.end <= len);
    spans.sort_by_key(|s| (s.start, s.end));
    let mut merged: Vec<TemplateHighlightSpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(prev) = merged.last()
            && span.start < prev.end
        {
            continue;
        }
        merged.push(span);
    }
    *spans = merged;
}

fn is_ident_char(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

#[derive(Debug, PartialEq, Eq)]
enum CursorLexState {
    Markup,
    Code {
        /// Byte offset immediately after `#` if the cursor is still on the top-level command
        /// identifier following `#` (e.g. `#` or `#ru`).
        hash_command_start: Option<usize>,
    },
    CodeString {
        content_start: usize,
        is_family_arg: bool,
    },
    Comment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostfixMode {
    /// Still expecting the start of a primary expression (right after `#`, `.`, `=`, or unary `+/-`).
    None,
    /// Completed a non-callable expression (`Int`/`Float`/`Numeric`/`Str`/`Bool`/`None`/`Auto`/`Parenthesized`/`ContentBlock`).
    /// Only `.ident` and `;` continue code mode; `(` and `[` exit to markup.
    DotOnly,
    /// Completed a callable expression (`Ident` or `FieldAccess`).
    /// `.ident`, `(`, `[`, and `;` continue code mode.
    Callable,
    /// Completed a `FuncCall` (`callee(...)` or `callee[...]`).
    /// `.ident`, trailing `[...]`, and `;` continue code mode; `(` exits to markup.
    AfterCall,
}

#[derive(Clone, Debug)]
enum ScanFrame {
    Markup {
        in_content_block: bool,
        from_call: bool,
        literal_brackets: usize,
    },
    /// Top-level `#...` code expression (ends when leaving code expression into markup).
    HashCode {
        ident_start: Option<usize>,
        /// True after `#let` while parsing the binding name up to `=`.
        in_let_header: bool,
        /// True right after `#let name =` while allowing whitespace/comments before the initializer.
        saw_let_eq: bool,
        /// True immediately after `.` so the next identifier is parsed as a field access (`Callable`).
        after_dot: bool,
        last_ident: Option<String>,
        postfix: PostfixMode,
    },
    /// Inside `(...)` in code mode.
    CodeParen {
        is_call: bool,
        callee: Option<String>,
        arg_index: usize,
        pending_named_arg: Option<String>,
        last_ident: Option<String>,
    },
}

/// Mode-aware lexical scanner matching [`crate::syntax`] grammar rules to determine the exact
/// lexical context at `cursor` (P2-01, R2-P2-01).
fn scan_cursor_lexical_state(source: &str, cursor: usize) -> CursorLexState {
    let bytes = source.as_bytes();
    let mut stack = vec![ScanFrame::Markup {
        in_content_block: false,
        from_call: false,
        literal_brackets: 0,
    }];
    let mut pos = 0usize;

    while pos < cursor {
        let top_is_markup = matches!(stack.last(), Some(ScanFrame::Markup { .. }));
        if top_is_markup {
            let b = bytes[pos];
            match b {
                b'\\' => {
                    // Markup escape (`\u{...}` or `\punct`).
                    if pos + 1 < cursor {
                        let next = bytes[pos + 1];
                        if next == b'u' && pos + 2 < cursor && bytes[pos + 2] == b'{' {
                            pos += 3;
                            while pos < cursor && bytes[pos] != b'}' && bytes[pos] != b'\n' {
                                pos += 1;
                            }
                            if pos < cursor && bytes[pos] == b'}' {
                                pos += 1;
                            }
                        } else if next.is_ascii_punctuation() {
                            pos += 2;
                        } else {
                            pos += 1;
                        }
                    } else {
                        pos += 1;
                    }
                }
                b'[' => {
                    if let Some(ScanFrame::Markup {
                        in_content_block: true,
                        literal_brackets,
                        ..
                    }) = stack.last_mut()
                    {
                        *literal_brackets += 1;
                    }
                    pos += 1;
                }
                b']' => {
                    let close_from_call = match stack.last_mut() {
                        Some(ScanFrame::Markup {
                            in_content_block: true,
                            from_call,
                            literal_brackets,
                        }) => {
                            if *literal_brackets == 0 {
                                Some(*from_call)
                            } else {
                                *literal_brackets -= 1;
                                None
                            }
                        }
                        _ => None,
                    };
                    pos += 1;
                    if let Some(from_call) = close_from_call {
                        stack.pop();
                        if let Some(ScanFrame::HashCode {
                            ident_start,
                            after_dot,
                            postfix,
                            ..
                        }) = stack.last_mut()
                        {
                            *ident_start = None;
                            *after_dot = false;
                            *postfix = if from_call {
                                PostfixMode::AfterCall
                            } else {
                                PostfixMode::DotOnly
                            };
                        }
                    }
                }
                b'#' => {
                    pos += 1;
                    stack.push(ScanFrame::HashCode {
                        ident_start: Some(pos),
                        in_let_header: false,
                        saw_let_eq: false,
                        after_dot: false,
                        last_ident: None,
                        postfix: PostfixMode::None,
                    });
                }
                _ => {
                    let ch = source[pos..].chars().next().expect("valid utf8");
                    pos += ch.len_utf8();
                }
            }
            continue;
        }

        // Code mode (`HashCode` or `CodeParen`).
        let b = bytes[pos];
        // Handle `//` and `/* ... */` comments in code mode (allowed inside `CodeParen` and `#let` headers).
        let allow_ws_comments = match stack.last() {
            Some(ScanFrame::CodeParen { .. }) => true,
            Some(ScanFrame::HashCode {
                in_let_header,
                saw_let_eq,
                ..
            }) => *in_let_header || *saw_let_eq,
            _ => false,
        };

        if allow_ws_comments {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                pos += 1;
                continue;
            }
            if b == b'/' && pos + 1 < cursor && bytes[pos + 1] == b'/' {
                pos += 2;
                while pos < cursor && bytes[pos] != b'\n' {
                    pos += 1;
                }
                if pos == cursor {
                    return CursorLexState::Comment;
                }
                continue;
            }
            if b == b'/' && pos + 1 < cursor && bytes[pos + 1] == b'*' {
                pos += 2;
                let mut depth = 1usize;
                while depth > 0 && pos < cursor {
                    if pos + 1 < cursor && bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
                        pos += 2;
                        depth += 1;
                    } else if pos + 1 < cursor && bytes[pos] == b'*' && bytes[pos + 1] == b'/' {
                        pos += 2;
                        depth -= 1;
                    } else {
                        pos += 1;
                    }
                }
                if depth > 0 {
                    return CursorLexState::Comment;
                }
                continue;
            }
        }

        // If we are in `HashCode` after finishing an expression and the next byte cannot
        // continue according to `syntax.rs` postfix rules, pop back to Markup.
        if let Some(ScanFrame::HashCode { postfix, .. }) = stack.last()
            && *postfix != PostfixMode::None
        {
            let continues = match b {
                b'(' => *postfix == PostfixMode::Callable,
                b'[' => matches!(*postfix, PostfixMode::Callable | PostfixMode::AfterCall),
                b'.' => {
                    pos + 1 == cursor
                        || (pos + 1 < source.len() && syntax::is_ident_start(bytes[pos + 1]))
                }
                b';' => {
                    pos += 1;
                    stack.pop();
                    continue;
                }
                _ => false,
            };
            if !continues {
                stack.pop();
                continue;
            }
        }

        match b {
            b'"' => {
                let content_start = pos + 1;
                let is_family_arg = match stack.last() {
                    Some(ScanFrame::CodeParen {
                        callee: Some(name),
                        arg_index,
                        pending_named_arg,
                        ..
                    }) => {
                        (name == "family" && *arg_index == 0 && pending_named_arg.is_none())
                            || (name == "text" && pending_named_arg.as_deref() == Some("font"))
                    }
                    _ => false,
                };
                pos += 1;
                let mut closed = false;
                while pos < cursor {
                    if bytes[pos] == b'\\' {
                        pos += 1;
                        if pos < cursor {
                            let ch = source[pos..].chars().next().expect("valid utf8");
                            pos += ch.len_utf8();
                        }
                    } else if bytes[pos] == b'"' {
                        pos += 1;
                        closed = true;
                        break;
                    } else {
                        let ch = source[pos..].chars().next().expect("valid utf8");
                        pos += ch.len_utf8();
                    }
                }
                if !closed {
                    return CursorLexState::CodeString {
                        content_start,
                        is_family_arg,
                    };
                }
                if let Some(ScanFrame::HashCode {
                    ident_start,
                    saw_let_eq,
                    after_dot,
                    postfix,
                    ..
                }) = stack.last_mut()
                {
                    *ident_start = None;
                    *saw_let_eq = false;
                    *after_dot = false;
                    *postfix = PostfixMode::DotOnly;
                }
            }
            b'(' => {
                let (is_call, callee) = match stack.last_mut() {
                    Some(ScanFrame::HashCode {
                        ident_start,
                        last_ident,
                        saw_let_eq,
                        after_dot,
                        postfix,
                        ..
                    }) => {
                        let is_call = *postfix == PostfixMode::Callable;
                        *ident_start = None;
                        *saw_let_eq = false;
                        *after_dot = false;
                        (is_call, if is_call { last_ident.take() } else { None })
                    }
                    Some(ScanFrame::CodeParen { last_ident, .. }) => {
                        let callee = last_ident.take();
                        (callee.is_some(), callee)
                    }
                    _ => (false, None),
                };
                pos += 1;
                stack.push(ScanFrame::CodeParen {
                    is_call,
                    callee,
                    arg_index: 0,
                    pending_named_arg: None,
                    last_ident: None,
                });
            }
            b')' => {
                pos += 1;
                if let Some(ScanFrame::CodeParen { is_call, .. }) = stack.last() {
                    let is_call = *is_call;
                    stack.pop();
                    if let Some(ScanFrame::HashCode {
                        ident_start,
                        after_dot,
                        postfix,
                        ..
                    }) = stack.last_mut()
                    {
                        *ident_start = None;
                        *after_dot = false;
                        *postfix = if is_call {
                            PostfixMode::AfterCall
                        } else {
                            PostfixMode::DotOnly
                        };
                    }
                } else {
                    stack.pop();
                }
            }
            b'[' => {
                let from_call = match stack.last_mut() {
                    Some(ScanFrame::HashCode {
                        ident_start,
                        saw_let_eq,
                        after_dot,
                        postfix,
                        ..
                    }) => {
                        let from_call =
                            matches!(*postfix, PostfixMode::Callable | PostfixMode::AfterCall);
                        *ident_start = None;
                        *saw_let_eq = false;
                        *after_dot = false;
                        from_call
                    }
                    _ => false,
                };
                pos += 1;
                stack.push(ScanFrame::Markup {
                    in_content_block: true,
                    from_call,
                    literal_brackets: 0,
                });
            }
            b',' => {
                pos += 1;
                if let Some(ScanFrame::CodeParen {
                    arg_index,
                    pending_named_arg,
                    last_ident,
                    ..
                }) = stack.last_mut()
                {
                    if pending_named_arg.is_none() {
                        *arg_index += 1;
                    }
                    *pending_named_arg = None;
                    *last_ident = None;
                } else {
                    stack.pop();
                }
            }
            b':' => {
                pos += 1;
                if let Some(ScanFrame::CodeParen {
                    pending_named_arg,
                    last_ident,
                    ..
                }) = stack.last_mut()
                {
                    *pending_named_arg = last_ident.take();
                } else {
                    stack.pop();
                }
            }
            b'=' => {
                if let Some(ScanFrame::HashCode {
                    in_let_header,
                    saw_let_eq,
                    ident_start,
                    after_dot,
                    postfix,
                    ..
                }) = stack.last_mut()
                    && *in_let_header
                {
                    pos += 1;
                    *in_let_header = false;
                    *saw_let_eq = true;
                    *ident_start = None;
                    *after_dot = false;
                    *postfix = PostfixMode::None;
                    continue;
                }
                pos += 1;
                if matches!(stack.last(), Some(ScanFrame::HashCode { .. })) {
                    stack.pop();
                }
            }
            b'.' => {
                pos += 1;
                if let Some(ScanFrame::HashCode {
                    ident_start,
                    after_dot,
                    postfix,
                    ..
                }) = stack.last_mut()
                {
                    *ident_start = None;
                    *after_dot = true;
                    *postfix = PostfixMode::None;
                }
            }
            b';' => {
                pos += 1;
                if matches!(stack.last(), Some(ScanFrame::HashCode { .. })) {
                    stack.pop();
                }
            }
            b if syntax::is_ident_start(b) => {
                let start = pos;
                pos += 1;
                while pos < cursor && syntax::is_ident_continue(bytes[pos]) {
                    pos += 1;
                }
                let word = &source[start..pos];
                match stack.last_mut() {
                    Some(ScanFrame::HashCode {
                        ident_start,
                        in_let_header,
                        saw_let_eq,
                        after_dot,
                        last_ident,
                        postfix,
                    }) => {
                        let was_after_dot = *after_dot;
                        *after_dot = false;
                        if ident_start.is_some() && word == "let" && pos < cursor {
                            *ident_start = None;
                            *in_let_header = true;
                            *last_ident = None;
                            *postfix = PostfixMode::None;
                        } else if *in_let_header {
                            *last_ident = Some(word.to_owned());
                        } else {
                            let is_keyword_literal = !was_after_dot
                                && matches!(word, "true" | "false" | "none" | "auto");
                            *last_ident = if is_keyword_literal {
                                None
                            } else {
                                Some(word.to_owned())
                            };
                            *saw_let_eq = false;
                            // Keep `ident_start` if this is the command ident right after `#` and cursor is at its end.
                            if pos < cursor {
                                *postfix = if is_keyword_literal {
                                    PostfixMode::DotOnly
                                } else {
                                    PostfixMode::Callable
                                };
                            }
                        }
                    }
                    Some(ScanFrame::CodeParen { last_ident, .. }) => {
                        *last_ident = Some(word.to_owned());
                    }
                    _ => {}
                }
            }
            b'+' | b'-' => {
                pos += 1;
                if let Some(ScanFrame::HashCode {
                    ident_start,
                    saw_let_eq,
                    after_dot,
                    ..
                }) = stack.last_mut()
                {
                    *ident_start = None;
                    *saw_let_eq = false;
                    *after_dot = false;
                }
            }
            b if b.is_ascii_digit() => {
                pos += 1;
                while pos < cursor && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                if pos < cursor
                    && bytes[pos] == b'.'
                    && pos + 1 < source.len()
                    && bytes[pos + 1].is_ascii_digit()
                {
                    pos += 1;
                    while pos < cursor && bytes[pos].is_ascii_digit() {
                        pos += 1;
                    }
                }
                if pos < cursor && matches!(bytes[pos], b'e' | b'E') {
                    let exp_offset =
                        if pos + 1 < source.len() && matches!(bytes[pos + 1], b'+' | b'-') {
                            2
                        } else {
                            1
                        };
                    if pos + exp_offset < source.len()
                        && bytes[pos + exp_offset].is_ascii_digit()
                    {
                        pos = (pos + exp_offset).min(cursor);
                        while pos < cursor && bytes[pos].is_ascii_digit() {
                            pos += 1;
                        }
                    }
                }
                if pos < cursor && bytes[pos] == b'%' {
                    pos += 1;
                } else if pos < cursor && syntax::is_ident_start(bytes[pos]) {
                    pos += 1;
                    while pos < cursor && syntax::is_ident_continue(bytes[pos]) {
                        pos += 1;
                    }
                }
                if let Some(ScanFrame::HashCode {
                    ident_start,
                    saw_let_eq,
                    after_dot,
                    postfix,
                    ..
                }) = stack.last_mut()
                {
                    *ident_start = None;
                    *saw_let_eq = false;
                    *after_dot = false;
                    *postfix = PostfixMode::DotOnly;
                }
            }
            _ => {
                // Unexpected token in HashCode exits back to Markup; inside CodeParen just advance.
                if matches!(stack.last(), Some(ScanFrame::HashCode { .. })) {
                    stack.pop();
                } else {
                    let ch = source[pos..].chars().next().expect("valid utf8");
                    pos += ch.len_utf8();
                }
            }
        }
    }

    match stack.last() {
        Some(ScanFrame::HashCode { ident_start, .. }) => CursorLexState::Code {
            hash_command_start: *ident_start,
        },
        Some(ScanFrame::CodeParen { .. }) => CursorLexState::Code {
            hash_command_start: None,
        },
        _ => CursorLexState::Markup,
    }
}

fn detect_env_path_in_code(source: &str, cursor: usize) -> Option<TemplateCursorContext> {
    let before = &source[..cursor];
    let path_start = before
        .char_indices()
        .rev()
        .find(|&(_, ch)| !(is_ident_char(ch) || ch == '.'))
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let chain = &before[path_start..];
    let after_env = chain.strip_prefix("env.")?;

    if let Some(dot_rel) = after_env.rfind('.') {
        let qualifier = &after_env[..dot_rel];
        if qualifier.is_empty() || qualifier.contains("..") {
            return None;
        }
        let seg_start = path_start + "env.".len() + dot_rel + 1;
        let prefix = &source[seg_start..cursor];
        let replace_end = cursor
            + source[cursor..]
                .find(|ch: char| !is_ident_char(ch))
                .unwrap_or(source.len() - cursor);
        Some(TemplateCursorContext::EnvPath {
            replace_start: seg_start,
            replace_end,
            qualifier: Some(qualifier.to_string()),
            prefix: prefix.to_string(),
        })
    } else {
        let seg_start = path_start + "env.".len();
        let prefix = after_env;
        let replace_end = cursor
            + source[cursor..]
                .find(|ch: char| !is_ident_char(ch))
                .unwrap_or(source.len() - cursor);
        Some(TemplateCursorContext::EnvPath {
            replace_start: seg_start,
            replace_end,
            qualifier: None,
            prefix: prefix.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_id_env_commands_markup_and_escapes() {
        let src = r##"#id[ch01.01]你好 #strong[#ruby("アリス")[Alice]] 和 #(env.player.name) \#br #i[斜体] *sigh* T_T $50"##;
        let spans = highlight_template(src);
        let slice = |s: &TemplateHighlightSpan| &src[s.start..s.end];

        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::IdTag && slice(s) == "#id[ch01.01]"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::Command && slice(s) == "#strong"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::Command && slice(s) == "#ruby"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::Command && slice(s) == "#i"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::ArgString && slice(s) == "\"アリス\""));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::EnvRef && slice(s) == "#(env.player.name)"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::Escape && slice(s) == "\\#"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::MarkupDelimiter && slice(s) == "["));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::MarkupDelimiter && slice(s) == "]"));
        // Disabled implicit punctuation (`*`, `_`, `$`) must NOT be highlighted as markup delimiters.
        assert!(!spans.iter().any(|s| slice(s) == "*" || slice(s) == "_" || slice(s) == "$"));

        // Verify strictly sorted and non-overlapping.
        for pair in spans.windows(2) {
            assert!(pair[0].end <= pair[1].start, "overlapping spans: {pair:?}");
        }
    }

    #[test]
    fn detects_completion_contexts_for_commands_env_and_family() {
        assert_eq!(
            template_cursor_context("你好 #ru", "你好 #ru".len()),
            TemplateCursorContext::CommandPrefix {
                replace_start: "你好 #".len(),
                replace_end: "你好 #ru".len(),
                prefix: "ru".into(),
            }
        );
        assert_eq!(
            template_cursor_context("你好 #", "你好 #".len()),
            TemplateCursorContext::CommandPrefix {
                replace_start: "你好 #".len(),
                replace_end: "你好 #".len(),
                prefix: String::new(),
            }
        );
        // Escaped hash or hex color string should not trigger command completion.
        assert_eq!(
            template_cursor_context(r"你好 \#", r"你好 \#".len()),
            TemplateCursorContext::None
        );
        assert_eq!(
            template_cursor_context(r##"#color("#ff"##, r##"#color("#ff"##.len()),
            TemplateCursorContext::None
        );

        assert_eq!(
            template_cursor_context("Hi #env.", "Hi #env.".len()),
            TemplateCursorContext::EnvPath {
                replace_start: "Hi #env.".len(),
                replace_end: "Hi #env.".len(),
                qualifier: None,
                prefix: String::new(),
            }
        );
        assert_eq!(
            template_cursor_context("Hi #(env.player.na)", "Hi #(env.player.na".len()),
            TemplateCursorContext::EnvPath {
                replace_start: "Hi #(env.player.".len(),
                replace_end: "Hi #(env.player.na".len(),
                qualifier: Some("player".into()),
                prefix: "na".into(),
            }
        );

        assert_eq!(
            template_cursor_context(r##"#family("Noto")[Hi]"##, r##"#family("No"##.len()),
            TemplateCursorContext::FamilyArg {
                replace_start: r##"#family(""##.len(),
                replace_end: r##"#family("Noto"##.len(),
                prefix: "No".into(),
            }
        );
    }

    #[test]
    fn extracts_hover_targets_for_commands_and_env_refs() {
        let src = r##"#id[k] #ruby("a")[b] #(env.hero.hp)"##;
        let id_hover = template_hover_target(src, 2).expect("hover id");
        assert!(matches!(id_hover, TemplateHoverTarget::Command { ref name, .. } if name == "id"));

        let ruby_pos = src.find("#ruby").unwrap() + 2;
        let ruby_hover = template_hover_target(src, ruby_pos).expect("hover ruby");
        assert!(matches!(ruby_hover, TemplateHoverTarget::Command { ref name, .. } if name == "ruby"));

        let env_pos = src.find("hero").unwrap() + 1;
        let env_hover = template_hover_target(src, env_pos).expect("hover env");
        assert!(matches!(env_hover, TemplateHoverTarget::EnvPath { ref path, .. } if path == "hero.hp"));
    }

    #[test]
    fn all_library_commands_have_docs() {
        for &name in crate::library::BUILTIN_FUNCTIONS
            .iter()
            .chain(["env", "br", "sym", "let"].iter())
        {
            assert!(
                template_command_doc(name).is_some(),
                "missing template_command_doc for {name}"
            );
        }
    }

    #[test]
    fn highlights_and_hovers_new_stdlib_commands_sym_and_named_args() {
        let src = r##"#sym.dash.em #color(rgb("#ff0000"))[HP] #text(size: 1.25em, baseline: -0.15em, font: "Noto")[Hi] `*raw*` http://example.com @Alice <Player>"##;
        let spans = highlight_template(src);
        let slice = |s: &TemplateHighlightSpan| &src[s.start..s.end];

        assert!(
            spans
                .iter()
                .any(|s| s.kind == TemplateHighlightKind::Command && slice(s) == "#sym.dash.em")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.kind == TemplateHighlightKind::Command && slice(s) == "rgb")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.kind == TemplateHighlightKind::ArgNumber && slice(s) == "1.25em")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.kind == TemplateHighlightKind::ArgNumber && slice(s) == "-0.15em")
        );
        // Backticks, URLs, `@Alice`, `<Player>` are plain literal text (no highlight spans).
        assert!(!spans.iter().any(|s| slice(s) == "`"));

        let sym_hover = template_hover_target(src, 6).expect("hover #sym.dash.em");
        assert!(matches!(sym_hover, TemplateHoverTarget::Command { ref name, .. } if name == "sym"));

        let rgb_pos = src.find("rgb").unwrap() + 1;
        let rgb_hover = template_hover_target(src, rgb_pos).expect("hover nested rgb");
        assert!(matches!(rgb_hover, TemplateHoverTarget::Command { ref name, .. } if name == "rgb"));

        assert_eq!(
            template_cursor_context(
                r#"#text(size: 1.2em, font: "Noto")[Hi]"#,
                r#"#text(size: 1.2em, font: "No"#.len()
            ),
            TemplateCursorContext::FamilyArg {
                replace_start: r#"#text(size: 1.2em, font: ""#.len(),
                replace_end: r#"#text(size: 1.2em, font: "Noto"#.len(),
                prefix: "No".into(),
            }
        );

        // Incomplete input while typing recovers gracefully with accurate spans.
        let incomplete = r##"你好 #ruby("a")[unclosed #"##;
        let inc_spans = highlight_template(incomplete);
        assert!(inc_spans.iter().any(|s| s.kind == TemplateHighlightKind::Command && &incomplete[s.start..s.end] == "#ruby"));
        assert!(inc_spans.iter().any(|s| s.kind == TemplateHighlightKind::Command && &incomplete[s.start..s.end] == "#"));
    }

    #[test]
    fn regression_p0_01_deep_field_chain_enforces_nesting_limit() {
        let source = format!("#env{}", ".a".repeat(30_000));
        let spans = highlight_template(&source);
        // Must terminate safely without stack overflow on walk or drop.
        assert!(spans.len() <= 16_384);
        assert!(crate::parse(&source).is_err());
    }

    #[test]
    fn regression_p0_03_depth_limit_recovery_is_linear() {
        let source = format!(
            "#{}{}{}",
            "f(".repeat(21),
            "a".repeat(65_000),
            ")".repeat(21),
        );
        let start = std::time::Instant::now();
        let _ = highlight_template(&source);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "depth-limit recovery took too long: {:?}",
            start.elapsed()
        );
        assert!(crate::parse(&source).is_err());
    }

    #[test]
    fn regression_p1_04_parenthesized_env_and_sym_hover_ignore_comments() {
        let trailing = "#(env.player.name /* note */)";
        let pos = trailing.find("player").unwrap() + 1;
        assert_eq!(
            template_hover_target(trailing, pos),
            Some(TemplateHoverTarget::EnvPath {
                path: "player.name".into(),
                start: trailing.find("env").unwrap(),
                end: trailing.find(" /*").unwrap(),
            })
        );
        // Hovering inside the comment itself returns None.
        let comment_pos = trailing.find("note").unwrap() + 1;
        assert_eq!(template_hover_target(trailing, comment_pos), None);

        let leading = "#(/* note */ env.player.name)";
        let pos2 = leading.find("player").unwrap() + 1;
        assert_eq!(
            template_hover_target(leading, pos2),
            Some(TemplateHoverTarget::EnvPath {
                path: "player.name".into(),
                start: leading.find("env").unwrap(),
                end: leading.len() - 1,
            })
        );

        let sym_commented = "#(/* note */ sym.heart /* end */)";
        let sym_pos = sym_commented.find("heart").unwrap() + 1;
        assert_eq!(
            template_hover_target(sym_commented, sym_pos),
            Some(TemplateHoverTarget::Command {
                name: "sym".into(),
                start: sym_commented.find("sym").unwrap(),
                end: sym_commented.find(" /* end").unwrap(),
            })
        );
    }

    #[test]
    fn regression_p2_01_completion_respects_markup_code_comments_and_escapes() {
        // Ordinary prose after `#b[Hello]` must NOT trigger env completion.
        let prose = "#b[Hello] ordinary env.pl";
        assert_eq!(
            template_cursor_context(prose, prose.len()),
            TemplateCursorContext::None
        );

        // Inside a code comment must NOT trigger command completion.
        let in_comment = "#text(/* #ru";
        assert_eq!(
            template_cursor_context(in_comment, in_comment.len()),
            TemplateCursorContext::None
        );

        // Ordinary markup quotation mark must NOT suppress command completion.
        let quoted_markup = "\"#ru";
        assert_eq!(
            template_cursor_context(quoted_markup, quoted_markup.len()),
            TemplateCursorContext::CommandPrefix {
                replace_start: 2,
                replace_end: 4,
                prefix: "ru".into(),
            }
        );

        // Escaped `\#(env.pl` must NOT trigger env completion.
        let escaped = r"\#(env.pl";
        assert_eq!(
            template_cursor_context(escaped, escaped.len()),
            TemplateCursorContext::None
        );

        // Legitimate code positions still work.
        let in_let = "#let x = env.pl";
        assert_eq!(
            template_cursor_context(in_let, in_let.len()),
            TemplateCursorContext::EnvPath {
                replace_start: "#let x = env.".len(),
                replace_end: in_let.len(),
                qualifier: None,
                prefix: "pl".into(),
            }
        );
    }

    #[test]
    fn regression_p2_02_let_has_hover_and_command_doc() {
        let src = "#let x=1;#x";
        assert!(template_command_doc("let").is_some());
        assert_eq!(
            template_hover_target(src, 2),
            Some(TemplateHoverTarget::Command {
                name: "let".into(),
                start: 0,
                end: 4,
            })
        );
    }

    #[test]
    fn regression_r2_p1_01_mixed_parenthesized_postfix_highlight_is_bounded() {
        let mut expression = "x".to_owned();
        for _ in 0..10 {
            expression = format!("({expression}){}", ".a".repeat(30));
        }
        let source = format!("#{expression}");
        let _ = highlight_template(&source);
        assert!(crate::parse(&source).is_err());
    }

    #[test]
    fn regression_r2_p2_01_non_callable_postfix_positions_are_markup() {
        // Exact reproducer + all non-callable postfix forms matching `syntax.rs` grammar.
        for non_callable in [
            "#1(env.pl",
            "#1.5(env.pl",
            "#1em(env.pl",
            "#-1(env.pl",
            "#true(env.pl",
            "#false(env.pl",
            "#none(env.pl",
            "#auto(env.pl",
            r#"#"hi"(env.pl"#,
            "#(1)(env.pl",
            "#[hi](env.pl",
            "#strong[a](env.pl",
            "#id[k](env.pl",
            r#"#ruby("a")(env.pl"#,
            "#1[env.pl",
            "#let x = 1(env.pl",
        ] {
            assert_eq!(
                template_cursor_context(non_callable, non_callable.len()),
                TemplateCursorContext::None,
                "non-callable postfix should be markup: {non_callable:?}"
            );
        }

        // Callable positions allowed by `syntax.rs` still trigger completion.
        for callable in [
            "#(env.pl",
            "#text(env.pl",
            "#(x).foo(env.pl",
            r#"#ruby("a")[#env.pl"#,
            "#strong[a][#env.pl",
        ] {
            assert_eq!(
                template_cursor_context(callable, callable.len()),
                TemplateCursorContext::EnvPath {
                    replace_start: callable.len() - 2,
                    replace_end: callable.len(),
                    qualifier: None,
                    prefix: "pl".into(),
                },
                "callable position should still complete env path: {callable:?}"
            );
        }
    }
}
