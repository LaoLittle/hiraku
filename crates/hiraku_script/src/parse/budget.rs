//! Grammar-local construction budgets; siblings contribute a maximum, not a sum.
use super::{ParseError, ParseErrorKind};
use crate::{limits::*, span::Span};

pub(super) fn admit_source(source: &str, templates: bool) -> Result<(), Vec<ParseError>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(vec![ParseError::budget(
            ParseErrorKind::SourceBudget,
            Span {
                start: 0,
                end: source.len(),
            },
        )]);
    }
    let mut offset = 0;
    let mut work = 0;
    for token in crate::lex::tokenize_with_template_expressions(source, templates) {
        use crate::lex::TokenKind as T;
        if matches!(
            token.kind,
            T::Whitespace | T::LineComment { .. } | T::BlockComment { .. } | T::NewLine
        ) {
            offset += token.len as usize;
            continue;
        }
        work += 1;
        if work > MAX_SYNTAX_NODES {
            return Err(vec![ParseError::budget(
                ParseErrorKind::SyntaxWorkBudget,
                Span {
                    start: offset,
                    end: offset + token.len as usize,
                },
            )]);
        }
        offset += token.len as usize;
    }
    Ok(())
}

#[derive(Default)]
struct Frame {
    height: usize,
    wrappers: usize,
    recursion: usize,
}

#[derive(Default)]
pub(super) struct Construction {
    frames: Vec<Frame>,
    recursion: usize,
    work: usize,
}

impl Construction {
    pub(super) fn enter(
        &mut self,
        wrappers: usize,
        recursion: usize,
    ) -> Result<(), ParseErrorKind> {
        // Recursive syntax entries retain a small, fixed number of native
        // frames. Operator precedence and prefix chains use explicit stacks.
        if self.recursion + recursion > MAX_SYNTAX_DEPTH {
            return Err(ParseErrorKind::SyntaxDepthBudget);
        }
        self.charge(wrappers)?;
        self.recursion += recursion;
        self.frames.push(Frame {
            height: 0,
            wrappers,
            recursion,
        });
        Ok(())
    }

    pub(super) fn leave(&mut self) -> Result<(), ParseErrorKind> {
        let frame = self.frames.pop().expect("balanced parser budget frame");
        self.recursion -= frame.recursion;
        let height = frame.height + frame.wrappers;
        if height > MAX_SYNTAX_DEPTH {
            return Err(ParseErrorKind::SyntaxDepthBudget);
        }
        if let Some(parent) = self.frames.last_mut() {
            parent.height = parent.height.max(height);
        }
        Ok(())
    }

    pub(super) fn wrap(&mut self, count: usize) -> Result<(), ParseErrorKind> {
        self.charge(count)?;
        let frame = self.frames.last_mut().expect("syntax construction frame");
        if frame.height + frame.wrappers + count > MAX_SYNTAX_DEPTH {
            return Err(ParseErrorKind::SyntaxDepthBudget);
        }
        frame.height += count;
        Ok(())
    }

    pub(super) fn take_height(&mut self) -> usize {
        let frame = self.frames.last_mut().expect("syntax construction frame");
        std::mem::take(&mut frame.height)
    }

    pub(super) fn set_height(&mut self, height: usize) {
        self.frames
            .last_mut()
            .expect("syntax construction frame")
            .height = height;
    }

    pub(super) fn charge(&mut self, count: usize) -> Result<(), ParseErrorKind> {
        if count > MAX_SYNTAX_NODES - self.work {
            return Err(ParseErrorKind::SyntaxWorkBudget);
        }
        self.work += count;
        Ok(())
    }
}

