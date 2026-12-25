//! Pure, LSP-independent editor analysis for Hiraku's Typst-based `TextTemplate` markup.
//!
//! Provides syntax highlighting spans, built-in command metadata, cursor completion context,
//! and hover target extraction directly from `typst-syntax` and [`crate::library`].

use typst_syntax::{SyntaxKind, SyntaxNode};

use crate::library;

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
    /// Structural markup delimiter (`*`, `_`, `[`, `]`, `(`, `)`, `,`, `;`).
    MarkupDelimiter,
    /// Backslash escape sequence (`\#`, `\*`, `\_`, `\\`, etc.).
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
        doc: "Renders `body` with bold font weight (equivalent to `*body*`).",
    },
    TemplateCommandDoc {
        name: "emph",
        signature: "#emph[body]",
        insert_text: "emph[]",
        detail: "Italic emphasis",
        doc: "Renders `body` in italic style (equivalent to `_body_`).",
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
    let root = typst_syntax::parse(source);
    let mut out = Vec::new();
    walk_markup(&root, 0, source, &mut out);
    normalize_spans(&mut out, source.len());
    out
}

/// Determines the template completion context at `byte_offset` inside a decoded `TextTemplate`.
pub fn template_cursor_context(source: &str, byte_offset: usize) -> TemplateCursorContext {
    if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
        return TemplateCursorContext::None;
    }

    // 1. Check `#family("...")` argument first so typing inside quotes suggests fonts.
    if let Some(ctx) = detect_family_arg_context(source, byte_offset) {
        return ctx;
    }

    // 2. Check `#env.` / `#(env.` / `env.` path completion.
    if let Some(ctx) = detect_env_path_context(source, byte_offset) {
        return ctx;
    }

    // 3. Check `#` or `#prefix` command completion (skipping escaped `\#`).
    if let Some(ctx) = detect_command_prefix_context(source, byte_offset) {
        return ctx;
    }

    TemplateCursorContext::None
}

/// Finds the hoverable command or `#env.path` reference covering `byte_offset`.
pub fn template_hover_target(source: &str, byte_offset: usize) -> Option<TemplateHoverTarget> {
    if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
        return None;
    }
    let spans = highlight_template(source);
    let span = spans
        .iter()
        .find(|s| byte_offset >= s.start && byte_offset < s.end)
        .or_else(|| {
            spans
                .iter()
                .find(|s| byte_offset > 0 && byte_offset == s.end && s.start < s.end)
        })?;
    let text = source.get(span.start..span.end)?;
    match span.kind {
        TemplateHighlightKind::IdTag => Some(TemplateHoverTarget::Command {
            name: "id".to_string(),
            start: span.start,
            end: span.end,
        }),
        TemplateHighlightKind::Command => {
            let inner = text
                .strip_prefix("#(")
                .and_then(|s| s.strip_suffix(')'))
                .or_else(|| text.strip_prefix('#'))
                .unwrap_or(text)
                .trim();
            let name = if inner == "sym" || inner.starts_with("sym.") {
                "sym"
            } else {
                inner
            };
            if template_command_doc(name).is_some() {
                Some(TemplateHoverTarget::Command {
                    name: name.to_string(),
                    start: span.start,
                    end: span.end,
                })
            } else {
                None
            }
        }
        TemplateHighlightKind::EnvRef => {
            let path = extract_env_path_from_slice(text)?;
            Some(TemplateHoverTarget::EnvPath {
                path,
                start: span.start,
                end: span.end,
            })
        }
        _ => None,
    }
}

