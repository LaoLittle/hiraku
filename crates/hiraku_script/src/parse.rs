//! The canonical Hiraku Script parser, built on the crate's shared lexer.

use crate::{ast::*, span::Span};
use hiraku_errors::{Diagnostic, DiagnosticLabel, SourceId};

mod budget;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseErrorKind {
    Syntax,
    SourceBudget,
    SyntaxWorkBudget,
    SyntaxDepthBudget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub kind: ParseErrorKind,
    pub message: String,
    pub span: Span,
}

impl ParseError {
    pub(crate) fn budget(kind: ParseErrorKind, span: Span) -> Self {
        let message = match kind {
            ParseErrorKind::SourceBudget => "source byte budget exceeded",
            ParseErrorKind::SyntaxWorkBudget => "syntax work budget exceeded",
            ParseErrorKind::SyntaxDepthBudget => "syntax depth budget exceeded",
            ParseErrorKind::Syntax => unreachable!("not a budget error"),
        };
        Self {
            kind,
            message: message.into(),
            span,
        }
    }

    pub fn diagnostic(&self, source: SourceId) -> Diagnostic {
        Diagnostic::error(&self.message)
            .with_code(match self.kind {
                ParseErrorKind::Syntax => "HKS-PARSE",
                ParseErrorKind::SourceBudget => "HKS-SOURCE-BUDGET",
                ParseErrorKind::SyntaxWorkBudget => "HKS-SYNTAX-WORK",
                ParseErrorKind::SyntaxDepthBudget => "HKS-SYNTAX-DEPTH",
            })
            .with_label(DiagnosticLabel::primary(source, self.span.range()))
    }
}

impl SyntaxWarning {
    pub fn diagnostic(&self, source: SourceId) -> Diagnostic {
        Diagnostic::warning(&self.message)
            .with_code("HKS-SYNTAX")
            .with_label(DiagnosticLabel::primary(source, self.span.range()))
    }
}

pub fn parse_program(source: &str) -> Result<Program, Vec<ParseError>> {
    parse_program_with_template_expressions(source, true)
}

pub(crate) fn parse_literal_program(source: &str) -> Result<Program, Vec<ParseError>> {
    parse_program_with_template_expressions(source, false)
}

/// Embedded source is decoded already; point diagnostics at its enclosing
/// literal rather than inventing byte offsets after escape decoding.
fn interpolation_tokens(source: &str, literal: Span) -> Result<Vec<Token>, Vec<ParseError>> {
    let mut tokens = TokenAdapter::new(source, true)
        .collect()
        .map_err(|mut errors| {
            for error in &mut errors {
                error.span = literal;
            }
            errors
        })?;
    for token in &mut tokens {
        token.span = literal;
    }
    Ok(tokens)
}

#[cfg(test)]
fn parse_interpolation(source: &str, literal: Span) -> Result<Program, Vec<ParseError>> {
    Parser::new(interpolation_tokens(source, literal)?, true).parse_program()
}

fn parse_program_with_template_expressions(
    source: &str,
    template_expressions: bool,
) -> Result<Program, Vec<ParseError>> {
    let tokens = TokenAdapter::new(source, template_expressions).collect()?;
    Parser::new(tokens, template_expressions).parse_program()
}

#[derive(Clone, Debug, PartialEq)]
struct Token {
    kind: TokenKind,
    span: Span,
}

#[derive(Clone, Debug, PartialEq)]
enum TokenKind {
    Ident(String),
    Integer(u64),
    Duration(i128),
    Number(f64, NumberUnit),
    String(String),
    /// `f"..."`: the canonical `${...}` value and one optional format
    /// specifier per `${` occurrence, in source order.
    FormatString(String, Vec<Option<String>>),
    Ellipsis,
    Newline,
    Semi,
    Dot,
    Comma,
    Colon,
    Equal,
    EqualEqual,
    PlusEqual,
    MinusEqual,
    StarEqual,
    SlashEqual,
    PercentEqual,
    BangEqual,
    LessEqual,
    GreaterEqual,
    Question,
    Bang,
    BangIs,
    Amp,
    Pipe,
    AndAnd,
    OrOr,
    Lt,
    Gt,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Dollar,
    At,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Eof,
}

/// Adds source values and spans to the shared lexer's structural tokens.
struct TokenAdapter<'a> {
    source: &'a str,
    offset: usize,
    template_expressions: bool,
}

impl<'a> TokenAdapter<'a> {
    fn new(source: &'a str, template_expressions: bool) -> Self {
        Self {
            source,
            offset: 0,
            template_expressions,
        }
    }

    fn collect(mut self) -> Result<Vec<Token>, Vec<ParseError>> {
        budget::admit_source(self.source, false)?;
        let mut tokens: Vec<Token> = Vec::new();
        let mut errors = Vec::new();

        for raw in crate::lex::tokenize_with_template_expressions(self.source, false) {
            let start = self.offset;
            self.offset += raw.len as usize;
            let span = Span {
                start,
                end: self.offset,
            };
            let lexeme = &self.source[start..self.offset];
            use crate::lex::{LiteralKind, TokenKind as RawToken};

            let kind = match raw.kind {
                RawToken::Whitespace
                | RawToken::LineComment { .. }
                | RawToken::BlockComment {
                    terminated: true, ..
                } => continue,
                RawToken::BlockComment {
                    terminated: false, ..
                } => {
                    errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "unterminated block comment".to_string(),
                        span,
                    });
                    continue;
                }
                RawToken::NewLine
                    if matches!(
                        tokens.last().map(|token| &token.kind),
                        Some(TokenKind::Newline)
                    ) =>
                {
                    continue;
                }
                RawToken::NewLine => TokenKind::Newline,
                RawToken::Semi => TokenKind::Semi,
                RawToken::Dot => {
                    if tokens.len() >= 2
                        && matches!(tokens[tokens.len() - 1].kind, TokenKind::Dot)
                        && matches!(tokens[tokens.len() - 2].kind, TokenKind::Dot)
                        && tokens[tokens.len() - 2].span.end == tokens[tokens.len() - 1].span.start
                        && tokens[tokens.len() - 1].span.end == start
                    {
                        let first = tokens.remove(tokens.len() - 2);
                        tokens.pop();
                        tokens.push(Token {
                            kind: TokenKind::Ellipsis,
                            span: Span {
                                start: first.span.start,
                                end: span.end,
                            },
                        });
                        continue;
                    }
                    TokenKind::Dot
                }
                RawToken::Comma => TokenKind::Comma,
                RawToken::Colon => TokenKind::Colon,
                RawToken::Minus => TokenKind::Minus,
                RawToken::Plus => TokenKind::Plus,
                RawToken::Star => TokenKind::Star,
                RawToken::Slash => TokenKind::Slash,
                RawToken::Dollar => TokenKind::Dollar,
                RawToken::At => TokenKind::At,
                RawToken::Question => TokenKind::Question,
                RawToken::Bang => TokenKind::Bang,
                RawToken::And | RawToken::Or => {
                    let (single, double) = if matches!(raw.kind, RawToken::And) {
                        (TokenKind::Amp, TokenKind::AndAnd)
                    } else {
                        (TokenKind::Pipe, TokenKind::OrOr)
                    };
                    if let Some(previous) = tokens.last_mut()
                        && previous.kind == single
                        && previous.span.end == start
                    {
                        previous.kind = double;
                        previous.span.end = span.end;
                        continue;
                    }
                    single
                }
                RawToken::Lt => TokenKind::Lt,
                RawToken::Gt => TokenKind::Gt,
                RawToken::OpenParen => TokenKind::LParen,
                RawToken::CloseParen => TokenKind::RParen,
                RawToken::OpenBrace => TokenKind::LBrace,
                RawToken::CloseBrace => TokenKind::RBrace,
                RawToken::OpenBracket => TokenKind::LBracket,
                RawToken::CloseBracket => TokenKind::RBracket,
                RawToken::Ident => {
                    if lexeme == "is"
                        && let Some(Token {
                            kind: previous @ TokenKind::Bang,
                            span: previous_span,
                        }) = tokens.last_mut()
                        && previous_span.end == start
                    {
                        *previous = TokenKind::BangIs;
                        previous_span.end = span.end;
                        continue;
                    }
                    TokenKind::Ident(lexeme.to_string())
                }
                RawToken::Eq => {
                    if let Some(Token {
                        kind: previous,
                        span: previous_span,
                    }) = tokens.last_mut()
                        && previous_span.end == start
                    {
                        let combined = match previous {
                            TokenKind::Equal => Some(TokenKind::EqualEqual),
                            TokenKind::Plus => Some(TokenKind::PlusEqual),
                            TokenKind::Minus => Some(TokenKind::MinusEqual),
                            TokenKind::Star => Some(TokenKind::StarEqual),
                            TokenKind::Slash => Some(TokenKind::SlashEqual),
                            TokenKind::Percent => Some(TokenKind::PercentEqual),
                            TokenKind::Bang => Some(TokenKind::BangEqual),
                            TokenKind::Lt => Some(TokenKind::LessEqual),
                            TokenKind::Gt => Some(TokenKind::GreaterEqual),
                            _ => None,
                        };
                        if let Some(combined) = combined {
                            *previous = combined;
                            previous_span.end = span.end;
                            continue;
                        }
                    }
                    TokenKind::Equal
                }
                RawToken::Percent => TokenKind::Percent,
                RawToken::Literal {
                    kind:
                        LiteralKind::Int {
                            base: crate::lex::Base::Decimal,
                            empty_int: false,
                        }
                        | LiteralKind::Float {
                            base: crate::lex::Base::Decimal,
                            empty_exponent: false,
                        },
                    suffix_start,
                } if matches!(&lexeme[suffix_start as usize..], "s" | "ms") => {
                    // Parse the negative magnitude so i64::MIN remains available
                    // to unary minus without a floating-point intermediate.
                    match crate::ScriptDuration::parse_literal(&format!("-{lexeme}")) {
                        Ok(value) => TokenKind::Duration(-i128::from(value.as_nanos())),
                        Err(error) => {
                            errors.push(ParseError {
                                kind: ParseErrorKind::Syntax,
                                message: error.to_string(),
                                span,
                            });
                            continue;
                        }
                    }
                }
                RawToken::Literal {
                    kind: LiteralKind::Int { empty_int, .. },
                    suffix_start,
                } if !empty_int => match lexeme[..suffix_start as usize]
                    .replace('_', "")
                    .parse::<u64>()
                {
                    Ok(value) => TokenKind::Integer(value),
                    Err(_) => {
                        errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "invalid numeric literal".to_string(),
                            span,
                        });
                        continue;
                    }
                },
                RawToken::Literal {
                    kind: LiteralKind::Float { base, empty_exponent },
                    suffix_start,
                } => {
                    // Disambiguate chained tuple indexing (`t.0.1`) where the raw lexer
                    // consumes `0.1` as a decimal float immediately following `.`.
                    if matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Dot))
                        && base == crate::lex::Base::Decimal
                        && !empty_exponent
                        && suffix_start as usize == lexeme.len()
                        && let Some((lhs, rhs)) = lexeme.split_once('.')
                        && !lhs.is_empty()
                        && !rhs.is_empty()
                        && lhs.bytes().all(|b| b.is_ascii_digit())
                        && rhs.bytes().all(|b| b.is_ascii_digit())
                        && let (Ok(first), Ok(second)) = (lhs.parse::<u64>(), rhs.parse::<u64>())
                    {
                        let dot_offset = start + lhs.len();
                        tokens.push(Token {
                            kind: TokenKind::Integer(first),
                            span: Span {
                                start,
                                end: dot_offset,
                            },
                        });
                        tokens.push(Token {
                            kind: TokenKind::Dot,
                            span: Span {
                                start: dot_offset,
                                end: dot_offset + 1,
                            },
                        });
                        tokens.push(Token {
                            kind: TokenKind::Integer(second),
                            span: Span {
                                start: dot_offset + 1,
                                end: span.end,
                            },
                        });
                        continue;
                    }
                    match lexeme[..suffix_start as usize].parse::<f64>() {
                        Ok(value) => TokenKind::Number(value, NumberUnit::Scalar),
                        Err(_) => {
                            errors.push(ParseError {
                                kind: ParseErrorKind::Syntax,
                                message: "invalid numeric literal".to_string(),
                                span,
                            });
                            continue;
                        }
                    }
                }
                RawToken::Literal {
                    kind: LiteralKind::RawStr { terminated: true },
                    suffix_start,
                } => {
                    if suffix_start as usize != lexeme.len() {
                        errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "raw string literal suffixes are not supported".into(),
                            span: Span {
                                start: span.start + suffix_start as usize,
                                end: span.end,
                            },
                        });
                        continue;
                    }
                    match decode_raw_string(self.source, span) {
                        Ok(value) => TokenKind::String(value),
                        Err(error) => {
                            errors.push(error);
                            continue;
                        }
                    }
                }
                RawToken::Literal {
                    kind: LiteralKind::RawStr { terminated: false },
                    ..
                } => {
                    errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "unterminated raw string literal; expected closing `\"\"\"`"
                            .into(),
                        span,
                    });
                    continue;
                }
                RawToken::Literal {
                    kind: LiteralKind::Str { terminated: true },
                    ..
                } => match lexeme.chars().next().and_then(|delimiter| {
                    lexeme
                        .strip_prefix(delimiter)
                        .and_then(|value| value.strip_suffix(delimiter))
                }) {
                    Some(inner) => match unescape_string(inner, lexeme.starts_with('\'')) {
                        Ok(value) => TokenKind::String(value),
                        Err(message) => {
                            errors.push(ParseError {
                                kind: ParseErrorKind::Syntax,
                                message,
                                span,
                            });
                            continue;
                        }
                    },
                    None => {
                        errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "unterminated string literal".to_string(),
                            span,
                        });
                        continue;
                    }
                },
                RawToken::Literal {
                    kind: LiteralKind::Str { terminated: false },
                    ..
                } => {
                    errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "unterminated string literal".to_string(),
                        span,
                    });
                    continue;
                }
                RawToken::Literal {
                    kind: kind @ (LiteralKind::FormatStr { terminated: true }
                    | LiteralKind::RawFormatStr { terminated: true }),
                    suffix_start,
                } => {
                    let raw = matches!(kind, LiteralKind::RawFormatStr { .. });
                    if suffix_start as usize != lexeme.len() {
                        errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "format string literal suffixes are not supported".into(),
                            span,
                        });
                        continue;
                    }
                    if !self.template_expressions {
                        errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "format strings are not allowed in literal data".into(),
                            span,
                        });
                        continue;
                    }
                    match desugar_format_string(self.source, span, lexeme, raw) {
                        Ok((value, specs)) => TokenKind::FormatString(value, specs),
                        Err(error) => {
                            errors.push(error);
                            continue;
                        }
                    }
                }
                RawToken::Literal {
                    kind:
                        LiteralKind::FormatStr { terminated: false }
                        | LiteralKind::RawFormatStr { terminated: false },
                    ..
                } => {
                    errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "unterminated format string literal".to_string(),
                        span,
                    });
                    continue;
                }
                _ => {
                    errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: format!("unexpected token `{lexeme}`"),
                        span,
                    });
                    continue;
                }
            };
            tokens.push(Token { kind, span });
        }

        tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span {
                start: self.offset,
                end: self.offset,
            },
        });
        if errors.is_empty() {
            Ok(tokens)
        } else {
            Err(errors)
        }
    }
}

