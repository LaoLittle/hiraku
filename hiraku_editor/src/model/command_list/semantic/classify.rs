//! AST → semantic statement classification.

use std::collections::BTreeMap;
use std::ops::Range;

use hiraku_script::ast::{Argument, Expr, ExprKind, ModuleAnchor, Stmt};

use super::operations::{
    AudioActionCommand, BoundInvocation, CallArg, CatalogOperation, CompletionMode, DynamicCall,
    FluentCommand, FluentModifier, FluentRoot, InvocationSpans, Operation, PrinterCommand,
    ProfileCommand, ProjectFnCall, ResultBinding, SaveSlotCommand, SceneActionCommand,
    StoryCommand, SuspendPolicy, SystemCommand, UiCommand,
};
use super::values::{
    TypeSelection, ValueExpr, parse_value, profile_kind_from_hks, slice, type_args_range,
};
use crate::model::authoring::{
    AuthoringIndex, EngineCatalog, ExecutionContract, ResultContract, ScriptDomain, TypeRef,
    engine_catalog,
};

/// Everything needed to resolve callees in one script.
#[derive(Clone, Copy)]
pub struct SemanticContext<'a> {
    pub domain: ScriptDomain,
    pub active_script: &'a str,
    pub catalog: &'a EngineCatalog,
    pub index: Option<&'a AuthoringIndex>,
}

impl<'a> SemanticContext<'a> {
    pub fn story(active_script: &'a str, index: Option<&'a AuthoringIndex>) -> Self {
        Self {
            domain: ScriptDomain::Story,
            active_script,
            catalog: engine_catalog(),
            index,
        }
    }

    pub fn ui(active_script: &'a str, index: Option<&'a AuthoringIndex>) -> Self {
        Self {
            domain: ScriptDomain::Ui,
            ..Self::story(active_script, index)
        }
    }

    /// Domain inferred from the script source (UI if it exports `-> UiNode` components).
    pub fn for_source(
        active_script: &'a str,
        source: &str,
        index: Option<&'a AuthoringIndex>,
    ) -> Self {
        let domain = hiraku_engine::authoring::script_domain_for_source(active_script, source)
            .unwrap_or(ScriptDomain::Story);
        Self {
            domain,
            ..Self::story(active_script, index)
        }
    }
}

/// `let` / `var` / `global let` / `global var` whose initializer is a value, not an invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableCommand {
    pub binding: ResultBinding,
    /// `None` only for an uninitialized `global var x: Int`.
    pub value: Option<ValueExpr>,
    pub spans: Option<VariableSpans>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableSpans {
    pub statement: Range<usize>,
    pub name: Range<usize>,
    pub annotation: Option<Range<usize>>,
    pub value: Option<Range<usize>>,
}

impl VariableCommand {
    pub fn to_hks(&self) -> String {
        match &self.value {
            Some(value) => format!("{}{}", self.binding.to_hks_prefix(), value.to_hks()),
            None => {
                let prefix = self.binding.to_hks_prefix();
                prefix.trim_end_matches(" = ").to_string()
            }
        }
    }
}

/// `target = value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssignmentCommand {
    pub target: String,
    pub value: ValueExpr,
    pub spans: Option<AssignmentSpans>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssignmentSpans {
    pub statement: Range<usize>,
    pub target: Range<usize>,
    pub value: Range<usize>,
}

impl AssignmentCommand {
    pub fn to_hks(&self) -> String {
        format!("{} = {}", self.target, self.value.to_hks())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SemanticStatement {
    Invoke(BoundInvocation),
    Variable(VariableCommand),
    Assign(AssignmentCommand),
}

impl SemanticStatement {
    pub fn to_hks(&self) -> String {
        match self {
            Self::Invoke(i) => i.to_hks(),
            Self::Variable(v) => v.to_hks(),
            Self::Assign(a) => a.to_hks(),
        }
    }

    pub fn statement_span(&self) -> Option<Range<usize>> {
        match self {
            Self::Invoke(i) => i.spans.as_ref().map(|s| s.statement.clone()),
            Self::Variable(v) => v.spans.as_ref().map(|s| s.statement.clone()),
            Self::Assign(a) => a.spans.as_ref().map(|s| s.statement.clone()),
        }
    }
}

/// Dotted callee spelling: `profile.write`, `common.fadeOut`, `@common.fadeOut`, `@root.a.b`.
pub fn call_path(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { object, name } => Some(format!("{}.{name}", call_path(object)?)),
        ExprKind::ModuleRef { anchor, name } => Some(match anchor {
            ModuleAnchor::Local => format!("@{}", name.as_deref()?),
            ModuleAnchor::Root => match name {
                Some(n) => format!("@root.{n}"),
                None => "@root".into(),
            },
            ModuleAnchor::Super => match name {
                Some(n) => format!("@super.{n}"),
                None => "@super".into(),
            },
        }),
        _ => None,
    }
}

/// Tracked handle variables (`let hero = char("Hero")`) and their builder or handle types.
pub type HandleTypes = BTreeMap<String, String>;

struct CallParts<'e> {
    callee: &'e Expr,
    type_arguments: Vec<String>,
    arguments: &'e [Argument],
}

