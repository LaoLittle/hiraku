//! Flow-sensitive type inference and low-noise type & parameter inlay hint emission.

use std::collections::{BTreeMap, BTreeSet};

use hiraku_script::{
    Argument, BinaryOp, Block, BoundCall, CastMode, Expr, ExprKind, FunctionParameter, IfLetClause,
    NumberUnit, Pattern, Stmt, TypeExpr, WhenPattern,
    ast::TuplePattern,
    bind_call_shape,
    cst::{SyntaxToken, SyntaxTree},
    lex::TokenKind,
    span::Span,
    split_call_arguments,
};

use crate::{
    completion::resolve_module_ref,
    inlay_hints::{InlayHint, InlayHintConfig, InlayHintKind},
    scope::block_always_exits,
    strings::scan_string_interpolations,
};

use super::{
    IndexOpSite,
    catalog::{CallableSig, TypeCatalog, is_synthetic_param_name},
    types::{
        InferredType, PrimitiveTy, from_type_expr, is_spellable_surface_type, merge_two_types,
        short_type_name, type_accepts, unify_generic,
    },
};

#[derive(Clone, Debug)]
struct BindingEntry {
    base: InferredType,
    narrowed: Option<InferredType>,
    is_global_var: bool,
}

impl BindingEntry {
    fn effective(&self) -> &InferredType {
        self.narrowed.as_ref().unwrap_or(&self.base)
    }
}

#[derive(Clone, Default)]
struct TypeEnv {
    vars: BTreeMap<String, BindingEntry>,
    implicit_receiver: Option<InferredType>,
    enclosing_return_type: Option<InferredType>,
}

impl TypeEnv {
    fn insert(&mut self, name: impl Into<String>, ty: InferredType, is_global_var: bool) {
        let name = name.into();
        if name == "_" || name == "<error>" || name.is_empty() {
            return;
        }
        self.vars.insert(
            name,
            BindingEntry {
                base: ty,
                narrowed: None,
                is_global_var,
            },
        );
    }

    fn get(&self, name: &str) -> Option<&InferredType> {
        self.vars.get(name).map(BindingEntry::effective)
    }

    fn invalidate_narrowing(&mut self, name: &str) {
        if let Some(entry) = self.vars.get_mut(name) {
            entry.narrowed = None;
        }
    }
}

#[derive(Clone, Debug)]
enum Narrowing {
    Is(InferredType),
    Not(InferredType),
    NonNull,
    IsNull,
}

type Refinements = Vec<(String, Narrowing)>;

pub(super) struct HintEngine<'a> {
    pub tree: &'a SyntaxTree,
    pub orig_source: &'a str,
    pub non_trivia: Vec<&'a SyntaxToken>,
    pub current_module: Option<&'a str>,
    pub catalog: &'a TypeCatalog,
    pub imported_members: &'a BTreeMap<String, String>,
    pub index_ops: &'a BTreeMap<usize, IndexOpSite>,
    pub recovered_paren_lambdas: &'a BTreeSet<usize>,
    pub config: InlayHintConfig,
    pub base_offset: usize,
    pub spellable_cache: BTreeMap<String, bool>,
    pub hints: Vec<InlayHint>,
    pub emit_enabled: bool,
}

impl<'a> HintEngine<'a> {
    pub(super) fn run(&mut self, statements: &[Stmt]) {
        let mut env = TypeEnv::default();

        // Pre-seed all declared globals from catalog (`global let x: Int = ...`).
        for (gname, gty) in &self.catalog.globals {
            env.insert(gname.clone(), gty.clone(), true);
        }

        // Pre-infer unannotated top-level `global let` / `global var` bindings without emitting
        // hints so functions declared above a `global let` still resolve its inferred type.
        let saved_emit = self.emit_enabled;
        self.emit_enabled = false;
        for stmt in statements {
            if let Stmt::Global {
                mutable,
                name,
                type_annotation: None,
                value: Some(val),
                ..
            } = stmt
            {
                let mut scratch = env.clone();
                let ty = self.infer_expr(val, None, &mut scratch);
                if !matches!(ty, InferredType::Unknown) {
                    env.insert(name.clone(), ty, *mutable);
                }
            }
        }
        self.emit_enabled = saved_emit;

        // Main single-pass statement walk.
        self.walk_statements(statements, &mut env, None);
    }

    fn emit_type_hint(
        &mut self,
        local_offset: usize,
        ty: &InferredType,
        can_insert_syntax: bool,
        origin_tooltip: Option<String>,
    ) {
        if !self.emit_enabled || !self.config.allows(InlayHintKind::Type) || ty.should_suppress() {
            return;
        }
        let doc_offset = self.base_offset + local_offset;
        if doc_offset > self.orig_source.len() || !self.orig_source.is_char_boundary(doc_offset) {
            return;
        }
        let disp = ty.display();
        let label = format!(": {disp}");
        let insert_text = (can_insert_syntax
            && is_spellable_surface_type(
                ty,
                &self.catalog.in_scope_types,
                &mut self.spellable_cache,
            ))
        .then(|| label.clone());
        let tooltip = origin_tooltip.or_else(|| Some(format!("Inferred type `{disp}`")));
        self.hints.push(InlayHint {
            offset: doc_offset,
            label,
            kind: InlayHintKind::Type,
            padding_left: false,
            padding_right: false,
            tooltip,
            insert_text,
        });
    }

    fn emit_param_hint(
        &mut self,
        local_offset: usize,
        param_name: &str,
        param_ty_display: &str,
        callable_qname: &str,
        can_insert: bool,
    ) {
        if !self.emit_enabled || !self.config.allows(InlayHintKind::Parameter) {
            return;
        }
        let doc_offset = self.base_offset + local_offset;
        if doc_offset > self.orig_source.len() || !self.orig_source.is_char_boundary(doc_offset) {
            return;
        }
        let label = format!("{param_name}: ");
        let insert_text = can_insert.then(|| label.clone());
        let tooltip = if param_ty_display.is_empty() || param_ty_display == "Unknown" {
            Some(format!("Parameter `{param_name}` of `{callable_qname}`"))
        } else {
            Some(format!(
                "`{param_name}: {param_ty_display}` — `{callable_qname}`"
            ))
        };
        self.hints.push(InlayHint {
            offset: doc_offset,
            label,
            kind: InlayHintKind::Parameter,
            padding_left: false,
            padding_right: false,
            tooltip,
            insert_text,
        });
    }

