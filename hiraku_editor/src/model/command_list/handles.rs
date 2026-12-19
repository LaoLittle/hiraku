use super::source_patch::LineIndex;
use super::types::{ScriptHandleBinding, story_fluent_schema};
use super::values::callee_name;
use hiraku_engine::authoring::FluentApiSchema;
use hiraku_script::ast::{Expr, ExprKind, Stmt, TypeExprKind};
use std::collections::BTreeMap;

pub(super) type HandleTypeEnv = BTreeMap<String, String>;

/// Collects all tracked handle variable bindings (`Actor`, `Stage`, `Countdown`, `MountedUi`,
/// `MovieOperation`, etc.) declared in `source` with their inferred type and 1-based line number.
pub fn collect_script_handles(source: &str) -> Vec<ScriptHandleBinding> {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return Vec::new();
    };
    let line_idx = LineIndex::new(source);
    let mut env = HandleTypeEnv::new();
    let mut out = Vec::new();
    collect_handles_in_stmts(&program.statements, &line_idx, &mut env, &mut out);
    out
}

/// Returns unique tracked handle variable names matching `type_name` (optionally restricted to
/// bindings declared before `before_line`) for populating Inspector `Handle` dropdowns.
pub fn script_handles_for_type(
    source: &str,
    type_name: &str,
    before_line: Option<usize>,
) -> Vec<String> {
    let mut out = Vec::new();
    for binding in collect_script_handles(source) {
        if binding.type_name == type_name
            && before_line.is_none_or(|limit| binding.line <= limit)
            && !out.contains(&binding.name)
        {
            out.push(binding.name);
        }
    }
    out
}

