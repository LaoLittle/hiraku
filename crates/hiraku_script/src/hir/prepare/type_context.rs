//! Lexical Self aliases and conformance-qualified associated type projections.
use super::LoweringError;
use crate::{Block, Expr, ExprKind, Stmt, TypeExpr, TypeExprKind};
use std::collections::BTreeMap;

pub(crate) struct TypeContext<'budget> {
    pub(crate) aliases: BTreeMap<String, TypeExpr>,
    pub(crate) protocol_params: BTreeMap<String, TypeExpr>,
    pub(crate) associated: BTreeMap<String, TypeExpr>,
    pub(crate) owner: TypeExpr,
    pub(crate) protocol: Option<TypeExpr>,
    work: &'budget std::cell::Cell<usize>,
    depth: std::cell::Cell<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> TypeExpr {
        TypeExpr {
            kind: TypeExprKind::Named(name.into()),
            span: crate::Span { start: 0, end: 0 },
        }
    }

    #[test]
    fn self_retains_conformance_until_member_projection_is_resolved() {
        let work = std::cell::Cell::new(0);
        let mut context = TypeContext::new(&named("Item"), Some(&named("Notify")), &work).expect("admitted context");
        assert!(matches!(
            context.aliases["Self"].kind,
            TypeExprKind::Qualified { .. }
        ));
        context.associated.insert(
            "Output".into(),
            TypeExpr {
                kind: TypeExprKind::Unit,
                span: named("Item").span,
            },
        );
        let projection = TypeExpr {
            kind: TypeExprKind::Member {
                object: Box::new(named("Self")),
                name: "Output".into(),
            },
            span: named("Item").span,
        };
        let mut errors = Vec::new();
        assert_eq!(context.resolve(&named("Self"), &mut errors), named("Item"));
        assert_eq!(
            context.resolve(&projection, &mut errors).kind,
            TypeExprKind::Unit
        );
        // Bare `Output` is NOT implicitly rewritten to `Self.Output`.
        assert_eq!(context.resolve(&named("Output"), &mut errors), named("Output"));
        context.aliases.insert("T".into(), named("T"));
        assert_eq!(context.resolve(&named("T"), &mut errors), named("T"));
        assert!(errors.is_empty());

        let bad_applied = TypeExpr {
            kind: TypeExprKind::Applied {
                name: "Self.Output".into(),
                arguments: vec![named("Int")],
            },
            span: named("Item").span,
        };
        let _ = context.resolve(&bad_applied, &mut errors);
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("cannot take generic type arguments")),
            "expected generic associated-type error, got: {errors:?}"
        );
    }
}

impl<'budget> TypeContext<'budget> {
    pub(crate) fn new(owner: &TypeExpr, protocol: Option<&TypeExpr>, work: &'budget std::cell::Cell<usize>) -> Result<Self, LoweringError> {
        let mut context = Self {
            aliases: BTreeMap::new(),
            protocol_params: BTreeMap::new(),
            associated: BTreeMap::new(),
            owner: TypeExpr { kind: TypeExprKind::Unit, span: owner.span },
            protocol: None,
            work,
            depth: std::cell::Cell::new(0),
        };
        for _ in 0..2 {
            if !context.charge_type(owner, usize::from(protocol.is_some()))
                || protocol.is_some_and(|protocol| !context.charge_type(protocol, 1))
            {
                return Err(LoweringError { message: "compiler type normalization budget exceeded".into(), span: owner.span });
            }
        }
        let view = TypeExpr {
            kind: protocol.map_or_else(
                || owner.kind.clone(),
                |protocol| TypeExprKind::Qualified {
                    owner: Box::new(owner.clone()),
                    protocol: Box::new(protocol.clone()),
                },
            ),
            span: owner.span,
        };
        context.aliases.insert("Self".into(), view);
        context.owner = owner.clone();
        context.protocol = protocol.cloned();
        Ok(context)
    }

    pub(crate) fn resolve(&self, ty: &TypeExpr, errors: &mut Vec<LoweringError>) -> TypeExpr {
        self.normalize(ty, &mut Vec::new(), errors, false, true)
    }

    fn normalize(
        &self,
        ty: &TypeExpr,
        active: &mut Vec<String>,
        errors: &mut Vec<LoweringError>,
        keep_view: bool,
        substitute_protocol_params: bool,
    ) -> TypeExpr {
        if self.depth.get() >= crate::limits::MAX_SYNTAX_DEPTH
            || !self.charge_type(ty, self.depth.get())
        {
            errors.push(LoweringError { message: "compiler type normalization budget exceeded".into(), span: ty.span });
            return TypeExpr { kind: TypeExprKind::Unit, span: ty.span };
        }
        self.depth.set(self.depth.get() + 1);
        let result = self.normalize_inner(ty, active, errors, keep_view, substitute_protocol_params);
        self.depth.set(self.depth.get() - 1);
        result
    }