fn walk_markup(
    node: &SyntaxNode,
    base: usize,
    source: &str,
    out: &mut Vec<TemplateHighlightSpan>,
) {
    let children: Vec<&SyntaxNode> = node.children().collect();
    let mut offsets = Vec::with_capacity(children.len());
    let mut cursor = base;
    for child in &children {
        offsets.push(cursor);
        cursor += child.len();
    }

    let mut i = 0;
    while i < children.len() {
        let child = children[i];
        let start = offsets[i];
        let end = start + child.len();
        match child.kind() {
            SyntaxKind::Escape => {
                out.push(TemplateHighlightSpan {
                    start,
                    end,
                    kind: TemplateHighlightKind::Escape,
                });
            }
            SyntaxKind::Strong | SyntaxKind::Emph | SyntaxKind::Raw => {
                walk_delimited_markup(child, start, source, out);
            }
            SyntaxKind::Hash => {
                if let Some(next) = children.get(i + 1) {
                    let next_start = offsets[i + 1];
                    let next_end = next_start + next.len();
                    if handle_hash_expr(start, next, next_start, next_end, source, out) {
                        i += 2;
                        continue;
                    }
                }
                // Bare trailing `#` while user is mid-typing a command.
                out.push(TemplateHighlightSpan {
                    start,
                    end,
                    kind: TemplateHighlightKind::Command,
                });
            }
            SyntaxKind::Markup | SyntaxKind::ContentBlock => {
                walk_delimited_or_markup(child, start, source, out);
            }
            _ => {
                if child.children().next().is_some() {
                    walk_markup(child, start, source, out);
                }
            }
        }
        i += 1;
    }
}

fn walk_delimited_markup(
    node: &SyntaxNode,
    base: usize,
    source: &str,
    out: &mut Vec<TemplateHighlightSpan>,
) {
    let mut offset = base;
    for child in node.children() {
        let start = offset;
        let end = start + child.len();
        match child.kind() {
            SyntaxKind::Star | SyntaxKind::Underscore | SyntaxKind::RawDelim => {
                out.push(TemplateHighlightSpan {
                    start,
                    end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
            }
            _ => walk_markup(child, start, source, out),
        }
        offset = end;
    }
}

fn walk_delimited_or_markup(
    node: &SyntaxNode,
    base: usize,
    source: &str,
    out: &mut Vec<TemplateHighlightSpan>,
) {
    let mut offset = base;
    for child in node.children() {
        let start = offset;
        let end = start + child.len();
        match child.kind() {
            SyntaxKind::LeftBracket | SyntaxKind::RightBracket => {
                out.push(TemplateHighlightSpan {
                    start,
                    end,
                    kind: TemplateHighlightKind::MarkupDelimiter,
                });
            }
            _ => walk_markup(child, start, source, out),
        }
        offset = end;
    }
}

fn handle_hash_expr(
    hash_start: usize,
    expr: &SyntaxNode,
    expr_start: usize,
    expr_end: usize,
    source: &str,
    out: &mut Vec<TemplateHighlightSpan>,
) -> bool {
    match expr.kind() {
        SyntaxKind::Ident => {
            let name = &source[expr_start..expr_end];
            if name == "env" {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: expr_end,
                    kind: TemplateHighlightKind::EnvRef,
                });
                return true;
            }
            if library::is_func(name) || name == "br" || name == "sym" {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: expr_end,
                    kind: TemplateHighlightKind::Command,
                });
                return true;
            }
            false
        }
        SyntaxKind::FieldAccess => {
            if is_env_field_chain(expr, expr_start, source) {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: expr_end,
                    kind: TemplateHighlightKind::EnvRef,
                });
                return true;
            }
            if is_sym_field_chain(expr, expr_start, source) {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: expr_end,
                    kind: TemplateHighlightKind::Command,
                });
                return true;
            }
            false
        }
        SyntaxKind::Parenthesized => {
            if contains_env_field_chain(expr, expr_start, source) {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: expr_end,
                    kind: TemplateHighlightKind::EnvRef,
                });
                return true;
            }
            if contains_sym_field_chain(expr, expr_start, source) {
                out.push(TemplateHighlightSpan {
                    start: hash_start,
                    end: expr_end,
                    kind: TemplateHighlightKind::Command,
                });
                return true;
            }
            out.push(TemplateHighlightSpan {
                start: hash_start,
                end: hash_start + 1,
                kind: TemplateHighlightKind::MarkupDelimiter,
            });
            walk_code(expr, expr_start, source, out);
            true
        }
        SyntaxKind::FuncCall => {
            let Some(callee) = expr.children().next() else {
                return false;
            };
            if callee.kind() == SyntaxKind::Ident {
                let callee_end = expr_start + callee.len();
                let name = &source[expr_start..callee_end];
                if name == "id" {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: expr_end,
                        kind: TemplateHighlightKind::IdTag,
                    });
                    return true;
                }
                if library::is_func(name) {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: callee_end,
                        kind: TemplateHighlightKind::Command,
                    });
                } else {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: hash_start + 1,
                        kind: TemplateHighlightKind::MarkupDelimiter,
                    });
                }
                let mut offset = expr_start;
                for (idx, child) in expr.children().enumerate() {
                    let c_start = offset;
                    let c_end = c_start + child.len();
                    if idx > 0 {
                        walk_code(child, c_start, source, out);
                    }
                    offset = c_end;
                }
                return true;
            }
            false
        }
        SyntaxKind::LetBinding => {
            let mut offset = expr_start;
            for child in expr.children() {
                let c_start = offset;
                let c_end = c_start + child.len();
                if child.kind() == SyntaxKind::Let {
                    out.push(TemplateHighlightSpan {
                        start: hash_start,
                        end: c_end,
                        kind: TemplateHighlightKind::Command,
                    });
                } else {
                    walk_code(child, c_start, source, out);
                }
                offset = c_end;
            }
            true
        }
        _ => false,
    }
}