fn call_parts<'e>(source: &str, expr: &'e Expr) -> Option<CallParts<'e>> {
    match &expr.kind {
        ExprKind::Call {
            callee,
            type_arguments,
            arguments,
            trailing_block: None,
        } => Some(CallParts {
            callee,
            type_arguments: type_arguments
                .iter()
                .map(|t| t.span.str_slice(source).trim().to_string())
                .collect(),
            arguments,
        }),
        _ => None,
    }
}

fn call_args(source: &str, args: &[Argument], ctx: &SemanticContext<'_>) -> Vec<CallArg> {
    args.iter()
        .map(|a| CallArg {
            label: a.label.clone(),
            value: parse_value(source, &a.value, Some(ctx)),
        })
        .collect()
}

fn unit_contract() -> ExecutionContract {
    ExecutionContract {
        result: ResultContract::Unit,
        requires_trailing_block: false,
    }
}

fn domain_operation(callee: &str, type_arguments: &[String], values: Vec<ValueExpr>) -> Option<Operation> {
    use Operation as O;
    let mut it = values.into_iter();
    let mut next = || it.next();
    let ty = match type_arguments {
        [] => TypeSelection::Inferred,
        [t] => TypeSelection::Explicit(profile_kind_from_hks(t)),
        _ => return None,
    };
    if !type_arguments.is_empty() && callee != "profile.write" {
        return None;
    }
    let op = match callee {
        "profile.write" => O::Profile(ProfileCommand::Write {
            key: next()?,
            value: next()?,
            ty,
        }),
        "storage.save" => O::SaveSlot(SaveSlotCommand::Save { slot: next()? }),
        "storage.load" => O::SaveSlot(SaveSlotCommand::Load { slot: next()? }),
        "storage.delete" => O::SaveSlot(SaveSlotCommand::Delete { slot: next()? }),
        "storage.setSuspendSlot" => O::SaveSlot(SaveSlotCommand::Suspend(match next() {
            None => SuspendPolicy::Omitted,
            Some(v) if v.is_null() => SuspendPolicy::Disabled,
            Some(v) => SuspendPolicy::Slot(v),
        })),
        "storage.saveTitled" => O::SaveSlot(SaveSlotCommand::SaveTitled {
            slot: next()?,
            title: next()?,
        }),
        "storage.setComment" => O::SaveSlot(SaveSlotCommand::SetComment {
            slot: next()?,
            comment: next()?,
        }),
        "storage.copy" => O::SaveSlot(SaveSlotCommand::Copy {
            from: next()?,
            to: next()?,
        }),
        "storage.move" => O::SaveSlot(SaveSlotCommand::Move {
            from: next()?,
            to: next()?,
        }),
        "ui.set" => O::Ui(UiCommand::SetRole {
            role: next()?,
            screen: next()?,
        }),
        "ui.openRole" => O::Ui(UiCommand::OpenRole {
            role: next()?,
            props: next().unwrap_or_else(ValueExpr::unit),
        }),
        "ui.open" => {
            let target = next()?;
            let props = next().unwrap_or_else(ValueExpr::unit);
            // Upgrade obsolete `ui.open(.history)` / `ui.open(roles.history, ())` role targets to
            // `UiCommand::OpenRole` so re-rendering NEVER emits invalid 1-arg or role-targeted `ui.open`.
            match target {
                ValueExpr::Literal(super::values::LiteralValue::EnumSymbol(role)) => {
                    O::Ui(UiCommand::OpenRole {
                        role: ValueExpr::RawExpr(format!("roles.{role}")),
                        props,
                    })
                }
                ValueExpr::RawExpr(raw) if raw.trim().starts_with("roles.") => {
                    O::Ui(UiCommand::OpenRole {
                        role: ValueExpr::RawExpr(raw),
                        props,
                    })
                }
                other => O::Ui(UiCommand::Open {
                    target: other,
                    props,
                }),
            }
        }
        "printer.show" => O::Printer(PrinterCommand::Show),
        "printer.clear" => O::Printer(PrinterCommand::Clear),
        "printer.keep" => O::Printer(PrinterCommand::Keep),
        "printer.speed" => O::Printer(PrinterCommand::Speed(next()?)),
        "story.goto" => O::Story(StoryCommand::Goto {
            target: next()?,
            options: next(),
        }),
        "story.call" => O::Story(StoryCommand::Call {
            target: next()?,
            options: next(),
        }),
        "story.sceneTitles" => O::Story(StoryCommand::SceneTitles(next()?)),
        "story.input" => O::Story(StoryCommand::Input(next()?)),
        "story.markScene" => O::Story(StoryCommand::MarkScene),
        "story.markOrigin" => O::Story(StoryCommand::MarkOrigin),
        "audio.stopVoice" => O::AudioAction(AudioActionCommand::StopVoice),
        "audio.pauseVoice" => O::AudioAction(AudioActionCommand::PauseVoice),
        "audio.resumeVoice" => O::AudioAction(AudioActionCommand::ResumeVoice),
        "playback.playGuide" => O::AudioAction(AudioActionCommand::PlayGuide(next()?)),
        "scene.startShake" => O::SceneAction(SceneActionCommand::StartShake {
            x: next()?,
            y: next()?,
            interval: next()?,
        }),
        "scene.stopShake" => O::SceneAction(SceneActionCommand::StopShake),
        "adjustSetting" => O::System(SystemCommand::AdjustSetting {
            name: next()?,
            delta: next()?,
        }),
        "exit" => O::System(SystemCommand::Exit),
        "log" => O::System(SystemCommand::Log(next()?)),
        "randomInt" => O::System(SystemCommand::RandomInt {
            min: next()?,
            max: next()?,
        }),
        "display.screenEffects" => O::System(SystemCommand::ScreenEffects),
        _ => return None,
    };
    // Every argument must be consumed, otherwise fall back to the lossless catalog form.
    next().is_none().then_some(op)
}

