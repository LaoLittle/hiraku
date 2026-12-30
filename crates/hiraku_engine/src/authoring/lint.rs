//! Level-1 Static Authoring Contract Checker (Astra §2.3 & §2.5).
//!
//! Validates statically known literal arguments (numbers, durations, negative literals,
//! and nested record/struct literal fields) at call sites against [`NumericPolicy`]
//! schemas from built-in engine capabilities, user-authored `@:range(...)` modules,
//! and registered plugin bundles:
//! - [`hiraku_script::Severity::Error`] (`"authoring.runtime_contract"`) when a static
//!   literal violates [`hiraku_schema::NumericContract`] (guaranteeing an immediate
//!   runtime panic/error if executed).
//! - [`hiraku_script::Severity::Warning`] (`"authoring.hard_range"`) when a static
//!   literal is accepted by the runtime contract (or no runtime contract is declared)
//!   but falls outside the authoring `hard_min..=hard_max` bounds.
//! - Completely silent on soft-range exceedance (within `hard`) and on dynamic runtime
//!   expressions (`fadeVol`, `a * b`, `fnCall()`, interpolated values, etc.).

use std::collections::HashMap;

use hiraku_schema::{
    ArgProjection, CallableKey, InvocationSchema, InvocationVariantSchema, NumericLiteral,
    NumericPolicy, NumericRange, ParamDecl, ParameterOmission as SchemaOmission,
    PluginSchemaBundle, PropertySchema, ScriptDomain, StructSchema, StructSchemaRef, ValueDomain,
};
use hiraku_script::{
    Argument, Block, BoundSlot, CallParamSpec, CallShapeSignature, ConstValue, Diagnostic,
    DiagnosticLabel, Expr, ExprKind, MapField, NumberUnit,
    ParameterOmission as CallOmission, Program, ScriptDuration, ScriptSource, Span, Stmt,
    TypeExpr, TypeExprKind, bind_call_shape, parse_program, split_call_arguments,
};

use super::authoring_schema::{harvest_script_module_schemas, universal_schema_bundle};

/// Diagnostic code emitted when a static literal violates a host `runtime_contract`.
pub const CODE_RUNTIME_CONTRACT_VIOLATION: &str = "authoring.runtime_contract";

/// Diagnostic code emitted when a static literal exceeds an authoring `hard` range.
pub const CODE_AUTHORING_HARD_RANGE_EXCEEDED: &str = "authoring.hard_range";

/// Runs Level-1 static authoring literal range checks across `sources` in `domain`,
/// combining the built-in [`universal_schema_bundle`] with any `@:attr(...)` schemas
/// harvested from `sources`.
pub fn check_authoring_literals(
    domain: impl Into<ScriptDomain>,
    sources: &[ScriptSource],
) -> Vec<Diagnostic> {
    check_authoring_literals_with_bundles(domain, sources, &[])
}

/// Runs Level-1 static authoring literal range checks across `sources` in `domain`,
/// merging the built-in [`universal_schema_bundle`], harvested project `.hks` schemas,
/// and any extra `extra_bundles` (such as external plugin manifests).
pub fn check_authoring_literals_with_bundles(
    domain: impl Into<ScriptDomain>,
    sources: &[ScriptSource],
    extra_bundles: &[PluginSchemaBundle],
) -> Vec<Diagnostic> {
    let domain = domain.into();
    let mut parsed_programs: Vec<(&ScriptSource, Option<String>, Program)> = Vec::new();
    for src in sources {
        if let Ok(program) = parse_program(&src.source) {
            let inferred_ns = src
                .namespace
                .clone()
                .or_else(|| infer_module_stem(&src.path));
            parsed_programs.push((src, inferred_ns, program));
        }
    }

    let mut catalog = MergedSchemaCatalog::new(domain);
    catalog.absorb_bundle(&universal_schema_bundle(domain), None);
    for bundle in extra_bundles {
        catalog.absorb_bundle(bundle, None);
    }
    for (src, inferred_ns, _) in &parsed_programs {
        let user_bundle = harvest_script_module_schemas(domain, *src);
        catalog.absorb_bundle(&user_bundle, inferred_ns.as_deref());
    }

    let mut diagnostics = Vec::new();
    for (src, inferred_ns, program) in &parsed_programs {
        let mut checker = SourceLiteralChecker {
            source_id: hiraku_script::SourceId::new(&src.path),
            local_module: inferred_ns.as_deref(),
            catalog: &catalog,
            scopes: vec![ScopeBindings::default()],
            ui_parent_stack: Vec::new(),
            diagnostics: &mut diagnostics,
        };
        checker.check_program(program);
    }
    diagnostics
}

fn infer_module_stem(path: &str) -> Option<String> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.strip_suffix(".hks")?;
    (!stem.is_empty()).then(|| stem.to_owned())
}

#[derive(Default)]
struct MergedSchemaCatalog {
    domain: ScriptDomain,
    invocations: HashMap<CallableKey, InvocationSchema>,
    /// Secondary index mapping `(module_stem, public_name)` -> `CallableKey` for `@mod.fn(...)`.
    module_functions: HashMap<(String, String), CallableKey>,
    structs: HashMap<StructSchemaRef, StructSchema>,
    structs_by_name: HashMap<String, StructSchemaRef>,
}

impl MergedSchemaCatalog {
    fn new(domain: ScriptDomain) -> Self {
        Self {
            domain,
            ..Self::default()
        }
    }

    fn absorb_bundle(&mut self, bundle: &PluginSchemaBundle, module_alias: Option<&str>) {
        for (id, st) in &bundle.structs {
            self.structs_by_name
                .insert(st.public_name.clone(), id.clone());
            self.structs.insert(id.clone(), st.clone());
        }
        for inv in &bundle.invocations {
            if let Some(alias) = module_alias
                && inv.callable.receiver_type.is_none()
            {
                self.module_functions.insert(
                    (alias.to_owned(), inv.callable.public_name.clone()),
                    inv.callable.clone(),
                );
            }
            if let Some(mod_name) = &inv.callable.module
                && inv.callable.receiver_type.is_none()
            {
                self.module_functions.insert(
                    (mod_name.clone(), inv.callable.public_name.clone()),
                    inv.callable.clone(),
                );
            }
            self.invocations
                .insert(inv.callable.clone(), inv.clone());
        }
    }

