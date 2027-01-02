//! Decoupled function-reference UI stubs and canonical component ref resolution.
use hiraku_script::{
    BuiltinManifest, LinkedProgram, ScriptSource, ScriptType, Stmt, Value,
    native::NativeError,
};

/// Returns true if a parsed `.hks` source exports at least one `global fn ... -> UiNode`.
pub(crate) fn is_ui_module_source(source: &str) -> bool {
    if !source.contains("UiNode") {
        return false;
    }
    hiraku_script::parse_program(source)
        .is_ok_and(|program| hiraku_ui::has_ui_component_exports(&program))
}

/// Returns true if a `.hks` source contains only declarations (types, globals,
/// functions, extensions, static module bindings) with no top-level imperative
/// statements AND does not reference any story-only builtin, selector, or type
/// (such as `char(...)`, `bg(...)`, `stage(...)`, `story.call(...)`, `Stage`, `Actor`).
///
/// Story-only declaration modules (e.g. `scripts/actors.hks` declaring
/// `global let hero = char("alpha")`, or helpers with `Stage` / `Stage?`
/// annotations) return `false` so UI compilation replaces them with an empty
/// module stub instead of failing on unknown story natives or types.
pub(crate) fn is_ui_compatible_declaration_module(source: &str) -> bool {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return false;
    };
    if program.statements.is_empty()
        || !program.statements.iter().all(|stmt| {
            matches!(
                stmt,
                Stmt::Struct { .. }
                    | Stmt::Enum { .. }
                    | Stmt::TypeAlias { .. }
                    | Stmt::Function { .. }
                    | Stmt::Extend { .. }
                    | Stmt::Protocol { .. }
                    | Stmt::Property { .. }
                    | Stmt::Global { .. }
                    | Stmt::LetDestructure { .. }
                    | Stmt::Let {
                        mutable: false,
                        type_annotation: None,
                        ..
                    }
            )
        })
    {
        return false;
    }
    !program_uses_domain_api(&program, &domain_exclusive_apis().story_only)
}

/// Returns true if a `.hks` source uses UI-only globals, builtins, or selectors
/// (such as `localization`, `history`, `count`, `item`, `preferences`, `canvas`,
/// `text`, `image`, `button`), so story-domain compilation stubs it out cleanly.
pub(crate) fn is_ui_only_module(source: &str) -> bool {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return false;
    };
    program_uses_domain_api(&program, &domain_exclusive_apis().ui_only)
}

struct DomainApi {
    idents: std::collections::BTreeSet<String>,
    selectors: std::collections::BTreeSet<(String, String)>,
    types: std::collections::BTreeSet<String>,
}

struct DomainExclusiveApis {
    story_only: DomainApi,
    ui_only: DomainApi,
}

fn collect_script_type_names(
    ty: &ScriptType,
    symbols: &hiraku_script::SymbolManifest,
    out: &mut std::collections::BTreeSet<String>,
) {
    match ty {
        ScriptType::Named(sym) => {
            if let Some(name) = symbols.resolve(*sym) {
                out.insert(name.to_owned());
            }
        }
        ScriptType::Enum {
            name,
            arguments,
            variants,
        } => {
            if let Some(name) = symbols.resolve(*name) {
                out.insert(name.to_owned());
            }
            for arg in arguments.iter().chain(variants.values().flatten()) {
                collect_script_type_names(arg, symbols, out);
            }
        }
        ScriptType::Struct {
            name,
            arguments,
            fields,
            ..
        } => {
            if let Some(name) = symbols.resolve(*name) {
                out.insert(name.to_owned());
            }
            for arg in arguments.iter().chain(fields.values()) {
                collect_script_type_names(arg, symbols, out);
            }
        }
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            for ctx in contexts {
                collect_script_type_names(ctx, symbols, out);
            }
            if let Some(receiver) = receiver {
                collect_script_type_names(receiver, symbols, out);
            }
            for param in parameters {
                collect_script_type_names(param, symbols, out);
            }
            collect_script_type_names(result, symbols, out);
        }
        ScriptType::TupleOf(items) | ScriptType::Union(items) => {
            for item in items {
                collect_script_type_names(item, symbols, out);
            }
        }
        ScriptType::Optional(inner) | ScriptType::List(inner) => {
            collect_script_type_names(inner, symbols, out);
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            for field_ty in fields.values() {
                collect_script_type_names(field_ty, symbols, out);
            }
        }
        ScriptType::Map(key, value) => {
            collect_script_type_names(key, symbols, out);
            collect_script_type_names(value, symbols, out);
        }
        ScriptType::Never
        | ScriptType::Any
        | ScriptType::Unit
        | ScriptType::Ellipsis
        | ScriptType::Bool
        | ScriptType::Int
        | ScriptType::UInt
        | ScriptType::Float
        | ScriptType::Duration
        | ScriptType::String
        | ScriptType::TextTemplate
        | ScriptType::Symbol
        | ScriptType::Selector
        | ScriptType::Module
        | ScriptType::Function
        | ScriptType::Task
        | ScriptType::TypeParameter(_)
        | ScriptType::Tuple => {}
    }
}

fn collect_manifest_types(
    manifest: &BuiltinManifest,
    out: &mut std::collections::BTreeSet<String>,
) {
    let symbols = manifest.symbols();
    let mut visit_signature = |sig: &hiraku_script::FunctionSignature| {
        if let Some(receiver) = &sig.receiver {
            collect_script_type_names(receiver, symbols, out);
        }
        for param in &sig.parameters {
            collect_script_type_names(param, symbols, out);
        }
        if let Some(variadic) = &sig.variadic {
            collect_script_type_names(variadic, symbols, out);
        }
        collect_script_type_names(&sig.result, symbols, out);
    };
    for (_, id) in manifest.callable_name_candidates() {
        if let Some(sig) = manifest.signature(id) {
            visit_signature(sig);
        }
    }
    for ty in manifest.globals().values() {
        collect_script_type_names(ty, symbols, out);
    }
    for member in manifest.static_members() {
        if let Some(owner) = symbols.resolve(member.owner) {
            out.insert(owner.to_owned());
        }
    }
    for (sym, ty) in manifest.foreign_nominals() {
        if let Some(name) = symbols.resolve(*sym) {
            out.insert(name.to_owned());
        }
        collect_script_type_names(ty, symbols, out);
    }
    manifest.visit_enum_schemas(|ty| collect_script_type_names(ty, symbols, out));
}