fn walk_code(
    node: &SyntaxNode,
    base: usize,
    source: &str,
    out: &mut Vec<TemplateHighlightSpan>,
) {
    match node.kind() {
        SyntaxKind::ContentBlock => {
            walk_delimited_or_markup(node, base, source, out);
            return;
        }
        SyntaxKind::FieldAccess if is_env_field_chain(node, base, source) => {
            out.push(TemplateHighlightSpan {
                start: base,
                end: base + node.len(),
                kind: TemplateHighlightKind::EnvRef,
            });
            return;
        }
        SyntaxKind::FieldAccess if is_sym_field_chain(node, base, source) => {
            out.push(TemplateHighlightSpan {
                start: base,
                end: base + node.len(),
                kind: TemplateHighlightKind::Command,
            });
            return;
        }
        SyntaxKind::FuncCall => {
            let mut offset = base;
            for (idx, child) in node.children().enumerate() {
                let c_start = offset;
                let c_end = c_start + child.len();
                if idx == 0 && child.kind() == SyntaxKind::Ident {
                    let name = &source[c_start..c_end];
                    if library::is_func(name) {
                        out.push(TemplateHighlightSpan {
                            start: c_start,
                            end: c_end,
                            kind: TemplateHighlightKind::Command,
                        });
                    }
                } else {
                    walk_code(child, c_start, source, out);
                }
                offset = c_end;
            }
            return;
        }
        SyntaxKind::Str => {
            out.push(TemplateHighlightSpan {
                start: base,
                end: base + node.len(),
                kind: TemplateHighlightKind::ArgString,
            });
            return;
        }
        SyntaxKind::Int | SyntaxKind::Float | SyntaxKind::Numeric => {
            out.push(TemplateHighlightSpan {
                start: base,
                end: base + node.len(),
                kind: TemplateHighlightKind::ArgNumber,
            });
            return;
        }
        SyntaxKind::LeftParen
        | SyntaxKind::RightParen
        | SyntaxKind::LeftBracket
        | SyntaxKind::RightBracket
        | SyntaxKind::Comma
        | SyntaxKind::Colon
        | SyntaxKind::Semicolon => {
            out.push(TemplateHighlightSpan {
                start: base,
                end: base + node.len(),
                kind: TemplateHighlightKind::MarkupDelimiter,
            });
            return;
        }
        _ => {}
    }

    let mut offset = base;
    for child in node.children() {
        let start = offset;
        let end = start + child.len();
        walk_code(child, start, source, out);
        offset = end;
    }
}

fn is_env_field_chain(node: &SyntaxNode, base: usize, source: &str) -> bool {
    is_rooted_field_chain(node, base, source, "env")
}

fn is_sym_field_chain(node: &SyntaxNode, base: usize, source: &str) -> bool {
    is_rooted_field_chain(node, base, source, "sym")
}

