//! Generic enum construction and exhaustive match lowering.
use super::{
    HirBlock, HirExpr, HirExprKind, HirLiteral, HirLocalId, HirStmt, HirStmtKind, HirWhenArm,
    Lowerer,
};
use crate::{
    BinaryOp, CastMode, Expr, ExprKind, IfLetClause, Pattern, ScriptType, Span, Stmt, SymbolId,
    WhenPattern,
};
use std::collections::{BTreeMap, BTreeSet};

impl<'hir, 'manifest> Lowerer<'hir, 'manifest> {
    pub(super) fn enum_shape(
        &mut self,
        ty: &ScriptType,
    ) -> Option<(SymbolId, BTreeMap<String, Vec<ScriptType>>)> {
        match ty {
            ScriptType::Enum { name, variants, .. } => Some((*name, variants.clone())),
            ScriptType::Optional(inner) => {
                let declaration = self.enum_declaration("Optional")?.clone();
                let Stmt::Enum {
                    type_parameters: parameters,
                    variants: declarations,
                    ..
                } = declaration.as_ref()
                else {
                    unreachable!("enum declaration lookup");
                };
                self.type_parameters.push(
                    parameters
                        .iter()
                        .cloned()
                        .zip([inner.as_ref().clone()])
                        .collect(),
                );
                let variants = declarations
                    .iter()
                    .map(|variant| {
                        let fields = variant
                            .fields
                            .iter()
                            .filter_map(|field| self.type_from_ast(field))
                            .collect();
                        (variant.name.clone(), fields)
                    })
                    .collect();
                self.type_parameters.pop();
                Some((self.symbol("Optional"), variants))
            }
            _ => None,
        }
    }

    fn call_needs_expected_return(&mut self, expr: &Expr) -> bool {
        fn mentions_param(ty: &ScriptType, param: SymbolId) -> bool {
            match ty {
                ScriptType::TypeParameter(p) => *p == param,
                ScriptType::Optional(inner) | ScriptType::List(inner) => {
                    mentions_param(inner, param)
                }
                ScriptType::Map(k, v) => mentions_param(k, param) || mentions_param(v, param),
                ScriptType::TupleOf(items) | ScriptType::Union(items) => {
                    items.iter().any(|item| mentions_param(item, param))
                }
                ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
                    fields.values().any(|f| mentions_param(f, param))
                }
                ScriptType::Struct {
                    arguments, fields, ..
                } => {
                    arguments.iter().any(|a| mentions_param(a, param))
                        || fields.values().any(|f| mentions_param(f, param))
                }
                ScriptType::Enum {
                    arguments,
                    variants,
                    ..
                } => {
                    arguments.iter().any(|a| mentions_param(a, param))
                        || variants
                            .values()
                            .any(|v| v.iter().any(|f| mentions_param(f, param)))
                }
                ScriptType::Callable {
                    contexts,
                    receiver,
                    parameters,
                    result,
                } => {
                    contexts.iter().any(|c| mentions_param(c, param))
                        || receiver
                            .as_deref()
                            .is_some_and(|r| mentions_param(r, param))
                        || parameters.iter().any(|p| mentions_param(p, param))
                        || mentions_param(result, param)
                }
                _ => false,
            }
        }
        fn sig_needs_return_context(
            type_parameters: &[SymbolId],
            parameters: &[ScriptType],
            result: &ScriptType,
        ) -> bool {
            !type_parameters.is_empty()
                && result.has_type_parameters()
                && type_parameters.iter().any(|&tp| {
                    mentions_param(result, tp)
                        && !parameters.iter().any(|p| mentions_param(p, tp))
                })
        }