fn domain_exclusive_apis() -> &'static DomainExclusiveApis {
    static APIS: std::sync::OnceLock<DomainExclusiveApis> = std::sync::OnceLock::new();
    APIS.get_or_init(|| {
        let collect_source_exports = |source: &str,
                                      idents: &mut std::collections::BTreeSet<String>,
                                      types: &mut std::collections::BTreeSet<String>| {
            if let Ok(program) = hiraku_script::parse_program(source) {
                for stmt in &program.statements {
                    match stmt {
                        Stmt::Function {
                            exported: true,
                            name,
                            ..
                        }
                        | Stmt::Global { name, .. } => {
                            idents.insert(name.clone());
                        }
                        Stmt::Struct {
                            exported: true,
                            name,
                            ..
                        }
                        | Stmt::Enum {
                            exported: true,
                            name,
                            ..
                        }
                        | Stmt::TypeAlias {
                            exported: true,
                            name,
                            ..
                        } => {
                            idents.insert(name.clone());
                            types.insert(name.clone());
                        }
                        _ => {}
                    }
                }
            }
        };

        let story = crate::script::capabilities::story_manifest();
        let (ui, ui_std) = crate::script::ui_vm::authoring_api();
        let mut story_idents = std::collections::BTreeSet::new();
        let mut story_selectors = std::collections::BTreeSet::new();
        let mut story_types = std::collections::BTreeSet::new();
        for (name, _) in story.callable_name_candidates() {
            if name.starts_with("operator ") {
                continue;
            }
            if let Some((owner, member)) = name.split_once('.') {
                story_selectors.insert((owner.to_owned(), member.to_owned()));
            } else {
                story_idents.insert(name);
            }
        }
        for (name, ty) in story.globals() {
            story_idents.insert(name.clone());
            if let ScriptType::Record(fields) | ScriptType::PartialRecord(fields) = ty {
                for field in fields.keys() {
                    story_selectors.insert((name.clone(), field.clone()));
                }
            }
        }
        collect_manifest_types(&story, &mut story_types);
        collect_source_exports(
            &crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Story).source,
            &mut story_idents,
            &mut story_types,
        );
        collect_source_exports(
            &crate::script::stdlib::dialogue_source().source,
            &mut story_idents,
            &mut story_types,
        );
        collect_source_exports(
            &crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Story).source,
            &mut story_idents,
            &mut story_types,
        );

        let mut ui_idents = std::collections::BTreeSet::new();
        let mut ui_selectors = std::collections::BTreeSet::new();
        let mut ui_types = std::collections::BTreeSet::new();
        for (name, _) in ui.callable_name_candidates() {
            if name.starts_with("operator ") {
                continue;
            }
            if let Some((owner, member)) = name.split_once('.') {
                ui_selectors.insert((owner.to_owned(), member.to_owned()));
            } else {
                ui_idents.insert(name);
            }
        }
        for (name, ty) in ui.globals() {
            ui_idents.insert(name.clone());
            if let ScriptType::Record(fields) | ScriptType::PartialRecord(fields) = ty {
                for field in fields.keys() {
                    ui_selectors.insert((name.clone(), field.clone()));
                }
            }
        }
        collect_manifest_types(&ui, &mut ui_types);
        collect_source_exports(
            &crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui).source,
            &mut ui_idents,
            &mut ui_types,
        );
        collect_source_exports(&ui_std.source, &mut ui_idents, &mut ui_types);
        collect_source_exports(
            &crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui).source,
            &mut ui_idents,
            &mut ui_types,
        );

        let story_selector_owners: std::collections::BTreeSet<&str> = story_selectors
            .iter()
            .map(|(owner, _)| owner.as_str())
            .collect();
        let ui_selector_owners: std::collections::BTreeSet<&str> = ui_selectors
            .iter()
            .map(|(owner, _)| owner.as_str())
            .collect();

        DomainExclusiveApis {
            story_only: DomainApi {
                idents: story_idents
                    .difference(&ui_idents)
                    .filter(|ident| !ui_selector_owners.contains(ident.as_str()))
                    .cloned()
                    .collect(),
                selectors: story_selectors.difference(&ui_selectors).cloned().collect(),
                types: story_types.difference(&ui_types).cloned().collect(),
            },
            ui_only: DomainApi {
                idents: ui_idents
                    .difference(&story_idents)
                    .filter(|ident| !story_selector_owners.contains(ident.as_str()))
                    .cloned()
                    .collect(),
                selectors: ui_selectors.difference(&story_selectors).cloned().collect(),
                types: ui_types.difference(&story_types).cloned().collect(),
            },
        }
    })
}

fn type_expr_uses_domain_api(
    ty: &hiraku_script::TypeExpr,
    api: &DomainApi,
    locals: &std::collections::BTreeSet<String>,
) -> bool {
    use hiraku_script::TypeExprKind;
    match &ty.kind {
        TypeExprKind::Named(name) => !locals.contains(name) && api.types.contains(name),
        TypeExprKind::Applied { name, arguments } => {
            (!locals.contains(name) && api.types.contains(name))
                || arguments
                    .iter()
                    .any(|arg| type_expr_uses_domain_api(arg, api, locals))
        }
        TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => {
            type_expr_uses_domain_api(inner, api, locals)
        }
        TypeExprKind::Tuple(items) | TypeExprKind::Union(items) => items
            .iter()
            .any(|item| type_expr_uses_domain_api(item, api, locals)),
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            contexts
                .iter()
                .any(|c| type_expr_uses_domain_api(c, api, locals))
                || receiver
                    .as_ref()
                    .is_some_and(|r| type_expr_uses_domain_api(r, api, locals))
                || parameters
                    .iter()
                    .any(|p| type_expr_uses_domain_api(p, api, locals))
                || type_expr_uses_domain_api(result, api, locals)
        }
        TypeExprKind::Record(fields) => fields
            .iter()
            .any(|field| type_expr_uses_domain_api(&field.ty, api, locals)),
        TypeExprKind::Member { object, .. } => type_expr_uses_domain_api(object, api, locals),
        TypeExprKind::Qualified { owner, protocol } => {
            type_expr_uses_domain_api(owner, api, locals)
                || type_expr_uses_domain_api(protocol, api, locals)
        }
        TypeExprKind::Unit => false,
    }
}

fn program_uses_domain_api(program: &hiraku_script::Program, api: &DomainApi) -> bool {
    let mut locals = std::collections::BTreeSet::new();
    for stmt in &program.statements {
        match stmt {
            Stmt::Function { name, .. }
            | Stmt::Global { name, .. }
            | Stmt::Struct { name, .. }
            | Stmt::Enum { name, .. }
            | Stmt::TypeAlias { name, .. }
            | Stmt::Protocol { name, .. } => {
                locals.insert(name.clone());
            }
            _ => {}
        }
    }
    for stmt in &program.statements {
        if stmt_uses_domain_api(stmt, api, &mut locals) {
            return true;
        }
    }
    false
}

fn block_uses_domain_api(
    block: &hiraku_script::Block,
    api: &DomainApi,
    outer_locals: &std::collections::BTreeSet<String>,
) -> bool {
    let mut locals = outer_locals.clone();
    for stmt in &block.statements {
        if stmt_uses_domain_api(stmt, api, &mut locals) {
            return true;
        }
    }
    false
}