    fn charge_type(&self, ty: &TypeExpr, depth: usize) -> bool {
        let mut pending = vec![(ty, depth)];
        while let Some((ty, depth)) = pending.pop() {
            if depth >= crate::limits::MAX_SYNTAX_DEPTH || self.work.get() >= crate::limits::MAX_TYPE_WORK { return false; }
            let (children, bytes) = match &ty.kind {
                TypeExprKind::Named(name) => (0, name.len()),
                TypeExprKind::Applied { name, arguments } => (arguments.len(), name.len()),
                TypeExprKind::Member { name, .. } => (1, name.len()),
                TypeExprKind::Qualified { .. } => (2, 0),
                TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => (types.len(), 0),
                TypeExprKind::Function {
                    contexts,
                    receiver,
                    parameters,
                    ..
                } => (
                    contexts
                        .len()
                        .saturating_add(parameters.len())
                        .saturating_add(1)
                        .saturating_add(usize::from(receiver.is_some())),
                    0,
                ),
                TypeExprKind::Nullable(_) | TypeExprKind::List(_) => (1, 0),
                TypeExprKind::Record(fields) => (fields.len(), fields.iter().fold(0usize, |bytes, field| bytes.saturating_add(field.name.len()))),
                TypeExprKind::Unit => (0, 0),
            };
            let cost = bytes.saturating_add(1);
            if children.saturating_add(cost) > crate::limits::MAX_TYPE_WORK.saturating_sub(self.work.get()).saturating_sub(pending.len()) { return false; }
            self.work.set(self.work.get() + cost);
            let next = depth + 1;
            match &ty.kind {
                TypeExprKind::Member { object, .. } => pending.push((object, next)),
                TypeExprKind::Qualified { owner, protocol } => { pending.push((owner, next)); pending.push((protocol, next)); }
                TypeExprKind::Tuple(types) | TypeExprKind::Union(types) | TypeExprKind::Applied { arguments: types, .. } => pending.extend(types.iter().map(|ty| (ty, next))),
                TypeExprKind::Function {
                    contexts,
                    receiver,
                    parameters,
                    result,
                } => {
                    pending.extend(contexts.iter().map(|ty| (ty, next)));
                    if let Some(receiver) = receiver {
                        pending.push((receiver, next));
                    }
                    pending.extend(parameters.iter().map(|ty| (ty, next)));
                    pending.push((result, next));
                }
                TypeExprKind::Nullable(ty) | TypeExprKind::List(ty) => pending.push((ty, next)),
                TypeExprKind::Record(fields) => pending.extend(fields.iter().map(|field| (&field.ty, next))),
                _ => {}
            }
        }
        true
    }