        if let ExprKind::Elvis { value, fallback } = &expr.kind {
            return self.call_needs_expected_return(value)
                || self.call_needs_expected_return(fallback);
        }
        let ExprKind::Call {
            callee,
            type_arguments,
            ..
        } = &expr.kind
        else {
            return false;
        };
        if !type_arguments.is_empty() {
            return false;
        }
        let function = self.resolve_call(expr);
        if let Some((type_parameters, parameters, result)) = self.generic_signature(function) {
            return sig_needs_return_context(&type_parameters, &parameters, &result);
        }
        if let ExprKind::Member { name, .. } = &callee.kind {
            let member_sym = self.symbol(name);
            for (&(_, m), &fn_id) in &self.methods {
                if m == member_sym
                    && let Some(decl) = self.functions.get(fn_id.0 as usize)
                    && sig_needs_return_context(
                        &decl.type_parameters,
                        &decl.parameters,
                        &decl.result,
                    )
                {
                    return true;
                }
            }
            for (&(_, m), &ext_sym) in &self.external_methods {
                if m == member_sym
                    && let Some(sig) = self.external_functions.get(&ext_sym)
                    && let Some(tps) = self.external_type_parameters.get(&ext_sym)
                    && sig_needs_return_context(tps, &sig.parameters, &sig.result)
                {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn lower_elvis(
        &mut self,
        source: &Expr,
        fallback: &Expr,
        expected: Option<&ScriptType>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        // A known none contributes no payload type. In particular, none ?:
        // panic(...) is Never, not Any. Do not evaluate unreachable branches.
        if matches!(source.kind, ExprKind::Null)
            || matches!(&source.kind, ExprKind::Symbol(name) if name == "none")
        {
            return self.lower_expression_expected(fallback, expected);
        }
        let expected_inner = expected
            .filter(|ty| **ty != ScriptType::Any)
            .map(|ty| match ty {
                ScriptType::Union(arms) => {
                    let mut plain = arms.iter().filter(|arm| {
                        !matches!(arm, ScriptType::Callable { contexts, receiver: None, parameters, .. } if contexts.is_empty() && parameters.is_empty())
                    });
                    match (plain.next(), plain.next()) {
                        (Some(single), None)
                            if arms.iter().any(|arm| {
                                matches!(arm, ScriptType::Callable { contexts, receiver: None, parameters, result } if contexts.is_empty() && parameters.is_empty() && result.as_ref() == single)
                            }) =>
                        {
                            single
                        }
                        _ => ty,
                    }
                }
                _ => ty,
            });
        let source_needs_return = self.call_needs_expected_return(source);
        let fallback_can_seed = !matches!(fallback.kind, ExprKind::Null)
            && !matches!(&fallback.kind, ExprKind::Symbol(name) if name == "none")
            && !self.call_needs_expected_return(fallback);
        let prefer_fallback_seed = source_needs_return
            && fallback_can_seed
            && matches!(
                expected_inner,
                None | Some(ScriptType::Union(_) | ScriptType::TextTemplate)
            );
        let mut pre_fallback = None;
        let value = if prefer_fallback_seed {
            let lowered_fallback = self.lower_expression(fallback);
            let fb_ty = self.expression_type(lowered_fallback).clone();
            pre_fallback = Some(lowered_fallback);
            if !matches!(
                fb_ty,
                ScriptType::Any | ScriptType::Never | ScriptType::TypeParameter(_)
            ) {
                let expected_opt = match fb_ty {
                    ScriptType::Optional(_) => fb_ty,
                    other => ScriptType::Optional(Box::new(other)),
                };
                self.lower_expression_expected(source, Some(&expected_opt))
            } else if let Some(inner) = expected_inner {
                let expected_opt = match inner {
                    ScriptType::Optional(_) if source_needs_return => inner.clone(),
                    other => ScriptType::Optional(Box::new(other.clone())),
                };
                self.lower_expression_expected(source, Some(&expected_opt))
            } else {
                self.lower_expression(source)
            }
        } else if let Some(inner) = expected_inner {
            let expected_opt = match inner {
                ScriptType::Optional(_) if source_needs_return => inner.clone(),
                other => ScriptType::Optional(Box::new(other.clone())),
            };
            self.lower_expression_expected(source, Some(&expected_opt))
        } else {
            self.lower_expression(source)
        };
        let ty = self.expression_type(value).clone();
        if let ScriptType::Optional(inner) = ty {
            return self.lower_optional_fallback_with(value, fallback, pre_fallback, *inner, span);
        }
        if ty == ScriptType::Any {
            self.error("operator `?:` requires a known optional type; cast Any to Optional<T> with `as?` or `as!` first", source.span);
        }
        // Check the unreachable branch but omit it from executable HIR.
        let fallback = pre_fallback.unwrap_or_else(|| self.lower_expression_expected(fallback, Some(&ty)));
        if ty != ScriptType::Never {
            self.check_assignment(&ty, &self.expression_type(fallback).clone(), fallback.span);
        }
        value
    }

    fn lower_optional_fallback_with(
        &mut self,
        value: &'hir HirExpr<'hir>,
        fallback: &Expr,
        pre_fallback: Option<&'hir HirExpr<'hir>>,
        inner: ScriptType,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        // The fallback executes only in the none arm, just like an explicit when.
        self.scopes.push(BTreeMap::new());
        let local = self.declare_local("__optionalPayload", inner.clone(), false, span);
        let mut payload = self.alloc_expression(HirExprKind::Local(local), inner.clone(), span);
        self.scopes.pop();
        let context = if (matches!(fallback.kind, ExprKind::Null)
            || matches!(&fallback.kind, ExprKind::Symbol(name) if name == "none"))
            && !matches!(inner, ScriptType::Optional(_))
        {
            ScriptType::Optional(Box::new(inner.clone()))
        } else {
            inner.clone()
        };
        let fallback =
            pre_fallback.unwrap_or_else(|| self.lower_expression_expected(fallback, Some(&context)));
        let fallback_type = self.expression_type(fallback).clone();
        let result = if inner.accepts(&fallback_type) {
            inner.clone()
        } else if fallback_type.accepts(&inner) {
            fallback_type.clone()
        } else {
            self.check_assignment(&inner, &fallback_type, fallback.span);
            inner.clone()
        };
        if result != inner && matches!(result, ScriptType::Optional(_)) {
            payload = self.alloc_expression(
                HirExprKind::Cast {
                    value: payload,
                    target: self.arena.alloc(result.clone()),
                    mode: CastMode::Static,
                },
                result.clone(),
                span,
            );
        }
        let some = self.symbol("some");
        let none = self.symbol("none");
        let name = self.symbol("Optional");
        let body = |expr| {
            self.arena.alloc(HirBlock {
                statements: self.arena.alloc_slice_copy(&[self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(expr),
                    span,
                }) as &HirStmt<'hir>]),
                span,
            }) as &HirBlock<'hir>
        };
        let arms = self.arena.alloc_slice_copy(&[
            HirWhenArm {
                variant: some,
                bindings: self.arena.alloc_slice_copy(&[local]),
                body: body(payload),
            },
            HirWhenArm {
                variant: none,
                bindings: &[],
                body: body(fallback),
            },
        ]);
        self.alloc_expression(
            HirExprKind::When {
                value,
                type_name: name,
                arms,
            },
            result,
            span,
        )
    }

    pub(super) fn lower_when(
        &mut self,
        syntax_value: &Expr,
        arms: &[crate::ast::WhenArm],
        tail: super::StatementPosition<'_>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let value = self.lower_expression(syntax_value);
        let subject_type = self.expression_type(value).clone();
        if subject_type == ScriptType::Never {
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Never,
                span,
            );
        }

        let has_is_arm = arms
            .iter()
            .any(|arm| matches!(arm.pattern, WhenPattern::Is { .. }));
        let enum_info = self.enum_shape(&subject_type);

        if has_is_arm {
            return self.lower_type_when(syntax_value, value, &subject_type, arms, tail, span);
        }

        if let Some((name, variants)) = &enum_info
            && is_simple_flat_enum_when(arms)
        {
            return self.lower_enum_when(
                syntax_value,
                value,
                &subject_type,
                *name,
                variants,
                arms,
                tail,
                span,
            );
        }

        if enum_info.is_some()
            || matches!(
                subject_type,
                ScriptType::TupleOf(_) | ScriptType::Unit | ScriptType::Bool
            )
        {
            return self.lower_pattern_when(syntax_value, value, &subject_type, arms, tail, span);
        }

        let has_tuple_arm = arms
            .iter()
            .any(|arm| matches!(arm.pattern, WhenPattern::Tuple { .. }));
        if has_tuple_arm {
            self.error("when tuple pattern requires a tuple subject", span);
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Any,
                span,
            );
        }

        let has_only_variant_arms = !arms.is_empty()
            && arms
                .iter()
                .all(|arm| matches!(arm.pattern, WhenPattern::Variant { .. }));
        if has_only_variant_arms && !matches!(subject_type, ScriptType::Union(_) | ScriptType::Any)
        {
            self.error("when currently requires an enum subject", span);
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Any,
                span,
            );
        }

        self.lower_type_when(syntax_value, value, &subject_type, arms, tail, span)
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_enum_when(
        &mut self,
        syntax_value: &Expr,
        value: &'hir HirExpr<'hir>,
        subject_type: &ScriptType,
        name: SymbolId,
        variants: &BTreeMap<String, Vec<ScriptType>>,
        arms: &[crate::ast::WhenArm],
        tail: super::StatementPosition<'_>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let expected = match tail {
            super::StatementPosition::Value(expected) => expected,
            _ => None,
        };
        let smart_local = match &syntax_value.kind {
            ExprKind::Ident(ident) => {
                let sym = self.symbol(ident);
                self.resolve_local(sym)
                    .filter(|id| self.can_smart_cast_local(*id))
            }
            _ => None,
        };
        let is_optional_subject = matches!(subject_type, ScriptType::Optional(_));

        let mut seen = BTreeSet::new();
        let mut saw_else = false;
        let mut lowered: Vec<(SymbolId, &'hir [HirLocalId], &'hir HirBlock<'hir>)> = Vec::new();
        let mut result = ScriptType::Never;

        for arm in arms {
            if saw_else {
                self.error("duplicate/unreachable when arm", arm.span);
                continue;
            }
            match &arm.pattern {
                WhenPattern::Else => {
                    saw_else = true;
                    let remaining_variants = variants
                        .keys()
                        .filter(|v| !seen.contains(*v))
                        .cloned()
                        .collect::<Vec<_>>();
                    if remaining_variants.is_empty() {
                        self.error("duplicate/unreachable when arm", arm.span);
                    }
                    let mut pushed_refinement = false;
                    if let (Some(local), ScriptType::Optional(inner)) = (smart_local, subject_type)
                        && remaining_variants.as_slice() == ["some"]
                    {
                        self.refinements
                            .push(BTreeMap::from([(local, (**inner).clone())]));
                        pushed_refinement = true;
                    }
                    self.scopes.push(BTreeMap::new());
                    let body = self.lower_statements(
                        arm.body.statements.iter(),
                        arm.body.span,
                        false,
                        tail,
                    );
                    let ty = self.branch_type(body);
                    if let Some(exp) = expected {
                        self.check_assignment(exp, &ty, arm.span);
                    }
                    result = self.unify_branch_type(
                        result,
                        ty,
                        expected,
                        arm.span,
                        Some("when arms must produce the same type"),
                    );
                    self.scopes.pop();
                    if pushed_refinement {
                        self.refinements.pop();
                    }
                    for rem in remaining_variants {
                        seen.insert(rem.clone());
                        lowered.push((self.symbol(&rem), &[], body));
                    }
                }
                WhenPattern::Null => {
                    if !is_optional_subject {
                        self.error(
                            "`null` pattern requires an optional or nullable subject",
                            arm.span,
                        );
                        continue;
                    }
                    if !seen.insert("none".to_owned()) {
                        self.error("duplicate/unreachable when arm", arm.span);
                    }
                    self.scopes.push(BTreeMap::new());
                    let body = self.lower_statements(
                        arm.body.statements.iter(),
                        arm.body.span,
                        false,
                        tail,
                    );
                    let ty = self.branch_type(body);
                    if let Some(exp) = expected {
                        self.check_assignment(exp, &ty, arm.span);
                    }
                    result = self.unify_branch_type(
                        result,
                        ty,
                        expected,
                        arm.span,
                        Some("when arms must produce the same type"),
                    );
                    self.scopes.pop();
                    lowered.push((self.symbol("none"), &[], body));
                }
                WhenPattern::Variant {
                    name: variant_name,
                    payload,
                } => {
                    if !seen.insert(variant_name.clone()) {
                        self.error("duplicate/unreachable when arm", arm.span);
                    }
                    let Some(fields) = variants.get(variant_name) else {
                        self.error(format!("unknown variant `{variant_name}`"), arm.span);
                        continue;
                    };
                    if fields.len() != payload.len() {
                        self.error(
                            format!("pattern expects {} payload bindings", fields.len()),
                            arm.span,
                        );
                    }
                    self.scopes.push(BTreeMap::new());
                    let mut names = BTreeSet::new();
                    let bindings = payload
                        .iter()
                        .zip(fields)
                        .enumerate()
                        .map(|(i, (pat, ty))| match pat {
                            Pattern::Binding {
                                name,
                                mutable,
                                span: pat_span,
                            } => {
                                if !names.insert(name.clone()) {
                                    self.error("duplicate pattern binding", *pat_span);
                                    self.declare_hidden_local(ty.clone(), *pat_span)
                                } else {
                                    self.declare_local(name, ty.clone(), *mutable, *pat_span)
                                }
                            }
                            Pattern::Wildcard(pat_span) => {
                                let n = format!("__discard#{i}");
                                self.declare_local(&n, ty.clone(), false, *pat_span)
                            }
                            _ => unreachable!("is_simple_flat_enum_when checked"),
                        })
                        .collect::<Vec<_>>();
                    let body = self.lower_statements(
                        arm.body.statements.iter(),
                        arm.body.span,
                        false,
                        tail,
                    );
                    let ty = self.branch_type(body);
                    if let Some(exp) = expected {
                        self.check_assignment(exp, &ty, arm.span);
                    }
                    result = self.unify_branch_type(
                        result,
                        ty,
                        expected,
                        arm.span,
                        Some("when arms must produce the same type"),
                    );
                    self.scopes.pop();
                    let variant = self.symbol(variant_name);
                    lowered.push((variant, self.arena.alloc_slice_copy(&bindings), body));
                }
                WhenPattern::Tuple { .. } | WhenPattern::Is { .. } => {
                    unreachable!("handled by lower_pattern_when / lower_type_when")
                }
            }
        }
        let missing = variants
            .keys()
            .filter(|v| !seen.contains(*v))
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            self.error(
                format!("non-exhaustive when; missing {}", missing.join(", ")),
                span,
            );
        }
        let lowered_arms = lowered
            .into_iter()
            .map(|(variant, bindings, body)| HirWhenArm {
                variant,
                bindings,
                body: self.inject_optional_tail(body, &result),
            })
            .collect::<Vec<_>>();
        self.alloc_expression(
            HirExprKind::When {
                value,
                type_name: name,
                arms: self.arena.alloc_slice_copy(&lowered_arms),
            },
            result,
            span,
        )
    }

    fn lower_pattern_when(
        &mut self,
        syntax_value: &Expr,
        value: &'hir HirExpr<'hir>,
        subject_type: &ScriptType,
        arms: &[crate::ast::WhenArm],
        tail: super::StatementPosition<'_>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let expected = match tail {
            super::StatementPosition::Value(expected) => expected,
            _ => None,
        };
        let smart_local = match &syntax_value.kind {
            ExprKind::Ident(ident) => {
                let sym = self.symbol(ident);
                self.resolve_local(sym)
                    .filter(|id| self.can_smart_cast_local(*id))
            }
            _ => None,
        };

        // Evaluate the subject strictly once into a hidden local unless it is
        // already an immutable local variable.
        let (subject_local, needs_let_binding) = match value.kind {
            HirExprKind::Local(existing) if !self.locals[existing.0 as usize].mutable => {
                (existing, false)
            }
            _ => (self.declare_hidden_local(subject_type.clone(), value.span), true),
        };