fn stmt_uses_domain_api(
    stmt: &Stmt,
    api: &DomainApi,
    locals: &mut std::collections::BTreeSet<String>,
) -> bool {
    match stmt {
        Stmt::Function {
            type_parameters,
            bounds,
            witnesses,
            context_parameters,
            parameters,
            return_type,
            body,
            ..
        } => {
            let mut fn_locals = locals.clone();
            for tp in type_parameters {
                fn_locals.insert(tp.clone());
            }
            if bounds
                .iter()
                .any(|bound| type_expr_uses_domain_api(&bound.protocol, api, &fn_locals))
                || witnesses.iter().any(|witness| {
                    witness
                        .parameters
                        .iter()
                        .any(|param| type_expr_uses_domain_api(param, api, &fn_locals))
                        || type_expr_uses_domain_api(&witness.result, api, &fn_locals)
                })
                || context_parameters.iter().chain(parameters.iter()).any(|param| {
                    param
                        .ty
                        .as_ref()
                        .is_some_and(|ty| type_expr_uses_domain_api(ty, api, &fn_locals))
                })
                || return_type
                    .as_ref()
                    .is_some_and(|ty| type_expr_uses_domain_api(ty, api, &fn_locals))
            {
                return true;
            }
            for param in context_parameters.iter().chain(parameters.iter()) {
                fn_locals.insert(param.name.clone());
            }
            block_uses_domain_api(body, api, &fn_locals)
        }
        Stmt::Global {
            type_annotation,
            value,
            ..
        } => {
            type_annotation
                .as_ref()
                .is_some_and(|ty| type_expr_uses_domain_api(ty, api, locals))
                || value
                    .as_ref()
                    .is_some_and(|expr| expr_uses_domain_api(expr, api, locals))
        }
        Stmt::Let {
            name,
            type_annotation,
            value,
            ..
        } => {
            let hit = type_annotation
                .as_ref()
                .is_some_and(|ty| type_expr_uses_domain_api(ty, api, locals))
                || expr_uses_domain_api(value, api, locals);
            locals.insert(name.clone());
            hit
        }
        Stmt::LetDestructure { names, value, .. } => {
            let hit = expr_uses_domain_api(value, api, locals);
            for (name, _) in names {
                locals.insert(name.clone());
            }
            hit
        }
        Stmt::LetTuple {
            pattern,
            type_annotation,
            value,
            ..
        } => {
            fn collect_tuple_names(
                pattern: &hiraku_script::ast::TuplePattern,
                locals: &mut std::collections::BTreeSet<String>,
            ) {
                match pattern {
                    hiraku_script::ast::TuplePattern::Ident { name, .. } => {
                        locals.insert(name.clone());
                    }
                    hiraku_script::ast::TuplePattern::Tuple { elements, .. } => {
                        for elem in elements {
                            collect_tuple_names(elem, locals);
                        }
                    }
                    hiraku_script::ast::TuplePattern::Wildcard { .. }
                    | hiraku_script::ast::TuplePattern::Unit { .. } => {}
                }
            }
            let hit = type_annotation
                .as_ref()
                .is_some_and(|ty| type_expr_uses_domain_api(ty, api, locals))
                || expr_uses_domain_api(value, api, locals);
            collect_tuple_names(pattern, locals);
            hit
        }
        Stmt::Expr(value) => expr_uses_domain_api(value, api, locals),
        Stmt::Assign { target, value, .. } => {
            expr_uses_domain_api(target, api, locals) || expr_uses_domain_api(value, api, locals)
        }
        Stmt::Return { value, .. } => value
            .as_ref()
            .is_some_and(|expr| expr_uses_domain_api(expr, api, locals)),
        Stmt::While {
            condition, body, ..
        } => expr_uses_domain_api(condition, api, locals) || block_uses_domain_api(body, api, locals),
        Stmt::WhileLet { clauses, body, .. } => {
            let mut loop_locals = locals.clone();
            for clause in clauses {
                match clause {
                    hiraku_script::IfLetClause::Let { pattern, value, .. } => {
                        if expr_uses_domain_api(value, api, &loop_locals) {
                            return true;
                        }
                        pattern.for_each_binding(|name, _, _| {
                            loop_locals.insert(name.to_string());
                        });
                    }
                    hiraku_script::IfLetClause::Condition(cond) => {
                        if expr_uses_domain_api(cond, api, &loop_locals) {
                            return true;
                        }
                    }
                }
            }
            block_uses_domain_api(body, api, &loop_locals)
        }
        Stmt::Extend {
            target,
            protocol,
            methods,
            ..
        } => {
            type_expr_uses_domain_api(target, api, locals)
                || protocol
                    .as_ref()
                    .is_some_and(|p| type_expr_uses_domain_api(p, api, locals))
                || methods
                    .iter()
                    .any(|method| stmt_uses_domain_api(method, api, &mut locals.clone()))
        }
        Stmt::Property {
            ty, getter, setter, ..
        } => {
            type_expr_uses_domain_api(ty, api, locals)
                || block_uses_domain_api(getter, api, locals)
                || setter.as_ref().is_some_and(|(param, body)| {
                    let mut set_locals = locals.clone();
                    set_locals.insert(param.clone());
                    block_uses_domain_api(body, api, &set_locals)
                })
        }
        Stmt::Struct {
            type_parameters,
            ty,
            ..
        }
        | Stmt::TypeAlias {
            type_parameters,
            ty,
            ..
        } => {
            let mut ty_locals = locals.clone();
            for tp in type_parameters {
                ty_locals.insert(tp.clone());
            }
            type_expr_uses_domain_api(ty, api, &ty_locals)
        }
        Stmt::Enum {
            type_parameters,
            variants,
            ..
        } => {
            let mut ty_locals = locals.clone();
            for tp in type_parameters {
                ty_locals.insert(tp.clone());
            }
            variants.iter().any(|variant| {
                variant
                    .fields
                    .iter()
                    .any(|field| type_expr_uses_domain_api(field, api, &ty_locals))
            })
        }
        Stmt::Protocol {
            type_parameters,
            associated_types,
            methods,
            ..
        } => {
            let mut proto_locals = locals.clone();
            for tp in type_parameters.iter().chain(associated_types.iter()) {
                proto_locals.insert(tp.clone());
            }
            methods
                .iter()
                .any(|method| stmt_uses_domain_api(method, api, &mut proto_locals.clone()))
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

fn expr_uses_domain_api(
    expr: &hiraku_script::Expr,
    api: &DomainApi,
    locals: &std::collections::BTreeSet<String>,
) -> bool {
    use hiraku_script::ExprKind;
    match &expr.kind {
        ExprKind::Ident(name) => !locals.contains(name) && api.idents.contains(name),
        ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
            if let ExprKind::Ident(owner) = &object.kind
                && !locals.contains(owner)
                && (api.selectors.contains(&(owner.clone(), name.clone()))
                    || api.types.contains(owner))
            {
                return true;
            }
            expr_uses_domain_api(object, api, locals)
        }
        ExprKind::TupleIndex { object, .. } => expr_uses_domain_api(object, api, locals),
        ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block,
        } => {
            expr_uses_domain_api(callee, api, locals)
                || type_arguments
                    .iter()
                    .any(|ty| type_expr_uses_domain_api(ty, api, locals))
                || arguments
                    .iter()
                    .any(|arg| expr_uses_domain_api(&arg.value, api, locals))
                || trailing_block
                    .as_ref()
                    .is_some_and(|block| block_uses_domain_api(block, api, locals))
        }
        ExprKind::Cast { value, ty, .. } => {
            expr_uses_domain_api(value, api, locals) || type_expr_uses_domain_api(ty, api, locals)
        }
        ExprKind::UnaryMinus(inner) | ExprKind::Not(inner) | ExprKind::NonNull(inner) => {
            expr_uses_domain_api(inner, api, locals)
        }
        ExprKind::Elvis { value, fallback } => {
            expr_uses_domain_api(value, api, locals) || expr_uses_domain_api(fallback, api, locals)
        }
        ExprKind::Binary { left, right, .. } => {
            expr_uses_domain_api(left, api, locals) || expr_uses_domain_api(right, api, locals)
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            items.iter().any(|item| expr_uses_domain_api(item, api, locals))
        }
        ExprKind::StructLiteral(fields) => fields
            .iter()
            .any(|field| expr_uses_domain_api(&field.value, api, locals)),
        ExprKind::TypedStructLiteral { type_name, fields } => {
            (!locals.contains(type_name) && api.types.contains(type_name))
                || fields
                    .iter()
                    .any(|field| expr_uses_domain_api(&field.value, api, locals))
        }
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            expr_uses_domain_api(condition, api, locals)
                || block_uses_domain_api(then_block, api, locals)
                || else_block
                    .as_ref()
                    .is_some_and(|block| block_uses_domain_api(block, api, locals))
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            let mut then_locals = locals.clone();
            for clause in clauses {
                match clause {
                    hiraku_script::IfLetClause::Let { pattern, value, .. } => {
                        if expr_uses_domain_api(value, api, &then_locals) {
                            return true;
                        }
                        pattern.for_each_binding(|name, _, _| {
                            then_locals.insert(name.to_string());
                        });
                    }
                    hiraku_script::IfLetClause::Condition(cond) => {
                        if expr_uses_domain_api(cond, api, &then_locals) {
                            return true;
                        }
                    }
                }
            }
            block_uses_domain_api(then_block, api, &then_locals)
                || else_block
                    .as_ref()
                    .is_some_and(|block| block_uses_domain_api(block, api, locals))
        }
        ExprKind::When { value, arms } => {
            expr_uses_domain_api(value, api, locals)
                || arms.iter().any(|arm| {
                    if let hiraku_script::WhenPattern::Is { ty } = &arm.pattern
                        && type_expr_uses_domain_api(ty, api, locals)
                    {
                        return true;
                    }
                    let mut arm_locals = locals.clone();
                    arm.for_each_binding(|name, _, _| {
                        arm_locals.insert(name.to_string());
                    });
                    arm.guard
                        .as_ref()
                        .is_some_and(|guard| expr_uses_domain_api(guard, api, &arm_locals))
                        || block_uses_domain_api(&arm.body, api, &arm_locals)
                })
        }
        ExprKind::Lambda { parameters, body } => {
            if parameters.iter().any(|param| {
                param
                    .ty
                    .as_ref()
                    .is_some_and(|ty| type_expr_uses_domain_api(ty, api, locals))
            }) {
                return true;
            }
            let mut lam_locals = locals.clone();
            for param in parameters {
                lam_locals.insert(param.name.clone());
            }
            block_uses_domain_api(body, api, &lam_locals)
        }
        ExprKind::Block(body) => block_uses_domain_api(body, api, locals),
        ExprKind::String { env, interpolations, .. } => env
            .iter()
            .map(|reference| &reference.value)
            .chain(interpolations)
            .any(|expr| expr_uses_domain_api(expr, api, locals)),
        ExprKind::ModuleRef { .. }
        | ExprKind::ModuleValue(_)
        | ExprKind::Unit
        | ExprKind::Null
        | ExprKind::Ellipsis
        | ExprKind::Symbol(_)
        | ExprKind::Bool(_)
        | ExprKind::Integer(_)
        | ExprKind::Duration(_)
        | ExprKind::Number { .. } => false,
    }
}

