//! Conservative CST formatter. Newline boundaries and token spelling are semantic
//! in HKS, so this pass never reflows statements or rewrites strings/comments.
use crate::{cst::SyntaxTree, lex::TokenKind, parse::ParseError};

#[derive(Clone, Copy, Debug)]
pub struct FormatOptions {
    pub indent_width: usize,
    pub insert_spaces: bool,
}
impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indent_width: 4,
            insert_spaces: true,
        }
    }
}
pub fn format_source(source: &str, options: FormatOptions) -> Result<String, Vec<ParseError>> {
    let tree = SyntaxTree::parse(source);
    format_tree(&tree, options)
}

/// Format an existing immutable editor snapshot without lexing/parsing again.
pub fn format_tree(tree: &SyntaxTree, options: FormatOptions) -> Result<String, Vec<ParseError>> {
    if !tree.errors.is_empty() {
        return Err(tree.errors.clone());
    }
    let source = &tree.source;
    let mut output = String::new();
    let mut depth: usize = 0;
    let mut line_start = true;
    let mut space = false;
    for token in &tree.tokens {
        let text = tree.token_text(token);
        match token.kind {
            TokenKind::Whitespace => {
                if !line_start {
                    space = true;
                }
                continue;
            }
            TokenKind::NewLine => {
                // The shared lexer treats CR as whitespace and LF as NewLine.
                if text == "\n"
                    && token.span.start > 0
                    && source.as_bytes()[token.span.start - 1] == b'\r'
                    && !output.ends_with('\r')
                {
                    output.push('\r');
                }
                output.push_str(text);
                line_start = true;
                space = false;
                continue;
            }
            TokenKind::CloseBrace | TokenKind::CloseBracket | TokenKind::CloseParen => {
                depth = depth.saturating_sub(1)
            }
            _ => {}
        }
        if line_start {
            if options.insert_spaces {
                output.push_str(&" ".repeat(depth * options.indent_width.clamp(1, 16)));
            } else {
                output.push_str(&"\t".repeat(depth));
            }
        } else if space {
            output.push(' ');
        }
        output.push_str(text);
        space = false;
        line_start = text.ends_with('\n');
        if matches!(
            token.kind,
            TokenKind::OpenBrace | TokenKind::OpenBracket | TokenKind::OpenParen
        ) {
            depth += 1;
        }
    }
    if !output.is_empty() && !output.ends_with('\n') {
        output.push_str(if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conditional_newlines_and_expression_spans_survive_formatting() {
        for (source, statements) in [
            ("if ready() { a() }\n(b())", 2),
            ("if ready() { a() }\n-1", 2),
            ("if ready() { a() }\n\nelse { b() }", 1),
            ("if ready() { a() }\nelse if done() { b() }\nelse { c() }\n-1", 2),
            ("let x = if ready() {\n  1\n}\nelse {\n  2\n}", 1),
            (r#"if ready() { "A" } else { "B" }: "line""#, 1),
            (r#"'${if true { "abc" } else { "cd" }}'"#, 1),
        ] {
            let tree = SyntaxTree::parse(source);
            let formatted = format_tree(&tree, FormatOptions::default()).unwrap();
            assert_eq!(tree.reconstructed(), source);
            for tree in [tree, SyntaxTree::parse(formatted.as_str())] {
                assert_eq!(tree.ast.as_ref().unwrap().statements.len(), statements, "{source}");
                assert_eq!(
                    tree.nodes.iter().filter(|n| n.kind == crate::cst::SyntaxKind::Statement).count(),
                    statements,
                    "{source}"
                );
                assert_eq!(format_tree(&tree, FormatOptions::default()).unwrap(), formatted);
            }
        }
    }

    #[test]
    fn duration_units_survive_cst_format_and_block_roundtrips() {
        let source = "// @block(entry)\nlet exact = 9_007_199.254_740_993s\n// @block(next)\nlet min: Duration = -9223372036.854775808s\n";
        let tree = SyntaxTree::parse(source);
        assert!(tree.errors.is_empty());
        let formatted = format_tree(&tree, FormatOptions::default()).expect("duration formatting");
        let document = crate::parse_block_document(&formatted).expect("duration blocks");
        let rendered = document.render();
        for source in [tree.reconstructed(), formatted, rendered] {
            let syntax = crate::parse_program(&source).expect("roundtrip duration syntax");
            let arena = crate::HirArena::new();
            let hir = crate::lower_to_hir(&arena, &syntax, None).expect("roundtrip duration types");
            let mir = crate::lower_hir_to_mir(&hir).expect("roundtrip duration constants");
            let nanos = mir.entry.blocks.iter().flat_map(|block| &block.instructions).filter_map(|instruction| match instruction {
                crate::MirInstruction::Constant { value: crate::MirConstant::Duration(value), .. } => Some(value.as_nanos()),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(nanos, [9_007_199_254_740_993, i64::MIN]);
        }
    }


    #[test]
    fn single_quoted_typst_strings_preserve_original_spelling() {
        let source = "fn example() {\n  let text = '#ruby(\"reader\")[Alice]~#br Bob'\n}\n";
        let formatted =
            format_source(source, FormatOptions::default()).expect("format single quotes");
        assert!(formatted.contains("'#ruby(\"reader\")[Alice]~#br Bob'"));
        assert_eq!(
            format_source(&formatted, FormatOptions::default()).expect("idempotent"),
            formatted
        );
    }

    #[test]
    fn inline_text_id_directives_round_trip() {
        let source = "fn scene() {\n    alice: \"#id[a.001]台词 #env.name\"\n    \"\"\"#id[narration.1]旁白\"\"\"\n    text('#id[ui.title-1]Start')\n}\n";
        let formatted = format_source(source, FormatOptions::default()).expect("format ids");
        assert_eq!(formatted, source);
        crate::parse_program(&formatted).expect("literals with inline #id parse");
    }

    #[test]
    fn standard_library_formatting_is_idempotent_and_keeps_tokens() {
        let source = include_str!("std/core.hks");
        let formatted = format_source(source, FormatOptions::default()).expect("format script std");
        assert_eq!(
            format_source(&formatted, FormatOptions::default()).expect("second pass"),
            formatted
        );
        let significant = |source: &str| {
            let tree = SyntaxTree::parse(source);
            tree.tokens
                .iter()
                .filter(|token| !matches!(token.kind, TokenKind::Whitespace | TokenKind::NewLine))
                .map(|token| (token.kind, tree.token_text(token).to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(significant(source), significant(&formatted));
    }
    #[test]
    fn invalid_source_is_not_rewritten_and_crlf_is_preserved() {
        assert!(format_source("let alice =", FormatOptions::default()).is_err());
        assert_eq!(
            format_source("if true {\r\n\"Hello\"\r\n}\r\n", FormatOptions::default())
                .expect("format"),
            "if true {\r\n    \"Hello\"\r\n}\r\n"
        );
        let comment = "// @block(entry)\r\n\"Hello\" // comment\r\n";
        assert_eq!(
            format_source(comment, FormatOptions::default()).expect("comment CRLF"),
            comment
        );
    }

    #[test]
    fn attributed_declarations_and_defaults_preserve_tight_parens_and_roundtrip() {
        let source = "\
@:label(\"Display\")
global enum Mode {
    @:label(\"Smooth\")
    smooth,
    fast,
}
@:mustUse
global struct Config {
    @:range(0.0, 1.0, soft: (0.1, 0.9), step: 0.05)
    weight: Float = 0.5,
    mode: Mode = .smooth,
}
extend Config {
    @:fluent(group: \"Tuning\", order: 1)
    fn withWeight(self, @:range(0.0, 1.0) weight: Float = 0.75) -> Config {
        Config.{ weight: weight, mode: self.mode }
    }
}
";
        let formatted =
            format_source(source, FormatOptions::default()).expect("format attributed HKS");
        assert!(formatted.contains("@:label(\"Display\")"));
        assert!(formatted.contains("@:range(0.0, 1.0, soft: (0.1, 0.9), step: 0.05)"));
        assert!(formatted.contains("@:fluent(group: \"Tuning\", order: 1)"));
        assert!(!formatted.contains("@:range ("));
        assert_eq!(
            format_source(&formatted, FormatOptions::default()).expect("idempotent format"),
            formatted
        );
        let ast = crate::parse_program(&formatted).expect("formatted attributed HKS parses");
        let arena = crate::HirArena::new();
        crate::lower_to_hir(&arena, &ast, None).expect("formatted attributed HKS lowers");
    }
}
