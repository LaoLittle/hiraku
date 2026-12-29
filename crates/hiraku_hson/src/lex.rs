//! Shared low-level lexer and string literal unescape/dedent helpers for HSON and Hiraku Script.

mod cursor;
pub mod unescape;

#[cfg(test)]
mod budget_tests;

pub use cursor::Cursor;

use self::LiteralKind::*;
use self::TokenKind::*;
use crate::span::Span;
use cursor::EOF_CHAR;
use std::ops::Range;

/// Parsed token.
/// It doesn't contain information about data that has been parsed,
/// only the type of the token and its size.
#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokenKind,
    pub len: u32,
}

impl Token {
    fn new(kind: TokenKind, len: u32) -> Token {
        Token { kind, len }
    }
}

/// Enum representing common lexeme types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    // Multi-char tokens:
    /// "// comment"
    LineComment { doc_style: Option<DocStyle> },

    /// `/* block comment */`
    ///
    /// Block comments can be recursive, so a sequence like `/* /* */`
    /// will not be considered terminated and will result in a parsing error.
    BlockComment {
        doc_style: Option<DocStyle>,
        terminated: bool,
    },

    /// New line
    NewLine,
    /// Any whitespace character sequence.
    Whitespace,

    /// "ident" or "continue"
    ///
    /// At this step, keywords are also considered identifiers.
    Ident,

    /// Like the above, but containing invalid unicode codepoints.
    InvalidIdent,

    /// An unknown prefix, like `foo#`, `foo'`, `foo"`.
    UnknownPrefix,

    /// Examples: `12u8`, `1.0e-40`, `b"123"`. Note that `_` is an invalid
    /// suffix, but may be present here on string and float literals. Users of
    /// this type will need to check for and reject that case.
    Literal {
        kind: LiteralKind,
        suffix_start: u32,
    },

    // One-char tokens:
    /// ";"
    Semi,
    /// ","
    Comma,
    /// "."
    Dot,
    /// "("
    OpenParen,
    /// ")"
    CloseParen,
    /// "{"
    OpenBrace,
    /// "}"
    CloseBrace,
    /// "["
    OpenBracket,
    /// "]"
    CloseBracket,
    /// "@"
    At,
    /// "#"
    Pound,
    /// "~"
    Tilde,
    /// "?"
    Question,
    /// ":"
    Colon,
    /// "$"
    Dollar,
    /// "="
    Eq,
    /// "!"
    Bang,
    /// "<"
    Lt,
    /// ">"
    Gt,
    /// "-"
    Minus,
    /// "&"
    And,
    /// "|"
    Or,
    /// "+"
    Plus,
    /// "*"
    Star,
    /// "/"
    Slash,
    /// "^"
    Caret,
    /// "%"
    Percent,

    /// Unknown token, not expected by the lexer, e.g. "№"
    Unknown,

    /// End of input.
    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocStyle {
    Outer,
    Inner,
}

/// Enum representing the literal types supported by the lexer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LiteralKind {
    /// "12_u8", "0o100", "0b120i99", "1f32".
    Int {
        base: Base,
        empty_int: bool,
    },
    /// "12.34f32", "1e3", but not "1f32".
    Float {
        base: Base,
        empty_exponent: bool,
    },
    /// "'a'", "'\\'", "'''", "';"
    Char {
        terminated: bool,
    },
    /// "b'a'", "b'\\'", "b'''", "b';"
    Byte {
        terminated: bool,
    },
    /// ""abc"", ""abc"
    Str {
        terminated: bool,
    },
    /// """abc""", """abc
    RawStr {
        terminated: bool,
    },
    /// `f"a {expr} b"` / `f'a {expr} b'`: a format string. The `f` prefix must be
    /// immediately adjacent to the opening quote. `{{` / `}}` are escaped literal
    /// braces; `{expr}` / `{expr:spec}` are balanced interpolations. Backslash
    /// escapes follow ordinary quoted strings. Use [`format_string_parts`] to split
    /// the content between the delimiters.
    FormatStr {
        terminated: bool,
    },
    /// `f"""..."""`: a raw multiline format string (no backslash escapes, same
    /// `{expr}` / `{{` / `}}` rules as [`LiteralKind::FormatStr`]).
    RawFormatStr {
        terminated: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RawStrError {
    /// Non `#` characters exist between `r` and `"`, e.g. `r##~"abcde"##`
    InvalidStarter { bad_char: char },
    /// The string was not terminated, e.g. `r###"abcde"##`.
    NoTerminator,
    /// More than 255 `#`s exist.
    TooManyDelimiters { found: u32 },
}

/// Base of numeric literal encoding according to its prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Base {
    /// Literal starts with "0b".
    Binary = 2,
    /// Literal starts with "0o".
    Octal = 8,
    /// Literal doesn't contain a prefix.
    Decimal = 10,
    /// Literal starts with "0x".
    Hexadecimal = 16,
}

