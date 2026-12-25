//! Dedicated bounded recursive-descent lexer adapter and literal parser for HSON.

use super::{HsonError, HsonIssue, HsonMap, HsonValue};
use crate::{
    lex::{self, Base, LiteralKind, TokenKind as RawToken},
    limits::{MAX_SOURCE_BYTES, MAX_SYNTAX_DEPTH, MAX_SYNTAX_NODES},
    span::Span,
};

#[derive(Clone, Debug, PartialEq)]
struct HsonToken<'a> {
    kind: HsonTokenKind<'a>,
    span: Span,
}

#[derive(Clone, Debug, PartialEq)]
enum HsonTokenKind<'a> {
    Ident(&'a str),
    Number { raw: &'a str, is_float: bool },
    String(String),
    Newline,
    Dot,
    Comma,
    Colon,
    Minus,
    Percent,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    InvalidOp(&'a str),
    Error,
    Eof,
}

pub(super) fn parse_str(source: &str) -> Result<HsonValue, HsonError> {
    if let Err(budget_issue) = admit_source(source) {
        return Err(HsonError {
            issues: vec![budget_issue],
        });
    }
    let (tokens, issues) = tokenize_hson(source);
    HsonParser {
        source,
        tokens,
        index: 0,
        issues,
        depth: 0,
        nodes: 0,
        budget_exceeded: None,
    }
    .parse_document()
}

fn admit_source(source: &str) -> Result<(), HsonIssue> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(HsonIssue::parse(
            "source byte budget exceeded",
            Span {
                start: 0,
                end: source.len(),
            },
        ));
    }
    let mut offset = 0usize;
    let mut work = 0usize;
    for token in lex::tokenize_with_template_expressions(source, false) {
        if matches!(
            token.kind,
            RawToken::Whitespace
                | RawToken::LineComment { .. }
                | RawToken::BlockComment {
                    terminated: true,
                    ..
                }
                | RawToken::NewLine
        ) {
            offset += token.len as usize;
            continue;
        }
        work += 1;
        if work > MAX_SYNTAX_NODES {
            return Err(HsonIssue::parse(
                "syntax work budget exceeded",
                Span {
                    start: offset,
                    end: offset + token.len as usize,
                },
            ));
        }
        offset += token.len as usize;
    }
    Ok(())
}

fn strip_underscores(raw: &str) -> std::borrow::Cow<'_, str> {
    if raw.contains('_') {
        std::borrow::Cow::Owned(raw.chars().filter(|&c| c != '_').collect())
    } else {
        std::borrow::Cow::Borrowed(raw)
    }
}