/// A classified operation plus its contract and root-call argument spans.
pub struct ClassifiedCall {
    pub operation: Operation,
    pub execution: ExecutionContract,
    pub arg_spans: Vec<Range<usize>>,
}

fn arg_spans(args: &[Argument]) -> Vec<Range<usize>> {
    args.iter().map(|a| a.span.start..a.span.end).collect()
}

/// Walks `root(...).m1(...).m2(...)` and returns the root call and the modifiers in order.
fn unwind_chain<'e>(source: &str, expr: &'e Expr) -> (&'e Expr, Vec<(String, CallParts<'e>)>) {
    let mut modifiers = Vec::new();
    let mut current = expr;
    while let Some(parts) = call_parts(source, current)
        && let ExprKind::Member { object, name } = &parts.callee.kind
        && matches!(object.kind, ExprKind::Call { .. })
    {
        let object: &Expr = object;
        modifiers.push((name.clone(), parts));
        current = object;
    }
    modifiers.reverse();
    (current, modifiers)
}

fn classify_fluent(
    ctx: &SemanticContext<'_>,
    source: &str,
    expr: &Expr,
    handles: &HandleTypes,
) -> Option<ClassifiedCall> {
    let (root, chain) = unwind_chain(source, expr);
    let root_parts = call_parts(source, root)?;
    let root_path = call_path(root_parts.callee)?;
    let mut modifiers: Vec<FluentModifier> = chain
        .iter()
        .map(|(name, parts)| FluentModifier {
            name: name.clone(),
            args: call_args(source, parts.arguments, ctx),
        })
        .collect();
    let root_args = call_args(source, root_parts.arguments, ctx);
    let spans = arg_spans(root_parts.arguments);
    if ctx.domain == ScriptDomain::Story
        && let Some(ctor) = ctx.catalog.constructor_by_callee(&root_path)
    {
        let names: Vec<&str> = modifiers.iter().map(|m| m.name.as_str()).collect();
        let execution = ctx.catalog.evaluate_chain_contract(&root_path, &names)?;
        return Some(ClassifiedCall {
            operation: Operation::Fluent(FluentCommand {
                root: FluentRoot::Constructor {
                    callee: root_path,
                    args: root_args,
                },
                builder_type: ctor.builder_type.clone(),
                modifiers,
            }),
            execution,
            arg_spans: spans,
        });
    }
    // `hero.pose(...).show()`: a tracked handle receiver.
    let (handle, first) = root_path.split_once('.')?;
    let builder_type = handles.get(handle)?.clone();
    if first.contains('.') {
        return None;
    }
    modifiers.insert(
        0,
        FluentModifier {
            name: first.to_string(),
            args: root_args,
        },
    );
    let names: Vec<&str> = modifiers.iter().map(|m| m.name.as_str()).collect();
    let execution = ctx.catalog.evaluate_receiver_chain(&builder_type, &names)?;
    Some(ClassifiedCall {
        operation: Operation::Fluent(FluentCommand {
            root: FluentRoot::Handle {
                name: handle.to_string(),
            },
            builder_type,
            modifiers,
        }),
        execution,
        arg_spans: spans,
    })
}