fn is_rooted_field_chain(node: &SyntaxNode, base: usize, source: &str, root: &str) -> bool {
    match node.kind() {
        SyntaxKind::Ident => &source[base..base + node.len()] == root,
        SyntaxKind::FieldAccess => node
            .children()
            .next()
            .is_some_and(|first| is_rooted_field_chain(first, base, source, root)),
        _ => false,
    }
}

fn contains_env_field_chain(paren: &SyntaxNode, base: usize, source: &str) -> bool {
    contains_rooted_field_chain(paren, base, source, "env")
}

fn contains_sym_field_chain(paren: &SyntaxNode, base: usize, source: &str) -> bool {
    contains_rooted_field_chain(paren, base, source, "sym")
}

fn contains_rooted_field_chain(
    paren: &SyntaxNode,
    base: usize,
    source: &str,
    root: &str,
) -> bool {
    let mut found = false;
    let mut offset = base;
    for child in paren.children() {
        let start = offset;
        let end = start + child.len();
        match child.kind() {
            SyntaxKind::LeftParen | SyntaxKind::RightParen | SyntaxKind::Space => {}
            SyntaxKind::FieldAccess if is_rooted_field_chain(child, start, source, root) => {
                found = true
            }
            SyntaxKind::Ident if &source[start..end] == root => found = true,
            _ => return false,
        }
        offset = end;
    }
    found
}

