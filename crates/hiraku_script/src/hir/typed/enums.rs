//! Generic enum construction and exhaustive match lowering.
use super::{
    HirBlock, HirExpr, HirExprKind, HirLiteral, HirStmt, HirStmtKind, HirWhenArm, Lowerer,
};
use crate::{CastMode, Expr, ExprKind, ScriptType, Span, Stmt, SymbolId};
use std::collections::BTreeMap;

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
        use crate::ast::WhenPattern;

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

        if let Some((name, variants)) = enum_info
            && !has_is_arm
        {
            return self.lower_enum_when(
                syntax_value,
                value,
                &subject_type,
                name,
                &variants,
                arms,
                tail,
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
        let is_optional_subject = matches!(subject_type, ScriptType::Optional(_));

        let mut seen = std::collections::BTreeSet::new();
        let mut saw_else = false;
        let mut lowered: Vec<(SymbolId, &'hir [ super::HirLocalId ], &'hir HirBlock<'hir>)> =
            Vec::new();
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
                    bindings: arm_bindings,
                } => {
                    if !seen.insert(variant_name.clone()) {
                        self.error("duplicate/unreachable when arm", arm.span);
                    }
                    let Some(fields) = variants.get(variant_name) else {
                        self.error(format!("unknown variant `{variant_name}`"), arm.span);
                        continue;
                    };
                    if fields.len() != arm_bindings.len() {
                        self.error(
                            format!("pattern expects {} payload bindings", fields.len()),
                            arm.span,
                        );
                    }
                    self.scopes.push(BTreeMap::new());
                    let mut names = std::collections::BTreeSet::new();
                    let bindings = arm_bindings
                        .iter()
                        .zip(fields)
                        .enumerate()
                        .map(|(i, (n, ty))| {
                            if n != "_" && !names.insert(n.clone()) {
                                self.error("duplicate pattern binding", arm.span);
                            }
                            let n = if n == "_" {
                                format!("__discard#{i}")
                            } else {
                                n.clone()
                            };
                            self.declare_local(&n, ty.clone(), false, arm.span)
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
                WhenPattern::Is { .. } => unreachable!("handled by lower_type_when"),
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

        // Reuse an unrefined local directly; otherwise bind a single synthetic
        // subject local so side-effecting subject expressions run exactly once.
        let (subject_local, needs_let_binding) = match value.kind {
            HirExprKind::Local(existing) => (existing, false),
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
                    null_covered = true;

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

                    let subj_ref = self.alloc_expression(
                        HirExprKind::Local(subject_local),
                        subject_type.clone(),
                        arm.span,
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
                        arm.span,
                    );
                    lowered_arms.push(LoweredTypeArm::Conditional(cond, body, arm.span));
                }
                WhenPattern::Variant {
                    name: variant_name,
                    bindings: arm_bindings,
                } => {
                    if variant_name == "none" && arm_bindings.is_empty() {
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
                        null_covered = true;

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

                        let subj_ref = self.alloc_expression(
                            HirExprKind::Local(subject_local),
                            subject_type.clone(),
                            arm.span,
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
                            arm.span,
                        );
                        lowered_arms.push(LoweredTypeArm::Conditional(cond, body, arm.span));
                    } else {
                        self.error(
                            "cannot mix enum variant patterns with `is` type patterns or non-enum `when` subjects",
                            arm.span,
                        );
                    }
                }
                WhenPattern::Is { ty: pattern_ty } => {
                    let Some(target) = self.type_from_ast(pattern_ty) else {
                        continue;
                    };
                    self.validate_type_test(subject_type, &target, arm.span);

                    let rem_before = compute_remaining_type(&covered, null_covered)
                        .unwrap_or_else(|| subject_type.clone());
                    let (_, tgt_nullable) = super::decompose_type(&target);

                    if subject_wildcard {
                        if wildcard_covered {
                            self.error("duplicate/unreachable when arm", arm.span);
                        }
                        if target == ScriptType::Any {
                            wildcard_covered = true;
                            null_covered = true;
                        } else if tgt_nullable {
                            null_covered = true;
                        }
                    } else {
                        let mut newly_covered = false;
                        if tgt_nullable && subject_nullable && !null_covered {
                            null_covered = true;
                            newly_covered = true;
                        }
                        for (src_arm, is_cov) in subject_arms.iter().zip(covered.iter_mut()) {
                            if !*is_cov {
                                if target.accepts(src_arm) {
                                    *is_cov = true;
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

                    let subj_ref = self.alloc_expression(
                        HirExprKind::Local(subject_local),
                        subject_type.clone(),
                        arm.span,
                    );
                    let cond = self.alloc_expression(
                        HirExprKind::Cast {
                            value: subj_ref,
                            target: self.arena.alloc(target),
                            mode: CastMode::Is,
                        },
                        ScriptType::Bool,
                        arm.span,
                    );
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
