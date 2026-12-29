//! Prove implicit alias/enum recursion before recursive type construction.
use super::*;

enum Work<'a> {
    Type(&'a TypeExpr, usize),
    Expand(&'a str, &'a [String], Expansion<'a>, usize),
    Leave(&'a str),
}
#[derive(Clone, Copy)]
enum Expansion<'a> {
    Alias(&'a TypeExpr),
    Enum(&'a [crate::ast::EnumVariant]),
}

pub(super) fn admit(
    lowerer: &Lowerer<'_, '_>,
    root: &TypeExpr,
    work: &mut usize,
) -> Result<(), LoweringError> {
    let mut pending = vec![Work::Type(root, 1)];
    let mut active = BTreeSet::new();
    let mut bound = Vec::<&[String]>::new();
    while let Some(item) = pending.pop() {
        match item {
            Work::Leave(name) => {
                active.remove(name);
                bound.pop();
            }
            Work::Expand(name, parameters, expansion, depth) => {
                let children = match expansion {
                    Expansion::Alias(_) => 1,
                    Expansion::Enum(variants) => variants.iter().fold(0usize, |count, variant| {
                        count.saturating_add(variant.fields.len())
                    }),
                };
                if children.saturating_add(1)
                    > crate::limits::MAX_TYPE_WORK
                        .saturating_sub(*work)
                        .saturating_sub(pending.len())
                {
                    return Err(LoweringError {
                        message: "compiler type/inference work budget exceeded".into(),
                        span: root.span,
                    });
                }
                if !active.insert(name) {
                    return Err(LoweringError {
                        message: match expansion {
                            Expansion::Alias(_) => format!(
                                "recursive type alias `{name}` requires an indirection type"
                            ),
                            Expansion::Enum(_) => {
                                "recursive enum payloads are not supported yet".into()
                            }
                        },
                        span: root.span,
                    });
                }
                bound.push(parameters);
                pending.push(Work::Leave(name));
                match expansion {
                    Expansion::Alias(ty) => pending.push(Work::Type(ty, depth)),
                    Expansion::Enum(variants) => {
                        for variant in variants {
                            pending.extend(variant.fields.iter().map(|ty| Work::Type(ty, depth)));
                        }
                    }
                }
            }
            Work::Type(ty, depth) => {
                if depth > crate::limits::MAX_SYNTAX_DEPTH || *work >= crate::limits::MAX_TYPE_WORK
                {
                    return Err(LoweringError {
                        message: "compiler type/inference work budget exceeded".into(),
                        span: root.span,
                    });
                }
                *work += 1;
                let children = match &ty.kind {
                    TypeExprKind::Applied { arguments, .. } => arguments.len().saturating_add(1),
                    TypeExprKind::Named(_) => 1,
                    TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => types.len(),
                    TypeExprKind::Function {
                        contexts,
                        receiver,
                        parameters,
                        ..
                    } => contexts
                        .len()
                        .saturating_add(parameters.len())
                        .saturating_add(1)
                        .saturating_add(usize::from(receiver.is_some())),
                    TypeExprKind::Nullable(_)
                    | TypeExprKind::List(_)
                    | TypeExprKind::Member { .. } => 1,
                    TypeExprKind::Qualified { .. } => 2,
                    TypeExprKind::Record(fields) => fields.len(),
                    TypeExprKind::Unit => 0,
                };
                if children
                    > crate::limits::MAX_TYPE_WORK
                        .saturating_sub(*work)
                        .saturating_sub(pending.len())
                {
                    return Err(LoweringError {
                        message: "compiler type/inference work budget exceeded".into(),
                        span: root.span,
                    });
                }
                let next = depth + 1;
                match &ty.kind {
                    TypeExprKind::Named(name) | TypeExprKind::Applied { name, .. } => {
                        let arguments = match &ty.kind {
                            TypeExprKind::Applied { arguments, .. } => arguments.as_slice(),
                            _ => &[],
                        };
                        let mut parameter = false;
                        for parameters in bound.iter().rev() {
                            for candidate in *parameters {
                                if *work >= crate::limits::MAX_TYPE_WORK {
                                    return Err(LoweringError {
                                        message: "compiler type/inference work budget exceeded"
                                            .into(),
                                        span: root.span,
                                    });
                                }
                                *work += 1;
                                if candidate == name {
                                    parameter = true;
                                    break;
                                }
                            }
                            if parameter {
                                break;
                            }
                        }
                        parameter |= lowerer
                            .type_parameters
                            .iter()
                            .rev()
                            .any(|parameters| parameters.contains_key(name));
                        if !parameter {
                            match lowerer.type_declaration(name).map(Arc::as_ref) {
                                Some(
                                    Stmt::TypeAlias {
                                        type_parameters,
                                        ty,
                                        ..
                                    }
                                    | Stmt::Struct {
                                        type_parameters,
                                        ty,
                                        ..
                                    },
                                ) if type_parameters.len() == arguments.len() => {
                                    pending.push(Work::Expand(
                                        name,
                                        type_parameters,
                                        Expansion::Alias(ty),
                                        next,
                                    ));
                                }
                                Some(Stmt::Enum {
                                    type_parameters,
                                    variants,
                                    ..
                                }) if type_parameters.len() == arguments.len() => {
                                    pending.push(Work::Expand(
                                        name,
                                        type_parameters,
                                        Expansion::Enum(variants),
                                        next,
                                    ));
                                }
                                _ => {}
                            }
                        }
                        // Arguments are constructed before their enclosing alias
                        // is active, so A<A<Int>> is not a recursive definition.
                        pending.extend(arguments.iter().map(|ty| Work::Type(ty, next)));
                    }
                    TypeExprKind::Tuple(types) | TypeExprKind::Union(types) => {
                        pending.extend(types.iter().map(|ty| Work::Type(ty, next)))
                    }
                    TypeExprKind::Function {
                        contexts,
                        receiver,
                        parameters,
                        result,
                    } => {
                        pending.push(Work::Type(result, next));
                        pending.extend(contexts.iter().map(|ty| Work::Type(ty, next)));
                        if let Some(receiver) = receiver {
                            pending.push(Work::Type(receiver, next));
                        }
                        pending.extend(parameters.iter().map(|ty| Work::Type(ty, next)));
                    }
                    TypeExprKind::Nullable(ty)
                    | TypeExprKind::List(ty)
                    | TypeExprKind::Member { object: ty, .. } => pending.push(Work::Type(ty, next)),
                    TypeExprKind::Qualified { owner, protocol } => {
                        pending.push(Work::Type(owner, next));
                        pending.push(Work::Type(protocol, next));
                    }
                    TypeExprKind::Record(fields) => {
                        pending.extend(fields.iter().map(|field| Work::Type(&field.ty, next)))
                    }
                    TypeExprKind::Unit => {}
                }
            }
        }
    }
    Ok(())
}