fn extract_env_path_from_slice(text: &str) -> Option<String> {
    let inner = text
        .strip_prefix("#(")
        .and_then(|s| s.strip_suffix(')'))
        .or_else(|| text.strip_prefix('#'))
        .unwrap_or(text)
        .trim();
    let path = inner.strip_prefix("env.")?;
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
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

fn is_escaped_at(source: &str, idx: usize) -> bool {
    let bytes = source.as_bytes();
    let mut backslashes = 0usize;
    let mut pos = idx;
    while pos > 0 && bytes[pos - 1] == b'\\' {
        backslashes += 1;
        pos -= 1;
    }
    backslashes % 2 == 1
}

fn detect_family_arg_context(source: &str, cursor: usize) -> Option<TemplateCursorContext> {
    let before = &source[..cursor];
    // Support both `#family("...")` and `#text(..., font: "...")`
    if let Some(ctx) = detect_quoted_arg_after(source, before, cursor, "#family(") {
        return Some(ctx);
    }
    if let Some(call_pos) = before.rfind("#text(")
        && !is_escaped_at(source, call_pos)
    {
        let after_text = &before[call_pos + "#text(".len()..];
        if !after_text.contains(')')
            && let Some(font_rel) = after_text.rfind("font:")
        {
            let prefix_end = call_pos + "#text(".len() + font_rel + "font:".len();
            let after_font = &before[prefix_end..];
            let trimmed = after_font.trim_start();
            let quote_rel = after_font.len() - trimmed.len();
            if trimmed.starts_with('"') {
                let arg_start = prefix_end + quote_rel + 1;
                if arg_start <= cursor && !source[arg_start..cursor].contains('"') {
                    let replace_end = source[cursor..]
                        .find(['"', ')', '\n'])
                        .map_or(cursor, |rel| cursor + rel);
                    return Some(TemplateCursorContext::FamilyArg {
                        replace_start: arg_start,
                        replace_end,
                        prefix: source[arg_start..cursor].to_string(),
                    });
                }
            }
        }
    }
    None
}

fn detect_quoted_arg_after(
    source: &str,
    before: &str,
    cursor: usize,
    needle: &str,
) -> Option<TemplateCursorContext> {
    let call_pos = before.rfind(needle)?;
    if is_escaped_at(source, call_pos) {
        return None;
    }
    let after_open = &before[call_pos + needle.len()..];
    if after_open.contains(')') {
        return None;
    }
    let trimmed = after_open.trim_start();
    let quote_rel = after_open.len() - trimmed.len();
    if !trimmed.starts_with('"') {
        return None;
    }
    let arg_start = call_pos + needle.len() + quote_rel + 1;
    if arg_start > cursor {
        return None;
    }
    let inside = &source[arg_start..cursor];
    if inside.contains('"') {
        return None;
    }
    let replace_end = source[cursor..]
        .find(['"', ')', '\n'])
        .map_or(cursor, |rel| cursor + rel);
    Some(TemplateCursorContext::FamilyArg {
        replace_start: arg_start,
        replace_end,
        prefix: inside.to_string(),
    })
}

fn detect_env_path_context(source: &str, cursor: usize) -> Option<TemplateCursorContext> {
    let before = &source[..cursor];
    // Walk backwards over `[A-Za-z0-9_.]` forming a dotted path.
    let path_start = before
        .char_indices()
        .rev()
        .find(|&(_, ch)| !(is_ident_char(ch) || ch == '.'))
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let chain = &before[path_start..];
    let after_env = chain.strip_prefix("env.")?;

    // Must be introduced by `#env.`, `#(env.`, or inside Typst code expression (`#ruby(env.`).
    let prefix_before = &before[..path_start];
    let valid_intro = if let Some(rest) = prefix_before.strip_suffix('#') {
        !is_escaped_at(source, rest.len())
    } else if let Some(rest) = prefix_before.trim_end().strip_suffix('(') {
        rest.ends_with('#') && !is_escaped_at(source, rest.len() - 1)
            || rest.contains('#')
    } else {
        // Inside code args like `#ruby(a, env.` or `#let x = env.`
        prefix_before
            .chars()
            .next_back()
            .is_some_and(|ch| matches!(ch, ' ' | '\t' | ',' | '=' | '('))
            && prefix_before.contains('#')
    };
    if !valid_intro {
        return None;
    }

    // Split `after_env` at the last `.` into qualifier + current segment prefix.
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

fn detect_command_prefix_context(source: &str, cursor: usize) -> Option<TemplateCursorContext> {
    let before = &source[..cursor];
    let ident_start = before
        .char_indices()
        .rev()
        .find(|&(_, ch)| !is_ident_char(ch))
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    if ident_start == 0 || !before[..ident_start].ends_with('#') {
        return None;
    }
    let hash_pos = ident_start - 1;
    if is_escaped_at(source, hash_pos) {
        return None;
    }
    // Reject hex colors inside quotes like `#color("#ff` where `#` is right after `"`.
    if hash_pos > 0 && before.as_bytes()[hash_pos - 1] == b'"' {
        return None;
    }
    let prefix = &source[ident_start..cursor];
    let replace_end = cursor
        + source[cursor..]
            .find(|ch: char| !is_ident_char(ch))
            .unwrap_or(source.len() - cursor);
    Some(TemplateCursorContext::CommandPrefix {
        replace_start: ident_start,
        replace_end,
        prefix: prefix.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_id_env_commands_markup_and_escapes() {
        let src = r##"#id[ch01.01]你好 *#ruby("アリス")[Alice]* 和 #(env.player.name) \#br _斜体_"##;
        let spans = highlight_template(src);
        let slice = |s: &TemplateHighlightSpan| &src[s.start..s.end];

        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::IdTag && slice(s) == "#id[ch01.01]"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::Command && slice(s) == "#ruby"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::ArgString && slice(s) == "\"アリス\""));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::EnvRef && slice(s) == "#(env.player.name)"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::Escape && slice(s) == "\\#"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::MarkupDelimiter && slice(s) == "*"));
        assert!(spans.iter().any(|s| s.kind == TemplateHighlightKind::MarkupDelimiter && slice(s) == "_"));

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
            .chain(["env", "br", "sym"].iter())
        {
            assert!(
                template_command_doc(name).is_some(),
                "missing template_command_doc for {name}"
            );
        }
    }

    #[test]
    fn highlights_and_hovers_new_stdlib_commands_sym_and_named_args() {
        let src = r##"#sym.dash.em #color(rgb("#ff0000"))[HP] #text(size: 1.25em, font: "Noto")[Hi] `*raw*`"##;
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
                .any(|s| s.kind == TemplateHighlightKind::MarkupDelimiter && slice(s) == "`")
        );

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
    }
}
