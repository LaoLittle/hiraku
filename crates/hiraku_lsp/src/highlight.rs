//! Transport-independent syntax highlighting powered directly by `hiraku_script`'s
//! lossless `SyntaxTree` tokens. Shares the exact lexer used by the compiler so
//! highlighting never diverges from language semantics.

use std::ops::Range;

use hiraku_script::{
    cst::{SyntaxToken, SyntaxTree},
    lex::{self, LiteralKind, TokenKind},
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
    "as", "break", "continue", "else", "enum", "extend", "fn", "global", "if", "is", "let",
    "protocol", "return", "self", "struct", "type", "var", "when", "while",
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

const DURATION_SUFFIXES: &[&str] = &["ms", "s"];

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
    highlight_slice_tokens(tree.source.as_ref(), &tree.tokens)
}

/// Fast, lexer-only syntax highlighting restricted to `byte_range` (e.g. visible viewport lines).
///
/// Avoids running the full AST parser or allocating tokens outside the requested range,
/// while still accurately tracking multi-line `/* ... */` block comment state before `byte_range`.
/// Returned tokens have absolute byte spans inside `0..source.len()` and cover at least `byte_range`.
pub fn highlight_range(source: &str, byte_range: Range<usize>) -> Vec<HighlightToken> {
    if source.is_empty() || byte_range.start >= source.len() || byte_range.start >= byte_range.end {
        return Vec::new();
    }
    let req_start = clamp_floor_char_boundary(source, byte_range.start);
    let req_end = clamp_ceil_char_boundary(source, byte_range.end.min(source.len()));

    // Expand to full enclosing lines (+1 line before/after) so lookbehind/lookahead
    // classification (`@a.b`, `fn foo`, `.method(`) matches full-file highlighting.
    let mut win_start = line_start_at(source, req_start);
    if win_start > 0 {
        win_start = line_start_at(source, win_start - 1);
    }
    let mut win_end = line_end_at(source, req_end);
    if win_end < source.len() {
        win_end = line_end_at(source, (win_end + 1).min(source.len()));
    }

    let mut out = Vec::new();
    let mut lex_start = win_start;

    // Fast-path block comment nesting check before `win_start`.
    let depth = block_comment_depth_before(source, win_start);
    if depth > 0 {
        let close_pos = find_block_comment_close(source, win_start, win_end, depth);
        if close_pos > win_start {
            out.push(HighlightToken {
                span: Span::new_with_end(win_start, close_pos),
                kind: HighlightKind::Comment,
            });
        }
        if close_pos >= win_end {
            return out;
        }
        lex_start = close_pos;
    }

    let slice = &source[lex_start..win_end];
    let mut tokens = Vec::with_capacity(slice.len() / 4 + 8);
    let mut offset = lex_start;
    for raw in lex::tokenize(slice) {
        let span = Span::new(offset, raw.len);
        offset = span.end;
        tokens.push(SyntaxToken {
            kind: raw.kind,
            span,
        });
    }

    let slice_highlights = highlight_slice_tokens(source, &tokens);
    out.extend(slice_highlights);
    out
}

fn clamp_floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn clamp_ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn line_start_at(s: &str, pos: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = pos.min(bytes.len());
    while i > 0 {
        if bytes[i - 1] == b'\n' {
            return i;
        }
        i -= 1;
    }
    0
}