fn collect_handles_in_stmts(
    stmts: &[Stmt],
    line_idx: &LineIndex,
    env: &mut HandleTypeEnv,
    out: &mut Vec<ScriptHandleBinding>,
) {
    for stmt in stmts {
        match stmt {
            Stmt::Let {
                name,
                type_annotation,
                value,
                span,
                ..
            } => {
                if let Some(ty) =
                    record_handle_binding(name, type_annotation.as_ref(), Some(value), env)
                {
                    out.push(ScriptHandleBinding {
                        name: name.clone(),
                        type_name: ty,
                        line: line_idx.line_at(span.start),
                    });
                }
                if let ExprKind::Call {
                    trailing_block: Some(block),
                    ..
                } = &value.kind
                {
                    let mut sub = env.clone();
                    collect_handles_in_stmts(&block.statements, line_idx, &mut sub, out);
                }
            }
            Stmt::Global {
                name,
                type_annotation,
                value,
                span,
                ..
            } => {
                if let Some(ty) =
                    record_handle_binding(name, type_annotation.as_ref(), value.as_ref(), env)
                {
                    out.push(ScriptHandleBinding {
                        name: name.clone(),
                        type_name: ty,
                        line: line_idx.line_at(span.start),
                    });
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                let mut t_env = env.clone();
                collect_handles_in_stmts(&then_block.statements, line_idx, &mut t_env, out);
                if let Some(eb) = else_block {
                    let mut e_env = env.clone();
                    collect_handles_in_stmts(&eb.statements, line_idx, &mut e_env, out);
                }
            }
            Stmt::While { body, .. } => {
                let mut w_env = env.clone();
                collect_handles_in_stmts(&body.statements, line_idx, &mut w_env, out);
            }
            Stmt::Function {
                parameters,
                body,
                span,
                ..
            } => {
                let mut f_env = env.clone();
                for p in parameters {
                    if let Some(ty) = record_handle_binding(&p.name, p.ty.as_ref(), None, &mut f_env)
                    {
                        out.push(ScriptHandleBinding {
                            name: p.name.clone(),
                            type_name: ty,
                            line: line_idx.line_at(span.start),
                        });
                    }
                }
                collect_handles_in_stmts(&body.statements, line_idx, &mut f_env, out);
            }
            Stmt::Expr(expr) => {
                if let ExprKind::Call {
                    trailing_block: Some(block),
                    ..
                } = &expr.kind
                {
                    let mut sub = env.clone();
                    collect_handles_in_stmts(&block.statements, line_idx, &mut sub, out);
                }
            }
            _ => {}
        }
    }
}

fn is_known_handle_type(ty: &str, schema: &FluentApiSchema) -> bool {
    !matches!(
        ty,
        "" | "Unit" | "Never" | "Bool" | "Int" | "UInt" | "Float" | "Percent" | "Duration" | "String" | "TextTemplate" | "Any"
    ) && (schema.builder(ty).is_some()
        || matches!(
            ty,
            "Actor"
                | "Stage"
                | "Countdown"
                | "MountedUi"
                | "MovieOperation"
                | "MovieStopOperation"
                | "StageLoadOperation"
                | "UiUnmountOperation"
                | "PrinterHideOperation"
                | "PrinterRevealOperation"
        ))
}

pub(super) fn record_handle_binding(
    name: &str,
    type_annotation: Option<&hiraku_script::ast::TypeExpr>,
    value: Option<&Expr>,
    env: &mut HandleTypeEnv,
) -> Option<String> {
    let schema = story_fluent_schema();
    if let Some(ty_expr) = type_annotation
        && let TypeExprKind::Named(ty_name) = &ty_expr.kind
        && is_known_handle_type(ty_name, schema)
    {
        env.insert(name.to_string(), ty_name.clone());
        return Some(ty_name.clone());
    }
    if let Some(val) = value
        && let Some(inferred) = infer_expr_handle_type(val, env, schema)
    {
        env.insert(name.to_string(), inferred.clone());
        return Some(inferred);
    }
    None
}

/// Infers the runtime handle type produced by `expr` (after statement auto-commit) using
/// `FluentApiSchema` + already-tracked bindings in `env`.
fn infer_expr_handle_type(
    expr: &Expr,
    env: &HandleTypeEnv,
    schema: &FluentApiSchema,
) -> Option<String> {
    if let ExprKind::Ident(var) = &expr.kind {
        return env.get(var).cloned();
    }

    let mut rev_methods: Vec<String> = Vec::new();
    let mut cur = expr;
    let mut current_type: Option<String> = None;

    loop {
        let ExprKind::Call {
            callee,
            trailing_block,
            ..
        } = &cur.kind
        else {
            break;
        };
        if trailing_block.is_some() {
            return None;
        }
        let callee_str = callee_name(callee);
        if !callee_str.is_empty()
            && let Some(ctor) = schema.constructor(&callee_str)
            && !matches!(ctor.builder_type.as_str(), "Unit" | "Never")
        {
            current_type = Some(ctor.builder_type.clone());
            break;
        }
        if let ExprKind::Member { object, name } = &callee.kind {
            rev_methods.push(name.clone());
            cur = object;
        } else {
            return None;
        }
    }

    if current_type.is_none()
        && let ExprKind::Ident(var_name) = &cur.kind
        && let Some(ty) = env.get(var_name)
    {
        current_type = Some(ty.clone());
    }

    let mut ty = current_type?;
    for method_name in rev_methods.into_iter().rev() {
        let builder = schema.builder(&ty)?;
        let method = builder.methods.iter().find(|m| m.name == method_name)?;
        ty = method.return_type.clone();
    }

    // Builders with `is_statement_commit` (e.g. `CountdownBuilder -> Countdown`,
    // `UiMountBuilder -> MountedUi`, `MovieBuilder -> MovieOperation`,
    // `StageLoadBuilder -> StageLoadOperation`) auto-commit when bound in `let x = ...`.
    if let Some(builder) = schema.builder(&ty)
        && let Some(commit_method) = builder.methods.iter().find(|m| m.is_statement_commit)
        && !matches!(commit_method.return_type.as_str(), "Unit" | "Never")
    {
        ty = commit_method.return_type.clone();
    }

    is_known_handle_type(&ty, schema).then_some(ty)
}