fn decode_raw_string(source: &str, span: Span) -> Result<String, ParseError> {
    crate::lex::decode_raw_string(source, span).map_err(|(span, message)| ParseError {
        kind: ParseErrorKind::Syntax,
        message,
        span,
    })
}

/// Lower `f"..."` / `f'...'` / `f"""..."""` into the canonical `${expr}` string
/// value shared with ordinary interpolation, plus one optional specifier per
/// `${`. A format string never denotes translatable text, so a value without
/// any interpolation receives an empty `${""}` piece.
fn desugar_format_string(
    source: &str,
    span: Span,
    lexeme: &str,
    raw: bool,
) -> Result<(String, Vec<Option<String>>), ParseError> {
    let error = |range: std::ops::Range<usize>, base: usize, message: String| ParseError {
        kind: ParseErrorKind::Syntax,
        message,
        span: if raw {
            span
        } else {
            Span {
                start: base + range.start,
                end: (base + range.end).max(base + range.start),
            }
        },
    };
    let (content, base, single_quotes) = if raw {
        let decoded = decode_raw_string(
            source,
            Span {
                start: span.start + 1,
                end: span.end,
            },
        )?;
        (decoded, span.start, false)
    } else {
        let delimiter = lexeme[1..].chars().next().unwrap_or('"');
        let inner = lexeme
            .get(2..lexeme.len().saturating_sub(1))
            .filter(|_| lexeme.len() >= 3 && lexeme.ends_with(delimiter))
            .ok_or_else(|| error(0..0, span.start, "unterminated format string literal".into()))?;
        (inner.to_owned(), span.start + 2, delimiter == '\'')
    };
    let parts = crate::lex::format_string_parts(&content, raw)
        .map_err(|failure| error(failure.range, base, failure.message))?;
    let mut value = String::with_capacity(content.len() + 8);
    let mut specs = Vec::new();
    for part in parts {
        match part {
            crate::lex::FormatPart::Text(range) => {
                if raw {
                    value.push_str(&content[range]);
                } else {
                    unescape_format_text_segment(&content[range.clone()], &mut value, single_quotes)
                        .map_err(|message| error(range, base, message))?;
                }
            }
            crate::lex::FormatPart::Brace { brace, .. } => {
                if brace == '{' && value.ends_with('$') {
                    // Keep a literal `$` + `{` from reading as an interpolation.
                    value.push_str("${\"{\"}");
                    specs.push(None);
                } else {
                    value.push(brace);
                }
            }
            crate::lex::FormatPart::Expr { expr, spec, .. } => {
                let expression = &content[expr.clone()];
                if expression.trim().is_empty() {
                    return Err(error(expr, base, "empty format string interpolation".into()));
                }
                let spec = match spec {
                    Some(range) => {
                        let text = &content[range.clone()];
                        crate::format_spec::FormatSpec::parse(text)
                            .map_err(|message| error(range, base, message))?;
                        Some(text.to_owned())
                    }
                    None => None,
                };
                value.push_str("${");
                value.push_str(expression);
                value.push('}');
                specs.push(spec);
            }
        }
    }
    if specs.is_empty() {
        value.push_str("${\"\"}");
        specs.push(None);
    }
    Ok((value, specs))
}

fn unescape_format_text_segment(
    source: &str,
    value: &mut String,
    single_quotes: bool,
) -> Result<(), String> {
    let bytes = source.as_bytes();
    let mut literal_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'$' {
                unescape_string_segment(&source[literal_start..i], value, single_quotes)?;
                value.push('$');
                i += 2;
                literal_start = i;
                continue;
            }
            let next_len = source[i + 1..].chars().next().map_or(1, char::len_utf8);
            i += 1 + next_len;
            continue;
        }
        let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    unescape_string_segment(&source[literal_start..], value, single_quotes)
}

fn unescape_string(source: &str, single_quotes: bool) -> Result<String, String> {
    let mut value = String::new();
    unescape_string_segment(source, &mut value, single_quotes)?;
    Ok(value)
}

fn unescape_string_segment(
    source: &str,
    value: &mut String,
    single_quotes: bool,
) -> Result<(), String> {
    crate::lex::unescape_string_segment(source, value, single_quotes)
}

// Private operator-stack records carry summaries with their owned operands.
struct Operand {
    expression: Expr,
    height: usize,
}

#[derive(Clone, Copy)]
struct Infix {
    binary: Option<BinaryOp>,
    precedence: u8,
}

impl Infix {
    fn right_associative(self) -> bool {
        self.precedence <= 2
    }
}

struct PendingInfix {
    operator: Infix,
    left: Operand,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordParseContext {
    NominalStructDeclaration,
    StructuralType,
}

enum Postfix {
    Record,
    Member {
        safe: bool,
    },
    Cast,
    NonNull,
    Call {
        type_arguments: Vec<TypeExpr>,
        parenthesized: bool,
    },
}

struct Parser {
    tokens: Vec<Token>,
    template_expressions: bool,
    index: usize,
    errors: Vec<ParseError>,
    warnings: Vec<SyntaxWarning>,
    construction: budget::Construction,
    budget_error: Option<ParseError>,
    when_pattern_paren_depth: Option<usize>,
}

impl Parser {
    fn reject_budget(&mut self, kind: ParseErrorKind) {
        if self.budget_error.is_none() {
            self.budget_error = Some(ParseError::budget(kind, self.current().span));
        }
        // Speculative parsing must not revive the input after this sentinel.
        self.index = self.tokens.len() - 1;
    }

    fn enter_syntax(&mut self, wrappers: usize, recursion: usize) -> bool {
        if self.budget_error.is_some() {
            return false;
        }
        match self.construction.enter(wrappers, recursion) {
            Ok(()) => true,
            Err(kind) => {
                self.reject_budget(kind);
                false
            }
        }
    }

    fn leave_syntax(&mut self) {
        if let Err(kind) = self.construction.leave() {
            self.reject_budget(kind);
        }
    }

    fn wrap_syntax(&mut self, count: usize) -> bool {
        if self.budget_error.is_some() {
            return false;
        }
        match self.construction.wrap(count) {
            Ok(()) => true,
            Err(kind) => {
                self.reject_budget(kind);
                false
            }
        }
    }

    fn charge_syntax(&mut self, count: usize) -> bool {
        if self.budget_error.is_some() {
            return false;
        }
        match self.construction.charge(count) {
            Ok(()) => true,
            Err(kind) => {
                self.reject_budget(kind);
                false
            }
        }
    }

    fn budget_unit(&self) -> Expr {
        Expr {
            kind: ExprKind::Unit,
            span: self.current().span,
        }
    }

    fn budget_callable(&self) -> Expr {
        let span = self.current().span;
        Expr {
            kind: ExprKind::Block(Block {
                statements: Vec::new(),
                span,
            }),
            span,
        }
    }

    fn new(tokens: Vec<Token>, template_expressions: bool) -> Self {
        Self {
            tokens,
            template_expressions,
            index: 0,
            errors: Vec::new(),
            warnings: Vec::new(),
            construction: budget::Construction::default(),
            budget_error: None,
            when_pattern_paren_depth: None,
        }
    }

    fn parse_program(mut self) -> Result<Program, Vec<ParseError>> {
        let mut statements = Vec::new();
        self.skip_separators();
        let module = None;
        while !self.at(TokenKind::Eof) && self.budget_error.is_none() {
            statements.push(self.parse_statement());
            self.skip_separators();
        }
        if let Some(error) = self.budget_error.take() {
            return Err(vec![error]);
        }
        if self.errors.is_empty() {
            let program = Program {
                module,
                statements,
                warnings: self.warnings,
            };
            crate::ast::admit_program(&program).map_err(|error| vec![error])?;
            Ok(program)
        } else {
            Err(self.errors)
        }
    }

    #[inline(always)]
    fn parse_statement(&mut self) -> Stmt {
        if !self.enter_syntax(1, 1) {
            return Stmt::Expr(self.budget_unit());
        }
        let result = self.parse_statement_budgeted();
        self.leave_syntax();
        result
    }

    fn parse_statement_budgeted(&mut self) -> Stmt {
        // Select before calling: declaration-specific scratch must not remain
        // on every nested expression/block's native stack.
        let parse: fn(&mut Self) -> Stmt = if self.at_attribute() {
            Self::parse_attributed_statement
        } else if let TokenKind::Ident(name) = &self.current().kind {
            match name.as_str() {
                "module" => Self::parse_removed_module,
                "import" => Self::parse_removed_import,
                "fn" => |parser| parser.parse_function(false),
                "extend" => Self::parse_extend,
                "auto"
                    if matches!(&self.peek().kind, TokenKind::Ident(next) if next == "protocol") =>
                {
                    Self::parse_auto_protocol
                }
                "protocol" => Self::parse_protocol,
                "impl" => Self::parse_legacy_extend,
                "type" => Self::parse_type_alias,
                "struct" => Self::parse_struct,
                "enum" => Self::parse_enum,
                "let" | "var" => Self::parse_let,
                "global" => Self::parse_global,
                "while" => Self::parse_while,
                "return" => Self::parse_return,
                "break" => Self::parse_break,
                "continue" => Self::parse_continue,
                _ => Self::parse_assignment_statement,
            }
        } else {
            Self::parse_assignment_statement
        };
        parse(self)
    }

    fn at_attribute(&self) -> bool {
        self.at(TokenKind::At)
            && self.tokens.get(self.index + 1).is_some_and(|next| {
                next.kind == TokenKind::Colon && next.span.start == self.current().span.end
            })
    }

    fn parse_removed_module(&mut self) -> Stmt {
        self.error_here(
            "`module` declarations have been removed; module names are derived from file and folder paths",
        );
        let span = self.skip_removed_dotted_header("module");
        Stmt::Expr(Expr {
            kind: ExprKind::Unit,
            span,
        })
    }

    fn parse_removed_import(&mut self) -> Stmt {
        self.error_here(
            "`import` has been removed; bind a module with `let name = @module` or `let .{ member } = @module` instead",
        );
        let span = self.skip_removed_dotted_header("import");
        Stmt::Expr(Expr {
            kind: ExprKind::Unit,
            span,
        })
    }

    fn parse_legacy_extend(&mut self) -> Stmt {
        self.error_here("`impl` is no longer supported; use `extend Type { ... }`");
        self.parse_extend()
    }

    fn parse_return(&mut self) -> Stmt {
        let start = self.advance().span;
        let value = if matches!(
            self.current().kind,
            TokenKind::Newline | TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof
        ) {
            None
        } else {
            Some(self.parse_expression())
        };
        let span = value
            .as_ref()
            .map_or(start, |value| Span::join(&start, &value.span));
        Stmt::Return { value, span }
    }

    fn parse_break(&mut self) -> Stmt {
        let span = self.advance().span;
        Stmt::Break { span }
    }

    fn parse_continue(&mut self) -> Stmt {
        let span = self.advance().span;
        Stmt::Continue { span }
    }

    fn parse_assignment_statement(&mut self) -> Stmt {
        let target = self.parse_expression();
        let assignment = match self.current().kind {
            TokenKind::Equal => Some(None),
            TokenKind::PlusEqual => Some(Some(BinaryOp::Add)),
            TokenKind::MinusEqual => Some(Some(BinaryOp::Subtract)),
            TokenKind::StarEqual => Some(Some(BinaryOp::Multiply)),
            TokenKind::SlashEqual => Some(Some(BinaryOp::Divide)),
            TokenKind::PercentEqual => Some(Some(BinaryOp::Remainder)),
            _ => None,
        };
        if let Some(operator) = assignment {
            self.advance();
            let value = self.parse_expression();
            let value = if let Some(operator) = operator {
                let work = match crate::ast::expression_work(&target) {
                    Ok(work) => work,
                    Err(error) => {
                        self.reject_budget(error.kind);
                        return Stmt::Expr(target);
                    }
                };
                if !self.charge_syntax(work) || !self.wrap_syntax(1) {
                    return Stmt::Expr(target);
                }
                Expr {
                    span: Span::join(&target.span, &value.span),
                    kind: ExprKind::Binary {
                        left: Box::new(target.clone()),
                        op: operator,
                        right: Box::new(value),
                    },
                }
            } else {
                value
            };
            let span = Span::join(&target.span, &value.span);
            Stmt::Assign {
                target,
                value,
                span,
            }
        } else {
            Stmt::Expr(target)
        }
    }

