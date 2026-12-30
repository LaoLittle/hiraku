//! Static protocol conformance checking before ordinary method lowering.
use super::LoweringError;
use crate::{Program, Stmt, TypeExpr, TypeExprKind};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn resolve(
    source: &Program,
    core: &Program,
    manifest: Option<&crate::BuiltinManifest>,
    external_types: Option<&BTreeMap<String, std::sync::Arc<Stmt>>>,
    work: &std::cell::Cell<usize>,
) -> Result<Program, Vec<LoweringError>> {
    let mut declarations = BTreeMap::new();
    let mut outer_types = BTreeSet::from([
        "Any",
        "Never",
        "Bool",
        "Int",
        "UInt",
        "Float",
        "Duration",
        "String",
        "TextTemplate",
        "Ellipsis",
        "Symbol",
        "Selector",
        "Module",
        "Function",
        "Fn",
        "Task",
        "List",
        "Map",
        "Set",
        "Unit",
    ]);
    for statement in core.statements.iter().chain(&source.statements) {
        if let Stmt::Struct { name, .. }
        | Stmt::Enum { name, .. }
        | Stmt::TypeAlias { name, .. } = statement
        {
            outer_types.insert(name.as_str());
        }
    }
    let is_known_outer_type = |ident: &str| -> bool {
        outer_types.contains(ident)
            || external_types.is_some_and(|types| types.contains_key(ident))
            || manifest.is_some_and(|manifest| {
                manifest.native_enum(ident).is_some() || manifest.symbols().find(ident).is_some()
            })
    };
    let mut errors = Vec::new();
    for statement in core.statements.iter().chain(&source.statements) {
        if let Stmt::Protocol {
            auto,
            name: proto_name,
            type_parameters,
            associated_types,
            methods,
            span,
            ..
        } = statement
        {
            if declarations.insert(proto_name.clone(), statement).is_some() {
                errors.push(LoweringError {
                    message: format!("protocol `{proto_name}` is defined more than once"),
                    span: *span,
                });
            }
            if *auto
                && (!type_parameters.is_empty()
                    || !associated_types.is_empty()
                    || !methods.is_empty())
            {
                errors.push(LoweringError {
                    message: format!(
                        "auto protocol `{proto_name}` cannot declare type parameters, associated types, or methods"
                    ),
                    span: *span,
                });
                continue;
            }
            let mut names = BTreeSet::new();
            for name in type_parameters.iter().chain(associated_types) {
                if name == "Self" || !names.insert(name) {
                    errors.push(LoweringError {
                        message: format!("duplicate or reserved protocol type `{name}`"),
                        span: *span,
                    });
                }
            }
            let mut method_names = BTreeSet::new();
            for method in methods {
                if let Stmt::Function {
                    name,
                    parameters,
                    return_type,
                    type_parameters: method_generics,
                    span,
                    ..
                } = method
                {
                    if parameters.iter().any(|parameter| parameter.default.is_some()) {
                        errors.push(LoweringError {
                            message: "protocol method declarations cannot specify default parameter values".into(),
                            span: *span,
                        });
                        continue;
                    }
                    if !method_names.insert(name)
                        || !method_generics.is_empty()
                        || return_type.is_none()
                        || !parameters.first().is_some_and(|parameter| {
                            parameter.name == "self" && parameter.ty.is_none()
                        })
                        || parameters
                            .iter()
                            .skip(1)
                            .any(|parameter| parameter.ty.is_none() || parameter.name == "self")
                    {
                        errors.push(LoweringError { message: "protocol methods require a unique name, first `self` receiver, typed operands and explicit return type; generic methods are not supported yet".into(), span: *span });
                        continue;
                    }
                    for parameter in parameters.iter().skip(1) {
                        if let Some(ty) = &parameter.ty {
                            validate_protocol_type_expr(
                                ty,
                                proto_name,
                                type_parameters,
                                associated_types,
                                &is_known_outer_type,
                                &mut errors,
                            );
                        }
                    }
                    if let Some(ty) = return_type {
                        validate_protocol_type_expr(
                            ty,
                            proto_name,
                            type_parameters,
                            associated_types,
                            &is_known_outer_type,
                            &mut errors,
                        );
                    }
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut result = source.clone();
    for statement in result.statements.iter_mut().flat_map(|statement| {
        if let Stmt::Extend { methods, .. } = statement {
            methods.iter_mut().collect::<Vec<_>>()
        } else {
            vec![statement]
        }
    }) {
        let Stmt::Function {
            type_parameters: fn_type_parameters,
            bounds,
            auto_bounds,
            witnesses,
            context_parameters: fn_context_parameters,
            parameters: fn_parameters,
            return_type: fn_return_type,
            body: fn_body,
            span,
            ..
        } = statement
        else {
            continue;
        };
        auto_bounds.clear();
        witnesses.clear();
        let mut seen_bounds = BTreeSet::new();
        let mut assoc_rewrites: BTreeMap<(String, String), Option<String>> = BTreeMap::new();
        for bound in bounds {
            let (name, arguments) = match &bound.protocol.kind {
                TypeExprKind::Named(name) => (name, &[][..]),
                TypeExprKind::Applied { name, arguments } => (name, arguments.as_slice()),
                _ => {
                    errors.push(LoweringError {
                        message: "expected a protocol constraint".into(),
                        span: bound.protocol.span,
                    });
                    continue;
                }
            };
            let Some(Stmt::Protocol {
                auto,
                type_parameters,
                associated_types,
                methods,
                ..
            }) = declarations.get(name).copied()
            else {
                errors.push(LoweringError {
                    message: format!("unknown protocol `{name}` in generic constraint"),
                    span: bound.protocol.span,
                });
                continue;
            };
            let protocol_key = canonical_protocol_key(name, arguments);
            if !seen_bounds.insert((bound.parameter.clone(), protocol_key.clone())) {
                errors.push(LoweringError {
                    message: format!("duplicate protocol bound `{protocol_key}` on `{}`", bound.parameter),
                    span: bound.protocol.span,
                });
                continue;
            }
            if type_parameters.len() != arguments.len() {
                errors.push(LoweringError {
                    message: format!(
                        "protocol `{name}` expects {} type arguments",
                        type_parameters.len()
                    ),
                    span: bound.protocol.span,
                });
                continue;
            }
            if *auto {
                auto_bounds.push(crate::ast::AutoProtocolBound {
                    parameter: bound.parameter.clone(),
                    protocol: name.clone(),
                });
                continue;
            }
            if methods.is_empty() {
                errors.push(LoweringError {
                    message: "marker-only protocol bounds are not supported yet".into(),
                    span: bound.protocol.span,
                });
                continue;
            }
            let substitutions: BTreeMap<String, TypeExpr> = type_parameters
                .iter()
                .cloned()
                .zip(arguments.iter().cloned())
                .collect();
            let mut context = match super::type_context::TypeContext::new(
                &TypeExpr {
                    kind: TypeExprKind::Named(bound.parameter.clone()),
                    span: *span,
                },
                Some(&bound.protocol),
                work,
            ) {
                Ok(context) => context,
                Err(error) => return Err(vec![error]),
            };
            context.protocol_params.extend(substitutions);
            for assoc in associated_types {
                let synth_name = format!("assoc#{}#{}#{}", bound.parameter, protocol_key, assoc);
                fn_type_parameters.push(synth_name.clone());
                context.associated.insert(
                    assoc.clone(),
                    TypeExpr {
                        kind: TypeExprKind::Named(synth_name.clone()),
                        span: bound.protocol.span,
                    },
                );
                assoc_rewrites
                    .entry((bound.parameter.clone(), assoc.clone()))
                    .and_modify(|existing| *existing = None)
                    .or_insert(Some(synth_name));
            }
            for method in methods {
                let Stmt::Function {
                    name: method,
                    parameters,
                    return_type: Some(return_type),
                    ..
                } = method
                else {
                    continue;
                };
                witnesses.push(crate::ast::ProtocolWitness {
                    parameter: bound.parameter.clone(),
                    protocol: name.clone(),
                    method: method.clone(),
                    parameters: parameters
                        .iter()
                        .map(|parameter| {
                            if parameter.name == "self" {
                                context.resolve(
                                    &TypeExpr {
                                        kind: TypeExprKind::Named("Self".into()),
                                        span: parameter.span,
                                    },
                                    &mut errors,
                                )
                            } else {
                                context.resolve(
                                    parameter.ty.as_ref().expect("protocol signature checked"),
                                    &mut errors,
                                )
                            }
                        })
                        .collect(),
                    result: context.resolve(return_type, &mut errors),
                });
            }
        }
        if !assoc_rewrites.is_empty() {
            for parameter in fn_context_parameters.iter_mut().chain(fn_parameters.iter_mut()) {
                if let Some(ty) = &mut parameter.ty {
                    rewrite_assoc_type(ty, &assoc_rewrites, &mut errors);
                }
                if let Some(default) = &mut parameter.default {
                    rewrite_assoc_expr(default, &assoc_rewrites, &mut errors);
                }
            }
            if let Some(ty) = fn_return_type.as_mut() {
                rewrite_assoc_type(ty, &assoc_rewrites, &mut errors);
            }
            rewrite_assoc_block(fn_body, &assoc_rewrites, &mut errors);
            for witness in witnesses.iter_mut() {
                for ty in &mut witness.parameters {
                    rewrite_assoc_type(ty, &assoc_rewrites, &mut errors);
                }
                rewrite_assoc_type(&mut witness.result, &assoc_rewrites, &mut errors);
            }
        }
    }
    result
        .statements
        .retain(|statement| !matches!(statement, Stmt::Protocol { .. }));
    for statement in &mut result.statements {
        let Stmt::Extend {
            target,
            protocol,
            methods,
            span,
        } = statement
        else {
            continue;
        };
        let Some(protocol) = protocol else {
            for member in methods.iter() {
                if let Stmt::TypeAlias {
                    span: alias_span, ..
                } = member
                {
                    errors.push(LoweringError {
                        message: "associated type bindings are only allowed in protocol implementations (`extend Type: Protocol`)"
                            .into(),
                        span: *alias_span,
                    });
                }
            }
            continue;
        };
        let (name, arguments) = match &protocol.kind {
            TypeExprKind::Named(name) => (name, &[][..]),
            TypeExprKind::Applied { name, arguments } => (name, arguments.as_slice()),
            _ => {
                errors.push(LoweringError {
                    message: "expected a named protocol".into(),
                    span: *span,
                });
                continue;
            }
        };
        let Some(Stmt::Protocol {
            auto,
            type_parameters,
            associated_types,
            methods: requirements,
            ..
        }) = declarations.get(name).copied()
        else {
            errors.push(LoweringError {
                message: format!("unknown protocol `{name}`"),
                span: protocol.span,
            });
            continue;
        };
        if *auto {
            errors.push(LoweringError {
                message: format!(
                    "auto protocol `{name}` is implemented automatically and cannot be extended manually"
                ),
                span: *span,
            });
            continue;
        }
        if type_parameters.len() != arguments.len() {
            errors.push(LoweringError {
                message: format!(
                    "protocol `{name}` expects {} type arguments",
                    type_parameters.len()
                ),
                span: protocol.span,
            });
            continue;
        }
        let substitutions: BTreeMap<String, TypeExpr> = type_parameters
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let mut context = match super::type_context::TypeContext::new(target, Some(protocol), work) {
            Ok(context) => context,
            Err(error) => return Err(vec![error]),
        };
        context.protocol_params.extend(substitutions);
        let mut associated = BTreeSet::new();
        for member in methods.iter() {
            if let Stmt::TypeAlias {
                name: member,
                type_parameters,
                ty,
                span,
                ..
            } = member
            {
                if !associated_types.contains(member)
                    || !associated.insert(member.clone())
                    || !type_parameters.is_empty()
                {
                    errors.push(LoweringError {
                        message: format!("invalid or duplicate associated type `{member}`"),
                        span: *span,
                    });
                }
                context.associated.insert(member.clone(), ty.clone());
            }
        }
        for member in associated_types {
            if !associated.contains(member) {
                errors.push(LoweringError {
                    message: format!("missing associated type `{member}` for `{name}`"),
                    span: *span,
                });
            }
        }
        let mut seen = BTreeSet::new();
        methods.retain(|method| !matches!(method, Stmt::TypeAlias { .. }));
        for method in methods.iter_mut() {
            let Stmt::Function {
                name: method_name,
                parameters,
                return_type,
                type_parameters: generics,
                span: method_span,
                ..
            } = method
            else {
                errors.push(LoweringError {
                    message: "protocol implementations require function members".into(),
                    span: *span,
                });
                continue;
            };
            let requirement = requirements.iter().find(|requirement| matches!(requirement, Stmt::Function { name, .. } if name == method_name));
            let Some(Stmt::Function {
                parameters: required,
                return_type: required_result,
                ..
            }) = requirement
            else {
                errors.push(LoweringError {
                    message: format!("`{method_name}` is not a requirement of `{name}`"),
                    span: *method_span,
                });
                continue;
            };
            if !seen.insert(method_name.clone())
                || parameters.len() != required.len()
                || !generics.is_empty()
            {
                errors.push(LoweringError {
                    message: format!(
                        "invalid signature or duplicate implementation of `{name}.{method_name}`"
                    ),
                    span: *method_span,
                });
                continue;
            }
            for (actual, expected) in parameters.iter_mut().zip(required) {
                if expected.name == "self" {
                    if actual.name != "self" || actual.ty.is_some() {
                        errors.push(LoweringError {
                            message: "protocol receiver must be unannotated `self`".into(),
                            span: actual.span,
                        });
                    }
                    continue;
                }
                let expected = expected
                    .ty
                    .as_ref()
                    .map(|ty| context.resolve(ty, &mut errors));
                let actual_type = actual
                    .ty
                    .as_ref()
                    .map(|ty| context.resolve(ty, &mut errors));
                if expected.is_none()
                    || actual_type.as_ref().map(canonical) != expected.as_ref().map(canonical)
                {
                    let hint = actual
                        .ty
                        .as_ref()
                        .and_then(|ty| {
                            find_bare_associated_type(ty, type_parameters, associated_types)
                        })
                        .map(|assoc| {
                            format!(
                                "; use `Self.{assoc}` to refer to associated type `{assoc}`"
                            )
                        })
                        .unwrap_or_default();
                    errors.push(LoweringError {
                        message: format!(
                            "parameter `{}` does not match protocol `{name}.{method_name}`{hint}",
                            actual.name
                        ),
                        span: actual.span,
                    });
                }
                actual.ty = expected;
            }
            let expected = required_result
                .as_ref()
                .map(|ty| context.resolve(ty, &mut errors));
            if let Some(actual) = return_type.as_ref() {
                if Some(canonical(&context.resolve(actual, &mut errors)))
                    != expected.as_ref().map(canonical)
                {
                    let hint = find_bare_associated_type(actual, type_parameters, associated_types)
                        .map(|assoc| {
                            format!(
                                "; use `Self.{assoc}` to refer to associated type `{assoc}`"
                            )
                        })
                        .unwrap_or_default();
                    errors.push(LoweringError {
                        message: format!(
                            "return type does not match protocol `{name}.{method_name}`{hint}"
                        ),
                        span: actual.span,
                    });
                }
            }
            *return_type = expected;
            let protocol_key = canonical_protocol_key(name, arguments);
            *method_name = format!("protocol#{protocol_key}#{method_name}");
            context.statement(method, &mut errors);
        }
        for requirement in requirements {
            if let Stmt::Function { name: member, .. } = requirement {
                if !seen.contains(member) {
                    errors.push(LoweringError {
                        message: format!("missing implementation of `{name}.{member}`"),
                        span: *span,
                    });
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(result)
    } else {
        Err(errors)
    }
}

pub(crate) fn canonical_protocol_key(name: &str, arguments: &[TypeExpr]) -> String {
    if arguments.is_empty() {
        return name.to_owned();
    }
    let args = arguments
        .iter()
        .map(|arg| canonical_type_key(&canonical(arg)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{name}<{args}>")
}

fn canonical_type_key(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Unit => "()".into(),
        TypeExprKind::Named(name) if name == "Unit" => "()".into(),
        TypeExprKind::Named(name) => name.clone(),
        TypeExprKind::Tuple(items) if items.is_empty() => "()".into(),
        TypeExprKind::Tuple(items) if items.len() == 1 => {
            format!("({},)", canonical_type_key(&items[0]))
        }
        TypeExprKind::Tuple(items) => {
            let inner = items
                .iter()
                .map(canonical_type_key)
                .collect::<Vec<_>>()
                .join(",");
            format!("({inner})")
        }
        TypeExprKind::Union(items) => format!(
            "({})",
            items
                .iter()
                .map(canonical_type_key)
                .collect::<Vec<_>>()
                .join("|")
        ),
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            let ctx = if contexts.is_empty() {
                String::new()
            } else {
                format!(
                    "@:context({})",
                    contexts
                        .iter()
                        .map(canonical_type_key)
                        .collect::<Vec<_>>()
                        .join(",")
                )
            };
            let recv = receiver
                .as_ref()
                .map_or(String::new(), |r| format!("{}.", canonical_type_key(r)));
            let params = parameters
                .iter()
                .map(canonical_type_key)
                .collect::<Vec<_>>()
                .join(",");
            format!("({ctx}{recv}({params})->{})", canonical_type_key(result))
        }
        TypeExprKind::Member { object, name } => {
            format!("{}.{name}", canonical_type_key(object))
        }
        TypeExprKind::Qualified { owner, protocol } => {
            format!(
                "<{} as {}>",
                canonical_type_key(owner),
                canonical_type_key(protocol)
            )
        }
        TypeExprKind::Applied { name, arguments } => {
            let args = arguments
                .iter()
                .map(canonical_type_key)
                .collect::<Vec<_>>()
                .join(",");
            format!("{name}<{args}>")
        }
        TypeExprKind::Nullable(inner) => format!("{}?", canonical_type_key(inner)),
        TypeExprKind::List(inner) => format!("[{}]", canonical_type_key(inner)),
        TypeExprKind::Record(fields) => {
            let body = fields
                .iter()
                .map(|field| format!("{}:{}", field.name, canonical_type_key(&field.ty)))
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{body}}}")
        }
    }
}

fn rewrite_assoc_type(
    ty: &mut TypeExpr,
    rewrites: &BTreeMap<(String, String), Option<String>>,
    errors: &mut Vec<LoweringError>,
) {
    if let TypeExprKind::Member { object, name } = &ty.kind
        && let TypeExprKind::Named(param) = &object.kind
        && let Some(target) = rewrites.get(&(param.clone(), name.clone()))
    {
        match target {
            Some(synth) => {
                ty.kind = TypeExprKind::Named(synth.clone());
            }
            None => {
                errors.push(LoweringError {
                    message: format!(
                        "ambiguous associated type `{param}.{name}`; multiple protocol bounds on `{param}` declare `{name}`"
                    ),
                    span: ty.span,
                });
            }
        }
        return;
    }
    match &mut ty.kind {
        TypeExprKind::Member { object, .. }
        | TypeExprKind::Nullable(object)
        | TypeExprKind::List(object) => rewrite_assoc_type(object, rewrites, errors),
        TypeExprKind::Qualified { owner, protocol } => {
            rewrite_assoc_type(owner, rewrites, errors);
            rewrite_assoc_type(protocol, rewrites, errors);
        }
        TypeExprKind::Tuple(items)
        | TypeExprKind::Union(items)
        | TypeExprKind::Applied {
            arguments: items, ..
        } => {
            for item in items {
                rewrite_assoc_type(item, rewrites, errors);
            }
        }
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            for ctx in contexts {
                rewrite_assoc_type(ctx, rewrites, errors);
            }
            if let Some(receiver) = receiver {
                rewrite_assoc_type(receiver, rewrites, errors);
            }
            for param in parameters {
                rewrite_assoc_type(param, rewrites, errors);
            }
            rewrite_assoc_type(result, rewrites, errors);
        }
        TypeExprKind::Record(fields) => {
            for field in fields {
                rewrite_assoc_type(&mut field.ty, rewrites, errors);
                if let Some(default) = &mut field.default {
                    rewrite_assoc_expr(default, rewrites, errors);
                }
            }
        }
        TypeExprKind::Unit | TypeExprKind::Named(_) => {}
    }
}

fn rewrite_assoc_block(
    block: &mut crate::Block,
    rewrites: &BTreeMap<(String, String), Option<String>>,
    errors: &mut Vec<LoweringError>,
) {
    for stmt in &mut block.statements {
        rewrite_assoc_stmt(stmt, rewrites, errors);
    }
}

fn rewrite_assoc_stmt(
    stmt: &mut Stmt,
    rewrites: &BTreeMap<(String, String), Option<String>>,
    errors: &mut Vec<LoweringError>,
) {
    match stmt {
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
                rewrite_assoc_type(ty, rewrites, errors);
            }
            rewrite_assoc_expr(value, rewrites, errors);
        }
        Stmt::Global {
            type_annotation,
            value,
            ..
        } => {
            if let Some(ty) = type_annotation {
                rewrite_assoc_type(ty, rewrites, errors);
            }
            if let Some(value) = value {
                rewrite_assoc_expr(value, rewrites, errors);
            }
        }
        Stmt::Assign { target, value, .. } => {
            rewrite_assoc_expr(target, rewrites, errors);
            rewrite_assoc_expr(value, rewrites, errors);
        }
        Stmt::Return { value: Some(v), .. } | Stmt::Expr(v) => {
            rewrite_assoc_expr(v, rewrites, errors);
        }
        Stmt::While {
            condition, body, ..
        } => {
            rewrite_assoc_expr(condition, rewrites, errors);
            rewrite_assoc_block(body, rewrites, errors);
        }
        Stmt::WhileLet { clauses, body, .. } => {
            for clause in clauses {
                match clause {
                    crate::IfLetClause::Let { value, .. }
                    | crate::IfLetClause::Condition(value) => {
                        rewrite_assoc_expr(value, rewrites, errors);
                    }
                }
            }
            rewrite_assoc_block(body, rewrites, errors);
        }
        _ => {}
    }
}

fn rewrite_assoc_expr(
    expr: &mut crate::Expr,
    rewrites: &BTreeMap<(String, String), Option<String>>,
    errors: &mut Vec<LoweringError>,
) {
    match &mut expr.kind {
        crate::ExprKind::Cast { value, ty, .. } => {
            rewrite_assoc_expr(value, rewrites, errors);
            rewrite_assoc_type(ty, rewrites, errors);
        }
        crate::ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block,
        } => {
            rewrite_assoc_expr(callee, rewrites, errors);
            for ty in type_arguments {
                rewrite_assoc_type(ty, rewrites, errors);
            }
            for arg in arguments {
                rewrite_assoc_expr(&mut arg.value, rewrites, errors);
            }
            if let Some(block) = trailing_block {
                rewrite_assoc_block(block, rewrites, errors);
            }
        }
        crate::ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            rewrite_assoc_expr(condition, rewrites, errors);
            rewrite_assoc_block(then_block, rewrites, errors);
            if let Some(block) = else_block {
                rewrite_assoc_block(block, rewrites, errors);
            }
        }
        crate::ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            for clause in clauses {
                match clause {
                    crate::IfLetClause::Let { value, .. }
                    | crate::IfLetClause::Condition(value) => {
                        rewrite_assoc_expr(value, rewrites, errors);
                    }
                }
            }
            rewrite_assoc_block(then_block, rewrites, errors);
            if let Some(block) = else_block {
                rewrite_assoc_block(block, rewrites, errors);
            }
        }
        crate::ExprKind::When { value, arms } => {
            rewrite_assoc_expr(value, rewrites, errors);
            for arm in arms {
                if let crate::WhenPattern::Is { ty } = &mut arm.pattern {
                    rewrite_assoc_type(ty, rewrites, errors);
                }
                if let Some(guard) = &mut arm.guard {
                    rewrite_assoc_expr(guard, rewrites, errors);
                }
                rewrite_assoc_block(&mut arm.body, rewrites, errors);
            }
        }
        crate::ExprKind::Lambda { parameters, body } => {
            for param in parameters {
                if let Some(ty) = &mut param.ty {
                    rewrite_assoc_type(ty, rewrites, errors);
                }
                if let Some(default) = &mut param.default {
                    rewrite_assoc_expr(default, rewrites, errors);
                }
            }
            rewrite_assoc_block(body, rewrites, errors);
        }
        crate::ExprKind::Block(block) => rewrite_assoc_block(block, rewrites, errors),
        crate::ExprKind::Tuple(items) | crate::ExprKind::List(items) => {
            for item in items {
                rewrite_assoc_expr(item, rewrites, errors);
            }
        }
        crate::ExprKind::StructLiteral(fields) | crate::ExprKind::TypedStructLiteral { fields, .. } => {
            for field in fields {
                rewrite_assoc_expr(&mut field.value, rewrites, errors);
            }
        }
        crate::ExprKind::String {
            interpolations,
            env,
            ..
        } => {
            for item in interpolations {
                rewrite_assoc_expr(item, rewrites, errors);
            }
            for r in env {
                rewrite_assoc_expr(&mut r.value, rewrites, errors);
            }
        }
        crate::ExprKind::Member { object, .. }
        | crate::ExprKind::SafeMember { object, .. }
        | crate::ExprKind::TupleIndex { object, .. }
        | crate::ExprKind::UnaryMinus(object)
        | crate::ExprKind::Not(object)
        | crate::ExprKind::NonNull(object) => rewrite_assoc_expr(object, rewrites, errors),
        crate::ExprKind::Elvis {
            value: left,
            fallback: right,
        }
        | crate::ExprKind::Binary { left, right, .. } => {
            rewrite_assoc_expr(left, rewrites, errors);
            rewrite_assoc_expr(right, rewrites, errors);
        }
        _ => {}
    }
}

