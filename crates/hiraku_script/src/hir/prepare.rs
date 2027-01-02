//! Declaration normalization. Methods become ordinary functions with an
//! explicitly typed first parameter for instance methods. Static methods have
//! no receiver; values retain their native representation.
use super::LoweringError;
use crate::{Program, Stmt, TypeExprKind};
mod constants;
mod protocols;
mod type_context;

pub(crate) fn admit_native_symbols<'a>(
    program: &Program,
    manifest: &'a crate::BuiltinManifest,
    base: &crate::SymbolManifest,
) -> (
    std::borrow::Cow<'a, crate::BuiltinManifest>,
    crate::SymbolInterner,
) {
    let mut symbols =
        crate::SymbolInterner::from_manifest(super::normalize_program_symbols(program, Some(base)))
            .expect("project symbols are unique");
    let manifest = manifest.admit_symbols(&mut symbols);
    (manifest, symbols)
}

static CORE: std::sync::LazyLock<Program> = std::sync::LazyLock::new(|| {
    crate::parse_program(include_str!("../std/core.hks"))
        .expect("the bundled script core library must parse")
});

pub(crate) fn collect_protocol_associated_types(
    source: &Program,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut map = std::collections::BTreeMap::new();
    for statement in CORE.statements.iter().chain(&source.statements) {
        if let Stmt::Protocol {
            name,
            associated_types,
            ..
        } = statement
            && !associated_types.is_empty()
        {
            map.insert(
                name.clone(),
                associated_types.iter().cloned().collect(),
            );
        }
    }
    map
}

/// Whether a bundled `extend` member is referenced by name (plain methods,
/// computed properties) or through its operator protocol member (`protocol#Less<T>#less`).
fn bundled_method_referenced(
    method: &Stmt,
    needed: &std::collections::BTreeSet<crate::symbol::SymbolName>,
) -> bool {
    match method {
        Stmt::Function { name, .. } => {
            needed.contains(name.as_str())
                || name
                    .strip_prefix("protocol#")
                    .and_then(|rest| rest.split_once('#'))
                    .is_some_and(|(proto, member)| {
                        let base_proto = proto.split_once('<').map_or(proto, |(base, _)| base);
                        needed.contains(member)
                            || needed.contains(format!("protocol#{base_proto}#{member}").as_str())
                    })
        }
        Stmt::Property { name, .. } => needed.contains(name.as_str()),
        _ => false,
    }
}

/// Bundled nominal types can reach a program only through a native signature
/// (e.g. `time.local() -> DateTime`) without their name appearing in source.
/// Admit such a type when the program references a native member that
/// mentions it.
fn admit_native_bundled_types(
    manifest: &crate::BuiltinManifest,
    bundled_nominals: &std::collections::BTreeSet<&str>,
    needed: &mut std::collections::BTreeSet<crate::symbol::SymbolName>,
) {
    let symbols = manifest.symbols();
    if !bundled_nominals
        .iter()
        .any(|name| symbols.find(name).is_some())
    {
        return;
    }
    let mut admitted = Vec::new();
    let mut visit = |member: &str, id: crate::BuiltinId| {
        if !needed.contains(member) {
            return;
        }
        let Some(signature) = manifest.signature(id) else {
            return;
        };
        let mut collect = |ty: &crate::ScriptType| {
            collect_nominal_names(ty, symbols, bundled_nominals, &mut admitted);
        };
        signature.receiver.iter().for_each(&mut collect);
        signature.parameters.iter().for_each(&mut collect);
        signature.variadic.iter().for_each(&mut collect);
        collect(&signature.result);
    };
    for (name, id) in manifest.names() {
        let member = name.rsplit(['.', ':', '#']).next().unwrap_or(name);
        visit(member, id);
    }
    for selector in manifest.selectors() {
        if let Some(methods) = manifest.selectors_for(selector) {
            for (member, id) in methods {
                visit(member, id);
            }
        }
    }
    needed.extend(
        admitted
            .into_iter()
            .map(|name| crate::symbol::SymbolName(std::sync::Arc::new(name))),
    );
}

