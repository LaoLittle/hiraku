//! [`rustc_parse::lexer`]: ../rustc_parse/lexer/index.html
#![deny(rustc::untranslatable_diagnostic)]
#![deny(rustc::diagnostic_outside_of_impl)]

mod cursor;
pub mod unescape;

#[cfg(test)]
mod budget_tests;

pub use cursor::Cursor;

use self::LiteralKind::*;
use self::TokenKind::*;
use cursor::EOF_CHAR;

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
    ///
    /// Note that only the
    /// prefix (`foo`) is included in the token, not the separator (which is
    /// lexed as its own distinct token). In Rust 2021 and later, reserved
    /// prefixes are reported as errors; in earlier editions, they result in a
    /// (allowed by default) lint, and are treated as regular identifier
    /// tokens.
    UnknownPrefix,

    /// Examples: `12u8`, `1.0e-40`, `b"123"`. Note that `_` is an invalid
    /// suffix, but may be present here on string and float literals. Users of
    /// this type will need to check for and reject that case.
    ///
    /// See [LiteralKind] for more details.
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
///
/// Note that the suffix is *not* considered when deciding the `LiteralKind` in
/// this type. This means that float literals like `1f32` are classified by this
/// type as `Int`. (Compare against `rustc_ast::token::LitKind` and
/// `rustc_ast::ast::LitKind`).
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
    // "b"abc"", "b"abc"
    //ByteStr { terminated: bool },
    RawStr {
        terminated: bool,
    },
    // "br"abc"", "br#"abc"#", "br####"ab"###"c"####", "br#"a". `None`
    // indicates an invalid literal.
    // RawByteStr { n_hashes: Option<u8> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RawStrError {
    /// Non `#` characters exist between `r` and `"`, e.g. `r##~"abcde"##`
    InvalidStarter { bad_char: char },
    /// The string was not terminated, e.g. `r###"abcde"##`.
    /// `possible_terminator_offset` is the number of characters after `r` or
    /// `br` where they may have intended to terminate it.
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
    // Shebang must start with `#!` literally, without any preceding whitespace.
    // For simplicity we consider any line starting with `#!` a shebang,
    // regardless of restrictions put on shebangs by specific platforms.
    if let Some(input_tail) = input.strip_prefix("#!") {
        // Ok, this is a shebang but if the next non-whitespace token is `[`,
        // then it may be valid Rust code, so consider it Rust code.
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
            // No other choice than to consider this a shebang.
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

pub(crate) fn tokenize_with_template_expressions(
    input: &str,
    template_expressions: bool,
) -> impl Iterator<Item = Token> + '_ {
    let mut cursor = Cursor::new(input);
    std::iter::from_fn(move || {
        let token = cursor.advance_token_with_template_expressions(template_expressions);
        if token.kind != Eof { Some(token) } else { None }
    })
}

/// True if `c` is considered a whitespace according to Rust language definition.
/// See [Rust language reference](https://doc.rust-lang.org/reference/whitespace.html)
/// for definitions of these classes.
pub fn is_whitespace(c: char) -> bool {
    // This is Pattern_White_Space.
    //
    // Note that this set is stable (ie, it doesn't change with different
    // Unicode versions), so it's ok to just hard-code the values.

    matches!(
        c,
        // Usual ASCII suspects
        '\u{0009}'   // \t
        //| '\u{000A}' // \n
        | '\u{000B}' // vertical tab
        | '\u{000C}' // form feed
        | '\u{000D}' // \r
        | '\u{0020}' // space

        // NEXT LINE from latin1
        | '\u{0085}'

        // Bidi markers
        | '\u{200E}' // LEFT-TO-RIGHT MARK
        | '\u{200F}' // RIGHT-TO-LEFT MARK

        // Dedicated whitespace characters from Unicode
        | '\u{2028}' // LINE SEPARATOR
        | '\u{2029}' // PARAGRAPH SEPARATOR
    )
}

/// True if `c` is valid as a first character of an identifier.
/// See [Rust language reference](https://doc.rust-lang.org/reference/identifiers.html) for
/// a formal definition of valid identifier name.
pub fn is_id_start(c: char) -> bool {
    // This is XID_Start OR '_' (which formally is not a XID_Start).
    c == '_' || unicode_xid::UnicodeXID::is_xid_start(c)
}

