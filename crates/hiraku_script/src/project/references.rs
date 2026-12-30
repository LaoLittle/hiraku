//! Untyped facts for embeddings that choose which files to submit to the project compiler.
//! These never grant visibility or replace the compiler's type/import checks.
use crate::{Argument, Block, Expr, ExprKind, FunctionParameter, Program, Stmt, TypeExpr, TypeExprKind};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct SourceExports {
    pub names: BTreeSet<String>,
    pub members: BTreeSet<String>,
    /// A statement can invoke this module without spelling its hook's name.
    pub statement_hook: bool,
}

impl SourceExports {
    pub fn collect(program: &Program) -> Self {
        let mut exports = Self::default();
        for stmt in &program.statements {
            if let Some((name, true)) = crate::named::declaration(stmt) {
                insert(&mut exports.names, name);
                exports.statement_hook |= statement_hook(stmt);
            }
            if let Stmt::Extend { methods, .. } = stmt {
                for method in methods {
                    if let Some((name, true)) = crate::named::declaration(method) {
                        insert(&mut exports.members, name);
                        exports.statement_hook |= statement_hook(method);
                    }
                }
            }
        }
        exports
    }
}

#[derive(Default)]
pub struct SourceReferences {
    /// Static `@` module paths referenced anywhere in the file, with their anchor and trailing segments.
    pub module_refs: Vec<(crate::ast::ModuleAnchor, Vec<String>)>,
    /// Static `@` module arguments passed to terminal jump calls (`story.goto(@target)`,
    /// `.onExpire(@target)`) that only need `@target` to exist as a `Module` value without
    /// compiling `@target`'s body or transitive story graph into the caller.
    pub shallow_module_refs: Vec<(crate::ast::ModuleAnchor, Vec<String>)>,
    /// Static `@` UI component function references passed to UI screen lifecycle calls
    /// (`ui.open(@target.fn, ...)`, `ui.mount(@target.fn, ...)`, `ui.set(role, @target.fn)`,
    /// `ui.withRole(role, @target.fn)`, `.allowOverlay(@target.fn)`). The target executes in
    /// its own isolated `UiComposition` rather than being invoked directly inside the caller,
    /// so UI callers only need its declaration stub unless they also import it directly.
    pub shallow_ui_refs: Vec<(crate::ast::ModuleAnchor, Vec<String>)>,
    /// Unbound root names and qualified paths (not strings, labels, or locals).
    pub names: BTreeSet<String>,
    /// Receivers need not have a syntactically apparent type before inference.
    pub members: BTreeSet<String>,
    /// References to the watched callable or its possible unqualified import alias.
    /// None means the first argument is dynamic, or the callable escaped as a value.
    pub calls: BTreeSet<(String, Option<String>)>,
    /// Static `@` module arguments passed to the watched callable (e.g. `story.call(@ch01.adv01)`).
    pub module_calls: BTreeSet<(String, Option<(crate::ast::ModuleAnchor, Vec<String>)>)>,
}

impl SourceReferences {
    pub fn collect(program: &Program, watched: &str) -> Result<Self, &'static str> {
        let mut walker = Walker { facts: Self::default(), scopes: vec![BTreeSet::new()], watched };
        for stmt in &program.statements {
            if let Some((name, _)) = crate::named::declaration(stmt) { walker.bind(name); }
        }
        for stmt in &program.statements { walker.statement(stmt); }
        Ok(walker.facts)
    }
}

fn statement_hook(stmt: &Stmt) -> bool {
    matches!(stmt, Stmt::Function { attributes, .. } if attributes.iter().any(|a| a.name == "statementCommit"))
}

fn insert(set: &mut BTreeSet<String>, name: &str) {
    if !set.contains(name) { set.insert(name.to_owned()); }
}

#[derive(Clone, Copy)]
enum ShallowTarget {
    Story,
    Ui,
}

struct Walker<'a> {
    facts: SourceReferences,
    scopes: Vec<BTreeSet<String>>,
    watched: &'a str,
}

