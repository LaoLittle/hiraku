use super::{
    catalog::engine_catalog,
    functions::{
        AuthoringFunctionSig, AuthoringParamSig, VariableBinding, module_path, module_reference,
    },
    signatures::{bind_invocation_call, source_type},
    types::{TypeRef, validate_profile_key, validate_save_slot_key},
};
use hiraku_engine::authoring::{
    ScriptDomain, harvest_script_module_schemas, script_domain_for_source,
};
use hiraku_schema::{
    CallableKey, CallableRole, InvocationSchema, PluginSchemaBundle, ScriptDomain as SchemaDomain,
};
use hiraku_script::{
    BoundSlot, Program, ScriptSource, Span,
    ast::{Argument, Block, Expr, ExprKind as E, FunctionParameter, Stmt, TypeExpr},
    source_text::LineIndex,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProfileValueKind {
    Bool,
    Int,
    Float,
    String,
    Custom(String),
}

impl ProfileValueKind {
    pub(super) fn from_type(ty: &TypeRef) -> Option<Self> {
        Some(match ty.as_str().trim_end_matches('?').trim() {
            "Bool" => Self::Bool,
            "Int" => Self::Int,
            "Float" => Self::Float,
            "String" => Self::String,
            "Any" | "" => return None,
            name => Self::Custom(name.into()),
        })
    }
}

#[derive(Clone, Debug)]
pub struct SymbolOccurrence {
    pub path: String,
    pub domain: ScriptDomain,
    pub operation: String,
    pub argument_index: usize,
    pub key: String,
    pub is_valid_key: bool,
    pub line: usize,
    pub span: Span,
    pub inferred_type: Option<ProfileValueKind>,
    pub fallback: Option<String>,
    pub(super) global_hint: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DocumentFacts {
    pub path: String,
    pub domain: ScriptDomain,
    pub source_revision: u64,
    pub(super) source_len: usize,
    pub content_hash: blake3::Hash,
    pub stale_on_parse_error: bool,
    pub harvested_schemas: PluginSchemaBundle,
    pub profile_accesses: Vec<SymbolOccurrence>,
    pub save_slot_accesses: Vec<SymbolOccurrence>,
    pub functions: Vec<AuthoringFunctionSig>,
    pub module_aliases: BTreeMap<String, String>,
    pub destructured_imports: BTreeMap<String, String>,
    pub globals: Vec<VariableBinding>,
    pub locals: Vec<VariableBinding>,
    pub ui_roles: Vec<(String, String)>,
}

impl DocumentFacts {
    pub fn ui_exports(&self) -> impl Iterator<Item = &AuthoringFunctionSig> {
        self.functions
            .iter()
            .filter(|f| f.exported && f.is_ui_component)
    }

    pub(super) fn extract(
        path: &str,
        source: &str,
        source_revision: u64,
        content_hash: blake3::Hash,
    ) -> Self {
        let program = hiraku_script::parse_program(source);
        // The engine classifier reparses sources containing UiNode. Reuse its
        // exact export predicate on the AST we already own in that case.
        let domain = if source.contains("UiNode") {
            if program
                .as_ref()
                .is_ok_and(hiraku_ui::has_ui_component_exports)
            {
                ScriptDomain::Ui
            } else {
                ScriptDomain::Story
            }
        } else {
            script_domain_for_source(path, source).expect("HKS path")
        };

        let mod_path = module_path(path);
        let schema_domain: SchemaDomain = domain.into();
        let harvested_schemas = if program.is_ok() {
            let src_desc = ScriptSource {
                path: path.to_owned(),
                namespace: Some(mod_path.clone()),
                source: source.to_owned(),
            };
            harvest_script_module_schemas(schema_domain, &src_desc)
        } else {
            PluginSchemaBundle::new(format!("hiraku.module.{mod_path}"), env!("CARGO_PKG_VERSION"))
        };

        let mut facts = Self {
            path: path.into(),
            domain,
            source_revision,
            source_len: source.len(),
            content_hash,
            stale_on_parse_error: program.is_err(),
            harvested_schemas,
            profile_accesses: vec![],
            save_slot_accesses: vec![],
            functions: vec![],
            module_aliases: BTreeMap::new(),
            destructured_imports: BTreeMap::new(),
            globals: vec![],
            locals: vec![],
            ui_roles: vec![],
        };
        if let Ok(program) = program {
            let mut walker = Walker {
                source,
                lines: LineIndex::new(source),
                facts: &mut facts,
            };
            for stmt in &program.statements {
                walker.statement(stmt, None);
            }
        }
        facts
    }
}

struct Walker<'a> {
    source: &'a str,
    lines: LineIndex<'a>,
    facts: &'a mut DocumentFacts,
}

fn member(expr: &Expr) -> Option<(&str, &str)> {
    if let E::Member { object, name } | E::SafeMember { object, name } = &expr.kind
        && let E::Ident(owner) = &object.kind
    {
        Some((owner, name))
    } else {
        None
    }
}

/// Binds `args` (plus optional `trailing_block`) against `callee` in `domain` via
/// [`hiraku_script::call_binding::bind_call_shape`] (Astra §3.1, §4.5), returning the source
/// expression bound to formal parameter `param_index` (or external `label`).
fn bound_call_argument<'a>(
    domain: ScriptDomain,
    callee: &str,
    args: &'a [Argument],
    trailing_block: Option<&'a Block>,
    param_index: usize,
    label: &str,
) -> Option<&'a Expr> {
    if let Some(inv_schema) = engine_catalog().invocation_schema(domain, callee)
        && let Some((paren_args, variant, bound)) =
            bind_invocation_call(inv_schema, args, trailing_block)
    {
        let resolved_param_idx = variant
            .params
            .iter()
            .position(|p| p.names.external_label == label)
            .unwrap_or(param_index);
        if let Some(BoundSlot::Explicit {
            source_arg_index, ..
        }) = bound.slots.get(resolved_param_idx)
        {
            return paren_args.get(*source_arg_index).map(|a| &a.value);
        }
        return None;
    }

    // Fallback for partially typed/malformed calls while typing in the editor.
    args.iter()
        .find(|a| a.label.as_deref() == Some(label))
        .or_else(|| args.get(param_index).filter(|a| a.label.is_none()))
        .map(|a| &a.value)
}