pub(crate) fn canonical(ty: &TypeExpr) -> TypeExpr {
    let mut result = ty.clone();
    fn clear(ty: &mut TypeExpr) {
        ty.span = crate::Span { start: 0, end: 0 };
        if matches!(&ty.kind, TypeExprKind::Named(name) if name == "Unit") {
            ty.kind = TypeExprKind::Unit;
        }
        match &mut ty.kind {
            TypeExprKind::Member { object, .. } => clear(object),
            TypeExprKind::Qualified { owner, protocol } => {
                clear(owner);
                clear(protocol);
            }
            TypeExprKind::Tuple(types)
            | TypeExprKind::Union(types)
            | TypeExprKind::Applied {
                arguments: types, ..
            } => types.iter_mut().for_each(clear),
            TypeExprKind::Function {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                contexts.iter_mut().for_each(clear);
                if let Some(receiver) = receiver {
                    clear(receiver);
                }
                parameters.iter_mut().for_each(clear);
                clear(result);
            }
            TypeExprKind::Nullable(ty) | TypeExprKind::List(ty) => {
                clear(ty)
            }
            TypeExprKind::Record(fields) => {
                for field in fields {
                    field.attributes.clear();
                    field.default = None;
                    field.span = crate::Span { start: 0, end: 0 };
                    clear(&mut field.ty);
                }
            }
            _ => {}
        }
    }
    clear(&mut result);
    result
}

