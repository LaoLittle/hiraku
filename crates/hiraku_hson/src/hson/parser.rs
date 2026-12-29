//! Dedicated bounded recursive-descent lexer adapter and literal parser for HSON.

use indexmap::IndexMap;

use super::{
    HsonError, HsonIssue, HsonValue,
    spanned::{
        HsonCommentKind, HsonCommentSpan, HsonKeyStyle, HsonSeqStyle, HsonStringStyle,
        SpannedHsonDocument, SpannedHsonElement, SpannedHsonEntry, SpannedHsonKind,
        SpannedHsonMap, SpannedHsonSeq, SpannedHsonSymbol, SpannedHsonValue,
    },
};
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
    String { value: String, style: HsonStringStyle },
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
    parse_internal(source, false).map(SpannedHsonDocument::into_value)
}

pub(super) fn parse_spanned_str(source: &str) -> Result<SpannedHsonDocument, HsonError> {
    parse_internal(source, true)
}

pub(super) fn parse_spanned_for_de(source: &str) -> Result<SpannedHsonDocument, HsonError> {
    parse_internal(source, false)
}

fn parse_internal(source: &str, collect_comments: bool) -> Result<SpannedHsonDocument, HsonError> {
    if let Err(budget_issue) = admit_source(source, collect_comments) {
        return Err(HsonError {
            issues: vec![budget_issue],
        });
    }
    let (tokens, comments, issues) = tokenize_hson(source, collect_comments);
    HsonParser {
        source,
        tokens,
        index: 0,
        issues,
        depth: 0,
        nodes: 0,
        budget_exceeded: None,
    }
    .parse_document(comments)
}