/// `rustc` allows files to have a shebang, e.g. "#!/usr/bin/rustrun",
/// but shebang isn't a part of rust syntax.
pub fn strip_shebang(input: &str) -> Option<usize> {
    if input.len() > crate::limits::MAX_SOURCE_BYTES {
        return None;
    }
    if let Some(input_tail) = input.strip_prefix("#!") {
        let next_non_whitespace_token = tokenize(input_tail).map(|tok| tok.kind).find(|tok| {
            !matches!(
                tok,
                TokenKind::Whitespace
                    | TokenKind::LineComment { doc_style: None }
                    | TokenKind::BlockComment {
                        doc_style: None,
                        ..
                    }
            )
        });
        if next_non_whitespace_token != Some(OpenBracket) {
            return Some(2 + input_tail.lines().next().unwrap_or_default().len());
        }
    }
    None
}

#[inline]
pub fn validate_raw_str(input: &str) -> Result<(), RawStrError> {
    if input.len() > crate::limits::MAX_SOURCE_BYTES {
        return Err(RawStrError::NoTerminator);
    }
    let mut cursor = Cursor::new(input);
    if cursor.bump() != Some('"') || cursor.first() != '"' || cursor.second() != '"' {
        return Err(RawStrError::InvalidStarter {
            bad_char: input.chars().next().unwrap_or(EOF_CHAR),
        });
    }
    if cursor.raw_double_quoted_string(true) {
        Ok(())
    } else {
        Err(RawStrError::NoTerminator)
    }
}

/// Creates an iterator that produces tokens from the input string.
pub fn tokenize<'a>(input: &'a str) -> impl Iterator<Item = Token> + 'a {
    tokenize_with_template_expressions(input, true)
}

/// Creates an iterator that produces tokens from the input string, optionally treating `${...}`
/// as inert text (used by HSON data files and literal-only parsing).
pub fn tokenize_with_template_expressions(
    input: &str,
    template_expressions: bool,
) -> impl Iterator<Item = Token> + '_ {
    let mut cursor = Cursor::new(input);
    std::iter::from_fn(move || {
        let token = cursor.advance_token_with_template_expressions(template_expressions);
        if token.kind != Eof { Some(token) } else { None }
    })
}