/// Resolve a `Value::Function { module, symbol }` to its canonical UI component ref
/// `"module.path::fn_name"`.
pub(crate) fn resolve_ui_function_ref(
    program: Option<&LinkedProgram>,
    value: &Value,
) -> Result<String, NativeError> {
    let Value::Function {
        module: Some(mod_idx),
        symbol,
    } = value
    else {
        return Err(NativeError::TypeMismatch("UI component function reference"));
    };
    let program = program.ok_or_else(|| NativeError::message("linked program unavailable"))?;
    let linked_module = program
        .modules
        .get(*mod_idx as usize)
        .ok_or_else(|| NativeError::message("unknown UI component module"))?;
    // Follow cross-module call linkage first (e.g., `@ui.menu.menu` referenced from `system.hks`).
    if let Some(hiraku_script::LinkedFunction::Script {
        module: target_mod,
        function: target_fn,
    }) = linked_module.calls().get(symbol)
    {
        let target_linked = program
            .modules
            .get(target_mod.0 as usize)
            .ok_or_else(|| NativeError::message("unknown linked UI component module"))?;
        let target_mod_name = target_linked
            .name
            .as_deref()
            .ok_or_else(|| NativeError::message("linked UI component module has no canonical name"))?;
        let target_fn_sym = target_linked
            .bytecode
            .functions()
            .get(*target_fn as usize)
            .ok_or_else(|| NativeError::message("unknown linked UI component function index"))?
            .name;
        let full_symbol = target_linked
            .bytecode
            .symbols
            .resolve(target_fn_sym)
            .ok_or_else(|| NativeError::message("unknown linked UI component function symbol"))?;
        let fn_name = full_symbol
            .strip_prefix(target_mod_name)
            .and_then(|rest| rest.strip_prefix('.'))
            .unwrap_or(full_symbol);
        return Ok(hiraku_ui::format_component_ref(target_mod_name, fn_name));
    }
    let module_name = linked_module
        .name
        .as_deref()
        .ok_or_else(|| NativeError::message("UI component module has no canonical name"))?;
    let full_symbol = linked_module
        .bytecode
        .symbols
        .resolve(*symbol)
        .or_else(|| linked_module.execution_bytecode().symbols.resolve(*symbol))
        .ok_or_else(|| NativeError::message("unknown UI component function symbol"))?;
    // If the symbol already carries another module's prefix (e.g. `ui.title.main`), split cleanly.
    if let Some(local) = full_symbol
        .strip_prefix(module_name)
        .and_then(|rest| rest.strip_prefix('.'))
    {
        return Ok(hiraku_ui::format_component_ref(module_name, local));
    }
    if let Some((owner_mod, fn_name)) = full_symbol.rsplit_once('.') {
        return Ok(hiraku_ui::format_component_ref(owner_mod, fn_name));
    }
    Ok(hiraku_ui::format_component_ref(module_name, full_symbol))
}

/// Canonicalize a UI component reference. Canonical `"module::fn"` refs pass
/// through unchanged; legacy paths normalize against virtual root.
pub(crate) fn component_path(origin: &str, component: &str) -> String {
    if hiraku_ui::parse_component_ref(component).is_some() {
        return component.to_owned();
    }
    if component.starts_with("hdp://") {
        return crate::vfs::normalize_virtual_asset_path(component);
    }
    if component.starts_with("ui/") {
        if let Some((archive, _)) = crate::vfs::split_hdp_asset_path(origin) {
            return crate::vfs::join_virtual_root(&format!("hdp://{archive}/"), component);
        }
        return crate::vfs::normalize_virtual_asset_path(component);
    }
    let parent = origin.rsplit_once('/').map_or("", |(parent, _)| parent);
    crate::vfs::join_virtual_root(parent, component)
}

fn collect_type_expr_roots(ty: &hiraku_script::TypeExpr, out: &mut std::collections::BTreeSet<String>) {
    use hiraku_script::TypeExprKind;
    match &ty.kind {
        TypeExprKind::Named(name) => {
            out.insert(name.clone());
        }
        TypeExprKind::Member { object, .. } => collect_type_expr_roots(object, out),
        TypeExprKind::Tuple(items) | TypeExprKind::Union(items) => {
            for item in items {
                collect_type_expr_roots(item, out);
            }
        }
        TypeExprKind::Function {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            for ctx in contexts {
                collect_type_expr_roots(ctx, out);
            }
            if let Some(receiver) = receiver {
                collect_type_expr_roots(receiver, out);
            }
            for p in parameters {
                collect_type_expr_roots(p, out);
            }
            collect_type_expr_roots(result, out);
        }
        TypeExprKind::Applied { name, arguments } => {
            out.insert(name.clone());
            for arg in arguments {
                collect_type_expr_roots(arg, out);
            }
        }
        TypeExprKind::Nullable(inner) | TypeExprKind::List(inner) => {
            collect_type_expr_roots(inner, out)
        }
        TypeExprKind::Record(fields) => {
            for field in fields {
                collect_type_expr_roots(&field.ty, out);
            }
        }
        TypeExprKind::Qualified { owner, protocol } => {
            collect_type_expr_roots(owner, out);
            collect_type_expr_roots(protocol, out);
        }
        TypeExprKind::Unit => {}
    }
}