fn tokenize_hson(source: &str) -> (Vec<HsonToken<'_>>, Vec<HsonIssue>) {
    let mut tokens: Vec<HsonToken<'_>> = Vec::new();
    let mut issues = Vec::new();
    let mut offset = 0usize;

    for raw in lex::tokenize_with_template_expressions(source, false) {
        let start = offset;
        offset += raw.len as usize;
        let span = Span {
            start,
            end: offset,
        };
        let lexeme = &source[start..offset];

        let kind = match raw.kind {
            RawToken::Whitespace
            | RawToken::LineComment { .. }
            | RawToken::BlockComment {
                terminated: true, ..
            } => continue,
            RawToken::BlockComment {
                terminated: false, ..
            } => {
                issues.push(HsonIssue::parse("unterminated block comment", span));
                continue;
            }
            RawToken::NewLine
                if matches!(
                    tokens.last().map(|token| &token.kind),
                    Some(HsonTokenKind::Newline)
                ) =>
            {
                continue;
            }
            RawToken::NewLine => HsonTokenKind::Newline,
            RawToken::Dot => HsonTokenKind::Dot,
            RawToken::Comma => HsonTokenKind::Comma,
            RawToken::Colon => HsonTokenKind::Colon,
            RawToken::Minus => HsonTokenKind::Minus,
            RawToken::Percent => HsonTokenKind::Percent,
            RawToken::OpenParen => HsonTokenKind::LParen,
            RawToken::CloseParen => HsonTokenKind::RParen,
            RawToken::OpenBrace => HsonTokenKind::LBrace,
            RawToken::CloseBrace => HsonTokenKind::RBrace,
            RawToken::OpenBracket => HsonTokenKind::LBracket,
            RawToken::CloseBracket => HsonTokenKind::RBracket,
            RawToken::Ident => HsonTokenKind::Ident(lexeme),
            RawToken::Semi
            | RawToken::At
            | RawToken::Dollar
            | RawToken::Question
            | RawToken::Eq
            | RawToken::Bang
            | RawToken::Lt
            | RawToken::Gt
            | RawToken::And
            | RawToken::Or
            | RawToken::Plus
            | RawToken::Star
            | RawToken::Slash => HsonTokenKind::InvalidOp(lexeme),
            RawToken::Literal {
                kind:
                    LiteralKind::Int {
                        base: Base::Decimal,
                        empty_int: false,
                    },
                suffix_start,
            } => {
                if suffix_start as usize != lexeme.len()
                    || strip_underscores(lexeme).parse::<u64>().is_err()
                {
                    issues.push(HsonIssue::parse("invalid numeric literal", span));
                    HsonTokenKind::Error
                } else {
                    HsonTokenKind::Number {
                        raw: lexeme,
                        is_float: false,
                    }
                }
            }
            RawToken::Literal {
                kind:
                    LiteralKind::Float {
                        base: Base::Decimal,
                        empty_exponent: false,
                    },
                suffix_start,
            } => {
                if suffix_start as usize != lexeme.len()
                    || strip_underscores(lexeme).parse::<f64>().is_err()
                {
                    issues.push(HsonIssue::parse("invalid numeric literal", span));
                    HsonTokenKind::Error
                } else {
                    HsonTokenKind::Number {
                        raw: lexeme,
                        is_float: true,
                    }
                }
            }
            RawToken::Literal {
                kind: LiteralKind::Int { .. } | LiteralKind::Float { .. },
                ..
            } => {
                issues.push(HsonIssue::parse("invalid numeric literal", span));
                HsonTokenKind::Error
            }
            RawToken::Literal {
                kind: LiteralKind::RawStr { terminated: true },
                suffix_start,
            } => {
                if suffix_start as usize != lexeme.len() {
                    issues.push(HsonIssue::parse(
                        "raw string literal suffixes are not supported",
                        Span {
                            start: span.start + suffix_start as usize,
                            end: span.end,
                        },
                    ));
                    HsonTokenKind::Error
                } else {
                    match lex::decode_raw_string(source, span) {
                        Ok(value) => HsonTokenKind::String(value),
                        Err((err_span, message)) => {
                            issues.push(HsonIssue::parse(message, err_span));
                            HsonTokenKind::Error
                        }
                    }
                }
            }
            RawToken::Literal {
                kind: LiteralKind::RawStr { terminated: false },
                ..
            } => {
                issues.push(HsonIssue::parse(
                    "unterminated raw string literal; expected closing `\"\"\"`",
                    span,
                ));
                HsonTokenKind::Error
            }
            RawToken::Literal {
                kind: LiteralKind::Str { terminated: true },
                suffix_start,
            } => {
                if suffix_start as usize != lexeme.len() {
                    issues.push(HsonIssue::parse(
                        "string literal suffixes are not supported",
                        Span {
                            start: span.start + suffix_start as usize,
                            end: span.end,
                        },
                    ));
                    HsonTokenKind::Error
                } else {
                    let single_quotes = lexeme.starts_with('\'');
                    match lexeme.chars().next().and_then(|delimiter| {
                        lexeme
                            .strip_prefix(delimiter)
                            .and_then(|value| value.strip_suffix(delimiter))
                    }) {
                        Some(inner) => {
                            let mut unescaped = String::with_capacity(inner.len());
                            match lex::unescape_string_segment(inner, &mut unescaped, single_quotes)
                            {
                                Ok(()) => HsonTokenKind::String(unescaped),
                                Err(message) => {
                                    issues.push(HsonIssue::parse(message, span));
                                    HsonTokenKind::Error
                                }
                            }
                        }
                        None => {
                            issues.push(HsonIssue::parse("unterminated string literal", span));
                            HsonTokenKind::Error
                        }
                    }
                }
            }
            RawToken::Literal {
                kind: LiteralKind::Str { terminated: false },
                ..
            } => {
                issues.push(HsonIssue::parse("unterminated string literal", span));
                HsonTokenKind::Error
            }
            RawToken::Literal {
                kind: LiteralKind::FormatStr { .. } | LiteralKind::RawFormatStr { .. },
                ..
            } => {
                issues.push(HsonIssue::value(
                    "format strings are not allowed in HSON",
                    span,
                    Some("HSON is static data; use a plain string literal `\"...\"`".into()),
                ));
                HsonTokenKind::Error
            }
            _ => {
                issues.push(HsonIssue::parse(
                    format!("unexpected token `{lexeme}`"),
                    span,
                ));
                HsonTokenKind::Error
            }
        };

        tokens.push(HsonToken { kind, span });
    }

    tokens.push(HsonToken {
        kind: HsonTokenKind::Eof,
        span: Span {
            start: offset,
            end: offset,
        },
    });
    (tokens, issues)
}