impl Walker<'_> {
    fn bind(&mut self, name: &str) { insert(self.scopes.last_mut().unwrap(), name); }

    fn free(&self, path: &str) -> bool {
        let root = path.split('.').next().unwrap_or(path);
        !self.scopes.iter().rev().any(|scope| scope.contains(root))
    }

    fn name(&mut self, name: &str) {
        if self.free(name) { insert(&mut self.facts.names, name); }
    }

    fn block(&mut self, block: &Block) {
        self.scopes.push(BTreeSet::new());
        for stmt in &block.statements { self.statement(stmt); }
        self.scopes.pop();
    }

    fn parameters(&mut self, parameters: &[FunctionParameter]) {
        for parameter in parameters {
            if let Some(ty) = &parameter.ty { self.ty(ty); }
            if let Some(default) = &parameter.default { self.expr(default); }
            self.bind(&parameter.name);
        }
    }

    fn statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Return { value, .. } => if let Some(value) = value { self.expr(value); },
            Stmt::Let { name, type_annotation, value, .. } => {
                if let Some(ty) = type_annotation { self.ty(ty); }
                self.expr(value);
                self.bind(name);
            }
            Stmt::LetTuple { pattern, type_annotation, value, .. } => {
                if let Some(ty) = type_annotation { self.ty(ty); }
                self.expr(value);
                pattern.for_each_binding(|name, _, _| self.bind(name));
            }
            Stmt::LetDestructure { names, value, .. } => {
                self.expr(value);
                for (name, _) in names {
                    self.bind(name);
                }
            }
            Stmt::Global { type_annotation, value, .. } => {
                if let Some(ty) = type_annotation { self.ty(ty); }
                if let Some(value) = value { self.expr(value); }
            }
            Stmt::Function { context_parameters, parameters, type_parameters, bounds, return_type, body, .. } => {
                self.scopes.push(type_parameters.iter().cloned().collect());
                for bound in bounds { self.ty(&bound.protocol); }
                self.parameters(context_parameters);
                self.parameters(parameters);
                if let Some(ty) = return_type { self.ty(ty); }
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Struct { ty, type_parameters, .. } | Stmt::TypeAlias { ty, type_parameters, .. } => {
                self.scopes.push(type_parameters.iter().cloned().collect());
                self.ty(ty);
                self.scopes.pop();
            }
            Stmt::Enum { variants, type_parameters, .. } => {
                self.scopes.push(type_parameters.iter().cloned().collect());
                for variant in variants { for field in &variant.fields { self.ty(field); } }
                self.scopes.pop();
            }
            Stmt::Extend { target, protocol, methods, .. } => {
                self.ty(target);
                if let Some(ty) = protocol { self.ty(ty); }
                self.scopes.push(BTreeSet::from(["Self".to_owned()]));
                for method in methods { self.statement(method); }
                self.scopes.pop();
            }
            Stmt::Protocol { methods, type_parameters, .. } => {
                let mut scope: BTreeSet<String> = type_parameters.iter().cloned().collect();
                scope.insert("Self".to_owned());
                self.scopes.push(scope);
                for method in methods { self.statement(method); }
                self.scopes.pop();
            }
            Stmt::Property { ty, getter, setter, instance, .. } => {
                self.ty(ty);
                self.scopes.push(BTreeSet::new());
                if *instance { self.bind("self"); }
                self.block(getter);
                if let Some((name, block)) = setter { self.bind(name); self.block(block); }
                self.scopes.pop();
            }
            Stmt::While { condition, body, .. } => { self.expr(condition); self.block(body); }
            Stmt::WhileLet { clauses, body, .. } => {
                self.scopes.push(BTreeSet::new());
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value);
                            pattern.for_each_binding(|name, _, _| self.bind(name));
                        }
                        crate::ast::IfLetClause::Condition(expr) => self.expr(expr),
                    }
                }
                for stmt in &body.statements { self.statement(stmt); }
                self.scopes.pop();
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Assign { target, value, .. } => { self.expr(target); self.expr(value); }
            Stmt::Expr(expr) => self.expr(expr),
        }
    }

    fn ty(&mut self, ty: &TypeExpr) {
        if let Some(path) = crate::named::type_path(ty) {
            if let Some(parsed) = parse_at_path(&path) {
                self.facts.module_refs.push(parsed);
                return;
            }
        }
        match &ty.kind {
            TypeExprKind::Unit => {}
            TypeExprKind::Named(name) => self.name(name),
            TypeExprKind::Member { object, .. } => {
                if let Some(path) = crate::named::type_path(ty) { self.name(&path); } else { self.ty(object); }
            }
            TypeExprKind::Applied { name, arguments } => {
                if let Some(parsed) = parse_at_path(name) {
                    self.facts.module_refs.push(parsed);
                } else {
                    self.name(name);
                }
                for arg in arguments { self.ty(arg); }
            }
            TypeExprKind::Qualified { owner, protocol } => { self.ty(owner); self.ty(protocol); }
            TypeExprKind::List(ty) | TypeExprKind::Nullable(ty) => self.ty(ty),
            TypeExprKind::Tuple(items) | TypeExprKind::Union(items) => for item in items { self.ty(item); },
            TypeExprKind::Function {
                contexts,
                receiver,
                parameters,
                result,
            } => {
                for ty in contexts { self.ty(ty); }
                if let Some(receiver) = receiver {
                    self.ty(receiver);
                }
                for ty in parameters { self.ty(ty); }
                self.ty(result);
            }
            TypeExprKind::Record(fields) => for field in fields {
                self.ty(&field.ty);
                if let Some(default) = &field.default { self.expr(default); }
            },
        }
    }

    fn expr(&mut self, expr: &Expr) { self.use_expr(expr, None); }

    // Only a result path inherits the target's shallow dependency. The
    // condition and preceding statements are still evaluated by this module.
    fn target(&mut self, expr: &Expr, kind: ShallowTarget) {
        if let Some(path) = module_ref_chain(expr) {
            match kind {
                ShallowTarget::Story => self.facts.shallow_module_refs.push(path),
                ShallowTarget::Ui => self.facts.shallow_ui_refs.push(path),
            }
        } else if let ExprKind::If { condition, then_block, else_block } = &expr.kind {
            self.expr(condition);
            for branch in std::iter::once(then_block).chain(else_block) {
                self.scopes.push(BTreeSet::new());
                for (index, stmt) in branch.statements.iter().enumerate() {
                    if index + 1 == branch.statements.len() && let Stmt::Expr(tail) = stmt {
                        self.target(tail, kind);
                    } else {
                        self.statement(stmt);
                    }
                }
                self.scopes.pop();
            }
        } else if let ExprKind::IfLet { clauses, then_block, else_block } = &expr.kind {
            self.scopes.push(BTreeSet::new());
            for clause in clauses {
                match clause {
                    crate::ast::IfLetClause::Let { pattern, value, .. } => {
                        self.expr(value);
                        pattern.for_each_binding(|name, _, _| self.bind(name));
                    }
                    crate::ast::IfLetClause::Condition(expr) => self.expr(expr),
                }
            }
            for (index, stmt) in then_block.statements.iter().enumerate() {
                if index + 1 == then_block.statements.len() && let Stmt::Expr(tail) = stmt {
                    self.target(tail, kind);
                } else {
                    self.statement(stmt);
                }
            }
            self.scopes.pop();
            if let Some(branch) = else_block {
                self.scopes.push(BTreeSet::new());
                for (index, stmt) in branch.statements.iter().enumerate() {
                    if index + 1 == branch.statements.len() && let Stmt::Expr(tail) = stmt {
                        self.target(tail, kind);
                    } else {
                        self.statement(stmt);
                    }
                }
                self.scopes.pop();
            }
        } else {
            self.expr(expr);
        }
    }

    fn use_expr(&mut self, expr: &Expr, arguments: Option<&[Argument]>) {
        if let Some(parsed) = module_ref_chain(expr) {
            self.facts.module_refs.push(parsed);
            return;
        }
        match &expr.kind {
            ExprKind::ModuleRef { .. } | ExprKind::ModuleValue(_) => {}
            ExprKind::Ident(name) => { self.reference(name, arguments); }
            ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                if let Some(path) = crate::named::expression_path(expr) {
                    for member in path.split('.').skip(1) { insert(&mut self.facts.members, member); }
                    self.reference(&path, arguments);
                } else {
                    insert(&mut self.facts.members, name);
                    self.expr(object);
                }
            }
            ExprKind::TupleIndex { object, .. } => self.expr(object),
            ExprKind::Symbol(name) => insert(&mut self.facts.members, name),
            ExprKind::String { interpolations, env, .. } => {
                for reference in env { self.expr(&reference.value); }
                for value in interpolations { self.expr(value); }
            }
            ExprKind::Call { callee, type_arguments, arguments, trailing_block } => {
                self.use_expr(callee, Some(arguments));
                for ty in type_arguments { self.ty(ty); }
                let callee_path = crate::named::expression_path(callee);
                let is_shallow_target_call = callee_path
                    .as_deref()
                    .is_some_and(|path| path == "story.goto" || path.ends_with(".onExpire"))
                    || matches!(&callee.kind, ExprKind::Member { name, .. } if name == "onExpire");
                let shallow_ui_arg_idx: Option<usize> = if matches!(
                    callee_path.as_deref(),
                    Some("ui.open" | "ui.mount")
                ) || matches!(&callee.kind, ExprKind::Member { name, .. } if name == "allowOverlay")
                {
                    Some(0)
                } else if matches!(callee_path.as_deref(), Some("ui.set" | "ui.withRole")) {
                    Some(1)
                } else {
                    None
                };
                for (idx, arg) in arguments.iter().enumerate() {
                    if idx == 0 && is_shallow_target_call {
                        self.target(&arg.value, ShallowTarget::Story);
                    } else if shallow_ui_arg_idx == Some(idx) {
                        self.target(&arg.value, ShallowTarget::Ui);
                    } else {
                        self.expr(&arg.value);
                    }
                }
                if let Some(block) = trailing_block { self.block(block); }
            }
            ExprKind::Cast { value, ty, .. } => { self.ty(ty); self.expr(value); }
            ExprKind::UnaryMinus(x) | ExprKind::Not(x) | ExprKind::NonNull(x) => self.expr(x),
            ExprKind::Elvis { value, fallback } => { self.expr(value); self.expr(fallback); }
            ExprKind::Binary { left, op, right } => {
                if let Some((_, method)) = crate::intrinsics::binary_protocol(*op) { insert(&mut self.facts.members, method); }
                self.expr(left); self.expr(right);
            }
            ExprKind::Tuple(values) | ExprKind::List(values) => for value in values { self.expr(value); },
            ExprKind::TypedStructLiteral { type_name, fields } => {
                if let Some(parsed) = parse_at_path(type_name) {
                    self.facts.module_refs.push(parsed);
                } else {
                    self.name(type_name);
                }
                for field in fields { self.expr(&field.value); }
            }
            ExprKind::StructLiteral(fields) => for field in fields { self.expr(&field.value); },
            ExprKind::Block(block) => self.block(block),
            ExprKind::Lambda { parameters, body } => {
                self.scopes.push(BTreeSet::new());
                self.parameters(parameters); self.block(body);
                self.scopes.pop();
            }
            ExprKind::If { condition, then_block, else_block } => {
                self.expr(condition); self.block(then_block);
                if let Some(block) = else_block { self.block(block); }
            }
            ExprKind::IfLet { clauses, then_block, else_block } => {
                self.scopes.push(BTreeSet::new());
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value);
                            pattern.for_each_binding(|name, _, _| self.bind(name));
                        }
                        crate::ast::IfLetClause::Condition(expr) => self.expr(expr),
                    }
                }
                for stmt in &then_block.statements { self.statement(stmt); }
                self.scopes.pop();
                if let Some(block) = else_block { self.block(block); }
            }
            ExprKind::When { value, arms } => {
                self.expr(value);
                for arm in arms {
                    if let crate::ast::WhenPattern::Is { ty } = &arm.pattern {
                        self.ty(ty);
                    }
                    let mut scope = BTreeSet::new();
                    arm.for_each_binding(|name, _, _| { scope.insert(name.to_owned()); });
                    self.scopes.push(scope);
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    for stmt in &arm.body.statements { self.statement(stmt); }
                    self.scopes.pop();
                }
            }
            ExprKind::Unit | ExprKind::Null | ExprKind::Ellipsis | ExprKind::Integer(_) | ExprKind::Bool(_)
                | ExprKind::Duration(_) | ExprKind::Number { .. } => {}
        }
    }

    fn reference(&mut self, name: &str, arguments: Option<&[Argument]>) {
        if !self.free(name) { return; }
        insert(&mut self.facts.names, name);
        if name == self.watched || self.watched.rsplit_once('.').is_some_and(|(_, short)| short == name) {
            self.call_argument(name, arguments.and_then(|args| args.first()).map(|a| &a.value));
        }
    }

    fn call_argument(&mut self, name: &str, value: Option<&Expr>) {
        if let Some(
            ExprKind::If { then_block, else_block: Some(other), .. }
            | ExprKind::IfLet { then_block, else_block: Some(other), .. },
        ) = value.map(|v| &v.kind) {
            for branch in [then_block, other] {
                self.call_argument(name, branch.tail_expression());
            }
            return;
        }
        let literal = value.and_then(|expr| match &expr.kind {
            ExprKind::String { value: text, interpolations, .. } if interpolations.is_empty() => Some(text.clone()),
            _ => None,
        });
        self.facts.calls.insert((name.to_owned(), literal));
        self.facts.module_calls.insert((name.to_owned(), value.and_then(module_ref_chain)));
    }
}