    fn resolve_global(&self, name: &str, local_module: Option<&str>) -> Option<&InvocationSchema> {
        if let Some(mod_name) = local_module {
            let local_key = CallableKey::namespaced(self.domain, mod_name, name);
            if let Some(inv) = self.invocations.get(&local_key) {
                return Some(inv);
            }
        }
        let key = CallableKey::global(self.domain, name);
        self.invocations.get(&key)
    }

    fn resolve_namespaced(&self, module: &str, name: &str) -> Option<&InvocationSchema> {
        let direct = CallableKey::namespaced(self.domain, module, name);
        if let Some(inv) = self.invocations.get(&direct) {
            return Some(inv);
        }
        let key = self
            .module_functions
            .get(&(module.to_owned(), name.to_owned()))?;
        self.invocations.get(key)
    }

    fn resolve_method(&self, receiver_type: &str, method: &str) -> Option<&InvocationSchema> {
        let key = CallableKey::method(self.domain, receiver_type, method);
        self.invocations.get(&key)
    }

    fn resolve_struct(&self, schema_ref: &StructSchemaRef) -> Option<&StructSchema> {
        self.structs.get(schema_ref).or_else(|| {
            let mapped = self.structs_by_name.get(schema_ref.as_str())?;
            self.structs.get(mapped)
        })
    }

    fn resolve_struct_by_name(&self, name: &str) -> Option<&StructSchema> {
        let id = self.structs_by_name.get(name)?;
        self.structs.get(id)
    }
}

#[derive(Clone, Debug)]
enum LocalBinding {
    ValueType(String),
    ModuleAlias(String),
    ImportedCallable(CallableKey),
}

#[derive(Clone, Default)]
struct ScopeBindings {
    locals: HashMap<String, LocalBinding>,
}

