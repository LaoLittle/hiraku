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
    hiraku_script::parse_program(source)
        .is_ok_and(|program| hiraku_ui::has_ui_component_exports(&program))
}

/// Returns true if a `.hks` source contains only declarations (types, globals,
/// functions, extensions, static module bindings) with no top-level imperative
/// statements AND does not reference any story-only builtin or selector
/// (such as `char(...)`, `bg(...)`, `stage(...)`, `story.call(...)`).
///
/// Story-only declaration modules (e.g. `scripts/actors.hks` declaring
/// `global let hero = char("alpha")`) return `false` so UI compilation replaces
/// them with an empty module stub instead of failing on unknown story natives.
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
    let story_only = story_only_api();
    !program
        .statements
        .iter()
        .any(|stmt| stmt_uses_story_only(stmt, story_only))
}

struct StoryOnlyApi {
    idents: std::collections::BTreeSet<String>,
    selectors: std::collections::BTreeSet<(String, String)>,
}

fn story_only_api() -> &'static StoryOnlyApi {
    static API: std::sync::OnceLock<StoryOnlyApi> = std::sync::OnceLock::new();
    API.get_or_init(|| {
        let collect_source_exports = |source: &str, out: &mut std::collections::BTreeSet<String>| {
            if let Ok(program) = hiraku_script::parse_program(source) {
                for stmt in &program.statements {
                    match stmt {
                        Stmt::Function { exported: true, name, .. }
                        | Stmt::Struct { exported: true, name, .. }
                        | Stmt::Enum { exported: true, name, .. }
                        | Stmt::TypeAlias { exported: true, name, .. }
                        | Stmt::Global { name, .. } => {
                            out.insert(name.clone());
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
        collect_source_exports(&crate::script::stdlib::dialogue_source().source, &mut story_idents);
        collect_source_exports(
            &crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Story).source,
            &mut story_idents,
        );

        let mut ui_idents = std::collections::BTreeSet::new();
        let mut ui_selectors = std::collections::BTreeSet::new();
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
        collect_source_exports(&ui_std.source, &mut ui_idents);
        collect_source_exports(
            &crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui).source,
            &mut ui_idents,
        );

        StoryOnlyApi {
            idents: story_idents.difference(&ui_idents).cloned().collect(),
            selectors: story_selectors.difference(&ui_selectors).cloned().collect(),
        }
    })
}

fn block_uses_story_only(block: &hiraku_script::Block, api: &StoryOnlyApi) -> bool {
    block
        .statements
        .iter()
        .any(|stmt| stmt_uses_story_only(stmt, api))
}

fn stmt_uses_story_only(stmt: &Stmt, api: &StoryOnlyApi) -> bool {
    match stmt {
        Stmt::Function { body, .. } => block_uses_story_only(body, api),
        Stmt::Global { value, .. } => value
            .as_ref()
            .is_some_and(|expr| expr_uses_story_only(expr, api)),
        Stmt::Let { value, .. }
        | Stmt::LetDestructure { value, .. }
        | Stmt::Expr(value) => expr_uses_story_only(value, api),
        Stmt::Assign { target, value, .. } => {
            expr_uses_story_only(target, api) || expr_uses_story_only(value, api)
        }
        Stmt::Return { value, .. } => value
            .as_ref()
            .is_some_and(|expr| expr_uses_story_only(expr, api)),
        Stmt::If {
            condition,
            then_block,
            else_block,
            ..
        } => {
            expr_uses_story_only(condition, api)
                || block_uses_story_only(then_block, api)
                || else_block
                    .as_ref()
                    .is_some_and(|block| block_uses_story_only(block, api))
        }
        Stmt::While {
            condition, body, ..
        } => expr_uses_story_only(condition, api) || block_uses_story_only(body, api),
        Stmt::Extend { methods, .. } => methods
            .iter()
            .any(|method| stmt_uses_story_only(method, api)),
        Stmt::Property {
            getter, setter, ..
        } => {
            block_uses_story_only(getter, api)
                || setter
                    .as_ref()
                    .is_some_and(|(_, body)| block_uses_story_only(body, api))
        }
        Stmt::Struct { .. }
        | Stmt::Enum { .. }
        | Stmt::TypeAlias { .. }
        | Stmt::Protocol { .. }
        | Stmt::Import { .. } => false,
    }
}

fn expr_uses_story_only(expr: &hiraku_script::Expr, api: &StoryOnlyApi) -> bool {
    use hiraku_script::ExprKind;
    match &expr.kind {
        ExprKind::Ident(name) => api.idents.contains(name),
        ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
            if let ExprKind::Ident(owner) = &object.kind
                && api.selectors.contains(&(owner.clone(), name.clone()))
            {
                return true;
            }
            expr_uses_story_only(object, api)
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            expr_uses_story_only(callee, api)
                || arguments
                    .iter()
                    .any(|arg| expr_uses_story_only(&arg.value, api))
                || trailing_block
                    .as_ref()
                    .is_some_and(|block| block_uses_story_only(block, api))
        }
        ExprKind::UnaryMinus(inner)
        | ExprKind::Not(inner)
        | ExprKind::NonNull(inner)
        | ExprKind::Cast { value: inner, .. } => expr_uses_story_only(inner, api),
        ExprKind::Elvis { value, fallback } => {
            expr_uses_story_only(value, api) || expr_uses_story_only(fallback, api)
        }
        ExprKind::Binary { left, right, .. } => {
            expr_uses_story_only(left, api) || expr_uses_story_only(right, api)
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            items.iter().any(|item| expr_uses_story_only(item, api))
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => fields
            .iter()
            .any(|field| expr_uses_story_only(&field.value, api)),
        ExprKind::When { value, arms } => {
            expr_uses_story_only(value, api)
                || arms
                    .iter()
                    .any(|arm| block_uses_story_only(&arm.body, api))
        }
        ExprKind::Lambda { body, .. } | ExprKind::Block(body) => {
            block_uses_story_only(body, api)
        }
        ExprKind::ModuleRef { .. }
        | ExprKind::ModuleValue(_)
        | ExprKind::Unit
        | ExprKind::Null
        | ExprKind::Ellipsis
        | ExprKind::Symbol(_)
        | ExprKind::Bool(_)
        | ExprKind::Integer(_)
        | ExprKind::Duration(_)
        | ExprKind::Number { .. }
        | ExprKind::String { .. } => false,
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

/// Build a lightweight Story-side declaration stub for a UI component module.
///
/// Preserves top-level static module bindings (`let m = @...`, `let .{ ... } = @...`),
/// exported `struct` / `enum` / `type` declarations, and exported `-> UiNode`
/// function signatures (with `{ unreachable() }` bodies) so story code can pass
/// `@ui.title.title` to `ui.open` / `ui.set` / `ui.mount` with full static type
/// inference and zero UI widget compilation in the story domain.
pub(crate) fn story_stub_for_ui_module(source: &ScriptSource) -> ScriptSource {
    let Ok(program) = hiraku_script::parse_program(&source.source) else {
        return ScriptSource {
            path: source.path.clone(),
            namespace: source.namespace.clone(),
            source: String::new(),
        };
    };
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
            Stmt::LetDestructure { span, .. } => {
                if let Some(slice) = source.source.get(span.start..span.end) {
                    out.push_str(slice);
                    out.push('\n');
                }
            }
            Stmt::Let {
                mutable: false,
                type_annotation: None,
                value,
                span,
                ..
            } if is_at_module_expr(value) => {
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
                let role = extract_literal_role(arguments[0].value, program, manifest);
                let comp_ty = program.types.get(arguments[1].value.ty);
                if let (Some(role), Some(ScriptType::Callable { parameters, .. })) = (role, comp_ty)
                {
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
        HirExprKind::When { value, arms, .. } => {
            check_expr(value, program, manifest, set_id, with_role_id, errors);
            for arm in *arms {
                check_block(arm.body, program, manifest, set_id, with_role_id, errors);
            }
        }
        _ => {}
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
}