/// Decodes a terminated `"""..."""` raw string literal at `span`, applying HKS/HSON multiline
/// indentation stripping without interpreting backslash escapes or interpolations.
pub fn decode_raw_string(source: &str, span: Span) -> Result<String, (Span, String)> {
    let inner = &source[span.start + 3..span.end - 3];
    if !inner.contains('\n') {
        return Ok(inner.to_owned());
    }
    let closing = span.end - 3;
    let line_start = source[..closing].rfind('\n').map_or(0, |index| index + 1);
    let indent = &source[line_start..closing];
    if !indent
        .chars()
        .all(|character| matches!(character, ' ' | '\t'))
    {
        return Err((
            Span {
                start: closing,
                end: closing + 3,
            },
            "a multiline raw string's closing `\"\"\"` must be on its own line, indented with spaces or tabs".into(),
        ));
    }
    let base = indent.chars().fold(0, |column, character| {
        if character == '\t' {
            column + 4 - column % 4
        } else {
            column + 1
        }
    });
    let mut body = &source[span.start + 3..line_start];
    let mut body_start = span.start + 3;
    let opening_newline = body.starts_with('\n') || body.starts_with("\r\n");
    if let Some(trimmed) = body.strip_prefix("\r\n") {
        body_start += 2;
        body = trimmed;
    } else if let Some(trimmed) = body.strip_prefix('\n') {
        body_start += 1;
        body = trimmed;
    }
    body = body
        .strip_suffix("\r\n")
        .or_else(|| body.strip_suffix('\n'))
        .unwrap_or(body);
    let mut output = String::with_capacity(body.len());
    let mut offset = body_start;
    for (index, line) in body.split_inclusive('\n').enumerate() {
        let newline = line.ends_with('\n');
        let content = if newline {
            line.trim_end_matches('\n')
                .strip_suffix('\r')
                .unwrap_or(line.trim_end_matches('\n'))
        } else {
            line
        };
        if index == 0 && !opening_newline {
            output.push_str(content);
        } else if !content
            .chars()
            .all(|character| matches!(character, ' ' | '\t'))
        {
            let mut column = 0;
            let mut bytes = 0;
            for character in content.chars() {
                if column >= base || !matches!(character, ' ' | '\t') {
                    break;
                }
                column += if character == '\t' { 4 - column % 4 } else { 1 };
                bytes += character.len_utf8();
            }
            if column < base {
                let start = offset + bytes;
                return Err((
                    Span {
                        start,
                        end: start + content[bytes..].chars().next().map_or(0, char::len_utf8),
                    },
                    format!(
                        "raw string line is indented {column} columns, but closing `\"\"\"` defines a base indent of {base} columns (column {}); indent this line or move the closing delimiter left",
                        base + 1
                    ),
                ));
            }
            output.extend(std::iter::repeat_n(' ', column - base));
            output.push_str(&content[bytes..]);
        }
        if newline {
            output.push('\n');
        }
        offset += line.len();
    }
    Ok(output)
}

/// Unescapes a quoted string literal segment using shared HKS/HSON escape rules.
pub fn unescape_string_segment(
    source: &str,
    value: &mut String,
    single_quotes: bool,
) -> Result<(), String> {
    let mut error = None;
    unescape::unescape_literal(
        source,
        if single_quotes {
            unescape::Mode::SingleStr
        } else {
            unescape::Mode::Str
        },
        &mut |_, character| match character {
            Ok(character) => value.push(character),
            Err(reason) if reason.is_fatal() => error = Some(format!("invalid escape: {reason:?}")),
            Err(_) => {}
        },
    );
    error.map_or(Ok(()), Err)
}

/// True if `c` is considered a whitespace according to Rust language definition.
pub fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'   // \t
        | '\u{000B}' // vertical tab
        | '\u{000C}' // form feed
        | '\u{000D}' // \r
        | '\u{0020}' // space
        | '\u{0085}' // NEXT LINE from latin1
        | '\u{200E}' // LEFT-TO-RIGHT MARK
        | '\u{200F}' // RIGHT-TO-LEFT MARK
        | '\u{2028}' // LINE SEPARATOR
        | '\u{2029}' // PARAGRAPH SEPARATOR
    )
}

/// True if `c` is valid as a first character of an identifier.
pub fn is_id_start(c: char) -> bool {
    c == '_' || unicode_xid::UnicodeXID::is_xid_start(c)
}

/// True if `c` is valid as a non-first character of an identifier.
pub fn is_id_continue(c: char) -> bool {
    unicode_xid::UnicodeXID::is_xid_continue(c)
}

/// The passed string is lexically an identifier.
pub fn is_ident(string: &str) -> bool {
    if string.len() > crate::limits::MAX_SOURCE_BYTES {
        return false;
    }
    let mut chars = string.chars();
    if let Some(start) = chars.next() {
        is_id_start(start) && chars.all(is_id_continue)
    } else {
        false
    }
}

/// One piece of a format string's content (the text between `f"` and `"`, or
/// between `f"""` and `"""`). All ranges are byte offsets into that content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatPart {
    /// Literal text containing no `{` / `}`. For quoted format strings it is
    /// still backslash-escaped source (decode it with [`unescape_string_segment`]).
    Text(Range<usize>),
    /// A `{{` or `}}` escape (`range` covers both bytes), denoting one literal brace.
    Brace { brace: char, range: Range<usize> },
    /// `{expr}` or `{expr:spec}`. `range` covers the braces; `expr` is the
    /// untrimmed expression source; `spec` is the text after the top-level `:`.
    Expr {
        range: Range<usize>,
        expr: Range<usize>,
        spec: Option<Range<usize>>,
    },
}