        enum LoweredPatArm<'hir> {
            Conditional(&'hir HirExpr<'hir>, &'hir HirBlock<'hir>, Span),
            Else(&'hir HirBlock<'hir>),
        }

        let mut matrix: Vec<Vec<NormPat>> = Vec::new();
        let mut lowered_arms: Vec<LoweredPatArm<'hir>> = Vec::with_capacity(arms.len());
        let mut result = ScriptType::Never;

        for arm in arms {
            let norm = when_pattern_to_norm(&arm.pattern);
            let row = vec![norm];
            let useful = self.is_pat_useful(&matrix, &row, std::slice::from_ref(subject_type), 0);
            if !useful {
                self.error("duplicate/unreachable when arm", arm.span);
            }

            let is_else = matches!(arm.pattern, WhenPattern::Else);
            let has_guard = arm.guard.is_some();

            if is_else && !has_guard {
                let mut pushed_refinement = false;
                if let (Some(local), ScriptType::Optional(inner)) = (smart_local, subject_type) {
                    let none_row = vec![NormPat::Ctor {
                        ctor: PatCtor::Variant("none".to_owned()),
                        args: Vec::new(),
                    }];
                    if !self.is_pat_useful(
                        &matrix,
                        &none_row,
                        std::slice::from_ref(subject_type),
                        0,
                    ) {
                        self.refinements
                            .push(BTreeMap::from([(local, (**inner).clone())]));
                        pushed_refinement = true;
                    }
                }
                self.scopes.push(BTreeMap::new());
                let body = self.lower_statements(
                    arm.body.statements.iter(),
                    arm.body.span,
                    false,
                    tail,
                );
                let ty = self.branch_type(body);
                if let Some(exp) = expected {
                    self.check_assignment(exp, &ty, arm.span);
                }
                result = self.unify_branch_type(
                    result,
                    ty,
                    expected,
                    arm.span,
                    Some("when arms must produce the same type"),
                );
                self.scopes.pop();
                if pushed_refinement {
                    self.refinements.pop();
                }
                matrix.push(row);
                lowered_arms.push(LoweredPatArm::Else(body));
                continue;
            }

            // Convert top-level WhenPattern into a Pattern for uniform checking & lowering.
            let root_pat = when_pattern_to_ast_pattern(&arm.pattern, arm.span);

            self.scopes.push(BTreeMap::new());
            let mut seen_names = BTreeSet::new();
            let mut binding_locals = Vec::new();
            let pattern_ok = self.check_and_declare_pattern(
                &root_pat,
                subject_type,
                &mut seen_names,
                &mut binding_locals,
            );

            let (guard_hir, guard_refinements) = if let Some(guard_expr) = &arm.guard {
                let (truthy, _) = self.condition_refinements(guard_expr);
                let lowered_guard = self.lower_condition(guard_expr);
                (Some(lowered_guard), truthy)
            } else {
                (None, BTreeMap::new())
            };

            let pushed_guard_ref = !guard_refinements.is_empty();
            if pushed_guard_ref {
                self.refinements.push(guard_refinements);
            }
            let body = self.lower_statements(
                arm.body.statements.iter(),
                arm.body.span,
                false,
                tail,
            );
            let ty = self.branch_type(body);
            if let Some(exp) = expected {
                self.check_assignment(exp, &ty, arm.span);
            }
            result = self.unify_branch_type(
                result,
                ty,
                expected,
                arm.span,
                Some("when arms must produce the same type"),
            );
            if pushed_guard_ref {
                self.refinements.pop();
            }
            self.scopes.pop();

            if !has_guard && pattern_ok {
                matrix.push(row);
            }

            let on_match = guard_hir.unwrap_or_else(|| {
                self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Bool(true)),
                    ScriptType::Bool,
                    arm.span,
                )
            });
            let mut bind_iter = binding_locals.into_iter();
            let cond = if pattern_ok {
                self.lower_pattern_test(
                    subject_local,
                    subject_type,
                    &root_pat,
                    &mut bind_iter,
                    on_match,
                    arm.span,
                )
            } else {
                self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Bool(false)),
                    ScriptType::Bool,
                    arm.span,
                )
            };
            lowered_arms.push(LoweredPatArm::Conditional(cond, body, arm.span));
        }

        let witnesses = self.find_missing_witnesses(&matrix, subject_type, 4);
        if !witnesses.is_empty() {
            let formatted = witnesses
                .iter()
                .map(|w| format_top_witness(w))
                .collect::<Vec<_>>()
                .join(", ");
            self.error(format!("non-exhaustive when; missing {formatted}"), span);
        }

        let unreachable_block = |this: &mut Self, blk_span: Span| -> &'hir HirBlock<'hir> {
            let unit = this.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Unit,
                blk_span,
            );
            let never =
                this.alloc_expression(HirExprKind::GuardNever(unit), ScriptType::Never, blk_span);
            let stmt = this.arena.alloc(HirStmt {
                kind: HirStmtKind::Expr(never),
                span: blk_span,
            });
            this.arena.alloc(HirBlock {
                statements: this.arena.alloc_slice_copy(&[stmt]),
                span: blk_span,
            })
        };

        let mut chain_block: Option<&'hir HirBlock<'hir>> = None;
        for arm in lowered_arms.into_iter().rev() {
            match arm {
                LoweredPatArm::Else(body) => {
                    chain_block = Some(self.inject_optional_tail(body, &result));
                }
                LoweredPatArm::Conditional(cond, body, arm_span) => {
                    let then_block = self.inject_optional_tail(body, &result);
                    let else_block =
                        chain_block.unwrap_or_else(|| unreachable_block(self, span));
                    let if_expr = self.alloc_expression(
                        HirExprKind::If {
                            condition: cond,
                            then_block,
                            else_block,
                        },
                        result.clone(),
                        arm_span,
                    );
                    let stmt = self.arena.alloc(HirStmt {
                        kind: HirStmtKind::Expr(if_expr),
                        span: arm_span,
                    });
                    chain_block = Some(self.arena.alloc(HirBlock {
                        statements: self.arena.alloc_slice_copy(&[stmt]),
                        span: arm_span,
                    }));
                }
            }
        }

        let final_chain = chain_block.unwrap_or_else(|| unreachable_block(self, span));
        if !needs_let_binding {
            if let [
                HirStmt {
                    kind: HirStmtKind::Expr(expr),
                    ..
                },
            ] = final_chain.statements
            {
                return expr;
            }
        }

        let mut wrapper_stmts = Vec::with_capacity(1 + final_chain.statements.len());
        if needs_let_binding {
            wrapper_stmts.push(self.arena.alloc(HirStmt {
                kind: HirStmtKind::Let {
                    local: subject_local,
                    value,
                    commit: None,
                },
                span: value.span,
            }));
        }
        wrapper_stmts.extend_from_slice(final_chain.statements);
        let then_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&wrapper_stmts),
            span,
        });
        self.alloc_inline_block(then_block, result, span)
    }

    /// Lowers a comma-separated sequence of `if let` / `while let` clauses inside the
    /// caller's active scope, returning `(condition_bool_expr, pushed_refinement_count)`.
    /// All bindings from `Let` clauses remain in the active scope and all smart-cast
    /// refinements from `Condition` clauses remain pushed on `self.refinements`.
    pub(super) fn lower_if_let_clauses(
        &mut self,
        clauses: &[IfLetClause],
        span: Span,
    ) -> (&'hir HirExpr<'hir>, usize) {
        let mut pushed_refinements = 0usize;
        let cond = self.lower_if_let_clauses_rec(clauses, 0, &mut pushed_refinements, span);
        (cond, pushed_refinements)
    }

    fn lower_if_let_clauses_rec(
        &mut self,
        clauses: &[IfLetClause],
        idx: usize,
        pushed_refinements: &mut usize,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let Some(clause) = clauses.get(idx) else {
            return self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Bool(true)),
                ScriptType::Bool,
                span,
            );
        };
        match clause {
            IfLetClause::Let {
                pattern,
                value,
                span: clause_span,
            } => {
                if !pattern.is_refutable() {
                    self.error(
                        "irrefutable pattern in `if let` / `while let` always matches; use `let` for unconditional bindings or a refutable pattern like `.some(x)`",
                        pattern.span(),
                    );
                }
                let lowered_value = self.lower_expression(value);
                let subject_type = self.expression_type(lowered_value).clone();
                let subject_local =
                    self.declare_hidden_local(subject_type.clone(), lowered_value.span);

                let mut seen_names = BTreeSet::new();
                let mut binding_locals = Vec::new();
                let pattern_ok = self.check_and_declare_pattern(
                    pattern,
                    &subject_type,
                    &mut seen_names,
                    &mut binding_locals,
                );

                let rest_cond =
                    self.lower_if_let_clauses_rec(clauses, idx + 1, pushed_refinements, span);
                let mut bind_iter = binding_locals.into_iter();
                let match_expr = if pattern_ok {
                    self.lower_pattern_test(
                        subject_local,
                        &subject_type,
                        pattern,
                        &mut bind_iter,
                        rest_cond,
                        *clause_span,
                    )
                } else {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Bool(false)),
                        ScriptType::Bool,
                        *clause_span,
                    )
                };

                let let_stmt = self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: subject_local,
                        value: lowered_value,
                        commit: None,
                    },
                    span: lowered_value.span,
                });
                let tail_stmt = self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(match_expr),
                    span: *clause_span,
                });
                let block = self.arena.alloc(HirBlock {
                    statements: self.arena.alloc_slice_copy(&[let_stmt, tail_stmt]),
                    span: *clause_span,
                });
                self.alloc_inline_block(block, ScriptType::Bool, *clause_span)
            }
            IfLetClause::Condition(cond_ast) => {
                let (truthy, _) = self.condition_refinements(cond_ast);
                let cond_hir = self.lower_condition(cond_ast);
                if !truthy.is_empty() {
                    self.refinements.push(truthy);
                    *pushed_refinements += 1;
                }
                if idx + 1 == clauses.len() {
                    return cond_hir;
                }
                let rest_cond =
                    self.lower_if_let_clauses_rec(clauses, idx + 1, pushed_refinements, span);
                let then_stmt = self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(rest_cond),
                    span: rest_cond.span,
                });
                let then_block = self.arena.alloc(HirBlock {
                    statements: self.arena.alloc_slice_copy(&[then_stmt]),
                    span: rest_cond.span,
                });
                let false_expr = self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Bool(false)),
                    ScriptType::Bool,
                    cond_ast.span,
                );
                let else_stmt = self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(false_expr),
                    span: cond_ast.span,
                });
                let else_block = self.arena.alloc(HirBlock {
                    statements: self.arena.alloc_slice_copy(&[else_stmt]),
                    span: cond_ast.span,
                });
                self.alloc_expression(
                    HirExprKind::If {
                        condition: cond_hir,
                        then_block,
                        else_block,
                    },
                    ScriptType::Bool,
                    cond_ast.span,
                )
            }
        }
    }

    fn check_and_declare_pattern(
        &mut self,
        pattern: &Pattern,
        subject_type: &ScriptType,
        seen_names: &mut BTreeSet<String>,
        binding_locals: &mut Vec<HirLocalId>,
    ) -> bool {
        match pattern {
            Pattern::Wildcard(_) => true,
            Pattern::Binding {
                name,
                mutable,
                span,
            } => {
                let local = if !seen_names.insert(name.clone()) {
                    self.error("duplicate pattern binding", *span);
                    self.declare_hidden_local(subject_type.clone(), *span)
                } else {
                    self.declare_local(name, subject_type.clone(), *mutable, *span)
                };
                binding_locals.push(local);
                true
            }
            Pattern::Unit(span) => {
                if *subject_type == ScriptType::Any {
                    self.error(
                        "unit pattern `()` cannot match value of type Any; narrow with `as!`, `as?`, or `is` first",
                        *span,
                    );
                    return false;
                }
                if !matches!(subject_type, ScriptType::Unit | ScriptType::Never) {
                    self.error(
                        format!("unit pattern `()` cannot match value of type {subject_type:?}"),
                        *span,
                    );
                    return false;
                }
                true
            }
            Pattern::Null(span) => {
                if matches!(subject_type, ScriptType::Optional(_) | ScriptType::Any | ScriptType::Never)
                    || matches!(subject_type, ScriptType::Union(items) if items.iter().any(|t| matches!(t, ScriptType::Optional(_))))
                {
                    true
                } else {
                    self.error(
                        "`null` pattern requires an optional or nullable subject",
                        *span,
                    );
                    false
                }
            }
            Pattern::Bool(_, span) => {
                if !subject_type.accepts(&ScriptType::Bool)
                    && !matches!(subject_type, ScriptType::Any | ScriptType::Never)
                {
                    self.error(
                        format!("boolean pattern cannot match value of type {subject_type:?}"),
                        *span,
                    );
                    return false;
                }
                true
            }
            Pattern::Int(val, span) => {
                let ok = subject_type.accepts(&ScriptType::Int)
                    || (*val >= 0 && subject_type.accepts(&ScriptType::UInt))
                    || matches!(subject_type, ScriptType::Any | ScriptType::Never);
                if !ok {
                    self.error(
                        format!("integer pattern cannot match value of type {subject_type:?}"),
                        *span,
                    );
                    return false;
                }
                true
            }
            Pattern::String(_, span) => {
                if !subject_type.accepts(&ScriptType::String)
                    && !matches!(subject_type, ScriptType::Any | ScriptType::Never)
                {
                    self.error(
                        format!("string pattern cannot match value of type {subject_type:?}"),
                        *span,
                    );
                    return false;
                }
                true
            }
            Pattern::Tuple { elements, span } => {
                let ScriptType::TupleOf(elem_types) = subject_type else {
                    if *subject_type == ScriptType::Never {
                        for pat in elements {
                            self.check_and_declare_pattern(
                                pat,
                                &ScriptType::Never,
                                seen_names,
                                binding_locals,
                            );
                        }
                        return true;
                    }
                    self.error(
                        format!("tuple pattern cannot match value of type {subject_type:?}"),
                        *span,
                    );
                    for pat in elements {
                        self.check_and_declare_pattern(
                            pat,
                            &ScriptType::Any,
                            seen_names,
                            binding_locals,
                        );
                    }
                    return false;
                };
                let mut ok = true;
                if elem_types.len() != elements.len() {
                    self.error(
                        format!(
                            "tuple pattern expects {} elements, got {}",
                            elem_types.len(),
                            elements.len()
                        ),
                        *span,
                    );
                    ok = false;
                }
                for (i, pat) in elements.iter().enumerate() {
                    let elem_ty = elem_types.get(i).unwrap_or(&ScriptType::Any);
                    if !self.check_and_declare_pattern(pat, elem_ty, seen_names, binding_locals) {
                        ok = false;
                    }
                }
                ok
            }
            Pattern::Variant {
                name,
                payload,
                span,
            } => {
                let Some((_, variants)) = self.enum_shape(subject_type) else {
                    if *subject_type == ScriptType::Never {
                        for pat in payload {
                            self.check_and_declare_pattern(
                                pat,
                                &ScriptType::Never,
                                seen_names,
                                binding_locals,
                            );
                        }
                        return true;
                    }
                    self.error(
                        format!(
                            "variant pattern `.{name}` requires an enum or optional subject, got {subject_type:?}"
                        ),
                        *span,
                    );
                    for pat in payload {
                        self.check_and_declare_pattern(
                            pat,
                            &ScriptType::Any,
                            seen_names,
                            binding_locals,
                        );
                    }
                    return false;
                };
                let Some(fields) = variants.get(name) else {
                    self.error(format!("unknown variant `{name}`"), *span);
                    for pat in payload {
                        self.check_and_declare_pattern(
                            pat,
                            &ScriptType::Any,
                            seen_names,
                            binding_locals,
                        );
                    }
                    return false;
                };
                let mut ok = true;
                if fields.len() != payload.len() {
                    self.error(
                        format!("pattern expects {} payload bindings", fields.len()),
                        *span,
                    );
                    ok = false;
                }
                for (i, pat) in payload.iter().enumerate() {
                    let field_ty = fields.get(i).unwrap_or(&ScriptType::Any);
                    if !self.check_and_declare_pattern(pat, field_ty, seen_names, binding_locals) {
                        ok = false;
                    }
                }
                ok
            }
        }
    }

    fn lower_pattern_test(
        &mut self,
        subject_local: HirLocalId,
        subject_type: &ScriptType,
        pattern: &Pattern,
        bindings: &mut std::vec::IntoIter<HirLocalId>,
        on_match: &'hir HirExpr<'hir>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let make_bool_block = |this: &mut Self, expr: &'hir HirExpr<'hir>, blk_span: Span| {
            let stmt = this.arena.alloc(HirStmt {
                kind: HirStmtKind::Expr(expr),
                span: blk_span,
            });
            this.arena.alloc(HirBlock {
                statements: this.arena.alloc_slice_copy(&[stmt]),
                span: blk_span,
            })
        };
        let make_false = |this: &mut Self, fspan: Span| {
            this.alloc_expression(
                HirExprKind::Literal(HirLiteral::Bool(false)),
                ScriptType::Bool,
                fspan,
            )
        };

        match pattern {
            Pattern::Wildcard(_) | Pattern::Unit(_) => on_match,
            Pattern::Binding { span: pat_span, .. } => {
                let target_local = bindings.next().expect("binding local allocated");
                let subj_ref = self.alloc_expression(
                    HirExprKind::Local(subject_local),
                    subject_type.clone(),
                    *pat_span,
                );
                let let_stmt = self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Let {
                        local: target_local,
                        value: subj_ref,
                        commit: None,
                    },
                    span: *pat_span,
                });
                let tail_stmt = self.arena.alloc(HirStmt {
                    kind: HirStmtKind::Expr(on_match),
                    span,
                });
                let block = self.arena.alloc(HirBlock {
                    statements: self.arena.alloc_slice_copy(&[let_stmt, tail_stmt]),
                    span: *pat_span,
                });
                self.alloc_inline_block(block, ScriptType::Bool, *pat_span)
            }
            Pattern::Null(pat_span) => {
                if let Some((type_name, variants)) = self.enum_shape(subject_type) {
                    let subj_ref = self.alloc_expression(
                        HirExprKind::Local(subject_local),
                        subject_type.clone(),
                        *pat_span,
                    );
                    let match_block = make_bool_block(self, on_match, *pat_span);
                    let fail_expr = make_false(self, *pat_span);
                    let fail_block = make_bool_block(self, fail_expr, *pat_span);
                    let mut arms = Vec::with_capacity(variants.len());
                    for variant_name in variants.keys() {
                        let body = if variant_name == "none" {
                            match_block
                        } else {
                            fail_block
                        };
                        arms.push(HirWhenArm {
                            variant: self.symbol(variant_name),
                            bindings: &[],
                            body,
                        });
                    }
                    return self.alloc_expression(
                        HirExprKind::When {
                            value: subj_ref,
                            type_name,
                            arms: self.arena.alloc_slice_copy(&arms),
                        },
                        ScriptType::Bool,
                        *pat_span,
                    );
                }
                let subj_ref = self.alloc_expression(
                    HirExprKind::Local(subject_local),
                    subject_type.clone(),
                    *pat_span,
                );
                let null_target = self
                    .arena
                    .alloc(ScriptType::Optional(Box::new(ScriptType::Never)));
                let cond = self.alloc_expression(
                    HirExprKind::Cast {
                        value: subj_ref,
                        target: null_target,
                        mode: CastMode::Is,
                    },
                    ScriptType::Bool,
                    *pat_span,
                );
                let then_block = make_bool_block(self, on_match, *pat_span);
                let fail_expr = make_false(self, *pat_span);
                let else_block = make_bool_block(self, fail_expr, *pat_span);
                self.alloc_expression(
                    HirExprKind::If {
                        condition: cond,
                        then_block,
                        else_block,
                    },
                    ScriptType::Bool,
                    *pat_span,
                )
            }
            Pattern::Bool(val, pat_span) => {
                let lit = self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::Bool(*val)),
                    ScriptType::Bool,
                    *pat_span,
                );
                self.lower_literal_pattern_check(
                    subject_local,
                    subject_type,
                    lit,
                    on_match,
                    *pat_span,
                )
            }
            Pattern::Int(val, pat_span) => {
                let lit = if *subject_type == ScriptType::UInt && *val >= 0 {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::UInt(*val as u64)),
                        ScriptType::UInt,
                        *pat_span,
                    )
                } else {
                    self.alloc_expression(
                        HirExprKind::Literal(HirLiteral::Int(*val)),
                        ScriptType::Int,
                        *pat_span,
                    )
                };
                self.lower_literal_pattern_check(
                    subject_local,
                    subject_type,
                    lit,
                    on_match,
                    *pat_span,
                )
            }
            Pattern::String(text, pat_span) => {
                let lit = self.alloc_expression(
                    HirExprKind::Literal(HirLiteral::String(self.arena.alloc_str(text))),
                    ScriptType::String,
                    *pat_span,
                );
                self.lower_literal_pattern_check(
                    subject_local,
                    subject_type,
                    lit,
                    on_match,
                    *pat_span,
                )
            }
            Pattern::Tuple { elements, span: pat_span } => {
                let ScriptType::TupleOf(elem_types) = subject_type else {
                    return make_false(self, *pat_span);
                };
                // Reserve binding IDs per element in source order so we can fold right-to-left.
                let mut per_elem_bindings: Vec<Vec<HirLocalId>> = Vec::with_capacity(elements.len());
                for elem in elements {
                    let count = count_pattern_bindings(elem);
                    let mut slice = Vec::with_capacity(count);
                    for _ in 0..count {
                        slice.push(bindings.next().expect("tuple element binding local"));
                    }
                    per_elem_bindings.push(slice);
                }

                let mut cont = on_match;
                for (i, (elem_pat, elem_binds)) in elements
                    .iter()
                    .zip(per_elem_bindings)
                    .enumerate()
                    .rev()
                {
                    if matches!(elem_pat, Pattern::Wildcard(_) | Pattern::Unit(_)) {
                        continue;
                    }
                    let elem_ty = elem_types.get(i).cloned().unwrap_or(ScriptType::Any);
                    let elem_span = elem_pat.span();
                    let subj_ref = self.alloc_expression(
                        HirExprKind::Local(subject_local),
                        subject_type.clone(),
                        elem_span,
                    );
                    let extract = self.alloc_expression(
                        HirExprKind::TupleIndex {
                            object: subj_ref,
                            index: i as u32,
                            safe: false,
                        },
                        elem_ty.clone(),
                        elem_span,
                    );
                    let elem_local = if let Pattern::Binding { .. } = elem_pat {
                        let target = elem_binds.into_iter().next().expect("binding local");
                        let let_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Let {
                                local: target,
                                value: extract,
                                commit: None,
                            },
                            span: elem_span,
                        });
                        let tail_stmt = self.arena.alloc(HirStmt {
                            kind: HirStmtKind::Expr(cont),
                            span: elem_span,
                        });
                        let blk = self.arena.alloc(HirBlock {
                            statements: self.arena.alloc_slice_copy(&[let_stmt, tail_stmt]),
                            span: elem_span,
                        });
                        cont = self.alloc_inline_block(blk, ScriptType::Bool, elem_span);
                        continue;
                    } else {
                        self.declare_hidden_local(elem_ty.clone(), elem_span)
                    };
                    let mut elem_iter = elem_binds.into_iter();
                    let tested = self.lower_pattern_test(
                        elem_local,
                        &elem_ty,
                        elem_pat,
                        &mut elem_iter,
                        cont,
                        elem_span,
                    );
                    let let_stmt = self.arena.alloc(HirStmt {
                        kind: HirStmtKind::Let {
                            local: elem_local,
                            value: extract,
                            commit: None,
                        },
                        span: elem_span,
                    });
                    let tail_stmt = self.arena.alloc(HirStmt {
                        kind: HirStmtKind::Expr(tested),
                        span: elem_span,
                    });
                    let blk = self.arena.alloc(HirBlock {
                        statements: self.arena.alloc_slice_copy(&[let_stmt, tail_stmt]),
                        span: elem_span,
                    });
                    cont = self.alloc_inline_block(blk, ScriptType::Bool, elem_span);
                }
                cont
            }
            Pattern::Variant {
                name,
                payload,
                span: pat_span,
            } => {
                let Some((type_name, variants)) = self.enum_shape(subject_type) else {
                    return make_false(self, *pat_span);
                };
                let Some(fields) = variants.get(name) else {
                    return make_false(self, *pat_span);
                };
                let mut field_locals = Vec::with_capacity(payload.len());
                let mut per_field_bindings: Vec<Vec<HirLocalId>> = Vec::with_capacity(payload.len());
                for (i, sub_pat) in payload.iter().enumerate() {
                    let field_ty = fields.get(i).cloned().unwrap_or(ScriptType::Any);
                    let count = count_pattern_bindings(sub_pat);
                    let mut slice = Vec::with_capacity(count);
                    for _ in 0..count {
                        slice.push(bindings.next().expect("variant payload binding local"));
                    }
                    let local = if let Pattern::Binding { .. } = sub_pat {
                        slice[0]
                    } else {
                        self.declare_hidden_local(field_ty, sub_pat.span())
                    };
                    field_locals.push(local);
                    per_field_bindings.push(slice);
                }

                let mut cont = on_match;
                for (i, (sub_pat, sub_binds)) in payload
                    .iter()
                    .zip(per_field_bindings)
                    .enumerate()
                    .rev()
                {
                    // Direct bindings are already initialized by HirWhenArm.bindings!
                    if matches!(
                        sub_pat,
                        Pattern::Wildcard(_) | Pattern::Unit(_) | Pattern::Binding { .. }
                    ) {
                        continue;
                    }
                    let field_ty = fields.get(i).cloned().unwrap_or(ScriptType::Any);
                    let mut sub_iter = sub_binds.into_iter();
                    cont = self.lower_pattern_test(
                        field_locals[i],
                        &field_ty,
                        sub_pat,
                        &mut sub_iter,
                        cont,
                        sub_pat.span(),
                    );
                }

                let match_block = make_bool_block(self, cont, *pat_span);
                let fail_expr = make_false(self, *pat_span);
                let fail_block = make_bool_block(self, fail_expr, *pat_span);
                let mut hir_arms = Vec::with_capacity(variants.len());
                for variant_name in variants.keys() {
                    if variant_name == name {
                        hir_arms.push(HirWhenArm {
                            variant: self.symbol(variant_name),
                            bindings: self.arena.alloc_slice_copy(&field_locals),
                            body: match_block,
                        });
                    } else {
                        hir_arms.push(HirWhenArm {
                            variant: self.symbol(variant_name),
                            bindings: &[],
                            body: fail_block,
                        });
                    }
                }
                let subj_ref = self.alloc_expression(
                    HirExprKind::Local(subject_local),
                    subject_type.clone(),
                    *pat_span,
                );
                self.alloc_expression(
                    HirExprKind::When {
                        value: subj_ref,
                        type_name,
                        arms: self.arena.alloc_slice_copy(&hir_arms),
                    },
                    ScriptType::Bool,
                    *pat_span,
                )
            }
        }
    }

    fn lower_literal_pattern_check(
        &mut self,
        subject_local: HirLocalId,
        subject_type: &ScriptType,
        literal: &'hir HirExpr<'hir>,
        on_match: &'hir HirExpr<'hir>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        let subj_ref = self.alloc_expression(
            HirExprKind::Local(subject_local),
            subject_type.clone(),
            span,
        );
        let eq = self.alloc_expression(
            HirExprKind::Binary {
                left: subj_ref,
                op: BinaryOp::Equal,
                right: literal,
            },
            ScriptType::Bool,
            span,
        );
        let then_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(on_match),
            span,
        });
        let then_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&[then_stmt]),
            span,
        });
        let false_expr = self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Bool(false)),
            ScriptType::Bool,
            span,
        );
        let else_stmt = self.arena.alloc(HirStmt {
            kind: HirStmtKind::Expr(false_expr),
            span,
        });
        let else_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&[else_stmt]),
            span,
        });
        self.alloc_expression(
            HirExprKind::If {
                condition: eq,
                then_block,
                else_block,
            },
            ScriptType::Bool,
            span,
        )
    }

    fn finite_domain(&mut self, ty: &ScriptType) -> Option<Vec<(PatCtor, Vec<ScriptType>)>> {
        if let Some((_, variants)) = self.enum_shape(ty) {
            return Some(
                variants
                    .into_iter()
                    .map(|(name, fields)| (PatCtor::Variant(name), fields))
                    .collect(),
            );
        }
        match ty {
            ScriptType::TupleOf(elems) => {
                Some(vec![(PatCtor::Tuple(elems.len()), elems.clone())])
            }
            ScriptType::Unit => Some(vec![(PatCtor::Unit, Vec::new())]),
            ScriptType::Bool => Some(vec![
                (PatCtor::Bool(true), Vec::new()),
                (PatCtor::Bool(false), Vec::new()),
            ]),
            _ => None,
        }
    }

    fn ctor_field_types(&mut self, ty: &ScriptType, ctor: &PatCtor) -> Vec<ScriptType> {
        match ctor {
            PatCtor::Variant(name) => self
                .enum_shape(ty)
                .and_then(|(_, mut variants)| variants.remove(name))
                .unwrap_or_default(),
            PatCtor::Tuple(_) => match ty {
                ScriptType::TupleOf(elems) => elems.clone(),
                _ => Vec::new(),
            },
            PatCtor::Unit | PatCtor::Bool(_) | PatCtor::Int(_) | PatCtor::String(_) => Vec::new(),
        }
    }

    fn is_pat_useful(
        &mut self,
        matrix: &[Vec<NormPat>],
        row: &[NormPat],
        types: &[ScriptType],
        depth: usize,
    ) -> bool {
        if depth > 64 {
            return true;
        }
        if row.is_empty() || types.is_empty() {
            return matrix.is_empty();
        }
        let ty = &types[0];
        let rest_types = &types[1..];
        match &row[0] {
            NormPat::Ctor { ctor, args } => {
                let arg_types = self.ctor_field_types(ty, ctor);
                let arity = arg_types.len();
                let specialized: Vec<Vec<NormPat>> = matrix
                    .iter()
                    .filter_map(|r| specialize_row(r, ctor, arity))
                    .collect();
                let mut next_row = Vec::with_capacity(arity + row.len() - 1);
                for i in 0..arity {
                    next_row.push(args.get(i).cloned().unwrap_or(NormPat::Wild));
                }
                next_row.extend_from_slice(&row[1..]);
                let mut next_types = arg_types;
                next_types.extend_from_slice(rest_types);
                self.is_pat_useful(&specialized, &next_row, &next_types, depth + 1)
            }
            NormPat::Wild => {
                let present = collect_head_ctors(matrix);
                if let Some(all_ctors) = self.finite_domain(ty) {
                    let complete =
                        !all_ctors.is_empty() && all_ctors.iter().all(|(c, _)| present.contains(c));
                    if complete {
                        for (ctor, arg_types) in all_ctors {
                            let arity = arg_types.len();
                            let specialized: Vec<Vec<NormPat>> = matrix
                                .iter()
                                .filter_map(|r| specialize_row(r, &ctor, arity))
                                .collect();
                            let mut next_row = vec![NormPat::Wild; arity];
                            next_row.extend_from_slice(&row[1..]);
                            let mut next_types = arg_types;
                            next_types.extend_from_slice(rest_types);
                            if self.is_pat_useful(&specialized, &next_row, &next_types, depth + 1) {
                                return true;
                            }
                        }
                        return false;
                    }
                }
                let default = default_matrix(matrix);
                self.is_pat_useful(&default, &row[1..], rest_types, depth + 1)
            }
        }
    }

    fn find_missing_witness(
        &mut self,
        matrix: &[Vec<NormPat>],
        types: &[ScriptType],
        depth: usize,
    ) -> Option<Vec<NormPat>> {
        if depth > 64 {
            return None;
        }
        if types.is_empty() {
            return matrix.is_empty().then_some(Vec::new());
        }
        let ty = &types[0];
        let rest_types = &types[1..];
        let present = collect_head_ctors(matrix);

        if let Some(all_ctors) = self.finite_domain(ty) {
            if all_ctors.is_empty() {
                return None;
            }
            let complete = all_ctors.iter().all(|(c, _)| present.contains(c));
            if complete {
                for (ctor, arg_types) in all_ctors {
                    let arity = arg_types.len();
                    let specialized: Vec<Vec<NormPat>> = matrix
                        .iter()
                        .filter_map(|r| specialize_row(r, &ctor, arity))
                        .collect();
                    let mut next_types = arg_types;
                    next_types.extend_from_slice(rest_types);
                    if let Some(mut witness) =
                        self.find_missing_witness(&specialized, &next_types, depth + 1)
                    {
                        let rest = witness.split_off(arity);
                        let mut out = Vec::with_capacity(1 + rest.len());
                        out.push(NormPat::Ctor { ctor, args: witness });
                        out.extend(rest);
                        return Some(out);
                    }
                }
                return None;
            }
            let default = default_matrix(matrix);
            if let Some(rest) = self.find_missing_witness(&default, rest_types, depth + 1) {
                let (missing_ctor, arg_types) = all_ctors
                    .into_iter()
                    .find(|(c, _)| !present.contains(c))
                    .expect("incomplete finite domain has missing constructor");
                let mut out = Vec::with_capacity(1 + rest.len());
                out.push(NormPat::Ctor {
                    ctor: missing_ctor,
                    args: vec![NormPat::Wild; arg_types.len()],
                });
                out.extend(rest);
                return Some(out);
            }
            return None;
        }

        let default = default_matrix(matrix);
        let rest = self.find_missing_witness(&default, rest_types, depth + 1)?;
        let mut out = Vec::with_capacity(1 + rest.len());
        out.push(NormPat::Wild);
        out.extend(rest);
        Some(out)
    }

    fn find_missing_witnesses(
        &mut self,
        matrix: &[Vec<NormPat>],
        subject_type: &ScriptType,
        limit: usize,
    ) -> Vec<NormPat> {
        let mut temp = matrix.to_vec();
        let mut out = Vec::new();
        for _ in 0..limit {
            let Some(mut witness) =
                self.find_missing_witness(&temp, std::slice::from_ref(subject_type), 0)
            else {
                break;
            };
            if let Some(first) = witness.pop() {
                temp.push(vec![first.clone()]);
                out.push(first);
            } else {
                break;
            }
        }
        out
    }

    fn lower_type_when(
        &mut self,
        syntax_value: &Expr,
        value: &'hir HirExpr<'hir>,
        subject_type: &ScriptType,
        arms: &[crate::ast::WhenArm],
        tail: super::StatementPosition<'_>,
        span: Span,
    ) -> &'hir HirExpr<'hir> {
        use crate::ast::WhenPattern;

        let expected = match tail {
            super::StatementPosition::Value(expected) => expected,
            _ => None,
        };
        let smart_local = match &syntax_value.kind {
            ExprKind::Ident(ident) => {
                let sym = self.symbol(ident);
                self.resolve_local(sym)
                    .filter(|id| self.can_smart_cast_local(*id))
            }
            _ => None,
        };

        let (subject_arms, subject_nullable) = super::decompose_type(subject_type);
        let subject_wildcard = subject_arms
            .iter()
            .any(|a| matches!(a, ScriptType::Any | ScriptType::TypeParameter(_)));

        let mut covered = vec![false; subject_arms.len()];
        let mut null_covered = !subject_nullable && !subject_wildcard;
        let mut wildcard_covered = false;
        let mut saw_else = false;
        let mut result = ScriptType::Never;

        // Reuse an immutable unrefined local directly; otherwise bind a single
        // synthetic subject local so side-effecting or mutable subjects run once.
        let (subject_local, needs_let_binding) = match value.kind {
            HirExprKind::Local(existing) if !self.locals[existing.0 as usize].mutable => {
                (existing, false)
            }
            _ => {
                self.scopes.push(BTreeMap::new());
                let temp =
                    self.declare_local("__whenSubject", subject_type.clone(), false, value.span);
                self.scopes.pop();
                (temp, true)
            }
        };

        enum LoweredTypeArm<'hir> {
            Conditional(&'hir HirExpr<'hir>, &'hir HirBlock<'hir>, Span),
            Else(&'hir HirBlock<'hir>),
        }

        let mut lowered_arms: Vec<LoweredTypeArm<'hir>> = Vec::with_capacity(arms.len());

        let compute_remaining_type =
            |covered: &[bool], null_covered: bool| -> Option<ScriptType> {
                if subject_wildcard {
                    return Some(subject_type.clone());
                }
                let rem_arms = subject_arms
                    .iter()
                    .zip(covered.iter())
                    .filter_map(|(arm, is_cov)| (!*is_cov).then(|| arm.clone()))
                    .collect::<Vec<_>>();
                let rem_null = subject_nullable && !null_covered;
                if rem_arms.is_empty() && !rem_null {
                    None
                } else if rem_arms.is_empty() && rem_null {
                    Some(subject_type.clone())
                } else {
                    Some(super::assemble_type(rem_arms, rem_null))
                }
            };

        for arm in arms {
            if saw_else {
                self.error("duplicate/unreachable when arm", arm.span);
                continue;
            }
            match &arm.pattern {
                WhenPattern::Else => {
                    saw_else = true;
                    let all_covered = if subject_wildcard {
                        wildcard_covered
                    } else {
                        covered.iter().all(|c| *c) && null_covered
                    };
                    if all_covered {
                        self.error("duplicate/unreachable when arm", arm.span);
                    }
                    let rem_ty = compute_remaining_type(&covered, null_covered);
                    let mut pushed = false;
                    if let (Some(local), Some(narrow_ty)) = (smart_local, rem_ty)
                        && narrow_ty != *subject_type
                    {
                        self.refinements.push(BTreeMap::from([(local, narrow_ty)]));
                        pushed = true;
                    }
                    covered.fill(true);
                    null_covered = true;
                    wildcard_covered = true;

                    self.scopes.push(BTreeMap::new());
                    let body = self.lower_statements(
                        arm.body.statements.iter(),
                        arm.body.span,
                        false,
                        tail,
                    );
                    let ty = self.branch_type(body);
                    if let Some(exp) = expected {
                        self.check_assignment(exp, &ty, arm.span);
                    }
                    result = self.unify_branch_type(
                        result,
                        ty,
                        expected,
                        arm.span,
                        Some("when arms must produce the same type"),
                    );
                    self.scopes.pop();
                    if pushed {
                        self.refinements.pop();
                    }
                    lowered_arms.push(LoweredTypeArm::Else(body));
                }
                WhenPattern::Null => {
                    if !subject_nullable && !subject_wildcard {
                        self.error(
                            "`null` pattern requires an optional or nullable subject",
                            arm.span,
                        );
                        continue;
                    }
                    if !subject_wildcard && null_covered {
                        self.error("duplicate/unreachable when arm", arm.span);
                    }
                    if arm.guard.is_none() {
                        null_covered = true;
                    }

                    self.scopes.push(BTreeMap::new());
                    let guard_hir = arm.guard.as_ref().map(|g| self.lower_condition(g));
                    let body = self.lower_statements(
                        arm.body.statements.iter(),
                        arm.body.span,
                        false,
                        tail,
                    );
                    let ty = self.branch_type(body);
                    if let Some(exp) = expected {
                        self.check_assignment(exp, &ty, arm.span);
                    }
                    result = self.unify_branch_type(
                        result,
                        ty,
                        expected,
                        arm.span,
                        Some("when arms must produce the same type"),
                    );
                    self.scopes.pop();

                    let subj_ref = self.alloc_expression(
                        HirExprKind::Local(subject_local),
                        subject_type.clone(),
                        arm.span,
                    );
                    let null_target = self
                        .arena
                        .alloc(ScriptType::Optional(Box::new(ScriptType::Never)));
                    let mut cond = self.alloc_expression(
                        HirExprKind::Cast {
                            value: subj_ref,
                            target: null_target,
                            mode: CastMode::Is,
                        },
                        ScriptType::Bool,
                        arm.span,
                    );
                    if let Some(guard) = guard_hir {
                        cond = self.alloc_expression(
                            HirExprKind::Binary {
                                left: cond,
                                op: BinaryOp::And,
                                right: guard,
                            },
                            ScriptType::Bool,
                            arm.span,
                        );
                    }
                    lowered_arms.push(LoweredTypeArm::Conditional(cond, body, arm.span));
                }
                WhenPattern::Variant {
                    name: variant_name,
                    payload,
                } => {
                    if variant_name == "none" && payload.is_empty() {
                        if !subject_nullable && !subject_wildcard {
                            self.error(
                                "`.none` pattern requires an optional or nullable subject",
                                arm.span,
                            );
                            continue;
                        }
                        if !subject_wildcard && null_covered {
                            self.error("duplicate/unreachable when arm", arm.span);
                        }
                        if arm.guard.is_none() {
                            null_covered = true;
                        }

                        self.scopes.push(BTreeMap::new());
                        let guard_hir = arm.guard.as_ref().map(|g| self.lower_condition(g));
                        let body = self.lower_statements(
                            arm.body.statements.iter(),
                            arm.body.span,
                            false,
                            tail,
                        );
                        let ty = self.branch_type(body);
                        if let Some(exp) = expected {
                            self.check_assignment(exp, &ty, arm.span);
                        }
                        result = self.unify_branch_type(
                            result,
                            ty,
                            expected,
                            arm.span,
                            Some("when arms must produce the same type"),
                        );
                        self.scopes.pop();

                        let subj_ref = self.alloc_expression(
                            HirExprKind::Local(subject_local),
                            subject_type.clone(),
                            arm.span,
                        );
                        let null_target = self
                            .arena
                            .alloc(ScriptType::Optional(Box::new(ScriptType::Never)));
                        let mut cond = self.alloc_expression(
                            HirExprKind::Cast {
                                value: subj_ref,
                                target: null_target,
                                mode: CastMode::Is,
                            },
                            ScriptType::Bool,
                            arm.span,
                        );
                        if let Some(guard) = guard_hir {
                            cond = self.alloc_expression(
                                HirExprKind::Binary {
                                    left: cond,
                                    op: BinaryOp::And,
                                    right: guard,
                                },
                                ScriptType::Bool,
                                arm.span,
                            );
                        }
                        lowered_arms.push(LoweredTypeArm::Conditional(cond, body, arm.span));
                    } else {
                        self.error(
                            "cannot mix enum variant patterns with `is` type patterns or non-enum `when` subjects",
                            arm.span,
                        );
                    }
                }
                WhenPattern::Tuple { .. } => {
                    self.error(
                        "cannot mix tuple patterns with `is` type patterns",
                        arm.span,
                    );
                }
                WhenPattern::Is { ty: pattern_ty } => {
                    let Some(target) = self.type_from_ast(pattern_ty) else {
                        continue;
                    };
                    self.validate_type_test(subject_type, &target, arm.span);

                    let rem_before = compute_remaining_type(&covered, null_covered)
                        .unwrap_or_else(|| subject_type.clone());
                    let (_, tgt_nullable) = super::decompose_type(&target);
                    let guarded = arm.guard.is_some();

                    if subject_wildcard {
                        if wildcard_covered {
                            self.error("duplicate/unreachable when arm", arm.span);
                        }
                        if !guarded {
                            if target == ScriptType::Any {
                                wildcard_covered = true;
                                null_covered = true;
                            } else if tgt_nullable {
                                null_covered = true;
                            }
                        }
                    } else {
                        let mut newly_covered = false;
                        if tgt_nullable && subject_nullable && !null_covered {
                            if !guarded {
                                null_covered = true;
                            }
                            newly_covered = true;
                        }
                        for (src_arm, is_cov) in subject_arms.iter().zip(covered.iter_mut()) {
                            if !*is_cov {
                                if target.accepts(src_arm) {
                                    if !guarded {
                                        *is_cov = true;
                                    }
                                    newly_covered = true;
                                } else if super::types_can_overlap_at_runtime(src_arm, &target) {
                                    // Partial arm match (e.g. `is String` against `TextTemplate`
                                    // or `is .{ a: Int }` against `Map<String, Any>`): reachable,
                                    // though it does not exhaustively cover `src_arm`.
                                    newly_covered = true;
                                }
                            }
                        }
                        if !newly_covered {
                            self.error("duplicate/unreachable when arm", arm.span);
                        }
                    }

                    let mut pushed = false;
                    if let Some(local) = smart_local {
                        let narrowed = super::narrow_positive(&rem_before, &target)
                            .unwrap_or_else(|| target.clone());
                        self.refinements.push(BTreeMap::from([(local, narrowed)]));
                        pushed = true;
                    }

                    self.scopes.push(BTreeMap::new());
                    let (guard_hir, guard_refinements) = if let Some(guard) = &arm.guard {
                        let (truthy, _) = self.condition_refinements(guard);
                        (Some(self.lower_condition(guard)), truthy)
                    } else {
                        (None, BTreeMap::new())
                    };
                    let pushed_guard_ref = !guard_refinements.is_empty();
                    if pushed_guard_ref {
                        self.refinements.push(guard_refinements);
                    }
                    let body = self.lower_statements(
                        arm.body.statements.iter(),
                        arm.body.span,
                        false,
                        tail,
                    );
                    let ty = self.branch_type(body);
                    if let Some(exp) = expected {
                        self.check_assignment(exp, &ty, arm.span);
                    }
                    result = self.unify_branch_type(
                        result,
                        ty,
                        expected,
                        arm.span,
                        Some("when arms must produce the same type"),
                    );
                    if pushed_guard_ref {
                        self.refinements.pop();
                    }
                    self.scopes.pop();
                    if pushed {
                        self.refinements.pop();
                    }

                    let subj_ref = self.alloc_expression(
                        HirExprKind::Local(subject_local),
                        subject_type.clone(),
                        arm.span,
                    );
                    let mut cond = self.alloc_expression(
                        HirExprKind::Cast {
                            value: subj_ref,
                            target: self.arena.alloc(target),
                            mode: CastMode::Is,
                        },
                        ScriptType::Bool,
                        arm.span,
                    );
                    if let Some(guard) = guard_hir {
                        cond = self.alloc_expression(
                            HirExprKind::Binary {
                                left: cond,
                                op: BinaryOp::And,
                                right: guard,
                            },
                            ScriptType::Bool,
                            arm.span,
                        );
                    }
                    lowered_arms.push(LoweredTypeArm::Conditional(cond, body, arm.span));
                }
            }
        }

        if subject_wildcard {
            if !wildcard_covered {
                self.error("non-exhaustive when; missing else", span);
            }
        } else {
            let mut missing = subject_arms
                .iter()
                .zip(covered.iter())
                .filter_map(|(arm, is_cov)| {
                    (!*is_cov).then(|| super::format_type_for_diagnostic(self, arm))
                })
                .collect::<Vec<_>>();
            if subject_nullable && !null_covered {
                missing.push("null".to_owned());
            }
            if !missing.is_empty() {
                self.error(
                    format!("non-exhaustive when; missing {}", missing.join(", ")),
                    span,
                );
            }
        }

        let unreachable_block = |this: &mut Self, blk_span: Span| -> &'hir HirBlock<'hir> {
            let unit = this.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Unit,
                blk_span,
            );
            let never =
                this.alloc_expression(HirExprKind::GuardNever(unit), ScriptType::Never, blk_span);
            let stmt = this.arena.alloc(HirStmt {
                kind: HirStmtKind::Expr(never),
                span: blk_span,
            });
            this.arena.alloc(HirBlock {
                statements: this.arena.alloc_slice_copy(&[stmt]),
                span: blk_span,
            })
        };

        let mut chain_block: Option<&'hir HirBlock<'hir>> = None;
        for arm in lowered_arms.into_iter().rev() {
            match arm {
                LoweredTypeArm::Else(body) => {
                    chain_block = Some(self.inject_optional_tail(body, &result));
                }
                LoweredTypeArm::Conditional(cond, body, arm_span) => {
                    let then_block = self.inject_optional_tail(body, &result);
                    let else_block =
                        chain_block.unwrap_or_else(|| unreachable_block(self, span));
                    let if_expr = self.alloc_expression(
                        HirExprKind::If {
                            condition: cond,
                            then_block,
                            else_block,
                        },
                        result.clone(),
                        arm_span,
                    );
                    let stmt = self.arena.alloc(HirStmt {
                        kind: HirStmtKind::Expr(if_expr),
                        span: arm_span,
                    });
                    chain_block = Some(self.arena.alloc(HirBlock {
                        statements: self.arena.alloc_slice_copy(&[stmt]),
                        span: arm_span,
                    }));
                }
            }
        }

        let final_chain = chain_block.unwrap_or_else(|| unreachable_block(self, span));
        if !needs_let_binding {
            if let [HirStmt {
                kind: HirStmtKind::Expr(expr),
                ..
            }] = final_chain.statements
            {
                return expr;
            }
        }

        let mut wrapper_stmts = Vec::with_capacity(1 + final_chain.statements.len());
        if needs_let_binding {
            wrapper_stmts.push(self.arena.alloc(HirStmt {
                kind: HirStmtKind::Let {
                    local: subject_local,
                    value,
                    commit: None,
                },
                span: value.span,
            }));
        }
        wrapper_stmts.extend_from_slice(final_chain.statements);
        let then_block = self.arena.alloc(HirBlock {
            statements: self.arena.alloc_slice_copy(&wrapper_stmts),
            span,
        });
        let else_block = unreachable_block(self, span);
        let cond_true = self.alloc_expression(
            HirExprKind::Literal(HirLiteral::Bool(true)),
            ScriptType::Bool,
            span,
        );
        self.alloc_expression(
            HirExprKind::If {
                condition: cond_true,
                then_block,
                else_block,
            },
            result,
            span,
        )
    }

    pub(super) fn lower_enum_constructor(
        &mut self,
        expression: &Expr,
        expected: Option<&ScriptType>,
    ) -> Option<&'hir HirExpr<'hir>> {
        let (callee, args, type_args, trailing) = match &expression.kind {
            ExprKind::Call {
                callee,
                arguments,
                type_arguments,
                trailing_block,
            } => (
                callee.as_ref(),
                arguments.as_slice(),
                type_arguments.as_slice(),
                trailing_block.is_some(),
            ),
            _ => (expression, &[][..], &[][..], false),
        };
        let (variant, ty) = match &callee.kind {
            ExprKind::Symbol(variant) => match expected {
                Some(ty @ ScriptType::Optional(_)) => {
                    // A selector can target the wrapped native type, e.g.
                    // camera(.canvas). Only claim actual Optional variants.
                    if !self.enum_shape(ty)?.1.contains_key(variant) {
                        return None;
                    }
                    (variant.clone(), ty.clone())
                }
                Some(ty @ ScriptType::Enum { .. }) => (variant.clone(), ty.clone()),
                _ => return None,
            },
            ExprKind::Member {
                object,
                name: variant,
            } => {
                let ExprKind::Ident(owner) = &object.kind else {
                    return None;
                };
                if self.symbols.get(owner).is_some_and(|symbol| {
                    self.resolve_local(symbol).is_some() || self.global_names.contains_key(&symbol)
                }) {
                    return None;
                }
                if self.enum_declaration(owner).is_none()
                    && !self
                        .manifest
                        .is_some_and(|manifest| manifest.native_enum(owner).is_some())
                {
                    return None;
                }
                let arguments = type_args
                    .iter()
                    .filter_map(|ty| self.type_from_ast(ty))
                    .collect::<Vec<_>>();
                let ty = if type_args.is_empty() {
                    match expected {
                        Some(ty @ ScriptType::Enum { name, .. })
                            if self.symbols.manifest().resolve(*name) == Some(owner.as_str()) =>
                        {
                            ty.clone()
                        }
                        Some(ty @ ScriptType::Optional(_)) if owner == "Optional" => ty.clone(),
                        _ => self.instantiate_named_type(owner, &arguments, expression.span)?,
                    }
                } else {
                    self.instantiate_named_type(owner, &arguments, expression.span)?
                };
                (variant.clone(), ty)
            }
            _ => return None,
        };
        let Some((name, variants)) = self.enum_shape(&ty) else {
            return None;
        };
        let Some(fields) = variants.get(&variant) else {
            let owner = self.types.intern(ty.clone());
            let member = self.symbol(&variant);
            let getter = self.symbol(&format!("get#{variant}"));
            if self.static_methods.contains_key(&(owner, member))
                || self.static_methods.contains_key(&(owner, getter))
            {
                return None;
            }
            self.error(format!("enum has no variant `{variant}`"), expression.span);
            return Some(self.alloc_expression(
                HirExprKind::Literal(HirLiteral::Unit),
                ScriptType::Any,
                expression.span,
            ));
        };
        for arg in args {
            if let Some(label) = &arg.label {
                self.error(
                    format!(
                        "tuple enum variant `{variant}` does not accept labeled arguments (got `{label}:`)"
                    ),
                    arg.span,
                );
            }
        }
        if trailing || fields.len() != args.len() {
            self.error(
                format!(
                    "variant `{variant}` expects {} payload arguments",
                    fields.len()
                ),
                expression.span,
            );
        }
        let mut values = Vec::new();
        for (arg, expected) in args.iter().zip(fields) {
            let value = self.lower_expression_expected(&arg.value, Some(expected));
            self.check_assignment(expected, &self.expression_type(value).clone(), arg.span);
            values.push(value);
        }
        if matches!(ty, ScriptType::Optional(_)) {
            let kind = match values.first() {
                Some(value) => HirExprKind::OptionalSome(value),
                None => HirExprKind::Literal(HirLiteral::Null),
            };
            return Some(self.alloc_expression(kind, ty, expression.span));
        }
        let type_name = name;
        let variant = self.symbol(&variant);
        Some(self.alloc_expression(
            HirExprKind::Variant {
                type_name,
                variant,
                values: self.arena.alloc_slice_copy(&values),
            },
            ty,
            expression.span,
        ))
    }
}