fn validate_protocol_type_expr(
    ty: &TypeExpr,
    proto_name: &str,
    type_parameters: &[String],
    associated_types: &[String],
    is_known_outer_type: &impl Fn(&str) -> bool,
    errors: &mut Vec<LoweringError>,
) {
    match &ty.kind {
        TypeExprKind::Named(ident) => {
            if ident != "Self"
                && !type_parameters.contains(ident)
                && associated_types.contains(ident)
                && !is_known_outer_type(ident)
            {
                errors.push(LoweringError {
                    message: format!(
                        "cannot refer to associated type `{ident}` without `Self.`; use `Self.{ident}` to refer to associated type `{ident}`"
                    ),
                    span: ty.span,
                });
            }
        }
        TypeExprKind::Member { object, name } => {
            if matches!(&object.kind, TypeExprKind::Named(s) if s == "Self") {
                if !associated_types.contains(name) {
                    errors.push(LoweringError {
                        message: format!(
                            "protocol `{proto_name}` has no associated type `{name}`"
                        ),
                        span: ty.span,
                    });
                }
            } else {
                validate_protocol_type_expr(
                    object,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
        }
        TypeExprKind::Applied { name, arguments } => {
            if let Some(rest) = name.strip_prefix("Self.") {
                let assoc = rest.split('.').next().unwrap_or(rest);
                if associated_types.contains(&assoc.to_owned()) {
                    errors.push(LoweringError {
                        message: format!(
                            "associated type `Self.{assoc}` cannot take generic type arguments"
                        ),
                        span: ty.span,
                    });
                } else {
                    errors.push(LoweringError {
                        message: format!(
                            "protocol `{proto_name}` has no associated type `{assoc}`"
                        ),
                        span: ty.span,
                    });
                }
            } else if name != "Self"
                && !type_parameters.contains(name)
                && associated_types.contains(name)
                && !is_known_outer_type(name)
            {
                errors.push(LoweringError {
                    message: format!(
                        "cannot refer to associated type `{name}` without `Self.`; use `Self.{name}` to refer to associated type `{name}`"
                    ),
                    span: ty.span,
                });
            }
            for arg in arguments {
                validate_protocol_type_expr(
                    arg,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
        }
        TypeExprKind::Qualified { owner, protocol } => {
            validate_protocol_type_expr(
                owner,
                proto_name,
                type_parameters,
                associated_types,
                is_known_outer_type,
                errors,
            );
            validate_protocol_type_expr(
                protocol,
                proto_name,
                type_parameters,
                associated_types,
                is_known_outer_type,
                errors,
            );
        }
        TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => {
            for inner in types {
                validate_protocol_type_expr(
                    inner,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
        }
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            for ctx in contexts {
                validate_protocol_type_expr(
                    ctx,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
            if let Some(recv) = receiver {
                validate_protocol_type_expr(
                    recv,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
            for param in parameters {
                validate_protocol_type_expr(
                    param,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
            validate_protocol_type_expr(
                result,
                proto_name,
                type_parameters,
                associated_types,
                is_known_outer_type,
                errors,
            );
        }
        TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => {
            validate_protocol_type_expr(
                inner,
                proto_name,
                type_parameters,
                associated_types,
                is_known_outer_type,
                errors,
            );
        }
        TypeExprKind::Record(fields) => {
            for field in fields {
                validate_protocol_type_expr(
                    &field.ty,
                    proto_name,
                    type_parameters,
                    associated_types,
                    is_known_outer_type,
                    errors,
                );
            }
        }
        TypeExprKind::Unit => {}
    }
}

fn find_bare_associated_type<'a>(
    ty: &'a TypeExpr,
    type_parameters: &[String],
    associated_types: &[String],
) -> Option<&'a str> {
    match &ty.kind {
        TypeExprKind::Named(ident) => {
            (ident != "Self"
                && !type_parameters.contains(ident)
                && associated_types.contains(ident))
            .then_some(ident.as_str())
        }
        TypeExprKind::Member { object, .. } => {
            if matches!(&object.kind, TypeExprKind::Named(s) if s == "Self") {
                None
            } else {
                find_bare_associated_type(object, type_parameters, associated_types)
            }
        }
        TypeExprKind::Applied { name, arguments } => {
            if name != "Self"
                && !name.starts_with("Self.")
                && !type_parameters.contains(name)
                && associated_types.contains(name)
            {
                return Some(name.as_str());
            }
            arguments
                .iter()
                .find_map(|arg| find_bare_associated_type(arg, type_parameters, associated_types))
        }
        TypeExprKind::Qualified { owner, protocol } => {
            find_bare_associated_type(owner, type_parameters, associated_types)
                .or_else(|| find_bare_associated_type(protocol, type_parameters, associated_types))
        }
        TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => types
            .iter()
            .find_map(|inner| find_bare_associated_type(inner, type_parameters, associated_types)),
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => contexts
            .iter()
            .find_map(|ctx| {
                find_bare_associated_type(ctx, type_parameters, associated_types)
            })
            .or_else(|| {
                receiver
                    .as_deref()
                    .and_then(|recv| find_bare_associated_type(recv, type_parameters, associated_types))
            })
            .or_else(|| {
                parameters.iter().find_map(|param| {
                    find_bare_associated_type(param, type_parameters, associated_types)
                })
            })
            .or_else(|| find_bare_associated_type(result, type_parameters, associated_types)),
        TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => {
            find_bare_associated_type(inner, type_parameters, associated_types)
        }
        TypeExprKind::Record(fields) => fields
            .iter()
            .find_map(|f| find_bare_associated_type(&f.ty, type_parameters, associated_types)),
        TypeExprKind::Unit => None,
    }
}