    fn normalize_inner(
        &self,
        ty: &TypeExpr,
        active: &mut Vec<String>,
        errors: &mut Vec<LoweringError>,
        keep_view: bool,
        substitute_protocol_params: bool,
    ) -> TypeExpr {
        if let TypeExprKind::Named(name) = &ty.kind {
            if substitute_protocol_params
                && let Some(replacement) = self.protocol_params.get(name)
            {
                if !self.charge_type(replacement, self.depth.get()) {
                    errors.push(LoweringError { message: "compiler type normalization budget exceeded".into(), span: ty.span });
                    return TypeExpr { kind: TypeExprKind::Unit, span: ty.span };
                }
                let result = self.normalize(replacement, active, errors, keep_view, false);
                return TypeExpr {
                    span: ty.span,
                    ..result
                };
            }
            if let Some(replacement) = self.aliases.get(name)
                && !self.charge_type(replacement, self.depth.get())
            {
                errors.push(LoweringError { message: "compiler type normalization budget exceeded".into(), span: ty.span });
                return TypeExpr { kind: TypeExprKind::Unit, span: ty.span };
            }
            let replacement = self.aliases.get(name).cloned();
            if let Some(replacement) = replacement {
                // Generic arguments may deliberately preserve a parameter,
                // e.g. Protocol<T> instantiated with the caller's own T.
                if replacement.kind == ty.kind {
                    return ty.clone();
                }
                let key = format!("alias:{name}");
                if active.contains(&key) {
                    errors.push(LoweringError {
                        message: format!("cyclic type alias or associated type `{name}`"),
                        span: ty.span,
                    });
                    return ty.clone();
                }
                active.push(key);
                let result = self.normalize(&replacement, active, errors, keep_view, substitute_protocol_params);
                active.pop();
                return TypeExpr {
                    span: ty.span,
                    ..result
                };
            }
        }
        let mut result = ty.clone();
        match &mut result.kind {
            TypeExprKind::Member { object, name } => {
                let view = self.normalize(object, active, errors, true, substitute_protocol_params);
                if let TypeExprKind::Qualified { owner, protocol } = &view.kind {
                    // The qualification is retained until lookup, so two
                    // protocols' Output members never share an owner-only key.
                    if super::protocols::canonical(owner)
                        == super::protocols::canonical(&self.owner)
                        && self.protocol.as_ref().is_some_and(|expected| {
                            super::protocols::canonical(protocol)
                                == super::protocols::canonical(expected)
                        })
                    {
                        if let Some(binding) = self.associated.get(name) {
                            let key = format!("projection:{name}");
                            if active.contains(&key) {
                                errors.push(LoweringError {
                                    message: format!("cyclic associated type `{name}`"),
                                    span: ty.span,
                                });
                                return ty.clone();
                            }
                            active.push(key);
                            let resolved = self.normalize(binding, active, errors, keep_view, substitute_protocol_params);
                            active.pop();
                            return TypeExpr {
                                span: ty.span,
                                ..resolved
                            };
                        }
                        errors.push(LoweringError {
                            message: format!(
                                "protocol implementation has no associated type `{name}`"
                            ),
                            span: ty.span,
                        });
                    }
                }
                **object = view;
            }
            TypeExprKind::Qualified { owner, .. } if !keep_view => {
                return self.normalize(owner, active, errors, false, substitute_protocol_params);
            }
            TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => {
                for ty in types {
                    *ty = self.normalize(ty, active, errors, false, substitute_protocol_params);
                }
            }
            TypeExprKind::Applied {
                name,
                arguments: types,
            } => {
                for ty in types {
                    *ty = self.normalize(ty, active, errors, false, substitute_protocol_params);
                }
                if let Some(rest) = name.strip_prefix("Self.") {
                    if self.protocol.is_some() {
                        let assoc = rest.split('.').next().unwrap_or(rest);
                        if self.associated.contains_key(assoc) {
                            errors.push(LoweringError {
                                message: format!(
                                    "associated type `Self.{assoc}` cannot take generic type arguments"
                                ),
                                span: ty.span,
                            });
                        } else {
                            errors.push(LoweringError {
                                message: format!(
                                    "protocol implementation has no associated type `{assoc}`"
                                ),
                                span: ty.span,
                            });
                        }
                    } else {
                        errors.push(LoweringError {
                            message: "associated type projection requires a known protocol implementation context".into(),
                            span: ty.span,
                        });
                    }
                }
            }
            TypeExprKind::Function {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                for ty in contexts {
                    *ty = self.normalize(ty, active, errors, false, substitute_protocol_params);
                }
                if let Some(receiver) = receiver {
                    **receiver = self.normalize(receiver, active, errors, false, substitute_protocol_params);
                }
                for ty in parameters {
                    *ty = self.normalize(ty, active, errors, false, substitute_protocol_params);
                }
                **result = self.normalize(result, active, errors, false, substitute_protocol_params);
            }
            TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => {
                **inner = self.normalize(inner, active, errors, false, substitute_protocol_params);
            }
            TypeExprKind::Record(fields) => {
                for field in fields {
                    field.ty = self.normalize(&field.ty, active, errors, false, substitute_protocol_params);
                }
            }
            _ => {}
        }
        result
    }

    pub(crate) fn block(&self, block: &mut Block, errors: &mut Vec<LoweringError>) {
        for statement in &mut block.statements {
            self.statement(statement, errors);
        }
    }