    fn walk_statements(
        &mut self,
        statements: &[Stmt],
        env: &mut TypeEnv,
        tail_expected: Option<&InferredType>,
    ) -> InferredType {
        let mut last_ty = InferredType::Unit;
        let len = statements.len();
        for (idx, stmt) in statements.iter().enumerate() {
            let is_tail = idx + 1 == len;
            match stmt {
                Stmt::Let {
                    name,
                    type_annotation,
                    value,
                    span,
                    ..
                } => {
                    let explicit_ty = type_annotation
                        .as_ref()
                        .map(|t| from_type_expr(t, env.vars.get("self").map(|e| &e.base), &self.catalog.aliases, 0));
                    let val_ty = self.infer_expr(value, explicit_ty.as_ref(), env);
                    let bound_ty = explicit_ty.clone().unwrap_or_else(|| val_ty.clone());

                    if type_annotation.is_none()
                        && name != "_"
                        && name != "<error>"
                        && !is_direct_typed_struct_literal(value)
                        && let Some(name_end) =
                            self.find_let_binding_name_end(*span, value.span.start, name)
                    {
                        self.emit_type_hint(name_end, &val_ty, true, None);
                    }

                    env.insert(name.clone(), bound_ty, false);
                    last_ty = InferredType::Unit;
                }
                Stmt::LetTuple {
                    pattern,
                    type_annotation,
                    value,
                    ..
                } => {
                    let explicit_ty = type_annotation.as_ref().map(|t| {
                        from_type_expr(
                            t,
                            env.vars.get("self").map(|e| &e.base),
                            &self.catalog.aliases,
                            0,
                        )
                    });
                    let rhs_ty = self.infer_expr(value, explicit_ty.as_ref(), env);
                    let bound_ty = explicit_ty.unwrap_or(rhs_ty);
                    self.bind_tuple_pattern(pattern, &bound_ty, type_annotation.is_none(), env);
                    last_ty = InferredType::Unit;
                }
                Stmt::Global {
                    mutable,
                    name,
                    type_annotation,
                    value,
                    span,
                } => {
                    let explicit_ty = type_annotation
                        .as_ref()
                        .map(|t| from_type_expr(t, None, &self.catalog.aliases, 0));
                    let val_ty = value
                        .as_ref()
                        .map(|v| self.infer_expr(v, explicit_ty.as_ref(), env));
                    let bound_ty = explicit_ty
                        .clone()
                        .or_else(|| val_ty.clone())
                        .unwrap_or(InferredType::Unknown);

                    if type_annotation.is_none()
                        && name != "_"
                        && name != "<error>"
                        && let (Some(v), Some(v_ty)) = (value.as_ref(), val_ty.as_ref())
                        && !is_direct_typed_struct_literal(v)
                        && let Some(name_end) =
                            self.find_let_binding_name_end(*span, v.span.start, name)
                    {
                        self.emit_type_hint(name_end, v_ty, true, None);
                    }

                    env.insert(name.clone(), bound_ty, *mutable);
                    last_ty = InferredType::Unit;
                }
                Stmt::LetDestructure { names, value, .. } => {
                    let rhs_ty = self.infer_expr(value, None, env);
                    // Only emit destructuring field hints on struct/record values; NEVER on
                    // `let .{ fnName } = @module` import statements!
                    if !matches!(rhs_ty, InferredType::Module(_)) {
                        for (field_name, field_span) in names {
                            if let Some(fty) = self.lookup_member_field_type(&rhs_ty, field_name) {
                                env.insert(field_name.clone(), fty.clone(), false);
                                if field_name != "_" {
                                    self.emit_type_hint(field_span.end, &fty, false, None);
                                }
                            }
                        }
                    }
                    last_ty = InferredType::Unit;
                }
                Stmt::Function {
                    context_parameters,
                    parameters,
                    return_type,
                    body,
                    ..
                } => {
                    let mut fn_env = env.clone();
                    let self_ty = fn_env.vars.get("self").map(|e| e.base.clone());
                    for p in context_parameters {
                        let pty = p.ty.as_ref().map_or(InferredType::Unknown, |t| {
                            from_type_expr(t, self_ty.as_ref(), &self.catalog.aliases, 0)
                        });
                        fn_env.insert(p.name.clone(), pty, false);
                    }
                    for p in parameters {
                        if p.name == "self" {
                            if let Some(st) = &self_ty {
                                fn_env.insert("self", st.clone(), false);
                            }
                            continue;
                        }
                        if let Some(def_expr) = &p.default {
                            let expected_p = p.ty.as_ref().map(|t| {
                                from_type_expr(t, self_ty.as_ref(), &self.catalog.aliases, 0)
                            });
                            self.infer_expr(def_expr, expected_p.as_ref(), &mut fn_env);
                        }
                        let pty = p.ty.as_ref().map_or(InferredType::Unknown, |t| {
                            from_type_expr(t, self_ty.as_ref(), &self.catalog.aliases, 0)
                        });
                        fn_env.insert(p.name.clone(), pty, false);
                    }
                    let ret_ty = return_type.as_ref().map(|rt| {
                        from_type_expr(rt, self_ty.as_ref(), &self.catalog.aliases, 0)
                    });
                    fn_env.enclosing_return_type = ret_ty.clone();
                    self.walk_statements(&body.statements, &mut fn_env, ret_ty.as_ref());
                    last_ty = InferredType::Unit;
                }
                Stmt::Extend {
                    target, methods, ..
                } => {
                    let self_ty = from_type_expr(target, None, &self.catalog.aliases, 0);
                    let mut ext_env = env.clone();
                    ext_env.insert("self", self_ty.clone(), false);
                    self.walk_statements(methods, &mut ext_env, None);
                    last_ty = InferredType::Unit;
                }
                Stmt::Property {
                    ty,
                    instance,
                    getter,
                    setter,
                    ..
                } => {
                    let self_ty = env.vars.get("self").map(|e| e.base.clone());
                    let prop_ty = from_type_expr(ty, self_ty.as_ref(), &self.catalog.aliases, 0);
                    let mut get_env = env.clone();
                    if !*instance {
                        get_env.vars.remove("self");
                    }
                    get_env.enclosing_return_type = Some(prop_ty.clone());
                    self.walk_statements(&getter.statements, &mut get_env, Some(&prop_ty));
                    if let Some((setter_param, setter_body)) = setter {
                        let mut set_env = env.clone();
                        if !*instance {
                            set_env.vars.remove("self");
                        }
                        set_env.insert(setter_param.clone(), prop_ty, false);
                        set_env.enclosing_return_type = Some(InferredType::Unit);
                        self.walk_statements(&setter_body.statements, &mut set_env, None);
                    }
                    last_ty = InferredType::Unit;
                }
                Stmt::Assign { target, value, .. } => {
                    let base_target_ty = if let ExprKind::Ident(var_name) = &target.kind {
                        env.vars.get(var_name).map(|e| e.base.clone())
                    } else {
                        None
                    };
                    let target_ty = base_target_ty
                        .unwrap_or_else(|| self.infer_expr(target, None, env));
                    let exp = (!matches!(target_ty, InferredType::Unknown)).then_some(&target_ty);
                    let rhs_ty = self.infer_expr(value, exp, env);
                    if let ExprKind::Ident(var_name) = &target.kind {
                        env.invalidate_narrowing(var_name);
                        if matches!(target_ty, InferredType::Unknown)
                            && !matches!(rhs_ty, InferredType::Unknown)
                        {
                            env.insert(var_name.clone(), rhs_ty, false);
                        }
                    }
                    last_ty = InferredType::Unit;
                }
                Stmt::Return { value, .. } => {
                    let exp = env.enclosing_return_type.clone();
                    if let Some(v) = value {
                        self.infer_expr(v, exp.as_ref(), env);
                    }
                    last_ty = InferredType::Never;
                }
                Stmt::While {
                    condition, body, ..
                } => {
                    let (pos_refs, _) = self.condition_refinements(condition, env);
                    self.infer_expr(condition, Some(&InferredType::Primitive(PrimitiveTy::Bool)), env);
                    self.invalidate_assigned_in_block(body, env);
                    let mut body_env = env.clone();
                    Self::apply_refinements(&mut body_env, &pos_refs);
                    self.walk_statements(&body.statements, &mut body_env, None);
                    last_ty = InferredType::Unit;
                }
                Stmt::WhileLet { clauses, body, .. } => {
                    self.invalidate_assigned_in_block(body, env);
                    let mut body_env = env.clone();
                    self.walk_if_let_clauses(clauses, &mut body_env);
                    self.walk_statements(&body.statements, &mut body_env, None);
                    last_ty = InferredType::Unit;
                }
                Stmt::Expr(expr) => {
                    let exp = if is_tail { tail_expected } else { None };
                    last_ty = self.infer_expr(expr, exp, env);

                    // Flow-sensitive early-exit guard narrowing (`if x == null { return }`,
                    // `if let .none = x { return }`):
                    match &expr.kind {
                        ExprKind::If {
                            condition,
                            then_block,
                            else_block,
                        } => {
                            let (pos_refs, neg_refs) = self.condition_refinements(condition, env);
                            let then_exits = block_always_exits(then_block);
                            let else_exits = else_block.as_ref().is_some_and(block_always_exits);
                            if then_exits && !else_exits {
                                Self::apply_refinements(env, &neg_refs);
                            } else if else_exits && !then_exits {
                                Self::apply_refinements(env, &pos_refs);
                            }
                        }
                        ExprKind::IfLet {
                            clauses,
                            then_block,
                            else_block,
                        } => {
                            let (pos_refs, neg_refs) = self.if_let_null_refinements(clauses);
                            let then_exits = block_always_exits(then_block);
                            let else_exits = else_block.as_ref().is_some_and(block_always_exits);
                            if then_exits && !else_exits {
                                Self::apply_refinements(env, &neg_refs);
                            } else if else_exits && !then_exits {
                                Self::apply_refinements(env, &pos_refs);
                            }
                        }
                        _ => {}
                    }
                }
                Stmt::Struct { ty, .. } => {
                    // Walk default field expressions if any contain calls.
                    if let hiraku_script::TypeExprKind::Record(fields) = &ty.kind {
                        for f in fields {
                            if let Some(def) = &f.default {
                                let fty = from_type_expr(&f.ty, None, &self.catalog.aliases, 0);
                                self.infer_expr(def, Some(&fty), env);
                            }
                        }
                    }
                    last_ty = InferredType::Unit;
                }
                Stmt::Break { .. } | Stmt::Continue { .. } => {
                    last_ty = InferredType::Never;
                }
                Stmt::Enum { .. } | Stmt::TypeAlias { .. } | Stmt::Protocol { .. } => {
                    last_ty = InferredType::Unit;
                }
            }
        }
        last_ty
    }

    fn infer_block(
        &mut self,
        block: &Block,
        expected: Option<&InferredType>,
        env: &mut TypeEnv,
    ) -> InferredType {
        let mut child_env = env.clone();
        let ty = self.walk_statements(&block.statements, &mut child_env, expected);
        if block_always_exits(block) {
            return InferredType::Never;
        }
        if block.tail_expression().is_some() {
            ty
        } else {
            InferredType::Unit
        }
    }