    fn parse_attribute_list(&mut self, allow_semicolons: bool) -> Vec<Attribute> {
        let mut attributes = Vec::new();
        while self.at_attribute() {
            if !self.enter_syntax(1, 0) {
                break;
            }
            let start = self.advance().span;
            let colon = self.advance().span;
            let token = self.advance();
            let name_span = token.span;
            let name = match token.kind {
                TokenKind::Ident(name) => {
                    if name_span.start != colon.end {
                        self.errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "whitespace is not allowed between `@:` and attribute name"
                                .to_string(),
                            span: Span::join(&start, &name_span),
                        });
                    }
                    name
                }
                _ => {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "expected attribute name after `@:`".to_string(),
                        span: name_span,
                    });
                    "<error>".to_string()
                }
            };
            if name == "getter" {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message:
                        "@:getter has been removed; declare a var property with get() or get(self)"
                            .into(),
                    span: name_span,
                });
            }
            let (arguments, parameters, end_span) = if self.at(TokenKind::LParen) {
                let lparen_span = self.current().span;
                if lparen_span.start != name_span.end {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "attribute arguments require tight parentheses `@:name(...)` without whitespace before `(`"
                            .to_string(),
                        span: lparen_span,
                    });
                }
                if name == "context" {
                    let (params, end) = self.parse_context_parameters();
                    (Vec::new(), params, end)
                } else {
                    let args = self.parse_arguments();
                    (args, Vec::new(), self.previous().span)
                }
            } else {
                (Vec::new(), Vec::new(), name_span)
            };
            self.charge_syntax(1);
            self.leave_syntax();
            attributes.push(Attribute {
                name,
                name_span,
                arguments,
                parameters,
                span: Span::join(&start, &end_span),
            });
            if allow_semicolons {
                self.skip_separators();
            } else {
                self.skip_newlines();
            }
        }
        attributes
    }

    fn parse_context_parameters(&mut self) -> (Vec<FunctionParameter>, Span) {
        self.expect(TokenKind::LParen, "expected `(` after `@:context`");
        let mut parameters = Vec::new();
        self.skip_newlines();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            self.charge_syntax(1);
            let parameter_start = self.current().span;
            let name = match self.advance().kind {
                TokenKind::Ident(parameter) => parameter,
                _ => {
                    self.error_here("expected context parameter name");
                    "<error>".to_string()
                }
            };
            if name == "self" {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "`self` cannot be declared in `@:context(...)`".into(),
                    span: parameter_start,
                });
            }
            self.expect(
                TokenKind::Colon,
                "context parameters require an explicit `: Type` annotation",
            );
            let ty = self.parse_type();
            if self.at(TokenKind::Equal) {
                self.advance();
                let _ = self.parse_expression();
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "context parameters cannot declare default values".into(),
                    span: Span::join(&parameter_start, &self.previous().span),
                });
            }
            let end = ty.span;
            self.leave_syntax();
            parameters.push(FunctionParameter {
                attributes: Vec::new(),
                name,
                ty: Some(ty),
                default: None,
                span: Span::join(&parameter_start, &end),
            });
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RParen, "expected `)` after `@:context` parameters")
            .span;
        (parameters, end)
    }

    fn parse_attributed_statement(&mut self) -> Stmt {
        let attributes = self.parse_attribute_list(true);

        let mut statement = self.parse_statement();
        match &mut statement {
            Stmt::Function {
                attributes: target,
                context_parameters,
                ..
            } => {
                for attr in &attributes {
                    if attr.name == "context" {
                        context_parameters.extend(attr.parameters.iter().cloned());
                    }
                }
                *target = attributes;
            }
            Stmt::Struct { attributes: target, .. }
            | Stmt::Enum { attributes: target, .. } => *target = attributes,
            _ => self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "attributes are supported only on functions, structs, enums, enum variants, parameters, and struct fields".to_string(),
                span: attributes
                    .first()
                    .map(|attribute| attribute.span)
                    .unwrap_or(self.current().span),
            }),
        }
        statement
    }

    fn skip_removed_dotted_header(&mut self, keyword: &str) -> Span {
        self.charge_syntax(1);
        let start = self.advance().span;
        let mut end = start;
        loop {
            if matches!(self.current().kind, TokenKind::Ident(_)) {
                self.charge_syntax(1);
                end = self.advance().span;
            } else {
                self.error_here(&format!("expected an identifier in {keyword} path"));
                break;
            }
            if !self.at(TokenKind::Dot) {
                break;
            }
            self.advance();
            if keyword == "import" && self.at(TokenKind::Star) {
                end = self.advance().span;
                break;
            }
        }
        Span::join(&start, &end)
    }

    fn parse_function(&mut self, exported: bool) -> Stmt {
        self.parse_function_declaration(exported, true)
    }

    fn parse_function_declaration(&mut self, exported: bool, has_body: bool) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance();
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected function name after `fn`");
                "<error>".to_string()
            }
        };
        let (type_parameters, bounds) = self.parse_generic_parameters();
        self.expect(TokenKind::LParen, "expected `(` after function name");
        let mut parameters = Vec::new();
        self.skip_newlines();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            let attributes = self.parse_attribute_list(false);
            self.charge_syntax(1);
            let parameter_start = self.current().span.clone();
            let name = match self.advance().kind {
                TokenKind::Ident(parameter) => parameter,
                _ => {
                    self.error_here("expected parameter name");
                    "<error>".to_string()
                }
            };
            let ty = if self.at(TokenKind::Colon) {
                self.advance();
                Some(self.parse_type())
            } else {
                None
            };
            let default = if self.at(TokenKind::Equal) {
                self.advance();
                Some(self.parse_expression())
            } else {
                None
            };
            let end = default
                .as_ref()
                .map(|expr| expr.span.clone())
                .or_else(|| ty.as_ref().map(|ty| ty.span.clone()))
                .unwrap_or_else(|| parameter_start.clone());
            self.leave_syntax();
            parameters.push(FunctionParameter {
                attributes,
                name,
                ty,
                default,
                span: Span::join(&parameter_start, &end),
            });
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.expect(TokenKind::RParen, "expected `)` after parameters");
        let return_type = if self.at(TokenKind::Minus) && self.peek().kind == TokenKind::Gt {
            self.advance();
            self.advance();
            Some(self.parse_type())
        } else {
            None
        };
        let body = if has_body {
            self.parse_block()
        } else {
            self.charge_syntax(1);
            Block {
                statements: Vec::new(),
                span: self.current().span,
            }
        };
        let span = Span::join(&start.span, &body.span);
        Stmt::Function {
            compiler_intrinsics: false,
            attributes: Vec::new(),
            exported,
            name,
            type_parameters,
            bounds,
            auto_bounds: Vec::new(),
            witnesses: Vec::new(),
            context_parameters: Vec::new(),
            parameters,
            return_type,
            body,
            span,
        }
    }

    fn parse_extend(&mut self) -> Stmt {
        let start = self.advance().span;
        let target = self.parse_type();
        let protocol = if self.at(TokenKind::Colon) {
            self.advance();
            Some(self.parse_type())
        } else {
            None
        };
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "expected `{` after extension type");
        self.skip_separators();
        let mut methods = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            if self.at_attribute() {
                let method = self.parse_attributed_statement();
                if !matches!(method, Stmt::Function { .. }) {
                    self.error_here("extension attributes must annotate a function");
                }
                methods.push(method);
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "type") {
                methods.push(self.parse_type_alias());
            } else if self.at_attribute() {
                let attributes = self.parse_attribute_list(false);
                if matches!(&self.current().kind, TokenKind::Ident(name) if name == "fn") {
                    if !self.enter_syntax(1, 0) {
                        break;
                    }
                    let mut method = self.parse_function_declaration(false, false);
                    if let Stmt::Function {
                        attributes: target, ..
                    } = &mut method
                    {
                        *target = attributes;
                    }
                    methods.push(method);
                    self.leave_syntax();
                } else {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "protocol attributes must annotate a function signature".into(),
                        span: attributes
                            .first()
                            .map_or(self.current().span, |attr| attr.span),
                    });
                }
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "fn") {
                methods.push(self.parse_function(false));
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "global") {
                self.advance();
                if matches!(&self.current().kind, TokenKind::Ident(name) if name == "var") {
                    methods.push(self.parse_property(true));
                    self.leave_syntax();
                    self.skip_separators();
                    continue;
                }
                if !matches!(&self.current().kind, TokenKind::Ident(name) if name == "fn") {
                    self.error_here("expected fn or var after global in an extension");
                    self.leave_syntax();
                    break;
                }
                methods.push(self.parse_function(true));
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "var") {
                methods.push(self.parse_property(false));
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "let") {
                methods.push(self.parse_let());
            } else {
                self.error_here("extend blocks accept fn, let constants and var computed properties; stored instance fields are not allowed");
                self.parse_statement();
            }
            self.leave_syntax();
            self.skip_separators();
        }
        let end = self.current().span;
        self.expect(TokenKind::RBrace, "expected `}` after extension members");
        Stmt::Extend {
            target,
            protocol,
            methods,
            span: Span::join(&start, &end),
        }
    }

    fn parse_auto_protocol(&mut self) -> Stmt {
        let auto_span = self.advance().span;
        let mut stmt = self.parse_protocol_with_auto(true);
        if let Stmt::Protocol { span, .. } = &mut stmt {
            *span = Span::join(&auto_span, span);
        }
        stmt
    }

    fn parse_protocol(&mut self) -> Stmt {
        self.parse_protocol_with_auto(false)
    }

    fn parse_protocol_with_auto(&mut self, auto: bool) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance().span;
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected protocol name");
                "<error>".into()
            }
        };
        let type_parameters = self.parse_type_parameter_names();
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "expected `{` after protocol name");
        self.skip_separators();
        let mut associated_types = Vec::new();
        let mut associated_type_spans = Vec::new();
        let mut methods = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if matches!(&self.current().kind, TokenKind::Ident(name) if name == "type") {
                self.advance();
                let assoc_token = self.advance();
                match assoc_token.kind {
                    TokenKind::Ident(name) => {
                        self.charge_syntax(1);
                        associated_types.push(name);
                        associated_type_spans.push(assoc_token.span);
                    }
                    _ => self.error_here("expected associated type name"),
                }
            } else if self.at_attribute() {
                let attributes = self.parse_attribute_list(false);
                if matches!(&self.current().kind, TokenKind::Ident(name) if name == "fn") {
                    if !self.enter_syntax(1, 0) {
                        break;
                    }
                    let mut method = self.parse_function_declaration(false, false);
                    if let Stmt::Function {
                        attributes: target, ..
                    } = &mut method
                    {
                        *target = attributes;
                    }
                    methods.push(method);
                    self.leave_syntax();
                } else {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "protocol attributes must annotate a function signature".into(),
                        span: attributes
                            .first()
                            .map_or(self.current().span, |attr| attr.span),
                    });
                }
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "fn") {
                if !self.enter_syntax(1, 0) {
                    break;
                }
                methods.push(self.parse_function_declaration(false, false));
                self.leave_syntax();
            } else {
                self.error_here("protocols accept associated types and function signatures");
                self.advance();
            }
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after protocol")
            .span;
        Stmt::Protocol {
            auto,
            name,
            type_parameters,
            associated_types,
            associated_type_spans,
            methods,
            span: Span::join(&start, &end),
        }
    }

    fn parse_property(&mut self, exported: bool) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance().span;
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected property name");
                "<error>".into()
            }
        };
        self.expect(
            TokenKind::Colon,
            "computed properties require an explicit type",
        );
        let ty = self.parse_type();
        self.skip_newlines();
        self.expect(
            TokenKind::LBrace,
            "expected `{` before computed property body",
        );
        self.skip_separators();
        let mut getter = None;
        let mut setter = None;
        let mut getter_instance = None;
        let mut setter_instance = None;
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            match self.advance().kind {
                TokenKind::Ident(accessor) if accessor == "get" => {
                    if getter.is_some() {
                        self.error_here("duplicate property getter");
                    }
                    self.skip_newlines();
                    let parameters = self.parse_accessor_parameters();
                    let instance = parameters.as_slice() == ["self"];
                    if !parameters.is_empty() && !instance {
                        self.error_here("getter must declare get() or get(self)");
                    }
                    getter_instance = Some(instance);
                    getter = Some(self.parse_block());
                }
                TokenKind::Ident(accessor) if accessor == "set" => {
                    if setter.is_some() {
                        self.error_here("duplicate property setter");
                    }
                    let parameters = self.parse_accessor_parameters();
                    let (instance, parameter) = match parameters.as_slice() {
                        [value] if value != "self" => (false, value.clone()),
                        [receiver, value] if receiver == "self" && value != "self" => {
                            (true, value.clone())
                        }
                        _ => {
                            self.error_here("setter must declare set(value) or set(self, value); a new-value parameter name is required");
                            (false, "<error>".into())
                        }
                    };
                    self.charge_syntax(1);
                    setter_instance = Some(instance);
                    self.skip_newlines();
                    setter = Some((parameter, self.parse_block()));
                }
                _ => {
                    self.error_here("expected get or set accessor");
                }
            }
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after property accessors")
            .span;
        if getter.is_none() {
            self.error_here("computed property requires a getter");
        }
        if getter_instance.is_some()
            && setter_instance.is_some()
            && getter_instance != setter_instance
        {
            self.error_here("getter and setter must both declare self, or both omit self");
        }
        Stmt::Property {
            exported,
            name,
            ty,
            instance: getter_instance.unwrap_or(false),
            getter: getter.unwrap_or(Block {
                statements: Vec::new(),
                span: start,
            }),
            setter,
            span: Span::join(&start, &end),
        }
    }

    fn parse_accessor_parameters(&mut self) -> Vec<String> {
        if !self.at(TokenKind::LParen) {
            self.error_here("accessors require an explicit parameter list: get(), get(self), set(value), or set(self, value)");
            return Vec::new();
        }
        self.advance();
        self.skip_newlines();
        let mut parameters = Vec::new();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::LBrace) && !self.at(TokenKind::Eof)
        {
            match self.advance().kind {
                TokenKind::Ident(name) => parameters.push(name),
                _ => {
                    self.error_here("expected an accessor parameter name");
                    break;
                }
            }
            self.skip_newlines();
            if !self.at(TokenKind::Comma) {
                break;
            }
            self.advance();
            self.skip_newlines();
        }
        if self.at(TokenKind::RParen) {
            self.advance();
        } else {
            self.error_here("expected `)` after accessor parameters");
        }
        parameters
    }

    fn parse_when(&mut self, start: Span) -> Expr {
        let value = self.parse_condition_expression();
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "expected `{` after when subject");
        self.skip_separators();
        let mut arms = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            self.charge_syntax(1);
            let arm_start = self.current().span;
            let pattern = if self.at(TokenKind::Dot) {
                self.advance();
                let variant = match self.advance().kind {
                    TokenKind::Ident(name) => name,
                    _ => {
                        self.error_here("expected variant name");
                        "<error>".into()
                    }
                };
                let mut payload = Vec::new();
                if self.at(TokenKind::LParen) {
                    self.advance();
                    self.skip_newlines();
                    while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
                        payload.push(self.parse_pattern());
                        self.skip_newlines();
                        if !self.at(TokenKind::Comma) {
                            break;
                        }
                        self.advance();
                        self.skip_newlines();
                        if self.at(TokenKind::RParen) {
                            break;
                        }
                    }
                    self.expect(TokenKind::RParen, "expected `)` after pattern");
                }
                WhenPattern::Variant {
                    name: variant,
                    payload,
                }
            } else if self.at(TokenKind::LParen) {
                self.advance();
                self.skip_newlines();
                let mut elements = Vec::new();
                let mut has_comma = false;
                while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
                    elements.push(self.parse_pattern());
                    self.skip_newlines();
                    if self.at(TokenKind::Comma) {
                        has_comma = true;
                        self.advance();
                        self.skip_newlines();
                        if self.at(TokenKind::RParen) {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                self.expect(TokenKind::RParen, "expected `)` after tuple pattern");
                if elements.len() == 1 && !has_comma {
                    match elements.pop().expect("single element") {
                        Pattern::Variant { name, payload, .. } => {
                            WhenPattern::Variant { name, payload }
                        }
                        Pattern::Tuple { elements, .. } => WhenPattern::Tuple { elements },
                        Pattern::Null(_) => WhenPattern::Null,
                        other => {
                            self.errors.push(ParseError {
                                kind: ParseErrorKind::Syntax,
                                message: "expected variant pattern, tuple pattern, `is Type`, `null`, or `else`".to_string(),
                                span: other.span(),
                            });
                            WhenPattern::Variant {
                                name: "<error>".into(),
                                payload: Vec::new(),
                            }
                        }
                    }
                } else {
                    WhenPattern::Tuple { elements }
                }
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "is") {
                self.advance();
                let ty = self.parse_when_pattern_type();
                WhenPattern::Is { ty }
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "null") {
                self.advance();
                WhenPattern::Null
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "else") {
                self.advance();
                WhenPattern::Else
            } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "_") {
                let tok = self.advance();
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "wildcard `_` is not allowed as a top-level `when` catch-all; use `else -> ...` instead".to_string(),
                    span: tok.span,
                });
                WhenPattern::Else
            } else {
                self.error_here(
                    "expected variant pattern such as .some(value), tuple pattern, type pattern `is Type`, `null`, or `else`",
                );
                if !self.at(TokenKind::Minus)
                    && !self.at(TokenKind::RBrace)
                    && !self.at(TokenKind::Eof)
                {
                    self.advance();
                }
                WhenPattern::Variant {
                    name: "<error>".into(),
                    payload: Vec::new(),
                }
            };
            let guard = if matches!(&self.current().kind, TokenKind::Ident(name) if name == "if") {
                let if_span = self.advance().span;
                if matches!(pattern, WhenPattern::Else) {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "`else` arm cannot have an `if` guard".to_string(),
                        span: if_span,
                    });
                }
                let saved = self.when_pattern_paren_depth.replace(0);
                let expr = self.parse_condition_expression();
                self.when_pattern_paren_depth = saved;
                Some(expr)
            } else {
                None
            };
            self.expect(TokenKind::Minus, "expected `->` after pattern");
            self.expect(TokenKind::Gt, "expected `->` after pattern");
            self.skip_newlines();
            let body = if self.at(TokenKind::LBrace) {
                self.parse_block()
            } else {
                if !self.enter_syntax(2, 0) {
                    break;
                }
                let expression = self.parse_expression();
                self.leave_syntax();
                Block {
                    span: expression.span,
                    statements: vec![Stmt::Expr(expression)],
                }
            };
            let span = Span::join(&arm_start, &body.span);
            self.leave_syntax();
            arms.push(WhenArm {
                pattern,
                guard,
                body,
                span,
            });
            if self.at(TokenKind::Comma) {
                self.advance();
            }
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after when arms")
            .span;
        Expr {
            kind: ExprKind::When {
                value: Box::new(value),
                arms,
            },
            span: Span::join(&start, &end),
        }
    }

    fn parse_pattern(&mut self) -> Pattern {
        if !self.enter_syntax(1, 1) {
            return Pattern::Wildcard(self.current().span);
        }
        let result = self.parse_pattern_inner();
        self.leave_syntax();
        result
    }

    fn parse_pattern_inner(&mut self) -> Pattern {
        if self.at(TokenKind::Dot) {
            let start = self.advance().span;
            let name_tok = self.advance();
            let (name, mut end) = match name_tok.kind {
                TokenKind::Ident(name) => (name, name_tok.span),
                _ => {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "expected variant name".to_string(),
                        span: name_tok.span,
                    });
                    ("<error>".to_string(), name_tok.span)
                }
            };
            let mut payload = Vec::new();
            if self.at(TokenKind::LParen) {
                self.advance();
                self.skip_newlines();
                while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
                    payload.push(self.parse_pattern());
                    self.skip_newlines();
                    if !self.at(TokenKind::Comma) {
                        break;
                    }
                    self.advance();
                    self.skip_newlines();
                    if self.at(TokenKind::RParen) {
                        break;
                    }
                }
                end = self
                    .expect(TokenKind::RParen, "expected `)` after variant pattern")
                    .span;
            }
            return Pattern::Variant {
                name,
                payload,
                span: Span::join(&start, &end),
            };
        }
        if self.at(TokenKind::LParen) {
            let start = self.advance().span.start;
            self.skip_newlines();
            if self.at(TokenKind::RParen) {
                let end = self.advance().span.end;
                return Pattern::Unit(Span { start, end });
            }
            let mut elements = Vec::new();
            let mut has_comma = false;
            while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
                elements.push(self.parse_pattern());
                self.skip_newlines();
                if self.at(TokenKind::Comma) {
                    has_comma = true;
                    self.advance();
                    self.skip_newlines();
                    if self.at(TokenKind::RParen) {
                        break;
                    }
                } else {
                    break;
                }
            }
            let end = self
                .expect(TokenKind::RParen, "expected `)` after tuple pattern")
                .span
                .end;
            if elements.len() == 1 && !has_comma {
                return elements.pop().expect("single parenthesized pattern");
            }
            return Pattern::Tuple {
                elements,
                span: Span { start, end },
            };
        }
        if self.at(TokenKind::Minus) {
            let minus = self.advance();
            let token = self.advance();
            let span = Span::join(&minus.span, &token.span);
            if let TokenKind::Integer(raw) = token.kind {
                let value = if raw == (i64::MAX as u64) + 1 {
                    i64::MIN
                } else if let Ok(pos) = i64::try_from(raw) {
                    -pos
                } else {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "integer literal in pattern exceeds Int".to_string(),
                        span,
                    });
                    0
                };
                return Pattern::Int(value, span);
            }
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "expected integer literal after `-` in pattern".to_string(),
                span,
            });
            return Pattern::Wildcard(span);
        }
        if matches!(self.current().kind, TokenKind::Integer(_)) {
            let token = self.advance();
            let TokenKind::Integer(raw) = token.kind else {
                unreachable!()
            };
            let value = match i64::try_from(raw) {
                Ok(v) => v,
                Err(_) => {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "integer literal in pattern exceeds Int".to_string(),
                        span: token.span,
                    });
                    0
                }
            };
            return Pattern::Int(value, token.span);
        }
        if matches!(self.current().kind, TokenKind::String(_)) {
            let token = self.advance();
            let TokenKind::String(value) = token.kind else {
                unreachable!()
            };
            return Pattern::String(value, token.span);
        }
        if matches!(self.current().kind, TokenKind::FormatString(_, _)) {
            let token = self.advance();
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "format strings cannot be used as patterns".to_string(),
                span: token.span,
            });
            return Pattern::Wildcard(token.span);
        }
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "null") {
            let token = self.advance();
            return Pattern::Null(token.span);
        }
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "true") {
            let token = self.advance();
            return Pattern::Bool(true, token.span);
        }
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "false") {
            let token = self.advance();
            return Pattern::Bool(false, token.span);
        }
        let mut pat_mutable = false;
        let mut pat_start = self.current().span.start;
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "var") {
            pat_start = self.advance().span.start;
            pat_mutable = true;
        }
        let token = self.advance();
        match token.kind {
            TokenKind::Ident(name) if name == "_" => {
                if pat_mutable {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "cannot mark wildcard `_` as `var`".to_string(),
                        span: Span {
                            start: pat_start,
                            end: token.span.end,
                        },
                    });
                }
                Pattern::Wildcard(token.span)
            }
            TokenKind::Ident(name) => Pattern::Binding {
                name,
                mutable: pat_mutable,
                span: if pat_mutable {
                    Span {
                        start: pat_start,
                        end: token.span.end,
                    }
                } else {
                    token.span
                },
            },
            _ => {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "expected pattern (variant, tuple, literal, binding, or `_`)".to_string(),
                    span: token.span,
                });
                Pattern::Wildcard(token.span)
            }
        }
    }

    fn parse_enum(&mut self) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance().span;
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected enum name");
                "<error>".into()
            }
        };
        let type_parameters = self.parse_type_parameter_names();
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "expected `{` after enum name");
        self.skip_separators();
        let mut variants = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            let variant_attributes = self.parse_attribute_list(false);
            self.charge_syntax(1);
            let token = self.advance();
            let name = match token.kind {
                TokenKind::Ident(name) => name,
                _ => {
                    self.error_here("expected variant name");
                    "<error>".into()
                }
            };
            let mut fields = Vec::new();
            let mut end_span = token.span;
            if self.at(TokenKind::LParen) {
                self.advance();
                self.skip_newlines();
                while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
                    fields.push(self.parse_type());
                    self.skip_newlines();
                    if !self.at(TokenKind::Comma) {
                        break;
                    }
                    self.advance();
                    self.skip_newlines();
                }
                end_span = self
                    .expect(TokenKind::RParen, "expected `)` after variant payload")
                    .span;
            }
            if variants
                .iter()
                .any(|v: &crate::ast::EnumVariant| v.name == name)
            {
                self.error_here("duplicate enum variant");
            }
            self.leave_syntax();
            variants.push(crate::ast::EnumVariant {
                attributes: variant_attributes,
                name,
                fields,
                span: Span::join(&token.span, &end_span),
            });
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
            } else if !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                self.error_here("expected `,` between enum variants");
            }
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after enum variants")
            .span;
        if variants.is_empty() {
            self.error_here("enum requires at least one variant");
        }
        Stmt::Enum {
            attributes: Vec::new(),
            exported: false,
            name,
            type_parameters,
            variants,
            span: Span::join(&start, &end),
        }
    }

    fn parse_struct(&mut self) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance().span;
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected name after struct");
                "<error>".into()
            }
        };
        let type_parameters = self.parse_type_parameter_names();
        self.skip_newlines();
        self.expect(TokenKind::LBrace, "expected `{` after struct name");
        let ty = self.parse_record_type_contents(start, RecordParseContext::NominalStructDeclaration);
        let span = ty.span;
        Stmt::Struct {
            attributes: Vec::new(),
            exported: false,
            name,
            type_parameters,
            ty,
            span,
        }
    }

    #[inline(always)]
    fn parse_record_type_contents(&mut self, start: Span, context: RecordParseContext) -> TypeExpr {
        if !self.enter_syntax(1, 0) {
            return TypeExpr {
                kind: TypeExprKind::Unit,
                span: self.current().span,
            };
        }
        let result = self.parse_record_type_contents_budgeted(start, context);
        self.leave_syntax();
        result
    }

    fn parse_record_type_contents_budgeted(
        &mut self,
        start: Span,
        context: RecordParseContext,
    ) -> TypeExpr {
        let mut fields = Vec::new();
        self.skip_separators();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            let attributes = if self.at_attribute() {
                let parsed = self.parse_attribute_list(false);
                if context == RecordParseContext::StructuralType
                    && let Some(first) = parsed.first()
                {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "field attributes are only allowed on nominal `struct` declarations, not structural record types"
                            .to_string(),
                        span: first.span,
                    });
                }
                parsed
            } else {
                Vec::new()
            };
            self.charge_syntax(1);
            let field_start = self.current().span.clone();
            let name = match self.advance().kind {
                TokenKind::Ident(name) => name,
                _ => {
                    self.error_here("expected record field name");
                    "<error>".to_string()
                }
            };
            self.expect(TokenKind::Colon, "expected `:` after record field name");
            let field_type = self.parse_type();
            let default = if self.at(TokenKind::Equal) {
                let eq_span = self.advance().span;
                let expr = self.parse_expression();
                if context == RecordParseContext::StructuralType {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "field default values are only allowed on nominal `struct` declarations, not structural record types"
                            .to_string(),
                        span: Span::join(&eq_span, &expr.span),
                    });
                }
                Some(expr)
            } else {
                None
            };
            let end_span = default
                .as_ref()
                .map_or(field_type.span, |expr| expr.span);
            let span = Span::join(&field_start, &end_span);
            self.leave_syntax();
            fields.push(TypeField {
                attributes,
                name,
                ty: field_type,
                default,
                span,
            });
            if self.at(TokenKind::Comma) {
                self.advance();
            }
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after record type")
            .span;
        TypeExpr {
            kind: TypeExprKind::Record(fields),
            span: Span::join(&start, &end),
        }
    }

    fn parse_type_alias(&mut self) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance();
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected type name after `type`");
                "<error>".to_string()
            }
        };
        let type_parameters = self.parse_type_parameter_names();
        self.expect(TokenKind::Equal, "expected `=` after type name");
        let ty = self.parse_type();
        let span = Span::join(&start.span, &ty.span);
        Stmt::TypeAlias {
            exported: false,
            name,
            type_parameters,
            ty,
            span,
        }
    }

    fn parse_type_parameter_names(&mut self) -> Vec<String> {
        let (parameters, bounds) = self.parse_generic_parameters();
        for bound in bounds {
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "protocol bounds are currently supported on functions only".into(),
                span: bound.protocol.span,
            });
        }
        parameters
    }

    fn parse_generic_parameters(&mut self) -> (Vec<String>, Vec<crate::ast::ProtocolBound>) {
        if !self.at(TokenKind::Lt) {
            return (Vec::new(), Vec::new());
        }
        self.advance();
        let mut parameters = Vec::new();
        let mut bounds = Vec::new();
        while !self.at(TokenKind::Gt) && !self.at(TokenKind::Eof) {
            match self.advance().kind {
                TokenKind::Ident(name) => {
                    if parameters.contains(&name) {
                        self.errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: format!("duplicate type parameter `{name}`"),
                            span: self.previous().span,
                        });
                    } else {
                        self.charge_syntax(1);
                        parameters.push(name.clone());
                    }
                    if self.at(TokenKind::Colon) {
                        self.advance();
                        loop {
                            if !self.enter_syntax(1, 0) {
                                break;
                            }
                            self.charge_syntax(1);
                            let protocol = self.parse_type();
                            self.leave_syntax();
                            bounds.push(crate::ast::ProtocolBound {
                                parameter: name.clone(),
                                protocol,
                            });
                            if !self.at(TokenKind::Plus) {
                                break;
                            }
                            self.advance();
                        }
                    }
                }
                _ => self.error_here("expected type parameter name"),
            }
            if self.at(TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(TokenKind::Gt, "expected `>` after type parameters");
        (parameters, bounds)
    }

    fn parse_if_let_clauses(&mut self) -> Vec<IfLetClause> {
        let mut clauses = Vec::new();
        while !self.at(TokenKind::LBrace) && !self.at(TokenKind::Eof) {
            if matches!(&self.current().kind, TokenKind::Ident(name) if name == "let") {
                let clause_start = self.advance().span;
                self.charge_syntax(1);
                let pattern = self.parse_pattern();
                self.expect(TokenKind::Equal, "expected `=` after pattern in `let` clause");
                let value = self.parse_condition_expression();
                let span = Span::join(&clause_start, &value.span);
                clauses.push(IfLetClause::Let {
                    pattern,
                    value,
                    span,
                });
            } else {
                let expr = self.parse_condition_expression();
                clauses.push(IfLetClause::Condition(expr));
            }
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        clauses
    }

    fn parse_if(&mut self, start: Span) -> Expr {
        let is_if_let = matches!(&self.current().kind, TokenKind::Ident(name) if name == "let");
        let (clauses, condition) = if is_if_let {
            (Some(self.parse_if_let_clauses()), None)
        } else {
            (None, Some(self.parse_condition_expression()))
        };
        let then_block = self.parse_block();

        // Separators belong to this conditional only if they introduce an
        // else. In particular, a new line starting with '(' or '-' must not
        // turn into a call or subtraction on the preceding conditional.
        let checkpoint = self.index;
        self.skip_separators();
        let else_block = if matches!(self.current().kind, TokenKind::Ident(ref name) if name == "else")
        {
            self.advance();
            self.skip_newlines();
            if matches!(self.current().kind, TokenKind::Ident(ref name) if name == "if") {
                // Account for the synthetic block, expression statement and
                // nested primary. Postfix/infix operators bind to the whole chain.
                if !self.enter_syntax(3, 1) {
                    return self.budget_unit();
                }
                let nested_start = self.advance().span;
                let nested_if = self.parse_if(nested_start);
                self.leave_syntax();
                Some(Block {
                    span: nested_if.span,
                    statements: vec![Stmt::Expr(nested_if)],
                })
            } else {
                Some(self.parse_block())
            }
        } else {
            self.index = checkpoint;
            None
        };
        let end = else_block.as_ref().unwrap_or(&then_block).span;
        let kind = if let Some(clauses) = clauses {
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            }
        } else {
            ExprKind::If {
                condition: Box::new(condition.expect("if condition")),
                then_block,
                else_block,
            }
        };
        Expr {
            kind,
            span: Span::join(&start, &end),
        }
    }

    fn parse_while(&mut self) -> Stmt {
        let start = self.advance();
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "let") {
            let clauses = self.parse_if_let_clauses();
            let body = self.parse_block();
            let span = Span::join(&start.span, &body.span);
            return Stmt::WhileLet {
                clauses,
                body,
                span,
            };
        }
        let condition = self.parse_condition_expression();
        let body = self.parse_block();
        let span = Span::join(&start.span, &body.span);
        Stmt::While {
            condition,
            body,
            span,
        }
    }

    fn parse_let(&mut self) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance();
        let mutable = matches!(start.kind, TokenKind::Ident(ref name) if name == "var");
        if self.at(TokenKind::Dot) && matches!(self.peek().kind, TokenKind::LBrace) {
            if mutable {
                self.error_here("module destructuring requires `let`, not `var`");
            }
            self.advance();
            self.advance();
            let mut names = Vec::new();
            self.skip_newlines();
            while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                let token = self.advance();
                match token.kind {
                    TokenKind::Ident(name) => {
                        self.charge_syntax(1);
                        names.push((name, token.span));
                    }
                    _ => {
                        self.errors.push(ParseError {
                            kind: ParseErrorKind::Syntax,
                            message: "expected member name in destructuring pattern".to_string(),
                            span: token.span,
                        });
                        break;
                    }
                }
                self.skip_newlines();
                if self.at(TokenKind::Comma) {
                    self.advance();
                    self.skip_newlines();
                } else {
                    break;
                }
            }
            self.expect(TokenKind::RBrace, "expected `}` after destructuring pattern");
            self.expect(TokenKind::Equal, "expected `=` after destructuring pattern");
            let value = self.parse_expression();
            let span = Span::join(&start.span, &value.span);
            return Stmt::LetDestructure { names, value, span };
        }
        if self.at(TokenKind::LParen) {
            let pattern = self.parse_tuple_pattern();
            let type_annotation = if self.at(TokenKind::Colon) {
                self.advance();
                Some(self.parse_type())
            } else {
                None
            };
            self.expect(TokenKind::Equal, "expected `=` after tuple destructuring pattern");
            let value = self.parse_expression();
            let span = Span::join(&start.span, &value.span);
            return Stmt::LetTuple {
                mutable,
                pattern,
                type_annotation,
                value,
                span,
            };
        }
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected variable name");
                "<error>".to_string()
            }
        };
        let type_annotation = if self.at(TokenKind::Colon) {
            self.advance();
            Some(self.parse_type())
        } else {
            None
        };
        self.expect(TokenKind::Equal, "expected `=` after variable name");
        let value = self.parse_expression();
        let span = Span::join(&start.span, &value.span);
        Stmt::Let {
            mutable,
            name,
            type_annotation,
            value,
            span,
        }
    }

    fn parse_tuple_pattern(&mut self) -> TuplePattern {
        if !self.enter_syntax(1, 1) {
            return TuplePattern::Wildcard(self.current().span);
        }
        let result = self.parse_tuple_pattern_inner();
        self.leave_syntax();
        result
    }

    fn parse_tuple_pattern_inner(&mut self) -> TuplePattern {
        if self.at(TokenKind::LParen) {
            let start = self.advance().span.start;
            self.skip_newlines();
            if self.at(TokenKind::RParen) {
                let end = self.advance().span.end;
                return TuplePattern::Unit(Span { start, end });
            }
            let mut elements = Vec::new();
            let mut has_comma = false;
            while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
                elements.push(self.parse_tuple_pattern());
                self.skip_newlines();
                if self.at(TokenKind::Comma) {
                    has_comma = true;
                    self.advance();
                    self.skip_newlines();
                    if self.at(TokenKind::RParen) {
                        break;
                    }
                } else {
                    break;
                }
            }
            let end = self
                .expect(TokenKind::RParen, "expected `)` after tuple pattern")
                .span
                .end;
            if elements.len() == 1 && !has_comma {
                return elements.pop().expect("single parenthesized pattern");
            }
            return TuplePattern::Tuple {
                elements,
                span: Span { start, end },
            };
        }
        let mut pat_mutable = false;
        let mut pat_start = self.current().span.start;
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "var") {
            pat_start = self.advance().span.start;
            pat_mutable = true;
        }
        let token = self.advance();
        match token.kind {
            TokenKind::Ident(name) if name == "_" => {
                if pat_mutable {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "cannot mark wildcard `_` as `var`".to_string(),
                        span: Span {
                            start: pat_start,
                            end: token.span.end,
                        },
                    });
                }
                TuplePattern::Wildcard(token.span)
            }
            TokenKind::Ident(name) => TuplePattern::Ident {
                name,
                mutable: pat_mutable,
                span: if pat_mutable {
                    Span {
                        start: pat_start,
                        end: token.span.end,
                    }
                } else {
                    token.span
                },
            },
            _ => {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "expected variable name, `_`, or tuple pattern".to_string(),
                    span: token.span,
                });
                TuplePattern::Wildcard(token.span)
            }
        }
    }

    fn parse_global(&mut self) -> Stmt {
        self.charge_syntax(1);
        let start = self.advance();
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "enum" || name == "type")
        {
            let mut declaration = if matches!(&self.current().kind, TokenKind::Ident(name) if name == "enum")
            {
                self.parse_enum()
            } else {
                self.parse_type_alias()
            };
            match &mut declaration {
                Stmt::Enum { exported, .. } | Stmt::TypeAlias { exported, .. } => *exported = true,
                _ => unreachable!("type declaration parser returned a different statement"),
            }
            return declaration;
        }
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "struct") {
            let mut declaration = self.parse_struct();
            if let Stmt::Struct { exported, .. } = &mut declaration {
                *exported = true;
            }
            return declaration;
        }
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "fn") {
            return self.parse_function(true);
        }
        let mutable = match &self.current().kind {
            TokenKind::Ident(name) if name == "let" || name == "var" => {
                let mutable = name == "var";
                self.advance();
                mutable
            }
            _ => {
                self.error_here("expected `let`, `var`, `fn`, `struct`, `enum`, or `type` after `global`; use `global let` for a fixed binding or `global var` for a reassignable binding");
                false
            }
        };
        let name = match self.advance().kind {
            TokenKind::Ident(name) => name,
            _ => {
                self.error_here("expected global variable name");
                "<error>".to_string()
            }
        };
        let type_annotation = if self.at(TokenKind::Colon) {
            self.advance();
            Some(self.parse_type())
        } else {
            None
        };
        let value = if self.at(TokenKind::Equal) {
            self.advance();
            Some(self.parse_expression())
        } else {
            None
        };
        if type_annotation.is_none() && value.is_none() {
            self.error_here("a global requires a type or initializer");
        }
        if !mutable && value.is_none() {
            self.error_here(
                "`global let` requires an initializer; use `global var` for delayed initialization",
            );
        }
        let end = value
            .as_ref()
            .map(|value| value.span.clone())
            .or_else(|| type_annotation.as_ref().map(|ty| ty.span.clone()))
            .unwrap_or_else(|| start.span.clone());
        Stmt::Global {
            mutable,
            name,
            type_annotation,
            value,
            span: Span::join(&start.span, &end),
        }
    }

    fn parse_when_pattern_type(&mut self) -> TypeExpr {
        let saved = self.when_pattern_paren_depth.replace(0);
        let ty = self.parse_type();
        self.when_pattern_paren_depth = saved;
        ty
    }

    #[inline(always)]
    fn parse_type(&mut self) -> TypeExpr {
        if !self.enter_syntax(0, 4) {
            return TypeExpr {
                kind: TypeExprKind::Unit,
                span: self.current().span,
            };
        }
        let result = self.parse_type_inner();
        self.leave_syntax();
        result
    }

    fn parse_type_inner(&mut self) -> TypeExpr {
        let first = self.parse_type_atom();
        if !self.at(TokenKind::Pipe) {
            return first;
        }
        let start = first.span;
        let mut alternatives = vec![first];
        while self.at(TokenKind::Pipe) {
            self.advance();
            alternatives.push(self.parse_type_atom());
        }
        let span = Span::join(
            &start,
            &alternatives.last().expect("union has alternatives").span,
        );
        self.wrap_syntax(1);
        TypeExpr {
            kind: TypeExprKind::Union(alternatives),
            span,
        }
    }

    #[inline(always)]
    fn parse_type_atom(&mut self) -> TypeExpr {
        if !self.enter_syntax(1, 0) {
            return TypeExpr {
                kind: TypeExprKind::Unit,
                span: self.current().span,
            };
        }
        let result = self.parse_type_atom_budgeted();
        self.leave_syntax();
        result
    }

    fn parse_type_atom_budgeted(&mut self) -> TypeExpr {
        if self.at_attribute() {
            return self.parse_context_function_type();
        }
        self.parse_type_atom_core()
    }

    fn parse_context_function_type(&mut self) -> TypeExpr {
        let start = self.advance().span;
        let colon = self.advance().span;
        let token = self.advance();
        let name_span = token.span;
        let name = match token.kind {
            TokenKind::Ident(name) => {
                if name_span.start != colon.end {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "whitespace is not allowed between `@:` and attribute name"
                            .to_string(),
                        span: Span::join(&start, &name_span),
                    });
                }
                name
            }
            _ => {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "expected `context` after `@:` in function type".to_string(),
                    span: name_span,
                });
                return TypeExpr {
                    kind: TypeExprKind::Named("<error>".into()),
                    span: Span::join(&start, &name_span),
                };
            }
        };
        if name != "context" {
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: format!(
                    "only `@:context(...)` is supported on function types, found `@:{name}`"
                ),
                span: Span::join(&start, &name_span),
            });
            return TypeExpr {
                kind: TypeExprKind::Named("<error>".into()),
                span: Span::join(&start, &name_span),
            };
        }
        if self.at(TokenKind::LParen) {
            let lparen_span = self.current().span;
            if lparen_span.start != name_span.end {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "attribute arguments require tight parentheses `@:context(...)` without whitespace before `(`"
                        .to_string(),
                    span: lparen_span,
                });
            }
        }
        self.expect(TokenKind::LParen, "expected `(` after `@:context`");
        if let Some(depth) = &mut self.when_pattern_paren_depth {
            *depth += 1;
        }
        let mut contexts = Vec::new();
        self.skip_newlines();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) && self.budget_error.is_none()
        {
            self.charge_syntax(1);
            contexts.push(self.parse_type());
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        let rparen_span = self
            .expect(TokenKind::RParen, "expected `)` after `@:context` types")
            .span;
        if let Some(depth) = &mut self.when_pattern_paren_depth {
            *depth = depth.saturating_sub(1);
        }
        let attr_span = Span::join(&start, &rparen_span);
        if contexts.is_empty() {
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "@:context(...) in function type requires at least one context type"
                    .to_string(),
                span: attr_span,
            });
        } else if contexts.len() > u8::MAX as usize {
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "too many `@:context` types (maximum 255)".to_string(),
                span: attr_span,
            });
        }
        if self.at_attribute() {
            self.errors.push(ParseError {
                kind: ParseErrorKind::Syntax,
                message: "duplicate `@:context(...)` on function type; combine context types into a single `@:context(...)` list".to_string(),
                span: self.current().span,
            });
            return self.parse_type_atom();
        }
        let mut ty = self.parse_type_atom_core();
        match &mut ty.kind {
            TypeExprKind::Function {
                contexts: fn_contexts,
                ..
            } => {
                if !fn_contexts.is_empty() {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: "duplicate `@:context(...)` on function type; combine context types into a single `@:context(...)` list".to_string(),
                        span: Span::join(&start, &ty.span),
                    });
                } else {
                    *fn_contexts = contexts;
                }
                ty.span = Span::join(&start, &ty.span);
                ty
            }
            _ => {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "`@:context(...)` in a type annotation must be followed by a function type such as `(Args) -> Return`".to_string(),
                    span: Span::join(&start, &ty.span),
                });
                TypeExpr {
                    kind: TypeExprKind::Named("<error>".into()),
                    span: Span::join(&start, &ty.span),
                }
            }
        }
    }

    fn parse_type_atom_core(&mut self) -> TypeExpr {
        let errors = self.errors.len();
        let mut ty = self.parse_type_base();
        // An invalid atom cannot become a type application. In speculative
        // call parsing, continuing would turn comparison siblings into nesting.
        if self.errors.len() != errors {
            return ty;
        }
        while self.budget_error.is_none() {
            let checkpoint = self.index;
            if self.at(TokenKind::Dot) {
                if self.peek().kind == TokenKind::LParen {
                    let start = ty.span;
                    self.advance();
                    let mut fn_ty = self.parse_parenthesized_type(start, true);
                    match &mut fn_ty.kind {
                        TypeExprKind::Function { receiver, .. } => {
                            *receiver = Some(Box::new(ty));
                        }
                        _ => {
                            self.error_here(
                                "expected `-> ReturnType` after receiver function parameter list",
                            );
                        }
                    }
                    ty = fn_ty;
                    break;
                }
                let valid_member = matches!(self.peek().kind, TokenKind::Ident(_));
                ty = self.parse_type_member(ty);
                if !valid_member {
                    break;
                }
            } else if self.at(TokenKind::Lt) {
                ty = self.parse_type_application(ty);
            } else {
                break;
            }
            if self.index == checkpoint {
                break;
            }
        }
        self.parse_nullable_type(ty)
    }

    fn parse_type_base(&mut self) -> TypeExpr {
        let start = self.current().span;
        if self.at(TokenKind::LParen) {
            self.parse_parenthesized_type(start, false)
        } else if matches!(&self.current().kind, TokenKind::Ident(name) if name == "Fn")
            && matches!(self.peek().kind, TokenKind::LParen)
        {
            self.advance();
            let ty = self.parse_parenthesized_type(start, true);
            if !matches!(ty.kind, TypeExprKind::Function { .. }) {
                self.error_here("expected `-> ReturnType` after `Fn(...)` parameter list");
            }
            ty
        } else if self.at(TokenKind::At) {
            self.advance();
            let token = self.advance();
            let TokenKind::Ident(name) = token.kind else {
                self.error_here("expected module or anchor name after `@` in type");
                return TypeExpr {
                    kind: TypeExprKind::Named("<error>".into()),
                    span: Span::join(&start, &token.span),
                };
            };
            self.wrap_syntax(1);
            TypeExpr {
                kind: TypeExprKind::Named(format!("@{name}")),
                span: Span::join(&start, &token.span),
            }
        } else if self.at(TokenKind::Dot) && matches!(self.peek().kind, TokenKind::LBrace) {
            self.advance();
            self.advance();
            self.parse_record_type_contents(start, RecordParseContext::StructuralType)
        } else {
            self.parse_named_type()
        }
    }

    fn parse_named_type(&mut self) -> TypeExpr {
        let token = self.advance();
        let TokenKind::Ident(name) = token.kind else {
            self.error_here("expected type name");
            return TypeExpr {
                kind: TypeExprKind::Named("<error>".into()),
                span: token.span,
            };
        };
        self.wrap_syntax(1);
        TypeExpr {
            kind: TypeExprKind::Named(name),
            span: token.span,
        }
    }

    fn parse_parenthesized_type(&mut self, start: Span, require_arrow: bool) -> TypeExpr {
        self.advance();
        if let Some(depth) = &mut self.when_pattern_paren_depth {
            *depth += 1;
        }
        let mut parameters = Vec::new();
        let mut comma = false;
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            parameters.push(self.parse_type());
            if !self.at(TokenKind::Comma) {
                break;
            }
            comma = true;
            self.advance();
        }
        let end = self
            .expect(TokenKind::RParen, "expected `)` after type")
            .span;
        if let Some(depth) = &mut self.when_pattern_paren_depth {
            *depth = depth.saturating_sub(1);
        }
        if self.at(TokenKind::Minus) && self.peek().kind == TokenKind::Gt {
            if !require_arrow && self.when_pattern_paren_depth == Some(0) {
                let saved_index = self.index;
                let saved_errors = self.errors.len();
                let saved_warnings = self.warnings.len();
                self.advance();
                self.advance();
                let result = self.parse_type();
                if self.budget_error.is_some()
                    || (self.errors.len() == saved_errors
                        && self.at(TokenKind::Minus)
                        && self.peek().kind == TokenKind::Gt)
                {
                    let span = Span::join(&start, &result.span);
                    return TypeExpr {
                        kind: TypeExprKind::Function {
                            contexts: Vec::new(),
                            receiver: None,
                            parameters,
                            result: Box::new(result),
                        },
                        span,
                    };
                }
                self.index = saved_index;
                self.errors.truncate(saved_errors);
                self.warnings.truncate(saved_warnings);
            } else {
                self.advance();
                self.advance();
                let result = self.parse_type();
                let span = Span::join(&start, &result.span);
                return TypeExpr {
                    kind: TypeExprKind::Function {
                        contexts: Vec::new(),
                        receiver: None,
                        parameters,
                        result: Box::new(result),
                    },
                    span,
                };
            }
        }
        let kind = if parameters.is_empty() {
            TypeExprKind::Unit
        } else if parameters.len() == 1 && !comma {
            parameters.remove(0).kind
        } else {
            TypeExprKind::Tuple(parameters)
        };
        TypeExpr {
            kind,
            span: Span::join(&start, &end),
        }
    }

    fn parse_type_member(&mut self, ty: TypeExpr) -> TypeExpr {
        self.advance();
        self.charge_syntax(1);
        let member = self.advance();
        let TokenKind::Ident(name) = member.kind else {
            self.error_here("expected type member after `.`");
            return ty;
        };
        let span = Span::join(&ty.span, &member.span);
        if !self.wrap_syntax(1) {
            return ty;
        }
        TypeExpr {
            kind: TypeExprKind::Member {
                object: Box::new(ty),
                name,
            },
            span,
        }
    }

    fn parse_type_application(&mut self, ty: TypeExpr) -> TypeExpr {
        fn append_name(ty: &TypeExpr, name: &mut String) -> bool {
            match &ty.kind {
                TypeExprKind::Named(segment) => name.push_str(segment),
                TypeExprKind::Member {
                    object,
                    name: segment,
                } => {
                    if !append_name(object, name) {
                        return false;
                    }
                    name.push('.');
                    name.push_str(segment);
                }
                _ => return false,
            }
            true
        }
        let mut name = String::new();
        if !append_name(&ty, &mut name) {
            self.error_here("type arguments require a named type");
            return ty;
        }
        self.advance();
        let mut arguments = Vec::new();
        while !self.at(TokenKind::Gt) && !self.at(TokenKind::Eof) {
            arguments.push(self.parse_type());
            if self.at(TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        let end = self.expect(TokenKind::Gt, "expected `>` after type arguments");
        if !self.charge_syntax(1) || !self.wrap_syntax(1) {
            return ty;
        }
        TypeExpr {
            kind: TypeExprKind::Applied { name, arguments },
            span: Span::join(&ty.span, &end.span),
        }
    }

    fn parse_nullable_type(&mut self, mut ty: TypeExpr) -> TypeExpr {
        let mut nullable_suffixes = 0usize;
        while self.at(TokenKind::Question) {
            let end = self.advance();
            nullable_suffixes += 1;
            if nullable_suffixes == 1 {
                let span = Span::join(&ty.span, &end.span);
                if !self.wrap_syntax(1) {
                    return ty;
                }
                ty = TypeExpr {
                    kind: TypeExprKind::Nullable(Box::new(ty)),
                    span,
                };
            } else {
                self.charge_syntax(1);
                self.warnings.push(SyntaxWarning {
                    message: "repeated `?` is normalized to one Optional layer; write `Optional<Optional<T>>` for nested optionals".into(),
                    span: end.span,
                });
                ty.span.end = end.span.end;
            }
        }
        ty
    }

    #[inline(always)]
    fn parse_expression(&mut self) -> Expr {
        self.parse_expression_mode(true)
    }

    #[inline(always)]
    fn parse_condition_expression(&mut self) -> Expr {
        self.parse_expression_mode(false)
    }

    #[inline(always)]
    fn parse_expression_mode(&mut self, allow_trailing_block: bool) -> Expr {
        if !self.enter_syntax(0, 4) {
            return self.budget_unit();
        }
        let result = self.parse_expression_mode_budgeted(allow_trailing_block);
        self.leave_syntax();
        result
    }

    fn parse_expression_mode_budgeted(&mut self, allow_trailing_block: bool) -> Expr {
        // Pending operators own their left operand and its height. No spans,
        // addresses, or movable AST values are used as metadata identities.
        let mut pending: Vec<PendingInfix> = Vec::new();
        let mut operand = self.parse_operand(allow_trailing_block);
        while self.budget_error.is_none() {
            if let Some(mode) = self.current_type_test_mode() {
                while pending
                    .last()
                    .is_some_and(|previous| previous.operator.precedence >= 6)
                {
                    operand = self.reduce_infix(pending.pop().expect("pending operator"), operand);
                    if self.budget_error.is_some() {
                        break;
                    }
                }
                if self.budget_error.is_some() {
                    break;
                }
                self.advance();
                let ty = self.parse_type();
                let ty_height = self.construction.take_height();
                self.construction.set_height(operand.height.max(ty_height));
                if !self.wrap_syntax(1) {
                    break;
                }
                let span = Span::join(&operand.expression.span, &ty.span);
                let height = self.construction.take_height();
                operand = Operand {
                    expression: Expr {
                        kind: ExprKind::Cast {
                            value: Box::new(operand.expression),
                            ty,
                            mode,
                        },
                        span,
                    },
                    height,
                };
                continue;
            }
            let Some(operator) = self.current_infix() else {
                break;
            };
            while pending.last().is_some_and(|previous| {
                previous.operator.precedence > operator.precedence
                    || (previous.operator.precedence == operator.precedence
                        && !operator.right_associative())
            }) {
                operand = self.reduce_infix(pending.pop().expect("pending operator"), operand);
                if self.budget_error.is_some() {
                    break;
                }
            }
            if self.budget_error.is_some() {
                break;
            }
            if pending.len() == crate::limits::MAX_SYNTAX_DEPTH {
                self.reject_budget(ParseErrorKind::SyntaxDepthBudget);
                break;
            }
            self.advance();
            if operator.binary.is_none() {
                self.advance();
            } // `?:`
            if matches!(operator.binary, Some(BinaryOp::And | BinaryOp::Or)) {
                self.skip_newlines();
            }
            pending.push(PendingInfix {
                operator,
                left: operand,
            });
            // Only the first operand may consume the caller's trailing block.
            operand = self.parse_operand(false);
        }
        while self.budget_error.is_none() {
            let Some(operator) = pending.pop() else {
                break;
            };
            operand = self.reduce_infix(operator, operand);
        }
        self.construction.set_height(operand.height);
        operand.expression
    }

    fn current_type_test_mode(&self) -> Option<CastMode> {
        match &self.current().kind {
            TokenKind::Ident(name) if name == "is" => Some(CastMode::Is),
            TokenKind::BangIs => Some(CastMode::IsNot),
            _ => None,
        }
    }

    fn current_infix(&self) -> Option<Infix> {
        use BinaryOp as B;
        use TokenKind as T;
        let (binary, precedence) = match self.current().kind {
            T::Colon => (Some(B::Colon), 1),
            T::Question if matches!(self.peek().kind, T::Colon) => (None, 2),
            T::OrOr => (Some(B::Or), 3),
            T::AndAnd => (Some(B::And), 4),
            T::EqualEqual => (Some(B::Equal), 5),
            T::BangEqual => (Some(B::NotEqual), 5),
            T::Lt => (Some(B::Less), 6),
            T::LessEqual => (Some(B::LessEqual), 6),
            T::Gt => (Some(B::Greater), 6),
            T::GreaterEqual => (Some(B::GreaterEqual), 6),
            T::Plus => (Some(B::Add), 7),
            T::Minus if self.peek().kind != T::Gt => (Some(B::Subtract), 7),
            T::Star => (Some(B::Multiply), 8),
            T::Slash => (Some(B::Divide), 8),
            T::Percent => (Some(B::Remainder), 8),
            _ => return None,
        };
        Some(Infix { binary, precedence })
    }

    fn parse_operand(&mut self, allow_trailing_block: bool) -> Operand {
        let expression = self.parse_unary(allow_trailing_block);
        Operand {
            expression,
            height: self.construction.take_height(),
        }
    }

    fn reduce_infix(&mut self, pending: PendingInfix, right: Operand) -> Operand {
        self.construction
            .set_height(pending.left.height.max(right.height));
        if !self.wrap_syntax(1) {
            return pending.left;
        }
        let span = Span::join(&pending.left.expression.span, &right.expression.span);
        let kind = if let Some(op) = pending.operator.binary {
            ExprKind::Binary {
                left: Box::new(pending.left.expression),
                op,
                right: Box::new(right.expression),
            }
        } else {
            ExprKind::Elvis {
                value: Box::new(pending.left.expression),
                fallback: Box::new(right.expression),
            }
        };
        Operand {
            expression: Expr { kind, span },
            height: self.construction.take_height(),
        }
    }

    #[inline(always)]
    fn parse_unary(&mut self, allow_trailing_block: bool) -> Expr {
        if !self.enter_syntax(0, 0) {
            return self.budget_unit();
        }
        let result = self.parse_unary_budgeted(allow_trailing_block);
        self.leave_syntax();
        result
    }

    fn parse_unary_budgeted(&mut self, allow_trailing_block: bool) -> Expr {
        let mut prefixes = Vec::new();
        while self.at(TokenKind::Bang) || self.at(TokenKind::Minus) {
            if prefixes.len() == crate::limits::MAX_SYNTAX_DEPTH {
                self.reject_budget(ParseErrorKind::SyntaxDepthBudget);
                return self.budget_unit();
            }
            let token = self.advance();
            prefixes.push((matches!(token.kind, TokenKind::Bang), token.span));
        }
        let mut expression = self.parse_postfix(allow_trailing_block);
        for (not, start) in prefixes.into_iter().rev() {
            if !self.wrap_syntax(1) {
                break;
            }
            expression = Self::prefix_expression(expression, not, start);
        }
        expression
    }

    fn prefix_expression(value: Expr, not: bool, start: Span) -> Expr {
        let span = Span::join(&start, &value.span);
        let kind = if not {
            ExprKind::Not(Box::new(value))
        } else {
            ExprKind::UnaryMinus(Box::new(value))
        };
        Expr { kind, span }
    }

    #[inline(always)]
    fn parse_postfix(&mut self, allow_trailing_block: bool) -> Expr {
        if !self.enter_syntax(0, 0) {
            return self.budget_unit();
        }
        let result = self.parse_postfix_budgeted(allow_trailing_block);
        self.leave_syntax();
        result
    }

    fn parse_postfix_budgeted(&mut self, allow_trailing_block: bool) -> Expr {
        let mut expression = self.parse_primary();
        while self.budget_error.is_none() {
            let Some(operator) = self.next_postfix(&expression, allow_trailing_block) else {
                break;
            };
            let checkpoint = self.index;
            expression = self.apply_postfix(expression, operator, allow_trailing_block);
            if self.index == checkpoint {
                break;
            }
        }
        expression
    }

    fn next_postfix(&mut self, receiver: &Expr, allow_trailing_block: bool) -> Option<Postfix> {
        let bare_conditional = if matches!(self.previous().kind, TokenKind::RBrace) {
            match receiver.kind {
                ExprKind::If { .. } | ExprKind::IfLet { .. } => Some("if"),
                ExprKind::When { .. } => Some("when"),
                _ => None,
            }
        } else {
            None
        };
        if bare_conditional.is_none() {
            self.skip_member_continuation_newlines();
        }
        if self.at(TokenKind::Dot) {
            if matches!(self.peek().kind, TokenKind::LBrace) {
                if let Some(keyword) = bare_conditional {
                    self.error_here(&format!(
                        "wrap `{keyword}` in parentheses before member access, e.g. `({keyword} ...).member`"
                    ));
                }
                return Some(Postfix::Record);
            }
            if matches!(self.peek().kind, TokenKind::Ident(_) | TokenKind::Integer(_)) {
                if let Some(keyword) = bare_conditional {
                    self.error_here(&format!(
                        "wrap `{keyword}` in parentheses before member access, e.g. `({keyword} ...).member`"
                    ));
                }
                return Some(Postfix::Member { safe: false });
            }
        }
        if self.at(TokenKind::Question) && matches!(self.peek().kind, TokenKind::Dot) {
            if let Some(keyword) = bare_conditional {
                self.error_here(&format!(
                    "wrap `{keyword}` in parentheses before member access, e.g. `({keyword} ...).member`"
                ));
            }
            return Some(Postfix::Member { safe: true });
        }
        if matches!(&self.current().kind, TokenKind::Ident(name) if name == "as") {
            return Some(Postfix::Cast);
        }
        if self.at(TokenKind::Bang) {
            return Some(Postfix::NonNull);
        }
        let type_arguments = self.try_parse_call_type_arguments();
        if self.at(TokenKind::LParen) {
            Some(Postfix::Call {
                type_arguments,
                parenthesized: true,
            })
        } else if allow_trailing_block && self.at(TokenKind::LBrace) {
            Some(Postfix::Call {
                type_arguments,
                parenthesized: false,
            })
        } else {
            None
        }
    }

    fn apply_postfix(
        &mut self,
        expression: Expr,
        operator: Postfix,
        allow_trailing_block: bool,
    ) -> Expr {
        match operator {
            Postfix::Record => self.parse_record_constructor(expression),
            Postfix::Member { safe } => self.parse_member(expression, safe),
            Postfix::Cast => self.parse_cast(expression),
            Postfix::NonNull => self.parse_non_null(expression),
            Postfix::Call {
                type_arguments,
                parenthesized,
            } => self.parse_call(
                expression,
                type_arguments,
                parenthesized,
                allow_trailing_block,
            ),
        }
    }

    fn parse_record_constructor(&mut self, expression: Expr) -> Expr {
        fn append_name(expression: &Expr, name: &mut String) -> bool {
            match &expression.kind {
                ExprKind::Ident(segment) => name.push_str(segment),
                ExprKind::ModuleRef {
                    anchor,
                    name: segment,
                } => {
                    name.push('@');
                    match anchor {
                        ModuleAnchor::Root => name.push_str("root"),
                        ModuleAnchor::Super => name.push_str("super"),
                        ModuleAnchor::Local => {
                            if let Some(segment) = segment {
                                name.push_str(segment);
                            }
                        }
                    }
                }
                ExprKind::Member {
                    object,
                    name: segment,
                } => {
                    if !append_name(object, name) {
                        return false;
                    }
                    name.push('.');
                    name.push_str(segment);
                }
                _ => return false,
            }
            true
        }
        let mut type_name = String::new();
        if !append_name(&expression, &mut type_name) {
            self.error_here("typed record constructor must start with a type name");
            return expression;
        }
        self.advance();
        let map = self.parse_map(expression.span.start);
        let ExprKind::StructLiteral(fields) = map.kind else {
            unreachable!("parse_map returns a record")
        };
        if !self.wrap_syntax(1) || !self.charge_syntax(1) {
            return expression;
        }
        Expr {
            kind: ExprKind::TypedStructLiteral { type_name, fields },
            span: map.span,
        }
    }

    fn parse_member(&mut self, expression: Expr, safe: bool) -> Expr {
        self.advance();
        if safe {
            self.advance();
        }
        self.charge_syntax(1);
        let token = self.advance();
        let span = Span::join(&expression.span, &token.span);
        if !self.wrap_syntax(1) {
            return expression;
        }
        match token.kind {
            TokenKind::Ident(name) => {
                let kind = if safe {
                    ExprKind::SafeMember {
                        object: Box::new(expression),
                        name,
                    }
                } else {
                    ExprKind::Member {
                        object: Box::new(expression),
                        name,
                    }
                };
                Expr { kind, span }
            }
            TokenKind::Integer(index) => {
                let Ok(index) = u32::try_from(index) else {
                    self.errors.push(ParseError {
                        kind: ParseErrorKind::Syntax,
                        message: format!("tuple index `{index}` is out of range"),
                        span: token.span,
                    });
                    return expression;
                };
                Expr {
                    kind: ExprKind::TupleIndex {
                        object: Box::new(expression),
                        index,
                        safe,
                    },
                    span,
                }
            }
            _ => {
                self.error_here(if safe {
                    "expected member name or tuple index after `?.`"
                } else {
                    "expected member name or tuple index after `.`"
                });
                let kind = if safe {
                    ExprKind::SafeMember {
                        object: Box::new(expression),
                        name: "<error>".into(),
                    }
                } else {
                    ExprKind::Member {
                        object: Box::new(expression),
                        name: "<error>".into(),
                    }
                };
                Expr { kind, span }
            }
        }
    }

    fn parse_cast(&mut self, expression: Expr) -> Expr {
        self.advance();
        let mode = if self.at(TokenKind::Question) {
            self.advance();
            CastMode::Optional
        } else if self.at(TokenKind::Bang) {
            self.advance();
            CastMode::Forced
        } else {
            CastMode::Static
        };
        let ty = self.parse_type();
        let span = Span::join(&expression.span, &ty.span);
        if !self.wrap_syntax(1) {
            return expression;
        }
        Expr {
            kind: ExprKind::Cast {
                value: Box::new(expression),
                ty,
                mode,
            },
            span,
        }
    }

    fn parse_non_null(&mut self, expression: Expr) -> Expr {
        let end = self.advance().span;
        let span = Span::join(&expression.span, &end);
        if !self.wrap_syntax(1) {
            return expression;
        }
        Expr {
            kind: ExprKind::NonNull(Box::new(expression)),
            span,
        }
    }

    fn parse_call(
        &mut self,
        expression: Expr,
        type_arguments: Vec<TypeExpr>,
        parenthesized: bool,
        allow_trailing_block: bool,
    ) -> Expr {
        let mut arguments = if parenthesized {
            self.parse_arguments()
        } else {
            Vec::new()
        };
        let trailing = if allow_trailing_block {
            self.parse_optional_trailing_callable()
        } else {
            None
        };
        let end = trailing
            .as_ref()
            .map_or(self.previous().span, |value| value.span);
        let trailing_block = match trailing {
            Some(Expr {
                kind: ExprKind::Block(block),
                ..
            }) => Some(block),
            Some(
                lambda @ Expr {
                    kind: ExprKind::Lambda { .. },
                    ..
                },
            ) => {
                self.wrap_syntax(1);
                let span = lambda.span;
                arguments.push(Argument {
                    label: None,
                    value: lambda,
                    span,
                    trailing: true,
                });
                None
            }
            Some(_) => unreachable!("a trailing callable is a block or lambda"),
            None => None,
        };
        if !self.wrap_syntax(1) {
            return expression;
        }
        let span = Span::join(&expression.span, &end);
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(expression),
                type_arguments,
                arguments,
                trailing_block,
            },
            span,
        }
    }

    fn try_parse_call_type_arguments(&mut self) -> Vec<TypeExpr> {
        if !self.at(TokenKind::Lt) {
            return Vec::new();
        }
        let saved_index = self.index;
        let saved_errors = self.errors.len();
        let saved_warnings = self.warnings.len();
        self.advance();
        let mut arguments = Vec::new();
        while !self.at(TokenKind::Gt) && !self.at(TokenKind::Eof) {
            arguments.push(self.parse_type());
            if self.at(TokenKind::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        if self.budget_error.is_some() {
            return Vec::new();
        }
        if arguments.is_empty() || !self.at(TokenKind::Gt) {
            self.index = saved_index;
            self.errors.truncate(saved_errors);
            self.warnings.truncate(saved_warnings);
            return Vec::new();
        }
        self.advance();
        if !self.at(TokenKind::LParen) {
            self.index = saved_index;
            self.errors.truncate(saved_errors);
            self.warnings.truncate(saved_warnings);
            return Vec::new();
        }
        arguments
    }

    #[inline(always)]
    fn parse_primary(&mut self) -> Expr {
        if !self.enter_syntax(1, 0) {
            return self.budget_unit();
        }
        let result = self.parse_primary_budgeted();
        self.leave_syntax();
        result
    }

    // Keep the same construction budget and diagnostics across embedded
    // source. Only the token stream and cursor are local to the fragment.
    fn parse_interpolations(&mut self, mut text: &str, literal: Span) -> Vec<Expr> {
        let mut expressions = Vec::new();
        if !self.template_expressions {
            return expressions;
        }
        while let Some((_, source)) = text.split_once("${") {
            let Some(end) = crate::template::expression_end(source) else {
                self.errors.push(ParseError {
                    kind: ParseErrorKind::Syntax,
                    message: "unterminated string interpolation".into(),
                    span: literal,
                });
                break;
            };
            let tokens = match interpolation_tokens(&source[..end], literal) {
                Ok(tokens) => tokens,
                Err(errors) => {
                    self.errors.extend(errors);
                    break;
                }
            };
            let outer_tokens = std::mem::replace(&mut self.tokens, tokens);
            let outer_index = std::mem::take(&mut self.index);
            self.skip_separators();
            let statement = (!self.at(TokenKind::Eof)).then(|| self.parse_statement());
            self.skip_separators();
            if let Some(Stmt::Expr(expr)) = statement && self.at(TokenKind::Eof) {
                expressions.push(expr);
            } else {
                self.error_here("string interpolation requires exactly one expression");
            }
            self.tokens = outer_tokens;
            self.index = outer_index;
            if self.budget_error.is_some() {
                break;
            }
            text = &source[end + 1..];
        }
        expressions
    }

    fn parse_primary_budgeted(&mut self) -> Expr {
        let token = self.advance();
        match &token.kind {
            TokenKind::Ident(name) if name == "if" => self.parse_if(token.span),
            TokenKind::Ident(name) if name == "when" => self.parse_when(token.span),
            TokenKind::At => {
                if matches!(&self.current().kind, TokenKind::Ident(name) if name == "id")
                    && matches!(self.peek().kind, TokenKind::LParen)
                {
                    self.parse_text_id(token.span)
                } else {
                    self.parse_module_ref(token.span)
                }
            }
            TokenKind::Dollar => self.parse_binding(token.span),
            TokenKind::Dot if self.at(TokenKind::LBrace) => self.parse_map(token.span.start),
            TokenKind::Dot => self.parse_symbol(token.span),
            TokenKind::LParen => self.parse_tuple(token.span.start),
            TokenKind::LBracket => self.parse_list(token.span.start),
            TokenKind::LBrace => self.parse_braced_expression(token.span.start),
            _ => self.parse_primary_leaf(token),
        }
    }

    fn parse_primary_leaf(&mut self, token: Token) -> Expr {
        if matches!(
            &token.kind,
            TokenKind::String(_) | TokenKind::FormatString(..) | TokenKind::Ident(_)
        )
            && !matches!(&token.kind, TokenKind::Ident(name) if matches!(name.as_str(), "null" | "true" | "false"))
        {
            self.wrap_syntax(1);
        }
        let kind = match token.kind {
            TokenKind::Ident(name) if name == "null" => ExprKind::Null,
            TokenKind::Ident(name) if name == "true" || name == "false" => {
                ExprKind::Bool(name == "true")
            }
            TokenKind::Ident(name) => ExprKind::Ident(name),
            TokenKind::Ellipsis => ExprKind::Ellipsis,
            TokenKind::Integer(value) => ExprKind::Integer(value),
            TokenKind::Duration(value) => ExprKind::Duration(value),
            TokenKind::Number(value, unit) => ExprKind::Number { value, unit },
            TokenKind::String(value) => ExprKind::String {
                env: crate::template::env_references(&value, token.span),
                interpolations: Vec::new(),
                value,
            },
            TokenKind::FormatString(value, specs) => {
                let mut interpolations = self.parse_interpolations(&value, token.span);
                for (expression, spec) in interpolations.iter_mut().zip(specs) {
                    let Some(spec) = spec else { continue };
                    let span = expression.span;
                    let inner = std::mem::replace(
                        expression,
                        Expr {
                            kind: ExprKind::Unit,
                            span,
                        },
                    );
                    *expression = crate::format_spec::spec_call(inner, spec, token.span);
                }
                ExprKind::String {
                    env: Vec::new(),
                    interpolations,
                    value,
                }
            }
            _ => return self.bad_expression(token.span, "expected expression"),
        };
        Expr {
            kind,
            span: token.span,
        }
    }

    fn parse_module_ref(&mut self, start: Span) -> Expr {
        let token = self.advance();
        let TokenKind::Ident(ident) = token.kind else {
            return self.bad_expression(
                Span::join(&start, &token.span),
                "expected module name, `root`, or `super` after `@`",
            );
        };
        self.wrap_syntax(1);
        let (anchor, name) = match ident.as_str() {
            "root" => (ModuleAnchor::Root, None),
            "super" => (ModuleAnchor::Super, None),
            _ => (ModuleAnchor::Local, Some(ident)),
        };
        Expr {
            kind: ExprKind::ModuleRef { anchor, name },
            span: Span::join(&start, &token.span),
        }
    }

    fn parse_text_id(&mut self, start: Span) -> Expr {
        let name = self.advance();
        if !matches!(&name.kind, TokenKind::Ident(name) if name == "id") {
            return self.bad_expression(
                name.span,
                "unexpected `@` in expression",
            );
        }
        let mut end = name.span;
        if self.at(TokenKind::LParen) {
            self.advance();
            if matches!(self.peek().kind, TokenKind::String(_)) {
                end = self.advance().span;
            }
            if self.at(TokenKind::RParen) {
                end = self.advance().span;
            }
        }
        if matches!(self.peek().kind, TokenKind::String(_)) {
            end = self.advance().span;
        }
        self.bad_expression(
            Span::join(&start, &end),
            "`@id(...)` has been removed; text IDs are generated automatically, or write `#id[key]` inside the string literal",
        )
    }

    fn parse_binding(&mut self, start: Span) -> Expr {
        if self.at(TokenKind::LBrace) {
            self.advance();
            let _ = self.parse_expression();
            let end = self
                .expect(TokenKind::RBrace, "expected `}` after expression")
                .span;
            return self.bad_expression(
                Span::join(&start, &end),
                "`$` reactive bindings have been removed; pass the expression directly instead",
            );
        }
        let span = if matches!(self.peek().kind, TokenKind::Ident(_)) {
            let ident = self.advance();
            Span::join(&start, &ident.span)
        } else {
            start
        };
        self.bad_expression(
            span,
            "`$` reactive bindings have been removed; pass the expression directly instead",
        )
    }

    fn parse_symbol(&mut self, start: Span) -> Expr {
        self.wrap_syntax(1);
        match self.advance().kind {
            TokenKind::Ident(name) => Expr {
                kind: ExprKind::Symbol(name),
                span: Span::join(&start, &self.previous().span),
            },
            _ => self.bad_expression(start, "expected symbol name or `{` after `.`"),
        }
    }

    #[inline(always)]
    fn parse_arguments(&mut self) -> Vec<Argument> {
        if !self.enter_syntax(0, 0) {
            return Vec::new();
        }
        let result = self.parse_arguments_budgeted();
        self.leave_syntax();
        result
    }

    fn parse_arguments_budgeted(&mut self) -> Vec<Argument> {
        self.expect(TokenKind::LParen, "expected `(`");
        let mut arguments = Vec::new();
        self.skip_newlines();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            let start = self.current().span.clone();
            if !self.enter_syntax(1, 0) {
                break;
            }
            let label = if let TokenKind::Ident(name) = self.current().kind.clone()
                && matches!(self.peek().kind, TokenKind::Colon)
            {
                self.advance();
                self.advance();
                Some(name)
            } else {
                None
            };
            let value = self.parse_expression();
            let span = Span::join(&start, &value.span);
            if label.is_some() {
                self.charge_syntax(1);
            }
            self.leave_syntax();
            arguments.push(Argument {
                label,
                value,
                span,
                trailing: false,
            });
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        self.expect(TokenKind::RParen, "expected `)` after arguments");
        arguments
    }

    fn parse_tuple(&mut self, start: usize) -> Expr {
        let mut values = Vec::new();
        let mut has_comma = false;
        self.skip_newlines();
        if self.at(TokenKind::RParen) {
            let end = self.advance().span.end;
            return Expr {
                kind: ExprKind::Unit,
                span: Span { start, end },
            };
        }
        loop {
            values.push(self.parse_expression());
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                has_comma = true;
                self.advance();
                self.skip_newlines();
                if self.at(TokenKind::RParen) {
                    break;
                }
                continue;
            }
            break;
        }
        let end = self
            .expect(TokenKind::RParen, "expected `)` after tuple")
            .span
            .end;
        if values.len() == 1 && !has_comma {
            let mut expr = values.pop().expect("one parenthesized expression");
            expr.span = Span { start, end };
            return expr;
        }
        Expr {
            kind: ExprKind::Tuple(values),
            span: Span { start, end },
        }
    }

    fn parse_list(&mut self, start: usize) -> Expr {
        let mut values = Vec::new();
        self.skip_newlines();
        while !self.at(TokenKind::RBracket) && !self.at(TokenKind::Eof) {
            values.push(self.parse_expression());
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else {
                break;
            }
        }
        let end = self
            .expect(TokenKind::RBracket, "expected `]` after list")
            .span
            .end;
        Expr {
            kind: ExprKind::List(values),
            span: Span { start, end },
        }
    }

    fn parse_map(&mut self, start: usize) -> Expr {
        self.expect(TokenKind::LBrace, "expected `{` after `.`");
        let mut fields = Vec::new();
        self.skip_separators();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if !self.enter_syntax(1, 0) {
                break;
            }
            self.charge_syntax(1);
            let field_start = self.current().span.clone();
            let name = match self.advance().kind {
                TokenKind::Ident(name) | TokenKind::String(name) => name,
                _ => {
                    self.error_here("expected map field name");
                    "<error>".to_string()
                }
            };
            self.expect(TokenKind::Colon, "expected `:` after map field name");
            let value = self.parse_expression();
            let span = Span::join(&field_start, &value.span);
            self.leave_syntax();
            fields.push(MapField { name, value, span });
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
            }
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after map")
            .span
            .end;
        Expr {
            kind: ExprKind::StructLiteral(fields),
            span: Span { start, end },
        }
    }

    fn parse_optional_trailing_callable(&mut self) -> Option<Expr> {
        if !self.at(TokenKind::LBrace) {
            return None;
        }
        let start = self.advance().span.start;
        Some(self.parse_braced_expression(start))
    }

    fn parse_block(&mut self) -> Block {
        let start = self.expect(TokenKind::LBrace, "expected `{`").span.start;
        self.parse_block_contents(start)
    }

    #[inline(always)]
    fn parse_block_contents(&mut self, start: usize) -> Block {
        if !self.enter_syntax(1, 1) {
            return Block {
                statements: Vec::new(),
                span: self.current().span,
            };
        }
        let result = self.parse_block_contents_budgeted(start);
        self.leave_syntax();
        result
    }

    fn parse_block_contents_budgeted(&mut self, start: usize) -> Block {
        let mut statements = Vec::new();
        self.skip_separators();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            statements.push(self.parse_statement());
            self.skip_separators();
        }
        let end = self
            .expect(TokenKind::RBrace, "expected `}` after block")
            .span
            .end;
        Block {
            statements,
            span: Span { start, end },
        }
    }

    #[inline(always)]
    fn parse_braced_expression(&mut self, start: usize) -> Expr {
        if !self.enter_syntax(1, 0) {
            return self.budget_callable();
        }
        let result = self.parse_braced_expression_budgeted(start);
        self.leave_syntax();
        result
    }

    fn parse_braced_expression_budgeted(&mut self, start: usize) -> Expr {
        let checkpoint = self.index;
        let error_checkpoint = self.errors.len();
        self.skip_newlines();
        let mut parameters = Vec::new();
        let mut lambda = self.at(TokenKind::Minus) && self.peek().kind == TokenKind::Gt;
        while !lambda
            && matches!(self.current().kind, TokenKind::Ident(_))
            && matches!(
                self.peek().kind,
                TokenKind::Colon | TokenKind::Comma | TokenKind::Minus
            )
        {
            if !self.enter_syntax(1, 0) {
                break;
            }
            self.charge_syntax(1);
            let parameter_start = self.current().span.clone();
            let TokenKind::Ident(name) = self.advance().kind else {
                unreachable!("the lambda parameter lookahead requires an identifier")
            };
            let ty = if self.at(TokenKind::Colon) {
                self.advance();
                Some(self.parse_type())
            } else {
                None
            };
            let span = ty
                .as_ref()
                .map_or(parameter_start, |ty| Span::join(&parameter_start, &ty.span));
            self.leave_syntax();
            parameters.push(FunctionParameter {
                attributes: Vec::new(),
                name,
                ty,
                default: None,
                span,
            });
            self.skip_newlines();
            if self.at(TokenKind::Comma) {
                self.advance();
                self.skip_newlines();
                continue;
            }
            lambda = self.at(TokenKind::Minus) && self.peek().kind == TokenKind::Gt;
            break;
        }
        if lambda {
            self.advance();
            self.advance();
            let body = self.parse_block_contents(start);
            return Expr {
                span: body.span,
                kind: ExprKind::Lambda { parameters, body },
            };
        }

        if self.budget_error.is_some() {
            return self.budget_callable();
        }
        self.index = checkpoint;
        self.errors.truncate(error_checkpoint);
        let block = self.parse_block_contents(start);
        Expr {
            span: block.span,
            kind: ExprKind::Block(block),
        }
    }

    fn skip_separators(&mut self) {
        while matches!(self.current().kind, TokenKind::Newline | TokenKind::Semi) {
            self.advance();
        }
    }

    fn skip_newlines(&mut self) {
        while self.at(TokenKind::Newline) {
            self.advance();
        }
    }

    /// A leading `.` makes the following physical line an unambiguous continuation
    /// of the previous expression. Semicolons remain hard statement boundaries.
    fn skip_member_continuation_newlines(&mut self) {
        let mut next = self.index;
        while matches!(self.tokens[next].kind, TokenKind::Newline) {
            next += 1;
        }
        if next > self.index && budget::is_member_continuation(&self.tokens, next) {
            self.index = next;
        }
    }

    fn at(&self, kind: TokenKind) -> bool {
        std::mem::discriminant(&self.current().kind) == std::mem::discriminant(&kind)
    }

    fn current(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn peek(&self) -> &Token {
        &self.tokens[(self.index + 1).min(self.tokens.len() - 1)]
    }

    fn previous(&self) -> &Token {
        &self.tokens[self.index.saturating_sub(1)]
    }

    fn advance(&mut self) -> Token {
        let token = self.current().clone();
        if !matches!(token.kind, TokenKind::Eof) {
            self.index += 1;
        }
        token
    }

    fn expect(&mut self, kind: TokenKind, message: &str) -> Token {
        if self.at(kind) {
            self.advance()
        } else {
            self.error_here(message);
            self.advance()
        }
    }

    fn bad_expression(&mut self, span: Span, message: &str) -> Expr {
        self.errors.push(ParseError {
            kind: ParseErrorKind::Syntax,
            message: message.to_string(),
            span: span.clone(),
        });
        Expr {
            kind: ExprKind::Ident("<error>".to_string()),
            span,
        }
    }

    fn error_here(&mut self, message: &str) {
        self.errors.push(ParseError {
            kind: ParseErrorKind::Syntax,
            message: message.to_string(),
            span: self.current().span.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    fn raw_string_value(source: &str) -> String {
        let program = super::parse_program(source).expect("raw string parses");
        let [
            super::Stmt::Expr(super::Expr {
                kind: super::ExprKind::String { value, .. },
                ..
            }),
        ] = program.statements.as_slice()
        else {
            panic!("expected one string")
        };
        value.clone()
    }

    #[test]
    fn raw_strings_preserve_quotes_and_backslashes() {
        assert!(crate::lex::validate_raw_str("\"\"\"\"\"\"").is_ok());
        assert_eq!(
            crate::lex::validate_raw_str("\"\"\"Alice"),
            Err(crate::lex::RawStrError::NoTerminator)
        );
        assert!(crate::lex::validate_raw_str("").is_err());
        assert_eq!(
            raw_string_value(concat!("\"\"\"", r#"Alice's "Bob" \n\q\u{1234}"#, "\"\"\"")),
            r#"Alice's "Bob" \n\q\u{1234}"#
        );
        assert_eq!(raw_string_value("\"\"\"\"\"\""), "");
        assert_eq!(
            raw_string_value("\"\"\"\n    #ruby(\"reader\")[Alice]~\n    \"\"\""),
            "#ruby(\"reader\")[Alice]~"
        );
    }

    use super::*;

    #[test]
    fn conditions_do_not_consume_their_body_as_a_trailing_call_closure() {
        for source in [
            "if ready() { return }",
            "if ready() && enabled() { return }",
            "while count < limit() { count += 1 }",
            "if !ready() { return }",
        ] {
            parse_program(source).expect("condition body remains a statement block");
        }
        parse_program("button(\"label\") { clicked() }")
            .expect("ordinary trailing closures still parse");
    }

    #[test]
    fn parses_function_attributes_without_embedding_ui_semantics() {
        let program = parse_program("@:entry\nglobal fn app(title: String) -> String { title }")
            .expect("a function attribute must parse");
        let Stmt::Function {
            attributes,
            exported,
            name,
            ..
        } = &program.statements[0]
        else {
            panic!("expected an attributed function")
        };
        assert!(*exported);
        assert_eq!(name, "app");
        assert_eq!(attributes.len(), 1);
        assert_eq!(attributes[0].name, "entry");
    }

    #[test]
    fn must_use_targets_functions_methods_and_structs() {
        for declaration in ["fn f() {}", "struct S {}"] {
            for prefix in ["", "global "] {
                let source = format!("@:mustUse\n{prefix}{declaration}");
                let program = parse_program(&source).unwrap();
                let (Stmt::Function {
                    attributes,
                    exported,
                    ..
                }
                | Stmt::Struct {
                    attributes,
                    exported,
                    ..
                }) = &program.statements[0]
                else {
                    panic!("unexpected target");
                };
                assert_eq!(*exported, !prefix.is_empty());
                assert_eq!(attributes[0].name, "mustUse");
            }
        }
        let program = parse_program("extend Int { @:mustUse fn f(self) {} }").unwrap();
        let Stmt::Extend { methods, .. } = &program.statements[0] else {
            panic!("expected extension");
        };
        assert!(
            matches!(&methods[0], Stmt::Function { attributes, .. } if attributes[0].name == "mustUse")
        );
        assert!(parse_program("extend Int { @:mustUse struct S {} }").is_err());
    }

    #[test]
    fn parses_stacked_attributes_and_enforces_at_colon_syntax() {
        let program = parse_program("@:inline\n@:trackCaller\nfn helper() {}")
            .expect("stacked @: attributes must parse");
        let Stmt::Function { attributes, .. } = &program.statements[0] else {
            panic!("expected an attributed function")
        };
        let names: Vec<&str> = attributes.iter().map(|attr| attr.name.as_str()).collect();
        assert_eq!(names, vec!["inline", "trackCaller"]);

        let non_fn_errors =
            parse_program("@:inline\nlet x = 1").expect_err("attribute on let must fail");
        assert!(
            non_fn_errors.iter().any(|err| err
                .message
                .contains("attributes are supported only on functions, structs, enums")),
            "{non_fn_errors:?}"
        );

        let spaced_name = parse_program("@: inline\nfn helper() {}")
            .expect_err("whitespace after @: must fail");
        assert!(
            spaced_name
                .iter()
                .any(|err| err.message.contains("whitespace is not allowed between `@:`")),
            "{spaced_name:?}"
        );

        assert!(
            parse_program("@ :inline\nfn helper() {}").is_err(),
            "whitespace between @ and : must fail"
        );

        // Bare `@entry` before `fn` is a module expression statement, not an attribute.
        let bare_mod = parse_program("@entry\nfn helper() {}")
            .expect("bare @entry followed by fn parses as module expr + unattributed fn");
        assert_eq!(bare_mod.statements.len(), 2);
        assert!(matches!(bare_mod.statements[0], Stmt::Expr(_)));
        let Stmt::Function { attributes, .. } = &bare_mod.statements[1] else {
            panic!("expected unattributed function")
        };
        assert!(attributes.is_empty());
    }

    #[test]
    fn parses_globals_nullable_types_assignment_and_lists() {
        let program = parse_program(
            r#"
                global var player: .{ name: String, health: Int } = .{ name: "", health: 123 }
                global var nickname: String? = null
                global var lazyName: String
                lazyName = "alice"
                let values: List<Int> = [1, 2, 3]
                let shown = nickname ?: "fallback"
                nickname?.length
                nickname!
            "#,
        )
        .expect("typed globals and null-safety syntax must parse");
        assert!(matches!(
            &program.statements[0],
            Stmt::Global {
                type_annotation: Some(TypeExpr {
                    kind: TypeExprKind::Record(_),
                    ..
                }),
                value: Some(_),
                ..
            }
        ));
        assert!(matches!(&program.statements[3], Stmt::Assign { .. }));
        let Stmt::Let {
            type_annotation:
                Some(TypeExpr {
                    kind: TypeExprKind::Applied { name, arguments },
                    ..
                }),
            value: Expr {
                kind: ExprKind::List(_),
                ..
            },
            ..
        } = &program.statements[4]
        else {
            panic!("expected a typed list literal")
        };
        assert_eq!(name, "List");
        assert_eq!(arguments.len(), 1);
        assert!(matches!(
            &program.statements[5],
            Stmt::Let {
                value: Expr {
                    kind: ExprKind::Elvis { .. },
                    ..
                },
                ..
            }
        ));
        assert!(matches!(
            &program.statements[6],
            Stmt::Expr(Expr {
                kind: ExprKind::SafeMember { .. },
                ..
            })
        ));
        assert!(matches!(
            &program.statements[7],
            Stmt::Expr(Expr {
                kind: ExprKind::NonNull(_),
                ..
            })
        ));
    }

    #[test]
    fn operator_stack_preserves_precedence_associativity_and_block_context() {
        fn expression(source: &str) -> Expr {
            let mut program = parse_program(source).expect("expression parses");
            let Stmt::Expr(expression) = program.statements.remove(0) else {
                panic!("expression statement")
            };
            expression
        }
        let ExprKind::Binary {
            left,
            op: BinaryOp::Subtract,
            ..
        } = expression("1 + 2 * 3 - 4").kind
        else {
            panic!("left associative subtraction")
        };
        let ExprKind::Binary {
            op: BinaryOp::Add,
            right,
            ..
        } = left.kind
        else {
            panic!("addition binds before subtraction on the left")
        };
        assert!(matches!(
            right.kind,
            ExprKind::Binary {
                op: BinaryOp::Multiply,
                ..
            }
        ));
        let ExprKind::Binary {
            op: BinaryOp::Colon,
            right,
            ..
        } = expression("a : b : c").kind
        else {
            panic!("colon expression")
        };
        assert!(matches!(
            right.kind,
            ExprKind::Binary {
                op: BinaryOp::Colon,
                ..
            }
        ));
        let ExprKind::Elvis { fallback, .. } = expression("a ?: b ?: c").kind else {
            panic!("elvis expression")
        };
        assert!(matches!(fallback.kind, ExprKind::Elvis { .. }));
        let ExprKind::Binary {
            op: BinaryOp::Or,
            right,
            ..
        } = expression("true ||\nfalse &&\ntrue").kind
        else {
            panic!("logical expression")
        };
        assert!(matches!(
            right.kind,
            ExprKind::Binary {
                op: BinaryOp::And,
                ..
            }
        ));
        let program = parse_program("a + b { c }").expect("separate trailing block");
        assert_eq!(program.statements.len(), 2);
        let ExprKind::Binary { left, .. } = expression("a { c } + b").kind else {
            panic!("binary expression")
        };
        assert!(matches!(
            left.kind,
            ExprKind::Call {
                trailing_block: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn conditional_member_access_requires_parentheses_and_keeps_newline_dots_separate() {
        let program = parse_program(
            r#"
fn toBlendMode(mode: String) -> BlendMode {
    if mode == "over" { return .multiply }
    .normal
}
fn withElse(flag: Bool) -> BlendMode {
    if flag { work() } else { other() }
    .normal
}
fn sameLine(flag: Bool) -> Int {
    (if flag { a } else { b }).count
}
fn parenthesizedMultiline(flag: Bool) -> Int {
    (if flag { a } else { b })
        .count
}
"#,
        )
        .expect("parenthesized member access and newline dot boundaries parse");
        assert_eq!(program.statements.len(), 4);
        let Stmt::Function { body, .. } = &program.statements[0] else {
            panic!("expected fn toBlendMode");
        };
        assert_eq!(body.statements.len(), 2);
        assert!(matches!(
            body.statements[1],
            Stmt::Expr(Expr {
                kind: ExprKind::Symbol(ref name),
                ..
            }) if name == "normal"
        ));
        let Stmt::Function { body, .. } = &program.statements[1] else {
            panic!("expected fn withElse");
        };
        assert_eq!(body.statements.len(), 2);
        assert!(matches!(
            body.statements[1],
            Stmt::Expr(Expr {
                kind: ExprKind::Symbol(ref name),
                ..
            }) if name == "normal"
        ));
        for idx in [2, 3] {
            let Stmt::Function { body, .. } = &program.statements[idx] else {
                panic!("expected fn at {idx}");
            };
            assert_eq!(body.statements.len(), 1);
            assert!(matches!(
                body.statements[0],
                Stmt::Expr(Expr {
                    kind: ExprKind::Member { ref name, .. },
                    ..
                }) if name == "count"
            ));
        }

        for invalid in [
            "if flag { a } else { b }.count",
            "if flag { a } else { b }?.count",
        ] {
            let errs = parse_program(invalid).expect_err("bare if member access must fail");
            assert!(
                errs.iter()
                    .any(|e| e.message.contains("wrap `if` in parentheses before member access")),
                "{invalid}: {errs:?}"
            );
        }
    }
}