fn classify_with_handles(
    ctx: &SemanticContext<'_>,
    source: &str,
    expr: &Expr,
    handles: &HandleTypes,
) -> Option<ClassifiedCall> {
    if let Some(fluent) = classify_fluent(ctx, source, expr, handles) {
        return Some(fluent);
    }
    let parts = call_parts(source, expr)?;
    let spans = arg_spans(parts.arguments);
    let Some(callee) = call_path(parts.callee) else {
        let callee = slice(source, parts.callee.span.start..parts.callee.span.end)
            .trim()
            .to_string();
        return Some(ClassifiedCall {
            operation: Operation::Dynamic(DynamicCall {
                diagnostic: format!("Callee `{callee}` is a dynamic expression"),
                callee,
                type_arguments: parts.type_arguments,
                args: call_args(source, parts.arguments, ctx),
            }),
            execution: dynamic_contract(),
            arg_spans: spans,
        });
    };
    let args = call_args(source, parts.arguments, ctx);
    let engine = ctx.catalog.operation_by_callee(ctx.domain, &callee);
    let project = || resolve_project(ctx, &callee);
    // Project definitions shadow bare engine names; dotted engine namespaces win otherwise.
    let prefer_project = !callee.contains('.') || callee.starts_with('@');
    if prefer_project && let Some(call) = project() {
        return Some(project_call(call, callee, parts.type_arguments, args, spans));
    }
    if let Some(spec) = engine {
        let unlabeled = args.iter().all(|a| a.label.is_none());
        if unlabeled
            && let Some(op) = domain_operation(
                &callee,
                &parts.type_arguments,
                args.iter().map(|a| a.value.clone()).collect(),
            )
        {
            return Some(ClassifiedCall {
                operation: op,
                execution: spec.execution.clone(),
                arg_spans: spans,
            });
        }
        return Some(ClassifiedCall {
            operation: Operation::Catalog(CatalogOperation {
                operation: spec.id,
                callee,
                type_arguments: parts.type_arguments,
                args,
            }),
            execution: spec.execution.clone(),
            arg_spans: spans,
        });
    }
    if let Some(call) = project() {
        return Some(project_call(call, callee, parts.type_arguments, args, spans));
    }
    // Known shapes stay typed even if a manifest omits them, so they never degrade to raw text.
    if args.iter().all(|a| a.label.is_none())
        && let Some(op) = domain_operation(
            &callee,
            &parts.type_arguments,
            args.iter().map(|a| a.value.clone()).collect(),
        )
    {
        return Some(ClassifiedCall {
            operation: op,
            execution: unit_contract(),
            arg_spans: spans,
        });
    }
    Some(ClassifiedCall {
        operation: Operation::Dynamic(DynamicCall {
            diagnostic: format!("Function '{callee}' is not defined in engine or project modules"),
            callee,
            type_arguments: parts.type_arguments,
            args,
        }),
        execution: dynamic_contract(),
        arg_spans: spans,
    })
}

fn dynamic_contract() -> ExecutionContract {
    ExecutionContract {
        result: ResultContract::Value(TypeRef("Any".into())),
        requires_trailing_block: false,
    }
}