    fn infer_expr(
        &mut self,
        expr: &Expr,
        expected: Option<&InferredType>,
        env: &mut TypeEnv,
    ) -> InferredType {
        // Check if this `Expr` is a same-offset rewritten subscript index `items[idx]` -> `items._k`!
        if let Some(idx_site) = self.index_ops.get(&expr.span.end)
            && let ExprKind::Member { object, .. } = &expr.kind
        {
            let obj_ty = self.infer_expr(object, None, env);
            self.inspect_subslice_for_hints(idx_site.inner_span, env);
            return match obj_ty {
                InferredType::List(elem) => *elem,
                InferredType::Map(_, val) => *val,
                InferredType::Tuple(elems) => idx_site
                    .const_index
                    .and_then(|i| elems.get(i).cloned())
                    .unwrap_or(InferredType::Unknown),
                InferredType::Primitive(PrimitiveTy::String) => {
                    InferredType::Primitive(PrimitiveTy::String)
                }
                _ => InferredType::Unknown,
            };
        }

        // Check if this entire expression is a `@module.path` reference (`@common`, `@root.ui.menu`).
        if let Some(mod_name) = self.extract_module_ref_expr(expr) {
            return InferredType::Module(mod_name);
        }

        match &expr.kind {
            ExprKind::Unit => InferredType::Unit,
            ExprKind::Null => InferredType::Null,
            ExprKind::Ellipsis => InferredType::Unknown,
            ExprKind::Bool(_) => InferredType::Primitive(PrimitiveTy::Bool),
            ExprKind::Integer(_) => {
                if matches!(expected, Some(InferredType::Primitive(PrimitiveTy::Float))) {
                    InferredType::Primitive(PrimitiveTy::Float)
                } else {
                    InferredType::Primitive(PrimitiveTy::Int)
                }
            }
            ExprKind::Duration(_) => InferredType::Primitive(PrimitiveTy::Duration),
            ExprKind::Number { unit, .. } => match unit {
                NumberUnit::Scalar => InferredType::Primitive(PrimitiveTy::Float),
            },
            ExprKind::String { .. } => {
                // Scan document-offset `f"{...}"` interpolations directly from `orig_source`
                // (never from `ExprKind::String.interpolations` whose spans clamp to the outer literal).
                let doc_span = Span {
                    start: self.base_offset + expr.span.start,
                    end: self.base_offset + expr.span.end,
                };
                for interp in scan_string_interpolations(self.orig_source, doc_span) {
                    if interp.inner_start < interp.inner_end
                        && interp.inner_start >= self.base_offset
                    {
                        let local_span = Span {
                            start: interp.inner_start - self.base_offset,
                            end: interp.inner_end - self.base_offset,
                        };
                        self.inspect_subslice_for_hints(local_span, env);
                    }
                }
                InferredType::Primitive(PrimitiveTy::String)
            }
            ExprKind::Symbol(variant_name) => {
                if let Some(exp) = expected
                    && matches!(exp, InferredType::Named { .. } | InferredType::Optional(_))
                {
                    return exp.clone();
                }
                if variant_name == "none" {
                    return InferredType::Null;
                }
                self.infer_unique_unit_enum_variant(variant_name)
                    .unwrap_or(InferredType::Primitive(PrimitiveTy::Symbol))
            }
            ExprKind::Ident(name) => {
                if let Some(ty) = env.get(name) {
                    return ty.clone();
                }
                if let Some(target_mod) = self.imported_members.get(name)
                    && let Some(gty) = self
                        .catalog
                        .module_globals
                        .get(&(target_mod.clone(), name.clone()))
                {
                    return gty.clone();
                }
                if let Some(gty) = self.catalog.globals.get(name) {
                    return gty.clone();
                }
                if let Some(cands) = self.catalog.functions.get(name)
                    && let Some(first) = cands.first()
                    && first.type_params.is_empty()
                {
                    return InferredType::Function {
                        contexts: first.context_types.clone(),
                        receiver: None,
                        params: first.params.iter().map(|p| p.ty.clone()).collect(),
                        ret: Box::new(first.return_type.clone()),
                    };
                }
                InferredType::Unknown
            }
            ExprKind::ModuleRef { .. } | ExprKind::ModuleValue(_) => InferredType::Unknown,
            ExprKind::UnaryMinus(inner) => {
                let inner_ty = self.infer_expr(inner, expected, env);
                match &inner_ty {
                    InferredType::Primitive(
                        PrimitiveTy::Int | PrimitiveTy::Float | PrimitiveTy::Duration,
                    ) => inner_ty,
                    _ => {
                        if let Some(head) = inner_ty.head_name(false)
                            && let Some(out) = self.catalog.operator_outputs.get(&(
                                head.to_string(),
                                "Negate".to_string(),
                                None,
                            ))
                        {
                            return out.clone();
                        }
                        inner_ty
                    }
                }
            }
            ExprKind::Not(inner) => {
                self.infer_expr(inner, Some(&InferredType::Primitive(PrimitiveTy::Bool)), env);
                InferredType::Primitive(PrimitiveTy::Bool)
            }
            ExprKind::NonNull(inner) => self.infer_expr(inner, None, env).unwrap_non_null(),
            ExprKind::Elvis { value, fallback } => {
                let lhs_ty = self.infer_expr(value, None, env);
                let unwrapped_lhs = lhs_ty.unwrap_non_null();
                let exp_rhs = (!matches!(unwrapped_lhs, InferredType::Unknown))
                    .then_some(&unwrapped_lhs)
                    .or(expected);
                let rhs_ty = self.infer_expr(fallback, exp_rhs, env);
                if matches!(unwrapped_lhs, InferredType::Unknown | InferredType::Any) {
                    rhs_ty
                } else if matches!(rhs_ty, InferredType::Never) {
                    unwrapped_lhs
                } else if matches!(rhs_ty, InferredType::Unknown) {
                    unwrapped_lhs
                } else {
                    merge_two_types(&unwrapped_lhs, &rhs_ty)
                }
            }
            ExprKind::Cast { value, ty, mode } => {
                self.infer_expr(value, None, env);
                let self_ty = env.vars.get("self").map(|e| &e.base);
                match mode {
                    CastMode::Is | CastMode::IsNot => InferredType::Primitive(PrimitiveTy::Bool),
                    CastMode::Static | CastMode::Forced => {
                        from_type_expr(ty, self_ty, &self.catalog.aliases, 0)
                    }
                    CastMode::Optional => InferredType::optional(from_type_expr(
                        ty,
                        self_ty,
                        &self.catalog.aliases,
                        0,
                    )),
                }
            }
            ExprKind::Member { object, name } => self.infer_member_access(object, name, false, env),
            ExprKind::SafeMember { object, name } => {
                self.infer_member_access(object, name, true, env)
            }
            ExprKind::TupleIndex {
                object,
                index,
                safe,
            } => {
                let obj_ty = self.infer_expr(object, None, env);
                let inner_obj = if *safe { obj_ty.unwrap_non_null() } else { obj_ty };
                let elem_ty = match inner_obj {
                    InferredType::Tuple(elems) => elems
                        .get(*index as usize)
                        .cloned()
                        .unwrap_or(InferredType::Unknown),
                    _ => InferredType::Unknown,
                };
                if *safe {
                    InferredType::wrap_optional(elem_ty)
                } else {
                    elem_ty
                }
            }
            ExprKind::Tuple(items) => {
                let exp_elems = match expected {
                    Some(InferredType::Tuple(ts)) if ts.len() == items.len() => Some(ts.as_slice()),
                    _ => None,
                };
                let inferred: Vec<InferredType> = items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        self.infer_expr(item, exp_elems.and_then(|ts| ts.get(i)), env)
                    })
                    .collect();
                InferredType::Tuple(inferred)
            }
            ExprKind::List(items) => {
                let exp_elem = match expected {
                    Some(InferredType::List(e)) => Some(e.as_ref()),
                    _ => None,
                };
                if items.is_empty() {
                    return InferredType::List(Box::new(
                        exp_elem.cloned().unwrap_or(InferredType::Unknown),
                    ));
                }
                let mut acc: Option<InferredType> = None;
                for item in items {
                    let ity = self.infer_expr(item, exp_elem, env);
                    acc = Some(match acc {
                        None => ity,
                        Some(prev) => merge_two_types(&prev, &ity),
                    });
                }
                InferredType::List(Box::new(acc.unwrap_or(InferredType::Unknown)))
            }
            ExprKind::TypedStructLiteral { type_name, fields } => {
                let short = short_type_name(type_name);
                let struct_def = self.catalog.structs.get(short).cloned();
                for field in fields {
                    let exp_fty = struct_def.as_ref().and_then(|sd| {
                        sd.fields
                            .iter()
                            .find(|(fn_name, _)| fn_name == &field.name)
                            .map(|(_, t)| t)
                    });
                    self.infer_expr(&field.value, exp_fty, env);
                }
                let display_name = if type_name.starts_with('@') {
                    type_name.clone()
                } else {
                    short.to_string()
                };
                InferredType::named(display_name, Vec::new())
            }
            ExprKind::StructLiteral(fields) => {
                let exp_struct = expected
                    .and_then(|t| t.head_name(true))
                    .and_then(|n| self.catalog.structs.get(n).cloned());
                let mut rec_fields = Vec::with_capacity(fields.len());
                for field in fields {
                    let exp_fty = exp_struct.as_ref().and_then(|sd| {
                        sd.fields
                            .iter()
                            .find(|(fn_name, _)| fn_name == &field.name)
                            .map(|(_, t)| t)
                    });
                    let fty = self.infer_expr(&field.value, exp_fty, env);
                    rec_fields.push((field.name.clone(), fty));
                }
                if let Some(exp) = expected
                    && matches!(exp, InferredType::Named { .. })
                {
                    return exp.clone();
                }
                InferredType::AnonymousRecord(rec_fields)
            }
            ExprKind::Lambda { parameters, body } => {
                self.infer_lambda(expr.span, parameters, body, expected, env)
            }
            ExprKind::Block(block) => self.infer_block(block, expected, env),
            ExprKind::Binary { left, op, right } => self.infer_binary(left, *op, right, env),
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                let (pos_refs, neg_refs) = self.condition_refinements(condition, env);
                self.infer_condition_expr(condition, env);

                let mut then_env = env.clone();
                Self::apply_refinements(&mut then_env, &pos_refs);
                let then_ty = self.infer_block(then_block, expected, &mut then_env);

                let Some(else_blk) = else_block else {
                    return InferredType::Unit;
                };
                let mut else_env = env.clone();
                Self::apply_refinements(&mut else_env, &neg_refs);
                let else_ty = self.infer_block(else_blk, expected, &mut else_env);

                if matches!(then_ty, InferredType::Unit) || matches!(else_ty, InferredType::Unit) {
                    InferredType::Unit
                } else {
                    merge_two_types(&then_ty, &else_ty)
                }
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                let mut then_env = env.clone();
                self.walk_if_let_clauses(clauses, &mut then_env);
                let then_ty = self.infer_block(then_block, expected, &mut then_env);

                let Some(else_blk) = else_block else {
                    return InferredType::Unit;
                };
                let (_, neg_refs) = self.if_let_null_refinements(clauses);
                let mut else_env = env.clone();
                Self::apply_refinements(&mut else_env, &neg_refs);
                let else_ty = self.infer_block(else_blk, expected, &mut else_env);