fn collect_nominal_names(
    ty: &crate::ScriptType,
    symbols: &crate::SymbolManifest,
    bundled_nominals: &std::collections::BTreeSet<&str>,
    out: &mut Vec<String>,
) {
    use crate::ScriptType as T;
    match ty {
        T::Named(name) | T::Struct { name, .. } | T::Enum { name, .. }
            if symbols
                .resolve(*name)
                .is_some_and(|name| bundled_nominals.contains(name)) =>
        {
            if let Some(name) = symbols.resolve(*name) {
                out.push(name.to_owned());
            }
        }
        _ => {}
    }
    let mut recurse = |ty: &T| collect_nominal_names(ty, symbols, bundled_nominals, out);
    match ty {
        T::Struct {
            arguments, fields, ..
        } => arguments.iter().chain(fields.values()).for_each(recurse),
        T::Enum {
            arguments,
            variants,
            ..
        } => arguments
            .iter()
            .chain(variants.values().flatten())
            .for_each(recurse),
        T::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => contexts
            .iter()
            .chain(receiver.as_deref())
            .chain(parameters)
            .chain(std::iter::once(result.as_ref()))
            .for_each(recurse),
        T::TupleOf(types) | T::Union(types) => types.iter().for_each(recurse),
        T::Optional(inner) | T::List(inner) => recurse(inner),
        T::Record(fields) | T::PartialRecord(fields) => fields.values().for_each(recurse),
        T::Map(key, value) => {
            recurse(key);
            recurse(value);
        }
        _ => {}
    }
}

#[cfg(test)]
pub(crate) fn prepare(source: &Program) -> Result<Program, Vec<LoweringError>> {
    prepare_with_context(source, None, None)
}