struct ResolvedProject {
    path: String,
    line: usize,
    params: Vec<crate::model::authoring::AuthoringParamSig>,
    return_type: TypeRef,
    execution: ExecutionContract,
}

fn resolve_project(ctx: &SemanticContext<'_>, callee: &str) -> Option<ResolvedProject> {
    let functions = &ctx.index?.functions;
    let sig = functions
        .resolve_project_call(ctx.active_script, callee)
        .or_else(|| functions.resolve_global_export(callee))?;
    Some(ResolvedProject {
        path: sig.path.clone(),
        line: sig.line,
        params: sig.params.clone(),
        return_type: sig.return_type.clone(),
        execution: sig.execution.clone(),
    })
}

fn project_call(
    resolved: ResolvedProject,
    callee: String,
    type_arguments: Vec<String>,
    args: Vec<CallArg>,
    arg_spans: Vec<Range<usize>>,
) -> ClassifiedCall {
    ClassifiedCall {
        execution: resolved.execution,
        operation: Operation::ProjectFn(ProjectFnCall {
            callee,
            definition_path: resolved.path,
            definition_line: resolved.line,
            params: resolved.params,
            return_type: resolved.return_type,
            type_arguments,
            args,
        }),
        arg_spans,
    }
}

/// Classifies a call expression (without handle tracking).
pub fn classify_call(ctx: &SemanticContext<'_>, source: &str, expr: &Expr) -> Option<ClassifiedCall> {
    classify_with_handles(ctx, source, expr, &HandleTypes::new())
}

/// Splits a trailing `.await()` off `expr`.
fn strip_await(expr: &Expr) -> (&Expr, CompletionMode) {
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &expr.kind
        && arguments.is_empty()
        && let ExprKind::Member { object, name } = &callee.kind
        && name == "await"
    {
        return (object, CompletionMode::Await);
    }
    (expr, CompletionMode::Direct)
}

fn invocation(
    ctx: &SemanticContext<'_>,
    source: &str,
    statement: Range<usize>,
    expr: &Expr,
    binding: Option<ResultBinding>,
    handles: &HandleTypes,
) -> Option<BoundInvocation> {
    let (op_expr, completion) = strip_await(expr);
    let call = classify_with_handles(ctx, source, op_expr, handles)?;
    Some(BoundInvocation {
        binding,
        operation: call.operation,
        completion,
        execution: call.execution,
        spans: Some(InvocationSpans {
            statement,
            operation: op_expr.span.start..op_expr.span.end,
            args: call.arg_spans,
        }),
    })
}

/// Name byte range following the binding keyword(s).
fn name_range(source: &str, statement: &Range<usize>, name: &str) -> Range<usize> {
    let text = slice(source, statement.clone());
    let mut offset = 0;
    for keyword in ["global", "let", "var"] {
        let rest = &text[offset..];
        let trimmed = rest.trim_start();
        if let Some(after) = trimmed.strip_prefix(keyword)
            && after.starts_with(char::is_whitespace)
        {
            offset += rest.len() - trimmed.len() + keyword.len();
        }
    }
    let rest = &text[offset..];
    let start = offset + rest.find(name).unwrap_or(0);
    statement.start + start..statement.start + start + name.len()
}

fn is_value_call(op: &Operation) -> bool {
    matches!(
        op,
        Operation::System(SystemCommand::ScreenEffects | SystemCommand::RandomInt { .. })
    )
}

fn binding_statement(
    ctx: &SemanticContext<'_>,
    source: &str,
    stmt_span: Range<usize>,
    binding: ResultBinding,
    annotation_span: Option<Range<usize>>,
    value: Option<&Expr>,
    handles: &HandleTypes,
) -> Option<SemanticStatement> {
    let name = name_range(source, &stmt_span, &binding.name);
    if let Some(expr) = value
        && matches!(expr.kind, ExprKind::Call { trailing_block: None, .. })
        && !matches!(parse_value(source, expr, None), ValueExpr::ProfileRead(_) | ValueExpr::SaveSlotQuery { .. })
        && let Some(inv) = invocation(ctx, source, stmt_span.clone(), expr, Some(binding.clone()), handles)
        && !is_value_call(&inv.operation)
    {
        return Some(SemanticStatement::Invoke(inv));
    }
    Some(SemanticStatement::Variable(VariableCommand {
        value: value.map(|v| parse_value(source, v, Some(ctx))),
        spans: Some(VariableSpans {
            statement: stmt_span,
            name,
            annotation: annotation_span,
            value: value.map(|v| v.span.start..v.span.end),
        }),
        binding,
    }))
}