                if matches!(then_ty, InferredType::Unit) || matches!(else_ty, InferredType::Unit) {
                    InferredType::Unit
                } else {
                    merge_two_types(&then_ty, &else_ty)
                }
            }
            ExprKind::When { value, arms } => {
                let subj_ty = self.infer_expr(value, None, env);
                let subj_var = match &value.kind {
                    ExprKind::Ident(n) => Some(n.as_str()),
                    _ => None,
                };
                let mut remaining_ty = subj_ty.clone();
                let mut branch_ty: Option<InferredType> = None;

                for arm in arms {
                    let mut arm_env = env.clone();
                    let unguarded = arm.guard.is_none();
                    match &arm.pattern {
                        WhenPattern::Is { ty } => {
                            let target_ty = from_type_expr(
                                ty,
                                env.vars.get("self").map(|e| &e.base),
                                &self.catalog.aliases,
                                0,
                            );
                            if let Some(var) = subj_var {
                                Self::apply_narrowing(&mut arm_env, var, &Narrowing::Is(target_ty.clone()));
                            }
                            if unguarded {
                                remaining_ty = subtract_narrowed_type(&remaining_ty, &target_ty);
                            }
                        }
                        WhenPattern::Null => {
                            if let Some(var) = subj_var {
                                Self::apply_narrowing(&mut arm_env, var, &Narrowing::IsNull);
                            }
                            if unguarded {
                                remaining_ty = remaining_ty.unwrap_non_null();
                            }
                        }
                        WhenPattern::Variant {
                            name: vname,
                            payload,
                        } => {
                            if !payload.is_empty() {
                                let payload_types =
                                    self.resolve_variant_payload_types(&subj_ty, vname);
                                for (idx, pat) in payload.iter().enumerate() {
                                    let pty = payload_types
                                        .get(idx)
                                        .cloned()
                                        .unwrap_or(InferredType::Unknown);
                                    self.bind_pattern(pat, &pty, true, &mut arm_env);
                                }
                            }
                            if unguarded && vname == "none" && payload.is_empty() {
                                remaining_ty = remaining_ty.unwrap_non_null();
                            }
                        }
                        WhenPattern::Tuple { elements } => match &subj_ty {
                            InferredType::Tuple(elem_tys) if elem_tys.len() == elements.len() => {
                                for (sub_pat, elem_ty) in elements.iter().zip(elem_tys) {
                                    self.bind_pattern(sub_pat, elem_ty, true, &mut arm_env);
                                }
                            }
                            _ => {
                                for sub_pat in elements {
                                    self.bind_pattern(
                                        sub_pat,
                                        &InferredType::Unknown,
                                        true,
                                        &mut arm_env,
                                    );
                                }
                            }
                        },
                        WhenPattern::Else => {
                            if let Some(var) = subj_var
                                && remaining_ty != subj_ty
                                && !matches!(remaining_ty, InferredType::Unknown | InferredType::Never)
                            {
                                Self::apply_narrowing(
                                    &mut arm_env,
                                    var,
                                    &Narrowing::Is(remaining_ty.clone()),
                                );
                            }
                        }
                    }

                    if let Some(guard) = &arm.guard {
                        let (guard_pos, _) = self.condition_refinements(guard, &arm_env);
                        self.infer_condition_expr(guard, &mut arm_env);
                        Self::apply_refinements(&mut arm_env, &guard_pos);
                    }

                    let arm_ty = self.infer_block(&arm.body, expected, &mut arm_env);
                    if !matches!(arm_ty, InferredType::Never) {
                        branch_ty = Some(match branch_ty {
                            None => arm_ty,
                            Some(prev) => {
                                if matches!(prev, InferredType::Unit)
                                    || matches!(arm_ty, InferredType::Unit)
                                {
                                    InferredType::Unit
                                } else {
                                    merge_two_types(&prev, &arm_ty)
                                }
                            }
                        });
                    }
                }
                branch_ty.unwrap_or(InferredType::Unit)
            }
            ExprKind::Call {
                callee,
                type_arguments,
                arguments,
                trailing_block,
            } => self.infer_call(
                callee,
                type_arguments,
                arguments,
                trailing_block.as_ref(),
                expected,
                env,
            ),
        }
    }

    fn infer_condition_expr(&mut self, cond: &Expr, env: &mut TypeEnv) {
        if let ExprKind::Binary {
            left,
            op: BinaryOp::And,
            right,
        } = &cond.kind
        {
            let (pos_refs, _) = self.condition_refinements(left, env);
            self.infer_condition_expr(left, env);
            let mut rhs_env = env.clone();
            Self::apply_refinements(&mut rhs_env, &pos_refs);
            self.infer_condition_expr(right, &mut rhs_env);
            return;
        }
        if let ExprKind::Binary {
            left,
            op: BinaryOp::Or,
            right,
        } = &cond.kind
        {
            let (_, neg_refs) = self.condition_refinements(left, env);
            self.infer_condition_expr(left, env);
            let mut rhs_env = env.clone();
            Self::apply_refinements(&mut rhs_env, &neg_refs);
            self.infer_condition_expr(right, &mut rhs_env);
            return;
        }
        self.infer_expr(cond, Some(&InferredType::Primitive(PrimitiveTy::Bool)), env);
    }

    fn infer_lambda(
        &mut self,
        lambda_span: Span,
        parameters: &[FunctionParameter],
        body: &Block,
        expected: Option<&InferredType>,
        env: &mut TypeEnv,
    ) -> InferredType {
        let unwrapped_expected = match expected {
            Some(InferredType::Optional(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let (exp_contexts, exp_recv, exp_params, exp_ret) = match unwrapped_expected {
            Some(InferredType::Function {
                contexts,
                receiver,
                params,
                ret,
            }) => (
                contexts.clone(),
                receiver.as_deref(),
                Some(params.as_slice()),
                Some(ret.as_ref()),
            ),
            _ => (Vec::new(), None, None, None),
        };

        let mut lambda_env = env.clone();
        if let Some(recv_ty) = exp_recv {
            lambda_env.insert("self", recv_ty.clone(), false);
            lambda_env.implicit_receiver = Some(recv_ty.clone());
        }

        let is_native_braced_lambda = !self.recovered_paren_lambdas.contains(&lambda_span.start);
        let self_ty = lambda_env.vars.get("self").map(|e| e.base.clone());
        let mut resolved_param_types = Vec::with_capacity(parameters.len());

        for (idx, param) in parameters.iter().enumerate() {
            if let Some(ty_ast) = &param.ty {
                let pty = from_type_expr(ty_ast, self_ty.as_ref(), &self.catalog.aliases, 0);
                lambda_env.insert(param.name.clone(), pty.clone(), false);
                resolved_param_types.push(pty);
            } else {
                let inferred_pty = exp_params
                    .and_then(|ps| ps.get(idx))
                    .cloned()
                    .unwrap_or(InferredType::Unknown);
                lambda_env.insert(param.name.clone(), inferred_pty.clone(), false);
                if param.name != "_" {
                    self.emit_type_hint(
                        param.span.end,
                        &inferred_pty,
                        is_native_braced_lambda,
                        None,
                    );
                }
                resolved_param_types.push(inferred_pty);
            }
        }

        lambda_env.enclosing_return_type = exp_ret.cloned();
        let body_ty = self.walk_statements(&body.statements, &mut lambda_env, exp_ret);
        let final_ret = if block_always_exits(body) {
            exp_ret.cloned().unwrap_or(InferredType::Never)
        } else if body.tail_expression().is_some() {
            body_ty
        } else {
            InferredType::Unit
        };

        InferredType::Function {
            contexts: exp_contexts,
            receiver: exp_recv.map(|r| Box::new(r.clone())),
            params: resolved_param_types,
            ret: Box::new(final_ret),
        }
    }

    fn infer_binary(
        &mut self,
        left: &Expr,
        op: BinaryOp,
        right: &Expr,
        env: &mut TypeEnv,
    ) -> InferredType {
        match op {
            BinaryOp::And | BinaryOp::Or => {
                self.infer_condition_expr(
                    &Expr {
                        kind: ExprKind::Binary {
                            left: Box::new(left.clone()),
                            op,
                            right: Box::new(right.clone()),
                        },
                        span: Span::join(&left.span, &right.span),
                    },
                    env,
                );
                return InferredType::Primitive(PrimitiveTy::Bool);
            }
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual => {
                let l_ty = self.infer_expr(left, None, env);
                let r_exp = (!matches!(l_ty, InferredType::Unknown)).then_some(&l_ty);
                self.infer_expr(right, r_exp, env);
                return InferredType::Primitive(PrimitiveTy::Bool);
            }
            _ => {}
        }

        let l_ty = self.infer_expr(left, None, env);
        let r_ty = self.infer_expr(right, None, env);

        let proto_name = match op {
            BinaryOp::Add => "Add",
            BinaryOp::Subtract => "Subtract",
            BinaryOp::Multiply => "Multiply",
            BinaryOp::Divide => "Divide",
            BinaryOp::Remainder => "Remainder",
            BinaryOp::Colon => "Colon",
            _ => "",
        };

        if !proto_name.is_empty()
            && let Some(l_head) = l_ty.head_name(false)
        {
            let r_head = r_ty.head_name(false).map(str::to_string);
            if let Some(out) = self.catalog.operator_outputs.get(&(
                l_head.to_string(),
                proto_name.to_string(),
                r_head,
            )) {
                return out.clone();
            }
            if let Some(out) = self.catalog.operator_outputs.get(&(
                l_head.to_string(),
                proto_name.to_string(),
                None,
            )) {
                return out.clone();
            }
        }

        if op == BinaryOp::Colon {
            return InferredType::Unit;
        }

        match (&l_ty, op, &r_ty) {
            (
                InferredType::Primitive(PrimitiveTy::String),
                BinaryOp::Add,
                InferredType::Primitive(PrimitiveTy::String | PrimitiveTy::TextTemplate),
            ) => InferredType::Primitive(PrimitiveTy::String),
            (
                InferredType::Primitive(PrimitiveTy::Int),
                _,
                InferredType::Primitive(PrimitiveTy::Int),
            ) => InferredType::Primitive(PrimitiveTy::Int),
            (
                InferredType::Primitive(PrimitiveTy::UInt),
                _,
                InferredType::Primitive(PrimitiveTy::UInt),
            ) => InferredType::Primitive(PrimitiveTy::UInt),
            (
                InferredType::Primitive(PrimitiveTy::Float | PrimitiveTy::Int),
                _,
                InferredType::Primitive(PrimitiveTy::Float | PrimitiveTy::Int),
            ) => InferredType::Primitive(PrimitiveTy::Float),
            (
                InferredType::Primitive(PrimitiveTy::Duration),
                BinaryOp::Add | BinaryOp::Subtract,
                InferredType::Primitive(PrimitiveTy::Duration),
            ) => InferredType::Primitive(PrimitiveTy::Duration),
            (
                InferredType::Primitive(PrimitiveTy::Duration),
                BinaryOp::Divide,
                InferredType::Primitive(PrimitiveTy::Duration),
            ) => InferredType::Primitive(PrimitiveTy::Float),
            (
                InferredType::Primitive(PrimitiveTy::Duration),
                BinaryOp::Multiply | BinaryOp::Divide,
                InferredType::Primitive(
                    PrimitiveTy::Int | PrimitiveTy::UInt | PrimitiveTy::Float,
                ),
            )
            | (
                InferredType::Primitive(
                    PrimitiveTy::Int | PrimitiveTy::UInt | PrimitiveTy::Float,
                ),
                BinaryOp::Multiply,
                InferredType::Primitive(PrimitiveTy::Duration),
            ) => InferredType::Primitive(PrimitiveTy::Duration),
            _ => InferredType::Unknown,
        }
    }

    fn infer_member_access(
        &mut self,
        object: &Expr,
        member: &str,
        safe: bool,
        env: &mut TypeEnv,
    ) -> InferredType {
        // 1. `@mod.GLOBAL_VAR`
        if let Some(mod_name) = self.extract_module_ref_expr(object) {
            if let Some(gty) = self.resolve_module_global(&mod_name, member) {
                return if safe { InferredType::optional(gty) } else { gty };
            }
            return InferredType::Unknown;
        }

        // 2. Check static type / namespace access `TypeName.staticProp` or `system.locale`
        //    when `object` is an identifier NOT shadowed by a local variable!
        if let ExprKind::Ident(ident) = &object.kind
            && env.get(ident).is_none()
        {
            if let Some((_, pty)) = self
                .catalog
                .properties
                .get(&(ident.clone(), member.to_string()))
            {
                return if safe {
                    InferredType::optional(pty.clone())
                } else {
                    pty.clone()
                };
            }
            if let Some(gty) = self.resolve_module_global(ident, member) {
                return if safe { InferredType::optional(gty) } else { gty };
            }
            // Unit enum variant `MyEnum.variant`
            if let Some(ed) = self.catalog.enums.get(ident)
                && ed
                    .variants
                    .iter()
                    .any(|(vn, fields)| vn == member && fields.is_empty())
            {
                let args = vec![InferredType::Unknown; ed.type_params.len()];
                return InferredType::named(ident.clone(), args);
            }
        }

        // 3. Value/module alias member access
        let obj_ty = self.infer_expr(object, None, env);
        if let InferredType::Module(mod_name) = &obj_ty {
            if let Some(gty) = self.resolve_module_global(mod_name, member) {
                return if safe { InferredType::optional(gty) } else { gty };
            }
            return InferredType::Unknown;
        }

        let target_ty = if safe {
            obj_ty.unwrap_non_null()
        } else {
            obj_ty
        };
        if let Some(fty) = self.lookup_member_field_type(&target_ty, member) {
            return if safe {
                InferredType::optional(fty)
            } else {
                fty
            };
        }
        InferredType::Unknown
    }

    fn resolve_module_global(&self, mod_name: &str, member: &str) -> Option<InferredType> {
        let lookup = |m: &str| -> Option<InferredType> {
            if let Some(ty) = self
                .catalog
                .module_globals
                .get(&(m.to_string(), member.to_string()))
            {
                return Some(ty.clone());
            }
            if let Some(cands) = self
                .catalog
                .module_functions
                .get(&(m.to_string(), member.to_string()))
                && let Some(first) = cands.first()
                && first.type_params.is_empty()
            {
                return Some(InferredType::Function {
                    contexts: first.context_types.clone(),
                    receiver: None,
                    params: first.params.iter().map(|p| p.ty.clone()).collect(),
                    ret: Box::new(first.return_type.clone()),
                });
            }
            None
        };
        if let Some(ty) = lookup(mod_name) {
            return Some(ty);
        }
        if let Some(stripped) = mod_name.strip_prefix("scripts.") {
            lookup(stripped)
        } else {
            let prefixed = format!("scripts.{mod_name}");
            lookup(&prefixed)
        }
    }

    fn lookup_member_field_type(&self, owner_ty: &InferredType, field: &str) -> Option<InferredType> {
        match owner_ty {
            InferredType::AnonymousRecord(fields) => fields
                .iter()
                .find(|(n, _)| n == field)
                .map(|(_, t)| t.clone()),
            InferredType::Tuple(elems) => {
                let idx: usize = field.parse().ok()?;
                elems.get(idx).cloned()
            }
            InferredType::Named { name, args } => {
                let short = short_type_name(name);
                if let Some(sd) = self.catalog.structs.get(short) {
                    let subst: BTreeMap<String, InferredType> = sd
                        .type_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    if let Some((_, fty)) = sd.fields.iter().find(|(n, _)| n == field) {
                        return Some(fty.substitute(&subst));
                    }
                }
                if let Some((is_inst, pty)) = self
                    .catalog
                    .properties
                    .get(&(short.to_string(), field.to_string()))
                    && *is_inst
                {
                    return Some(pty.clone());
                }
                None
            }
            InferredType::List(_) if matches!(field, "len" | "length") => {
                Some(InferredType::Primitive(PrimitiveTy::Int))
            }
            InferredType::Primitive(PrimitiveTy::String) if matches!(field, "len" | "length") => {
                Some(InferredType::Primitive(PrimitiveTy::Int))
            }
            _ => None,
        }
    }

    fn infer_call(
        &mut self,
        callee: &Expr,
        type_arguments: &[TypeExpr],
        arguments: &[Argument],
        trailing_block: Option<&Block>,
        expected: Option<&InferredType>,
        env: &mut TypeEnv,
    ) -> InferredType {
        if let ExprKind::Ident(name) = &callee.kind
            && name == "withContext"
            && let Some(tb) = trailing_block
        {
            for arg in arguments {
                self.infer_expr(&arg.value, None, env);
            }
            return self.infer_block(tb, expected, env);
        }

        let (paren_args, trailing_syn) = split_call_arguments(arguments, trailing_block);

        // 1. Resolve callable candidates + optional receiver generic substitution!
        let (candidates, receiver_subst, wrap_optional_return, dynamic_fn_ty) =
            self.resolve_call_candidates(callee, expected, env);

        let self_ty = env.vars.get("self").map(|e| e.base.clone());
        let explicit_type_args: Vec<InferredType> = type_arguments
            .iter()
            .map(|t| from_type_expr(t, self_ty.as_ref(), &self.catalog.aliases, 0))
            .collect();

        // Special case: calling a local variable / expression holding a dynamic `Function` type
        // (`let cb: (Int, String) -> Bool = ...; cb(1, "a")` — no stable parameter labels!).
        if candidates.is_empty()
            && let Some(InferredType::Function {
                params: fn_params,
                ret: fn_ret,
                ..
            }) = dynamic_fn_ty
        {
            for (idx, arg) in arguments.iter().enumerate() {
                let exp_p = fn_params.get(idx);
                self.infer_expr(&arg.value, exp_p, env);
            }
            if let Some(tb) = trailing_block {
                let mut tb_env = env.clone();
                self.walk_statements(&tb.statements, &mut tb_env, None);
            }
            let out = (*fn_ret).clone();
            return if wrap_optional_return && !matches!(out, InferredType::Unit) {
                InferredType::optional(out)
            } else {
                out
            };
        }

        // 2. Evaluate non-lambda arguments FIRST so their inferred types disambiguate overloads
        //    and bind generic type parameters before lambdas are inferred!
        let mut arg_types: Vec<Option<InferredType>> = vec![None; paren_args.len()];
        for (src_idx, arg) in paren_args.iter().enumerate() {
            if !matches!(arg.value.kind, ExprKind::Lambda { .. }) {
                arg_types[src_idx] = Some(self.infer_expr(&arg.value, None, env));
            }
        }

        // Standalone `await(x)` unwrapping `StageLoadBuilder` -> `Stage` and `Task<T>` -> `T`.
        if matches!(&callee.kind, ExprKind::Ident(n) if n == "await")
            && paren_args.len() == 1
            && trailing_syn.is_none()
            && let Some(Some(arg0_ty)) = arg_types.first()
        {
            match arg0_ty {
                InferredType::Named { name, .. }
                    if matches!(short_type_name(name), "StageLoadBuilder" | "StageLoadOperation") =>
                {
                    return InferredType::named("Stage", Vec::new());
                }
                InferredType::Named { name, args }
                    if short_type_name(name) == "Task" && args.len() == 1 =>
                {
                    return args[0].clone();
                }
                _ => {}
            }
        }

        // 3. Bind call shape & select best overload candidate!
        let selected = select_best_overload(
            &candidates,
            paren_args,
            trailing_syn,
            &arg_types,
            &receiver_subst,
            &explicit_type_args,
        );

        let Some((cand, bound, regular_to_src, ambiguous_slots)) = selected else {
            // Even when unresolved, still traverse any lambda arguments & trailing block so nested
            // calls inside them get parameter/type hints!
            for (src_idx, arg) in arguments.iter().enumerate() {
                if src_idx >= paren_args.len() || arg_types[src_idx].is_none() {
                    self.infer_expr(&arg.value, None, env);
                }
            }
            if let Some(tb) = trailing_block {
                let mut tb_env = env.clone();
                self.walk_statements(&tb.statements, &mut tb_env, None);
            }
            return InferredType::Unknown;
        };

        // 4. Build generic substitution map `subst` from receiver, explicit `<T>`, and non-lambda args.
        let mut subst = receiver_subst;
        let tparam_set: BTreeSet<String> = cand
            .type_params
            .iter()
            .cloned()
            .chain(subst.keys().cloned())
            .collect();
        for (tp, explicit_ty) in cand.type_params.iter().zip(&explicit_type_args) {
            subst.insert(tp.clone(), explicit_ty.clone());
        }
        for (reg_idx, formal) in bound.source_to_param.iter().enumerate() {
            let src_idx = regular_to_src[reg_idx];
            if let (Some(Some(actual_ty)), Some(pinfo)) =
                (arg_types.get(src_idx), cand.params.get(formal.0))
            {
                unify_generic(&pinfo.ty, actual_ty, &tparam_set, &mut subst);
            }
        }
        // Also unify against contextual `expected` return type (e.g. `let x: Foo = read("k") ?: ...`).
        if let Some(exp_ret) = expected {
            unify_generic(&cand.return_type, exp_ret, &tparam_set, &mut subst);
        }

        // 5. Now evaluate any parenthesized lambda arguments + trailing lambda / trailing block
        //    with their substituted expected `InferredType::Function`, then unify return types!
        for (reg_idx, &src_idx) in regular_to_src.iter().enumerate() {
            let arg = &paren_args[src_idx];
            if arg_types[src_idx].is_none() {
                let formal_idx = bound.param_for_source_arg(reg_idx).map(|p| p.0);
                let exp_lambda_ty = formal_idx
                    .and_then(|fi| cand.params.get(fi))
                    .map(|p| p.ty.substitute(&subst));
                let l_ty = self.infer_expr(&arg.value, exp_lambda_ty.as_ref(), env);
                if let Some(fi) = formal_idx
                    && let Some(pinfo) = cand.params.get(fi)
                {
                    unify_generic(&pinfo.ty, &l_ty, &tparam_set, &mut subst);
                }
                arg_types[src_idx] = Some(l_ty);
            }
        }
        for (src_idx, arg) in paren_args.iter().enumerate() {
            if arg_types[src_idx].is_none() {
                let exp_ctx = arg
                    .label
                    .as_deref()
                    .and_then(|lbl| cand.context_params.get(lbl))
                    .map(|t| t.substitute(&subst));
                arg_types[src_idx] = Some(self.infer_expr(&arg.value, exp_ctx.as_ref(), env));
            }
        }

        // Evaluate trailing lambda (`Argument { trailing: true }`) if present!
        if let Some(hiraku_script::TrailingSyntax::Lambda {
            source_arg_index, ..
        }) = trailing_syn
            && let Some(trailing_arg) = arguments.get(source_arg_index)
        {
            let exp_trailing_ty = match bound.trailing {
                Some(hiraku_script::TrailingBinding::Param(pi)) => {
                    cand.params.get(pi.0).map(|p| p.ty.substitute(&subst))
                }
                _ => None,
            };
            let l_ty = self.infer_expr(&trailing_arg.value, exp_trailing_ty.as_ref(), env);
            if let Some(hiraku_script::TrailingBinding::Param(pi)) = bound.trailing
                && let Some(pinfo) = cand.params.get(pi.0)
            {
                unify_generic(&pinfo.ty, &l_ty, &tparam_set, &mut subst);
            }
        }

        // Evaluate `trailing_block` (`foo(...) { stmts }`) if present!
        if let Some(tb) = trailing_block {
            let mut tb_env = env.clone();
            let block_recv = match bound.trailing {
                Some(hiraku_script::TrailingBinding::Param(pi)) => cand
                    .params
                    .get(pi.0)
                    .map(|p| p.ty.substitute(&subst))
                    .and_then(|t| match t {
                        InferredType::Function { receiver, .. } => receiver.map(|r| *r),
                        _ => None,
                    }),
                _ => None,
            }
            .or_else(|| {
                (cand.short_name == "choice")
                    .then(|| InferredType::named("ChoiceBuilder", Vec::new()))
            });
            if let Some(r) = block_recv {
                tb_env.implicit_receiver = Some(r);
            }
            self.walk_statements(&tb.statements, &mut tb_env, None);
        }

        // 6. Emit low-noise Parameter Inlay Hints for parenthesized arguments!
        let regular_args: Vec<Argument> = regular_to_src
            .iter()
            .map(|&idx| paren_args[idx].clone())
            .collect();
        self.emit_call_parameter_hints(
            &cand,
            &bound,
            &regular_args,
            trailing_syn,
            &subst,
            &ambiguous_slots,
        );

        let ret = cand.return_type.substitute(&subst);
        if wrap_optional_return && !matches!(ret, InferredType::Unit | InferredType::Never) {
            InferredType::optional(ret)
        } else {
            ret
        }
    }

    fn emit_call_parameter_hints(
        &mut self,
        cand: &CallableSig,
        bound: &BoundCall,
        paren_args: &[Argument],
        trailing_syn: Option<hiraku_script::TrailingSyntax>,
        subst: &BTreeMap<String, InferredType>,
        ambiguous_slots: &BTreeSet<usize>,
    ) {
        if paren_args.is_empty() || !self.emit_enabled || !self.config.allows(InlayHintKind::Parameter)
        {
            return;
        }

        // Anti-Noise Rule 3:
        // Skip 1-argument calls (`arity == 1` excluding `self` and trailing block) EXCEPT when
        // the sole argument is a bare `Bool` literal (`true`/`false`) AND the function/method
        // name does not already contain the parameter name!
        let is_single_arg_call = paren_args.len() == 1;
        let callee_lower = cand.short_name.to_ascii_lowercase();

        for (src_idx, arg) in paren_args.iter().enumerate() {
            // Rule 1: Skip arguments that already have an explicit `label:` in source!
            if arg.label.is_some() {
                continue;
            }
            // Rule 2: Skip trailing blocks & trailing lambdas (`paren_args` already split them out,
            // double-guard `arg.trailing`).
            if arg.trailing {
                continue;
            }
            // Skip if overload resolution had conflicting parameter names for this slot.
            if ambiguous_slots.contains(&src_idx) {
                continue;
            }

            let Some(formal_idx) = bound.param_for_source_arg(src_idx).map(|p| p.0) else {
                continue;
            };
            // Variadic extra arguments have no distinct formal parameter label.
            let Some(param_info) = cand.params.get(formal_idx) else {
                continue;
            };
            let Some(param_name) = param_info.name.as_deref() else {
                continue;
            };

            // Rule 4b: Skip `_` or synthetic `arg0` / `param0`.
            if is_synthetic_param_name(param_name) {
                continue;
            }

            // Rule 3 check for 1-argument calls:
            if is_single_arg_call {
                let is_bare_bool = matches!(arg.value.kind, ExprKind::Bool(_));
                if !is_bare_bool {
                    continue;
                }
                if callee_lower.contains(&param_name.to_ascii_lowercase()) {
                    continue;
                }
            }

            // Rule 4a: Skip whenever the argument expression's identifier or member tail matches
            // the parameter name case-insensitively (`tint(red, green, blue, alpha)` or `move(pos.x, pos.y)`).
            if let Some(arg_tail) = extract_arg_tail_ident(&arg.value)
                && arg_tail.eq_ignore_ascii_case(param_name)
            {
                continue;
            }

            // Rule 5: Set `insert_text: Some(format!("{param_name}: "))` ONLY when inserting that
            // label alone at `arg.span.start` preserves Hiraku's contiguous-positional-prefix +
            // declaration-ordered-labeled-suffix call rule (verified both structurally and via the
            // compiler's authoritative `bind_call_shape`!).
            let all_subsequent_labeled = paren_args[src_idx + 1..]
                .iter()
                .all(|sub| sub.label.is_some());
            let can_insert = all_subsequent_labeled
                && cand.shape.allow_labels
                && is_valid_hks_ident(param_name)
                && {
                    let mut simulated: Vec<Argument> = paren_args.to_vec();
                    simulated[src_idx].label = Some(param_name.to_string());
                    bind_call_shape(&cand.shape, &simulated, trailing_syn).is_ok()
                };

            let resolved_param_ty = param_info.ty.substitute(subst);
            let ty_disp = if matches!(resolved_param_ty, InferredType::Unknown) {
                param_info.ty_display.clone()
            } else {
                resolved_param_ty.display()
            };

            self.emit_param_hint(
                arg.span.start,
                param_name,
                &ty_disp,
                &cand.qualified_name,
                can_insert,
            );
        }
    }

    fn resolve_call_candidates(
        &mut self,
        callee: &Expr,
        expected: Option<&InferredType>,
        env: &mut TypeEnv,
    ) -> (
        Vec<CallableSig>,
        BTreeMap<String, InferredType>,
        bool,
        Option<InferredType>,
    ) {
        match &callee.kind {
            ExprKind::Ident(name) => {
                // Local callable variable shadows top-level functions if bound to `InferredType::Function`.
                if let Some(local_ty @ InferredType::Function { .. }) = env.get(name).cloned() {
                    return (Vec::new(), BTreeMap::new(), false, Some(local_ty));
                }
                let cands = self.catalog.lookup_unqualified_callables(
                    name,
                    self.imported_members,
                    env.implicit_receiver.as_ref(),
                );
                (cands, BTreeMap::new(), false, None)
            }
            ExprKind::Symbol(variant_name) => {
                let cands = self.build_enum_variant_ctor_candidates(None, variant_name, expected);
                (cands, BTreeMap::new(), false, None)
            }
            ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                let is_safe = matches!(callee.kind, ExprKind::SafeMember { .. });

                // 1. `@module.fn(...)`
                if let Some(mod_name) = self.extract_module_ref_expr(object) {
                    let cands = self.catalog.lookup_module_callables(&mod_name, name);
                    return (cands, BTreeMap::new(), is_safe, None);
                }

                // 2. `Ident.fn(...)` where `Ident` is NOT a local variable (could be namespace `scene`,
                //    `stage`, `profile` or static type `Stage`, `ShaderEffect`, or enum `Result.success`).
                if let ExprKind::Ident(ident) = &object.kind
                    && env.get(ident).is_none()
                {
                    let mut cands = self.catalog.lookup_module_callables(ident, name);
                    if cands.is_empty() {
                        cands = self.catalog.lookup_type_methods(ident, name);
                    }
                    if cands.is_empty() {
                        cands = self.build_enum_variant_ctor_candidates(
                            Some(ident.as_str()),
                            name,
                            expected,
                        );
                    }
                    if !cands.is_empty() {
                        return (cands, BTreeMap::new(), is_safe, None);
                    }
                }

                // 3. Instance method or module-alias call on evaluated `object` expression!
                let obj_ty = self.infer_expr(object, None, env);
                if let InferredType::Module(mod_name) = &obj_ty {
                    let cands = self.catalog.lookup_module_callables(mod_name, name);
                    return (cands, BTreeMap::new(), is_safe, None);
                }

                let recv_ty = if is_safe {
                    obj_ty.unwrap_non_null()
                } else {
                    obj_ty
                };

                // Check if `object.name` is actually a struct field holding a `Function`!
                if let Some(fty @ InferredType::Function { .. }) =
                    self.lookup_member_field_type(&recv_ty, name)
                {
                    return (Vec::new(), BTreeMap::new(), is_safe, Some(fty));
                }

                let (owner_head, recv_subst) = self.receiver_head_and_subst(&recv_ty);
                if let Some(owner) = owner_head {
                    let cands = self.catalog.lookup_type_methods(&owner, name);
                    return (cands, recv_subst, is_safe, None);
                }

                (Vec::new(), BTreeMap::new(), is_safe, None)
            }
            _ => {
                let dyn_ty = self.infer_expr(callee, None, env);
                let fn_ty = matches!(dyn_ty, InferredType::Function { .. }).then_some(dyn_ty);
                (Vec::new(), BTreeMap::new(), false, fn_ty)
            }
        }
    }

    fn receiver_head_and_subst(
        &self,
        recv_ty: &InferredType,
    ) -> (Option<String>, BTreeMap<String, InferredType>) {
        let mut subst = BTreeMap::new();
        match recv_ty {
            InferredType::Primitive(p) => (Some(p.as_str().to_string()), subst),
            InferredType::List(elem) => {
                subst.insert("T".to_string(), (**elem).clone());
                (Some("List".to_string()), subst)
            }
            InferredType::Map(k, v) => {
                subst.insert("K".to_string(), (**k).clone());
                subst.insert("V".to_string(), (**v).clone());
                (Some("Map".to_string()), subst)
            }
            InferredType::Optional(inner) => {
                subst.insert("T".to_string(), (**inner).clone());
                (Some("Optional".to_string()), subst)
            }
            InferredType::Named { name, args } => {
                let short = short_type_name(name).to_string();
                if short == "Task" {
                    if let Some(first) = args.first() {
                        subst.insert("T".to_string(), first.clone());
                    } else {
                        subst.insert("T".to_string(), InferredType::Any);
                    }
                } else if let Some(sd) = self.catalog.structs.get(&short) {
                    for (tp, arg) in sd.type_params.iter().zip(args) {
                        subst.insert(tp.clone(), arg.clone());
                    }
                } else if let Some(ed) = self.catalog.enums.get(&short) {
                    for (tp, arg) in ed.type_params.iter().zip(args) {
                        subst.insert(tp.clone(), arg.clone());
                    }
                }
                (Some(short), subst)
            }
            _ => (None, subst),
        }
    }

    fn build_enum_variant_ctor_candidates(
        &self,
        explicit_enum: Option<&str>,
        variant_name: &str,
        expected: Option<&InferredType>,
    ) -> Vec<CallableSig> {
        // Built-in `.some(val)` -> `Optional<T>` (`T?`).
        if (explicit_enum.is_none() || explicit_enum == Some("Optional")) && variant_name == "some"
        {
            let t = InferredType::named("T", Vec::new());
            return vec![CallableSig {
                qualified_name: "Optional.some".into(),
                short_name: "some".into(),
                type_params: vec!["T".into()],
                params: vec![super::catalog::ParamInfo {
                    name: None,
                    ty: t.clone(),
                    ty_display: "T".into(),
                }],
                context_params: BTreeMap::new(),
            context_types: Vec::new(),
                return_type: InferredType::optional(t),
                shape: hiraku_script::CallShapeSignature {
                    params: vec![hiraku_script::CallParamSpec {
                        label: None,
                        omission: hiraku_script::ParameterOmission::Required,
                        accepts_trailing_callable: true,
                    }],
                    is_variadic: false,
                    variadic_accepts_callable: false,
                    allow_labels: false,
                },
                doc: None,
                has_real_param_names: false,
            }];
        }

        let target_enum_name = explicit_enum
            .map(str::to_string)
            .or_else(|| {
                expected
                    .and_then(|e| e.head_name(true))
                    .filter(|n| self.catalog.enums.contains_key(*n))
                    .map(str::to_string)
            })
            .or_else(|| {
                let mut matches = self.catalog.enums.iter().filter(|(_, ed)| {
                    ed.variants
                        .iter()
                        .any(|(vn, fields)| vn == variant_name && !fields.is_empty())
                });
                let (first_name, _) = matches.next()?;
                matches.next().is_none().then(|| first_name.clone())
            });

        let Some(enum_name) = target_enum_name else {
            return Vec::new();
        };
        let Some(ed) = self.catalog.enums.get(&enum_name) else {
            return Vec::new();
        };
        let Some((_, payload)) = ed.variants.iter().find(|(vn, _)| vn == variant_name) else {
            return Vec::new();
        };

        let ret_args: Vec<InferredType> = ed
            .type_params
            .iter()
            .map(|tp| InferredType::named(tp.clone(), Vec::new()))
            .collect();
        let params: Vec<super::catalog::ParamInfo> = payload
            .iter()
            .map(|pty| super::catalog::ParamInfo {
                name: None,
                ty: pty.clone(),
                ty_display: pty.display(),
            })
            .collect();
        let shape_params: Vec<hiraku_script::CallParamSpec> = payload
            .iter()
            .map(|_| hiraku_script::CallParamSpec {
                label: None,
                omission: hiraku_script::ParameterOmission::Required,
                accepts_trailing_callable: true,
            })
            .collect();

        vec![CallableSig {
            qualified_name: format!("{enum_name}.{variant_name}"),
            short_name: variant_name.to_string(),
            type_params: ed.type_params.clone(),
            params,
            context_params: BTreeMap::new(),
            context_types: Vec::new(),
            return_type: InferredType::named(enum_name, ret_args),
            shape: hiraku_script::CallShapeSignature {
                params: shape_params,
                is_variadic: false,
                variadic_accepts_callable: false,
                allow_labels: false,
            },
            doc: None,
            has_real_param_names: false,
        }]
    }

    fn infer_unique_unit_enum_variant(&self, variant_name: &str) -> Option<InferredType> {
        let mut matches = self.catalog.enums.iter().filter(|(_, ed)| {
            ed.type_params.is_empty()
                && ed
                    .variants
                    .iter()
                    .any(|(vn, fields)| vn == variant_name && fields.is_empty())
        });
        let (name, _) = matches.next()?;
        matches
            .next()
            .is_none()
            .then(|| InferredType::named(name.clone(), Vec::new()))
    }

    fn resolve_variant_payload_types(
        &self,
        subj_ty: &InferredType,
        variant_name: &str,
    ) -> Vec<InferredType> {
        if let InferredType::Optional(inner) = subj_ty {
            if variant_name == "some" {
                return vec![(**inner).clone()];
            }
            return Vec::new();
        }
        if let InferredType::Named { name, args } = subj_ty {
            let short = short_type_name(name);
            if let Some(ed) = self.catalog.enums.get(short)
                && let Some((_, payload)) = ed.variants.iter().find(|(vn, _)| vn == variant_name)
            {
                let subst: BTreeMap<String, InferredType> = ed
                    .type_params
                    .iter()
                    .cloned()
                    .zip(args.iter().cloned())
                    .collect();
                return payload.iter().map(|t| t.substitute(&subst)).collect();
            }
        }
        Vec::new()
    }

    fn extract_module_ref_expr(&self, expr: &Expr) -> Option<String> {
        fn raw_at_chain(e: &Expr) -> Option<String> {
            match &e.kind {
                ExprKind::ModuleRef { anchor, name } => Some(match anchor {
                    hiraku_script::ast::ModuleAnchor::Root => "root".to_string(),
                    hiraku_script::ast::ModuleAnchor::Super => "super".to_string(),
                    hiraku_script::ast::ModuleAnchor::Local => name.clone().unwrap_or_default(),
                }),
                ExprKind::ModuleValue(raw) => Some(raw.clone()),
                ExprKind::Member { object, name } => {
                    let prefix = raw_at_chain(object)?;
                    if prefix.is_empty() {
                        Some(name.clone())
                    } else {
                        Some(format!("{prefix}.{name}"))
                    }
                }
                _ => None,
            }
        }

        let raw = raw_at_chain(expr)?;
        let resolved = resolve_module_ref(self.current_module, &raw);
        if matches!(expr.kind, ExprKind::ModuleRef { .. } | ExprKind::ModuleValue(_)) {
            return Some(resolved);
        }
        // For `Member { object, name }` on `@...`, check whether `resolved` itself is a known
        // module (e.g. `@ch01.adv01`) vs a member on module `@ch01` (`@ch01.helper` where `ch01`
        // is the module and `helper` is a function/global!).
        if self.is_known_module(&resolved) {
            Some(resolved)
        } else {
            None
        }
    }

    fn is_known_module(&self, candidate: &str) -> bool {
        if candidate.is_empty() {
            return false;
        }
        if self.catalog.namespaces.contains(candidate) {
            return true;
        }
        if let Some(stripped) = candidate.strip_prefix("scripts.") {
            if self.catalog.namespaces.contains(stripped) {
                return true;
            }
        } else {
            let prefixed = format!("scripts.{candidate}");
            if self.catalog.namespaces.contains(&prefixed) {
                return true;
            }
        }
        // Also true if `candidate` is a strict prefix of a deeper module (e.g. `@ch01` of `ch01.adv01`).
        let dot = format!("{candidate}.");
        let scripts_dot = format!("scripts.{candidate}.");
        self.catalog
            .namespaces
            .iter()
            .any(|ns| ns.starts_with(&dot) || ns.starts_with(&scripts_dot))
    }

    fn inspect_subslice_for_hints(&mut self, local_span: Span, env: &TypeEnv) {
        let doc_start = self.base_offset + local_span.start;
        let doc_end = self.base_offset + local_span.end;
        let Some(slice) = self.orig_source.get(doc_start..doc_end) else {
            return;
        };
        if slice.trim().is_empty() {
            return;
        }
        let sub_tree = SyntaxTree::parse(slice);
        let Some(sub_ast) = &sub_tree.ast else {
            return;
        };
        let sub_nt: Vec<&SyntaxToken> = sub_tree
            .tokens
            .iter()
            .filter(|t| !is_trivia(t.kind))
            .collect();
        let empty_idx = BTreeMap::new();
        let empty_pl = BTreeSet::new();
        let mut sub_engine = HintEngine {
            tree: &sub_tree,
            orig_source: self.orig_source,
            non_trivia: sub_nt,
            current_module: self.current_module,
            catalog: self.catalog,
            imported_members: self.imported_members,
            index_ops: &empty_idx,
            recovered_paren_lambdas: &empty_pl,
            config: self.config,
            base_offset: doc_start,
            spellable_cache: std::mem::take(&mut self.spellable_cache),
            hints: Vec::new(),
            emit_enabled: self.emit_enabled,
        };
        let mut sub_env = env.clone();
        sub_engine.walk_statements(&sub_ast.statements, &mut sub_env, None);
        self.spellable_cache = sub_engine.spellable_cache;
        self.hints.extend(sub_engine.hints);
    }

    fn bind_tuple_pattern(
        &mut self,
        pattern: &TuplePattern,
        ty: &InferredType,
        emit_hints: bool,
        env: &mut TypeEnv,
    ) {
        match pattern {
            TuplePattern::Ident { name, span, .. } => {
                env.insert(name.clone(), ty.clone(), false);
                if emit_hints && name != "_" && name != "<error>" {
                    self.emit_type_hint(span.end, ty, false, None);
                }
            }
            TuplePattern::Wildcard(_) | TuplePattern::Unit(_) => {}
            TuplePattern::Tuple { elements, .. } => match ty {
                InferredType::Tuple(elem_tys) if elem_tys.len() == elements.len() => {
                    for (sub_pat, elem_ty) in elements.iter().zip(elem_tys) {
                        self.bind_tuple_pattern(sub_pat, elem_ty, emit_hints, env);
                    }
                }
                _ => {
                    for sub_pat in elements {
                        self.bind_tuple_pattern(sub_pat, &InferredType::Unknown, emit_hints, env);
                    }
                }
            },
        }
    }

    fn find_let_binding_name_end(
        &self,
        stmt_span: Span,
        value_start: usize,
        expected_name: &str,
    ) -> Option<usize> {
        let start_idx = self
            .non_trivia
            .partition_point(|t| t.span.start < stmt_span.start);
        let mut saw_kw = false;
        for tok in &self.non_trivia[start_idx..] {
            if tok.span.start >= value_start || tok.span.end > stmt_span.end {
                break;
            }
            if tok.kind == TokenKind::Eq {
                break;
            }
            if tok.kind == TokenKind::Ident {
                let txt = self.tree.token_text(tok);
                if matches!(txt, "let" | "var") {
                    saw_kw = true;
                    continue;
                }
                if saw_kw && txt == expected_name {
                    return Some(tok.span.end);
                }
            }
        }
        None
    }

    fn bind_pattern(
        &mut self,
        pattern: &Pattern,
        ty: &InferredType,
        emit_hints: bool,
        env: &mut TypeEnv,
    ) {
        match pattern {
            Pattern::Binding { name, span, .. } => {
                env.insert(name.clone(), ty.clone(), false);
                if emit_hints && name != "_" && name != "<error>" {
                    self.emit_type_hint(span.end, ty, false, None);
                }
            }
            Pattern::Wildcard(_)
            | Pattern::Null(_)
            | Pattern::Unit(_)
            | Pattern::Bool(_, _)
            | Pattern::Int(_, _)
            | Pattern::String(_, _) => {}
            Pattern::Tuple { elements, .. } => match ty {
                InferredType::Tuple(elem_tys) if elem_tys.len() == elements.len() => {
                    for (sub_pat, elem_ty) in elements.iter().zip(elem_tys) {
                        self.bind_pattern(sub_pat, elem_ty, emit_hints, env);
                    }
                }
                _ => {
                    for sub_pat in elements {
                        self.bind_pattern(sub_pat, &InferredType::Unknown, emit_hints, env);
                    }
                }
            },
            Pattern::Variant { name, payload, .. } => {
                let payload_types = self.resolve_variant_payload_types(ty, name);
                for (idx, sub_pat) in payload.iter().enumerate() {
                    let pty = payload_types
                        .get(idx)
                        .cloned()
                        .unwrap_or(InferredType::Unknown);
                    self.bind_pattern(sub_pat, &pty, emit_hints, env);
                }
            }
        }
    }

    fn walk_if_let_clauses(&mut self, clauses: &[IfLetClause], env: &mut TypeEnv) {
        for clause in clauses {
            match clause {
                IfLetClause::Let { pattern, value, .. } => {
                    let val_ty = self.infer_expr(value, None, env);
                    self.bind_pattern(pattern, &val_ty, true, env);
                    if let ExprKind::Ident(var) = &value.kind {
                        if matches!(pattern, Pattern::Null(_))
                            || matches!(
                                pattern,
                                Pattern::Variant { name, payload, .. }
                                    if name == "none" && payload.is_empty()
                            )
                        {
                            Self::apply_narrowing(env, var, &Narrowing::IsNull);
                        } else if matches!(
                            pattern,
                            Pattern::Variant { name, payload, .. }
                                if name == "some" && payload.len() == 1
                        ) {
                            Self::apply_narrowing(env, var, &Narrowing::NonNull);
                        }
                    }
                }
                IfLetClause::Condition(cond) => {
                    let (pos_refs, _) = self.condition_refinements(cond, env);
                    self.infer_condition_expr(cond, env);
                    Self::apply_refinements(env, &pos_refs);
                }
            }
        }
    }

    fn if_let_null_refinements(&self, clauses: &[IfLetClause]) -> (Refinements, Refinements) {
        if clauses.len() != 1 {
            return (Vec::new(), Vec::new());
        }
        let IfLetClause::Let { pattern, value, .. } = &clauses[0] else {
            return (Vec::new(), Vec::new());
        };
        let ExprKind::Ident(var) = &value.kind else {
            return (Vec::new(), Vec::new());
        };
        if matches!(pattern, Pattern::Null(_))
            || matches!(
                pattern,
                Pattern::Variant { name, payload, .. } if name == "none" && payload.is_empty()
            )
        {
            (
                vec![(var.clone(), Narrowing::IsNull)],
                vec![(var.clone(), Narrowing::NonNull)],
            )
        } else if matches!(
            pattern,
            Pattern::Variant { name, payload, .. }
                if name == "some" && payload.len() == 1 && !payload[0].is_refutable()
        ) {
            (
                vec![(var.clone(), Narrowing::NonNull)],
                vec![(var.clone(), Narrowing::IsNull)],
            )
        } else {
            (Vec::new(), Vec::new())
        }
    }

    fn condition_refinements(&self, cond: &Expr, env: &TypeEnv) -> (Refinements, Refinements) {
        let self_ty = env.vars.get("self").map(|e| &e.base);
        match &cond.kind {
            ExprKind::Cast { value, ty, mode } if mode.is_type_test() => {
                let ExprKind::Ident(var) = &value.kind else {
                    return (Vec::new(), Vec::new());
                };
                let target = from_type_expr(ty, self_ty, &self.catalog.aliases, 0);
                match mode {
                    CastMode::Is => (
                        vec![(var.clone(), Narrowing::Is(target.clone()))],
                        vec![(var.clone(), Narrowing::Not(target))],
                    ),
                    CastMode::IsNot => (
                        vec![(var.clone(), Narrowing::Not(target.clone()))],
                        vec![(var.clone(), Narrowing::Is(target))],
                    ),
                    _ => (Vec::new(), Vec::new()),
                }
            }
            ExprKind::Not(inner) => {
                let (pos, neg) = self.condition_refinements(inner, env);
                (neg, pos)
            }
            ExprKind::Binary {
                left,
                op: BinaryOp::And,
                right,
            } => {
                let (mut lp, _) = self.condition_refinements(left, env);
                let (rp, _) = self.condition_refinements(right, env);
                lp.extend(rp);
                (lp, Vec::new())
            }
            ExprKind::Binary {
                left,
                op: BinaryOp::Or,
                right,
            } => {
                let (lp, mut ln) = self.condition_refinements(left, env);
                let (rp, rn) = self.condition_refinements(right, env);
                ln.extend(rn);
                let mut pos = Vec::new();
                for (var, lc) in &lp {
                    if let Narrowing::Is(lt) = lc {
                        for (rvar, rc) in &rp {
                            if rvar == var
                                && let Narrowing::Is(rt) = rc
                            {
                                pos.push((
                                    var.clone(),
                                    Narrowing::Is(InferredType::union([lt.clone(), rt.clone()])),
                                ));
                            }
                        }
                    }
                }
                (pos, ln)
            }
            ExprKind::Binary {
                left,
                op: op @ (BinaryOp::Equal | BinaryOp::NotEqual),
                right,
            } => {
                let var = if matches!(right.kind, ExprKind::Null)
                    || matches!(&right.kind, ExprKind::Symbol(s) if s == "none")
                {
                    match &left.kind {
                        ExprKind::Ident(n) => Some(n.as_str()),
                        _ => None,
                    }
                } else if matches!(left.kind, ExprKind::Null)
                    || matches!(&left.kind, ExprKind::Symbol(s) if s == "none")
                {
                    match &right.kind {
                        ExprKind::Ident(n) => Some(n.as_str()),
                        _ => None,
                    }
                } else {
                    None
                };
                let Some(var) = var else {
                    return (Vec::new(), Vec::new());
                };
                if *op == BinaryOp::NotEqual {
                    (
                        vec![(var.to_string(), Narrowing::NonNull)],
                        vec![(var.to_string(), Narrowing::IsNull)],
                    )
                } else {
                    (
                        vec![(var.to_string(), Narrowing::IsNull)],
                        vec![(var.to_string(), Narrowing::NonNull)],
                    )
                }
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    fn apply_refinements(env: &mut TypeEnv, refs: &[(String, Narrowing)]) {
        for (var, narrowing) in refs {
            Self::apply_narrowing(env, var, narrowing);
        }
    }

    fn apply_narrowing(env: &mut TypeEnv, var: &str, narrowing: &Narrowing) {
        let Some(entry) = env.vars.get_mut(var) else {
            return;
        };
        if entry.is_global_var {
            return;
        }
        let current = entry.effective().clone();
        match narrowing {
            Narrowing::Is(target) => {
                entry.narrowed = Some(target.clone());
            }
            Narrowing::Not(excluded) => {
                let remaining = subtract_narrowed_type(&current, excluded);
                if remaining != current && !matches!(remaining, InferredType::Never | InferredType::Unknown)
                {
                    entry.narrowed = Some(remaining);
                }
            }
            Narrowing::NonNull => {
                let unwrapped = current.unwrap_non_null();
                if !matches!(unwrapped, InferredType::Unknown) {
                    entry.narrowed = Some(unwrapped);
                }
            }
            Narrowing::IsNull => {
                entry.narrowed = Some(InferredType::Null);
            }
        }
    }

    fn invalidate_assigned_in_block(&self, block: &Block, env: &mut TypeEnv) {
        for stmt in &block.statements {
            self.invalidate_assigned_in_stmt(stmt, env);
        }
    }

    fn invalidate_assigned_in_stmt(&self, stmt: &Stmt, env: &mut TypeEnv) {
        if let Stmt::Assign { target, .. } = stmt
            && let ExprKind::Ident(var) = &target.kind
        {
            env.invalidate_narrowing(var);
        }
        stmt.visit_blocks(|b, _| self.invalidate_assigned_in_block(b, env));
    }
}

fn subtract_narrowed_type(source: &InferredType, excluded: &InferredType) -> InferredType {
    match source {
        InferredType::Optional(inner) => {
            if matches!(excluded, InferredType::Null) {
                return (**inner).clone();
            }
            let rem = subtract_narrowed_type(inner, excluded);
            if matches!(rem, InferredType::Never) {
                InferredType::Null
            } else {
                InferredType::optional(rem)
            }
        }
        InferredType::Union(arms) => {
            let excluded_arms: Vec<&InferredType> = match excluded {
                InferredType::Union(ex) => ex.iter().collect(),
                other => vec![other],
            };
            let kept: Vec<InferredType> = arms
                .iter()
                .filter(|arm| {
                    !excluded_arms
                        .iter()
                        .any(|ex| types_same_nominal_or_eq(arm, ex))
                })
                .cloned()
                .collect();
            InferredType::union(kept)
        }
        other => {
            if types_same_nominal_or_eq(other, excluded) {
                InferredType::Never
            } else {
                other.clone()
            }
        }
    }
}

fn types_same_nominal_or_eq(a: &InferredType, b: &InferredType) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (
            InferredType::Named {
                name: na,
                args: aa,
            },
            InferredType::Named {
                name: nb,
                args: ab,
            },
        ) => short_type_name(na) == short_type_name(nb) && (aa.is_empty() || ab.is_empty() || aa == ab),
        _ => false,
    }
}

fn is_direct_typed_struct_literal(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::TypedStructLiteral { .. })
}

fn extract_arg_tail_ident(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.as_str()),
        ExprKind::Member { name, .. } | ExprKind::SafeMember { name, .. } => Some(name.as_str()),
        ExprKind::NonNull(inner) => extract_arg_tail_ident(inner),
        ExprKind::Cast {
            value,
            mode: CastMode::Static | CastMode::Forced,
            ..
        } => extract_arg_tail_ident(value),
        ExprKind::Call {
            callee,
            arguments,
            trailing_block: None,
            ..
        } if arguments.is_empty() => match &callee.kind {
            ExprKind::Ident(name) | ExprKind::Member { name, .. } => Some(name.as_str()),
            _ => None,
        },
        _ => None,
    }
}