fn parse_at_path(path: &str) -> Option<(crate::ast::ModuleAnchor, Vec<String>)> {
    let rest = path.strip_prefix('@')?;
    let mut parts = rest.split('.');
    let first = parts.next()?;
    let (anchor, mut segments) = match first {
        "root" => (crate::ast::ModuleAnchor::Root, Vec::new()),
        "super" => (crate::ast::ModuleAnchor::Super, Vec::new()),
        other => (crate::ast::ModuleAnchor::Local, vec![other.to_owned()]),
    };
    segments.extend(parts.map(str::to_owned));
    Some((anchor, segments))
}

fn module_ref_chain(expr: &Expr) -> Option<(crate::ast::ModuleAnchor, Vec<String>)> {
    let mut tail = Vec::new();
    let mut current = expr;
    loop {
        match &current.kind {
            ExprKind::ModuleRef { anchor, name } => {
                let mut segments = Vec::with_capacity(tail.len() + usize::from(name.is_some()));
                if let Some(name) = name {
                    segments.push(name.clone());
                }
                segments.extend(tail.into_iter().rev());
                return Some((*anchor, segments));
            }
            ExprKind::Member { object, name } => {
                tail.push(name.clone());
                current = object;
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::ModuleAnchor::Local;

    #[test]
    fn conditional_navigation_keeps_all_static_targets_and_shallow_edges() {
        let program = crate::parse_program(r#"
            story.goto(if @config.ready() { let n = @lib.read(); @a } else { @b })
            story.call(if ok { @c } else if later { @d } else { @e })
            ui.open(if ok { @menu.title } else { @menu.pause })
        "#).unwrap();
        let facts = SourceReferences::collect(&program, "story.call").unwrap();
        let path = |name: &str| (Local, name.split('.').map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(facts.module_refs, [path("config.ready"), path("lib.read"), path("c"), path("d"), path("e")]);
        assert_eq!(facts.shallow_module_refs, [path("a"), path("b")]);
        assert_eq!(facts.shallow_ui_refs, [path("menu.title"), path("menu.pause")]);
        assert_eq!(
            facts.module_calls,
            ["c", "d", "e"].map(|target| ("story.call".into(), Some(path(target)))).into(),
        );
    }
}
