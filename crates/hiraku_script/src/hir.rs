//! High-level statement semantics shared by the compiler and embedding host.

mod prepare;
mod typed;
mod types;

pub use typed::*;
pub use types::{ScriptType, TypeId, TypeTable};

/// An embedding-owned, typed compiler pass. No embedding concepts belong in
/// the parser or VM. Allocated nodes must live in the compilation's arena.
pub trait HirPass {
    fn begin_module(&mut self, _path: &str) {}
    fn run<'hir>(
        &mut self,
        arena: &'hir HirArena,
        program: &mut HirProgram<'hir>,
        manifest: &crate::BuiltinManifest,
    ) -> Result<(), Vec<crate::CompileError>>;
}

use serde::{Deserialize, Serialize};

use crate::{
    ast::{Block, Expr, ExprKind, Stmt, TypeExpr, TypeExprKind},
    runtime::Value,
    symbol::{SymbolInterner, SymbolManifest},
};

/// Interns every semantic name in lexical source order before bytecode
/// generation. The syntax AST intentionally retains source text for diagnostics;
/// all later executable representations use this canonical manifest.
pub fn normalize_program_symbols(
    program: &crate::Program,
    base: Option<&SymbolManifest>,
) -> SymbolManifest {
    let mut symbols = base
        .cloned()
        .map(SymbolInterner::from_manifest)
        .transpose()
        .expect("base symbol manifests are already validated")
        .unwrap_or_default();
    let work = program.statements.iter().rev().map(SymbolWork::Statement).collect();
    intern_work(work, &mut symbols);
    symbols.manifest()
}

fn intern_statement(statement: &Stmt, symbols: &mut SymbolInterner) {
    intern_work(vec![SymbolWork::Statement(statement)], symbols);
}

fn intern_work(mut work: Vec<SymbolWork<'_>>, symbols: &mut SymbolInterner) {
    while let Some(action) = next_symbol_action(&mut work) {
        match action {
            SymbolWork::Name(name) => { symbols.intern(name); }
            SymbolWork::Template(text, span) => {
                // Parsed interpolation programs are temporary owners. Flatten
                // their borrowed walks to owned leaf actions, not cloned ASTs.
                let mut actions = Vec::new();
                let mut remaining = text.as_ref();
                while let Some(start) = remaining.find("${") {
                    let source = &remaining[start + 2..];
                    let Some(end) = crate::template::expression_end(source) else { break; };
                    if let Ok(program) = crate::parse::parse_interpolation(&source[..end], span) {
                        let mut inner = program.statements.iter().rev().filter_map(|statement| {
                            if let Stmt::Expr(value) = statement { Some(SymbolWork::Expression(value)) } else { None }
                        }).collect();
                        while let Some(action) = next_symbol_action(&mut inner) {
                            actions.push(match action {
                                SymbolWork::Name(name) => SymbolWork::Name(std::borrow::Cow::Owned(name.into_owned())),
                                SymbolWork::Template(text, span) => SymbolWork::Template(std::borrow::Cow::Owned(text.into_owned()), span),
                                _ => unreachable!("walk yields only leaf actions"),
                            });
                        }
                    }
                    remaining = &source[end + 1..];
                }
                work.extend(actions.into_iter().rev());
            }
            _ => unreachable!("walk yields only leaf actions"),
        }
    }
}

