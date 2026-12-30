//! Prove implicit alias/enum recursion before recursive type construction.
use super::*;

enum Work<'a> {
    Type(&'a TypeExpr, usize, usize),
    Expand(&'a str, &'a [String], Expansion<'a>, usize, usize),
    Leave(&'a str),
}
#[derive(Clone, Copy)]
enum Expansion<'a> {
    Alias(&'a TypeExpr),
    Struct(&'a TypeExpr),
    Enum(&'a [crate::ast::EnumVariant]),
}

pub(super) fn admit(
    lowerer: &Lowerer<'_, '_>,
    root: &TypeExpr,
    work: &mut usize,
) -> Result<(), LoweringError> {
    let mut pending = vec![Work::Type(root, 1, lowerer.type_indirection_depth)];
    let mut active = BTreeMap::<&str, usize>::new();
    for (name, entry_indirection) in &lowerer.type_expansions {
        active.insert(name.as_str(), *entry_indirection);
    }
    let mut bound = Vec::<&[String]>::new();
    while let Some(item) = pending.pop() {
        match item {
            Work::Leave(name) => {
                active.remove(name);
                bound.pop();
            }
            Work::Expand(name, parameters, expansion, depth, indirection) => {
                let children = match expansion {
                    Expansion::Alias(_) | Expansion::Struct(_) => 1,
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
                if let Some(&entry_indirection) = active.get(name) {
                    if matches!(expansion, Expansion::Struct(_)) && indirection > entry_indirection
                    {
                        continue;
                    }
                    return Err(LoweringError {
                        message: match expansion {
                            Expansion::Alias(_) | Expansion::Struct(_) => format!(
                                "recursive type alias `{name}` requires an indirection type"
                            ),
                            Expansion::Enum(_) => {
                                "recursive enum payloads are not supported yet".into()
                            }
                        },
                        span: root.span,
                    });
                }
                active.insert(name, indirection);
                bound.push(parameters);
                pending.push(Work::Leave(name));
                match expansion {
                    Expansion::Alias(ty) | Expansion::Struct(ty) => {
                        pending.push(Work::Type(ty, depth, indirection));
                    }
                    Expansion::Enum(variants) => {
                        for variant in variants {
                            pending.extend(
                                variant
                                    .fields
                                    .iter()
                                    .map(|ty| Work::Type(ty, depth, indirection)),
                            );
                        }
                    }
                }
            }
            Work::Type(ty, depth, indirection) => {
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
                        if !parameter && !lowerer.invalid_type_declarations.contains(name) {
                            match lowerer.type_declaration(name).map(Arc::as_ref) {
                                Some(Stmt::TypeAlias {
                                    type_parameters,
                                    ty,
                                    ..
                                }) if type_parameters.len() == arguments.len() => {
                                    pending.push(Work::Expand(
                                        name,
                                        type_parameters,
                                        Expansion::Alias(ty),
                                        next,
                                        indirection,
                                    ));
                                }
                                Some(Stmt::Struct {
                                    type_parameters,
                                    ty,
                                    ..
                                }) if type_parameters.len() == arguments.len() => {
                                    pending.push(Work::Expand(
                                        name,
                                        type_parameters,
                                        Expansion::Struct(ty),
                                        next,
                                        indirection,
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
                                        indirection,
                                    ));
                                }
                                _ => {}
                            }
                        }
                        // Arguments are constructed before their enclosing alias
                        // is active, so A<A<Int>> is not a recursive definition.
                        let arg_indirection =
                            if matches!(name.as_str(), "Optional" | "List" | "Map") {
                                indirection.saturating_add(1)
                            } else {
                                indirection
                            };
                        pending.extend(
                            arguments
                                .iter()
                                .map(|ty| Work::Type(ty, next, arg_indirection)),
                        );
                    }
                    TypeExprKind::Tuple(types) => {
                        pending.extend(types.iter().map(|ty| Work::Type(ty, next, indirection)))
                    }
                    TypeExprKind::Union(types) => {
                        let arm_indirection = if types.len() >= 2 {
                            indirection.saturating_add(1)
                        } else {
                            indirection
                        };
                        pending.extend(types.iter().map(|ty| Work::Type(ty, next, arm_indirection)))
                    }
                    TypeExprKind::Function {
                        contexts,
                        receiver,
                        parameters,
                        result,
                    } => {
                        let fn_indirection = indirection.saturating_add(1);
                        pending.push(Work::Type(result, next, fn_indirection));
                        pending.extend(
                            contexts
                                .iter()
                                .map(|ty| Work::Type(ty, next, fn_indirection)),
                        );
                        if let Some(receiver) = receiver {
                            pending.push(Work::Type(receiver, next, fn_indirection));
                        }
                        pending.extend(
                            parameters
                                .iter()
                                .map(|ty| Work::Type(ty, next, fn_indirection)),
                        );
                    }
                    TypeExprKind::Nullable(ty) | TypeExprKind::List(ty) => {
                        pending.push(Work::Type(ty, next, indirection.saturating_add(1)))
                    }
                    TypeExprKind::Member { object: ty, .. } => {
                        pending.push(Work::Type(ty, next, indirection))
                    }
                    TypeExprKind::Qualified { owner, protocol } => {
                        pending.push(Work::Type(owner, next, indirection));
                        pending.push(Work::Type(protocol, next, indirection));
                    }
                    TypeExprKind::Record(fields) => {
                        pending.extend(
                            fields
                                .iter()
                                .map(|field| Work::Type(&field.ty, next, indirection)),
                        )
                    }
                    TypeExprKind::Unit => {}
                }
            }
        }
    }
    Ok(())
}