fn is_hks_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "as" | "auto"
            | "break"
            | "continue"
            | "else"
            | "enum"
            | "extend"
            | "false"
            | "fn"
            | "global"
            | "if"
            | "impl"
            | "import"
            | "is"
            | "let"
            | "module"
            | "null"
            | "protocol"
            | "return"
            | "self"
            | "struct"
            | "super"
            | "true"
            | "type"
            | "var"
            | "when"
            | "while"
    )
}

struct HsonParser<'a> {
    source: &'a str,
    tokens: Vec<HsonToken<'a>>,
    index: usize,
    issues: Vec<HsonIssue>,
    depth: usize,
    nodes: usize,
    budget_exceeded: Option<HsonIssue>,
}

impl<'a> HsonParser<'a> {
    fn parse_document(mut self) -> Result<HsonValue, HsonError> {
        self.skip_newlines();
        if self.at_eof() {
            if self.issues.is_empty() {
                return Err(HsonError::at(
                    "an HSON document must contain exactly one value",
                    Span {
                        start: 0,
                        end: self.source.len(),
                    },
                )
                .with_help("remove statements and keep one literal, list, tuple, or map value"));
            }
            return Err(HsonError {
                issues: self.issues,
            });
        }

        let (value, _) = self.parse_value();
        if let Some(issue) = self.budget_exceeded.take() {
            return Err(HsonError {
                issues: vec![issue],
            });
        }

        self.skip_newlines();
        let mut reported_extra_root = false;
        while !self.at_eof() && self.budget_exceeded.is_none() {
            match self.current().kind {
                HsonTokenKind::Error => {
                    self.advance();
                }
                HsonTokenKind::RBrace
                | HsonTokenKind::RBracket
                | HsonTokenKind::RParen
                | HsonTokenKind::Comma
                | HsonTokenKind::Colon
                | HsonTokenKind::InvalidOp(_) => {
                    let tok = self.advance();
                    self.push_parse(
                        format!("unexpected token `{}`", self.slice(tok.span)),
                        tok.span,
                    );
                }
                _ => {
                    let issues_before = self.issues.len();
                    let extra_span = self.current().span;
                    let _ = self.parse_value();
                    if !reported_extra_root && self.issues.len() == issues_before {
                        reported_extra_root = true;
                        let span = if issues_before == 0 {
                            Span {
                                start: 0,
                                end: self.source.len(),
                            }
                        } else {
                            extra_span
                        };
                        self.push_value(
                            "an HSON document must contain exactly one value",
                            span,
                            Some(
                                "remove statements and keep one literal, list, tuple, or map value",
                            ),
                        );
                    }
                }
            }
            self.skip_newlines();
        }

        if let Some(issue) = self.budget_exceeded.take() {
            return Err(HsonError {
                issues: vec![issue],
            });
        }

        if self.issues.is_empty() {
            Ok(value)
        } else {
            Err(HsonError {
                issues: self.issues,
            })
        }
    }