/// Build a lightweight declaration stub for a UI component module.
///
/// Preserves exported `struct` / `enum` / `type` declarations, top-level static
/// module bindings (`let m = @...`, `let .{ T } = @...`) referenced by those
/// exported signatures, and exported `-> UiNode` function signatures (with
/// `{ unreachable() }` bodies) so callers can pass `@ui.title.main` to
/// `ui.open` / `ui.set` / `ui.mount` with full static type inference and without
/// compiling UI widget bodies or screen-local initializers in the caller's domain.
pub(crate) fn story_stub_for_ui_module(source: &ScriptSource) -> ScriptSource {
    let Ok(program) = hiraku_script::parse_program(&source.source) else {
        return ScriptSource {
            path: source.path.clone(),
            namespace: source.namespace.clone(),
            source: String::new(),
        };
    };
    let mut needed_names = std::collections::BTreeSet::new();
    for stmt in &program.statements {
        match stmt {
            Stmt::Struct { exported: true, ty, .. }
            | Stmt::TypeAlias { exported: true, ty, .. } => {
                collect_type_expr_roots(ty, &mut needed_names);
            }
            Stmt::Enum {
                exported: true,
                variants,
                ..
            } => {
                for variant in variants {
                    for field in &variant.fields {
                        collect_type_expr_roots(field, &mut needed_names);
                    }
                }
            }
            Stmt::Function {
                exported: true,
                return_type: Some(ret),
                context_parameters,
                parameters,
                ..
            } if hiraku_ui::is_ui_node_type(ret) => {
                collect_type_expr_roots(ret, &mut needed_names);
                for param in context_parameters.iter().chain(parameters.iter()) {
                    if let Some(ty) = &param.ty {
                        collect_type_expr_roots(ty, &mut needed_names);
                    }
                }
            }
            _ => {}
        }
    }

    let mut out = String::new();
    for stmt in &program.statements {
        match stmt {
            Stmt::Struct {
                exported: true,
                span,
                ..
            }
            | Stmt::Enum {
                exported: true,
                span,
                ..
            }
            | Stmt::TypeAlias {
                exported: true,
                span,
                ..
            } => {
                if let Some(slice) = source.source.get(span.start..span.end) {
                    let trimmed = slice.trim_start();
                    if !trimmed.starts_with("global ") {
                        out.push_str("global ");
                    }
                    out.push_str(trimmed);
                    out.push('\n');
                }
            }
            Stmt::LetDestructure { names, value, .. } => {
                let kept: Vec<&str> = names
                    .iter()
                    .filter(|(name, _)| needed_names.contains(name))
                    .map(|(name, _)| name.as_str())
                    .collect();
                if !kept.is_empty()
                    && let Some(val_slice) = source.source.get(value.span.start..value.span.end)
                {
                    out.push_str("let .{ ");
                    out.push_str(&kept.join(", "));
                    out.push_str(" } = ");
                    out.push_str(val_slice);
                    out.push('\n');
                }
            }
            Stmt::Let {
                mutable: false,
                name,
                type_annotation: None,
                value,
                span,
                ..
            } if is_at_module_expr(value) && needed_names.contains(name) => {
                if let Some(slice) = source.source.get(span.start..span.end) {
                    out.push_str(slice);
                    out.push('\n');
                }
            }
            Stmt::Function {
                exported: true,
                return_type: Some(ret),
                attributes,
                body,
                span,
                ..
            } if hiraku_ui::is_ui_node_type(ret) => {
                for attr in attributes {
                    if attr.name == "context"
                        && let Some(attr_slice) = source.source.get(attr.span.start..attr.span.end)
                    {
                        out.push_str(attr_slice);
                        out.push('\n');
                    }
                }
                if let Some(header) = source.source.get(span.start..body.span.start) {
                    let trimmed = header.trim();
                    if !trimmed.starts_with("global ") {
                        out.push_str("global ");
                    }
                    out.push_str(trimmed);
                    out.push_str(" { unreachable() }\n");
                }
            }
            _ => {}
        }
    }
    ScriptSource {
        path: source.path.clone(),
        namespace: source.namespace.clone(),
        source: out,
    }
}

/// Build an empty UI-side module stub for a non-neutral story script so
/// `story.goto(@root.scripts.ch01.entry)` inside UI `.onClick` callbacks
/// resolves against the real project module tree at compile time.
pub(crate) fn ui_stub_for_story_module(source: &ScriptSource) -> ScriptSource {
    ScriptSource {
        path: source.path.clone(),
        namespace: source.namespace.clone(),
        source: String::new(),
    }
}

