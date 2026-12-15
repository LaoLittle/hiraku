//! Transport-independent syntax highlighting powered directly by `hiraku_script`'s
//! lossless `SyntaxTree` tokens. Shares the exact lexer used by the compiler so
//! highlighting never diverges from language semantics.

use hiraku_script::{
    cst::{SyntaxToken, SyntaxTree},
    lex::{LiteralKind, TokenKind},
    span::Span,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HighlightKind {
    Plain,
    Keyword,
    Type,
    Function,
    Method,
    Variable,
    Property,
    Module,
    String,
    StringInterpolation,
    Number,
    Duration,
    Boolean,
    Comment,
    Operator,
    Punctuation,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightToken {
    pub span: Span,
    pub kind: HighlightKind,
}

const KEYWORDS: &[&str] = &[
    "as", "else", "enum", "extend", "fn", "global", "if", "let", "protocol", "return", "self",
    "struct", "type", "var", "when", "while",
];

const BOOLEANS: &[&str] = &["true", "false", "null"];

const BUILTIN_TYPES: &[&str] = &[
    "Any",
    "Bool",
    "Duration",
    "Float",
    "Fn",
    "Int",
    "List",
    "Map",
    "Module",
    "Never",
    "Optional",
    "Percent",
    "Result",
    "Self",
    "String",
    "Task",
    "TextTemplate",
    "UInt",
    "UiNode",
    "Unit",
];

const DURATION_SUFFIXES: &[&str] = &["ns", "us", "ms", "s", "m", "h", "f"];

/// Highlight a Hiraku Script (`.hks`) source string.
pub fn highlight(source: &str) -> Vec<HighlightToken> {
    highlight_tree(&SyntaxTree::parse(source))
}

/// Highlight an HSON (`.hson`) data file using the literal parser.
pub fn highlight_hson(source: &str) -> Vec<HighlightToken> {
    highlight_tree(&SyntaxTree::parse_literal(source))
}

/// Highlight a pre-parsed [`SyntaxTree`] without re-lexing.
///
/// Returned tokens are sorted by `span.start`, non-overlapping, and guaranteed
/// to lie on valid UTF-8 boundaries within `0..tree.source.len()`.
pub fn highlight_tree(tree: &SyntaxTree) -> Vec<HighlightToken> {
    let source = tree.source.as_ref();
    let non_trivia: Vec<(usize, &SyntaxToken)> = tree
        .tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| !is_trivia(token.kind))
        .collect();

    // Map raw token index -> position in `non_trivia` for fast prev/next lookahead.
    let mut nt_index = vec![None::<usize>; tree.tokens.len()];
    for (pos, (raw_idx, _)) in non_trivia.iter().enumerate() {
        nt_index[*raw_idx] = Some(pos);
    }

    let mut out = Vec::with_capacity(tree.tokens.len());

    for (raw_idx, token) in tree.tokens.iter().enumerate() {
        if token.span.start >= token.span.end || token.span.end > source.len() {
            continue;
        }
        match token.kind {
            TokenKind::Whitespace | TokenKind::NewLine | TokenKind::Eof => continue,
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {
                out.push(HighlightToken {
                    span: token.span,
                    kind: HighlightKind::Comment,
                });
            }
            TokenKind::Literal { kind, suffix_start } => match kind {
                LiteralKind::Str { .. } | LiteralKind::RawStr { .. } => {
                    emit_string_with_interpolations(source, token.span, &mut out);
                }
                LiteralKind::Char { .. } | LiteralKind::Byte { .. } => {
                    out.push(HighlightToken {
                        span: token.span,
                        kind: HighlightKind::String,
                    });
                }
                LiteralKind::Int { .. } | LiteralKind::Float { .. } => {
                    let text = &source[token.span.start..token.span.end];
                    let suffix_off = (suffix_start as usize).min(text.len());
                    let suffix = &text[suffix_off..];
                    let kind = if !suffix.is_empty() && DURATION_SUFFIXES.contains(&suffix) {
                        HighlightKind::Duration
                    } else {
                        HighlightKind::Number
                    };
                    out.push(HighlightToken {
                        span: token.span,
                        kind,
                    });
                }
            },
            TokenKind::Ident => {
                let text = tree.token_text(token);
                let pos = nt_index[raw_idx];
                let prev = pos
                    .and_then(|p| p.checked_sub(1))
                    .map(|p| non_trivia[p].1);
                let prev2 = pos
                    .and_then(|p| p.checked_sub(2))
                    .map(|p| non_trivia[p].1);
                let next = pos
                    .and_then(|p| non_trivia.get(p + 1))
                    .map(|(_, t)| *t);

                let kind = classify_ident(tree, text, prev, prev2, next, pos, &non_trivia);
                out.push(HighlightToken {
                    span: token.span,
                    kind,
                });
            }
            TokenKind::At => {
                out.push(HighlightToken {
                    span: token.span,
                    kind: HighlightKind::Module,
                });
            }
            TokenKind::OpenParen
            | TokenKind::CloseParen
            | TokenKind::OpenBrace
            | TokenKind::CloseBrace
            | TokenKind::OpenBracket
            | TokenKind::CloseBracket
            | TokenKind::Comma
            | TokenKind::Semi
            | TokenKind::Dot => {
                out.push(HighlightToken {
                    span: token.span,
                    kind: HighlightKind::Punctuation,
                });
            }
            TokenKind::Colon
            | TokenKind::Eq
            | TokenKind::Bang
            | TokenKind::Lt
            | TokenKind::Gt
            | TokenKind::Minus
            | TokenKind::Plus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::And
            | TokenKind::Or
            | TokenKind::Caret
            | TokenKind::Tilde
            | TokenKind::Question
            | TokenKind::Pound
            | TokenKind::Dollar => {
                out.push(HighlightToken {
                    span: token.span,
                    kind: HighlightKind::Operator,
                });
            }
            TokenKind::InvalidIdent | TokenKind::UnknownPrefix | TokenKind::Unknown => {
                out.push(HighlightToken {
                    span: token.span,
                    kind: HighlightKind::Error,
                });
            }
        }
    }

    out
}

fn is_trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. }
    )
}