enum SymbolWork<'a> {
    Statement(&'a Stmt),
    Expression(&'a Expr),
    Type(&'a TypeExpr),
    Block(&'a Block),
    Name(std::borrow::Cow<'a, str>),
    Template(std::borrow::Cow<'a, str>, crate::span::Span),
}

fn next_symbol_action<'a>(work: &mut Vec<SymbolWork<'a>>) -> Option<SymbolWork<'a>> {
    while let Some(item) = work.pop() {
        let start = work.len();
        match item {
            SymbolWork::Statement(value) => enqueue_statement(value, work),
            SymbolWork::Expression(value) => intern_expression(value, work),
            SymbolWork::Type(value) => intern_type(value, work),
            SymbolWork::Block(value) => intern_block(value, work),
            action => return Some(action),
        }
        // Helpers emit source-order actions; LIFO execution reverses that tail.
        work[start..].reverse();
    }
    None
}

#[cfg(test)]
mod symbol_budget_tests;

fn enqueue_statement<'a>(statement: &'a Stmt, work: &mut Vec<SymbolWork<'a>>) {
    match statement {
        Stmt::Return { value, .. } => {
            if let Some(value) = value {
                work.push(SymbolWork::Expression(value));
            }
        }
        Stmt::Property {
            name,
            ty,
            getter,
            setter,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            work.push(SymbolWork::Type(ty));
            work.push(SymbolWork::Block(getter));
            if let Some((parameter, body)) = setter {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(parameter)));
                work.push(SymbolWork::Block(body));
            }
        }
        Stmt::Extend {
            target,
            protocol,
            methods,
            ..
        } => {
            work.push(SymbolWork::Type(target));
            if let Some(protocol) = protocol {
                work.push(SymbolWork::Type(protocol));
            }
            for method in methods {
                work.push(SymbolWork::Statement(method));
            }
        }
        Stmt::Protocol {
            name,
            type_parameters,
            associated_types,
            methods,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            for name in type_parameters.iter().chain(associated_types) {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            }
            for method in methods {
                work.push(SymbolWork::Statement(method));
            }
        }
        Stmt::Enum {
            name,
            type_parameters,
            variants,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            for parameter in type_parameters {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(parameter)));
            }
            for variant in variants {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&variant.name)));
                for field in &variant.fields {
                    work.push(SymbolWork::Type(field));
                }
            }
        }
        Stmt::TypeAlias {
            name,
            type_parameters,
            ty,
            ..
        }
        | Stmt::Struct {
            name,
            type_parameters,
            ty,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            for parameter in type_parameters {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(parameter)));
            }
            work.push(SymbolWork::Type(ty));
        }
        Stmt::Function {
            name,
            type_parameters,
            bounds,
            witnesses,
            parameters,
            return_type,
            body,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            for parameter in type_parameters {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(parameter)));
            }
            for bound in bounds {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&bound.parameter)));
                work.push(SymbolWork::Type(&bound.protocol));
            }
            for witness in witnesses {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&witness.parameter)));
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&witness.method)));
                for parameter in &witness.parameters {
                    work.push(SymbolWork::Type(parameter));
                }
                work.push(SymbolWork::Type(&witness.result));
            }
            for parameter in parameters {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&parameter.name)));
                if let Some(ty) = &parameter.ty {
                    work.push(SymbolWork::Type(ty));
                }
            }
            if let Some(ty) = return_type {
                work.push(SymbolWork::Type(ty));
            }
            work.push(SymbolWork::Block(body));
        }
        Stmt::Let {
            name,
            type_annotation,
            value,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            if let Some(ty) = type_annotation {
                work.push(SymbolWork::Type(ty));
            }
            work.push(SymbolWork::Expression(value));
        }
        Stmt::LetDestructure { names, value, .. } => {
            for (name, _) in names {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            }
            work.push(SymbolWork::Expression(value));
        }
        Stmt::Global {
            name,
            type_annotation,
            value,
            ..
        } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            if let Some(ty) = type_annotation {
                work.push(SymbolWork::Type(ty));
            }
            if let Some(value) = value {
                work.push(SymbolWork::Expression(value));
            }
        }
        Stmt::Assign { target, value, .. } => {
            work.push(SymbolWork::Expression(target));
            work.push(SymbolWork::Expression(value));
        }
        Stmt::Expr(expression) => work.push(SymbolWork::Expression(expression)),
        Stmt::If {
            condition,
            then_block,
            else_block,
            ..
        } => {
            work.push(SymbolWork::Expression(condition));
            work.push(SymbolWork::Block(then_block));
            if let Some(block) = else_block {
                work.push(SymbolWork::Block(block));
            }
        }
        Stmt::While {
            condition, body, ..
        } => {
            work.push(SymbolWork::Expression(condition));
            work.push(SymbolWork::Block(body));
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

fn intern_block<'a>(block: &'a Block, work: &mut Vec<SymbolWork<'a>>) {
    for statement in &block.statements {
        work.push(SymbolWork::Statement(statement));
    }
}

fn intern_type<'a>(ty: &'a TypeExpr, work: &mut Vec<SymbolWork<'a>>) {
    match &ty.kind {
        TypeExprKind::Unit => {}
        TypeExprKind::Tuple(values) | TypeExprKind::Union(values) => {
            for value in values {
                work.push(SymbolWork::Type(value));
            }
        }
        TypeExprKind::Function {
            receiver,
            parameters,
            result,
        } => {
            if let Some(receiver) = receiver {
                work.push(SymbolWork::Type(receiver));
            }
            for parameter in parameters {
                work.push(SymbolWork::Type(parameter));
            }
            work.push(SymbolWork::Type(result));
        }
        TypeExprKind::Named(name) => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
        }
        TypeExprKind::Member { object, name } => {
            work.push(SymbolWork::Type(object));
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
        }
        TypeExprKind::Qualified { owner, protocol } => {
            work.push(SymbolWork::Type(owner));
            work.push(SymbolWork::Type(protocol));
        }
        TypeExprKind::Applied { name, arguments } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
            for argument in arguments {
                work.push(SymbolWork::Type(argument));
            }
        }
        TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => work.push(SymbolWork::Type(inner)),
        TypeExprKind::Record(fields) => {
            for field in fields {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&field.name)));
                work.push(SymbolWork::Type(&field.ty));
            }
        }
    }
}

