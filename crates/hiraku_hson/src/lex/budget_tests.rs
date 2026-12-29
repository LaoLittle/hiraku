use super::*;

#[test]
fn nested_templates_and_comments_reject_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let source = format!("{}0{}", "\"${".repeat(4096), "}\"".repeat(4096));
            assert!(matches!(
                Cursor::new(&source).advance_token().kind,
                TokenKind::Literal {
                    kind: LiteralKind::Str { terminated: false },
                    ..
                }
            ));
            let source = format!("{}{}", "/*".repeat(4096), "*/".repeat(4096));
            assert!(matches!(
                tokenize(&source).next().unwrap().kind,
                TokenKind::BlockComment {
                    terminated: false,
                    ..
                }
            ));
            assert!(matches!(
                tokenize("\"valid ${name}\"").next().unwrap().kind,
                TokenKind::Literal {
                    kind: LiteralKind::Str { terminated: true },
                    ..
                }
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn oversized_source_and_token_work_have_finite_unknown_tokens() {
    let source = " ".repeat(crate::limits::MAX_SOURCE_BYTES + 1);
    let mut cursor = Cursor::new(&source);
    assert_eq!(cursor.advance_token().kind, TokenKind::Unknown);
    assert_eq!(cursor.advance_token().kind, TokenKind::Eof);
    assert_eq!(tokenize(&source).count(), 1);
    assert_eq!(validate_raw_str(&source), Err(RawStrError::NoTerminator));
    let source = ";".repeat(crate::limits::MAX_SYNTAX_NODES + 1);
    let mut tokens = tokenize(&source);
    assert!(
        tokens
            .by_ref()
            .take(crate::limits::MAX_SYNTAX_NODES)
            .all(|token| token.kind == TokenKind::Semi)
    );
    assert_eq!(tokens.next().unwrap().kind, TokenKind::Unknown);
    assert!(tokens.next().is_none());
    assert_eq!(tokenize("answer").next().unwrap().kind, TokenKind::Ident);
}

#[test]
fn raw_and_mixed_quote_templates_keep_delimiter_behavior() {
    for source in [
        r####""outer ${'inner ${"leaf"}'}""####,
        r####""""outer ${"""raw leaf"""}""""####,
    ] {
        let token = tokenize(source).next().unwrap();
        assert_eq!(token.len as usize, source.len());
        assert!(matches!(
            token.kind,
            TokenKind::Literal {
                kind: LiteralKind::Str { terminated: true }
                    | LiteralKind::RawStr { terminated: true },
                ..
            }
        ));
    }
}

#[test]
fn standalone_unescape_and_identifier_entries_admit_source_first() {
    use super::unescape::{EscapeError, Mode};
    let source = "a".repeat(crate::limits::MAX_SOURCE_BYTES + 1);
    assert!(!is_ident(&source));
    assert_eq!(strip_shebang(&format!("#!{source}")), None);
    assert_eq!(
        super::unescape::unescape_char(&source),
        Err(EscapeError::SourceBudget)
    );
    assert_eq!(
        super::unescape::unescape_byte(&source),
        Err(EscapeError::SourceBudget)
    );
    let mut calls = 0;
    super::unescape::unescape_literal(&source, Mode::Str, &mut |range, value| {
        calls += 1;
        assert_eq!(range, 0..source.len());
        assert_eq!(value, Err(EscapeError::SourceBudget));
    });
    assert_eq!(calls, 1);
    assert_eq!(super::unescape::unescape_char("a"), Ok('a'));
}

fn kinds(source: &str) -> Vec<(TokenKind, &str)> {
    let mut offset = 0;
    tokenize(source)
        .map(|token| {
            let start = offset;
            offset += token.len as usize;
            (token.kind, &source[start..offset])
        })
        .collect()
}

fn single_literal(source: &str, template_expressions: bool) -> LiteralKind {
    let mut tokens = tokenize_with_template_expressions(source, template_expressions);
    let token = tokens.next().expect("one token");
    assert_eq!(token.len as usize, source.len(), "{source}");
    assert!(tokens.next().is_none(), "{source}");
    match token.kind {
        TokenKind::Literal { kind, .. } => kind,
        other => panic!("{source}: expected literal, got {other:?}"),
    }
}

#[test]
fn format_strings_lex_as_single_balanced_tokens() {
    for template_expressions in [true, false] {
        for source in [
            r#"f"a {x} b""#,
            r#"f"""#,
            r#"f"{{literal}} {x}""#,
            r#"f"}} and {{""#,
            r#"f"{ .{ a: 1, b: [2] } }""#,
            r#"f"{x ?: 0:>4}""#,
            r#"f"outer {f"inner {"leaf"}"} done""#,
            r#"f"{"}"} {'{'}""#,
            r#"f"escaped \" quote {x}""#,
            r#"f"{x /* } */} {y // }
}""#,
            "f'single {x} quoted'",
        ] {
            assert_eq!(
                single_literal(source, template_expressions),
                LiteralKind::FormatStr { terminated: true },
                "{source}"
            );
        }
        for source in [
            "f\"\"\"multi {x}\n  line {{ }}\n\"\"\"",
            r#"f"""{f"""{y}"""}""""#,
        ] {
            assert_eq!(
                single_literal(source, template_expressions),
                LiteralKind::RawFormatStr { terminated: true },
                "{source}"
            );
        }
        for source in [r#"f"abc {x"#, r#"f"{""#, r#"f"abc"#, "f\"\"\"abc {x}\"\""] {
            assert!(
                matches!(
                    single_literal(source, template_expressions),
                    LiteralKind::FormatStr { terminated: false }
                        | LiteralKind::RawFormatStr { terminated: false }
                ),
                "{source}"
            );
        }
    }
}

#[test]
fn format_prefix_requires_adjacent_quote_and_leaves_identifiers_alone() {
    let kinds = |source| {
        self::kinds(source)
            .into_iter()
            .filter(|(kind, _)| !matches!(kind, TokenKind::Whitespace))
            .map(|(kind, text)| (kind, text.to_owned()))
            .collect::<Vec<_>>()
    };
    let spaced = kinds(r#"f "x""#);
    assert_eq!(spaced[0], (TokenKind::Ident, "f".into()));
    assert!(matches!(
        spaced[1].0,
        TokenKind::Literal {
            kind: LiteralKind::Str { terminated: true },
            ..
        }
    ));
    let call = kinds(r#"f("x")"#);
    assert_eq!(call[0], (TokenKind::Ident, "f".into()));
    assert_eq!(call[1].0, TokenKind::OpenParen);
    let member = kinds(".f");
    assert_eq!(member[1], (TokenKind::Ident, "f".into()));
    let field = kinds("f: 1");
    assert_eq!(field[0], (TokenKind::Ident, "f".into()));
    assert_eq!(field[1].0, TokenKind::Colon);
    assert_eq!(kinds(r#"elf"x""#)[0], (TokenKind::UnknownPrefix, "elf".into()));
    assert_eq!(kinds("foo")[0], (TokenKind::Ident, "foo".into()));
    // Inside interpolations, `xf"..."` is an identifier followed by a string.
    assert_eq!(
        single_literal(r#""${xf"a"}""#, true),
        LiteralKind::Str { terminated: true }
    );
}

#[test]
fn format_string_parts_split_text_escapes_expressions_and_specs() {
    let content = r#"Hi {name}, {{x}} {count:02} {x ?: 0} {y ?: 1:>4} {.{ a: 1 }} {f"{z}"} {"}"}"#;
    let parts = format_string_parts(content, false).expect("valid format string");
    let mut rendered = Vec::new();
    for part in &parts {
        rendered.push(match part {
            FormatPart::Text(range) => format!("T({})", &content[range.clone()]),
            FormatPart::Brace { brace, range } => {
                assert_eq!(range.len(), 2);
                format!("B({brace})")
            }
            FormatPart::Expr { range, expr, spec } => {
                assert_eq!(&content[range.start..range.start + 1], "{");
                assert_eq!(&content[range.end - 1..range.end], "}");
                match spec {
                    Some(spec) => format!(
                        "E({}|{})",
                        content[expr.clone()].trim(),
                        &content[spec.clone()]
                    ),
                    None => format!("E({})", content[expr.clone()].trim()),
                }
            }
        });
    }
    assert_eq!(
        rendered,
        [
            "T(Hi )",
            "E(name)",
            "T(, )",
            "B({)",
            "T(x)",
            "B(})",
            "T( )",
            "E(count|02)",
            "T( )",
            "E(x ?: 0)",
            "T( )",
            "E(y ?: 1|>4)",
            "T( )",
            "E(.{ a: 1 })",
            "T( )",
            "E(f\"{z}\")",
            "T( )",
            "E(\"}\")",
        ]
    );

    let escaped = r"a \{ b \\{c}";
    let parts = format_string_parts(escaped, false).unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0], FormatPart::Text(0..9));
    assert!(matches!(&parts[1], FormatPart::Expr { expr, .. } if &escaped[expr.clone()] == "c"));
    let raw = r"a \{c}";
    let parts = format_string_parts(raw, true).unwrap();
    assert!(matches!(parts[1], FormatPart::Expr { .. }));

    // Ordinary string literals inside `f"{...}"` interpolations treat `"${"` as plain static text.
    let unclosed_dollar = r#"{"${"}"#;
    let parts = format_string_parts(unclosed_dollar, false)
        .expect("ordinary string containing unclosed `${` inside format expr must parse");
    assert_eq!(
        parts,
        vec![FormatPart::Expr {
            range: 0..unclosed_dollar.len(),
            expr: 1..unclosed_dollar.len() - 1,
            spec: None,
        }]
    );
    assert_eq!(
        single_literal(r#"f"{"${"}""#, false),
        LiteralKind::FormatStr { terminated: true }
    );
    // P1-05: default `tokenize` must agree with `format_string_parts` on nested `"${"`.
    assert_eq!(
        single_literal(r#"f"{"${"}""#, true),
        LiteralKind::FormatStr { terminated: true }
    );
    let default_tokens: Vec<_> = tokenize(r#"f"{"${"}""#).collect();
    assert_eq!(default_tokens.len(), 1);
    assert!(matches!(
        default_tokens[0].kind,
        TokenKind::Literal {
            kind: LiteralKind::FormatStr { terminated: true },
            ..
        }
    ));

    for (bad, message) in [
        ("oops }", "unmatched `}`"),
        ("{}", "empty expression"),
        ("{  }", "empty expression"),
        ("{x", "unterminated `{`"),
        ("{x:02", "unterminated `{`"),
        ("{\"x}", "unterminated `{`"),
        ("{x:{w}}", "cannot contain `{`"),
    ] {
        let error = format_string_parts(bad, false).expect_err(bad);
        assert!(error.message.contains(message), "{bad}: {error:?}");
        assert!(error.range.end <= bad.len(), "{bad}: {error:?}");
    }
}