fn admit_source(source: &str, count_comments: bool) -> Result<(), HsonIssue> {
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
    let mut comment_count = 0usize;
    for token in lex::tokenize_with_template_expressions(source, false) {
        if matches!(
            token.kind,
            RawToken::LineComment { .. }
                | RawToken::BlockComment {
                    terminated: true,
                    ..
                }
        ) {
            if count_comments {
                comment_count += 1;
                if comment_count > MAX_SYNTAX_NODES {
                    return Err(HsonIssue::parse(
                        "syntax work budget exceeded",
                        Span {
                            start: offset,
                            end: offset + token.len as usize,
                        },
                    ));
                }
            }
            offset += token.len as usize;
            continue;
        }
        if matches!(token.kind, RawToken::Whitespace | RawToken::NewLine) {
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

fn tokenize_hson(
    source: &str,
    collect_comments: bool,
) -> (Vec<HsonToken<'_>>, Vec<HsonCommentSpan>, Vec<HsonIssue>) {
    let mut tokens: Vec<HsonToken<'_>> = Vec::new();
    let mut comments: Vec<HsonCommentSpan> = Vec::new();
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
            RawToken::Whitespace => continue,
            RawToken::LineComment { .. } => {
                if collect_comments {
                    let trimmed_end = if lexeme.ends_with('\r') {
                        offset - 1
                    } else {
                        offset
                    };
                    comments.push(HsonCommentSpan {
                        kind: HsonCommentKind::Line,
                        span: Span {
                            start,
                            end: trimmed_end,
                        },
                    });
                }
                continue;
            }
            RawToken::BlockComment {
                terminated: true, ..
            } => {
                if collect_comments {
                    comments.push(HsonCommentSpan {
                        kind: HsonCommentKind::Block,
                        span,
                    });
                }
                continue;
            }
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
                        Ok(value) => HsonTokenKind::String {
                            value,
                            style: HsonStringStyle::RawMultiline,
                        },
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
                    let style = if single_quotes {
                        HsonStringStyle::SingleQuoted
                    } else {
                        HsonStringStyle::DoubleQuoted
                    };
                    match lexeme.chars().next().and_then(|delimiter| {
                        lexeme
                            .strip_prefix(delimiter)
                            .and_then(|value| value.strip_suffix(delimiter))
                    }) {
                        Some(inner) => {
                            let mut unescaped = String::with_capacity(inner.len());
                            match lex::unescape_string_segment(inner, &mut unescaped, single_quotes)
                            {
                                Ok(()) => HsonTokenKind::String {
                                    value: unescaped,
                                    style,
                                },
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
    (tokens, comments, issues)
}

pub(crate) fn is_hks_keyword(ident: &str) -> bool {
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
    fn parse_document(
        mut self,
        comments: Vec<HsonCommentSpan>,
    ) -> Result<SpannedHsonDocument, HsonError> {
        let source_span = Span {
            start: 0,
            end: self.source.len(),
        };
        self.skip_newlines();
        if self.at_eof() {
            if self.issues.is_empty() {
                return Err(HsonError::at(
                    "an HSON document must contain exactly one value",
                    source_span,
                )
                .with_help("remove statements and keep one literal, list, tuple, or map value"));
            }
            return Err(HsonError {
                issues: self.issues,
            });
        }

        let root = self.parse_value();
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
                            source_span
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
            Ok(SpannedHsonDocument {
                root,
                source_span,
                comments,
            })
        } else {
            Err(HsonError {
                issues: self.issues,
            })
        }
    }

    fn parse_value(&mut self) -> SpannedHsonValue {
        self.skip_newlines();
        let start_span = self.current().span;
        if !self.enter_depth(start_span) || !self.charge_node(start_span) {
            return SpannedHsonValue::null(start_span);
        }

        let mut value = self.parse_primary_value();

        // Reject trailing operators, member access, or calls on any parsed primary value.
        if self.budget_exceeded.is_none() && self.has_trailing_expression_continuation() {
            let end_span = self.recover_to_item_boundary(value.span);
            let span = Span::join(&value.span, &end_span);
            self.push_value(
                "operators, member access, and calls are not allowed in HSON",
                span,
                None,
            );
            value = SpannedHsonValue::null(span);
        }

        self.leave_depth();
        value
    }

    fn parse_primary_value(&mut self) -> SpannedHsonValue {
        let current = self.current().clone();
        match current.kind {
            HsonTokenKind::Error => {
                let tok = self.advance();
                SpannedHsonValue::null(tok.span)
            }
            HsonTokenKind::String { .. } => {
                let tok = self.advance();
                let HsonTokenKind::String { value, style } = tok.kind else {
                    unreachable!()
                };
                SpannedHsonValue::new(SpannedHsonKind::String { value, style }, tok.span)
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
                        SpannedHsonValue::null(Span::join(&minus.span, &err_tok.span))
                    }
                    _ if self.is_item_boundary() => {
                        self.push_parse("expected number after `-`", minus.span);
                        SpannedHsonValue::null(minus.span)
                    }
                    _ => {
                        let operand = self.parse_value();
                        let full_span = Span::join(&minus.span, &operand.span);
                        if self.budget_exceeded.is_none() {
                            self.push_value(
                                "unary minus is only valid for numbers",
                                full_span,
                                None,
                            );
                        }
                        SpannedHsonValue::null(full_span)
                    }
                }
            }
            HsonTokenKind::Dot => {
                let dot = self.advance();
                match self.current().kind {
                    HsonTokenKind::LBrace => self.parse_map(dot.span),
                    HsonTokenKind::Ident(variant) => {
                        let ident_tok = self.advance();
                        let base_span = Span::join(&dot.span, &ident_tok.span);
                        let (payload, full_span) =
                            if matches!(self.current().kind, HsonTokenKind::LParen) {
                                let open = self.advance();
                                let seq = self.parse_enum_payload(open.span, variant);
                                let span = Span::join(&base_span, &seq.span);
                                (Some(seq), span)
                            } else {
                                (None, base_span)
                            };
                        if let Some(bad_end) = self.consume_invalid_postfix() {
                            let bad_span = Span::join(&full_span, &bad_end);
                            self.push_value(
                                "HSON enum literals cannot have member chains or trailing calls",
                                bad_span,
                                None,
                            );
                            SpannedHsonValue::null(bad_span)
                        } else {
                            SpannedHsonValue::new(
                                SpannedHsonKind::Symbol(Box::new(SpannedHsonSymbol {
                                    qualifier: None,
                                    qualifier_span: None,
                                    dot_span: dot.span,
                                    variant: variant.to_owned(),
                                    variant_span: ident_tok.span,
                                    payload,
                                })),
                                full_span,
                            )
                        }
                    }
                    HsonTokenKind::Error => {
                        let err_tok = self.advance();
                        SpannedHsonValue::null(Span::join(&dot.span, &err_tok.span))
                    }
                    _ => {
                        self.push_parse("expected symbol name or `{` after `.`", dot.span);
                        SpannedHsonValue::null(dot.span)
                    }
                }
            }
            HsonTokenKind::LBracket => {
                let open = self.advance();
                self.parse_list(open.span)
            }
            HsonTokenKind::LParen => {
                let open = self.advance();
                self.parse_tuple(open.span)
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
                SpannedHsonValue::null(full_span)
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
                        SpannedHsonValue::null(bad_span)
                    } else {
                        SpannedHsonValue::null(tok.span)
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
                        SpannedHsonValue::null(bad_span)
                    } else {
                        SpannedHsonValue::new(SpannedHsonKind::Bool(flag), tok.span)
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
                    SpannedHsonValue::null(full_span)
                } else {
                    let ident_tok = self.advance();
                    if matches!(self.current().kind, HsonTokenKind::Dot) {
                        match self.peek().kind {
                            HsonTokenKind::Ident(variant) => {
                                let dot_tok = self.advance(); // Dot
                                let variant_tok = self.advance();
                                let qualified_span =
                                    Span::join(&ident_tok.span, &variant_tok.span);
                                let (payload, full_span) =
                                    if matches!(self.current().kind, HsonTokenKind::LParen) {
                                        let open = self.advance();
                                        let seq = self.parse_enum_payload(open.span, variant);
                                        let span = Span::join(&qualified_span, &seq.span);
                                        (Some(seq), span)
                                    } else {
                                        (None, qualified_span)
                                    };
                                if let Some(bad_end) = self.consume_invalid_postfix() {
                                    let bad_span = Span::join(&full_span, &bad_end);
                                    self.push_value(
                                        "HSON only allows single-level `Type.variant` enum literals, not member chains or trailing calls",
                                        bad_span,
                                        None,
                                    );
                                    SpannedHsonValue::null(bad_span)
                                } else {
                                    SpannedHsonValue::new(
                                        SpannedHsonKind::Symbol(Box::new(SpannedHsonSymbol {
                                            qualifier: Some(name.to_owned()),
                                            qualifier_span: Some(ident_tok.span),
                                            dot_span: dot_tok.span,
                                            variant: variant.to_owned(),
                                            variant_span: variant_tok.span,
                                            payload,
                                        })),
                                        full_span,
                                    )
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
                                SpannedHsonValue::null(bad_span)
                            }
                            _ => {
                                let dot = self.advance();
                                let bad_span = Span::join(&ident_tok.span, &dot.span);
                                self.push_parse("expected enum variant name after `.`", dot.span);
                                SpannedHsonValue::null(bad_span)
                            }
                        }
                    } else if let Some(bad_end) = self.consume_invalid_postfix() {
                        let bad_span = Span::join(&ident_tok.span, &bad_end);
                        self.push_value("function calls are not allowed in HSON", bad_span, None);
                        SpannedHsonValue::null(bad_span)
                    } else {
                        self.push_value(
                            format!("bare identifier `{name}` is not allowed in HSON"),
                            ident_tok.span,
                            Some(
                                "quote strings with `\"...\"` or prefix enum variants with `.`",
                            ),
                        );
                        SpannedHsonValue::null(ident_tok.span)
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
                SpannedHsonValue::null(full_span)
            }
            HsonTokenKind::Comma
            | HsonTokenKind::RBrace
            | HsonTokenKind::RBracket
            | HsonTokenKind::RParen
            | HsonTokenKind::Eof
            | HsonTokenKind::Newline => {
                self.push_parse("expected HSON value", current.span);
                SpannedHsonValue::null(current.span)
            }
        }
    }

    fn finish_number(
        &mut self,
        negated: bool,
        raw: &str,
        is_float: bool,
        mut span: Span,
    ) -> SpannedHsonValue {
        let mut has_percent = false;
        if matches!(self.current().kind, HsonTokenKind::Percent)
            && self.current().span.start == span.end
        {
            let pct = self.advance();
            span.end = pct.span.end;
            has_percent = true;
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
                return SpannedHsonValue::new(
                    SpannedHsonKind::Integer { value, has_percent },
                    span,
                );
            }
            if !negated
                && let Ok(value) = cleaned.parse::<u64>()
            {
                return SpannedHsonValue::new(
                    SpannedHsonKind::Unsigned { value, has_percent },
                    span,
                );
            }
            self.push_value("integer literal is out of range", span, None);
            return SpannedHsonValue::null(span);
        }

        match cleaned.parse::<f64>() {
            Ok(value) if value.is_finite() => {
                SpannedHsonValue::new(SpannedHsonKind::Float { value, has_percent }, span)
            }
            _ => {
                self.push_value("HSON numbers must be finite", span, None);
                SpannedHsonValue::null(span)
            }
        }
    }

    fn parse_enum_payload(&mut self, open_span: Span, variant: &str) -> SpannedHsonSeq {
        let mut elements = Vec::new();
        self.skip_newlines();
        if matches!(self.current().kind, HsonTokenKind::RParen) {
            let close_span = self.advance().span;
            let span = Span::join(&open_span, &close_span);
            self.push_value(
                format!(
                    "unit enum variant `.{variant}` cannot have empty parentheses `()`"
                ),
                span,
                Some("omit `()` for unit enum variants, or supply at least one payload value"),
            );
            return SpannedHsonSeq {
                style: HsonSeqStyle::Tuple,
                span,
                open_span,
                close_span,
                inner_span: Span {
                    start: open_span.end,
                    end: close_span.start.max(open_span.end),
                },
                elements,
            };
        }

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
            let value = self.parse_value();
            let value_span = value.span;
            self.skip_newlines();
            let trailing_comma_span = if matches!(self.current().kind, HsonTokenKind::Comma) {
                let comma = self.advance();
                self.skip_newlines();
                Some(comma.span)
            } else {
                if !matches!(self.current().kind, HsonTokenKind::RParen) && !self.at_eof() {
                    if matches!(
                        self.current().kind,
                        HsonTokenKind::RBrace | HsonTokenKind::RBracket
                    ) {
                        elements.push(SpannedHsonElement {
                            value,
                            value_span,
                            trailing_comma_span: None,
                            element_span: value_span,
                        });
                        break;
                    }
                    self.push_parse(
                        "expected `,` or `)` after enum payload value",
                        self.current().span,
                    );
                }
                None
            };
            let element_span = match trailing_comma_span {
                Some(comma_span) => Span::join(&value_span, &comma_span),
                None => value_span,
            };
            elements.push(SpannedHsonElement {
                value,
                value_span,
                trailing_comma_span,
                element_span,
            });
        }

        let close_span = if matches!(self.current().kind, HsonTokenKind::RParen) {
            self.advance().span
        } else {
            let err_span = self.current().span;
            self.push_parse("expected `)` after enum payload", err_span);
            err_span
        };
        let span = Span {
            start: open_span.start,
            end: close_span.end,
        };
        let inner_span = Span {
            start: open_span.end,
            end: close_span.start.max(open_span.end),
        };
        SpannedHsonSeq {
            style: HsonSeqStyle::Tuple,
            span,
            open_span,
            close_span,
            inner_span,
            elements,
        }
    }

    fn parse_tuple(&mut self, open_span: Span) -> SpannedHsonValue {
        self.skip_newlines();
        if matches!(self.current().kind, HsonTokenKind::RParen) {
            let close = self.advance();
            let close_span = close.span;
            let span = Span {
                start: open_span.start,
                end: close_span.end,
            };
            let inner_span = Span {
                start: open_span.end,
                end: close_span.start,
            };
            return SpannedHsonValue::new(
                SpannedHsonKind::Tuple(Box::new(SpannedHsonSeq {
                    style: HsonSeqStyle::Tuple,
                    span,
                    open_span,
                    close_span,
                    inner_span,
                    elements: Vec::new(),
                })),
                span,
            );
        }

        let mut elements = Vec::new();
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
            let value = self.parse_value();
            let value_span = value.span;
            self.skip_newlines();
            if matches!(self.current().kind, HsonTokenKind::Comma) {
                has_comma = true;
                let comma = self.advance();
                let element_span = Span::join(&value_span, &comma.span);
                elements.push(SpannedHsonElement {
                    value,
                    value_span,
                    trailing_comma_span: Some(comma.span),
                    element_span,
                });
                self.skip_newlines();
                if matches!(self.current().kind, HsonTokenKind::RParen) {
                    break;
                }
                continue;
            }
            elements.push(SpannedHsonElement {
                value,
                value_span,
                trailing_comma_span: None,
                element_span: value_span,
            });
            break;
        }

        let close_span = if matches!(self.current().kind, HsonTokenKind::RParen) {
            self.advance().span
        } else {
            let err_span = self.current().span;
            self.push_parse("expected `)` after tuple", err_span);
            err_span
        };
        let span = Span {
            start: open_span.start,
            end: close_span.end,
        };
        if elements.len() == 1 && !has_comma && self.budget_exceeded.is_none() {
            self.push_value(
                "parenthesized expressions are not allowed in HSON; use `(value,)` for a single-element tuple",
                span,
                Some("add a trailing comma `(value,)` for a 1-element tuple or remove the parentheses"),
            );
            return SpannedHsonValue::null(span);
        }
        let inner_span = Span {
            start: open_span.end,
            end: close_span.start.max(open_span.end),
        };
        SpannedHsonValue::new(
            SpannedHsonKind::Tuple(Box::new(SpannedHsonSeq {
                style: HsonSeqStyle::Tuple,
                span,
                open_span,
                close_span,
                inner_span,
                elements,
            })),
            span,
        )
    }

    fn parse_list(&mut self, open_span: Span) -> SpannedHsonValue {
        let mut elements = Vec::new();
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
            let value = self.parse_value();
            let value_span = value.span;
            self.skip_newlines();
            let trailing_comma_span = if matches!(self.current().kind, HsonTokenKind::Comma) {
                let comma = self.advance();
                self.skip_newlines();
                Some(comma.span)
            } else {
                if !matches!(self.current().kind, HsonTokenKind::RBracket) && !self.at_eof() {
                    if matches!(
                        self.current().kind,
                        HsonTokenKind::RBrace | HsonTokenKind::RParen
                    ) {
                        elements.push(SpannedHsonElement {
                            value,
                            value_span,
                            trailing_comma_span: None,
                            element_span: value_span,
                        });
                        break;
                    }
                    self.push_parse("expected `,` or `]` after list element", self.current().span);
                }
                None
            };
            let element_span = match trailing_comma_span {
                Some(comma_span) => Span::join(&value_span, &comma_span),
                None => value_span,
            };
            elements.push(SpannedHsonElement {
                value,
                value_span,
                trailing_comma_span,
                element_span,
            });
        }

        let close_span = if matches!(self.current().kind, HsonTokenKind::RBracket) {
            self.advance().span
        } else {
            let err_span = self.current().span;
            self.push_parse("expected `]` after list", err_span);
            err_span
        };
        let span = Span {
            start: open_span.start,
            end: close_span.end,
        };
        let inner_span = Span {
            start: open_span.end,
            end: close_span.start.max(open_span.end),
        };
        SpannedHsonValue::new(
            SpannedHsonKind::List(Box::new(SpannedHsonSeq {
                style: HsonSeqStyle::List,
                span,
                open_span,
                close_span,
                inner_span,
                elements,
            })),
            span,
        )
    }

    fn parse_map(&mut self, dot_span: Span) -> SpannedHsonValue {
        let open_brace = self.advance(); // LBrace
        let open_brace_span = open_brace.span;
        let open_span = Span::join(&dot_span, &open_brace_span);
        let mut entries: IndexMap<String, SpannedHsonEntry> = IndexMap::new();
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
            let key_info = match &key_tok.kind {
                HsonTokenKind::Ident(name) => {
                    let owned = (*name).to_owned();
                    self.advance();
                    Some((owned, HsonKeyStyle::Ident))
                }
                HsonTokenKind::String { .. } => {
                    let HsonTokenKind::String { value, style } = self.advance().kind else {
                        unreachable!()
                    };
                    Some((value, HsonKeyStyle::from(style)))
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
            let mut pending_entry: Option<(
                String,
                HsonKeyStyle,
                Span,
                Span,
                SpannedHsonValue,
            )> = None;
            if matches!(self.current().kind, HsonTokenKind::Colon) {
                let colon_tok = self.advance();
                let val = self.parse_value();
                let val_span = val.span;
                if let Some((name, key_style)) = key_info {
                    let field_span = Span::join(&key_tok.span, &val_span);
                    if entries.contains_key(&name) {
                        self.push_value(
                            format!("duplicate map key `{name}`"),
                            field_span,
                            Some(
                                "remove one key or rename it; later values do not override earlier values",
                            ),
                        );
                    } else {
                        pending_entry =
                            Some((name, key_style, key_tok.span, colon_tok.span, val));
                    }
                }
            } else {
                self.push_parse("expected `:` after map field name", self.current().span);
                let _ = self.recover_to_item_boundary(self.current().span);
            }

            let saw_newline = self.skip_newlines();
            let mut broke_early = false;
            let trailing_comma_span = if matches!(self.current().kind, HsonTokenKind::Comma) {
                let comma = self.advance();
                self.skip_newlines();
                Some(comma.span)
            } else {
                if !saw_newline
                    && !matches!(self.current().kind, HsonTokenKind::RBrace)
                    && !self.at_eof()
                {
                    if matches!(
                        self.current().kind,
                        HsonTokenKind::RBracket | HsonTokenKind::RParen
                    ) {
                        broke_early = true;
                    } else {
                        self.push_parse("expected `,` or `}` after map field", self.current().span);
                    }
                }
                None
            };

            if let Some((name, key_style, key_span, colon_span, value)) = pending_entry {
                let value_span = value.span;
                let entry_span = match trailing_comma_span {
                    Some(comma_span) => Span::join(&key_span, &comma_span),
                    None => Span::join(&key_span, &value_span),
                };
                entries.insert(
                    name.clone(),
                    SpannedHsonEntry {
                        key: name,
                        key_style,
                        key_span,
                        colon_span,
                        value,
                        value_span,
                        trailing_comma_span,
                        entry_span,
                    },
                );
            }

            if broke_early {
                break;
            }
        }

        let close_brace_span = if matches!(self.current().kind, HsonTokenKind::RBrace) {
            self.advance().span
        } else {
            let err_span = self.current().span;
            self.push_parse("expected `}` after map", err_span);
            err_span
        };
        let span = Span {
            start: dot_span.start,
            end: close_brace_span.end,
        };
        let inner_span = Span {
            start: open_brace_span.end,
            end: close_brace_span.start.max(open_brace_span.end),
        };
        SpannedHsonValue::new(
            SpannedHsonKind::Map(Box::new(SpannedHsonMap {
                span,
                dot_span,
                open_brace_span,
                open_span,
                close_brace_span,
                inner_span,
                entries,
            })),
            span,
        )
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