    pub(crate) fn statement(&self, statement: &mut Stmt, errors: &mut Vec<LoweringError>) {
        match statement {
            Stmt::Function {
                context_parameters,
                parameters,
                return_type,
                body,
                ..
            } => {
                for parameter in context_parameters.iter_mut().chain(parameters.iter_mut()) {
                    if let Some(ty) = &mut parameter.ty {
                        *ty = self.resolve(ty, errors);
                    }
                    if let Some(default) = &mut parameter.default {
                        self.expression(default, errors);
                    }
                }
                if let Some(ty) = return_type {
                    *ty = self.resolve(ty, errors);
                }
                self.block(body, errors);
            }
            Stmt::Let {
                type_annotation,
                value,
                ..
            }
            | Stmt::LetTuple {
                type_annotation,
                value,
                ..
            } => {
                if let Some(ty) = type_annotation {
                    *ty = self.resolve(ty, errors);
                }
                self.expression(value, errors);
            }
            Stmt::Global {
                type_annotation,
                value,
                ..
            } => {
                if let Some(ty) = type_annotation {
                    *ty = self.resolve(ty, errors);
                }
                if let Some(value) = value {
                    self.expression(value, errors);
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    self.expression(value, errors);
                }
            }
            Stmt::Expr(value) => self.expression(value, errors),
            Stmt::Assign { target, value, .. } => {
                self.expression(target, errors);
                self.expression(value, errors);
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.expression(condition, errors);
                self.block(body, errors);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { value, .. }
                        | crate::ast::IfLetClause::Condition(value) => {
                            self.expression(value, errors);
                        }
                    }
                }
                self.block(body, errors);
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::TypeAlias { ty, .. } | Stmt::Struct { ty, .. } => *ty = self.resolve(ty, errors),
            Stmt::Property {
                ty, getter, setter, ..
            } => {
                *ty = self.resolve(ty, errors);
                self.block(getter, errors);
                if let Some((_, body)) = setter {
                    self.block(body, errors);
                }
            }
            Stmt::Enum { variants, .. } => {
                for variant in variants {
                    for ty in &mut variant.fields {
                        *ty = self.resolve(ty, errors);
                    }
                }
            }
            Stmt::Extend { .. }
            | Stmt::Protocol { .. }
            | Stmt::LetDestructure { .. } => {}
        }
    }

    fn expression(&self, expression: &mut Expr, errors: &mut Vec<LoweringError>) {
        match &mut expression.kind {
            ExprKind::Ident(name) if name == "Self" => {
                if let TypeExprKind::Named(owner) = &self.owner.kind {
                    *name = owner.clone();
                }
            }
            ExprKind::Member { object, .. }
            | ExprKind::SafeMember { object, .. }
            | ExprKind::TupleIndex { object, .. }
            | ExprKind::UnaryMinus(object)
            | ExprKind::Not(object)
            | ExprKind::NonNull(object) => self.expression(object, errors),
            ExprKind::Cast { value, ty, .. } => {
                self.expression(value, errors);
                *ty = self.resolve(ty, errors);
            }
            ExprKind::Elvis {
                value: left,
                fallback: right,
            }
            | ExprKind::Binary { left, right, .. } => {
                self.expression(left, errors);
                self.expression(right, errors);
            }
            ExprKind::Call {
                callee,
                type_arguments,
                arguments,
                trailing_block,
            } => {
                self.expression(callee, errors);
                for ty in type_arguments {
                    *ty = self.resolve(ty, errors);
                }
                for argument in arguments {
                    self.expression(&mut argument.value, errors);
                }
                if let Some(block) = trailing_block {
                    self.block(block, errors);
                }
            }
            ExprKind::Tuple(values) | ExprKind::List(values) => {
                for value in values {
                    self.expression(value, errors);
                }
            }
            ExprKind::TypedStructLiteral { type_name, fields } => {
                if type_name == "Self" {
                    if let TypeExprKind::Named(owner) = &self.owner.kind {
                        *type_name = owner.clone();
                    }
                }
                for field in fields {
                    self.expression(&mut field.value, errors);
                }
            }
            ExprKind::StructLiteral(fields) => {
                for field in fields {
                    self.expression(&mut field.value, errors);
                }
            }
            ExprKind::Lambda { parameters, body } => {
                for parameter in parameters {
                    if let Some(ty) = &mut parameter.ty {
                        *ty = self.resolve(ty, errors);
                    }
                    if let Some(default) = &mut parameter.default {
                        self.expression(default, errors);
                    }
                }
                self.block(body, errors);
            }
            ExprKind::Block(block) => self.block(block, errors),
            ExprKind::String { interpolations, .. } => {
                for expression in interpolations {
                    self.expression(expression, errors);
                }
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.expression(condition, errors);
                self.block(then_block, errors);
                if let Some(block) = else_block {
                    self.block(block, errors);
                }
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { value, .. }
                        | crate::ast::IfLetClause::Condition(value) => {
                            self.expression(value, errors);
                        }
                    }
                }
                self.block(then_block, errors);
                if let Some(block) = else_block {
                    self.block(block, errors);
                }
            }
            ExprKind::When { value, arms } => {
                self.expression(value, errors);
                for arm in arms {
                    if let crate::ast::WhenPattern::Is { ty } = &mut arm.pattern {
                        *ty = self.resolve(ty, errors);
                    }
                    if let Some(guard) = &mut arm.guard {
                        self.expression(guard, errors);
                    }
                    self.block(&mut arm.body, errors);
                }
            }
            _ => {}
        }
    }
}