struct SourceLiteralChecker<'a> {
    source_id: hiraku_script::SourceId,
    local_module: Option<&'a str>,
    catalog: &'a MergedSchemaCatalog,
    scopes: Vec<ScopeBindings>,
    ui_parent_stack: Vec<crate::ui::ButtonParentAxisConstraint>,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl<'a> SourceLiteralChecker<'a> {
    fn push_scope(&mut self) {
        self.scopes.push(ScopeBindings::default());
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn bind_local(&mut self, name: String, binding: LocalBinding) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.locals.insert(name, binding);
        }
    }

    fn lookup_local(&self, name: &str) -> Option<&LocalBinding> {
        for scope in self.scopes.iter().rev() {
            if let Some(binding) = scope.locals.get(name) {
                return Some(binding);
            }
        }
        None
    }

    fn check_program(&mut self, program: &Program) {
        for stmt in &program.statements {
            self.check_stmt(stmt, None);
        }
    }

    fn check_block(&mut self, block: &Block) {
        self.push_scope();
        for stmt in &block.statements {
            self.check_stmt(stmt, None);
        }
        self.pop_scope();
    }

    fn check_stmt(&mut self, stmt: &Stmt, extend_receiver: Option<&str>) {
        match stmt {
            Stmt::Function {
                context_parameters,
                parameters,
                body,
                ..
            } => {
                let saved_ui_parents = std::mem::take(&mut self.ui_parent_stack);
                self.push_scope();
                for param in context_parameters.iter().chain(parameters.iter()) {
                    if param.name == "self" {
                        if let Some(receiver) = extend_receiver {
                            self.bind_local(
                                "self".into(),
                                LocalBinding::ValueType(receiver.to_owned()),
                            );
                        }
                    } else if let Some(ty) = &param.ty
                        && let Some(type_name) = extract_named_type(ty)
                    {
                        self.bind_local(param.name.clone(), LocalBinding::ValueType(type_name));
                    }
                }
                for inner in &body.statements {
                    self.check_stmt(inner, extend_receiver);
                }
                self.pop_scope();
                self.ui_parent_stack = saved_ui_parents;
            }
            Stmt::Extend {
                target, methods, ..
            } => {
                let target_name = extract_named_type(target);
                for method in methods {
                    self.check_stmt(method, target_name.as_deref());
                }
            }
            Stmt::Property { getter, setter, .. } => {
                self.check_block(getter);
                if let Some((_, set_block)) = setter {
                    self.check_block(set_block);
                }
            }
            Stmt::Let {
                name,
                type_annotation,
                value,
                ..
            }
            | Stmt::Global {
                name,
                type_annotation,
                value: Some(value),
                ..
            } => {
                if let Some(ty) = type_annotation
                    && let Some(struct_name) = extract_named_type(ty)
                    && let Some(st) = self.catalog.resolve_struct_by_name(&struct_name)
                {
                    self.check_expr_with_expected_struct(value, st);
                    self.bind_local(name.clone(), LocalBinding::ValueType(struct_name));
                    return;
                }
                if let Some(mod_name) = extract_module_ref(value) {
                    self.bind_local(name.clone(), LocalBinding::ModuleAlias(mod_name));
                    return;
                }
                let inferred = self.check_expr(value);
                if let Some(ty_name) = type_annotation
                    .as_ref()
                    .and_then(extract_named_type)
                    .or(inferred)
                {
                    self.bind_local(name.clone(), LocalBinding::ValueType(ty_name));
                }
            }
            Stmt::LetDestructure { names, value, .. } => {
                let _ = self.check_expr(value);
                if let Some(mod_name) = extract_module_ref(value) {
                    for (member_name, _) in names {
                        if let Some(inv) = self.catalog.resolve_namespaced(&mod_name, member_name) {
                            self.bind_local(
                                member_name.clone(),
                                LocalBinding::ImportedCallable(inv.callable.clone()),
                            );
                        }
                    }
                }
            }
            Stmt::LetTuple { value, .. } => {
                let _ = self.check_expr(value);
            }
            Stmt::Assign { target, value, .. } => {
                let _ = self.check_expr(target);
                let _ = self.check_expr(value);
            }
            Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr(value) => {
                self.check_ui_intrinsic_button_cycle(value);
                let _ = self.check_expr(value);
            }
            Stmt::While {
                condition, body, ..
            } => {
                let _ = self.check_expr(condition);
                self.check_block(body);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { value, .. }
                        | hiraku_script::IfLetClause::Condition(value) => {
                            let _ = self.check_expr(value);
                        }
                    }
                }
                self.check_block(body);
            }
            Stmt::Return { value: None, .. }
            | Stmt::Global { value: None, .. }
            | Stmt::Protocol { .. }
            | Stmt::Enum { .. }
            | Stmt::Struct { .. }
            | Stmt::TypeAlias { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. } => {}
        }
    }

    fn check_expr_with_expected_struct(&mut self, expr: &Expr, expected: &StructSchema) {
        if let ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } =
            &expr.kind
        {
            self.check_struct_literal_fields(fields, expected);
        } else {
            let _ = self.check_expr(expr);
        }
    }

    /// Recursively checks `expr` and returns its inferred nominal return/value type if known.
    fn check_expr(&mut self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Ident(name) => match self.lookup_local(name) {
                Some(LocalBinding::ValueType(ty)) => Some(ty.clone()),
                _ => None,
            },
            ExprKind::TypedStructLiteral { type_name, fields } => {
                let short_name = type_name.rsplit('.').next().unwrap_or(type_name);
                if let Some(st) = self.catalog.resolve_struct_by_name(short_name) {
                    self.check_struct_literal_fields(fields, st);
                } else {
                    for field in fields {
                        let _ = self.check_expr(&field.value);
                    }
                }
                Some(short_name.to_owned())
            }
            ExprKind::StructLiteral(fields) => {
                for field in fields {
                    let _ = self.check_expr(&field.value);
                }
                None
            }
            ExprKind::Call {
                callee,
                arguments,
                trailing_block,
                ..
            } => self.check_call_expr(callee, arguments, trailing_block.as_ref()),
            ExprKind::Member { object, .. }
            | ExprKind::SafeMember { object, .. }
            | ExprKind::TupleIndex { object, .. } => {
                let _ = self.check_expr(object);
                None
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                let _ = self.check_expr(condition);
                self.check_block(then_block);
                if let Some(else_blk) = else_block {
                    self.check_block(else_blk);
                }
                None
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { value, .. }
                        | hiraku_script::IfLetClause::Condition(value) => {
                            let _ = self.check_expr(value);
                        }
                    }
                }
                self.check_block(then_block);
                if let Some(else_blk) = else_block {
                    self.check_block(else_blk);
                }
                None
            }
            ExprKind::When { value, arms } => {
                let _ = self.check_expr(value);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        let _ = self.check_expr(guard);
                    }
                    self.check_block(&arm.body);
                }
                None
            }
            ExprKind::Lambda { parameters, body } => {
                self.push_scope();
                for param in parameters {
                    if let Some(ty) = &param.ty
                        && let Some(type_name) = extract_named_type(ty)
                    {
                        self.bind_local(param.name.clone(), LocalBinding::ValueType(type_name));
                    }
                }
                for stmt in &body.statements {
                    self.check_stmt(stmt, None);
                }
                self.pop_scope();
                None
            }
            ExprKind::Block(block) => {
                self.check_block(block);
                None
            }
            ExprKind::String { interpolations, .. } => {
                for interp in interpolations {
                    let _ = self.check_expr(interp);
                }
                Some("String".into())
            }
            ExprKind::UnaryMinus(inner) | ExprKind::Not(inner) | ExprKind::NonNull(inner) => {
                self.check_expr(inner)
            }
            ExprKind::Cast { value, ty, .. } => {
                let _ = self.check_expr(value);
                extract_named_type(ty)
            }
            ExprKind::Elvis { value, fallback } => {
                let left = self.check_expr(value);
                let right = self.check_expr(fallback);
                left.or(right)
            }
            ExprKind::Binary { left, right, .. } => {
                let _ = self.check_expr(left);
                let _ = self.check_expr(right);
                None
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                for item in items {
                    let _ = self.check_expr(item);
                }
                None
            }
            ExprKind::Bool(_) => Some("Bool".into()),
            ExprKind::Integer(_) => Some("Int".into()),
            ExprKind::Duration(_) => Some("Duration".into()),
            ExprKind::Number { .. } => Some("Float".into()),
            ExprKind::ModuleRef { .. }
            | ExprKind::ModuleValue(_)
            | ExprKind::Unit
            | ExprKind::Null
            | ExprKind::Ellipsis
            | ExprKind::Symbol(_) => None,
        }
    }

    fn check_call_expr(
        &mut self,
        callee: &Expr,
        arguments: &[Argument],
        trailing_block: Option<&Block>,
    ) -> Option<String> {
        let resolved_inv = match &callee.kind {
            ExprKind::Ident(name) => {
                if let Some(LocalBinding::ImportedCallable(key)) = self.lookup_local(name).cloned()
                {
                    self.catalog.invocations.get(&key)
                } else {
                    self.catalog.resolve_global(name, self.local_module)
                }
            }
            ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                if let Some(mod_name) = self.resolve_namespace_target(object) {
                    self.catalog.resolve_namespaced(&mod_name, name)
                } else {
                    let receiver_ty = self.check_expr(object);
                    receiver_ty
                        .as_deref()
                        .and_then(|rx| self.catalog.resolve_method(rx, name))
                }
            }
            _ => {
                let _ = self.check_expr(callee);
                None
            }
        };

        // Always recurse into arguments and trailing block so nested calls are checked too.
        let mut return_type = None;
        if let Some(invocation) = resolved_inv {
            return_type = self.validate_invocation_arguments(
                invocation,
                callee.span,
                arguments,
                trailing_block,
            );
        }

        for arg in arguments {
            let _ = self.check_expr(&arg.value);
        }
        if let Some(block) = trailing_block {
            let pushed_ui_parent = ui_container_parent_for_callee(callee);
            if let Some(parent) = pushed_ui_parent {
                self.ui_parent_stack.push(parent);
            }
            self.check_block(block);
            if pushed_ui_parent.is_some() {
                self.ui_parent_stack.pop();
            }
        }

        return_type.or_else(|| {
            resolved_inv
                .and_then(|inv| inv.overloads.first())
                .map(|ov| ov.return_type.clone())
        })
    }

    fn resolve_namespace_target(&self, object: &Expr) -> Option<String> {
        if let Some(mod_name) = extract_module_ref(object) {
            return Some(mod_name);
        }
        if let ExprKind::Ident(ident) = &object.kind {
            if let Some(LocalBinding::ModuleAlias(alias)) = self.lookup_local(ident) {
                return Some(alias.clone());
            }
            if self.lookup_local(ident).is_none() {
                // Static engine namespace selector such as `scene`, `story`, `audio`, `ui`, `stage`, `profile`.
                return Some(ident.clone());
            }
        }
        None
    }

    fn validate_invocation_arguments(
        &mut self,
        invocation: &InvocationSchema,
        call_span: Span,
        arguments: &[Argument],
        trailing_block: Option<&Block>,
    ) -> Option<String> {
        let (paren_args, trailing_syntax) = split_call_arguments(arguments, trailing_block);

        // P2-11: Invocation-level diagnostic for empty `.size()` / `.minSize()` / `.maxSize()`.
        if invocation.callable.receiver_type.as_deref() == Some("UiNode")
            && matches!(
                invocation.callable.public_name.as_str(),
                "size" | "minSize" | "maxSize"
            )
            && paren_args.is_empty()
        {
            let name = &invocation.callable.public_name;
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`UiNode.{name}()` requires at least one of `width` or `height`"
                ))
                .with_code(CODE_RUNTIME_CONTRACT_VIOLATION)
                .with_label(DiagnosticLabel::primary(
                    self.source_id.clone(),
                    call_span.range(),
                )),
            );
        }

        // Select the best matching overload via `bind_call_shape` (preferring an overload where
        // literal argument categories also match formal parameter domains when multiple arities tie).
        let mut matched: Option<(&InvocationVariantSchema, hiraku_script::BoundCall)> = None;
        for variant in &invocation.overloads {
            let call_sig = build_call_shape_signature(variant);
            if let Ok(bound) = bind_call_shape(&call_sig, paren_args, trailing_syntax) {
                let compatible = overload_literals_compatible(variant, &bound, paren_args);
                if compatible {
                    matched = Some((variant, bound));
                    break;
                }
                if matched.is_none() {
                    matched = Some((variant, bound));
                }
            }
        }

        let (variant, bound) = matched?;

        for projected in &variant.projections {
            match &projected.projection {
                ArgProjection::Single { param } => {
                    if let Some(BoundSlot::Explicit {
                        source_arg_index, ..
                    }) = bound.slots.get(param.index())
                        && let Some(arg) = paren_args.get(*source_arg_index)
                    {
                        self.validate_arg_against_property(
                            invocation,
                            variant.params.get(param.index()),
                            &projected.property,
                            &arg.value,
                        );
                    }
                }
                ArgProjection::Composite { channels } => {
                    for channel in channels {
                        if let Some(BoundSlot::Explicit {
                            source_arg_index, ..
                        }) = bound.slots.get(channel.param.index())
                            && let Some(arg) = paren_args.get(*source_arg_index)
                        {
                            let param_decl = variant.params.get(channel.param.index());
                            let effective_policy = channel
                                .numeric
                                .as_ref()
                                .or(projected.property.numeric.as_ref());
                            self.validate_scalar_expr_against_policy(
                                invocation,
                                param_decl
                                    .map(|p| p.names.display_label.as_str())
                                    .unwrap_or(channel.channel_label.as_str()),
                                effective_policy,
                                &arg.value,
                            );
                        }
                    }
                }
                ArgProjection::RecordExpand { param, schema } => {
                    if let Some(BoundSlot::Explicit {
                        source_arg_index, ..
                    }) = bound.slots.get(param.index())
                        && let Some(arg) = paren_args.get(*source_arg_index)
                        && let Some(st) = self.catalog.resolve_struct(schema)
                        && let ExprKind::StructLiteral(fields)
                        | ExprKind::TypedStructLiteral { fields, .. } = &arg.value.kind
                    {
                        self.check_struct_literal_fields(fields, st);
                    }
                }
            }
        }

        Some(variant.return_type.clone())
    }

    /// P2-11 & R2-P1-3: Detect positioned-child collapse and circular percentage/fill
    /// sizing inside `button { ... }` using the same per-axis constraint model as runtime
    /// materialization (respecting flex parent main axis, authored-root fill, positive
    /// `.minSize(...)`, `.width(.fit)` overrides, and reactive `.fit` getters).
    fn check_ui_intrinsic_button_cycle(&mut self, expr: &Expr) {
        let (root_call, button_mods) = unwrap_fluent_chain(expr);
        let ExprKind::Call {
            callee,
            trailing_block: Some(body),
            ..
        } = &root_call.kind
        else {
            return;
        };
        if !matches!(&callee.kind, ExprKind::Ident(name) if name == "button") {
            return;
        }
        let parent = self
            .ui_parent_stack
            .last()
            .copied()
            .unwrap_or(crate::ui::ButtonParentAxisConstraint::AuthoredRoot);
        let mut sizing = crate::ui::ButtonAxisSizing {
            width: crate::ui::AxisSizeState::Omitted,
            height: crate::ui::AxisSizeState::Omitted,
            has_weight: false,
            positive_min_width: false,
            positive_min_height: false,
            positive_aspect_ratio: false,
        };
        for (name, args, _) in &button_mods {
            match *name {
                "fill" => {
                    sizing.width = crate::ui::AxisSizeState::Definite;
                    sizing.height = crate::ui::AxisSizeState::Definite;
                }
                "fillWidth" => sizing.width = crate::ui::AxisSizeState::Definite,
                "fillHeight" => sizing.height = crate::ui::AxisSizeState::Definite,
                "weight" => sizing.has_weight = true,
                "width" => {
                    sizing.width = args
                        .first()
                        .map_or(crate::ui::AxisSizeState::Definite, |a| {
                            expr_to_axis_size_state(&a.value)
                        });
                }
                "height" => {
                    sizing.height = args
                        .first()
                        .map_or(crate::ui::AxisSizeState::Definite, |a| {
                            expr_to_axis_size_state(&a.value)
                        });
                }
                "size" => {
                    if let Some(w) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("width"))
                        .or_else(|| args.first().filter(|a| a.label.is_none()))
                    {
                        sizing.width = expr_to_axis_size_state(&w.value);
                    }
                    if let Some(h) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("height"))
                        .or_else(|| args.get(1).filter(|a| a.label.is_none()))
                    {
                        sizing.height = expr_to_axis_size_state(&h.value);
                    }
                }
                "minSize" => {
                    if let Some(w) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("width"))
                        .or_else(|| args.first().filter(|a| a.label.is_none()))
                    {
                        sizing.positive_min_width = expr_is_positive_min_dim(&w.value);
                    }
                    if let Some(h) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("height"))
                        .or_else(|| args.get(1).filter(|a| a.label.is_none()))
                    {
                        sizing.positive_min_height = expr_is_positive_min_dim(&h.value);
                    }
                }
                "aspectRatio" => {
                    sizing.positive_aspect_ratio = args
                        .first()
                        .is_some_and(|a| expr_is_positive_scalar(&a.value));
                }
                _ => {}
            }
        }
        let child_exprs: Vec<&Expr> = body
            .statements
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Expr(e) => Some(e),
                _ => None,
            })
            .collect();
        let [child_expr] = child_exprs.as_slice() else {
            return;
        };
        let (_, child_mods) = unwrap_fluent_chain(child_expr);
        if let Some((_, _, pos_span)) = child_mods.iter().find(|(name, _, _)| *name == "position") {
            let (nonzero_w, nonzero_h) = sizing.nonzero_for_positioned(parent);
            if !nonzero_w || !nonzero_h {
                self.diagnostics.push(
                    Diagnostic::error(
                        "positioned content inside an unsized `button` collapses the button hit box to 0x0; move `.position(...)` and `.size(...)` onto the outer `button`",
                    )
                    .with_code(CODE_RUNTIME_CONTRACT_VIOLATION)
                    .with_label(DiagnosticLabel::primary(
                        self.source_id.clone(),
                        pos_span.range(),
                    )),
                );
            }
            return;
        }
        let (button_has_w, button_has_h) = sizing.effective_definite(parent);
        if button_has_w && button_has_h {
            return;
        }
        let mut pct_w_span = None;
        let mut pct_h_span = None;
        for (name, args, span) in &child_mods {
            match *name {
                "fill" => {
                    pct_w_span = Some(*span);
                    pct_h_span = Some(*span);
                }
                "fillWidth" => pct_w_span = Some(*span),
                "fillHeight" => pct_h_span = Some(*span),
                "width" => {
                    pct_w_span = args
                        .first()
                        .is_some_and(|a| expr_is_pct_or_fill(&a.value))
                        .then_some(*span);
                }
                "height" => {
                    pct_h_span = args
                        .first()
                        .is_some_and(|a| expr_is_pct_or_fill(&a.value))
                        .then_some(*span);
                }
                "size" => {
                    if let Some(w) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("width"))
                        .or_else(|| args.first().filter(|a| a.label.is_none()))
                    {
                        pct_w_span = expr_is_pct_or_fill(&w.value).then_some(*span);
                    }
                    if let Some(h) = args
                        .iter()
                        .find(|a| a.label.as_deref() == Some("height"))
                        .or_else(|| args.get(1).filter(|a| a.label.is_none()))
                    {
                        pct_h_span = expr_is_pct_or_fill(&h.value).then_some(*span);
                    }
                }
                _ => {}
            }
        }
        if !button_has_w
            && let Some(span) = pct_w_span
        {
            self.diagnostics.push(
                Diagnostic::error(
                    "percentage or `.fill()` width inside an intrinsic `button` creates a circular sizing dependency; give the button an explicit width",
                )
                .with_code(CODE_RUNTIME_CONTRACT_VIOLATION)
                .with_label(DiagnosticLabel::primary(
                    self.source_id.clone(),
                    span.range(),
                )),
            );
        }
        if !button_has_h
            && let Some(span) = pct_h_span
        {
            self.diagnostics.push(
                Diagnostic::error(
                    "percentage or `.fill()` height inside an intrinsic `button` creates a circular sizing dependency; give the button an explicit height",
                )
                .with_code(CODE_RUNTIME_CONTRACT_VIOLATION)
                .with_label(DiagnosticLabel::primary(
                    self.source_id.clone(),
                    span.range(),
                )),
            );
        }
    }

    fn validate_arg_against_property(
        &mut self,
        invocation: &InvocationSchema,
        param_decl: Option<&ParamDecl>,
        property: &PropertySchema,
        expr: &Expr,
    ) {
        if let ValueDomain::Struct(schema_ref) = &property.domain
            && let Some(st) = self.catalog.resolve_struct(schema_ref)
            && let ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } =
                &expr.kind
        {
            self.check_struct_literal_fields(fields, st);
            return;
        }
        if let ValueDomain::Optional(inner) = &property.domain {
            if matches!(expr.kind, ExprKind::Null) {
                return;
            }
            self.validate_arg_against_property(invocation, param_decl, inner, expr);
            return;
        }

        if matches!(
            property.subtype,
            hiraku_schema::PropertySubType::CatalogSymbol(
                hiraku_schema::CatalogDomain::UiComponent
            )
        ) && matches!(expr.kind, ExprKind::String { .. })
        {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`{}` expects a UI component reference (`@module.fn`), not a String literal",
                    invocation.callable.qualified_name()
                ))
                .with_code(CODE_RUNTIME_CONTRACT_VIOLATION)
                .with_label(DiagnosticLabel::primary(
                    self.source_id.clone(),
                    expr.span.range(),
                )),
            );
            return;
        }

        let label = param_decl
            .map(|p| p.names.display_label.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(property.meta.label.as_str());
        self.validate_scalar_expr_against_policy(
            invocation,
            label,
            property.numeric.as_ref(),
            expr,
        );
    }

    fn check_struct_literal_fields(&mut self, fields: &[MapField], schema: &StructSchema) {
        for field in fields {
            if let Some(field_schema) = schema.field(&field.name) {
                self.check_struct_field_value(schema, &field_schema.property, &field.value);
            } else {
                let _ = self.check_expr(&field.value);
            }
        }
    }

    fn check_struct_field_value(
        &mut self,
        parent_struct: &StructSchema,
        property: &PropertySchema,
        expr: &Expr,
    ) {
        match &property.domain {
            ValueDomain::Struct(nested_ref) => {
                if let Some(nested) = self.catalog.resolve_struct(nested_ref)
                    && let ExprKind::StructLiteral(fields)
                    | ExprKind::TypedStructLiteral { fields, .. } = &expr.kind
                {
                    self.check_struct_literal_fields(fields, nested);
                    return;
                }
            }
            ValueDomain::Optional(inner) => {
                if !matches!(expr.kind, ExprKind::Null) {
                    self.check_struct_field_value(parent_struct, inner, expr);
                }
                return;
            }
            ValueDomain::VecN { .. } | ValueDomain::Color => {
                if let ExprKind::Tuple(items) | ExprKind::List(items) = &expr.kind {
                    for item in items {
                        self.emit_policy_check(
                            &format!("{}.{}", parent_struct.public_name, property.id),
                            &property.meta.label,
                            property.numeric.as_ref(),
                            item,
                        );
                    }
                    return;
                }
            }
            _ => {}
        }
        self.emit_policy_check(
            &format!("{}.{}", parent_struct.public_name, property.id),
            &property.meta.label,
            property.numeric.as_ref(),
            expr,
        );
        let _ = self.check_expr(expr);
    }

    fn validate_scalar_expr_against_policy(
        &mut self,
        invocation: &InvocationSchema,
        param_label: &str,
        policy: Option<&NumericPolicy>,
        expr: &Expr,
    ) {
        let owner = invocation.callable.qualified_name();
        if let ExprKind::Tuple(items) | ExprKind::List(items) = &expr.kind {
            for item in items {
                self.emit_policy_check(&owner, param_label, policy, item);
            }
            return;
        }
        self.emit_policy_check(&owner, param_label, policy, expr);
    }

    fn emit_policy_check(
        &mut self,
        owner: &str,
        param_label: &str,
        policy: Option<&NumericPolicy>,
        expr: &Expr,
    ) {
        let Some(policy) = policy else {
            return;
        };
        let Some((literal, raw_display, span)) = extract_static_numeric_literal(expr) else {
            // Dynamic runtime expression (variable, binary op, call, etc.) -> strictly silent!
            return;
        };

        // Tier 1: Host `runtime_contract` violation -> `Severity::Error`!
        if let Some(contract) = &policy.runtime_contract
            && !contract.accepts_literal(literal)
        {
            let bounds_desc = format_bounds(contract.min, contract.max, policy.authoring.unit);
            let diag = Diagnostic::error(format!(
                "`{owner}` argument `{param_label}` value `{raw_display}` violates runtime contract ({bounds_desc})"
            ))
            .with_code(CODE_RUNTIME_CONTRACT_VIOLATION)
            .with_label(DiagnosticLabel::primary(
                self.source_id.clone(),
                span.range(),
            ));
            self.diagnostics.push(diag);
            return;
        }

        // Tier 2: Authoring `hard` range violation (while accepted by runtime) -> `Severity::Warning`!
        if !authoring_hard_accepts(&policy.authoring, literal) {
            let bounds_desc = format_bounds(
                policy.authoring.hard_min,
                policy.authoring.hard_max,
                policy.authoring.unit,
            );
            let diag = Diagnostic::warning(format!(
                "`{owner}` argument `{param_label}` value `{raw_display}` exceeds authoring range ({bounds_desc})"
            ))
            .with_code(CODE_AUTHORING_HARD_RANGE_EXCEEDED)
            .with_label(DiagnosticLabel::primary(
                self.source_id.clone(),
                span.range(),
            ));
            self.diagnostics.push(diag);
        }
    }
}

