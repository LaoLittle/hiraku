use super::*;

#[test]
fn normalizes_manual_deep_syntax_without_recursion() {
    std::thread::Builder::new().stack_size(256 * 1024).spawn(|| {
        let span = crate::span::Span { start: 0, end: 0 };
        let mut expression = Expr { kind: ExprKind::Ident("root".into()), span };
        for _ in 0..4096 {
            expression = Expr { kind: ExprKind::Member { object: Box::new(expression), name: "leaf".into() }, span };
        }
        let mut program = crate::Program { module: None, statements: vec![Stmt::Expr(expression)], warnings: vec![] };
        let symbols = normalize_program_symbols(&program, None);
        assert_eq!(symbols.find("root"), Some(crate::SymbolId(0)));
        assert_eq!(symbols.find("leaf"), Some(crate::SymbolId(1)));
        let Stmt::Expr(mut expression) = program.statements.pop().unwrap() else { unreachable!() };
        while let ExprKind::Member { object, .. } = expression.kind { expression = *object; }
    }).unwrap().join().unwrap();
}

#[test]
fn preserves_deferred_child_and_nested_interpolation_symbol_order() {
    let source = r####"let first = source.member(call(label: argument)); "${outer("${inner}")}"; last"####;
    let program = crate::parse_program(source).unwrap();
    let manifest = normalize_program_symbols(&program, None);
    for (index, name) in ["first", "source", "member", "call", "label", "argument", "outer", "inner", "last"].iter().enumerate() {
        assert_eq!(manifest.find(name), Some(crate::SymbolId(index as u32)), "{name}");
    }
    let mut symbols = SymbolInterner::default();
    for statement in &program.statements { intern_statement(statement, &mut symbols); }
    assert_eq!(symbols.manifest(), manifest);
}