/// A malformed format string; `range` is relative to the format string content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatStringError {
    pub range: Range<usize>,
    pub message: String,
}

/// Splits format string content into literal text, brace escapes, and
/// `{expr[:spec]}` interpolations, matching the lexer's balancing rules exactly.
///
/// `raw` selects `f"""..."""` semantics (backslashes are ordinary text). For
/// quoted format strings a backslash escapes the following character, so `\{`
/// never opens an interpolation (the escape itself is validated by unescaping).
///
/// A format specifier starts at the first `:` at nesting depth zero inside the
/// braces that is outside nested strings/comments and is not the second half
/// of the Elvis operator `?:`.
pub fn format_string_parts(
    content: &str,
    raw: bool,
) -> Result<Vec<FormatPart>, FormatStringError> {
    if content.len() > crate::limits::MAX_SOURCE_BYTES {
        return Err(FormatStringError {
            range: 0..content.len(),
            message: "source byte budget exceeded".into(),
        });
    }
    let bytes = content.as_bytes();
    let mut parts = Vec::new();
    let mut text_start = 0usize;
    let mut i = 0usize;
    let flush = |parts: &mut Vec<FormatPart>, start: usize, end: usize| {
        if start < end {
            parts.push(FormatPart::Text(start..end));
        }
    };
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if !raw => {
                let next = content[i + 1..].chars().next().map_or(0, char::len_utf8);
                i += 1 + next;
            }
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                flush(&mut parts, text_start, i);
                parts.push(FormatPart::Brace {
                    brace: '{',
                    range: i..i + 2,
                });
                i += 2;
                text_start = i;
            }
            b'}' if bytes.get(i + 1) == Some(&b'}') => {
                flush(&mut parts, text_start, i);
                parts.push(FormatPart::Brace {
                    brace: '}',
                    range: i..i + 2,
                });
                i += 2;
                text_start = i;
            }
            b'}' => {
                return Err(FormatStringError {
                    range: i..i + 1,
                    message: "unmatched `}` in format string; write `}}` for a literal brace"
                        .into(),
                });
            }
            b'{' => {
                flush(&mut parts, text_start, i);
                let (expr_end, spec_start, close) = format_expression_bounds(content, i + 1)?;
                if content[i + 1..expr_end].trim().is_empty() {
                    return Err(FormatStringError {
                        range: i..close + 1,
                        message: "empty expression in format string; write `{{}}` for literal braces"
                            .into(),
                    });
                }
                parts.push(FormatPart::Expr {
                    range: i..close + 1,
                    expr: i + 1..expr_end,
                    spec: spec_start.map(|start| start..close),
                });
                i = close + 1;
                text_start = i;
            }
            _ => i += 1,
        }
    }
    flush(&mut parts, text_start, bytes.len());
    Ok(parts)
}