/// True if `c` is valid as a non-first character of an identifier.
/// See [Rust language reference](https://doc.rust-lang.org/reference/identifiers.html) for
/// a formal definition of valid identifier name.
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

/// If `rest` begins with a valid identifier (`is_id_start` followed by eager `is_id_continue`),
/// returns its UTF-8 byte length.
///
/// Shared by `$ident` string interpolation scanning in the compiler and LSP so both eagerly
/// consume the exact same Unicode identifier boundary (matching Kotlin's `"你好$a你好"` -> `a你好`).
pub fn shorthand_interpolation_ident_len(rest: &str) -> Option<usize> {
    let mut chars = rest.chars();
    let first = chars.next()?;
    if !is_id_start(first) {
        return None;
    }
    let mut len = first.len_utf8();
    for ch in chars {
        if is_id_continue(ch) {
            len += ch.len_utf8();
        } else {
            break;
        }
    }
    Some(len)
}

// Fixed storage keeps nested template strings off the native call stack.
#[derive(Clone, Copy)]
enum StringFrame {
    Quoted(char),
    Raw,
    Expression(usize),
}

impl Cursor<'_> {
    /// Parses a token from the input string.
    pub fn advance_token(&mut self) -> Token {
        self.advance_token_with_template_expressions(true)
    }

    pub(crate) fn advance_token_with_template_expressions(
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
            // Slash, comment or block comment.
            '/' => match self.first() {
                '/' => self.line_comment(),
                '*' => self.block_comment(),
                _ => Slash,
            },

            '\u{000A}' => NewLine,
            // Whitespace sequence.
            c if is_whitespace(c) => self.whitespace(),

            /*
            // Byte literal, byte string literal, raw byte string literal or identifier.
            'b' => match (self.first(), self.second()) {
                ('\'', _) => {
                    self.bump();
                    let terminated = self.single_quoted_string();
                    let suffix_start = self.pos_within_token();
                    if terminated {
                        self.eat_literal_suffix();
                    }
                    let kind = Byte { terminated };
                    Literal { kind, suffix_start }
                }
                ('"', _) => {
                    self.bump();
                    let terminated = self.double_quoted_string();
                    let suffix_start = self.pos_within_token();
                    if terminated {
                        self.eat_literal_suffix();
                    }
                    let kind = ByteStr { terminated };
                    Literal { kind, suffix_start }
                }
                ('r', '"') | ('r', '#') => {
                    self.bump();
                    let res = self.raw_double_quoted_string(2);
                    let suffix_start = self.pos_within_token();
                    if res.is_ok() {
                        self.eat_literal_suffix();
                    }
                    let kind = RawByteStr { n_hashes: res.ok() };
                    Literal { kind, suffix_start }
                }
                _ => self.ident_or_unknown_prefix(),
            },

             */
            // Identifier (this should be checked after other variant that can
            // start as identifier).
            c if is_id_start(c) => self.ident_or_unknown_prefix(),

            // Numeric literal.
            c @ '0'..='9' => {
                let literal_kind = self.number(c);
                let suffix_start = self.pos_within_token();
                self.eat_literal_suffix();
                Literal {
                    kind: literal_kind,
                    suffix_start,
                }
            }

            // One-symbol tokens.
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

            // Both delimiters denote strings, not Rust character literals.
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

            // String literal.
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
            // Identifier starting with an emoji. Only lexed for graceful error recovery.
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
            // `//!` is an inner line doc comment.
            '!' => Some(DocStyle::Inner),
            // `////` (more than 3 slashes) is not considered a doc comment.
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
            // `/*!` is an inner block doc comment.
            '!' => Some(DocStyle::Inner),
            // `/***` (more than 2 stars) is not considered a doc comment.
            // `/**/` is not considered a doc comment.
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
                        // This block comment is closed, so for a construction like "/* */ */"
                        // there will be a successfully parsed block comment "/* */"
                        // and " */" will be processed separately.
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
        // Start is already eaten, eat the rest of identifier.
        self.eat_while(is_id_continue);
        // Known prefixes must have been handled earlier. So if
        // we see a prefix here, it is definitely an unknown prefix.
        match self.first() {
            '#' | '"' | '\'' => UnknownPrefix,
            c if !c.is_ascii() && unic_emoji_char::is_emoji(c) => {
                self.fake_ident_or_unknown_prefix()
            }
            _ => Ident,
        }
    }

    fn fake_ident_or_unknown_prefix(&mut self) -> TokenKind {
        // Start is already eaten, eat the rest of identifier.
        self.eat_while(|c| {
            unicode_xid::UnicodeXID::is_xid_continue(c)
                || (!c.is_ascii() && unic_emoji_char::is_emoji(c))
                || c == '\u{200d}'
        });
        // Known prefixes must have been handled earlier. So if
        // we see a prefix here, it is definitely an unknown prefix.
        match self.first() {
            '#' | '"' | '\'' => UnknownPrefix,
            _ => InvalidIdent,
        }
    }

    fn number(&mut self, first_digit: char) -> LiteralKind {
        debug_assert!('0' <= self.prev() && self.prev() <= '9');
        let mut base = Base::Decimal;
        if first_digit == '0' {
            // Attempt to parse encoding base.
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
                // Not a base prefix.
                '0'..='9' | '_' | '.' | 'e' | 'E' => {
                    self.eat_decimal_digits();
                    true
                }
                // Just a 0.
                _ => {
                    return Int {
                        base,
                        empty_int: false,
                    };
                }
            };
            // Base prefix was provided, but there were no digits
            // after it, e.g. "0x".
            if !has_digits {
                return Int {
                    base,
                    empty_int: true,
                };
            }
        } else {
            // No base prefix, parse number in the usual way.
            self.eat_decimal_digits();
        };

        match self.first() {
            // Don't be greedy if this is actually an
            // integer literal followed by field/method access or a range pattern
            // (`0..2` and `12.foo()`)
            '.' if self.second() != '.' && !is_id_start(self.second()) => {
                // might have stuff after the ., and if it does, it needs to start
                // with a number
                self.bump();
                let mut empty_exponent = false;
                if self.first().is_digit(10) {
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
        self.scan_string(StringFrame::Quoted(delimiter), template_expressions)
    }

    /// Scans nested strings and interpolation braces without recursive calls.
    fn scan_string(&mut self, initial: StringFrame, template_expressions: bool) -> bool {
        let mut frames = [StringFrame::Raw; crate::limits::MAX_SYNTAX_DEPTH];
        frames[0] = initial;
        let mut len = 1;
        while !self.is_eof() {
            let mut push = None;
            let mut close = false;
            match frames[len - 1] {
                StringFrame::Quoted(delimiter) => match self.bump().unwrap() {
                    c if c == delimiter => close = true,
                    '\\' => {
                        self.bump();
                    }
                    '$' if template_expressions && self.first() == '{' => {
                        self.bump();
                        push = Some(StringFrame::Expression(1));
                    }
                    _ => {}
                },
                StringFrame::Raw => {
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
                        push = Some(StringFrame::Expression(1));
                    }
                }
                StringFrame::Expression(braces) => match self.bump().unwrap() {
                    '/' if self.first() == '/' => {
                        self.line_comment();
                    }
                    '/' if self.first() == '*' => {
                        if matches!(self.block_comment(), BlockComment { terminated: false, .. }) {
                            return false;
                        }
                    }
                    '"' if self.first() == '"' && self.second() == '"' => {
                        self.bump();
                        self.bump();
                        push = Some(StringFrame::Raw);
                    }
                    delimiter @ ('"' | '\'') => push = Some(StringFrame::Quoted(delimiter)),
                    '{' => {
                        if braces + len >= crate::limits::MAX_SYNTAX_DEPTH {
                            return false;
                        }
                        frames[len - 1] = StringFrame::Expression(braces + 1);
                    }
                    '}' if braces == 1 => close = true,
                    '}' => frames[len - 1] = StringFrame::Expression(braces - 1),
                    _ => {}
                },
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
        self.scan_string(StringFrame::Raw, template_expressions)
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

    // Eats the suffix of the literal, e.g. "u8".
    fn eat_literal_suffix(&mut self) {
        self.eat_identifier();
    }

    // Eats the identifier. Note: succeeds on `_`, which isn't a valid
    // identifier.
    fn eat_identifier(&mut self) {
        if !is_id_start(self.first()) {
            return;
        }
        self.bump();

        self.eat_while(is_id_continue);
    }
}