pub(super) fn is_member_continuation(tokens: &[super::Token], next: usize) -> bool {
    use super::TokenKind as T;
    if !matches!(tokens.get(next).map(|token| &token.kind), Some(T::Dot)) {
        return false;
    }
    // Exactly the parser's when-arm lookahead; an arm is a sibling, not a
    // postfix continuation of the preceding arm's expression.
    let mut cursor = next + 2;
    if matches!(tokens.get(cursor).map(|token| &token.kind), Some(T::LParen)) {
        let mut depth = 1usize;
        cursor += 1;
        while depth > 0 {
            match tokens.get(cursor).map(|token| &token.kind) {
                Some(T::LParen) => depth += 1,
                Some(T::RParen) => depth -= 1,
                None | Some(T::Eof) => break,
                _ => {}
            }
            cursor += 1;
        }
    }
    if matches!(tokens.get(cursor).map(|token| &token.kind), Some(T::Ident(name)) if name == "if") {
        return false;
    }
    !(matches!(tokens.get(cursor).map(|token| &token.kind), Some(T::Minus))
        && matches!(tokens.get(cursor + 1).map(|token| &token.kind), Some(T::Gt)))
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn rejects_deep_and_flat_syntax_before_construction() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                for source in [
                    format!("{}1{}", "(".repeat(4096), ")".repeat(4096)),
                    format!("{}true", "!".repeat(4096)),
                    format!("1{}", "+1".repeat(4096)),
                    format!("value{}", ".field".repeat(4096)),
                    format!(
                        "type T = {}Int{}",
                        "Optional<".repeat(4096),
                        ">".repeat(4096)
                    ),
                    format!("type T = {}Int", "() -> ".repeat(4096)),
                    format!("type T = {}Int", "Pair<Int,".repeat(4096)),
                    format!("true{}", " ||\ntrue".repeat(4096)),
                    format!("{}{{}}", "if true {} else ".repeat(4096)),
                    format!("{}1{}", "if true { ".repeat(4096), " }".repeat(4096)),
                    format!("{}1{}", "f'{".repeat(32), "}'".repeat(32)),
                    format!("type T = Root{}", ".Field".repeat(4096)),
                ] {
                    let errors = parse_program(&source).unwrap_err();
                    assert_eq!(errors[0].kind, ParseErrorKind::SyntaxDepthBudget);
                    assert!(parse_program("let ok = [1, 2, 3]").is_ok());
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn wide_siblings_are_not_depth() {
        let source = format!("[{}]", vec!["1"; 4096].join(","));
        assert!(parse_program(&source).is_ok());
        assert!(parse_program(&"let x = 1\n".repeat(4096)).is_ok());
        let source = format!("[{}]", vec!["1 < 2"; 4096].join(","));
        assert!(parse_program(&source).is_ok());
        let source = format!("type T = {}", vec!["Int"; 4096].join("|"));
        assert!(parse_program(&source).is_ok());
    }

    #[test]
    fn source_and_work_reject_and_interpolation_keeps_literal_span() {
        let source = " ".repeat(crate::limits::MAX_SOURCE_BYTES + 1);
        assert_eq!(
            parse_program(&source).unwrap_err()[0].kind,
            ParseErrorKind::SourceBudget
        );
        assert_eq!(
            parse_literal_program(&source).unwrap_err()[0].kind,
            ParseErrorKind::SourceBudget
        );
        let literal = crate::span::Span { start: 7, end: 12 };
        let error = parse_interpolation(&source, literal).unwrap_err().remove(0);
        assert_eq!(error.kind, ParseErrorKind::SourceBudget);
        assert_eq!(error.span, literal);
        let source = "1\n".repeat(crate::limits::MAX_SYNTAX_NODES / 2 + 1);
        assert_eq!(
            parse_program(&source).unwrap_err()[0].kind,
            ParseErrorKind::SyntaxWorkBudget
        );
        assert!(parse_program("1").is_ok());
    }

    #[test]
    fn multiline_postfix_chain_cannot_reset_depth() {
        let source = format!("value{}", "\n.field()".repeat(4096));
        assert_eq!(
            parse_program(&source).unwrap_err()[0].kind,
            ParseErrorKind::SyntaxDepthBudget
        );
        assert!(parse_program("value\n.field()\n.other()").is_ok());
    }
}

#[cfg(test)]
mod regressions;