fn harvest_local_function_schema(
    domain: ScriptDomain,
    mod_path: &str,
    source: &str,
    stmt: &Stmt,
) -> Option<InvocationSchema> {
    let mut cloned = stmt.clone();
    if let Stmt::Function { exported, .. } = &mut cloned {
        *exported = true;
    } else {
        return None;
    }
    let temp_program = Program {
        module: None,
        statements: vec![cloned],
        warnings: Vec::new(),
    };
    let schema_domain: SchemaDomain = domain.into();
    let mut bundle = harvest_script_module_schemas(schema_domain, (source, &temp_program));
    let mut inv = bundle.invocations.pop()?;
    inv.callable = CallableKey::namespaced(schema_domain, mod_path, inv.callable.public_name);
    Some(inv)
}

impl Walker<'_> {
    fn line(&self, span: Span) -> usize {
        self.lines.position(span.start).unwrap().line as usize + 1
    }

    fn binding(
        &mut self,
        name: &str,
        mutable: bool,
        ty: Option<TypeRef>,
        span: Span,
        scope: Option<Span>,
    ) {
        let binding = VariableBinding {
            name: name.into(),
            mutable,
            ty,
            path: self.facts.path.clone(),
            line: self.line(span),
            span,
            scope,
        };
        if scope.is_some() {
            self.facts.locals.push(binding);
        } else {
            self.facts.globals.push(binding);
        }
    }

    fn lookup(&self, name: &str, offset: usize) -> Option<&VariableBinding> {
        self.facts
            .locals
            .iter()
            .rev()
            .chain(&self.facts.globals)
            .find(|b| b.name == name && b.scope.is_none_or(|s| s.range().contains(&offset)))
    }

    fn infer(&self, e: &Expr) -> Option<TypeRef> {
        let name = match &e.kind {
            E::Bool(_) | E::Not(_) => "Bool",
            E::Integer(_) => "Int",
            E::Number { .. } => "Float",
            E::Duration(_) => "Duration",
            E::String { .. } => "String",
            E::TypedStructLiteral { type_name, .. } => type_name,
            E::Ident(name) => return self.lookup(name, e.span.start)?.ty.clone(),
            E::Cast { ty, .. } => return Some(source_type(self.source, ty)),
            E::UnaryMinus(value) => return self.infer(value),
            E::NonNull(value) => {
                return Some(TypeRef(
                    self.infer(value)?.as_str().trim_end_matches('?').into(),
                ));
            }
            E::If {
                then_block,
                else_block: Some(other),
                ..
            } => {
                let yes = self.infer(then_block.tail_expression()?)?;
                let no = self.infer(other.tail_expression()?)?;
                return (yes == no).then_some(yes);
            }
            E::Elvis { value, fallback } => {
                return self.infer(fallback).or_else(|| self.infer(value));
            }
            E::Call {
                callee,
                type_arguments,
                ..
            } => {
                let callee = match &callee.kind {
                    E::Ident(name) => name.clone(),
                    _ => {
                        let (owner, name) = member(callee)?;
                        format!("{owner}.{name}")
                    }
                };
                if callee == "profile.read" {
                    return Some(TypeRef(format!(
                        "{}?",
                        source_type(self.source, type_arguments.first()?)
                    )));
                }
                return Some(
                    engine_catalog()
                        .operation_by_callee(self.facts.domain, &callee)?
                        .signature
                        .return_type
                        .clone(),
                );
            }
            _ => return None,
        };
        Some(TypeRef(name.into()))
    }

    fn block(&mut self, body: &Block, params: &[FunctionParameter]) {
        for p in params {
            self.binding(
                &p.name,
                false,
                p.ty.as_ref().map(|t| source_type(self.source, t)),
                p.span,
                Some(body.span),
            );
        }
        for stmt in &body.statements {
            self.statement(stmt, Some(body.span));
        }
    }

    fn statement(&mut self, stmt: &Stmt, scope: Option<Span>) {
        let after = |span: Span| {
            Some(Span::new_with_end(
                span.end,
                scope.map_or(self.source.len() + 1, |s| s.end),
            ))
        };
        match stmt {
            Stmt::Function {
                compiler_intrinsics,
                exported,
                name,
                type_parameters,
                context_parameters,
                parameters,
                return_type,
                body,
                span,
                ..
            } => {
                if *compiler_intrinsics {
                    return;
                }
                if scope.is_none() && !engine_catalog().is_engine_symbol(self.facts.domain, name) {
                    let mod_path = module_path(&self.facts.path);
                    let schema_domain: SchemaDomain = self.facts.domain.into();
                    let expected_key = CallableKey::namespaced(schema_domain, &mod_path, name);
                    let fn_schema = self
                        .facts
                        .harvested_schemas
                        .invocation(&expected_key)
                        .cloned()
                        .or_else(|| {
                            harvest_local_function_schema(
                                self.facts.domain,
                                &mod_path,
                                self.source,
                                stmt,
                            )
                        })
                        .unwrap_or_else(|| InvocationSchema {
                            callable: expected_key,
                            display_name: name.clone(),
                            category: Some(mod_path.clone()),
                            icon: None,
                            doc: None,
                            role: CallableRole::Ordinary,
                            is_awaitable: false,
                            is_statement_commit: false,
                            preview: hiraku_schema::PreviewCapability::None,
                            overloads: Vec::new(),
                            fluent_modifiers: Vec::new(),
                        });

                    let ty = return_type
                        .as_ref()
                        .map(|t| source_type(self.source, t))
                        .unwrap_or_else(|| TypeRef("Unit".into()));
                    let requires_trailing_block = fn_schema.role == CallableRole::TrailingBody;
                    let trailing_count = usize::from(
                        requires_trailing_block
                            && fn_schema
                                .overloads
                                .first()
                                .and_then(|ov| ov.params.last())
                                .is_some_and(|p| p.is_trailing_callable),
                    );
                    let visible_params_end = parameters.len().saturating_sub(trailing_count);
                    let params = parameters[..visible_params_end]
                        .iter()
                        .map(|p| AuthoringParamSig {
                            name: p.name.clone(),
                            ty: p
                                .ty
                                .as_ref()
                                .map(|t| source_type(self.source, t))
                                .unwrap_or_else(|| TypeRef("Any".into())),
                        })
                        .collect();
                    let context_params: Vec<AuthoringParamSig> = context_parameters
                        .iter()
                        .map(|p| AuthoringParamSig {
                            name: p.name.clone(),
                            ty: p
                                .ty
                                .as_ref()
                                .map(|t| source_type(self.source, t))
                                .unwrap_or_else(|| TypeRef("Any".into())),
                        })
                        .collect();
                    let (modal_props_type, modal_return_type) = context_parameters
                        .iter()
                        .find_map(|p| {
                            if let Some(hiraku_script::ast::TypeExpr {
                                kind:
                                    hiraku_script::ast::TypeExprKind::Applied {
                                        name: ty_name,
                                        arguments,
                                    },
                                ..
                            }) = p.ty.as_ref()
                                && ty_name == "Modal"
                                && arguments.len() >= 2
                            {
                                Some((
                                    Some(source_type(self.source, &arguments[0]).0),
                                    Some(source_type(self.source, &arguments[1]).0),
                                ))
                            } else {
                                None
                            }
                        })
                        .unwrap_or((None, None));
                    let mut execution = engine_catalog().contract_for_type(self.facts.domain, &ty);
                    execution.requires_trailing_block = requires_trailing_block;
                    let doc = fn_schema.doc.clone();
                    self.facts.functions.push(AuthoringFunctionSig {
                        path: self.facts.path.clone(),
                        module_path: mod_path,
                        name: name.clone(),
                        exported: *exported,
                        type_parameters: type_parameters.clone(),
                        context_params,
                        modal_props_type,
                        modal_return_type,
                        params,
                        is_ui_component: return_type
                            .as_ref()
                            .is_some_and(hiraku_ui::is_ui_node_type),
                        line: self.line(*span),
                        span: *span,
                        doc,
                        schema: fn_schema,
                        execution,
                        return_type: ty,
                    });
                }
                for cp in context_parameters {
                    self.binding(
                        &cp.name,
                        false,
                        cp.ty.as_ref().map(|t| source_type(self.source, t)),
                        cp.span,
                        Some(body.span),
                    );
                }
                self.block(body, parameters);
            }
            Stmt::Property {
                getter, setter, ty, ..
            } => {
                self.block(getter, &[]);
                if let Some((name, body)) = setter {
                    self.binding(
                        name,
                        false,
                        Some(source_type(self.source, ty)),
                        body.span,
                        Some(body.span),
                    );
                    self.block(body, &[]);
                }
            }
            Stmt::Extend { methods, span, .. } | Stmt::Protocol { methods, span, .. } => {
                for method in methods {
                    self.statement(method, Some(*span));
                }
            }
            Stmt::Let {
                name,
                mutable,
                type_annotation,
                value,
                span,
            } => {
                let annotation = type_annotation
                    .as_ref()
                    .map(|t| source_type(self.source, t));
                self.expr(value, annotation.as_ref(), None);
                if scope.is_none()
                    && let Some(module) = module_reference(&self.facts.path, value)
                {
                    self.facts.module_aliases.insert(name.clone(), module);
                }
                self.binding(
                    name,
                    *mutable,
                    annotation.or_else(|| self.infer(value)),
                    *span,
                    after(*span),
                );
            }
            Stmt::LetTuple {
                mutable,
                pattern,
                value,
                span,
                ..
            } => {
                self.expr(value, None, None);
                pattern.for_each_binding(|name, pat_mut, pat_span| {
                    self.binding(name, *mutable || pat_mut, None, pat_span, after(*span));
                });
            }
            Stmt::LetDestructure { names, value, span } => {
                self.expr(value, None, None);
                let module = module_reference(&self.facts.path, value);
                for (name, position) in names {
                    if scope.is_none()
                        && let Some(module) = &module
                    {
                        self.facts
                            .destructured_imports
                            .insert(name.clone(), format!("{module}.{name}"));
                    }
                    self.binding(name, false, None, *position, after(*span));
                }
            }
            Stmt::Global {
                name,
                mutable,
                type_annotation,
                value,
                span,
            } => {
                let annotation = type_annotation
                    .as_ref()
                    .map(|t| source_type(self.source, t));
                if let Some(value) = value {
                    self.expr(value, annotation.as_ref(), None);
                }
                self.binding(
                    name,
                    *mutable,
                    annotation.or_else(|| value.as_ref().and_then(|v| self.infer(v))),
                    *span,
                    None,
                );
            }
            Stmt::Assign { target, value, .. } => {
                self.expr(target, None, None);
                self.expr(value, self.infer(target).as_ref(), None);
            }
            Stmt::Expr(e) | Stmt::Return { value: Some(e), .. } => self.expr(e, None, None),
            Stmt::While {
                condition, body, ..
            } => {
                self.expr(condition, None, None);
                self.block(body, &[]);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value, None, None);
                            pattern.for_each_binding(|name, mutable, span| {
                                self.binding(name, mutable, None, span, Some(body.span));
                            });
                        }
                        hiraku_script::IfLetClause::Condition(cond) => {
                            self.expr(cond, None, None);
                        }
                    }
                }
                self.block(body, &[]);
            }
            Stmt::Return { value: None, .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Enum { .. }
            | Stmt::Struct { .. }
            | Stmt::TypeAlias { .. } => {}
        }
    }

    fn expr(&mut self, e: &Expr, expected: Option<&TypeRef>, fallback: Option<&Expr>) {
        match &e.kind {
            E::Call {
                callee,
                type_arguments,
                arguments,
                trailing_block,
            } => {
                self.expr(callee, None, None);
                if let Some((owner, name)) = member(callee) {
                    self.call(
                        owner,
                        name,
                        type_arguments,
                        arguments,
                        trailing_block.as_ref(),
                        expected,
                        fallback,
                    );
                }
                for arg in arguments {
                    self.expr(&arg.value, None, None);
                }
                if let Some(body) = trailing_block {
                    self.block(body, &[]);
                }
            }
            E::Elvis { value, fallback } => {
                self.expr(value, expected, Some(fallback));
                self.expr(fallback, expected, None);
            }
            E::Cast { value, ty, .. } => {
                self.expr(value, Some(&source_type(self.source, ty)), fallback)
            }
            E::NonNull(value) => self.expr(value, expected, fallback),
            E::Member { object, .. }
            | E::SafeMember { object, .. }
            | E::TupleIndex { object, .. }
            | E::UnaryMinus(object)
            | E::Not(object) => self.expr(object, None, None),
            E::If {
                condition,
                then_block,
                else_block,
            } => {
                self.expr(condition, None, None);
                for branch in std::iter::once(then_block).chain(else_block) {
                    for (index, stmt) in branch.statements.iter().enumerate() {
                        if index + 1 == branch.statements.len()
                            && let Stmt::Expr(tail) = stmt
                        {
                            self.expr(tail, expected, fallback);
                        } else {
                            self.statement(stmt, Some(branch.span));
                        }
                    }
                }
            }
            E::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value, None, None);
                            pattern.for_each_binding(|name, mutable, span| {
                                self.binding(name, mutable, None, span, Some(then_block.span));
                            });
                        }
                        hiraku_script::IfLetClause::Condition(cond) => {
                            self.expr(cond, None, None);
                        }
                    }
                }
                for branch in std::iter::once(then_block).chain(else_block) {
                    for (index, stmt) in branch.statements.iter().enumerate() {
                        if index + 1 == branch.statements.len()
                            && let Stmt::Expr(tail) = stmt
                        {
                            self.expr(tail, expected, fallback);
                        } else {
                            self.statement(stmt, Some(branch.span));
                        }
                    }
                }
            }
            E::When { value, arms } => {
                self.expr(value, None, None);
                for arm in arms {
                    arm.for_each_binding(|name, mutable, span| {
                        self.binding(name, mutable, None, span, Some(arm.body.span));
                    });
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, None, None);
                    }
                    self.block(&arm.body, &[]);
                }
            }
            E::Lambda { parameters, body } => self.block(body, parameters),
            E::Block(body) => self.block(body, &[]),
            E::Binary { left, right, .. } => {
                self.expr(left, None, None);
                self.expr(right, None, None);
            }
            E::Tuple(items) | E::List(items) => {
                for item in items {
                    self.expr(item, None, None);
                }
            }
            E::StructLiteral(fields) | E::TypedStructLiteral { fields, .. } => {
                for field in fields {
                    self.expr(&field.value, None, None);
                }
            }
            E::String {
                env,
                interpolations,
                ..
            } => {
                for expression in interpolations {
                    self.expr(expression, None, None);
                }
                for reference in env {
                    self.expr(&reference.value, None, None);
                }
            }
            E::ModuleRef { .. }
            | E::ModuleValue(_)
            | E::Unit
            | E::Null
            | E::Ellipsis
            | E::Ident(_)
            | E::Symbol(_)
            | E::Bool(_)
            | E::Integer(_)
            | E::Duration(_)
            | E::Number { .. } => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        owner: &str,
        name: &str,
        types: &[TypeExpr],
        args: &[Argument],
        trailing_block: Option<&Block>,
        expected: Option<&TypeRef>,
        fallback: Option<&Expr>,
    ) {
        let callee = format!("{owner}.{name}");
        let labels: &[&str] = match (owner, name) {
            ("ui", "set") => {
                let role_arg = bound_call_argument(
                    self.facts.domain,
                    &callee,
                    args,
                    trailing_block,
                    0,
                    "role",
                );
                let role_name = role_arg.and_then(|arg| match &arg.kind {
                    E::Symbol(role) => Some(role.clone()),
                    E::Member { object, name }
                        if matches!(&object.kind, E::Ident(id) if id == "roles") =>
                    {
                        Some(name.clone())
                    }
                    _ => None,
                });
                if let Some(role) = role_name
                    && let Some(target) = bound_call_argument(
                        self.facts.domain,
                        &callee,
                        args,
                        trailing_block,
                        1,
                        "component",
                    )
                    .and_then(|arg| module_reference(&self.facts.path, arg))
                {
                    self.facts
                        .ui_roles
                        .push((role, format!("@root.{target}")));
                }
                return;
            }
            ("profile", "read" | "write") => &["key"],
            ("storage", "copy" | "move") => &["source", "destination"],
            (
                "storage",
                "save" | "load" | "delete" | "setSuspendSlot" | "exists" | "thumbnail" | "problem"
                | "saveTitled" | "setComment" | "peekSlot" | "details",
            ) => &["slot"],
            _ => return,
        };
        for (i, label) in labels.iter().enumerate() {
            let Some(Expr {
                kind: E::String { value: key, .. },
                span,
            }) = bound_call_argument(self.facts.domain, &callee, args, trailing_block, i, label)
            else {
                continue;
            };
            let mut access = SymbolOccurrence {
                path: self.facts.path.clone(),
                domain: self.facts.domain,
                operation: callee.clone(),
                argument_index: i,
                key: key.clone(),
                line: self.line(*span),
                span: *span,
                is_valid_key: if owner == "storage" {
                    validate_save_slot_key(key).is_ok()
                } else {
                    validate_profile_key(key).is_ok()
                },
                inferred_type: None,
                fallback: None,
                global_hint: None,
            };
            if owner == "storage" {
                self.facts.save_slot_accesses.push(access);
                continue;
            }
            let evidence = if name == "read" {
                access.fallback = fallback.map(|e| e.span.str_slice(self.source).to_owned());
                fallback
            } else {
                bound_call_argument(
                    self.facts.domain,
                    &callee,
                    args,
                    trailing_block,
                    1,
                    "value",
                )
            };
            access.inferred_type = types
                .first()
                .map(|t| source_type(self.source, t))
                .or_else(|| expected.filter(|_| name == "read").cloned())
                .or_else(|| evidence.and_then(|e| self.infer(e)))
                .as_ref()
                .and_then(ProfileValueKind::from_type);
            if access.inferred_type.is_none()
                && let Some(Expr {
                    kind: E::Ident(var),
                    span,
                }) = evidence
                && self.lookup(var, span.start).is_none()
            {
                access.global_hint = Some(var.clone());
            }
            self.facts.profile_accesses.push(access);
        }
    }
}