/// Returns `(expr_end, spec_start, closing_brace)` for an interpolation whose
/// expression starts at `start` (just after `{`).
fn format_expression_bounds(
    content: &str,
    start: usize,
) -> Result<(usize, Option<usize>, usize), FormatStringError> {
    let unterminated = || FormatStringError {
        range: start.saturating_sub(1)..content.len(),
        message: "unterminated `{` in format string; write `{{` for a literal brace".into(),
    };
    let mut depth = 0usize;
    let mut offset = start;
    let mut previous: Option<(TokenKind, usize)> = None;
    for token in tokenize_with_template_expressions(&content[start..], false) {
        let token_start = offset;
        offset += token.len as usize;
        match token.kind {
            TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment {
                terminated: true, ..
            } => continue,
            TokenKind::BlockComment {
                terminated: false, ..
            } => return Err(unterminated()),
            TokenKind::Literal {
                kind:
                    LiteralKind::Str { terminated: false }
                    | LiteralKind::RawStr { terminated: false }
                    | LiteralKind::FormatStr { terminated: false }
                    | LiteralKind::RawFormatStr { terminated: false },
                ..
            } => return Err(unterminated()),
            TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace => {
                depth += 1;
                if depth > crate::limits::MAX_SYNTAX_DEPTH {
                    return Err(FormatStringError {
                        range: token_start..offset,
                        message: "syntax depth budget exceeded".into(),
                    });
                }
            }
            TokenKind::CloseParen | TokenKind::CloseBracket => depth = depth.saturating_sub(1),
            TokenKind::CloseBrace if depth == 0 => return Ok((token_start, None, token_start)),
            TokenKind::CloseBrace => depth -= 1,
            TokenKind::Colon if depth == 0 => {
                let elvis = matches!(
                    previous,
                    Some((TokenKind::Question, end)) if end == token_start
                );
                if !elvis {
                    let spec_start = offset;
                    let close = content[spec_start..]
                        .find('}')
                        .map(|index| spec_start + index)
                        .ok_or_else(unterminated)?;
                    if let Some(open) = content[spec_start..close].find('{') {
                        return Err(FormatStringError {
                            range: spec_start + open..spec_start + open + 1,
                            message: "format specifiers cannot contain `{`".into(),
                        });
                    }
                    return Ok((token_start, Some(spec_start), close));
                }
            }
            _ => {}
        }
        previous = Some((token.kind, offset));
    }
    Err(unterminated())
}

// Fixed storage keeps nested template strings off the native call stack.
#[derive(Clone, Copy)]
enum StringFrame {
    Quoted {
        delimiter: char,
        template_expressions: bool,
    },
    Raw {
        template_expressions: bool,
    },
    /// `f"..."` / `f'...'` body.
    Format(char),
    /// `f"""..."""` body.
    RawFormat,
    Expression {
        braces: usize,
        template_expressions: bool,
    },
}