fn intern_expression<'a>(expression: &'a Expr, work: &mut Vec<SymbolWork<'a>>) {
    match &expression.kind {
        ExprKind::When { value, arms } => {
            work.push(SymbolWork::Expression(value));
            for arm in arms {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&arm.variant)));
                for name in &arm.bindings {
                    work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
                }
                work.push(SymbolWork::Block(&arm.body));
            }
        }
        ExprKind::Ident(name) | ExprKind::Symbol(name) => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
        }
        ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
            work.push(SymbolWork::Expression(object));
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(name)));
        }
        ExprKind::Not(value) => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed("protocol#Not#not")));
            work.push(SymbolWork::Expression(value));
        }
        ExprKind::UnaryMinus(value) => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed("protocol#Negate#negate")));
            work.push(SymbolWork::Expression(value));
        }
        ExprKind::NonNull(value) => work.push(SymbolWork::Expression(value)),
        ExprKind::Cast { value, ty, .. } => {
            work.push(SymbolWork::Expression(value));
            work.push(SymbolWork::Type(ty));
        }
        ExprKind::Elvis { value, fallback } => {
            work.push(SymbolWork::Expression(value));
            work.push(SymbolWork::Expression(fallback));
        }
        ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block,
        } => {
            work.push(SymbolWork::Expression(callee));
            for argument in type_arguments {
                work.push(SymbolWork::Type(argument));
            }
            for argument in arguments {
                if let Some(label) = &argument.label {
                    work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(label)));
                }
                work.push(SymbolWork::Expression(&argument.value));
            }
            if let Some(block) = trailing_block {
                work.push(SymbolWork::Block(block));
            }
        }
        ExprKind::Tuple(values) | ExprKind::List(values) => {
            for value in values {
                work.push(SymbolWork::Expression(value));
            }
        }
        ExprKind::StructLiteral(fields) => {
            for field in fields {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&field.name)));
                work.push(SymbolWork::Expression(&field.value));
            }
        }
        ExprKind::TypedStructLiteral { type_name, fields } => {
            work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(type_name)));
            for field in fields {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&field.name)));
                work.push(SymbolWork::Expression(&field.value));
            }
        }
        ExprKind::Lambda { parameters, body } => {
            for parameter in parameters {
                work.push(SymbolWork::Name(std::borrow::Cow::Borrowed(&parameter.name)));
                if let Some(ty) = &parameter.ty {
                    work.push(SymbolWork::Type(ty));
                }
            }
            work.push(SymbolWork::Block(body));
        }
        ExprKind::Block(block) => work.push(SymbolWork::Block(block)),
        ExprKind::Binary { left, op, right } => {
            if let Some((protocol, method)) = crate::intrinsics::binary_protocol(*op) {
                work.push(SymbolWork::Name(std::borrow::Cow::Owned(format!("protocol#{protocol}#{method}"))));
            }
            work.push(SymbolWork::Expression(left));
            work.push(SymbolWork::Expression(right));
        }
        ExprKind::String { value, env, .. } => {
            work.push(SymbolWork::Template(std::borrow::Cow::Borrowed(value), expression.span));
            work.extend(env.iter().map(|reference| SymbolWork::Expression(&reference.value)));
        }
        ExprKind::Unit
        | ExprKind::Null
        | ExprKind::Ellipsis
        | ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::Integer(_)
        | ExprKind::Duration(_)
        | ExprKind::ModuleRef { .. }
        | ExprKind::ModuleValue(_) => {}
    }
}

/// A statement boundary yielded to the embedding host.
///
/// This is deliberately engine-agnostic. An embedding may interpret a string as
/// narration, a console line, or something else entirely.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StatementValue {
    Commit,
    String(String),
    /// Translatable rich text with its id and captured `#env` values.
    /// Embeddings may translate the source before rendering it.
    TextTemplate(crate::runtime::TemplateValue),
    /// A non-string expression statement exposed to the embedding host.
    ///
    /// Story embeddings may treat this exactly like [`Commit`](Self::Commit),
    /// while declarative embeddings can collect typed values such as UI nodes.
    Value(Value),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_interns_nested_selectors_and_bindings_once() {
        let program = crate::parse_program(
            "global var player = .{ stats: .{ health: 1 } }\nplayer.stats.health = 2",
        )
        .expect("source parses");
        let symbols = normalize_program_symbols(&program, None);
        assert_eq!(symbols.find("player"), Some(crate::SymbolId(0)));
        assert_eq!(symbols.find("stats"), Some(crate::SymbolId(1)));
        assert_eq!(symbols.find("health"), Some(crate::SymbolId(2)));
        assert_eq!(symbols.symbols().len(), 3);
    }
}