fn line_end_at(s: &str, pos: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = pos.min(bytes.len());
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// Computes `/* ... */` block-comment nesting depth at `pos` without full tokenization.
/// Skips line comments and string literals accurately; fast-exits when no `/*` precedes `pos`.
fn block_comment_depth_before(source: &str, pos: usize) -> usize {
    let prefix = &source.as_bytes()[..pos.min(source.len())];
    if !prefix.windows(2).any(|w| w == b"/*") {
        return 0;
    }
    let mut depth = 0usize;
    let mut i = 0usize;
    let len = prefix.len();
    while i < len {
        let b = prefix[i];
        if depth > 0 {
            if b == b'/' && i + 1 < len && prefix[i + 1] == b'*' {
                depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < len && prefix[i + 1] == b'/' {
                depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len {
            if prefix[i + 1] == b'/' {
                i += 2;
                while i < len && prefix[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if prefix[i + 1] == b'*' {
                depth = 1;
                i += 2;
                continue;
            }
        }
        if b == b'"' {
            i += 1;
            while i < len {
                if prefix[i] == b'\\' {
                    i += 2;
                } else if prefix[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        i += 1;
    }
    depth
}

fn find_block_comment_close(source: &str, start: usize, limit: usize, mut depth: usize) -> usize {
    let bytes = source.as_bytes();
    let end = limit.min(bytes.len());
    let mut i = start;
    while i + 1 < end && depth > 0 {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    end
}

fn highlight_slice_tokens(source: &str, tokens: &[SyntaxToken]) -> Vec<HighlightToken> {
    let mut out = Vec::with_capacity(tokens.len() / 2 + 8);
    highlight_slice_tokens_with_depth(source, tokens, &mut out, 0);
    out
}

fn highlight_slice_tokens_with_depth(
    source: &str,
    tokens: &[SyntaxToken],
    out: &mut Vec<HighlightToken>,
    depth: u8,
) {
    // Collect non-trivia tokens once for O(1) lookbehind / lookahead without an `Option` map.
    let mut non_trivia: Vec<&SyntaxToken> = Vec::with_capacity(tokens.len() / 2 + 4);
    for token in tokens {
        if !is_trivia(token.kind) {
            non_trivia.push(token);
        }
    }

    let mut nt_pos = 0usize;

    for token in tokens {
        let trivia_tok = is_trivia(token.kind);
        let cur_nt_pos = if trivia_tok {
            None
        } else {
            let p = nt_pos;
            nt_pos += 1;
            Some(p)
        };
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
                    emit_string_with_interpolations_depth(source, token.span, out, depth);
                }
                LiteralKind::FormatStr { .. } | LiteralKind::RawFormatStr { .. } => {
                    emit_format_string_depth(source, token.span, out, depth);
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
                let text = &source[token.span.start..token.span.end];
                let prev = cur_nt_pos
                    .and_then(|p| p.checked_sub(1))
                    .map(|p| non_trivia[p]);
                let prev2 = cur_nt_pos
                    .and_then(|p| p.checked_sub(2))
                    .map(|p| non_trivia[p]);
                let next = cur_nt_pos
                    .and_then(|p| non_trivia.get(p + 1))
                    .copied();

                let kind = classify_ident(source, text, prev, prev2, next, cur_nt_pos, &non_trivia);
                out.push(HighlightToken {
                    span: token.span,
                    kind,
                });
            }
            TokenKind::At => {
                let kind = if cur_nt_pos.is_some_and(|p| is_attribute_start(&non_trivia, p)) {
                    HighlightKind::Keyword
                } else {
                    HighlightKind::Module
                };
                out.push(HighlightToken {
                    span: token.span,
                    kind,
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
            TokenKind::Colon => {
                let kind = if cur_nt_pos
                    .and_then(|p| p.checked_sub(1))
                    .is_some_and(|p| is_attribute_start(&non_trivia, p))
                {
                    HighlightKind::Keyword
                } else {
                    HighlightKind::Operator
                };
                out.push(HighlightToken {
                    span: token.span,
                    kind,
                });
            }
            TokenKind::Eq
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

fn is_attribute_start(non_trivia: &[&SyntaxToken], at_pos: usize) -> bool {
    let Some(at) = non_trivia.get(at_pos) else {
        return false;
    };
    let Some(colon) = non_trivia.get(at_pos + 1) else {
        return false;
    };
    let Some(ident) = non_trivia.get(at_pos + 2) else {
        return false;
    };
    at.kind == TokenKind::At
        && colon.kind == TokenKind::Colon
        && ident.kind == TokenKind::Ident
        && at.span.end == colon.span.start
        && colon.span.end == ident.span.start
}

fn is_in_at_module_chain(
    source: &str,
    non_trivia: &[&SyntaxToken],
    pos: usize,
) -> bool {
    let mut i = pos;
    loop {
        if i == 0 {
            return false;
        }
        let prev = non_trivia[i - 1];
        if prev.kind == TokenKind::At {
            return true;
        }
        if prev.kind == TokenKind::Dot && i >= 2 && non_trivia[i - 2].kind == TokenKind::Ident {
            // Do not cross newlines when tracing `@a.b.c`.
            if source[non_trivia[i - 2].span.end..prev.span.start].contains('\n') {
                return false;
            }
            i -= 2;
            continue;
        }
        return false;
    }
}

/// Returns true if `non_trivia[pos]` is immediately followed by `(` or generic type
/// arguments `<...>` followed by `(` on the same line.
fn is_call_after_ident(source: &str, non_trivia: &[&SyntaxToken], pos: usize) -> bool {
    let Some(next) = non_trivia.get(pos + 1) else {
        return false;
    };
    if next.kind == TokenKind::OpenParen {
        return true;
    }
    if next.kind != TokenKind::Lt {
        return false;
    }
    let mut depth = 0usize;
    let mut i = pos + 1;
    while i < non_trivia.len() {
        if i > pos + 1 && source[non_trivia[i - 1].span.end..non_trivia[i].span.start].contains('\n') {
            return false;
        }
        match non_trivia[i].kind {
            TokenKind::Lt => depth += 1,
            TokenKind::Gt => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return non_trivia
                        .get(i + 1)
                        .is_some_and(|t| t.kind == TokenKind::OpenParen);
                }
            }
            TokenKind::Semi | TokenKind::OpenBrace | TokenKind::CloseBrace => return false,
            _ => {}
        }
        i += 1;
    }
    false
}

fn classify_ident(
    source: &str,
    text: &str,
    prev: Option<&SyntaxToken>,
    prev2: Option<&SyntaxToken>,
    next: Option<&SyntaxToken>,
    pos: Option<usize>,
    non_trivia: &[&SyntaxToken],
) -> HighlightKind {
    if pos
        .and_then(|p| p.checked_sub(2))
        .is_some_and(|p| is_attribute_start(non_trivia, p))
    {
        return HighlightKind::Keyword;
    }

    if let Some(p) = pos
        && is_in_at_module_chain(source, non_trivia, p)
    {
        if prev.is_some_and(|t| t.kind == TokenKind::Dot)
            && is_call_after_ident(source, non_trivia, p)
        {
            return HighlightKind::Function;
        }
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

    if !prev.is_some_and(|t| t.kind == TokenKind::Dot) {
        if KEYWORDS.contains(&text) {
            return HighlightKind::Keyword;
        }
        if BOOLEANS.contains(&text) {
            return HighlightKind::Boolean;
        }
    }

    if let Some(prev_tok) = prev {
        if prev_tok.kind == TokenKind::Ident && !prev2.is_some_and(|t| t.kind == TokenKind::Dot) {
            let prev_text = &source[prev_tok.span.start..prev_tok.span.end];
            match prev_text {
                "fn" => return HighlightKind::Function,
                "struct" | "enum" | "type" | "protocol" | "extend" | "as" | "is" => {
                    return HighlightKind::Type;
                }
                _ => {}
            }
        }
        if prev_tok.kind == TokenKind::Dot {
            let is_call = pos.map_or_else(
                || next.is_some_and(|t| t.kind == TokenKind::OpenParen),
                |p| is_call_after_ident(source, non_trivia, p),
            );
            let is_same_line_call = is_call
                && next.is_some_and(|n| {
                    let cur_end = pos
                        .and_then(|p| non_trivia.get(p))
                        .map_or(prev_tok.span.end, |t| t.span.end);
                    !source[cur_end..n.span.start].contains('\n')
                });
            if !is_same_line_call
                && prev2.is_some_and(|t| {
                    t.kind == TokenKind::Ident && &source[t.span.start..t.span.end] == "Self"
                })
            {
                return HighlightKind::Type;
            }
            return if is_call {
                HighlightKind::Method
            } else {
                HighlightKind::Property
            };
        }
        if prev_tok.kind == TokenKind::Colon
            || (prev_tok.kind == TokenKind::Gt
                && prev2.is_some_and(|t| t.kind == TokenKind::Minus)
                && pos.is_none_or(|p| is_return_type_arrow(source, non_trivia, p)))
        {
            return HighlightKind::Type;
        }
        if pos.is_some_and(|p| is_in_is_or_as_type_expr(source, non_trivia, p)) {
            return HighlightKind::Type;
        }
    }

    if BUILTIN_TYPES.contains(&text) {
        return HighlightKind::Type;
    }

    if pos.map_or_else(
        || next.is_some_and(|t| t.kind == TokenKind::OpenParen),
        |p| is_call_after_ident(source, non_trivia, p),
    ) {
        return HighlightKind::Function;
    }

    if text.chars().next().is_some_and(char::is_uppercase)
        && text.chars().any(char::is_lowercase)
    {
        return HighlightKind::Type;
    }

    HighlightKind::Variable
}

/// Distinguishes `fn f(...) -> RetType` / `(A) -> RetType` return-type arrows from
/// `when` arm arrows (`is Type -> expr`, `else -> expr`, `.variant(x) -> expr`) and
/// lambda arrows (`{ x -> expr }`).
fn is_return_type_arrow(source: &str, non_trivia: &[&SyntaxToken], ident_pos: usize) -> bool {
    if ident_pos < 3 || non_trivia[ident_pos - 3].kind != TokenKind::CloseParen {
        return false;
    }
    let mut depth = 1usize;
    let mut i = ident_pos - 3;
    while i > 0 && depth > 0 {
        i -= 1;
        match non_trivia[i].kind {
            TokenKind::CloseParen => depth += 1,
            TokenKind::OpenParen => depth -= 1,
            _ => {}
        }
    }
    if depth != 0 {
        return false;
    }
    if i >= 1 && non_trivia[i - 1].kind == TokenKind::Ident {
        let before_paren = &source[non_trivia[i - 1].span.start..non_trivia[i - 1].span.end];
        // Enum variant pattern `.some(x) -> expr`
        if i >= 2 && non_trivia[i - 2].kind == TokenKind::Dot {
            return false;
        }
        // Parenthesized `when` type arm `is (A | B) -> expr`
        if before_paren == "is"
            && i >= 2
            && matches!(
                non_trivia[i - 2].kind,
                TokenKind::OpenBrace | TokenKind::Comma
            )
        {
            return false;
        }
    }
    true
}

/// Returns `true` when `non_trivia[pos]` lies inside a type expression following `is`, `!is`,
/// `as`, `as?`, or `as!` on the same line (e.g. `x is Box<dto>`, `x is (Foo | dto)`, `x as? dto`).
fn is_in_is_or_as_type_expr(source: &str, non_trivia: &[&SyntaxToken], pos: usize) -> bool {
    let mut i = pos;
    let mut angle = 0usize;
    while i > 0 {
        if source[non_trivia[i - 1].span.end..non_trivia[i].span.start].contains('\n') {
            return false;
        }
        i -= 1;
        let tok = non_trivia[i];
        match tok.kind {
            TokenKind::Ident => {
                let word = &source[tok.span.start..tok.span.end];
                let after_dot = i > 0 && non_trivia[i - 1].kind == TokenKind::Dot;
                if matches!(word, "is" | "as") && !after_dot {
                    return true;
                }
                if i + 1 == pos || KEYWORDS.contains(&word) || BOOLEANS.contains(&word) {
                    return false;
                }
            }
            TokenKind::Bang => {
                return i > 0
                    && non_trivia[i - 1].kind == TokenKind::Ident
                    && &source[non_trivia[i - 1].span.start..non_trivia[i - 1].span.end] == "as"
                    && !(i >= 2 && non_trivia[i - 2].kind == TokenKind::Dot);
            }
            TokenKind::Question => {
                if i > 0
                    && non_trivia[i - 1].kind == TokenKind::Ident
                    && &source[non_trivia[i - 1].span.start..non_trivia[i - 1].span.end] == "as"
                    && !(i >= 2 && non_trivia[i - 2].kind == TokenKind::Dot)
                {
                    return true;
                }
            }
            TokenKind::Or => {
                let prev_adj_or = i > 0
                    && non_trivia[i - 1].kind == TokenKind::Or
                    && non_trivia[i - 1].span.end == tok.span.start;
                let next_adj_or = i + 1 < non_trivia.len()
                    && non_trivia[i + 1].kind == TokenKind::Or
                    && tok.span.end == non_trivia[i + 1].span.start;
                if prev_adj_or || next_adj_or {
                    return false;
                }
            }
            TokenKind::Gt => {
                if i > 0 && non_trivia[i - 1].kind == TokenKind::Minus {
                    return false;
                }
                angle += 1;
            }
            TokenKind::Lt => {
                angle = angle.saturating_sub(1);
            }
            TokenKind::Comma
            | TokenKind::OpenParen
            | TokenKind::CloseParen
            | TokenKind::OpenBracket
            | TokenKind::CloseBracket => {}
            _ => return false,
        }
    }
    false
}

/// Recursively highlights the HirakuScript expression source in `start..end` (absolute offsets),
/// shifting nested tokens back into document coordinates.
fn emit_embedded_expression(
    source: &str,
    start: usize,
    end: usize,
    out: &mut Vec<HighlightToken>,
    depth: u8,
) {
    if start >= end {
        return;
    }
    if depth >= 8 {
        out.push(HighlightToken {
            span: Span::new_with_end(start, end),
            kind: HighlightKind::StringInterpolation,
        });
        return;
    }
    let inner_src = &source[start..end];
    let inner_tree = SyntaxTree::parse(inner_src);
    let mut inner_tokens = Vec::new();
    highlight_slice_tokens_with_depth(inner_src, &inner_tree.tokens, &mut inner_tokens, depth + 1);
    for mut tok in inner_tokens {
        tok.span.start += start;
        tok.span.end += start;
        out.push(tok);
    }
}

/// Highlights an `f"..."`, `f'...'`, or `f"""..."""` format string token:
/// - the `f` prefix as [`HighlightKind::Keyword`],
/// - delimiters and literal text as [`HighlightKind::String`],
/// - `{{` / `}}` brace escapes as [`HighlightKind::Operator`],
/// - `{` / `}` interpolation delimiters as [`HighlightKind::StringInterpolation`],
/// - the embedded `{expr}` recursively as HirakuScript,
/// - a `:spec` format specifier as `:` [`HighlightKind::Operator`] + spec [`HighlightKind::Number`],
/// - malformed regions (unmatched `}`, empty `{}`) as [`HighlightKind::Error`].
fn emit_format_string_depth(source: &str, span: Span, out: &mut Vec<HighlightToken>, depth: u8) {
    let Some((content, raw)) = crate::strings::format_string_content(source, span) else {
        out.push(HighlightToken {
            span,
            kind: HighlightKind::String,
        });
        return;
    };
    let push = |start: usize, end: usize, kind: HighlightKind, out: &mut Vec<HighlightToken>| {
        if start < end {
            out.push(HighlightToken {
                span: Span::new_with_end(start, end),
                kind,
            });
        }
    };
    push(span.start, span.start + 1, HighlightKind::Keyword, out);
    push(span.start + 1, content.start, HighlightKind::String, out);
    let base = content.start;
    for part in crate::strings::lenient_format_parts(&source[content.range()], raw) {
        use crate::strings::LenientFormatPart as P;
        match part {
            P::Text(r) => push(base + r.start, base + r.end, HighlightKind::String, out),
            P::Brace(r) => push(base + r.start, base + r.end, HighlightKind::Operator, out),
            P::Error(r) => push(base + r.start, base + r.end, HighlightKind::Error, out),
            P::Expr {
                range,
                expr,
                spec,
                terminated,
            } => {
                push(base + range.start, base + expr.start, HighlightKind::StringInterpolation, out);
                emit_embedded_expression(source, base + expr.start, base + expr.end, out, depth);
                let close_start = if terminated { base + range.end - 1 } else { base + range.end };
                if let Some(spec) = spec {
                    // `:` sits between the expression end and the spec start.
                    push(base + expr.end, base + spec.start, HighlightKind::Operator, out);
                    push(base + spec.start, base + spec.end, HighlightKind::Number, out);
                    push(base + spec.end, close_start, HighlightKind::StringInterpolation, out);
                } else {
                    push(base + expr.end, close_start, HighlightKind::StringInterpolation, out);
                }
                if terminated {
                    push(close_start, base + range.end, HighlightKind::StringInterpolation, out);
                }
            }
        }
    }
    push(content.end, span.end, HighlightKind::String, out);
}

/// Splits a string literal token into `String` segments, `${` / `}` `StringInterpolation`
/// delimiters, and recursively highlighted HirakuScript tokens inside each `${...}` expression.
fn emit_string_with_interpolations_depth(
    source: &str,
    span: Span,
    out: &mut Vec<HighlightToken>,
    depth: u8,
) {
    let interps = crate::strings::scan_string_interpolations(source, span);
    if interps.is_empty() {
        out.push(HighlightToken {
            span,
            kind: HighlightKind::String,
        });
        return;
    }

    let mut seg_start = span.start;
    for interp in interps {
        if seg_start < interp.open_start {
            out.push(HighlightToken {
                span: Span::new_with_end(seg_start, interp.open_start),
                kind: HighlightKind::String,
            });
        }
        out.push(HighlightToken {
            span: Span::new_with_end(interp.open_start, interp.inner_start),
            kind: HighlightKind::StringInterpolation,
        });
        if interp.inner_start < interp.inner_end {
            if depth < 8 {
                let inner_src = &source[interp.inner_start..interp.inner_end];
                let inner_tree = SyntaxTree::parse(inner_src);
                let mut inner_tokens = Vec::new();
                highlight_slice_tokens_with_depth(
                    inner_src,
                    &inner_tree.tokens,
                    &mut inner_tokens,
                    depth + 1,
                );
                for mut tok in inner_tokens {
                    tok.span.start += interp.inner_start;
                    tok.span.end += interp.inner_start;
                    out.push(tok);
                }
            } else {
                out.push(HighlightToken {
                    span: Span::new_with_end(interp.inner_start, interp.inner_end),
                    kind: HighlightKind::StringInterpolation,
                });
            }
        }
        if interp.terminated && interp.inner_end < interp.close_end {
            out.push(HighlightToken {
                span: Span::new_with_end(interp.inner_end, interp.close_end),
                kind: HighlightKind::StringInterpolation,
            });
        }
        seg_start = interp.close_end;
    }

    if seg_start < span.end {
        out.push(HighlightToken {
            span: Span::new_with_end(seg_start, span.end),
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
        assert_eq!(find("${"), Some(HighlightKind::StringInterpolation));
        assert_eq!(find("name"), Some(HighlightKind::Variable));
        assert_eq!(find("}"), Some(HighlightKind::StringInterpolation));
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
    fn highlights_at_module_function_calls_separately_from_module_path() {
        let src = "@common.helper()\n@root.story.sub.run<Int>(1)\nlet m = @common.sub\n";
        let tokens = highlight(src);
        let find = |needle: &str| {
            let start = src.find(needle).unwrap();
            let end = start + needle.len();
            tokens
                .iter()
                .find(|t| t.span.start == start && t.span.end == end)
                .map(|t| t.kind)
        };

        assert_eq!(find("common"), Some(HighlightKind::Module));
        assert_eq!(find("helper"), Some(HighlightKind::Function));
        assert_eq!(find("story"), Some(HighlightKind::Module));
        assert_eq!(find("run"), Some(HighlightKind::Function));
        // Non-call `@common.sub` still highlights `sub` as Module.
        let sub_second = src.rfind("sub").unwrap();
        let sub_kind = tokens
            .iter()
            .find(|t| t.span.start == sub_second && t.span.end == sub_second + 3)
            .map(|t| t.kind);
        assert_eq!(sub_kind, Some(HighlightKind::Module));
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

    #[test]
    fn highlight_range_matches_full_highlight_including_multiline_block_comments() {
        let mut src = String::new();
        src.push_str("/* outer block comment\n");
        src.push_str("   still inside block comment\n");
        src.push_str("*/\n");
        for i in 0..200 {
            src.push_str(&format!(
                "char(\"hero_{i}\").pose(\"smile\").at(0.5, 1.0)\n\"Line {i} ${{val}}\"\n"
            ));
        }
        let full = highlight(&src);

        // Slice covering lines inside & exiting the block comment.
        let win1_start = src.find("still inside").unwrap();
        let win1_end = src.find("hero_2").unwrap() + 12;
        let range1 = highlight_range(&src, win1_start..win1_end);
        assert!(
            range1.iter().any(|t| t.kind == HighlightKind::Comment
                && t.span.start <= win1_start
                && t.span.end > win1_start),
            "should detect surrounding block comment"
        );
        assert!(
            range1.iter().any(|t| t.kind == HighlightKind::Method
                && &src[t.span.start..t.span.end] == "pose"),
            "should highlight code after closing */"
        );

        // Slice deep inside the file should match `highlight(&src)` token-for-token on that slice.
        let win2_start = src.find("char(\"hero_150\")").unwrap();
        let win2_end = src.find("char(\"hero_155\")").unwrap();
        let range2 = highlight_range(&src, win2_start..win2_end);
        let full_in_win: Vec<HighlightToken> = full
            .iter()
            .copied()
            .filter(|t| t.span.start >= win2_start && t.span.end <= win2_end)
            .collect();
        let range_in_win: Vec<HighlightToken> = range2
            .iter()
            .copied()
            .filter(|t| t.span.start >= win2_start && t.span.end <= win2_end)
            .collect();
        assert_eq!(range_in_win, full_in_win);
    }

    #[test]
    fn highlights_at_colon_attributes_distinct_from_module_paths() {
        let src = "@:inline\nfn jump() { story.goto(@scripts.ch01) }\n";
        let tokens = highlight(src);
        let at_attr = tokens
            .iter()
            .filter(|t| t.span.end <= "@:inline".len())
            .map(|t| (&src[t.span.start..t.span.end], t.kind))
            .collect::<Vec<_>>();
        assert_eq!(
            at_attr,
            vec![
                ("@", HighlightKind::Keyword),
                (":", HighlightKind::Keyword),
                ("inline", HighlightKind::Keyword),
            ]
        );

        let mod_start = src.find("@scripts").unwrap();
        let mod_end = mod_start + "@scripts".len();
        let mod_tokens = tokens
            .iter()
            .filter(|t| t.span.start >= mod_start && t.span.end <= mod_end)
            .map(|t| (&src[t.span.start..t.span.end], t.kind))
            .collect::<Vec<_>>();
        assert_eq!(
            mod_tokens,
            vec![
                ("@", HighlightKind::Module),
                ("scripts", HighlightKind::Module),
            ]
        );
    }

    #[test]
    fn highlights_self_associated_types_as_type_and_self_calls_as_method() {
        let src = concat!(
            "protocol Read {\n",
            "    type Output\n",
            "    fn read(self) -> Self.Output\n",
            "}\n",
            "extend Boxed: Read {\n",
            "    type Output = Int\n",
            "    fn read(self) -> Self.Output {\n",
            "        let v: Self.Output = Self.make()\n",
            "        v\n",
            "    }\n",
            "}\n",
        );
        let tokens = highlight(src);
        let self_output_tokens: Vec<_> = src
            .match_indices("Self.Output")
            .map(|(idx, _)| {
                let out_start = idx + "Self.".len();
                let out_end = idx + "Self.Output".len();
                tokens
                    .iter()
                    .find(|t| t.span.start == out_start && t.span.end == out_end)
                    .map(|t| t.kind)
            })
            .collect();
        assert_eq!(
            self_output_tokens,
            vec![
                Some(HighlightKind::Type),
                Some(HighlightKind::Type),
                Some(HighlightKind::Type),
            ]
        );

        let make_start = src.find("make").unwrap();
        let make_kind = tokens
            .iter()
            .find(|t| t.span.start == make_start && t.span.end == make_start + 4)
            .map(|t| t.kind);
        assert_eq!(make_kind, Some(HighlightKind::Method));

        let range_tokens = highlight_range(src, 0..src.len());
        assert_eq!(range_tokens, tokens);
    }

    #[test]
    fn highlights_is_not_is_and_when_type_arms_without_misclassifying_bodies() {
        let src = concat!(
            "type alias_id = Int\n",
            "struct DTO { value: Int }\n",
            "fn inspect(v: Any) -> alias_id {\n",
            "    if v is DTO && v !is Box<alias_id> {\n",
            "        let ok = v.is\n",
            "        let m = .{ is: ok }\n",
            "    }\n",
            "    when (v) {\n",
            "        is (DTO | alias_id) -> v,\n",
            "        is [alias_id] -> helper(v),\n",
            "        else -> v,\n",
            "    }\n",
            "}\n",
        );
        let tokens = highlight(src);
        let kind_at = |needle: &str, target: &str| {
            let base = src.find(needle).unwrap();
            let start = base + needle.find(target).unwrap();
            let end = start + target.len();
            tokens
                .iter()
                .find(|t| t.span.start == start && t.span.end == end)
                .map(|t| t.kind)
        };

        assert_eq!(kind_at("v is DTO", "is"), Some(HighlightKind::Keyword));
        assert_eq!(kind_at("v is DTO", "DTO"), Some(HighlightKind::Type));
        assert_eq!(kind_at("v !is Box", "!"), Some(HighlightKind::Operator));
        assert_eq!(kind_at("v !is Box", "is"), Some(HighlightKind::Keyword));
        assert_eq!(kind_at("Box<alias_id>", "Box"), Some(HighlightKind::Type));
        assert_eq!(
            kind_at("Box<alias_id>", "alias_id"),
            Some(HighlightKind::Type)
        );
        assert_eq!(kind_at("v.is", "is"), Some(HighlightKind::Property));
        assert_eq!(kind_at(".{ is: ok }", "is"), Some(HighlightKind::Property));

        assert_eq!(
            kind_at("is (DTO | alias_id)", "is"),
            Some(HighlightKind::Keyword)
        );
        assert_eq!(
            kind_at("is (DTO | alias_id)", "DTO"),
            Some(HighlightKind::Type)
        );
        assert_eq!(
            kind_at("is (DTO | alias_id)", "alias_id"),
            Some(HighlightKind::Type)
        );
        assert_eq!(
            kind_at("-> v,", "v"),
            Some(HighlightKind::Variable),
            "when arm body identifier after `->` must stay Variable, not Type"
        );
        assert_eq!(
            kind_at("is [alias_id]", "alias_id"),
            Some(HighlightKind::Type)
        );
        assert_eq!(
            kind_at("-> helper(v)", "helper"),
            Some(HighlightKind::Function)
        );
        assert_eq!(kind_at("else -> v", "else"), Some(HighlightKind::Keyword));
        assert_eq!(kind_at("else -> v", "v"), Some(HighlightKind::Variable));
        assert_eq!(
            kind_at("-> alias_id {", "alias_id"),
            Some(HighlightKind::Type),
            "function return type after `->` must remain Type"
        );

        let range_tokens = highlight_range(src, 0..src.len());
        assert_eq!(range_tokens, tokens);
    }

    #[test]
    fn highlights_format_strings_prefix_braces_escapes_specs_and_embedded_code() {
        let src = concat!(
            "let msg = f\"Hi {player.name:>8} {{lit}} {count ?: 0} ${raw}\"\n",
            "let doc = f\"\"\"\n    Slot {slot:02}\n\"\"\"\n",
            "let bad = f'oops } {}'\n",
            "let f = 1\n",
        );
        let tokens = highlight(src);
        let kind_at = |needle: &str, target: &str| {
            let base = src.find(needle).unwrap_or_else(|| panic!("needle {needle}"));
            let start = base + needle.find(target).unwrap();
            let end = start + target.len();
            tokens
                .iter()
                .find(|t| t.span.start == start && t.span.end == end)
                .map(|t| t.kind)
        };
        assert_eq!(kind_at("f\"Hi", "f"), Some(HighlightKind::Keyword));
        assert_eq!(kind_at("f\"Hi", "\""), Some(HighlightKind::String));
        assert_eq!(kind_at("Hi {player", "Hi "), Some(HighlightKind::String));
        assert_eq!(kind_at("{player", "{"), Some(HighlightKind::StringInterpolation));
        assert_eq!(kind_at("{player", "player"), Some(HighlightKind::Variable));
        assert_eq!(kind_at("player.name", "name"), Some(HighlightKind::Property));
        assert_eq!(kind_at("name:>8}", ":"), Some(HighlightKind::Operator));
        assert_eq!(kind_at("name:>8}", ">8"), Some(HighlightKind::Number));
        assert_eq!(kind_at(">8}", "}"), Some(HighlightKind::StringInterpolation));
        assert_eq!(kind_at("{{lit}}", "{{"), Some(HighlightKind::Operator));
        assert_eq!(kind_at("{{lit}}", "}}"), Some(HighlightKind::Operator));
        assert_eq!(kind_at("{{lit}}", "lit"), Some(HighlightKind::String));
        assert_eq!(kind_at("count ?: 0", "count"), Some(HighlightKind::Variable));
        assert_eq!(kind_at("count ?: 0", "0"), Some(HighlightKind::Number));
        // `$` has no meaning inside format strings: `${raw}` is `$` text + an ordinary `{raw}`.
        assert_eq!(kind_at("${raw}", "raw"), Some(HighlightKind::Variable));
        // Raw multiline format strings and specs.
        assert_eq!(kind_at("f\"\"\"", "f"), Some(HighlightKind::Keyword));
        assert_eq!(kind_at("{slot:02}", "slot"), Some(HighlightKind::Variable));
        assert_eq!(kind_at("{slot:02}", "02"), Some(HighlightKind::Number));
        // Malformed `}` and empty `{}` regions are errors; an identifier named `f` is not a prefix.
        assert_eq!(kind_at("oops } {}", "}"), Some(HighlightKind::Error));
        assert_eq!(kind_at("} {}'", "{}"), Some(HighlightKind::Error));
        assert_eq!(kind_at("let f = 1", "f"), Some(HighlightKind::Variable));

        let mut prev_end = 0;
        for t in &tokens {
            assert!(t.span.start >= prev_end, "overlap at {t:?}");
            assert!(t.span.start < t.span.end);
            prev_end = t.span.end;
        }
        assert_eq!(highlight_range(src, 0..src.len()), tokens);
    }
}