fn authoring_hard_accepts(range: &NumericRange, literal: NumericLiteral) -> bool {
    if !literal.is_finite() {
        return false;
    }
    if let Some(hard_min) = range.hard_min
        && literal.partial_cmp_numeric(NumericLiteral::Float(hard_min))
            == Some(std::cmp::Ordering::Less)
    {
        return false;
    }
    if let Some(hard_max) = range.hard_max
        && literal.partial_cmp_numeric(NumericLiteral::Float(hard_max))
            == Some(std::cmp::Ordering::Greater)
    {
        return false;
    }
    true
}

fn format_bounds(
    min: Option<f64>,
    max: Option<f64>,
    unit: hiraku_schema::PropertyUnit,
) -> String {
    let fmt_val = |v: f64| -> String {
        if unit == hiraku_schema::PropertyUnit::Milliseconds {
            format!("{v}ms")
        } else if v.fract() == 0.0 && v.abs() < 1e15 {
            format!("{v:.1}")
        } else {
            format!("{v}")
        }
    };
    match (min, max) {
        (Some(lo), Some(hi)) => format!("{}..={}", fmt_val(lo), fmt_val(hi)),
        (Some(lo), None) => format!(">= {}", fmt_val(lo)),
        (None, Some(hi)) => format!("<= {}", fmt_val(hi)),
        (None, None) => "unbounded".into(),
    }
}

