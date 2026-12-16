use super::super::*;

#[test]
fn fluent_callbacks_and_nested_siblings_are_not_one_spine() {
    let children =
        "Button().label(\"A long label\").padding(1, 2, 3, 4).onClick { value = 1 }\n".repeat(256);
    let source = format!("{}{}{}", "Panel {\n".repeat(12), children, "}\n".repeat(12));
    assert!(parse_program(&source).is_ok());
    // Interpolations deliberately share one literal span across all nodes.
    assert!(parse_interpolation(&source, Span { start: 7, end: 12 }).is_ok());
}

#[test]
fn trivia_is_not_syntax_creation_work() {
    let source = format!(
        "{}let ok = 1",
        "/* comment */ \n".repeat(crate::limits::MAX_SYNTAX_NODES)
    );
    assert!(parse_program(&source).is_ok());
}

#[test]
fn compound_targets_and_speculative_generics_remain_bounded() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            for source in [
                format!("target{} += 1", ".field".repeat(4096)),
                format!("call<{}Int", "Pair<Int,".repeat(4096)),
                format!("1{}", " ?: 1".repeat(4096)),
                format!("1{}", " : 1".repeat(4096)),
            ] {
                assert_eq!(
                    parse_program(&source).unwrap_err()[0].kind,
                    ParseErrorKind::SyntaxDepthBudget
                );
                let literal = Span { start: 7, end: 12 };
                let error = parse_interpolation(&source, literal).unwrap_err().remove(0);
                assert_eq!(error.kind, ParseErrorKind::SyntaxDepthBudget);
                assert_eq!(error.span, literal);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