fn is_simple_flat_enum_when(arms: &[crate::ast::WhenArm]) -> bool {
    arms.iter().all(|arm| {
        if arm.guard.is_some() {
            return false;
        }
        match &arm.pattern {
            WhenPattern::Else | WhenPattern::Null => true,
            WhenPattern::Variant { payload, .. } => payload
                .iter()
                .all(|p| matches!(p, Pattern::Wildcard(_) | Pattern::Binding { .. })),
            WhenPattern::Tuple { .. } | WhenPattern::Is { .. } => false,
        }
    })
}

#[derive(Clone, Debug)]
enum NormPat {
    Wild,
    Ctor { ctor: PatCtor, args: Vec<NormPat> },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PatCtor {
    Variant(String),
    Tuple(usize),
    Unit,
    Bool(bool),
    Int(i64),
    String(String),
}

fn pattern_to_norm(pattern: &Pattern) -> NormPat {
    match pattern {
        Pattern::Wildcard(_) | Pattern::Binding { .. } => NormPat::Wild,
        Pattern::Null(_) => NormPat::Ctor {
            ctor: PatCtor::Variant("none".to_owned()),
            args: Vec::new(),
        },
        Pattern::Unit(_) => NormPat::Ctor {
            ctor: PatCtor::Unit,
            args: Vec::new(),
        },
        Pattern::Bool(v, _) => NormPat::Ctor {
            ctor: PatCtor::Bool(*v),
            args: Vec::new(),
        },
        Pattern::Int(v, _) => NormPat::Ctor {
            ctor: PatCtor::Int(*v),
            args: Vec::new(),
        },
        Pattern::String(v, _) => NormPat::Ctor {
            ctor: PatCtor::String(v.clone()),
            args: Vec::new(),
        },
        Pattern::Tuple { elements, .. } => NormPat::Ctor {
            ctor: PatCtor::Tuple(elements.len()),
            args: elements.iter().map(pattern_to_norm).collect(),
        },
        Pattern::Variant { name, payload, .. } => NormPat::Ctor {
            ctor: PatCtor::Variant(name.clone()),
            args: payload.iter().map(pattern_to_norm).collect(),
        },
    }
}

fn when_pattern_to_norm(pattern: &WhenPattern) -> NormPat {
    match pattern {
        WhenPattern::Else => NormPat::Wild,
        WhenPattern::Null => NormPat::Ctor {
            ctor: PatCtor::Variant("none".to_owned()),
            args: Vec::new(),
        },
        WhenPattern::Variant { name, payload } => NormPat::Ctor {
            ctor: PatCtor::Variant(name.clone()),
            args: payload.iter().map(pattern_to_norm).collect(),
        },
        WhenPattern::Tuple { elements } => {
            if elements.is_empty() {
                NormPat::Ctor {
                    ctor: PatCtor::Unit,
                    args: Vec::new(),
                }
            } else {
                NormPat::Ctor {
                    ctor: PatCtor::Tuple(elements.len()),
                    args: elements.iter().map(pattern_to_norm).collect(),
                }
            }
        }
        WhenPattern::Is { .. } => NormPat::Wild,
    }
}

fn when_pattern_to_ast_pattern(pattern: &WhenPattern, span: Span) -> Pattern {
    match pattern {
        WhenPattern::Else | WhenPattern::Is { .. } => Pattern::Wildcard(span),
        WhenPattern::Null => Pattern::Null(span),
        WhenPattern::Variant { name, payload } => Pattern::Variant {
            name: name.clone(),
            payload: payload.clone(),
            span,
        },
        WhenPattern::Tuple { elements } => {
            if elements.is_empty() {
                Pattern::Unit(span)
            } else {
                Pattern::Tuple {
                    elements: elements.clone(),
                    span,
                }
            }
        }
    }
}

fn count_pattern_bindings(pattern: &Pattern) -> usize {
    let mut count = 0;
    pattern.for_each_binding(|_, _, _| count += 1);
    count
}

fn specialize_row(row: &[NormPat], ctor: &PatCtor, arity: usize) -> Option<Vec<NormPat>> {
    let first = row.first()?;
    match first {
        NormPat::Ctor { ctor: c, args } if c == ctor => {
            let mut out = Vec::with_capacity(arity + row.len() - 1);
            for i in 0..arity {
                out.push(args.get(i).cloned().unwrap_or(NormPat::Wild));
            }
            out.extend_from_slice(&row[1..]);
            Some(out)
        }
        NormPat::Ctor { .. } => None,
        NormPat::Wild => {
            let mut out = vec![NormPat::Wild; arity];
            out.extend_from_slice(&row[1..]);
            Some(out)
        }
    }
}

fn default_matrix(matrix: &[Vec<NormPat>]) -> Vec<Vec<NormPat>> {
    matrix
        .iter()
        .filter_map(|row| match row.first() {
            Some(NormPat::Wild) => Some(row[1..].to_vec()),
            _ => None,
        })
        .collect()
}

fn collect_head_ctors(matrix: &[Vec<NormPat>]) -> BTreeSet<PatCtor> {
    let mut present = BTreeSet::new();
    for row in matrix {
        if let Some(NormPat::Ctor { ctor, .. }) = row.first() {
            present.insert(ctor.clone());
        }
    }
    present
}

fn format_top_witness(pat: &NormPat) -> String {
    match pat {
        NormPat::Wild => "else".to_owned(),
        other => format_norm_pat(other),
    }
}

fn format_norm_pat(pat: &NormPat) -> String {
    match pat {
        NormPat::Wild => "_".to_owned(),
        NormPat::Ctor { ctor, args } => match ctor {
            PatCtor::Variant(name) => {
                if args.is_empty() {
                    format!(".{name}")
                } else {
                    let inner = args
                        .iter()
                        .map(format_norm_pat)
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(".{name}({inner})")
                }
            }
            PatCtor::Tuple(_) => {
                if args.len() == 1 {
                    format!("({},)", format_norm_pat(&args[0]))
                } else {
                    let inner = args
                        .iter()
                        .map(format_norm_pat)
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("({inner})")
                }
            }
            PatCtor::Unit => "()".to_owned(),
            PatCtor::Bool(v) => v.to_string(),
            PatCtor::Int(v) => v.to_string(),
            PatCtor::String(v) => format!("{v:?}"),
        },
    }
}