    fn parse_value(&mut self) -> (HsonValue, Span) {
        self.skip_newlines();
        let start_span = self.current().span;
        if !self.enter_depth(start_span) || !self.charge_node(start_span) {
            return (HsonValue::Null, start_span);
        }

        let (mut value, mut span) = self.parse_primary_value();

        // Reject trailing operators, member access, or calls on any parsed primary value.
        if self.budget_exceeded.is_none() && self.has_trailing_expression_continuation() {
            let end_span = self.recover_to_item_boundary(span);
            span = Span::join(&span, &end_span);
            self.push_value(
                "operators, member access, and calls are not allowed in HSON",
                span,
                None,
            );
            value = HsonValue::Null;
        }

        self.leave_depth();
        (value, span)
    }

    fn parse_primary_value(&mut self) -> (HsonValue, Span) {
        let current = self.current().clone();
        match current.kind {
            HsonTokenKind::Error => {
                let tok = self.advance();
                (HsonValue::Null, tok.span)
            }
            HsonTokenKind::String(_) => {
                let tok = self.advance();
                let HsonTokenKind::String(text) = tok.kind else {
                    unreachable!()
                };
                (HsonValue::String(text), tok.span)
            }
            HsonTokenKind::Number { raw, is_float } => {
                let tok = self.advance();
                self.finish_number(false, raw, is_float, tok.span)
            }
            HsonTokenKind::Minus => {
                let minus = self.advance();
                match self.current().kind {
                    HsonTokenKind::Number { raw, is_float } => {
                        let num_tok = self.advance();
                        let span = Span::join(&minus.span, &num_tok.span);
                        self.finish_number(true, raw, is_float, span)
                    }
                    HsonTokenKind::Error => {
                        let err_tok = self.advance();
                        (HsonValue::Null, Span::join(&minus.span, &err_tok.span))
                    }
                    _ if self.is_item_boundary() => {
                        self.push_parse("expected number after `-`", minus.span);
                        (HsonValue::Null, minus.span)
                    }
                    _ => {
                        let (_, operand_span) = self.parse_value();
                        let full_span = Span::join(&minus.span, &operand_span);
                        if self.budget_exceeded.is_none() {
                            self.push_value(
                                "unary minus is only valid for numbers",
                                full_span,
                                None,
                            );
                        }
                        (HsonValue::Null, full_span)
                    }
                }
            }
            HsonTokenKind::Dot => {
                let dot = self.advance();
                match self.current().kind {
                    HsonTokenKind::LBrace => self.parse_map(dot.span.start),
                    HsonTokenKind::Ident(variant) => {
                        let ident_tok = self.advance();
                        let full_span = Span::join(&dot.span, &ident_tok.span);
                        if let Some(bad_end) = self.consume_invalid_postfix() {
                            let bad_span = Span::join(&full_span, &bad_end);
                            self.push_value(
                                "HSON enum literals cannot have member chains or arguments",
                                bad_span,
                                None,
                            );
                            (HsonValue::Null, bad_span)
                        } else {
                            (HsonValue::String(variant.to_owned()), full_span)
                        }
                    }
                    HsonTokenKind::Error => {
                        let err_tok = self.advance();
                        (HsonValue::Null, Span::join(&dot.span, &err_tok.span))
                    }
                    _ => {
                        self.push_parse("expected symbol name or `{` after `.`", dot.span);
                        (HsonValue::Null, dot.span)
                    }
                }
            }
            HsonTokenKind::LBracket => {
                let open = self.advance();
                self.parse_list(open.span.start)
            }
            HsonTokenKind::LParen => {
                let open = self.advance();
                self.parse_tuple(open.span.start)
            }
            HsonTokenKind::LBrace => {
                let open = self.advance();
                let end_span =
                    self.consume_balanced_until_close(&HsonTokenKind::RBrace, open.span);
                let full_span = Span::join(&open.span, &end_span);
                self.push_value(
                    "HSON maps must start with `.{`",
                    full_span,
                    Some("prefix the opening brace with a dot: `.{ ... }`"),
                );
                (HsonValue::Null, full_span)
            }
            HsonTokenKind::Ident(name) => {
                if name == "null" {
                    let tok = self.advance();
                    if let Some(bad_end) = self.consume_invalid_postfix() {
                        let bad_span = Span::join(&tok.span, &bad_end);
                        self.push_value(
                            "HSON may contain only null, literals, symbols, lists, tuples, and maps",
                            bad_span,
                            None,
                        );
                        (HsonValue::Null, bad_span)
                    } else {
                        (HsonValue::Null, tok.span)
                    }
                } else if name == "true" || name == "false" {
                    let tok = self.advance();
                    let flag = name == "true";
                    if let Some(bad_end) = self.consume_invalid_postfix() {
                        let bad_span = Span::join(&tok.span, &bad_end);
                        self.push_value(
                            "HSON may contain only null, literals, symbols, lists, tuples, and maps",
                            bad_span,
                            None,
                        );
                        (HsonValue::Null, bad_span)
                    } else {
                        (HsonValue::Bool(flag), tok.span)
                    }
                } else if is_hks_keyword(name) {
                    let tok = self.advance();
                    let end_span = self.recover_to_item_boundary(tok.span);
                    let full_span = Span::join(&tok.span, &end_span);
                    self.push_value(
                        format!("keyword `{name}` and statements are not allowed in HSON"),
                        full_span,
                        Some(
                            "remove statements and keep one literal, list, tuple, or map value",
                        ),
                    );
                    (HsonValue::Null, full_span)
                } else {
                    let ident_tok = self.advance();
                    if matches!(self.current().kind, HsonTokenKind::Dot) {
                        match self.peek().kind {
                            HsonTokenKind::Ident(variant) => {
                                self.advance(); // Dot
                                let variant_tok = self.advance();
                                let qualified_span =
                                    Span::join(&ident_tok.span, &variant_tok.span);
                                if let Some(bad_end) = self.consume_invalid_postfix() {
                                    let bad_span = Span::join(&qualified_span, &bad_end);
                                    self.push_value(
                                        "HSON only allows single-level `Type.variant` enum literals, not member chains or calls",
                                        bad_span,
                                        None,
                                    );
                                    (HsonValue::Null, bad_span)
                                } else {
                                    (HsonValue::String(variant.to_owned()), qualified_span)
                                }
                            }
                            HsonTokenKind::LBrace => {
                                self.advance(); // Dot
                                let open = self.advance(); // LBrace
                                let end_span = self.consume_balanced_until_close(
                                    &HsonTokenKind::RBrace,
                                    open.span,
                                );
                                let bad_span = Span::join(&ident_tok.span, &end_span);
                                self.push_value(
                                    "typed struct constructors are not allowed in HSON; use `.{ ... }`",
                                    bad_span,
                                    None,
                                );
                                (HsonValue::Null, bad_span)
                            }
                            _ => {
                                let dot = self.advance();
                                let bad_span = Span::join(&ident_tok.span, &dot.span);
                                self.push_parse("expected enum variant name after `.`", dot.span);
                                (HsonValue::Null, bad_span)
                            }
                        }
                    } else if let Some(bad_end) = self.consume_invalid_postfix() {
                        let bad_span = Span::join(&ident_tok.span, &bad_end);
                        self.push_value("function calls are not allowed in HSON", bad_span, None);
                        (HsonValue::Null, bad_span)
                    } else {
                        self.push_value(
                            format!("bare identifier `{name}` is not allowed in HSON"),
                            ident_tok.span,
                            Some(
                                "quote strings with `\"...\"` or prefix enum variants with `.`",
                            ),
                        );
                        (HsonValue::Null, ident_tok.span)
                    }
                }
            }
            HsonTokenKind::InvalidOp(_) | HsonTokenKind::Percent | HsonTokenKind::Colon => {
                let tok = self.advance();
                let end_span = self.recover_to_item_boundary(tok.span);
                let full_span = Span::join(&tok.span, &end_span);
                self.push_parse(
                    format!("unexpected token `{}`", self.slice(tok.span)),
                    tok.span,
                );
                (HsonValue::Null, full_span)
            }
            HsonTokenKind::Comma
            | HsonTokenKind::RBrace
            | HsonTokenKind::RBracket
            | HsonTokenKind::RParen
            | HsonTokenKind::Eof
            | HsonTokenKind::Newline => {
                self.push_parse("expected HSON value", current.span);
                (HsonValue::Null, current.span)
            }
        }
    }

