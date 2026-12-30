use hiraku_script::{
    BuiltinManifest, CompileError, HirArena, HirArgument, HirBlock, HirExpr, HirExprKind as E,
    HirFunction, HirLiteral, HirProgram, HirStmt, HirStmtKind as S, NativeEffect,
    ResolvedFunction, ScriptType, Span,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionKind {
    Property,
    Conditional,
    Repeated,
}

/// Compilation-owned identity, independent of optional debug tables.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegionSite {
    pub id: u32,
    pub kind: RegionKind,
    pub span: Span,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CompositionPlan {
    pub native_calls: BTreeSet<String>,
    /// Includes initial property evaluation, but excludes deferred handler bodies.
    pub composition_native_calls: BTreeSet<String>,
    pub sites: Vec<RegionSite>,
    /// Conservative reads outside extracted property computations.
    pub structural_globals: BTreeSet<String>,
    /// Exact member paths read by structure; whole-object reads remain roots.
    pub structural_paths: BTreeSet<String>,
    /// All reads, including extracted properties and helper functions. Hosts
    /// can use this to schedule updates for time-dependent documents.
    pub read_globals: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FunctionRef {
    Local(usize),
    External(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct UnitSummary {
    pub native_calls: BTreeSet<String>,
    pub composition_native_calls: BTreeSet<String>,
    pub structural_globals: BTreeSet<String>,
    pub structural_paths: BTreeSet<String>,
    pub read_globals: BTreeSet<String>,
    pub structural_calls: BTreeSet<FunctionRef>,
    pub property_calls: BTreeSet<FunctionRef>,
    pub handler_calls: BTreeSet<FunctionRef>,
    pub has_dynamic_structural_call: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModulePlan {
    pub entry: UnitSummary,
    pub functions: Vec<(String, UnitSummary)>,
    pub sites: Vec<RegionSite>,
}

/// Lifts host-declared property parameters into ordinary closures.
/// Accepts the legacy Union<T, Binding<T>> schema during host migration.
/// Generated code itself uses callable types, not Binding values.
#[derive(Default)]
pub struct UiCompiler {
    path: String,
    pub(crate) modules: BTreeMap<String, ModulePlan>,
    pub(crate) declared_globals: BTreeMap<String, BTreeSet<String>>,
}

impl hiraku_script::hir::HirPass for UiCompiler {
    fn begin_module(&mut self, path: &str) {
        self.path = path.into();
    }
    fn run<'h>(
        &mut self,
        arena: &'h HirArena,
        program: &mut HirProgram<'h>,
        manifest: &BuiltinManifest,
    ) -> Result<(), Vec<CompileError>> {
        let mut pass = Lower {
            arena,
            program,
            manifest,
            unit: UnitSummary::default(),
            sites: Vec::new(),
            declared_globals: BTreeSet::new(),
            property_depth: 0,
            handler_depth: 0,
        };
        pass.program.entry = pass.block(pass.program.entry);
        let entry_summary = std::mem::take(&mut pass.unit);
        let mut function_summaries = Vec::with_capacity(pass.program.functions.len());
        let functions = pass
            .program
            .functions
            .to_vec()
            .into_iter()
            .map(|function| {
                let name = pass
                    .program
                    .symbols
                    .resolve(function.name)
                    .unwrap_or("")
                    .to_owned();
                let body = pass.block(function.body);
                function_summaries.push((name, std::mem::take(&mut pass.unit)));
                HirFunction { body, ..function }
            })
            .collect::<Vec<_>>();
        pass.program.functions = arena.alloc_slice_copy(&functions);
        self.modules.insert(
            self.path.clone(),
            ModulePlan {
                entry: entry_summary,
                functions: function_summaries,
                sites: pass.sites,
            },
        );
        self.declared_globals
            .insert(self.path.clone(), pass.declared_globals);
        Ok(())
    }
}

struct Lower<'a, 'h> {
    arena: &'h HirArena,
    program: &'a mut HirProgram<'h>,
    manifest: &'a BuiltinManifest,
    unit: UnitSummary,
    sites: Vec<RegionSite>,
    declared_globals: BTreeSet<String>,
    property_depth: usize,
    handler_depth: usize,
}

fn is_property(ty: &ScriptType) -> bool {
    match ty {
        ScriptType::Optional(inner) => is_property(inner),
        ScriptType::Union(types) => types.iter().any(|member| {
            matches!(
                member,
                ScriptType::Callable {
                    contexts,
                    receiver: None,
                    parameters,
                    ..
                } if contexts.is_empty() && parameters.is_empty()
            ) || is_property(member)
        }),
        _ => false,
    }
}

fn type_accepts(expected: &ScriptType, actual: &ScriptType) -> bool {
    expected == &ScriptType::Any
        || actual == &ScriptType::Never
        || expected == actual
        || matches!(actual, ScriptType::Union(types) if types.iter().all(|actual| type_accepts(expected, actual)))
        || matches!(
            (expected, actual),
            (ScriptType::Function, ScriptType::Callable { contexts, .. }) if contexts.is_empty()
        )
        || matches!(
            (expected, actual),
            (ScriptType::Tuple, ScriptType::TupleOf(_) | ScriptType::Unit)
        )
        || matches!(
            (expected, actual),
            (ScriptType::Unit, ScriptType::TupleOf(empty))
                | (ScriptType::TupleOf(empty), ScriptType::Unit)
                if empty.is_empty()
        )
        || matches!(
            (expected, actual),
            (ScriptType::TupleOf(expected), ScriptType::TupleOf(actual))
                if expected.len() == actual.len()
                    && expected
                        .iter()
                        .zip(actual)
                        .all(|(expected, actual)| type_accepts(expected, actual))
        )
        || matches!(
            (expected, actual),
            (
                ScriptType::Callable {
                    contexts: expected_contexts,
                    receiver: expected_receiver,
                    parameters: expected,
                    result,
                },
                ScriptType::Callable {
                    contexts: actual_contexts,
                    receiver: actual_receiver,
                    parameters: actual,
                    result: actual_result,
                },
            ) if expected_contexts.len() == actual_contexts.len()
                && expected_contexts
                    .iter()
                    .zip(actual_contexts)
                    .all(|(expected, actual)| type_accepts(actual, expected))
                && match (expected_receiver, actual_receiver) {
                    (None, None) => true,
                    (Some(expected), Some(actual)) => type_accepts(actual, expected),
                    _ => false,
                } && expected.len() == actual.len()
                && expected
                    .iter()
                    .zip(actual)
                    .all(|(expected, actual)| type_accepts(actual, expected))
                && type_accepts(result, actual_result)
        )
        || matches!(expected, ScriptType::Union(types) if types.iter().any(|expected| type_accepts(expected, actual)))
        || matches!(
            (expected, actual),
            (ScriptType::Optional(_), ScriptType::Optional(actual))
                if actual.as_ref() == &ScriptType::Any
        )
        || matches!(
            (expected, actual),
            (ScriptType::Optional(expected), ScriptType::Optional(actual))
                if type_accepts(expected, actual)
        )
        || matches!(expected, ScriptType::Optional(inner) if type_accepts(inner, actual))
        || matches!(
            (expected, actual),
            (ScriptType::List(expected), ScriptType::List(actual))
                if type_accepts(expected, actual)
        )
        || matches!(
            (expected, actual),
            (ScriptType::Record(expected), ScriptType::Record(actual))
                if expected.len() == actual.len()
                    && expected.iter().all(|(name, expected)| {
                        actual
                            .get(name)
                            .is_some_and(|actual| type_accepts(expected, actual))
                    })
        )
        || matches!(
            (expected, actual),
            (
                ScriptType::PartialRecord(expected),
                ScriptType::Record(actual) | ScriptType::PartialRecord(actual)
            ) if actual.iter().all(|(name, actual)| {
                expected
                    .get(name)
                    .is_some_and(|expected| type_accepts(expected, actual))
            })
        )
        || matches!(
            (expected, actual),
            (
                ScriptType::Map(key, value),
                ScriptType::Record(fields) | ScriptType::PartialRecord(fields)
            ) if type_accepts(key, &ScriptType::String)
                && fields.values().all(|actual| type_accepts(value, actual))
        )
        || matches!(
            (expected, actual),
            (ScriptType::TextTemplate, ScriptType::String)
        )
}

fn direct_property_callable_accepts(param_ty: &ScriptType, actual: &ScriptType) -> bool {
    match param_ty {
        ScriptType::Callable {
            contexts,
            receiver: None,
            parameters,
            result,
        } if contexts.is_empty() && parameters.is_empty() => type_accepts(result, actual),
        ScriptType::Union(types) => types
            .iter()
            .any(|member| direct_property_callable_accepts(member, actual)),
        _ => false,
    }
}

fn block_has_escaping_control_flow(block: &HirBlock<'_>, loop_depth: usize) -> bool {
    block
        .statements
        .iter()
        .any(|stmt| stmt_has_escaping_control_flow(stmt, loop_depth))
}

fn stmt_has_escaping_control_flow(stmt: &HirStmt<'_>, loop_depth: usize) -> bool {
    match stmt.kind {
        S::Return(_) => true,
        S::Break | S::Continue => loop_depth == 0,
        S::Expr(expr) => expr_has_escaping_control_flow_at(expr, loop_depth),
        S::Let { value, commit, .. } => {
            expr_has_escaping_control_flow_at(value, loop_depth)
                || commit.is_some_and(|c| expr_has_escaping_control_flow_at(c, loop_depth))
        }
        S::Global { value, commit, .. } => {
            value.is_some_and(|v| expr_has_escaping_control_flow_at(v, loop_depth))
                || commit.is_some_and(|c| expr_has_escaping_control_flow_at(c, loop_depth))
        }
        S::Assign { value, .. } => expr_has_escaping_control_flow_at(value, loop_depth),
        S::If {
            condition,
            then_block,
            else_block,
        } => {
            expr_has_escaping_control_flow_at(condition, loop_depth)
                || block_has_escaping_control_flow(then_block, loop_depth)
                || else_block.is_some_and(|b| block_has_escaping_control_flow(b, loop_depth))
        }
        S::While { condition, body } => {
            expr_has_escaping_control_flow_at(condition, loop_depth)
                || block_has_escaping_control_flow(body, loop_depth + 1)
        }
    }
}

fn expr_has_escaping_control_flow_at(expr: &HirExpr<'_>, loop_depth: usize) -> bool {
    match expr.kind {
        // Nested closures establish their own return target and cannot break/continue outer loops.
        E::Lambda { .. } | E::Block(_) => false,
        E::Literal(_)
        | E::Local(_)
        | E::Global(_)
        | E::Function(_)
        | E::Builtin(_)
        | E::Selector(_)
        | E::Symbol(_)
        | E::Unresolved(_) => false,
        E::If {
            condition,
            then_block,
            else_block,
        } => {
            expr_has_escaping_control_flow_at(condition, loop_depth)
                || block_has_escaping_control_flow(then_block, loop_depth)
                || block_has_escaping_control_flow(else_block, loop_depth)
        }
        E::When { value, arms, .. } => {
            expr_has_escaping_control_flow_at(value, loop_depth)
                || arms
                    .iter()
                    .any(|arm| block_has_escaping_control_flow(arm.body, loop_depth))
        }
        E::BinaryIntrinsic { left, right, .. } => {
            expr_has_escaping_control_flow_at(left, loop_depth)
                || expr_has_escaping_control_flow_at(right, loop_depth)
        }
        E::Intrinsic { argument, .. }
        | E::GuardNever(argument)
        | E::UnaryMinus(argument)
        | E::NonNull(argument)
        | E::OptionalSome(argument)
        | E::Member {
            object: argument, ..
        }
        | E::TupleIndex {
            object: argument, ..
        }
        | E::Cast {
            value: argument, ..
        } => expr_has_escaping_control_flow_at(argument, loop_depth),
        E::AutoOp { value, .. } => {
            value.is_some_and(|v| expr_has_escaping_control_flow_at(v, loop_depth))
        }
        E::Call {
            callee, arguments, ..
        } => {
            expr_has_escaping_control_flow_at(callee, loop_depth)
                || arguments
                    .iter()
                    .any(|arg| expr_has_escaping_control_flow_at(arg.value, loop_depth))
        }
        E::TextTemplate { captures, .. } => captures
            .iter()
            .any(|(_, v)| expr_has_escaping_control_flow_at(v, loop_depth)),
        E::Tuple(items) | E::List(items) | E::JoinStrings(items) | E::Variant { values: items, .. } => {
            items
                .iter()
                .any(|item| expr_has_escaping_control_flow_at(item, loop_depth))
        }
        E::Map { fields, .. } => fields
            .iter()
            .any(|(_, v)| expr_has_escaping_control_flow_at(v, loop_depth)),
        E::Binary { left, right, .. } => {
            expr_has_escaping_control_flow_at(left, loop_depth)
                || expr_has_escaping_control_flow_at(right, loop_depth)
        }
    }
}

fn should_lift_property_expr<'h>(
    program: &HirProgram<'h>,
    expr: &HirExpr<'h>,
    param_ty: &ScriptType,
) -> bool {
    let ty = program.types.get(expr.ty).expect("typed argument");
    !matches!(
        ty,
        ScriptType::Callable { .. } | ScriptType::Function | ScriptType::Never
    ) && !matches!(expr.kind, E::Literal(_) | E::TextTemplate { .. })
        && !expr_has_escaping_control_flow_at(expr, 0)
        && direct_property_callable_accepts(param_ty, ty)
}

impl<'h> Lower<'_, 'h> {
    fn global_root(&self, expr: &HirExpr<'h>) -> Option<&str> {
        match expr.kind {
            E::Global(id) => self
                .program
                .symbols
                .resolve(self.program.globals[id.0 as usize].name),
            E::Member { object, .. } => self.global_root(object),
            _ => None,
        }
    }
    fn global_path(&self, expr: &HirExpr<'h>) -> Option<String> {
        match expr.kind {
            E::Global(id) => self
                .program
                .symbols
                .resolve(self.program.globals[id.0 as usize].name)
                .map(str::to_owned),
            E::Member { object, member, .. } => Some(format!(
                "{}.{}",
                self.global_path(object)?,
                self.program.symbols.resolve(member)?
            )),
            _ => None,
        }
    }
    fn site(&mut self, kind: RegionKind, span: Span) {
        self.sites.push(RegionSite {
            id: self.sites.len() as u32,
            kind,
            span,
        });
    }
    fn record_call(&mut self, target: FunctionRef, deferred_callback: bool) {
        if deferred_callback || self.handler_depth > 0 {
            self.unit.handler_calls.insert(target);
        } else if self.property_depth > 0 {
            self.unit.property_calls.insert(target);
        } else {
            self.unit.structural_calls.insert(target);
        }
    }
    fn block(&mut self, block: &HirBlock<'h>) -> &'h HirBlock<'h> {
        self.block_with_callback(block, false)
    }
    fn block_with_callback(&mut self, block: &HirBlock<'h>, deferred_callback: bool) -> &'h HirBlock<'h> {
        let statements = block
            .statements
            .iter()
            .enumerate()
            .map(|(index, stmt)| {
                if deferred_callback && index + 1 == block.statements.len()
                    && let S::Expr(value) = stmt.kind
                {
                    return self.arena.alloc(HirStmt {
                        kind: S::Expr(self.expr_with_callback(value, true)),
                        span: stmt.span,
                    });
                }
                self.statement(stmt)
            })
            .collect::<Vec<_>>();
        self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&statements),
            span: block.span,
        })
    }
    fn statement(&mut self, stmt: &HirStmt<'h>) -> &'h HirStmt<'h> {
        let kind = match stmt.kind {
            S::Expr(value) => S::Expr(self.expr(value)),
            S::Return(value) => S::Return(value.map(|v| self.expr(v))),
            S::Let {
                local,
                value,
                commit,
            } => S::Let {
                local,
                value: self.expr(value),
                commit: commit.map(|value| self.expr(value)),
            },
            S::Global {
                global,
                value,
                commit,
            } => {
                if let Some(name) = self
                    .program
                    .symbols
                    .resolve(self.program.globals[global.0 as usize].name)
                {
                    self.declared_globals.insert(name.to_owned());
                }
                S::Global {
                    global,
                    value: value.map(|v| self.expr(v)),
                    commit: commit.map(|value| self.expr(value)),
                }
            },
            S::Assign { target, value } => S::Assign {
                target,
                value: self.expr(value),
            },
            S::If {
                condition,
                then_block,
                else_block,
            } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Conditional, stmt.span);
                }
                S::If {
                    condition: self.expr(condition),
                    then_block: self.block(then_block),
                    else_block: else_block.map(|b| self.block(b)),
                }
            }
            S::While { condition, body } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Repeated, stmt.span);
                }
                S::While {
                    condition: self.expr(condition),
                    body: self.block(body),
                }
            }
            S::Break => S::Break,
            S::Continue => S::Continue,
        };
        self.arena.alloc(HirStmt {
            kind,
            span: stmt.span,
        })
    }
    fn expr(&mut self, expr: &HirExpr<'h>) -> &'h HirExpr<'h> {
        self.expr_with_callback(expr, false)
    }
    fn lower_property_arg(
        &mut self,
        expr: &HirExpr<'h>,
        arg_span: Span,
        event: bool,
        lift: bool,
    ) -> &'h HirExpr<'h> {
        // Only the callable body runs later. Other arguments,
        // and expressions selecting a handler, run during composition.
        if lift {
            self.property_depth += 1;
        }
        let mut value = self.expr_with_callback(expr, event);
        if lift {
            self.property_depth -= 1;
        }
        if lift {
            self.site(RegionKind::Property, arg_span);
            let statement = self.arena.alloc(HirStmt {
                kind: S::Expr(value),
                span: arg_span,
            });
            let block = self.arena.alloc(HirBlock {
                statements: self.arena.alloc_slice_copy(&[statement]),
                span: arg_span,
            });
            let result = self
                .program
                .types
                .get(value.ty)
                .expect("property result")
                .clone();
            let ty = self.program.types.intern(ScriptType::Callable {
                contexts: Vec::new(),
                receiver: None,
                parameters: vec![],
                result: Box::new(result),
            });
            value = self.arena.alloc(HirExpr {
                kind: E::Block(block),
                ty,
                span: arg_span,
            });
        }
        value
    }
    fn lower_property_block(
        &mut self,
        block: &HirBlock<'h>,
        param_ty: &ScriptType,
        event: bool,
    ) -> &'h HirBlock<'h> {
        let statements = block
            .statements
            .iter()
            .enumerate()
            .map(|(index, stmt)| {
                if index + 1 == block.statements.len()
                    && let S::Expr(value) = stmt.kind
                {
                    return self.arena.alloc(HirStmt {
                        kind: S::Expr(self.lower_property_value(
                            value,
                            param_ty,
                            value.span,
                            event,
                        )),
                        span: stmt.span,
                    });
                }
                self.statement(stmt)
            })
            .collect::<Vec<_>>();
        self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&statements),
            span: block.span,
        })
    }
    fn lower_property_value(
        &mut self,
        expr: &HirExpr<'h>,
        param_ty: &ScriptType,
        arg_span: Span,
        event: bool,
    ) -> &'h HirExpr<'h> {
        if let ScriptType::Optional(inner_param_ty) = param_ty
            && is_property(inner_param_ty)
        {
            match expr.kind {
                E::OptionalSome(inner) => {
                    let lowered_inner =
                        self.lower_property_value(inner, inner_param_ty, arg_span, event);
                    let inner_ty = self
                        .program
                        .types
                        .get(lowered_inner.ty)
                        .expect("typed optional payload")
                        .clone();
                    let opt_ty = self
                        .program
                        .types
                        .intern(ScriptType::Optional(Box::new(inner_ty)));
                    return self.arena.alloc(HirExpr {
                        kind: E::OptionalSome(lowered_inner),
                        ty: opt_ty,
                        span: expr.span,
                    });
                }
                E::Literal(HirLiteral::Null) => {
                    return self.expr_with_callback(expr, event);
                }
                _ => {
                    let expr_ty = self
                        .program
                        .types
                        .get(expr.ty)
                        .expect("typed optional argument")
                        .clone();
                    if matches!(expr_ty, ScriptType::Never) {
                        return self.expr_with_callback(expr, event);
                    }
                    if !matches!(expr_ty, ScriptType::Optional(_) | ScriptType::Any) {
                        return self.lower_property_value(expr, inner_param_ty, arg_span, event);
                    }
                    match expr.kind {
                        E::If {
                            condition,
                            then_block,
                            else_block,
                        } => {
                            if self.property_depth == 0 {
                                self.site(RegionKind::Conditional, expr.span);
                            }
                            let condition = self.expr(condition);
                            let then_block =
                                self.lower_property_block(then_block, param_ty, event);
                            let else_block =
                                self.lower_property_block(else_block, param_ty, event);
                            let ty = self.program.types.intern(param_ty.clone());
                            return self.arena.alloc(HirExpr {
                                kind: E::If {
                                    condition,
                                    then_block,
                                    else_block,
                                },
                                ty,
                                span: expr.span,
                            });
                        }
                        E::When {
                            value,
                            type_name,
                            arms,
                        } => {
                            if self.property_depth == 0 {
                                self.site(RegionKind::Conditional, expr.span);
                            }
                            let value = self.expr(value);
                            let arms = arms
                                .iter()
                                .map(|arm| hiraku_script::HirWhenArm {
                                    variant: arm.variant,
                                    bindings: arm.bindings,
                                    body: self.lower_property_block(arm.body, param_ty, event),
                                })
                                .collect::<Vec<_>>();
                            let ty = self.program.types.intern(param_ty.clone());
                            return self.arena.alloc(HirExpr {
                                kind: E::When {
                                    value,
                                    type_name,
                                    arms: self.arena.alloc_slice_copy(&arms),
                                },
                                ty,
                                span: expr.span,
                            });
                        }
                        _ => {
                            // An already-optional expression (local, call, etc.) may be None at
                            // runtime; do not wrap it in `() -> T?`, which would turn absence into
                            // `Some(Binding)` and violate the inner callable arm's result contract.
                            return self.expr_with_callback(expr, event);
                        }
                    }
                }
            }
        }
        let lift = should_lift_property_expr(self.program, expr, param_ty);
        self.lower_property_arg(expr, arg_span, event, lift)
    }
    fn expr_with_callback(
        &mut self,
        expr: &HirExpr<'h>,
        deferred_callback: bool,
    ) -> &'h HirExpr<'h> {
        let deferred_body =
            deferred_callback && matches!(expr.kind, E::Lambda { .. } | E::Block(_));
        if deferred_body {
            self.property_depth += 1;
            self.handler_depth += 1;
        }
        let kind = match expr.kind {
            E::Variant {
                type_name,
                variant,
                values,
            } => {
                let values = values.iter().map(|v| self.expr(v)).collect::<Vec<_>>();
                E::Variant {
                    type_name,
                    variant,
                    values: self.arena.alloc_slice_copy(&values),
                }
            }
            E::If {
                condition,
                then_block,
                else_block,
            } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Conditional, expr.span);
                }
                E::If {
                    condition: self.expr(condition),
                    then_block: self.block_with_callback(then_block, deferred_callback),
                    else_block: self.block_with_callback(else_block, deferred_callback),
                }
            }
            E::When {
                value,
                type_name,
                arms,
            } => {
                if self.property_depth == 0 {
                    self.site(RegionKind::Conditional, expr.span);
                }
                let value = self.expr(value);
                let arms = arms
                    .iter()
                    .map(|arm| hiraku_script::HirWhenArm {
                        variant: arm.variant,
                        bindings: arm.bindings,
                        body: self.block_with_callback(arm.body, deferred_callback),
                    })
                    .collect::<Vec<_>>();
                E::When {
                    value,
                    type_name,
                    arms: self.arena.alloc_slice_copy(&arms),
                }
            }
            E::Global(id) => {
                let name = self.program.globals[id.0 as usize].name;
                if let Some(name) = self.program.symbols.resolve(name) {
                    self.unit.read_globals.insert(name.into());
                }
                if self.property_depth == 0 {
                    let name = self.program.globals[id.0 as usize].name;
                    if let Some(name) = self.program.symbols.resolve(name) {
                        self.unit.structural_globals.insert(name.into());
                        self.unit.structural_paths.insert(name.into());
                    }
                }
                expr.kind
            }
            E::Call {
                callee,
                arguments,
                function,
                type_bindings,
            } => {
                let callee = self.expr(callee);
                match function {
                    ResolvedFunction::Builtin(id) => {
                        if !matches!(callee.kind, E::Builtin(_))
                            && let Some(name) = self.manifest.callable_name(id)
                        {
                            self.unit.native_calls.insert(name.to_owned());
                            if self.handler_depth == 0 {
                                self.unit.composition_native_calls.insert(name.to_owned());
                            }
                        }
                    }
                    ResolvedFunction::User(id) => {
                        self.record_call(FunctionRef::Local(id.0 as usize), false);
                    }
                    ResolvedFunction::External(symbol) => {
                        if let Some(name) = self.program.symbols.resolve(symbol) {
                            self.record_call(FunctionRef::External(name.to_owned()), false);
                        }
                    }
                    ResolvedFunction::Dynamic => {
                        if self.property_depth == 0 {
                            self.unit.has_dynamic_structural_call = true;
                        }
                    }
                }
                let signature = match function {
                    ResolvedFunction::Builtin(id) => self.manifest.signature(id).cloned(),
                    _ => None,
                };
                let event = match function {
                    ResolvedFunction::Builtin(id) => {
                        self.manifest.effect(id) == Some(NativeEffect::EventHandler)
                    }
                    _ => false,
                };
                let args = arguments
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        let param_ty = signature
                            .as_ref()
                            .and_then(|s| s.parameters.get(index).or(s.variadic.as_ref()));
                        let value = if let Some(param_ty) = param_ty.filter(|ty| is_property(ty)) {
                            self.lower_property_value(arg.value, param_ty, arg.span, event)
                        } else {
                            self.lower_property_arg(arg.value, arg.span, event, false)
                        };
                        HirArgument { value, ..*arg }
                    })
                    .collect::<Vec<_>>();
                E::Call {
                    callee,
                    arguments: self.arena.alloc_slice_copy(&args),
                    function,
                    type_bindings,
                }
            }
            E::Member {
                object,
                member,
                safe,
                optional_field,
            } => {
                let path = self.global_path(expr);
                let structural = self.property_depth == 0 && path.is_some();
                if structural {
                    let path = path.as_ref().expect("member path");
                    let root = self.global_root(expr).expect("global root").to_owned();
                    self.unit.structural_globals.insert(root);
                    self.unit.structural_paths.insert(path.clone());
                    self.property_depth += 1;
                }
                let object = self.expr(object);
                if structural {
                    self.property_depth -= 1;
                }
                E::Member {
                    object,
                    member,
                    safe,
                    optional_field,
                }
            }
            E::TupleIndex {
                object,
                index,
                safe,
            } => E::TupleIndex {
                object: self.expr(object),
                index,
                safe,
            },
            E::Intrinsic {
                operation,
                argument,
            } => E::Intrinsic {
                operation,
                argument: self.expr(argument),
            },
            E::BinaryIntrinsic {
                operation,
                left,
                right,
            } => E::BinaryIntrinsic {
                operation,
                left: self.expr(left),
                right: self.expr(right),
            },
            E::GuardNever(v) => E::GuardNever(self.expr(v)),
            E::UnaryMinus(v) => E::UnaryMinus(self.expr(v)),
            E::NonNull(v) => E::NonNull(self.expr(v)),
            E::OptionalSome(v) => E::OptionalSome(self.expr(v)),
            E::Cast {
                value,
                target,
                mode,
            } => E::Cast {
                value: self.expr(value),
                target,
                mode,
            },
            E::Binary { left, op, right } => E::Binary {
                left: self.expr(left),
                op,
                right: self.expr(right),
            },
            E::JoinStrings(values) => {
                let values = values.iter().map(|value| self.expr(value)).collect::<Vec<_>>();
                E::JoinStrings(self.arena.alloc_slice_copy(&values))
            }
            E::TextTemplate { source, id, captures } => {
                let captures = captures
                    .iter()
                    .map(|(path, value)| (*path, self.expr(value)))
                    .collect::<Vec<_>>();
                E::TextTemplate {
                    source,
                    id,
                    captures: self.arena.alloc_slice_copy(&captures),
                }
            }
            E::Tuple(values) | E::List(values) => {
                let values = values.iter().map(|v| self.expr(v)).collect::<Vec<_>>();
                let values = self.arena.alloc_slice_copy(&values);
                if matches!(expr.kind, E::Tuple(_)) {
                    E::Tuple(values)
                } else {
                    E::List(values)
                }
            }
            E::Map { type_name, fields } => {
                let fields = fields
                    .iter()
                    .map(|(name, value)| (*name, self.expr(value)))
                    .collect::<Vec<_>>();
                E::Map {
                    type_name,
                    fields: self.arena.alloc_slice_copy(&fields),
                }
            }
            E::Lambda {
                parameters,
                body,
                return_value,
            } => E::Lambda {
                parameters,
                body: self.block(body),
                return_value,
            },
            E::Block(body) => E::Block(self.block(body)),
            E::Builtin(id) => {
                if let Some(name) = self.manifest.callable_name(id) {
                    self.unit.native_calls.insert(name.to_owned());
                    if self.handler_depth == 0 {
                        self.unit.composition_native_calls.insert(name.to_owned());
                    }
                }
                expr.kind
            }
            E::AutoOp { op, value, target } => E::AutoOp {
                op,
                value: value.map(|v| self.expr(v)),
                target,
            },
            E::Function(id) => {
                self.record_call(FunctionRef::Local(id.0 as usize), deferred_callback);
                expr.kind
            }
            E::Literal(_)
            | E::Local(_)
            | E::Selector(_)
            | E::Symbol(_)
            | E::Unresolved(_) => expr.kind,
        };
        if deferred_body {
            self.property_depth -= 1;
            self.handler_depth -= 1;
        }
        self.arena.alloc(HirExpr { kind, ..*expr })
    }
}