/// Extracts a statically known [`NumericLiteral`] from `expr` without evaluating
/// any runtime variables, arithmetic expressions, or function calls.
fn extract_static_numeric_literal(expr: &Expr) -> Option<(NumericLiteral, String, Span)> {
    match &expr.kind {
        ExprKind::Integer(v) => match i64::try_from(*v) {
            Ok(signed) => Some((NumericLiteral::Int(signed), signed.to_string(), expr.span)),
            Err(_) => Some((NumericLiteral::UInt(*v), v.to_string(), expr.span)),
        },
        ExprKind::Number { value, unit } if value.is_finite() => {
            let display = match unit {
                NumberUnit::Scalar => format!("{value}"),
            };
            Some((NumericLiteral::Float(*value), display, expr.span))
        }
        ExprKind::Duration(nanos) => {
            let signed = i64::try_from(*nanos).ok()?;
            let ms = (signed as f64) / 1_000_000.0;
            Some((
                NumericLiteral::DurationMs(ms),
                format_duration_nanos(signed),
                expr.span,
            ))
        }
        ExprKind::UnaryMinus(inner) => match &inner.kind {
            ExprKind::Integer(9_223_372_036_854_775_808) => Some((
                NumericLiteral::Int(i64::MIN),
                i64::MIN.to_string(),
                expr.span,
            )),
            ExprKind::Integer(v) => {
                let signed = i64::try_from(*v).ok()?.checked_neg()?;
                Some((NumericLiteral::Int(signed), signed.to_string(), expr.span))
            }
            ExprKind::Number { value, unit } if value.is_finite() => {
                let neg = -*value;
                let display = match unit {
                    NumberUnit::Scalar => format!("{neg}"),
                };
                Some((NumericLiteral::Float(neg), display, expr.span))
            }
            ExprKind::Duration(nanos) => {
                let neg = nanos.checked_neg().and_then(|n| i64::try_from(n).ok())?;
                let ms = (neg as f64) / 1_000_000.0;
                Some((
                    NumericLiteral::DurationMs(ms),
                    format_duration_nanos(neg),
                    expr.span,
                ))
            }
            _ => None,
        },
        _ => None,
    }
}