    fn finish_number(
        &mut self,
        negated: bool,
        raw: &str,
        is_float: bool,
        mut span: Span,
    ) -> (HsonValue, Span) {
        if matches!(self.current().kind, HsonTokenKind::Percent)
            && self.current().span.start == span.end
        {
            let pct = self.advance();
            span.end = pct.span.end;
        }

        let mut buf = String::new();
        let cleaned: &str = if !negated && !raw.contains('_') {
            raw
        } else {
            buf.reserve(raw.len() + usize::from(negated));
            if negated {
                buf.push('-');
            }
            for ch in raw.chars() {
                if ch != '_' {
                    buf.push(ch);
                }
            }
            &buf
        };

        if !is_float {
            if let Ok(value) = cleaned.parse::<i64>() {
                return (HsonValue::Integer(value), span);
            }
            if !negated
                && let Ok(value) = cleaned.parse::<u64>()
            {
                return (HsonValue::Unsigned(value), span);
            }
        }

        match cleaned.parse::<f64>() {
            Ok(value) if value.is_finite() => (HsonValue::Float(value), span),
            _ => {
                self.push_value("HSON numbers must be finite", span, None);
                (HsonValue::Null, span)
            }
        }
    }

    fn parse_tuple(&mut self, start: usize) -> (HsonValue, Span) {
        self.skip_newlines();
        if matches!(self.current().kind, HsonTokenKind::RParen) {
            let close = self.advance();
            return (
                HsonValue::Array(Vec::new()),
                Span {
                    start,
                    end: close.span.end,
                },
            );
        }

        let mut values = Vec::new();
        let mut has_comma = false;
        while !matches!(self.current().kind, HsonTokenKind::RParen)
            && !self.at_eof()
            && self.budget_exceeded.is_none()
        {
            if matches!(
                self.current().kind,
                HsonTokenKind::RBrace | HsonTokenKind::RBracket
            ) {
                break;
            }
            let (value, _) = self.parse_value();
            values.push(value);
            self.skip_newlines();
            if matches!(self.current().kind, HsonTokenKind::Comma) {
                has_comma = true;
                self.advance();
                self.skip_newlines();
                if matches!(self.current().kind, HsonTokenKind::RParen) {
                    break;
                }
                continue;
            }
            break;
        }

        let end = if matches!(self.current().kind, HsonTokenKind::RParen) {
            self.advance().span.end
        } else {
            self.push_parse("expected `)` after tuple", self.current().span);
            self.current().span.end
        };
        let span = Span { start, end };
        if values.len() == 1 && !has_comma && self.budget_exceeded.is_none() {
            self.push_value(
                "parenthesized expressions are not allowed in HSON; use `(value,)` for a single-element tuple",
                span,
                Some("add a trailing comma `(value,)` for a 1-element tuple or remove the parentheses"),
            );
            return (HsonValue::Null, span);
        }
        (HsonValue::Array(values), span)
    }

