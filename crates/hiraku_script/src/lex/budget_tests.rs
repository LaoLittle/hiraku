use super::*;

#[test]
fn nested_templates_and_comments_reject_on_a_small_stack() {
    std::thread::Builder::new().stack_size(256 * 1024).spawn(|| {
        let source = format!("{}0{}", "\"${".repeat(4096), "}\"".repeat(4096));
        assert!(matches!(Cursor::new(&source).advance_token().kind,
            TokenKind::Literal { kind: LiteralKind::Str { terminated: false }, .. }));
        let source = format!("{}{}", "/*".repeat(4096), "*/".repeat(4096));
        assert!(matches!(tokenize(&source).next().unwrap().kind,
            TokenKind::BlockComment { terminated: false, .. }));
        assert!(matches!(tokenize("\"valid ${name}\"").next().unwrap().kind,
            TokenKind::Literal { kind: LiteralKind::Str { terminated: true }, .. }));
    }).unwrap().join().unwrap();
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
    assert!(tokens.by_ref().take(crate::limits::MAX_SYNTAX_NODES).all(|token| token.kind == TokenKind::Semi));
    assert_eq!(tokens.next().unwrap().kind, TokenKind::Unknown);
    assert!(tokens.next().is_none());
    assert_eq!(tokenize("answer").next().unwrap().kind, TokenKind::Ident);
}

#[test]
fn raw_and_mixed_quote_templates_keep_delimiter_behavior() {
    for source in [r####""outer ${'inner ${"leaf"}'}""####, r####""""outer ${"""raw leaf"""}""""####] {
        let token = tokenize(source).next().unwrap();
        assert_eq!(token.len as usize, source.len());
        assert!(matches!(token.kind, TokenKind::Literal {
            kind: LiteralKind::Str { terminated: true } | LiteralKind::RawStr { terminated: true }, ..
        }));
    }
}

#[test]
fn standalone_unescape_and_identifier_entries_admit_source_first() {
    use super::unescape::{EscapeError, Mode};
    let source = "a".repeat(crate::limits::MAX_SOURCE_BYTES + 1);
    assert!(!is_ident(&source));
    assert_eq!(strip_shebang(&format!("#!{source}")), None);
    assert_eq!(super::unescape::unescape_char(&source), Err(EscapeError::SourceBudget));
    assert_eq!(super::unescape::unescape_byte(&source), Err(EscapeError::SourceBudget));
    let mut calls = 0;
    super::unescape::unescape_literal(&source, Mode::Str, &mut |range, value| {
        calls += 1;
        assert_eq!(range, 0..source.len());
        assert_eq!(value, Err(EscapeError::SourceBudget));
    });
    assert_eq!(calls, 1);
    assert_eq!(super::unescape::unescape_char("a"), Ok('a'));
}