fn format_duration_nanos(nanos: i64) -> String {
    let dur = ScriptDuration::from_nanos(nanos);
    let ms = (nanos as f64) / 1_000_000.0;
    if nanos % 1_000_000_000 == 0 {
        format!("{}s", nanos / 1_000_000_000)
    } else if nanos % 1_000_000 == 0 {
        format!("{}ms", nanos / 1_000_000)
    } else {
        let _ = dur;
        format!("{ms}ms")
    }
}

fn extract_named_type(ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Named(name) => Some(name.clone()),
        TypeExprKind::Applied { name, .. } => Some(name.clone()),
        _ => None,
    }
}

fn extract_module_ref(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::ModuleRef {
            name: Some(name), ..
        } => Some(name.rsplit('.').next().unwrap_or(name).to_owned()),
        ExprKind::ModuleValue(name) => Some(name.rsplit('.').next().unwrap_or(name).to_owned()),
        _ => None,
    }
}

fn build_call_shape_signature(variant: &InvocationVariantSchema) -> CallShapeSignature {
    let params = variant
        .params
        .iter()
        .map(|param| {
            let omission = match &param.omission {
                SchemaOmission::Required => CallOmission::Required,
                SchemaOmission::DefaultConst(_) => CallOmission::DefaultConst(ConstValue::Null),
                SchemaOmission::ImplicitNone => CallOmission::ImplicitNone,
                SchemaOmission::NativeOmission => CallOmission::NativeOmission,
            };
            let accepts_callable = param.is_trailing_callable
                || param.type_name.contains("->")
                || param.type_name.contains("Function")
                || param.type_name == "Any";
            CallParamSpec {
                label: Some(param.names.external_label.clone()),
                omission,
                accepts_trailing_callable: accepts_callable,
            }
        })
        .collect();
    CallShapeSignature {
        params,
        is_variadic: false,
        variadic_accepts_callable: false,
        allow_labels: true,
    }
}

