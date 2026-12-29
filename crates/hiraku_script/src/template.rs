//! Lexical helpers for string literals: `${...}` interpolation bounds and
//! `#env.path` reads in translatable rich text.

use crate::{EnvReference, Expr, ExprKind, Span};

/// Return the byte offset of the matching `}` in the source immediately
/// after `${`, ignoring braces inside comments and nested literals.
pub fn expression_end(source: &str) -> Option<usize> {
    use crate::lex::{LiteralKind, TokenKind};
    if source.len() > crate::limits::MAX_SOURCE_BYTES { return None; }
    let mut braces = 0usize;
    let mut offset = 0;
    for token in crate::lex::tokenize_with_template_expressions(source, false) {
        match token.kind {
            TokenKind::OpenBrace => braces += 1,
            TokenKind::CloseBrace if braces == 0 => return Some(offset),
            TokenKind::CloseBrace => braces -= 1,
            TokenKind::Literal {
                kind:
                    LiteralKind::Str { terminated: false } | LiteralKind::RawStr { terminated: false },
                ..
            } => return None,
            _ => {}
        }
        offset += token.len as usize;
    }
    None
}

fn is_path_char(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

/// Distinct `env.a.b` candidates in a string literal, as the ordinary reads
/// `a.b` they denote. This lexical scan over-approximates Typst parsing so
/// module resolution and dependency walks see every root a template can read;
/// typed lowering uses the exact paths from `hiraku_text`.
pub(crate) fn env_references(text: &str, span: Span) -> Vec<EnvReference> {
    let mut references: Vec<EnvReference> = Vec::new();
    for (start, _) in text.match_indices("env.") {
        if text[..start].chars().next_back().is_some_and(|ch| is_path_char(ch) || ch == '.') {
            continue;
        }
        let rest = &text[start + 4..];
        let mut end = 0;
        loop {
            let segment = rest[end..].find(|ch| !is_path_char(ch)).map_or(rest.len() - end, |len| len);
            if segment == 0 || rest[end..].starts_with(|ch: char| ch.is_ascii_digit()) {
                break;
            }
            end += segment;
            if !rest[end..].starts_with('.') || !rest[end + 1..].starts_with(is_path_char) {
                break;
            }
            end += 1;
        }
        let path = rest[..end].trim_end_matches('.');
        if path.is_empty() || references.iter().any(|reference| reference.path == path) {
            continue;
        }
        references.push(EnvReference { path: path.to_owned(), value: path_expression(path, span) });
    }
    references
}

/// Exact `#env.path` check using the Typst template parser (`hiraku_text`),
/// used when validating whether a string literal actually performs template
/// environment reads (as opposed to conservative lexical discovery in
/// [`env_references`]).
pub(crate) fn has_exact_template_env_reads(text: &str) -> bool {
    hiraku_text::template::Template::parse(text)
        .is_ok_and(|template| template.env_paths().next().is_some())
}

/// The ordinary `a.b.c` read for an env path.
pub(crate) fn path_expression(path: &str, span: Span) -> Expr {
    let mut parts = path.split('.');
    let mut value = Expr { kind: ExprKind::Ident(parts.next().unwrap_or_default().to_owned()), span };
    for name in parts {
        value = Expr { kind: ExprKind::Member { object: Box::new(value), name: name.to_owned() }, span };
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_scan_finds_markup_and_code_reads_in_static_strings() {
        let span = Span { start: 0, end: 0 };
        let paths = |text: &str| {
            env_references(text, span).into_iter().map(|reference| reference.path).collect::<Vec<_>>()
        };
        assert_eq!(
            paths("#let n = env.player.name;#ruby(env.reading)[#n] #env.player.name. myenv.x"),
            ["player.name", "reading"]
        );
        assert_eq!(paths("${env.name}"), ["name"]);
        assert!(paths("#env. env.1").is_empty());
    }
}