fn is_in_at_module_chain(
    tree: &SyntaxTree,
    non_trivia: &[(usize, &SyntaxToken)],
    pos: usize,
) -> bool {
    let mut i = pos;
    loop {
        if i == 0 {
            return false;
        }
        let prev = non_trivia[i - 1].1;
        if prev.kind == TokenKind::At {
            return true;
        }
        if prev.kind == TokenKind::Dot && i >= 2 && non_trivia[i - 2].1.kind == TokenKind::Ident {
            // Do not cross newlines when tracing `@a.b.c`.
            if tree.source[non_trivia[i - 2].1.span.end..prev.span.start].contains('\n') {
                return false;
            }
            i -= 2;
            continue;
        }
        return false;
    }
}

fn classify_ident(
    tree: &SyntaxTree,
    text: &str,
    prev: Option<&SyntaxToken>,
    prev2: Option<&SyntaxToken>,
    next: Option<&SyntaxToken>,
    pos: Option<usize>,
    non_trivia: &[(usize, &SyntaxToken)],
) -> HighlightKind {
    if let Some(p) = pos
        && is_in_at_module_chain(tree, non_trivia, p)
    {
        if matches!(text, "root" | "super") {
            return HighlightKind::Keyword;
        }
        return HighlightKind::Module;
    }

    // Record / map literal keys: `{ key: value }` or `.{ key: value }`
    if next.is_some_and(|t| t.kind == TokenKind::Colon)
        && prev.is_some_and(|t| matches!(t.kind, TokenKind::OpenBrace | TokenKind::Comma))
    {
        return HighlightKind::Property;
    }

    if KEYWORDS.contains(&text) {
        return HighlightKind::Keyword;
    }
    if BOOLEANS.contains(&text) {
        return HighlightKind::Boolean;
    }

    if let Some(prev_tok) = prev {
        if prev_tok.kind == TokenKind::Ident {
            let prev_text = tree.token_text(prev_tok);
            match prev_text {
                "fn" => return HighlightKind::Function,
                "struct" | "enum" | "type" | "protocol" | "extend" | "as" => {
                    return HighlightKind::Type;
                }
                _ => {}
            }
        }
        if prev_tok.kind == TokenKind::Dot {
            return if next.is_some_and(|t| t.kind == TokenKind::OpenParen) {
                HighlightKind::Method
            } else {
                HighlightKind::Property
            };
        }
        if prev_tok.kind == TokenKind::Colon
            || (prev_tok.kind == TokenKind::Gt
                && prev2.is_some_and(|t| t.kind == TokenKind::Minus))
        {
            return HighlightKind::Type;
        }
    }

    if BUILTIN_TYPES.contains(&text) {
        return HighlightKind::Type;
    }

    if next.is_some_and(|t| t.kind == TokenKind::OpenParen) {
        return HighlightKind::Function;
    }

    if text.chars().next().is_some_and(char::is_uppercase)
        && text.chars().any(char::is_lowercase)
    {
        return HighlightKind::Type;
    }

    HighlightKind::Variable
}