fn overload_literals_compatible(
    variant: &InvocationVariantSchema,
    bound: &hiraku_script::BoundCall,
    paren_args: &[Argument],
) -> bool {
    for (idx, slot) in bound.slots.iter().enumerate() {
        let Some(BoundSlot::Explicit {
            source_arg_index, ..
        }) = Some(slot)
        else {
            continue;
        };
        let Some(arg) = paren_args.get(*source_arg_index) else {
            continue;
        };
        let Some(param) = variant.params.get(idx) else {
            continue;
        };
        let base_type = param.type_name.trim_end_matches('?');
        match &arg.value.kind {
            ExprKind::String { .. }
                if matches!(base_type, "Int" | "UInt" | "Float" | "Duration" | "Bool") =>
            {
                return false;
            }
            ExprKind::Duration(_) if base_type != "Duration" && base_type != "Any" => {
                return false;
            }
            ExprKind::Number { .. } | ExprKind::Integer(_)
                if base_type == "Duration" || base_type == "String" || base_type == "Bool" =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}

fn unwrap_fluent_chain<'a>(mut expr: &'a Expr) -> (&'a Expr, Vec<(&'a str, &'a [Argument], Span)>) {
    let mut modifiers = Vec::new();
    while let ExprKind::Call {
        callee,
        arguments,
        ..
    } = &expr.kind
    {
        if let ExprKind::Member { object, name } = &callee.kind {
            modifiers.push((name.as_str(), arguments.as_slice(), callee.span));
            expr = object;
        } else {
            break;
        }
    }
    modifiers.reverse();
    (expr, modifiers)
}

fn ui_container_parent_for_callee(callee: &Expr) -> Option<crate::ui::ButtonParentAxisConstraint> {
    match &callee.kind {
        ExprKind::Ident(name) => match name.as_str() {
            "row" => Some(crate::ui::ButtonParentAxisConstraint::Row),
            "column" | "choiceOptions" => Some(crate::ui::ButtonParentAxisConstraint::Column),
            "box" | "grid" | "scroll" | "button" | "toggle" => {
                Some(crate::ui::ButtonParentAxisConstraint::Other)
            }
            _ => None,
        },
        ExprKind::Member { name, .. } if matches!(name.as_str(), "hovered" | "pressed" | "checked") => {
            Some(crate::ui::ButtonParentAxisConstraint::Other)
        }
        _ => None,
    }
}

fn expr_is_fit_literal(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Symbol(sym) => sym == "fit",
        ExprKind::Member { name, .. } => name == "fit",
        ExprKind::Block(block) => block_returns_fit_literal(block),
        ExprKind::Lambda { parameters, body } if parameters.is_empty() => {
            block_returns_fit_literal(body)
        }
        _ => false,
    }
}

