//! Decoupled function-reference UI stubs, canonical component ref resolution,
//! and role signature validation.
use super::capabilities::ui_roles::UiRole;
use hiraku_script::{
    BuiltinManifest, CompileError, HirArena, HirBlock, HirExpr, HirExprKind, HirProgram,
    HirStmtKind, LinkedProgram, ScriptSource, ScriptType, Stmt, Value, hir::HirPass,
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
            receiver,
            parameters,
            result,
        } => {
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
        | ScriptType::Percent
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
        if let Some(overloads) = manifest.overloads(id) {
            for sig in overloads {
                visit_signature(sig);
            }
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
        for name in story.globals().keys() {
            story_idents.insert(name.clone());
        }
        collect_manifest_types(&story, &mut story_types);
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
        for name in ui.globals().keys() {
            ui_idents.insert(name.clone());
        }
        collect_manifest_types(&ui, &mut ui_types);
        collect_source_exports(&ui_std.source, &mut ui_idents, &mut ui_types);
        collect_source_exports(
            &crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui).source,
            &mut ui_idents,
            &mut ui_types,
        );

        DomainExclusiveApis {
            story_only: DomainApi {
                idents: story_idents.difference(&ui_idents).cloned().collect(),
                selectors: story_selectors.difference(&ui_selectors).cloned().collect(),
                types: story_types.difference(&ui_types).cloned().collect(),
            },
            ui_only: DomainApi {
                idents: ui_idents.difference(&story_idents).cloned().collect(),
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
            receiver,
            parameters,
            result,
        } => {
            receiver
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
                || parameters.iter().any(|param| {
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
            for param in parameters {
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
        ExprKind::When { value, arms } => {
            expr_uses_domain_api(value, api, locals)
                || arms.iter().any(|arm| {
                    let mut arm_locals = locals.clone();
                    for binding in &arm.bindings {
                        arm_locals.insert(binding.clone());
                    }
                    block_uses_domain_api(&arm.body, api, &arm_locals)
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
            receiver,
            parameters,
            result,
        } => {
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
                parameters,
                ..
            } if hiraku_ui::is_ui_node_type(ret) => {
                collect_type_expr_roots(ret, &mut needed_names);
                for param in parameters {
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
                body,
                span,
                ..
            } if hiraku_ui::is_ui_node_type(ret) => {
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

/// HIR pass enforcing role-specific UI function signatures on `ui.set` and `ui.withRole`:
/// - `.loading` requires `Fn(Float) -> UiNode`
/// - `.dialogue` and `.choice` require `Fn() -> UiNode`
#[derive(Default)]
pub(crate) struct UiRoleSignaturePass;

impl HirPass for UiRoleSignaturePass {
    fn run<'hir>(
        &mut self,
        _arena: &'hir HirArena,
        program: &mut HirProgram<'hir>,
        manifest: &BuiltinManifest,
    ) -> Result<(), Vec<CompileError>> {
        let set_id = manifest
            .resolve_selector("ui", "set")
            .or_else(|| manifest.resolve("ui.set"));
        let with_role_id = manifest
            .resolve_selector("ui", "withRole")
            .or_else(|| manifest.resolve("ui.withRole"));
        if set_id.is_none() && with_role_id.is_none() {
            return Ok(());
        }
        let mut errors = Vec::new();
        check_block(
            &program.entry,
            program,
            manifest,
            set_id,
            with_role_id,
            &mut errors,
        );
        for func in program.functions {
            check_block(
                func.body,
                program,
                manifest,
                set_id,
                with_role_id,
                &mut errors,
            );
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn check_block(
    block: &HirBlock<'_>,
    program: &HirProgram<'_>,
    manifest: &BuiltinManifest,
    set_id: Option<hiraku_script::BuiltinId>,
    with_role_id: Option<hiraku_script::BuiltinId>,
    errors: &mut Vec<CompileError>,
) {
    for stmt in block.statements {
        match &stmt.kind {
            HirStmtKind::Let { value, .. }
            | HirStmtKind::Global {
                value: Some(value), ..
            }
            | HirStmtKind::Expr(value)
            | HirStmtKind::Return(Some(value)) => {
                check_expr(value, program, manifest, set_id, with_role_id, errors);
            }
            HirStmtKind::Assign { value, .. } => {
                check_expr(value, program, manifest, set_id, with_role_id, errors);
            }
            HirStmtKind::If {
                condition,
                then_block,
                else_block,
            } => {
                check_expr(condition, program, manifest, set_id, with_role_id, errors);
                check_block(then_block, program, manifest, set_id, with_role_id, errors);
                if let Some(else_block) = else_block {
                    check_block(else_block, program, manifest, set_id, with_role_id, errors);
                }
            }
            HirStmtKind::While { condition, body } => {
                check_expr(condition, program, manifest, set_id, with_role_id, errors);
                check_block(body, program, manifest, set_id, with_role_id, errors);
            }
            _ => {}
        }
    }
}

fn check_expr(
    expr: &HirExpr<'_>,
    program: &HirProgram<'_>,
    manifest: &BuiltinManifest,
    set_id: Option<hiraku_script::BuiltinId>,
    with_role_id: Option<hiraku_script::BuiltinId>,
    errors: &mut Vec<CompileError>,
) {
    match &expr.kind {
        HirExprKind::Call {
            callee,
            arguments,
            function,
            ..
        } => {
            check_expr(callee, program, manifest, set_id, with_role_id, errors);
            for arg in *arguments {
                check_expr(arg.value, program, manifest, set_id, with_role_id, errors);
            }
            if let hiraku_script::ResolvedFunction::Builtin(id) = function
                && (Some(*id) == set_id || Some(*id) == with_role_id)
                && arguments.len() >= 2
            {
                let Some(ScriptType::Callable { parameters, .. }) = program.types.get(arguments[1].value.ty) else {
                    return;
                };
                let mut roles = std::collections::BTreeSet::new();
                collect_literal_roles(arguments[0].value, program, manifest, &mut roles);
                for role in roles {
                    match role {
                        UiRole::Loading => {
                            if parameters.as_slice() != [ScriptType::Float] {
                                errors.push(CompileError {
                                    message: "UI role `.loading` requires a component of type `Fn(Float) -> UiNode`".into(),
                                    span: Some(arguments[1].span),
                                });
                            }
                        }
                        UiRole::Dialogue | UiRole::Choice => {
                            if !parameters.is_empty() {
                                errors.push(CompileError {
                                    message: format!(
                                        "UI role `.{}` requires a zero-argument component `Fn() -> UiNode`",
                                        role.as_key()
                                    ),
                                    span: Some(arguments[1].span),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        HirExprKind::Block(block) | HirExprKind::Lambda { body: block, .. } => {
            check_block(block, program, manifest, set_id, with_role_id, errors);
        }
        HirExprKind::Member { object, .. }
        | HirExprKind::UnaryMinus(object)
        | HirExprKind::NonNull(object)
        | HirExprKind::OptionalSome(object)
        | HirExprKind::GuardNever(object)
        | HirExprKind::Intrinsic {
            argument: object, ..
        }
        | HirExprKind::Cast { value: object, .. } => {
            check_expr(object, program, manifest, set_id, with_role_id, errors);
        }
        HirExprKind::AutoOp {
            value: Some(object),
            ..
        } => {
            check_expr(object, program, manifest, set_id, with_role_id, errors);
        }
        HirExprKind::Binary { left, right, .. } => {
            check_expr(left, program, manifest, set_id, with_role_id, errors);
            check_expr(right, program, manifest, set_id, with_role_id, errors);
        }
        HirExprKind::Tuple(items) | HirExprKind::List(items) | HirExprKind::JoinStrings(items) => {
            for item in *items {
                check_expr(item, program, manifest, set_id, with_role_id, errors);
            }
        }
        HirExprKind::TextTemplate { captures, .. } => {
            for (_, value) in *captures {
                check_expr(value, program, manifest, set_id, with_role_id, errors);
            }
        }
        HirExprKind::Map { fields, .. } => {
            for (_, value) in *fields {
                check_expr(value, program, manifest, set_id, with_role_id, errors);
            }
        }
        HirExprKind::Variant { values, .. } => {
            for value in *values {
                check_expr(value, program, manifest, set_id, with_role_id, errors);
            }
        }
        HirExprKind::If { condition, then_block, else_block } => {
            check_expr(condition, program, manifest, set_id, with_role_id, errors);
            check_block(then_block, program, manifest, set_id, with_role_id, errors);
            check_block(else_block, program, manifest, set_id, with_role_id, errors);
        }
        HirExprKind::When { value, arms, .. } => {
            check_expr(value, program, manifest, set_id, with_role_id, errors);
            for arm in *arms {
                check_block(arm.body, program, manifest, set_id, with_role_id, errors);
            }
        }
        _ => {}
    }
}

fn collect_literal_roles(
    expr: &HirExpr<'_>,
    program: &HirProgram<'_>,
    manifest: &BuiltinManifest,
    roles: &mut std::collections::BTreeSet<UiRole>,
) {
    if let HirExprKind::If { then_block, else_block, .. } = expr.kind {
        for value in [then_block, else_block].into_iter().filter_map(HirBlock::tail_expression) {
            collect_literal_roles(value, program, manifest, roles);
        }
    } else if let Some(role) = extract_literal_role(expr, program, manifest) {
        roles.insert(role);
    }
}

fn extract_literal_role(
    expr: &HirExpr<'_>,
    program: &HirProgram<'_>,
    manifest: &BuiltinManifest,
) -> Option<UiRole> {
    match &expr.kind {
        HirExprKind::Variant { variant, .. } | HirExprKind::Symbol(variant) => {
            let name = program.symbols.resolve(*variant)?;
            UiRole::from_key(name)
        }
        HirExprKind::Call {
            callee,
            function: hiraku_script::ResolvedFunction::Builtin(id),
            ..
        } => {
            if let HirExprKind::Symbol(sym) = &callee.kind
                && let Some(name) = program.symbols.resolve(*sym)
                && let Some(role) = UiRole::from_key(name)
            {
                return Some(role);
            }
            let (full, _) = manifest.names().find(|(_, bid)| bid == id)?;
            let key = full
                .rsplit_once('.')
                .map_or(full, |(_, tail)| tail)
                .trim_start_matches("get#");
            UiRole::from_key(key)
        }
        HirExprKind::Builtin(id) => {
            let (full, _) = manifest.names().find(|(_, bid)| bid == id)?;
            let key = full
                .rsplit_once('.')
                .map_or(full, |(_, tail)| tail)
                .trim_start_matches("get#");
            UiRole::from_key(key)
        }
        _ => None,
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
            global fn title(close: Fn(String) -> Unit) -> UiNode {
                canvas {
                    button { text("Start") }.onClick { close("new_game") }
                }
            }
        "#;
        let confirm_ui = r#"
            global fn confirm(msg: String, close: Fn(Bool) -> Unit) -> UiNode {
                canvas {
                    text(msg)
                    button { text("Yes") }.onClick { close(true) }
                    button { text("No") }.onClick { close(false) }
                }
            }
        "#;
        let dialogue_ui = r#"
            global fn dialogue() -> UiNode {
                canvas { text(dialogue.text) }
            }
        "#;
        let loading_ui = r#"
            global fn loading(fraction: Float) -> UiNode {
                canvas { text("${fraction}") }
            }
        "#;
        let program = compile_story_fixture(
            "scripts/ch01/adv01.hks",
            r#"
                ui.set(.dialogue, @root.ui.dialogue.dialogue)
                ui.set(.loading, @root.ui.loading.loading)
                let choice_str: String = ui.open(@root.ui.title.title)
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
    fn ui_role_signature_pass_rejects_mismatched_loading_and_dialogue_signatures() {
        let bad_loading = compile_story_fixture(
            "main.hks",
            "ui.set(.loading, @ui.loading.loading)",
            &[("ui/loading.hks", "global fn loading() -> UiNode { canvas {} }")],
        )
        .expect_err("loading role must require Fn(Float) -> UiNode");
        assert!(bad_loading.contains("Float"), "{bad_loading}");

        let conditional = compile_story_fixture(
            "main.hks",
            "ui.set(if true { .dialogue } else { .loading }, @ui.loading.loading)",
            &[("ui/loading.hks", "global fn loading() -> UiNode { canvas {} }")],
        )
        .expect_err("both possible roles must accept the component");
        assert!(conditional.contains("Float"), "{conditional}");

        let bad_dialogue = compile_story_fixture(
            "main.hks",
            "ui.set(.dialogue, @ui.dialogue.dialogue)",
            &[("ui/dialogue.hks", "global fn dialogue(fraction: Float) -> UiNode { canvas {} }")],
        )
        .expect_err("dialogue role must require Fn() -> UiNode");
        assert!(bad_dialogue.contains("Fn() -> UiNode"), "{bad_dialogue}");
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
                global fn counter(close: Fn(Int?) -> Unit) -> UiNode {
                    let count: Int = ui.state("count", 0)
                    canvas {
                        text("Count: ${count}")
                        button { text("+1") }.onClick { ui.setState("count", count + 1) }
                        button { text("Done") }.onClick { close(count) }
                    }.dismissible()
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/unit_modal.hks"),
            r#"
                global fn notice(close: Fn() -> Unit) -> UiNode {
                    canvas {
                        button { text("OK") }.onClick { close() }
                    }
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/required_modal.hks"),
            r#"
                global fn pick(close: Fn(String) -> Unit) -> UiNode {
                    canvas {
                        button { text("Pick") }.onClick { close("a") }
                    }
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/impure.hks"),
            r#"
                global fn bad(close: Fn() -> Unit) -> UiNode {
                    ui.setState("x", 1)
                    canvas { button { text("OK") }.onClick { close() } }
                }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("ui/unused_close.hks"),
            r#"
                global fn stuck(close: Fn(String) -> Unit) -> UiNode {
                    canvas { text("No way out") }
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
        let ScreenNode::Text(label) = &screen.children[0] else { panic!("text") };
        assert_eq!(label.text, "Count: 0");
        // Click +1 -> updates __ui_state.count -> re-render reflects "Count: 1"
        let ScreenNode::Button(inc_btn) = &screen.children[1] else { panic!("+1 button") };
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
        let ScreenNode::Text(label2) = &rerendered.children[0] else { panic!("text2") };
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
            matches!(back_effects.as_slice(), [UiEffect::CloseUi { value }] if value.test_value() == Value::Optional(None) || value.test_value() == Value::Null),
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
            r#"global fn caption() -> String { '${if true { let s: Stage? = null; "a" } else { "b" }}' }"#,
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
global fn ask(args: .{ label: String }, close: Fn(Reply) -> Unit) -> UiNode {
    canvas {
        button { text(args.label) }.onClick { close(Reply.{ selection: "yes", spent: 1.5 }) }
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
        let ScreenNode::Button(btn) = &screen.children[0] else {
            panic!("expected button child, got {:?}", screen.children);
        };
        let (effects, _) = evaluate_ui_callback_with_args(
            btn.on_click.as_ref().expect("button onClick"),
            &BTreeMap::new(),
            &crate::ui::UiModels::default(),
            Vec::new(),
        )
        .expect("onClick callback executes");
        let payload = match effects.as_slice() {
            [UiEffect::CloseUi { value }] => value.clone(),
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
}