/// Splits a string literal token into `String` segments and `${...}` `StringInterpolation`
/// segments so template interpolations stand out visually in the code editor.
fn emit_string_with_interpolations(
    source: &str,
    span: Span,
    out: &mut Vec<HighlightToken>,
) {
    let slice = &source[span.start..span.end];
    let bytes = slice.as_bytes();
    let mut seg_start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if seg_start < i {
                out.push(HighlightToken {
                    span: Span::new_with_end(span.start + seg_start, span.start + i),
                    kind: HighlightKind::String,
                });
            }
            let interp_start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'\\' if i + 1 < bytes.len() => i += 2,
                    b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            out.push(HighlightToken {
                span: Span::new_with_end(span.start + interp_start, span.start + i),
                kind: HighlightKind::StringInterpolation,
            });
            seg_start = i;
            continue;
        }
        i += 1;
    }

    if seg_start < bytes.len() {
        out.push(HighlightToken {
            span: Span::new_with_end(span.start + seg_start, span.end),
            kind: HighlightKind::String,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_keywords_modules_methods_strings_and_interpolations() {
        let src = "// intro\nlet next = @root.ch01.adv01\nchar(\"hero\").pose(\"smile\").at(0.5, 1.0)\n\"Hello ${name}!\"\nwait(500ms)\n";
        let tokens = highlight(src);
        let find = |needle: &str| {
            let start = src.find(needle).unwrap();
            let end = start + needle.len();
            tokens
                .iter()
                .find(|t| t.span.start == start && t.span.end == end)
                .map(|t| t.kind)
        };

        assert_eq!(find("// intro"), Some(HighlightKind::Comment));
        assert_eq!(find("let"), Some(HighlightKind::Keyword));
        assert_eq!(find("next"), Some(HighlightKind::Variable));
        assert_eq!(find("@"), Some(HighlightKind::Module));
        assert_eq!(find("root"), Some(HighlightKind::Keyword));
        assert_eq!(find("ch01"), Some(HighlightKind::Module));
        assert_eq!(find("adv01"), Some(HighlightKind::Module));
        assert_eq!(find("char"), Some(HighlightKind::Function));
        assert_eq!(find("pose"), Some(HighlightKind::Method));
        assert_eq!(find("0.5"), Some(HighlightKind::Number));
        assert_eq!(find("${name}"), Some(HighlightKind::StringInterpolation));
        assert_eq!(find("500ms"), Some(HighlightKind::Duration));

        // Sorted, non-overlapping, valid UTF-8 boundaries.
        let mut prev_end = 0;
        for t in &tokens {
            assert!(t.span.start >= prev_end);
            assert!(t.span.start < t.span.end);
            assert!(src.is_char_boundary(t.span.start));
            assert!(src.is_char_boundary(t.span.end));
            prev_end = t.span.end;
        }
    }

    #[test]
    fn highlights_hson_keys_and_cjk_strings_safely() {
        let src = ".{ name: \"主角\", width: 1920, enabled: true }\n";
        let tokens = highlight_hson(src);
        assert!(tokens.iter().any(|t| {
            &src[t.span.start..t.span.end] == "name" && t.kind == HighlightKind::Property
        }));
        assert!(tokens.iter().any(|t| {
            &src[t.span.start..t.span.end] == "\"主角\"" && t.kind == HighlightKind::String
        }));
        assert!(tokens.iter().any(|t| {
            &src[t.span.start..t.span.end] == "1920" && t.kind == HighlightKind::Number
        }));
        assert!(tokens.iter().any(|t| {
            &src[t.span.start..t.span.end] == "true" && t.kind == HighlightKind::Boolean
        }));
    }
}