fn is_valid_hks_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(
            name,
            "as" | "auto"
                | "break"
                | "continue"
                | "else"
                | "enum"
                | "extend"
                | "false"
                | "fn"
                | "global"
                | "if"
                | "is"
                | "let"
                | "null"
                | "protocol"
                | "return"
                | "self"
                | "struct"
                | "true"
                | "type"
                | "var"
                | "when"
                | "while"
        )
}

fn is_trivia(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace
            | TokenKind::NewLine
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. }
    )
}

/// Resolves overloaded `CallableSig` candidates using `bind_call_shape` and argument type scoring.
///
/// Returns `(winning_candidate, bound_call, regular_to_src_indices, ambiguous_regular_arg_indices)`.
fn select_best_overload(
    candidates: &[CallableSig],
    paren_args: &[Argument],
    trailing_syn: Option<hiraku_script::TrailingSyntax>,
    arg_types: &[Option<InferredType>],
    receiver_subst: &BTreeMap<String, InferredType>,
    explicit_type_args: &[InferredType],
) -> Option<(CallableSig, BoundCall, Vec<usize>, BTreeSet<usize>)> {
    if candidates.is_empty() {
        return None;
    }

    let mut scored: Vec<(i32, usize, BoundCall, Vec<usize>)> = Vec::new();

    for (cand_idx, cand) in candidates.iter().enumerate() {
        let mut regular_args = Vec::with_capacity(paren_args.len());
        let mut regular_to_src = Vec::with_capacity(paren_args.len());
        let mut ctx_override_args: Vec<(usize, &str)> = Vec::new();
        for (src_idx, arg) in paren_args.iter().enumerate() {
            if let Some(lbl) = arg.label.as_deref()
                && cand.context_params.contains_key(lbl)
            {
                ctx_override_args.push((src_idx, lbl));
            } else {
                regular_args.push(arg.clone());
                regular_to_src.push(src_idx);
            }
        }

        let Ok(bound) = bind_call_shape(&cand.shape, &regular_args, trailing_syn) else {
            continue;
        };

        let mut subst = receiver_subst.clone();
        for (tp, explicit_ty) in cand.type_params.iter().zip(explicit_type_args) {
            subst.insert(tp.clone(), explicit_ty.clone());
        }
        let tparams: BTreeSet<String> = cand.type_params.iter().cloned().collect();

        let mut score: i32 = 0;
        let mut all_compatible = true;

        for (reg_idx, formal) in bound.source_to_param.iter().enumerate() {
            let src_idx = regular_to_src[reg_idx];
            let Some(pinfo) = cand.params.get(formal.0) else {
                continue;
            };
            let formal_ty = pinfo.ty.substitute(&subst);
            if let Some(Some(actual_ty)) = arg_types.get(src_idx) {
                if !matches!(actual_ty, InferredType::Unknown) {
                    if formal_ty == *actual_ty {
                        score += 20;
                    } else if type_accepts(&formal_ty, actual_ty, &tparams) {
                        score += 10;
                    } else {
                        all_compatible = false;
                        score -= 50;
                    }
                }
            }
        }

        for (src_idx, lbl) in ctx_override_args {
            if let (Some(Some(actual_ty)), Some(ctx_ty)) =
                (arg_types.get(src_idx), cand.context_params.get(lbl))
                && !matches!(actual_ty, InferredType::Unknown)
            {
                let formal_ty = ctx_ty.substitute(&subst);
                if formal_ty == *actual_ty {
                    score += 20;
                } else if type_accepts(&formal_ty, actual_ty, &tparams) {
                    score += 10;
                } else {
                    all_compatible = false;
                    score -= 50;
                }
            }
        }

        if all_compatible {
            score += 100;
        }
        if cand.has_real_param_names {
            score += 5;
        }
        if !cand.shape.is_variadic {
            score += 2;
        }

        scored.push((score, cand_idx, bound, regular_to_src));
    }

    if scored.is_empty() {
        return None;
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let best_score = scored[0].0;
    let best_cand_idx = scored[0].1;
    let best_bound = scored[0].2.clone();
    let best_regular_to_src = scored[0].3.clone();
    let best_cand = candidates[best_cand_idx].clone();

    // If multiple overloads tie at `best_score`, mark any `reg_idx` whose resolved parameter label
    // disagrees across tied winners so we never display an arbitrary wrong parameter name!
    let mut ambiguous_slots = BTreeSet::new();
    for &(sc, other_idx, ref other_bound, ref other_regular_to_src) in &scored[1..] {
        if sc < best_score {
            break;
        }
        let other_cand = &candidates[other_idx];
        for (reg_idx, &src_idx) in best_regular_to_src.iter().enumerate() {
            let l1 = best_bound
                .param_for_source_arg(reg_idx)
                .and_then(|p| best_cand.params.get(p.0))
                .and_then(|p| p.name.as_deref());
            let l2 = other_regular_to_src
                .iter()
                .position(|&s| s == src_idx)
                .and_then(|other_reg| other_bound.param_for_source_arg(other_reg))
                .and_then(|p| other_cand.params.get(p.0))
                .and_then(|p| p.name.as_deref());
            if l1 != l2 {
                ambiguous_slots.insert(reg_idx);
            }
        }
    }

    Some((best_cand, best_bound, best_regular_to_src, ambiguous_slots))
}
