//! Borrowed, explicit-stack admission for host-constructed syntax trees.
use super::*;
use crate::{
    limits::*,
    parse::{ParseError, ParseErrorKind},
};

enum Node<'a> {
    Statement(&'a Stmt),
    Expression(&'a Expr),
    Type(&'a TypeExpr),
    Block(&'a Block),
    Text(&'a str),
    Attribute(&'a Attribute),
    Parameter(&'a FunctionParameter),
    Field(&'a MapField),
    TypeField(&'a TypeField),
    Variant(&'a EnumVariant),
    Arm(&'a WhenArm),
    Argument(&'a Argument),
    Bound(&'a ProtocolBound),
    Witness(&'a ProtocolWitness),
    LocatedText(&'a str, Span),
    TuplePattern(&'a TuplePattern),
    Pattern(&'a Pattern),
    IfLetClause(&'a IfLetClause),
}

struct Admission<'a> {
    stack: Vec<(Node<'a>, usize)>,
    remaining: usize,
    bytes: usize,
}

impl<'a> Admission<'a> {
    fn push(&mut self, node: Node<'a>, depth: usize) -> Result<(), ParseError> {
        let span = match &node {
            Node::Expression(value) => value.span,
            Node::Type(value) => value.span,
            Node::Block(value) => value.span,
            Node::Attribute(value) => value.span,
            Node::Parameter(value) => value.span,
            Node::Field(value) => value.span,
            Node::TypeField(value) => value.span,
            Node::Variant(value) => value.span,
            Node::Arm(value) => value.span,
            Node::Argument(value) => value.span,
            Node::LocatedText(_, span) => *span,
            Node::TuplePattern(pattern) => pattern.span(),
            Node::Pattern(pattern) => pattern.span(),
            Node::IfLetClause(clause) => clause.span(),
            Node::Statement(value) => crate::cst::statement_span(value),
            Node::Text(_) | Node::Bound(_) | Node::Witness(_) => Span { start: 0, end: 0 },
        };
        if span.start > MAX_SOURCE_BYTES || span.end > MAX_SOURCE_BYTES {
            return Err(ParseError::budget(ParseErrorKind::SourceBudget, span));
        }
        if self.remaining == 0 {
            return Err(ParseError::budget(ParseErrorKind::SyntaxWorkBudget, span));
        }
        if depth > MAX_SYNTAX_DEPTH {
            return Err(ParseError::budget(ParseErrorKind::SyntaxDepthBudget, span));
        }
        self.remaining -= 1;
        if let Node::Text(text) | Node::LocatedText(text, _) = node {
            if text.len() > MAX_SOURCE_BYTES - self.bytes {
                return Err(ParseError::budget(ParseErrorKind::SourceBudget, span));
            }
            self.bytes += text.len();
        } else {
            self.stack.push((node, depth));
        }
        Ok(())
    }

    fn walk(&mut self) -> Result<(), ParseError> {
        while let Some((node, depth)) = self.stack.pop() {
            let depth = depth + 1;
            macro_rules! push {
                ($kind:ident, $value:expr) => {
                    self.push(Node::$kind($value), depth)?
                };
            }
            macro_rules! many {
                ($kind:ident, $values:expr) => {
                    for value in $values {
                        push!($kind, value);
                    }
                };
            }
            match node {
                Node::Statement(statement) => match statement {
                    Stmt::Return { value, .. } => {
                        if let Some(value) = value {
                            push!(Expression, value);
                        }
                    }
                    Stmt::Property {
                        name,
                        ty,
                        getter,
                        setter,
                        ..
                    } => {
                        push!(Text, name);
                        push!(Type, ty);
                        push!(Block, getter);
                        if let Some((name, block)) = setter {
                            push!(Text, name);
                            push!(Block, block);
                        }
                    }
                    Stmt::Extend {
                        target,
                        protocol,
                        methods,
                        ..
                    } => {
                        push!(Type, target);
                        if let Some(ty) = protocol {
                            push!(Type, ty);
                        }
                        many!(Statement, methods);
                    }
                    Stmt::Protocol {
                        name,
                        type_parameters,
                        associated_types,
                        methods,
                        ..
                    } => {
                        push!(Text, name);
                        many!(Text, type_parameters);
                        many!(Text, associated_types);
                        many!(Statement, methods);
                    }
                    Stmt::Enum {
                        attributes,
                        name,
                        type_parameters,
                        variants,
                        ..
                    } => {
                        many!(Attribute, attributes);
                        push!(Text, name);
                        many!(Text, type_parameters);
                        many!(Variant, variants);
                    }
                    Stmt::Struct {
                        name,
                        type_parameters,
                        ty,
                        ..
                    }
                    | Stmt::TypeAlias {
                        name,
                        type_parameters,
                        ty,
                        ..
                    } => {
                        push!(Text, name);
                        many!(Text, type_parameters);
                        if let Stmt::Struct { attributes, .. } = statement {
                            many!(Attribute, attributes);
                        }
                        push!(Type, ty);
                    }
                    Stmt::Function {
                        attributes,
                        name,
                        type_parameters,
                        bounds,
                        witnesses,
                        context_parameters,
                        parameters,
                        return_type,
                        body,
                        ..
                    } => {
                        many!(Attribute, attributes);
                        push!(Text, name);
                        many!(Text, type_parameters);
                        many!(Bound, bounds);
                        many!(Witness, witnesses);
                        many!(Parameter, context_parameters);
                        many!(Parameter, parameters);
                        if let Some(ty) = return_type {
                            push!(Type, ty);
                        }
                        push!(Block, body);
                    }
                    Stmt::Let {
                        name,
                        type_annotation,
                        value,
                        ..
                    } => {
                        push!(Text, name);
                        if let Some(ty) = type_annotation {
                            push!(Type, ty);
                        }
                        push!(Expression, value);
                    }
                    Stmt::LetTuple {
                        pattern,
                        type_annotation,
                        value,
                        ..
                    } => {
                        push!(TuplePattern, pattern);
                        if let Some(ty) = type_annotation {
                            push!(Type, ty);
                        }
                        push!(Expression, value);
                    }
                    Stmt::LetDestructure { names, value, .. } => {
                        for (name, span) in names {
                            self.push(Node::LocatedText(name, *span), depth)?;
                        }
                        push!(Expression, value);
                    }
                    Stmt::Global {
                        name,
                        type_annotation,
                        value,
                        ..
                    } => {
                        push!(Text, name);
                        if let Some(ty) = type_annotation {
                            push!(Type, ty);
                        }
                        if let Some(value) = value {
                            push!(Expression, value);
                        }
                    }
                    Stmt::Assign { target, value, .. } => {
                        push!(Expression, target);
                        push!(Expression, value);
                    }
                    Stmt::Expr(value) => push!(Expression, value),
                    Stmt::While {
                        condition, body, ..
                    } => {
                        push!(Expression, condition);
                        push!(Block, body);
                    }
                    Stmt::WhileLet { clauses, body, .. } => {
                        many!(IfLetClause, clauses);
                        push!(Block, body);
                    }
                    Stmt::Break { .. } | Stmt::Continue { .. } => {}
                },
                Node::Expression(expression) => match &expression.kind {
                    ExprKind::If {
                        condition,
                        then_block,
                        else_block,
                    } => {
                        push!(Expression, condition);
                        push!(Block, then_block);
                        if let Some(block) = else_block {
                            push!(Block, block);
                        }
                    }
                    ExprKind::IfLet {
                        clauses,
                        then_block,
                        else_block,
                    } => {
                        many!(IfLetClause, clauses);
                        push!(Block, then_block);
                        if let Some(block) = else_block {
                            push!(Block, block);
                        }
                    }
                    ExprKind::When { value, arms } => {
                        push!(Expression, value);
                        many!(Arm, arms);
                    }
                    ExprKind::Ident(text) | ExprKind::Symbol(text) | ExprKind::ModuleValue(text) => push!(Text, text),
                    ExprKind::ModuleRef { name: Some(text), .. } => push!(Text, text),
                    ExprKind::ModuleRef { name: None, .. } => {}
                    ExprKind::String { value, env, interpolations } => {
                        push!(Text, value);
                        many!(Expression, interpolations);
                        for reference in env {
                            push!(Expression, &reference.value);
                        }
                    }
                    ExprKind::UnaryMinus(value)
                    | ExprKind::Not(value)
                    | ExprKind::NonNull(value)
                    | ExprKind::TupleIndex { object: value, .. } => push!(Expression, value),
                    ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                        push!(Expression, object);
                        push!(Text, name);
                    }
                    ExprKind::Elvis { value, fallback } => {
                        push!(Expression, value);
                        push!(Expression, fallback);
                    }
                    ExprKind::Cast { value, ty, .. } => {
                        push!(Expression, value);
                        push!(Type, ty);
                    }
                    ExprKind::Call {
                        callee,
                        type_arguments,
                        arguments,
                        trailing_block,
                    } => {
                        push!(Expression, callee);
                        many!(Type, type_arguments);
                        many!(Argument, arguments);
                        if let Some(block) = trailing_block {
                            push!(Block, block);
                        }
                    }
                    ExprKind::Tuple(values) | ExprKind::List(values) => {
                        many!(Expression, values);
                    }
                    ExprKind::StructLiteral(fields) => {
                        many!(Field, fields);
                    }
                    ExprKind::TypedStructLiteral { type_name, fields } => {
                        push!(Text, type_name);
                        many!(Field, fields);
                    }
                    ExprKind::Lambda { parameters, body } => {
                        many!(Parameter, parameters);
                        push!(Block, body);
                    }
                    ExprKind::Block(block) => push!(Block, block),
                    ExprKind::Binary { left, right, .. } => {
                        push!(Expression, left);
                        push!(Expression, right);
                    }
                    ExprKind::Unit
                    | ExprKind::Null
                    | ExprKind::Ellipsis
                    | ExprKind::Bool(_)
                    | ExprKind::Integer(_)
                    | ExprKind::Duration(_)
                    | ExprKind::Number { .. } => {}
                },
                Node::Type(ty) => match &ty.kind {
                    TypeExprKind::Unit => {}
                    TypeExprKind::Tuple(values) | TypeExprKind::Union(values) => {
                        many!(Type, values);
                    }
                    TypeExprKind::Function {
                        contexts,
                        receiver,
                        parameters,
                        result,
                    } => {
                        many!(Type, contexts);
                        if let Some(receiver) = receiver {
                            push!(Type, receiver);
                        }
                        many!(Type, parameters);
                        push!(Type, result);
                    }
                    TypeExprKind::Named(name) => push!(Text, name),
                    TypeExprKind::Member { object, name } => {
                        push!(Type, object);
                        push!(Text, name);
                    }
                    TypeExprKind::Qualified { owner, protocol } => {
                        push!(Type, owner);
                        push!(Type, protocol);
                    }
                    TypeExprKind::Applied { name, arguments } => {
                        push!(Text, name);
                        many!(Type, arguments);
                    }
                    TypeExprKind::Nullable(ty) | TypeExprKind::List(ty) => push!(Type, ty),
                    TypeExprKind::Record(fields) => {
                        many!(TypeField, fields);
                    }
                },
                Node::Block(block) => {
                    many!(Statement, &block.statements);
                }
                Node::Attribute(value) => {
                    self.push(Node::LocatedText(&value.name, value.name_span), depth)?;
                    many!(Argument, &value.arguments);
                    many!(Parameter, &value.parameters);
                }
                Node::Parameter(value) => {
                    many!(Attribute, &value.attributes);
                    push!(Text, &value.name);
                    if let Some(ty) = &value.ty {
                        push!(Type, ty);
                    }
                    if let Some(default) = &value.default {
                        push!(Expression, default);
                    }
                }
                Node::Field(value) => {
                    push!(Text, &value.name);
                    push!(Expression, &value.value);
                }
                Node::TypeField(value) => {
                    many!(Attribute, &value.attributes);
                    push!(Text, &value.name);
                    push!(Type, &value.ty);
                    if let Some(default) = &value.default {
                        push!(Expression, default);
                    }
                }
                Node::Variant(value) => {
                    many!(Attribute, &value.attributes);
                    push!(Text, &value.name);
                    many!(Type, &value.fields);
                }
                Node::Arm(value) => {
                    match &value.pattern {
                        WhenPattern::Variant { name, payload } => {
                            push!(Text, name);
                            many!(Pattern, payload);
                        }
                        WhenPattern::Tuple { elements } => {
                            many!(Pattern, elements);
                        }
                        WhenPattern::Is { ty } => {
                            push!(Type, ty);
                        }
                        WhenPattern::Null | WhenPattern::Else => {}
                    }
                    if let Some(guard) = &value.guard {
                        push!(Expression, guard);
                    }
                    push!(Block, &value.body);
                }
                Node::Argument(value) => {
                    if let Some(label) = &value.label {
                        push!(Text, label);
                    }
                    push!(Expression, &value.value);
                }
                Node::Bound(value) => {
                    push!(Text, &value.parameter);
                    push!(Type, &value.protocol);
                }
                Node::Witness(value) => {
                    push!(Text, &value.parameter);
                    push!(Text, &value.protocol);
                    push!(Text, &value.method);
                    many!(Type, &value.parameters);
                    push!(Type, &value.result);
                }
                Node::TuplePattern(pattern) => match pattern {
                    TuplePattern::Ident { name, .. } => push!(Text, name),
                    TuplePattern::Wildcard(_) | TuplePattern::Unit(_) => {}
                    TuplePattern::Tuple { elements, .. } => many!(TuplePattern, elements),
                },
                Node::Pattern(pattern) => match pattern {
                    Pattern::Binding { name, .. } => push!(Text, name),
                    Pattern::String(text, _) => push!(Text, text),
                    Pattern::Variant { name, payload, .. } => {
                        push!(Text, name);
                        many!(Pattern, payload);
                    }
                    Pattern::Tuple { elements, .. } => many!(Pattern, elements),
                    Pattern::Wildcard(_)
                    | Pattern::Null(_)
                    | Pattern::Unit(_)
                    | Pattern::Bool(_, _)
                    | Pattern::Int(_, _) => {}
                },
                Node::IfLetClause(clause) => match clause {
                    IfLetClause::Let { pattern, value, .. } => {
                        push!(Pattern, pattern);
                        push!(Expression, value);
                    }
                    IfLetClause::Condition(expr) => push!(Expression, expr),
                },
                Node::Text(_) | Node::LocatedText(_, _) => {
                    unreachable!("text is charged at admission")
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn admit_program(program: &Program) -> Result<(), ParseError> {
    let mut admission = Admission {
        stack: Vec::new(),
        remaining: MAX_SYNTAX_NODES,
        bytes: 0,
    };
    if let Some(module) = &program.module {
        admission.push(Node::LocatedText(&module.name, module.span), 1)?;
    }
    for warning in &program.warnings {
        admission.push(Node::LocatedText(&warning.message, warning.span), 1)?;
    }
    for statement in &program.statements {
        admission.push(Node::Statement(statement), 1)?;
    }
    admission.walk()
}

/// Compound assignment must admit its borrowed target before recursive Clone.
pub(crate) fn expression_work(expression: &Expr) -> Result<usize, ParseError> {
    let mut admission = Admission {
        stack: Vec::new(),
        remaining: MAX_SYNTAX_NODES,
        bytes: 0,
    };
    admission.push(Node::Expression(expression), 1)?;
    admission.walk()?;
    Ok(MAX_SYNTAX_NODES - admission.remaining)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_manual_depth_without_recursive_visit_or_drop() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let span = Span { start: 0, end: 0 };
                let mut expression = Expr {
                    kind: ExprKind::Unit,
                    span,
                };
                for _ in 0..4096 {
                    expression = Expr {
                        kind: ExprKind::Not(Box::new(expression)),
                        span,
                    };
                }
                let mut program = Program {
                    module: None,
                    statements: vec![Stmt::Expr(expression)],
                    warnings: vec![],
                };
                assert_eq!(
                    admit_program(&program).unwrap_err().kind,
                    ParseErrorKind::SyntaxDepthBudget
                );
                let Stmt::Expr(mut expression) = program.statements.pop().unwrap() else {
                    unreachable!()
                };
                while let ExprKind::Not(inner) = expression.kind {
                    expression = *inner;
                }
                assert!(
                    admit_program(&Program {
                        module: None,
                        statements: vec![],
                        warnings: vec![]
                    })
                    .is_ok()
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn rejects_manual_work_but_accepts_wide_shallow_siblings() {
        let span = Span { start: 0, end: 0 };
        let mut program = Program {
            module: None,
            statements: vec![
                Stmt::Expr(Expr {
                    kind: ExprKind::Unit,
                    span
                });
                MAX_SYNTAX_NODES
            ],
            warnings: vec![],
        };
        assert_eq!(
            admit_program(&program).unwrap_err().kind,
            ParseErrorKind::SyntaxWorkBudget
        );
        program.statements.truncate(4096);
        assert!(admit_program(&program).is_ok());
    }

    #[test]
    fn rejects_manual_spans_before_source_offset_narrowing() {
        let mut program = Program {
            module: None,
            statements: vec![],
            warnings: vec![SyntaxWarning {
                message: String::new(),
                span: Span {
                    start: 0,
                    end: MAX_SOURCE_BYTES + 1,
                },
            }],
        };
        assert_eq!(
            admit_program(&program).unwrap_err().kind,
            ParseErrorKind::SourceBudget
        );
        program.warnings.clear();
        assert!(admit_program(&program).is_ok());
    }
}