fn is_at_module_expr(expr: &hiraku_script::Expr) -> bool {
    match &expr.kind {
        hiraku_script::ExprKind::ModuleRef { .. } => true,
        hiraku_script::ExprKind::Member { object, .. } => is_at_module_expr(object),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::glossary::TermCatalog;
    use crate::script::capabilities::StoryEffect;
    use crate::script::story::{StoryRuntime, StoryRuntimeEvent, compile_story_fixture};
    use crate::script::ui::{UiContext, evaluate_ui_callback_with_args, evaluate_ui_project_with_args};
    use crate::texture::TextureCatalog;
    use crate::ui::{ScreenNode, UiEffect};
    use hiraku_script::Value;
    use std::collections::BTreeMap;

    #[test]
    fn first_class_module_navigation_and_typed_ui_open_end_to_end() {
        let title_ui = r#"
            @:context(modal: Modal<Unit, String>)
            global fn title() -> UiNode {
                box {
                    button { text("Start") }.onClick { modal.closer.close("new_game") }
                }
            }
        "#;
        let confirm_ui = r#"
            @:context(modal: Modal<String, Bool>)
            global fn confirm() -> UiNode {
                box {
                    text(modal.props)
                    button { text("Yes") }.onClick { modal.closer.close(true) }
                    button { text("No") }.onClick { modal.close(false) }
                }
            }
        "#;
        let dialogue_ui = r#"
            global fn dialogue() -> UiNode {
                box { text(dialogue.text) }
            }
        "#;
        let loading_ui = r#"
            global fn loading(fraction: Float) -> UiNode {
                box { text(f"{fraction}") }
            }
        "#;
        let program = compile_story_fixture(
            "scripts/ch01/adv01.hks",
            r#"
                ui.set(roles.dialogue, @root.ui.dialogue.dialogue)
                ui.set(roles.loading, @root.ui.loading.loading)
                let choice_str: String = ui.open(@root.ui.title.title, ())
                if choice_str == "new_game" {
                    let ok: Bool = ui.open(@root.ui.confirm.confirm, "Continue?")
                    if ok {
                        story.goto(@adv02)
                    } else {
                        story.goto(@super.entry)
                    }
                }
            "#,
            &[
                ("ui/title.hks", title_ui),
                ("ui/confirm.hks", confirm_ui),
                ("ui/dialogue.hks", dialogue_ui),
                ("ui/loading.hks", loading_ui),
                ("scripts/ch01/adv02.hks", "log(\"adv02\")"),
                ("scripts/entry.hks", "log(\"entry\")"),
            ],
        )
        .expect("typed @ module navigation and function-ref UI compile");

        let mut story = StoryRuntime::new(program).unwrap();
        // 1. ui.set(.dialogue, ...) and ui.set(.loading, ...)
        let mut roles = Vec::new();
        let first_modal = loop {
            match story.step().unwrap().unwrap() {
                StoryRuntimeEvent::Effect(StoryEffect::SetUiRole { role, component }) => {
                    roles.push((role.as_key().to_owned(), component.map(|c| (*c).clone())));
                }
                StoryRuntimeEvent::OpenUi { target, .. } => break target,
                other => panic!("unexpected event: {other:?}"),
            }
        };
        assert_eq!(
            roles,
            vec![
                ("dialogue".into(), Some("ui.dialogue::dialogue".into())),
                ("loading".into(), Some("ui.loading::loading".into())),
            ]
        );
        assert_eq!(first_modal.literal(), "ui.title::title");

        // 2. Resume title with String -> opens confirm with props "Continue?"
        story.resume(Value::String("new_game".into())).unwrap();
        let (second_target, args) = match story.step().unwrap().unwrap() {
            StoryRuntimeEvent::OpenUi { target, arguments, .. } => (target, arguments),
            other => panic!("expected confirm modal, got {other:?}"),
        };
        assert_eq!(second_target.literal(), "ui.confirm::confirm");
        assert_eq!(args.len(), 1);

        // 3. Resume confirm with Bool(true) -> story.goto(@adv02) resolves to scripts/ch01/adv02.hks
        story.resume(Value::Bool(true)).unwrap();
        match story.step().unwrap().unwrap() {
            StoryRuntimeEvent::Effect(StoryEffect::Navigate(req)) => {
                assert_eq!(req.path, "scripts/ch01/adv02.hks");
            }
            other => panic!("expected Navigate, got {other:?}"),
        }
    }

    #[test]
    fn typed_roles_reject_mismatched_loading_dialogue_and_modal_signatures() {
        let bad_loading = compile_story_fixture(
            "main.hks",
            "ui.set(roles.loading, @ui.loading.loading)",
            &[("ui/loading.hks", "global fn loading() -> UiNode { box {} }")],
        )
        .expect_err("loading role must require (Float) -> UiNode");
        assert!(bad_loading.contains("Float") || bad_loading.contains("argument"), "{bad_loading}");

        let bad_dialogue = compile_story_fixture(
            "main.hks",
            "ui.set(roles.dialogue, @ui.dialogue.dialogue)",
            &[("ui/dialogue.hks", "global fn dialogue(fraction: Float) -> UiNode { box {} }")],
        )
        .expect_err("dialogue role must require () -> UiNode");
        assert!(bad_dialogue.contains("UiNode") || bad_dialogue.contains("argument"), "{bad_dialogue}");

        let bad_mount_modal = compile_story_fixture(
            "main.hks",
            "ui.mount(@ui.ask.ask, ())",
            &[(
                "ui/ask.hks",
                "@:context(modal: Modal<Unit, Bool>) global fn ask() -> UiNode { box { button { text(\"Ok\") }.onClick { modal.closer.close(true) } } }",
            )],
        )
        .expect_err("ui.mount must reject Modal components at compile time");
        assert!(!bad_mount_modal.is_empty());

        let bad_open_hud = compile_story_fixture(
            "main.hks",
            "ui.open(@ui.hud.hud, ())",
            &[("ui/hud.hks", "global fn hud(p: Unit) -> UiNode { box {} }")],
        )
        .expect_err("ui.open must reject plain HUD components at compile time");
        assert!(!bad_open_hud.is_empty());

        let bad_open_role_dialogue = compile_story_fixture(
            "main.hks",
            "ui.openRole(roles.dialogue, ())",
            &[],
        )
        .expect_err("ui.openRole must reject non-modal roles like roles.dialogue");
        assert!(!bad_open_role_dialogue.is_empty());

        let bad_mount_role_settings = compile_story_fixture(
            "main.hks",
            "ui.mountRole(roles.settings)",
            &[],
        )
        .expect_err("ui.mountRole must reject modal roles like roles.settings");
        assert!(!bad_mount_role_settings.is_empty());
    }

    #[test]
    fn ui_state_reactive_recomposition_render_purity_and_back_dismissal() {
        let root = std::env::temp_dir().join(format!(
            "hiraku-decoupled-ui-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("ui")).unwrap();
        std::fs::write(
            root.join("ui/counter.hks"),
            r#"
                @:context(modal: Modal<Unit, Int?>)
                global fn counter() -> UiNode {
                    let count: Int = ui.state("count", 0)
                    box {
                        text(f"Count: {count}")
                        button { text("+1") }.onClick { ui.setState("count", count + 1) }
                        button { text("Done") }.onClick { modal.closer.close(count) }
                    }.dismissible()
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/unit_modal.hks"),
            r#"
                @:context(modal: Modal<Unit, Unit>)
                global fn notice() -> UiNode {
                    box {
                        button { text("OK") }.onClick { modal.closer.close(()) }
                    }
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/required_modal.hks"),
            r#"
                @:context(modal: Modal<Unit, String>)
                global fn pick() -> UiNode {
                    box {
                        button { text("Pick") }.onClick { modal.closer.close("a") }
                    }
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/impure.hks"),
            r#"
                @:context(modal: Modal<Unit, Unit>)
                global fn bad() -> UiNode {
                    ui.setState("x", 1)
                    box { button { text("OK") }.onClick { modal.closer.close(()) } }
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/unused_close.hks"),
            r#"
                global fn stuck(close: Fn(String) -> Unit) -> UiNode {
                    box { text("No way out") }
                }
            "#,
        )
        .unwrap();

        let vfs = crate::vfs::HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let textures = TextureCatalog::default();
        let terms = TermCatalog::default();

        // 1. ui.state + ui.setState + .dismissible() on Optional result
        let screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.counter::counter",
            UiContext::default(),
            &textures,
            &terms,
            &[],
        )
        .expect("counter renders");
        let ScreenNode::Text(label) = &screen.root_children()[0] else { panic!("text") };
        assert_eq!(label.text, "Count: 0");
        // Click +1 -> updates __ui_state.count -> re-render reflects "Count: 1"
        let ScreenNode::Button(inc_btn) = &screen.root_children()[1] else { panic!("+1 button") };
        let (_, next_globals) = evaluate_ui_callback_with_args(
            inc_btn.on_click.as_ref().unwrap(),
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("+1 callback");
        let rerendered = screen
            .composition
            .as_ref()
            .unwrap()
            .render(&next_globals, &textures, &terms)
            .expect("re-render after ui.setState");
        let ScreenNode::Text(label2) = &rerendered.root_children()[0] else { panic!("text2") };
        assert_eq!(label2.text, "Count: 1");
        // .dismissible() on Int? synthesizes default Back closing with null (Optional(None))
        let back_cb = screen.on_back.as_ref().expect("dismissible Optional synthesizes on_back");
        let (back_effects, _) = evaluate_ui_callback_with_args(
            back_cb,
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("back callback");
        assert!(
            matches!(back_effects.as_slice(), [UiEffect::CloseUi { value, .. }] if value.test_value() == Value::Optional(None) || value.test_value() == Value::Null),
            "expected CloseUi(null), got {back_effects:?}"
        );

        // 2. Unit modal synthesizes default Back closing with Unit
        let unit_screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.unit_modal::notice",
            UiContext::default(),
            &textures,
            &terms,
            &[],
        )
        .expect("unit modal renders");
        assert!(unit_screen.on_back.is_some(), "Unit modal must default Back to close()");

        // 3. Non-Unit non-dismissible modal leaves on_back = None
        let req_screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.required_modal::pick",
            UiContext::default(),
            &textures,
            &terms,
            &[],
        )
        .expect("required modal renders");
        assert!(req_screen.on_back.is_none(), "String modal without .onBack must block Back");

        // 4. Render-purity guard rejects ui.setState during render
        let impure_err = evaluate_ui_project_with_args(
            &vfs,
            "ui.impure::bad",
            UiContext::default(),
            &textures,
            &terms,
            &[],
        )
        .expect_err("ui.setState during render must fail");
        assert!(impure_err.to_string().contains("event callback"), "{impure_err}");

        // 5. Unused `close` parameter is rejected at compile time
        let unused_err = evaluate_ui_project_with_args(
            &vfs,
            "ui.unused_close::stuck",
            UiContext::default(),
            &textures,
            &terms,
            &[],
        )
        .expect_err("unused close parameter must be rejected at compile time");
        assert!(unused_err.to_string().contains("never uses its `close`"), "{unused_err}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_ui_sources_stubs_story_only_declaration_modules_while_keeping_neutral_libs() {
        let sources = vec![
            hiraku_script::ScriptSource {
                path: "scripts/actors.hks".into(),
                namespace: None,
                source: "global let hero = char(\"alpha\")\n".into(),
            },
            hiraku_script::ScriptSource {
                path: "shared/theme.hks".into(),
                namespace: None,
                source: "global fn label() -> String { \"Play\" }\n".into(),
            },
            hiraku_script::ScriptSource {
                path: "ui/title.hks".into(),
                namespace: None,
                source: "let .{ label } = @root.shared.theme\nglobal fn view() -> UiNode {\n    text(label())\n}\n".into(),
            },
        ];
        let diags = crate::authoring::check_ui_sources(sources);
        assert!(
            diags.is_empty(),
            "story-only actor declaration modules must not cause UI compile errors: {diags:?}"
        );
    }

    #[test]
    fn story_only_type_annotations_mark_declaration_modules_non_ui_compatible() {
        use super::is_ui_compatible_declaration_module;

        // Story-only types in function params, return types, globals, structs, type aliases, lists, extensions
        for story_module in [
            "global fn setCourtFire(court: Stage, enabled: Bool) {\n    court.setEffect(\"fire\", enabled)\n}\n",
            "global var chapter02Court: Stage? = null\n",
            r#"global fn caption() -> String { f'{if true { let s: Stage? = null; "a" } else { "b" }}' }"#,
            "global fn currentStage() -> Stage? {\n    null\n}\n",
            "global fn batch(stages: List<Stage>) {}\n",
            "global struct CourtHolder {\n    court: Stage?\n    speaker: Actor?\n}\n",
            "global type MaybeStage = Stage?\n",
            "global enum SceneRef {\n    Active(Stage)\n    Empty\n}\n",
            "extend Stage {\n    global fn noop(self) {}\n}\n",
        ] {
            assert!(
                !is_ui_compatible_declaration_module(story_module),
                "expected story-only declaration module to NOT be UI-compatible:\n{story_module}"
            );
        }

        // Pure data and helper modules without story-only types remain UI-compatible
        for pure_module in [
            "global struct Entry {\n    id: String\n    count: Int\n}\n",
            "global type Reply = .{ selection: String, spent: Float }\n",
            "global fn label(stage: String) -> String {\n    stage\n}\n",
            "global fn identity<Stage>(value: Stage) -> Stage {\n    value\n}\n",
            "global var unlocked: List<String> = []\n",
        ] {
            assert!(
                is_ui_compatible_declaration_module(pure_module),
                "expected pure declaration module to remain UI-compatible:\n{pure_module}"
            );
        }

        // End-to-end check_ui_sources verifies Stage / Stage? declaration modules stub cleanly
        let sources = vec![
            hiraku_script::ScriptSource {
                path: "scripts/common/trial-courts.hks".into(),
                namespace: None,
                source: "global var chapter02Court: Stage? = null\n".into(),
            },
            hiraku_script::ScriptSource {
                path: "scripts/common/court-effects.hks".into(),
                namespace: None,
                source: "global fn setCourtFire(court: Stage, enabled: Bool) {\n    court.setEffect(\"fire\", enabled)\n}\n".into(),
            },
            hiraku_script::ScriptSource {
                path: "shared/labels.hks".into(),
                namespace: None,
                source: "global fn titleText() -> String { \"Court\" }\n".into(),
            },
            hiraku_script::ScriptSource {
                path: "ui/title.hks".into(),
                namespace: None,
                source: "let .{ titleText } = @root.shared.labels\nglobal fn view() -> UiNode {\n    text(titleText())\n}\n".into(),
            },
        ];
        let diags = crate::authoring::check_ui_sources(sources);
        assert!(
            diags.is_empty(),
            "story-only Stage declaration modules must stub out cleanly during UI checking: {diags:?}"
        );
    }

    #[test]
    fn modal_record_alias_result_matches_and_resumes_story() {
        let root = std::env::temp_dir().join(format!(
            "hiraku-modal-record-alias-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("common")).unwrap();
        std::fs::create_dir_all(root.join("ui")).unwrap();
        std::fs::write(
            root.join("common/results.hks"),
            "global type Reply = .{ selection: String, spent: Float }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ui/modal.hks"),
            r#"let .{ Reply } = @root.common.results
@:context(modal: Modal<.{ label: String }, Reply>)
global fn ask() -> UiNode {
    box {
        button { text(modal.props.label) }.onClick { modal.closer.close(Reply.{ selection: "yes", spent: 1.5 }) }
    }
}
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("startup.hks"),
            r#"global var picked = ""
let reply = ui.open(@root.ui.modal.ask, .{ label: "Confirm" })
picked = reply.selection
"#,
        )
        .unwrap();

        let vfs = crate::vfs::HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let textures = TextureCatalog::default();
        let terms = TermCatalog::default();

        // 1. Evaluate the UI component and run its onClick handler to produce the encoded UiPayload
        let screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.modal::ask",
            UiContext::default(),
            &textures,
            &terms,
            &[crate::script::ui::UiPayload::plain(&Value::Map(
                [("label".to_string(), Value::String("Confirm".into()))].into(),
            ))
            .unwrap()],
        )
        .expect("modal renders");
        let ScreenNode::Button(btn) = &screen.root_children()[0] else {
            panic!("expected button child, got {:?}", screen.root_children());
        };
        let (effects, _) = evaluate_ui_callback_with_args(
            btn.on_click.as_ref().expect("button onClick"),
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("onClick callback executes");
        let payload = match effects.as_slice() {
            [UiEffect::CloseUi { value, .. }] => value.clone(),
            other => panic!("expected CloseUi(Reply), got {other:?}"),
        };

        // 2. Compile the story, run up to ui.open, then deliver the UiPayload via prepare_ui_response
        let program = crate::script::project::compile_story_program(&vfs, "startup.hks")
            .expect("story compiles");
        let mut story = StoryRuntime::new(program).expect("story initializes");
        let event = story.step().expect("story steps").expect("expected OpenUi");
        assert!(matches!(event, StoryRuntimeEvent::OpenUi { .. }), "got {event:?}");
        let request_id = crate::script::story::ScriptRequestId(1);
        story.bind_boundary_request(request_id).expect("bind boundary");

        assert!(
            story.prepare_ui_response(request_id, &payload),
            "Reply record alias payload must pass decode_ui_payload and ui_result_matches"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn modal_outcome_enum_and_allow_overlay_single_signature_contracts() {
        let root = std::env::temp_dir().join(format!(
            "hiraku-outcome-overlay-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("ui")).unwrap();
        std::fs::write(
            root.join("ui/hud.hks"),
            "global fn banner(label: String) -> UiNode { box { text(label) } }\n\
             global fn badge() -> UiNode { box { text(\"HUD\") } }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ui/settings.hks"),
            "@:context(modal: Modal<Unit, Unit>)\n\
             global fn main() -> UiNode { box { button { text(\"Close\") }.onClick { modal.closer.close(()) } } }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ui/rename.hks"),
            r#"
@:context(modal: Modal<String, Outcome<String>>)
global fn rename() -> UiNode {
    column {
        text(modal.props)
        button { text("Save") }.onClick { modal.closer.close(.commit("Bob")) }
        button { text("Cancel") }.onClick { modal.closer.close(.cancel) }
    }.allowOverlay(@hud.banner).allowOverlay(@hud.badge).allowOverlay(@settings.main)
}
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("startup.hks"),
            r#"
global var finalName = "Alice"
let result = ui.open(@root.ui.rename.rename, finalName)
when result {
    .commit(updated) -> { finalName = updated }
    .cancel -> {}
}
"#,
        )
        .unwrap();

        let vfs = crate::vfs::HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let textures = TextureCatalog::default();
        let terms = TermCatalog::default();
        let screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.rename::rename",
            UiContext::default(),
            &textures,
            &terms,
            &[crate::script::ui::UiPayload::plain(&Value::String("Alice".into())).unwrap()],
        )
        .expect("Outcome<String> modal with allowOverlay compiles and renders");
        assert_eq!(
            screen.allowed_overlays,
            vec![
                "ui.hud::banner".to_string(),
                "ui.hud::badge".to_string(),
                "ui.settings::main".to_string(),
            ]
        );
        let ScreenNode::Button(save_btn) = &screen.root_children()[1] else {
            panic!("expected Save button");
        };
        let (effects, _) = evaluate_ui_callback_with_args(
            save_btn.on_click.as_ref().unwrap(),
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("Save onClick executes");
        let payload = match effects.as_slice() {
            [UiEffect::CloseUi { value, .. }] => value.clone(),
            other => panic!("expected CloseUi(Outcome.commit), got {other:?}"),
        };

        let program = crate::script::project::compile_story_program(&vfs, "startup.hks")
            .expect("story with Outcome<String> modal compiles");
        let mut story = StoryRuntime::new(program).unwrap();
        assert!(matches!(
            story.step().unwrap(),
            Some(StoryRuntimeEvent::OpenUi { .. })
        ));
        let request_id = crate::script::story::ScriptRequestId(1);
        story.bind_boundary_request(request_id).unwrap();
        let decoded = story
            .decode_ui_payload(&payload)
            .expect("decode Outcome<String> payload");
        assert!(
            story.prepare_ui_response(request_id, &payload),
            "prepare_ui_response failed for decoded={decoded:?}"
        );
        assert_eq!(
            story
                .consume_response(request_id, &crate::script::story::ScriptResponse::UiResult(payload))
                .unwrap(),
            crate::script::story::ResponseDisposition::BoundaryResumed
        );
        assert!(matches!(
            story.step().unwrap(),
            Some(StoryRuntimeEvent::Completed(_))
        ));
        assert_eq!(
            story.export_global("startup.finalName").unwrap(),
            Some(Value::String("Bob".into()))
        );

        // String argument to `.allowOverlay("...")` is rejected at compile time.
        let bad_overlay = crate::authoring::check_ui_sources(vec![hiraku_script::ScriptSource {
            path: "ui/bad.hks".into(),
            namespace: None,
            source: r#"global fn bad() -> UiNode { box {}.allowOverlay("ui/hud.hks") }"#.into(),
        }]);
        assert!(
            !bad_overlay.is_empty(),
            "allowOverlay must reject String arguments at compile time"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn context_modal_propagates_to_nested_helpers_and_rejects_non_modal_slots() {
        let root = std::env::temp_dir().join(format!(
            "hiraku-context-modal-helper-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("ui")).unwrap();
        std::fs::write(
            root.join("ui/nested.hks"),
            r#"
@:context(modal: Modal<String, Bool>)
fn sub() -> UiNode {
    column {
        text(modal.props)
        button { text("Accept") }.onClick { modal.closer.close(true) }
    }
}

@:context(modal: Modal<String, Bool>)
global fn view() -> UiNode {
    box {
        sub()
    }
}
"#,
        )
        .unwrap();
        let vfs = crate::vfs::HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let textures = TextureCatalog::default();
        let terms = TermCatalog::default();

        // 1. Nested `@:context(modal: Modal<String, Bool>) fn sub()` works automatically inside
        //    `@:context(modal: Modal<String, Bool>) global fn view()` without explicit `withContext`.
        let screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.nested::view",
            UiContext::default(),
            &textures,
            &terms,
            &[crate::script::ui::UiPayload::plain(&Value::String("Proceed?".into())).unwrap()],
        )
        .expect("nested @:context(modal) helper compiles and renders without withContext");
        let ScreenNode::Column(col) = &screen.root_children()[0] else {
            panic!("expected column from sub(), got {:?}", screen.root_children());
        };
        let ScreenNode::Text(prompt) = &col.children[0] else {
            panic!("expected prompt text");
        };
        assert_eq!(prompt.text, "Proceed?");
        let ScreenNode::Button(btn) = &col.children[1] else {
            panic!("expected Accept button");
        };
        let (effects, _) = evaluate_ui_callback_with_args(
            btn.on_click.as_ref().expect("Accept onClick"),
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("nested helper closer callback executes");
        assert!(
            matches!(effects.as_slice(), [UiEffect::CloseUi { value, .. }] if value.test_value() == Value::Bool(true)),
            "expected CloseUi(true) from nested helper, got {effects:?}"
        );
        let _ = std::fs::remove_dir_all(&root);

        // 2. Passing a `@:context(Modal<...>)` view to `ui.mount` is rejected at compile time.
        let modal_src = "@:context(modal: Modal<Unit, Unit>) global fn view() -> UiNode { box { button { text(\"OK\") }.onClick { modal.closer.close(()) } } }";
        let bad_mount = compile_story_fixture(
            "main.hks",
            "ui.mount(@ui.modal.view, ())",
            &[("ui/modal.hks", modal_src)],
        )
        .expect_err("ui.mount must reject @:context(Modal<...>) views at compile time");
        assert!(!bad_mount.is_empty());

        // 3. Passing a `@:context(Modal<...>)` view to `roles.dialogue` is rejected at compile time.
        let bad_dialogue = compile_story_fixture(
            "main.hks",
            "ui.set(roles.dialogue, @ui.modal.view)",
            &[("ui/modal.hks", modal_src)],
        )
        .expect_err("roles.dialogue must reject @:context(Modal<...>) views at compile time");
        assert!(!bad_dialogue.is_empty());

        // 4. Passing a legacy explicit-param `fn view(modal: Modal<Unit, Unit>)` to `ui.open`
        //    or `roles.settings` is rejected now that Modal is a first-class context parameter.
        let legacy_src = "global fn view(modal: Modal<Unit, Unit>) -> UiNode { box { button { text(\"OK\") }.onClick { modal.closer.close(()) } } }";
        let bad_legacy_open = compile_story_fixture(
            "main.hks",
            "ui.open(@ui.legacy.view, ())",
            &[("ui/legacy.hks", legacy_src)],
        )
        .expect_err("ui.open must reject explicit-param Modal views now that context is required");
        assert!(!bad_legacy_open.is_empty());

        let bad_legacy_role = compile_story_fixture(
            "main.hks",
            "ui.set(roles.settings, @ui.legacy.view)",
            &[("ui/legacy.hks", legacy_src)],
        )
        .expect_err("roles.settings must reject explicit-param Modal views");
        assert!(!bad_legacy_role.is_empty());

        // 5. Passing a `@:context(Modal<Unit, Unit>)` view to `roles.settings` + `ui.openRole` succeeds!
        compile_story_fixture(
            "main.hks",
            "ui.set(roles.settings, @ui.modal.view)\nui.openRole(roles.settings, ())",
            &[("ui/modal.hks", modal_src)],
        )
        .expect("roles.settings + ui.openRole must accept @:context(Modal<Unit, Unit>) () -> UiNode");
    }
}