/// Classifies one statement. Statements with trailing blocks (scoped containers, `par`/`seq`,
/// `choice`) and declarations are left to the structural Command List model.
pub fn analyze_statement(
    ctx: &SemanticContext<'_>,
    source: &str,
    stmt: &Stmt,
    handles: &HandleTypes,
) -> Option<SemanticStatement> {
    match stmt {
        Stmt::Expr(expr) => {
            let span = expr.span.start..expr.span.end;
            invocation(ctx, source, span, expr, None, handles).map(SemanticStatement::Invoke)
        }
        Stmt::Let {
            mutable,
            name,
            type_annotation,
            value,
            span,
        } => binding_statement(
            ctx,
            source,
            span.start..span.end,
            ResultBinding {
                mutable: *mutable,
                global: false,
                name: name.clone(),
                annotation: type_annotation
                    .as_ref()
                    .map(|t| t.span.str_slice(source).trim().to_string()),
            },
            type_annotation.as_ref().map(|t| t.span.start..t.span.end),
            Some(value),
            handles,
        ),
        Stmt::Global {
            mutable,
            name,
            type_annotation,
            value,
            span,
        } => binding_statement(
            ctx,
            source,
            span.start..span.end,
            ResultBinding {
                mutable: *mutable,
                global: true,
                name: name.clone(),
                annotation: type_annotation
                    .as_ref()
                    .map(|t| t.span.str_slice(source).trim().to_string()),
            },
            type_annotation.as_ref().map(|t| t.span.start..t.span.end),
            value.as_ref(),
            handles,
        ),
        Stmt::Assign {
            target,
            value,
            span,
        } => Some(SemanticStatement::Assign(AssignmentCommand {
            target: slice(source, target.span.start..target.span.end)
                .trim()
                .to_string(),
            value: parse_value(source, value, Some(ctx)),
            spans: Some(AssignmentSpans {
                statement: span.start..span.end,
                target: target.span.start..target.span.end,
                value: value.span.start..value.span.end,
            }),
        })),
        _ => None,
    }
}

fn result_type_of(inv: &BoundInvocation) -> Option<String> {
    match &inv.execution.result {
        ResultContract::Builder { builder_type, .. } => Some(builder_type.clone()),
        ResultContract::Operation { operation_type, .. } => Some(operation_type.clone()),
        _ => None,
    }
}

fn walk_block(
    ctx: &SemanticContext<'_>,
    source: &str,
    statements: &[Stmt],
    handles: &mut HandleTypes,
    out: &mut Vec<SemanticStatement>,
) {
    for stmt in statements {
        if let Some(sem) = analyze_statement(ctx, source, stmt, handles) {
            if let SemanticStatement::Invoke(inv) = &sem
                && let Some(binding) = &inv.binding
                && let Some(ty) = result_type_of(inv)
            {
                handles.insert(binding.name.clone(), ty);
            }
            out.push(sem);
        }
        stmt.visit_blocks(|block, _| {
            let mut inner = handles.clone();
            walk_block(ctx, source, &block.statements, &mut inner, out);
        });
    }
}

/// Classifies every statement in `source`, including nested blocks, in source order.
pub fn analyze_source(ctx: &SemanticContext<'_>, source: &str) -> Vec<SemanticStatement> {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk_block(ctx, source, &program.statements, &mut HandleTypes::new(), &mut out);
    out
}

/// Bridge for row-based UIs: the semantic statement whose span starts at `span_start`.
pub fn semantic_statement_at(
    ctx: &SemanticContext<'_>,
    source: &str,
    span_start: usize,
) -> Option<SemanticStatement> {
    analyze_source(ctx, source)
        .into_iter()
        .find(|s| s.statement_span().is_some_and(|r| r.start == span_start))
}

/// Byte range of `<...>` type arguments on a call, if any.
pub fn call_type_args_range(source: &str, expr: &Expr) -> Option<Range<usize>> {
    let parts = call_parts(source, expr)?;
    let args_start = parts
        .arguments
        .first()
        .map(|a| a.span.start)
        .unwrap_or(expr.span.end);
    type_args_range(source, parts.callee.span.end, args_start)
}