#[cfg(test)]
mod context_callable_tests {
    use super::*;

    #[test]
    fn context_bearing_callables_are_never_properties_or_plain_functions() {
        let ctx_fn = ScriptType::Callable {
            contexts: vec![ScriptType::String],
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ScriptType::Int),
        };
        let plain_fn = ScriptType::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ScriptType::Int),
        };
        let ctx_union = ScriptType::Union(vec![ScriptType::Int, ctx_fn.clone()]);
        let plain_union = ScriptType::Union(vec![ScriptType::Int, plain_fn.clone()]);

        assert!(is_property(&plain_union));
        assert!(!is_property(&ctx_union));
        assert!(!is_property(&ctx_fn));

        assert!(direct_property_callable_accepts(&plain_fn, &ScriptType::Int));
        assert!(direct_property_callable_accepts(&plain_union, &ScriptType::Int));
        assert!(!direct_property_callable_accepts(&ctx_fn, &ScriptType::Int));
        assert!(!direct_property_callable_accepts(&ctx_union, &ScriptType::Int));

        assert!(type_accepts(&ScriptType::Function, &plain_fn));
        assert!(!type_accepts(&ScriptType::Function, &ctx_fn));
        assert!(!type_accepts(&plain_fn, &ctx_fn));
        assert!(!type_accepts(&ctx_fn, &plain_fn));
        assert!(type_accepts(&ctx_fn, &ctx_fn));
    }
}