impl Cursor<'_> {
    /// Parses a token from the input string.
    pub fn advance_token(&mut self) -> Token {
        self.advance_token_with_template_expressions(true)
    }

    pub fn advance_token_with_template_expressions(
        &mut self,
        template_expressions: bool,
    ) -> Token {
        if self.is_eof() {
            return Token::new(Eof, 0);
        }
        if self.source_over_budget {
            return self.reject_remaining();
        }
        let first_char = match self.bump() {
            Some(c) => c,
            None => return Token::new(Eof, 0),
        };
        let token_kind = match first_char {
            '/' => match self.first() {
                '/' => self.line_comment(),
                '*' => self.block_comment(),
                _ => Slash,
            },

            '\u{000A}' => NewLine,
            c if is_whitespace(c) => self.whitespace(),

            // Format string: `f` immediately followed by a quote.
            // Format strings always use `{...}` interpolation and treat `${...}` in nested
            // ordinary strings as inert text (matching `format_string_parts`, P1-05).
            'f' if matches!(self.first(), '"' | '\'') => {
                let (raw, terminated) = self.format_string(false);
                let suffix_start = self.pos_within_token();
                if terminated {
                    self.eat_literal_suffix();
                }
                let kind = if raw {
                    RawFormatStr { terminated }
                } else {
                    FormatStr { terminated }
                };
                Literal { kind, suffix_start }
            }

            c if is_id_start(c) => self.ident_or_unknown_prefix(),

            c @ '0'..='9' => {
                let literal_kind = self.number(c);
                let suffix_start = self.pos_within_token();
                self.eat_literal_suffix();
                Literal {
                    kind: literal_kind,
                    suffix_start,
                }
            }

            ';' => Semi,
            ',' => Comma,
            '.' => Dot,
            '(' => OpenParen,
            ')' => CloseParen,
            '{' => OpenBrace,
            '}' => CloseBrace,
            '[' => OpenBracket,
            ']' => CloseBracket,
            '@' => At,
            '#' => Pound,
            '~' => Tilde,
            '?' => Question,
            ':' => Colon,
            '$' => Dollar,
            '=' => Eq,
            '!' => Bang,
            '<' => Lt,
            '>' => Gt,
            '-' => Minus,
            '&' => And,
            '|' => Or,
            '+' => Plus,
            '*' => Star,
            '^' => Caret,
            '%' => Percent,

            '\'' => {
                let terminated = self.quoted_string('\'', template_expressions);
                let suffix_start = self.pos_within_token();
                if terminated {
                    self.eat_literal_suffix();
                }
                Literal {
                    kind: Str { terminated },
                    suffix_start,
                }
            }

            '"' => match (self.first(), self.second()) {
                ('"', '"') => {
                    let terminated = self.raw_double_quoted_string(template_expressions);
                    let suffix_start = self.pos_within_token();
                    if terminated {
                        self.eat_literal_suffix();
                    }
                    let kind = RawStr { terminated };
                    Literal { kind, suffix_start }
                }
                _ => {
                    let terminated = self.double_quoted_string(template_expressions);
                    let suffix_start = self.pos_within_token();
                    if terminated {
                        self.eat_literal_suffix();
                    }
                    let kind = Str { terminated };
                    Literal { kind, suffix_start }
                }
            },
            c if !c.is_ascii() && unic_emoji_char::is_emoji(c) => {
                self.fake_ident_or_unknown_prefix()
            }
            _ => Unknown,
        };
        if !matches!(
            token_kind,
            Whitespace | NewLine | LineComment { .. } | BlockComment { .. }
        ) {
            if self.tokens_remaining == 0 {
                return self.reject_remaining();
            }
            self.tokens_remaining -= 1;
        }
        let res = Token::new(token_kind, self.pos_within_token());
        self.reset_pos_within_token();
        res
    }

    fn line_comment(&mut self) -> TokenKind {
        debug_assert!(self.prev() == '/' && self.first() == '/');
        self.bump();

        let doc_style = match self.first() {
            '!' => Some(DocStyle::Inner),
            '/' if self.second() != '/' => Some(DocStyle::Outer),
            _ => None,
        };

        self.eat_while(|c| c != '\n');
        LineComment { doc_style }
    }

    fn block_comment(&mut self) -> TokenKind {
        debug_assert!(self.prev() == '/' && self.first() == '*');
        self.bump();

        let doc_style = match self.first() {
            '!' => Some(DocStyle::Inner),
            '*' if !matches!(self.second(), '*' | '/') => Some(DocStyle::Outer),
            _ => None,
        };

        let mut depth = 1usize;
        while let Some(c) = self.bump() {
            match c {
                '/' if self.first() == '*' => {
                    self.bump();
                    depth += 1;
                    if depth > crate::limits::MAX_SYNTAX_DEPTH {
                        return BlockComment {
                            doc_style,
                            terminated: false,
                        };
                    }
                }
                '*' if self.first() == '/' => {
                    self.bump();
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => (),
            }
        }

        BlockComment {
            doc_style,
            terminated: depth == 0,
        }
    }

    fn whitespace(&mut self) -> TokenKind {
        debug_assert!(is_whitespace(self.prev()));
        self.eat_while(is_whitespace);
        Whitespace
    }

    fn ident_or_unknown_prefix(&mut self) -> TokenKind {
        debug_assert!(is_id_start(self.prev()));
        self.eat_while(is_id_continue);
        match self.first() {
            '#' | '"' | '\'' => UnknownPrefix,
            c if !c.is_ascii() && unic_emoji_char::is_emoji(c) => {
                self.fake_ident_or_unknown_prefix()
            }
            _ => Ident,
        }
    }

    fn fake_ident_or_unknown_prefix(&mut self) -> TokenKind {
        self.eat_while(|c| {
            unicode_xid::UnicodeXID::is_xid_continue(c)
                || (!c.is_ascii() && unic_emoji_char::is_emoji(c))
                || c == '\u{200d}'
        });
        match self.first() {
            '#' | '"' | '\'' => UnknownPrefix,
            _ => InvalidIdent,
        }
    }

    fn number(&mut self, first_digit: char) -> LiteralKind {
        debug_assert!('0' <= self.prev() && self.prev() <= '9');
        let mut base = Base::Decimal;
        if first_digit == '0' {
            let has_digits = match self.first() {
                'b' => {
                    base = Base::Binary;
                    self.bump();
                    self.eat_decimal_digits()
                }
                'o' => {
                    base = Base::Octal;
                    self.bump();
                    self.eat_decimal_digits()
                }
                'x' => {
                    base = Base::Hexadecimal;
                    self.bump();
                    self.eat_hexadecimal_digits()
                }
                '0'..='9' | '_' | '.' | 'e' | 'E' => {
                    self.eat_decimal_digits();
                    true
                }
                _ => {
                    return Int {
                        base,
                        empty_int: false,
                    };
                }
            };
            if !has_digits {
                return Int {
                    base,
                    empty_int: true,
                };
            }
        } else {
            self.eat_decimal_digits();
        }

        match self.first() {
            '.' if self.second() != '.' && !is_id_start(self.second()) => {
                self.bump();
                let mut empty_exponent = false;
                if self.first().is_ascii_digit() {
                    self.eat_decimal_digits();
                    match self.first() {
                        'e' | 'E' => {
                            self.bump();
                            empty_exponent = !self.eat_float_exponent();
                        }
                        _ => (),
                    }
                }
                Float {
                    base,
                    empty_exponent,
                }
            }
            'e' | 'E' => {
                self.bump();
                let empty_exponent = !self.eat_float_exponent();
                Float {
                    base,
                    empty_exponent,
                }
            }
            _ => Int {
                base,
                empty_int: false,
            },
        }
    }

    fn double_quoted_string(&mut self, template_expressions: bool) -> bool {
        if self.first() == '"' && self.second() == '"' {
            self.raw_double_quoted_string(template_expressions)
        } else {
            self.quoted_string('"', template_expressions)
        }
    }

    fn quoted_string(&mut self, delimiter: char, template_expressions: bool) -> bool {
        self.scan_string(StringFrame::Quoted {
            delimiter,
            template_expressions,
        })
    }

    /// Scans a format string after its `f` prefix; returns `(raw, terminated)`.
    fn format_string(&mut self, _template_expressions: bool) -> (bool, bool) {
        let quote = self.bump().unwrap_or('"');
        if quote == '"' && self.first() == '"' && self.second() == '"' {
            self.bump();
            self.bump();
            (true, self.scan_string(StringFrame::RawFormat))
        } else {
            (false, self.scan_string(StringFrame::Format(quote)))
        }
    }

    /// Consumes the opening quote(s) of a nested format string whose `f` was just
    /// bumped, returning its frame.
    fn nested_format_frame(&mut self) -> StringFrame {
        let quote = self.bump().unwrap_or('"');
        if quote == '"' && self.first() == '"' && self.second() == '"' {
            self.bump();
            self.bump();
            StringFrame::RawFormat
        } else {
            StringFrame::Format(quote)
        }
    }

    /// Scans nested strings and interpolation braces without recursive calls.
    fn scan_string(&mut self, initial: StringFrame) -> bool {
        let mut frames = [StringFrame::Raw {
            template_expressions: false,
        }; crate::limits::MAX_SYNTAX_DEPTH];
        frames[0] = initial;
        let mut len = 1;
        // Whether the previous character inside an expression frame continued an
        // identifier (so `xf"..."` is not mistaken for a nested format string).
        let mut after_ident = false;
        while !self.is_eof() {
            let mut push = None;
            let mut close = false;
            match frames[len - 1] {
                StringFrame::Format(delimiter) => match self.bump() {
                    Some(c) if c == delimiter => close = true,
                    Some('\\') => {
                        self.bump();
                    }
                    Some('{') if self.first() == '{' => {
                        self.bump();
                    }
                    Some('{') => {
                        push = Some(StringFrame::Expression {
                            braces: 1,
                            template_expressions: false,
                        })
                    }
                    Some('}') if self.first() == '}' => {
                        self.bump();
                    }
                    _ => {}
                },
                StringFrame::RawFormat => {
                    if self.first() == '"' && self.second() == '"' && self.third() == '"' {
                        self.bump();
                        self.bump();
                        self.bump();
                        close = true;
                    } else {
                        match self.bump() {
                            Some('{') if self.first() == '{' => {
                                self.bump();
                            }
                            Some('{') => {
                                push = Some(StringFrame::Expression {
                                    braces: 1,
                                    template_expressions: false,
                                })
                            }
                            Some('}') if self.first() == '}' => {
                                self.bump();
                            }
                            _ => {}
                        }
                    }
                }
                StringFrame::Quoted {
                    delimiter,
                    template_expressions,
                } => match self.bump() {
                    Some(c) if c == delimiter => close = true,
                    Some('\\') => {
                        self.bump();
                    }
                    Some('$') if template_expressions && self.first() == '{' => {
                        self.bump();
                        push = Some(StringFrame::Expression {
                            braces: 1,
                            template_expressions,
                        });
                    }
                    _ => {}
                },
                StringFrame::Raw {
                    template_expressions,
                } => {
                    if self.first() == '"' && self.second() == '"' && self.third() == '"' {
                        self.bump();
                        self.bump();
                        self.bump();
                        close = true;
                    } else if self.bump() == Some('$')
                        && template_expressions
                        && self.first() == '{'
                    {
                        self.bump();
                        push = Some(StringFrame::Expression {
                            braces: 1,
                            template_expressions,
                        });
                    }
                }
                StringFrame::Expression {
                    braces,
                    template_expressions,
                } => {
                    let c = self.bump();
                    let was_ident = after_ident;
                    after_ident = c.is_some_and(is_id_continue);
                    match c {
                        Some('f') if !was_ident && matches!(self.first(), '"' | '\'') => {
                            push = Some(self.nested_format_frame());
                        }
                        Some('/') if self.first() == '/' => {
                            self.line_comment();
                        }
                        Some('/') if self.first() == '*' => {
                            if matches!(
                                self.block_comment(),
                                BlockComment {
                                    terminated: false,
                                    ..
                                }
                            ) {
                                return false;
                            }
                        }
                        Some('"') if self.first() == '"' && self.second() == '"' => {
                            self.bump();
                            self.bump();
                            push = Some(StringFrame::Raw {
                                template_expressions,
                            });
                        }
                        Some(delimiter @ ('"' | '\'')) => {
                            push = Some(StringFrame::Quoted {
                                delimiter,
                                template_expressions,
                            })
                        }
                        Some('{') => {
                            if braces + len >= crate::limits::MAX_SYNTAX_DEPTH {
                                return false;
                            }
                            frames[len - 1] = StringFrame::Expression {
                                braces: braces + 1,
                                template_expressions,
                            };
                        }
                        Some('}') if braces == 1 => close = true,
                        Some('}') => {
                            frames[len - 1] = StringFrame::Expression {
                                braces: braces - 1,
                                template_expressions,
                            }
                        }
                        _ => {}
                    }
                }
            }
            if close || push.is_some() {
                after_ident = false;
            }
            if close {
                len -= 1;
                if len == 0 {
                    return true;
                }
            }
            if let Some(frame) = push {
                if len == frames.len() {
                    return false;
                }
                frames[len] = frame;
                len += 1;
            }
        }
        false
    }

    fn raw_double_quoted_string(&mut self, template_expressions: bool) -> bool {
        debug_assert!(self.prev() == '"' && self.first() == '"' && self.second() == '"');
        self.bump();
        self.bump();
        self.scan_string(StringFrame::Raw {
            template_expressions,
        })
    }

    fn eat_decimal_digits(&mut self) -> bool {
        let mut has_digits = false;
        loop {
            match self.first() {
                '_' => {
                    self.bump();
                }
                '0'..='9' => {
                    has_digits = true;
                    self.bump();
                }
                _ => break,
            }
        }
        has_digits
    }

    fn eat_hexadecimal_digits(&mut self) -> bool {
        let mut has_digits = false;
        loop {
            match self.first() {
                '_' => {
                    self.bump();
                }
                '0'..='9' | 'a'..='f' | 'A'..='F' => {
                    has_digits = true;
                    self.bump();
                }
                _ => break,
            }
        }
        has_digits
    }

    /// Eats the float exponent. Returns true if at least one digit was met,
    /// and returns false otherwise.
    fn eat_float_exponent(&mut self) -> bool {
        debug_assert!(matches!(self.prev(), 'e' | 'E'));
        if self.first() == '-' || self.first() == '+' {
            self.bump();
        }
        self.eat_decimal_digits()
    }

    fn eat_literal_suffix(&mut self) {
        self.eat_identifier();
    }

    fn eat_identifier(&mut self) {
        if !is_id_start(self.first()) {
            return;
        }
        self.bump();
        self.eat_while(is_id_continue);
    }
}
