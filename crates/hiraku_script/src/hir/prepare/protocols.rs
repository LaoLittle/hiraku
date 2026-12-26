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
            bounds,
            auto_bounds,
            witnesses,
            span,
            ..
        } = statement
        else {
            continue;
        };
        auto_bounds.clear();
        witnesses.clear();
        let mut seen_bounds = BTreeSet::new();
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
            if !seen_bounds.insert((bound.parameter.clone(), name.clone())) {
                errors.push(LoweringError { message: "duplicate protocol bound; multiple argument specializations of one bound are not supported yet".into(), span: bound.protocol.span });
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
            if !associated_types.is_empty() || methods.is_empty() {
                errors.push(LoweringError { message: "associated-type constraints and marker-only protocol bounds are not supported yet".into(), span: bound.protocol.span });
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
            context.aliases.extend(substitutions);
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
        context.aliases.extend(substitutions);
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
            *method_name = format!("protocol#{name}#{method_name}");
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
                receiver,
                parameters,
                result,
            } => {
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
            receiver,
            parameters,
            result,
        } => {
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
            receiver,
            parameters,
            result,
        } => receiver
            .as_deref()
            .and_then(|recv| find_bare_associated_type(recv, type_parameters, associated_types))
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