    fn parse_list(&mut self, start: usize) -> (HsonValue, Span) {
        let mut values = Vec::new();
        self.skip_newlines();
        while !matches!(self.current().kind, HsonTokenKind::RBracket)
            && !self.at_eof()
            && self.budget_exceeded.is_none()
        {
            if matches!(
                self.current().kind,
                HsonTokenKind::RBrace | HsonTokenKind::RParen
            ) {
                break;
            }
            let (value, _) = self.parse_value();
            values.push(value);
            self.skip_newlines();
            if matches!(self.current().kind, HsonTokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else if !matches!(self.current().kind, HsonTokenKind::RBracket) && !self.at_eof() {
                if matches!(
                    self.current().kind,
                    HsonTokenKind::RBrace | HsonTokenKind::RParen
                ) {
                    break;
                }
                self.push_parse("expected `,` or `]` after list element", self.current().span);
            }
        }

        let end = if matches!(self.current().kind, HsonTokenKind::RBracket) {
            self.advance().span.end
        } else {
            self.push_parse("expected `]` after list", self.current().span);
            self.current().span.end
        };
        (HsonValue::Array(values), Span { start, end })
    }

    fn parse_map(&mut self, start: usize) -> (HsonValue, Span) {
        let _open = self.advance(); // LBrace
        let mut map = HsonMap::new();
        self.skip_newlines();
        while !matches!(self.current().kind, HsonTokenKind::RBrace)
            && !self.at_eof()
            && self.budget_exceeded.is_none()
        {
            if matches!(
                self.current().kind,
                HsonTokenKind::RBracket | HsonTokenKind::RParen
            ) {
                break;
            }
            if !self.charge_node(self.current().span) {
                break;
            }
            let key_tok = self.current().clone();
            let key_name = match &key_tok.kind {
                HsonTokenKind::Ident(name) => {
                    let owned = (*name).to_owned();
                    self.advance();
                    Some(owned)
                }
                HsonTokenKind::String(_) => {
                    let HsonTokenKind::String(owned) = self.advance().kind else {
                        unreachable!()
                    };
                    Some(owned)
                }
                HsonTokenKind::Error => {
                    self.advance();
                    None
                }
                _ => {
                    self.push_parse("expected map field name", key_tok.span);
                    self.advance();
                    None
                }
            };

            self.skip_newlines();
            if matches!(self.current().kind, HsonTokenKind::Colon) {
                self.advance();
                let (val, val_span) = self.parse_value();
                if let Some(name) = key_name {
                    let field_span = Span::join(&key_tok.span, &val_span);
                    if map.contains_key(&name) {
                        self.push_value(
                            format!("duplicate map key `{name}`"),
                            field_span,
                            Some(
                                "remove one key or rename it; later values do not override earlier values",
                            ),
                        );
                    } else {
                        map.insert(name, val);
                    }
                }
            } else {
                self.push_parse("expected `:` after map field name", self.current().span);
                let _ = self.recover_to_item_boundary(self.current().span);
            }

            let saw_newline = self.skip_newlines();
            if matches!(self.current().kind, HsonTokenKind::Comma) {
                self.advance();
                self.skip_newlines();
            } else if !saw_newline
                && !matches!(self.current().kind, HsonTokenKind::RBrace)
                && !self.at_eof()
            {
                if matches!(
                    self.current().kind,
                    HsonTokenKind::RBracket | HsonTokenKind::RParen
                ) {
                    break;
                }
                self.push_parse("expected `,` or `}` after map field", self.current().span);
            }
        }

        let end = if matches!(self.current().kind, HsonTokenKind::RBrace) {
            self.advance().span.end
        } else {
            self.push_parse("expected `}` after map", self.current().span);
            self.current().span.end
        };
        (HsonValue::Map(map), Span { start, end })
    }

    fn consume_invalid_postfix(&mut self) -> Option<Span> {
        let mut last_span = None;
        loop {
            match self.current().kind {
                HsonTokenKind::Dot => {
                    let dot = self.advance();
                    last_span = Some(dot.span);
                    if matches!(self.current().kind, HsonTokenKind::Ident(_)) {
                        last_span = Some(self.advance().span);
                    } else if matches!(self.current().kind, HsonTokenKind::LBrace) {
                        let open = self.advance();
                        last_span = Some(
                            self.consume_balanced_until_close(&HsonTokenKind::RBrace, open.span),
                        );
                    }
                }
                HsonTokenKind::LParen => {
                    let open = self.advance();
                    last_span =
                        Some(self.consume_balanced_until_close(&HsonTokenKind::RParen, open.span));
                }
                _ => break,
            }
        }
        last_span
    }

    fn has_trailing_expression_continuation(&self) -> bool {
        matches!(
            self.current().kind,
            HsonTokenKind::InvalidOp(_)
                | HsonTokenKind::Minus
                | HsonTokenKind::Percent
                | HsonTokenKind::Dot
                | HsonTokenKind::LParen
        ) || matches!(self.current().kind, HsonTokenKind::Ident("as"))
    }

    fn is_item_boundary(&self) -> bool {
        matches!(
            self.current().kind,
            HsonTokenKind::Comma
                | HsonTokenKind::Newline
                | HsonTokenKind::RBrace
                | HsonTokenKind::RBracket
                | HsonTokenKind::RParen
                | HsonTokenKind::Eof
        )
    }

    fn recover_to_item_boundary(&mut self, mut last: Span) -> Span {
        let mut paren = 0usize;
        let mut bracket = 0usize;
        let mut brace = 0usize;
        while !self.at_eof() {
            if paren == 0 && bracket == 0 && brace == 0 && self.is_item_boundary() {
                break;
            }
            let tok = self.advance();
            last = tok.span;
            match tok.kind {
                HsonTokenKind::LParen => paren += 1,
                HsonTokenKind::RParen => paren = paren.saturating_sub(1),
                HsonTokenKind::LBracket => bracket += 1,
                HsonTokenKind::RBracket => bracket = bracket.saturating_sub(1),
                HsonTokenKind::LBrace => brace += 1,
                HsonTokenKind::RBrace => brace = brace.saturating_sub(1),
                _ => {}
            }
            if paren + bracket + brace > MAX_SYNTAX_DEPTH {
                self.budget_exceeded =
                    Some(HsonIssue::parse("syntax depth budget exceeded", last));
                break;
            }
        }
        last
    }

    fn consume_balanced_until_close(
        &mut self,
        close: &HsonTokenKind<'_>,
        mut last: Span,
    ) -> Span {
        let mut depth = 1usize;
        while !self.at_eof() && depth > 0 {
            let tok = self.advance();
            last = tok.span;
            match &tok.kind {
                HsonTokenKind::LParen
                | HsonTokenKind::LBracket
                | HsonTokenKind::LBrace => {
                    depth += 1;
                    if self.depth + depth > MAX_SYNTAX_DEPTH {
                        self.budget_exceeded =
                            Some(HsonIssue::parse("syntax depth budget exceeded", last));
                        break;
                    }
                }
                kind if std::mem::discriminant(kind) == std::mem::discriminant(close) && depth == 1 => {
                    depth = 0;
                }
                HsonTokenKind::RParen
                | HsonTokenKind::RBracket
                | HsonTokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        last
    }

    fn enter_depth(&mut self, span: Span) -> bool {
        if self.budget_exceeded.is_some() {
            return false;
        }
        if self.depth >= MAX_SYNTAX_DEPTH {
            self.budget_exceeded = Some(HsonIssue::parse("syntax depth budget exceeded", span));
            return false;
        }
        self.depth += 1;
        true
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn charge_node(&mut self, span: Span) -> bool {
        if self.budget_exceeded.is_some() {
            return false;
        }
        if self.nodes >= MAX_SYNTAX_NODES {
            self.budget_exceeded = Some(HsonIssue::parse("syntax work budget exceeded", span));
            return false;
        }
        self.nodes += 1;
        true
    }

    fn skip_newlines(&mut self) -> bool {
        let mut skipped = false;
        while matches!(self.current().kind, HsonTokenKind::Newline) {
            self.advance();
            skipped = true;
        }
        skipped
    }

    fn at_eof(&self) -> bool {
        matches!(self.current().kind, HsonTokenKind::Eof)
    }

    fn current(&self) -> &HsonToken<'a> {
        &self.tokens[self.index]
    }

    fn peek(&self) -> &HsonToken<'a> {
        &self.tokens[(self.index + 1).min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> HsonToken<'a> {
        let tok = self.tokens[self.index].clone();
        if !matches!(tok.kind, HsonTokenKind::Eof) {
            self.index += 1;
        }
        tok
    }

    fn slice(&self, span: Span) -> &'a str {
        self.source.get(span.range()).unwrap_or("")
    }

    fn push_parse(&mut self, message: impl Into<String>, span: Span) {
        self.issues.push(HsonIssue::parse(message, span));
    }

    fn push_value(&mut self, message: impl Into<String>, span: Span, help: Option<&str>) {
        self.issues
            .push(HsonIssue::value(message, span, help.map(str::to_owned)));
    }
}