pub(crate) fn prepare_with_context(
    source: &Program,
    manifest: Option<&crate::BuiltinManifest>,
    external_types: Option<&std::collections::BTreeMap<String, std::sync::Arc<Stmt>>>,
) -> Result<Program, Vec<LoweringError>> {
    crate::ast::admit_program(source).map_err(|error| {
        vec![LoweringError {
            message: error.message,
            span: error.span,
        }]
    })?;
    let mut source = source.clone();
    crate::std_modules::rewrite_std_modules(&mut source)?;
    let work = std::cell::Cell::new(0);
    let source = protocols::resolve(&source, &CORE, manifest, external_types, &work)?;
    let source = &source;
    static NORMALIZED_CORE: std::sync::LazyLock<Program> = std::sync::LazyLock::new(|| {
        protocols::resolve(
            &CORE,
            &Program {
                module: None,
                statements: Vec::new(),
                warnings: Vec::new(),
            },
            None,
            None,
            &std::cell::Cell::new(0),
        )
        .expect("bundled standard library protocol implementations must be valid")
    });
    static NORMALIZED_STD_MODULES: std::sync::LazyLock<Vec<Stmt>> =
        std::sync::LazyLock::new(|| {
            let testing = protocols::resolve(
                crate::std_modules::parsed_testing_program(),
                &CORE,
                None,
                None,
                &std::cell::Cell::new(0),
            )
            .expect("bundled std.testing library must resolve protocols cleanly");
            let mut combined = NORMALIZED_CORE.statements.clone();
            combined.extend(testing.statements);
            combined
        });
    let bundled = &*NORMALIZED_STD_MODULES;
    // Import only referenced standard declarations and their dependencies. The
    // resulting bytecode remains self-contained without copying unused helpers.
    let mut needed = crate::normalize_program_symbols(source, None)
        .symbols()
        .iter()
        .map(|name| crate::symbol::SymbolName(name.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    // Optional is also referenced by nullable syntax and native Option<T>
    // signatures, which need not contain its source-level name.
    needed.insert(crate::symbol::SymbolName(std::sync::Arc::new(
        "Optional".to_owned(),
    )));
    // Format strings (`f"...{x}..."`) and `#env` text templates require
    // `Display.toString` without naming `toString` in source.
    if super::program_has_interpolated_string(source) {
        needed.insert(crate::symbol::SymbolName(std::sync::Arc::new(
            "protocol#Display#toString".to_owned(),
        )));
    }
    // Nominal types owned by the bundle (e.g. `DateTime`). Their `extend`
    // blocks are imported per method, and only once the type itself is
    // needed, so an unrelated `toString()` or `<` never drags in every
    // method (and its locals) of an unused standard type.
    let bundled_nominals = bundled
        .iter()
        .filter_map(|statement| match statement {
            Stmt::Struct { name, .. } | Stmt::Enum { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    if let Some(manifest) = manifest {
        admit_native_bundled_types(manifest, &bundled_nominals, &mut needed);
    }
    let mut selected = std::collections::BTreeSet::new();
    let mut selected_methods = std::collections::BTreeSet::<(usize, usize)>::new();
    let declared = source
        .statements
        .iter()
        .filter_map(|statement| match statement {
            Stmt::Function { name, .. }
            | Stmt::Enum { name, .. }
            | Stmt::Struct { name, .. }
            | Stmt::TypeAlias { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    loop {
        let mut changed = false;
        for (index, declaration) in bundled.iter().enumerate() {
            if let Stmt::Extend {
                target, methods, ..
            } = declaration
                && let TypeExprKind::Named(owner) = &target.kind
                && bundled_nominals.contains(owner.as_str())
            {
                if !needed.contains(owner.as_str()) || declared.contains(owner.as_str()) {
                    continue;
                }
                for (position, method) in methods.iter().enumerate() {
                    if selected_methods.contains(&(index, position))
                        || !bundled_method_referenced(method, &needed)
                    {
                        continue;
                    }
                    selected_methods.insert((index, position));
                    let unit = Program {
                        module: None,
                        statements: vec![method.clone()],
                        warnings: Vec::new(),
                    };
                    needed.extend(
                        crate::normalize_program_symbols(&unit, None)
                            .symbols()
                            .iter()
                            .map(|name| crate::symbol::SymbolName(name.clone())),
                    );
                    changed = true;
                }
                continue;
            }
            let referenced = match declaration {
                Stmt::Enum { name, .. }
                | Stmt::TypeAlias { name, .. }
                | Stmt::Struct { name, .. } => {
                    needed.contains(name.as_str()) && !declared.contains(name.as_str())
                }
                Stmt::Function { name, .. } => {
                    needed.contains(name.as_str()) && !declared.contains(name.as_str())
                }
                Stmt::Extend { methods, .. } => methods
                    .iter()
                    .any(|method| bundled_method_referenced(method, &needed)),
                _ => false,
            };
            if referenced && selected.insert(index) {
                let unit = Program {
                    module: None,
                    statements: vec![declaration.clone()],
                    warnings: Vec::new(),
                };
                needed.extend(
                    crate::normalize_program_symbols(&unit, None)
                        .symbols()
                        .iter()
                        .map(|name| crate::symbol::SymbolName(name.clone())),
                );
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let partial_extends = bundled
        .iter()
        .enumerate()
        .filter_map(|(index, statement)| {
            let Stmt::Extend {
                target,
                protocol,
                methods,
                span,
            } = statement
            else {
                return None;
            };
            let methods = methods
                .iter()
                .enumerate()
                .filter(|(position, _)| selected_methods.contains(&(index, *position)))
                .map(|(_, method)| method.clone())
                .collect::<Vec<_>>();
            (!methods.is_empty()).then(|| Stmt::Extend {
                target: target.clone(),
                protocol: protocol.clone(),
                methods,
                span: *span,
            })
        })
        .collect::<Vec<_>>();
    let mut statements = Vec::new();
    let mut errors = Vec::new();
    for (statement, trusted) in source
        .statements
        .iter()
        .map(|statement| (statement, false))
        .chain(
            bundled
                .iter()
                .enumerate()
                .filter_map(|(index, statement)| {
                    selected.contains(&index).then_some((statement, true))
                }),
        )
        .chain(partial_extends.iter().map(|statement| (statement, true)))
    {
        let Stmt::Extend {
            target,
            methods,
            span,
            ..
        } = statement
        else {
            if let Stmt::Function { name, span, .. } = statement {
                if name.starts_with("__builtin_") {
                    errors.push(LoweringError {
                        message: "the `__builtin_` namespace is reserved for compiler intrinsics"
                            .into(),
                        span: *span,
                    });
                }
            }
            let mut statement = statement.clone();
            if let Stmt::Function {
                compiler_intrinsics,
                ..
            } = &mut statement
            {
                *compiler_intrinsics = trusted;
            }
            statements.push(statement);
            continue;
        };
        let TypeExprKind::Named(owner) = &target.kind else {
            errors.push(LoweringError {
                message: "extend currently requires a concrete named type".into(),
                span: *span,
            });
            continue;
        };
        let stem = source
            .module
            .as_ref()
            .filter(|module| {
                !trusted
                    && !owner
                        .strip_prefix(&module.name)
                        .is_some_and(|suffix| suffix.starts_with('.'))
            })
            .map(|module| format!("{}.__extend#{owner}", module.name));
        let stem = stem.as_deref().unwrap_or(owner);
        let mut constant_values = std::collections::BTreeMap::new();
        for method in methods {
            let context = match type_context::TypeContext::new(target, None, &work) {
                Ok(context) => context,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            let mut normalized = method.clone();
            context.statement(&mut normalized, &mut errors);
            let method = &normalized;
            if let Stmt::Let {
                mutable: false,
                name,
                type_annotation,
                value,
                span,
                ..
            } = method
            {
                let value = match constants::evaluate(value, &constant_values, &work) {
                    Ok(value) => value,
                    Err(error) => {
                        errors.push(error);
                        continue;
                    }
                };
                constant_values.insert(name.clone(), value.clone());
                // A private global gives the constant one identity per runtime.
                // Declare its slot here, but initialize it lazily in the getter:
                // linked callers need not execute this module's entry first.
                let storage = format!("{stem}::static#{name}");
                statements.push(Stmt::Global {
                    mutable: false,
                    name: storage.clone(),
                    type_annotation: type_annotation.clone(),
                    value: None,
                    span: *span,
                });
                statements.push(Stmt::Function {
                    attributes: Vec::new(),
                    compiler_intrinsics: trusted,
                    exported: false,
                    name: format!("{stem}::get#{name}"),
                    type_parameters: Vec::new(),
                    bounds: Vec::new(),
                    auto_bounds: Vec::new(),
                    witnesses: Vec::new(),
                    context_parameters: Vec::new(),
                    parameters: Vec::new(),
                    return_type: type_annotation.clone(),
                    body: crate::Block {
                        statements: vec![
                            Stmt::Global {
                                mutable: false,
                                name: storage.clone(),
                                type_annotation: type_annotation.clone(),
                                value: Some(value),
                                span: *span,
                            },
                            Stmt::Expr(crate::Expr {
                                kind: crate::ExprKind::Ident(storage),
                                span: *span,
                            }),
                        ],
                        span: *span,
                    },
                    span: *span,
                });
                continue;
            }
            if let Stmt::Property {
                exported,
                name,
                ty,
                getter,
                setter,
                instance,
                span,
            } = method
            {
                let receiver = crate::FunctionParameter {
                    attributes: Vec::new(),
                    name: "self".into(),
                    ty: Some(target.clone()),
                    default: None,
                    span: *span,
                };
                statements.push(Stmt::Function {
                    attributes: Vec::new(),
                    compiler_intrinsics: trusted,
                    exported: *exported,
                    name: format!("{stem}::get#{name}"),
                    type_parameters: Vec::new(),
                    bounds: Vec::new(),
                    auto_bounds: Vec::new(),
                    witnesses: Vec::new(),
                    context_parameters: Vec::new(),
                    parameters: if *instance {
                        vec![receiver.clone()]
                    } else {
                        Vec::new()
                    },
                    return_type: Some(ty.clone()),
                    body: getter.clone(),
                    span: *span,
                });
                if let Some((parameter, body)) = setter {
                    statements.push(Stmt::Function {
                        attributes: Vec::new(),
                        compiler_intrinsics: trusted,
                        exported: *exported,
                        name: format!("{stem}::set#{name}"),
                        type_parameters: Vec::new(),
                        bounds: Vec::new(),
                        auto_bounds: Vec::new(),
                        witnesses: Vec::new(),
                        context_parameters: Vec::new(),
                        parameters: {
                            let mut parameters = if *instance {
                                vec![receiver]
                            } else {
                                Vec::new()
                            };
                            parameters.push(crate::FunctionParameter {
                                attributes: Vec::new(),
                                name: parameter.clone(),
                                ty: Some(ty.clone()),
                                default: None,
                                span: *span,
                            });
                            parameters
                        },
                        return_type: Some(crate::TypeExpr {
                            kind: TypeExprKind::Unit,
                            span: *span,
                        }),
                        body: body.clone(),
                        span: *span,
                    });
                }
                continue;
            }
            if let Stmt::TypeAlias {
                span: alias_span, ..
            } = method
            {
                errors.push(LoweringError {
                    message: "associated type bindings are only allowed in protocol implementations (`extend Type: Protocol`)"
                        .into(),
                    span: *alias_span,
                });
                continue;
            }
            let mut method = method.clone();
            let Stmt::Function {
                name, parameters, ..
            } = &mut method
            else {
                continue;
            };
            let has_self = parameters.iter().any(|parameter| parameter.name == "self");
            if has_self
                && !parameters
                    .first()
                    .is_some_and(|parameter| parameter.name == "self" && parameter.ty.is_none())
            {
                errors.push(LoweringError {
                    message: "an instance method must start with an unannotated `self` parameter"
                        .into(),
                    span: *span,
                });
                continue;
            }
            if has_self {
                parameters[0].ty = Some(target.clone());
            }
            *name = format!("{stem}::{name}");
            if let Stmt::Function {
                compiler_intrinsics,
                ..
            } = &mut method
            {
                *compiler_intrinsics = trusted;
            }
            statements.push(method);
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let program = Program {
        module: source.module.clone(),
        statements,
        warnings: source.warnings.clone(),
    };
    crate::ast::admit_program(&program).map_err(|error| {
        vec![LoweringError {
            message: error.message,
            span: error.span,
        }]
    })?;
    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_extensions_namespace_generated_names_but_not_receiver_types() {
        for module in ["first", "second"] {
            let mut source = crate::parse_program(
                "extend Int { let zero: Int = 0\nfn identity(self) { self } }",
            )
            .unwrap();
            source.module = Some(crate::ModuleDeclaration {
                name: module.into(),
                span: crate::Span { start: 0, end: 0 },
            });
            let prepared = prepare(&source).unwrap();
            let method = format!("{module}.__extend#Int::identity");
            assert!(prepared.statements.iter().any(|statement| matches!(
                statement,
                Stmt::Function { name, parameters, .. }
                    if name == &method && matches!(
                        parameters[0].ty.as_ref().map(|ty| &ty.kind),
                        Some(TypeExprKind::Named(owner)) if owner == "Int"
                    )
            )));
            let storage = format!("{module}.__extend#Int::static#zero");
            assert!(prepared.statements.iter().any(|statement| matches!(
                statement, Stmt::Global { name, .. } if name == &storage
            )));
            assert!(!prepared.statements.iter().any(|statement| matches!(
                statement,
                Stmt::Function { name, compiler_intrinsics: true, .. }
                    if name.contains(".__extend#")
            )));
        }
        let mut source =
            crate::parse_program("extend Local { fn identity(self) { self } }")
                .unwrap();
        source.module = Some(crate::ModuleDeclaration {
            name: "own".into(),
            span: crate::Span { start: 0, end: 0 },
        });
        let Stmt::Extend { target, .. } = &mut source.statements[0] else {
            panic!("expected extension");
        };
        target.kind = TypeExprKind::Named("own.Local".into());
        let prepared = prepare(&source).unwrap();
        assert!(prepared.statements.iter().any(|statement| matches!(
            statement, Stmt::Function { name, .. } if name == "own.Local::identity"
        )));
    }
}