fn block_returns_fit_literal(block: &Block) -> bool {
    match block.statements.as_slice() {
        [Stmt::Expr(inner)] | [Stmt::Return { value: Some(inner), .. }] => {
            expr_is_fit_literal(inner)
        }
        _ => false,
    }
}

fn expr_to_axis_size_state(expr: &Expr) -> crate::ui::AxisSizeState {
    if expr_is_fit_literal(expr) {
        crate::ui::AxisSizeState::Fit
    } else {
        crate::ui::AxisSizeState::Definite
    }
}

fn expr_is_positive_scalar(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Integer(n) => *n > 0,
        ExprKind::Number { value, .. } => value.is_finite() && *value > 0.0,
        ExprKind::UnaryMinus(_) => false,
        _ => true,
    }
}

fn expr_is_positive_min_dim(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Integer(n) => *n > 0,
        ExprKind::Number { value, .. } => value.is_finite() && *value > 0.0,
        ExprKind::UnaryMinus(_) => false,
        ExprKind::Call {
            callee, arguments, ..
        } => {
            let ctor = match &callee.kind {
                ExprKind::Symbol(sym) => Some(sym.as_str()),
                ExprKind::Member { name, .. } => Some(name.as_str()),
                _ => None,
            };
            if matches!(ctor, Some("px" | "pct" | "vw" | "vh")) {
                arguments
                    .first()
                    .is_some_and(|arg| expr_is_positive_scalar(&arg.value))
            } else {
                true
            }
        }
        ExprKind::Symbol(sym) if matches!(sym.as_str(), "fit" | "fill") => false,
        ExprKind::Member { name, .. } if matches!(name.as_str(), "fit" | "fill") => false,
        _ => true,
    }
}

fn expr_is_pct_or_fill(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Symbol(sym) => sym == "fill",
        ExprKind::Member { name, .. } => name == "fill",
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Symbol(sym) => sym == "pct",
            ExprKind::Member { name, .. } => name == "pct",
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::harvest_script_module_schemas;
    use hiraku_schema::ScriptDomain;
    use hiraku_script::Severity;

    #[test]
    fn color_slice_channels_enforce_distinct_per_channel_numeric_policies() {
        let lib_source = r#"
@:colorSlice(id: "glow", label: "Glow", start: 0, channels: 4)
global fn pulseGlow(
    @:range(0, 255) r: Int,
    @:range(0, 255) g: Int,
    @:range(0, 255) b: Int,
    @:range(0, 10) a: Int,
) {
}
"#;
        let user_bundle = harvest_script_module_schemas(ScriptDomain::Story, lib_source);
        let inv = &user_bundle.invocations[0];
        let ArgProjection::Composite { channels } = &inv.overloads[0].projections[0].projection
        else {
            panic!("expected Composite colorSlice projection");
        };
        assert_eq!(
            channels[0].numeric.unwrap().authoring.hard_max,
            Some(255.0)
        );
        assert_eq!(channels[3].numeric.unwrap().authoring.hard_max, Some(10.0));

        let fx_mod = ScriptSource {
            path: "fx.hks".into(),
            namespace: Some("fx".into()),
            source: lib_source.into(),
        };
        let ok_diags = check_authoring_literals(
            ScriptDomain::Story,
            &[
                fx_mod.clone(),
                ScriptSource {
                    path: "main.hks".into(),
                    namespace: None,
                    source: "let .{ pulseGlow } = @fx\npulseGlow(200, 120, 40, 8)\n".into(),
                },
            ],
        );
        assert!(ok_diags.is_empty(), "expected 0 diagnostics, got {ok_diags:?}");

        let bad_diags = check_authoring_literals(
            ScriptDomain::Story,
            &[
                fx_mod,
                ScriptSource {
                    path: "main.hks".into(),
                    namespace: None,
                    source: "let .{ pulseGlow } = @fx\npulseGlow(200, 120, 40, 50)\n".into(),
                },
            ],
        );
        assert_eq!(
            bad_diags.len(),
            1,
            "alpha = 50 must violate alpha's own @:range(0, 10) instead of inheriting R's 0..=255: {bad_diags:?}"
        );
        assert_eq!(bad_diags[0].severity, Severity::Warning);
        assert!(
            bad_diags[0].message.contains("50") && bad_diags[0].message.contains("10"),
            "unexpected diagnostic message: {}",
            bad_diags[0].message
        );
    }

    #[test]
    fn ui_modifier_runtime_contracts_and_hard_ranges_align_in_authoring_lint() {
        let bad_contract_src = "global fn view() -> UiNode {\n    box {\n        button { text(\"Go\") }.hoverScale(-1.0).pressScale(0.0).scrollSpeed(-5.0)\n    }\n}\n";
        let diags = check_authoring_literals(
            ScriptDomain::Ui,
            &[ScriptSource {
                path: "ui/test.hks".into(),
                namespace: Some("ui.test".into()),
                source: bad_contract_src.into(),
            }],
        );
        assert_eq!(
            diags.len(),
            3,
            "hoverScale(-1.0), pressScale(0.0), and scrollSpeed(-5.0) must emit runtime_contract errors: {diags:?}"
        );
        assert!(
            diags.iter().all(|d| d.severity == Severity::Error),
            "expected Error severity for positive() runtime contract violations: {diags:?}"
        );

        let soft_exceed_src = "global fn view() -> UiNode {\n    box {\n        button { text(\"Go\") }.hoverScale(3.5).hoverScale(15.0)\n    }\n}\n";
        let soft_diags = check_authoring_literals(
            ScriptDomain::Ui,
            &[ScriptSource {
                path: "ui/test.hks".into(),
                namespace: Some("ui.test".into()),
                source: soft_exceed_src.into(),
            }],
        );
        assert_eq!(
            soft_diags.len(),
            1,
            "hoverScale(3.5) is within hard_max 10.0 while hoverScale(15.0) exceeds hard_max: {soft_diags:?}"
        );
        assert_eq!(soft_diags[0].severity, Severity::Warning);
    }
}
