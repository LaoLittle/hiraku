//! Bundled bare standard-library namespaces (`std.testing`, etc.).
//!
//! Unlike user modules (which always use the `@` prefix, e.g. `@helpers.math`),
//! built-in standard library modules use bare namespace paths (`std.testing`)
//! consistent with `story.*`, `ui.*`, `profile.*`, and `roles.*`.
use crate::{Block, Expr, ExprKind, IfLetClause, Program, Span, Stmt, hir::LoweringError};
use std::collections::{BTreeMap, BTreeSet};

/// Source code of the bundled HKS core standard library (`std/core.hks`).
pub const CORE_STDLIB_SOURCE: &str = include_str!("std/core.hks");

/// Source code of the bundled HKS testing standard library (`std/testing.hks`).
pub const TESTING_STDLIB_SOURCE: &str = include_str!("std/testing.hks");

pub(crate) const STD_ROOT: &str = "std";
pub(crate) const STD_TESTING_MODULE: &str = "std.testing";

/// Exported members of the bundled `std.testing` module.
pub(crate) const STD_TESTING_EXPORTS: &[&str] = &[
    "fail",
    "assertTrue",
    "assertFalse",
    "assertEquals",
    "assertNotEquals",
    "assertNull",
    "assertNotNull",
    "assertAlmostEquals",
];

pub(crate) fn is_std_folder(path: &str) -> bool {
    path == STD_ROOT
}

pub(crate) fn is_std_module(path: &str) -> bool {
    path == STD_TESTING_MODULE
}

pub(crate) fn std_module_exports(module: &str) -> Option<&'static [&'static str]> {
    match module {
        STD_TESTING_MODULE => Some(STD_TESTING_EXPORTS),
        _ => None,
    }
}

pub(crate) fn std_folder_children(folder: &str) -> Option<&'static [&'static str]> {
    match folder {
        STD_ROOT => Some(&["testing"]),
        _ => None,
    }
}

pub(crate) fn is_std_export(canonical: &str) -> bool {
    let Some(member) = canonical.strip_prefix("std.testing.") else {
        return false;
    };
    STD_TESTING_EXPORTS.contains(&member)
}

/// Returns the parsed `std/testing.hks` program with functions qualified as
/// `std.testing.<name>`, non-exported (module-local when tree-shaken), and
/// enabled for compiler intrinsics.
pub(crate) fn parsed_testing_program() -> &'static Program {
    static TESTING: std::sync::LazyLock<Program> = std::sync::LazyLock::new(|| {
        let mut program = crate::parse_program(TESTING_STDLIB_SOURCE)
            .expect("the bundled script testing library must parse");
        for statement in &mut program.statements {
            if let Stmt::Function {
                name,
                exported,
                compiler_intrinsics,
                ..
            } = statement
            {
                *name = format!("{STD_TESTING_MODULE}.{name}");
                *exported = false;
                *compiler_intrinsics = true;
            }
        }
        program
    });
    &TESTING
}

#[derive(Clone, Debug)]
pub(crate) enum ResolvedStdChain {
    Folder {
        canonical: String,
    },
    Module {
        canonical: String,
    },
    Member {
        canonical: String,
        trailing_members: Vec<String>,
    },
}

/// Resolves a dotted path starting from a built-in std root or module alias.
/// Returns `Ok(chain)` on success or `Err(message)` if the path starts in `std`
/// but names a missing submodule or member.
pub(crate) fn resolve_std_segments(
    base: &str,
    segments: &[&str],
) -> Result<ResolvedStdChain, String> {
    let mut parts: Vec<&str> = Vec::with_capacity(segments.len() + 2);
    if !base.is_empty() {
        parts.extend(base.split('.'));
    }
    parts.extend(segments.iter().copied());
    let full = parts.join(".");
    if is_std_folder(&full) {
        return Ok(ResolvedStdChain::Folder { canonical: full });
    }
    if is_std_module(&full) {
        return Ok(ResolvedStdChain::Module { canonical: full });
    }
    for split in (1..parts.len()).rev() {
        let candidate = parts[..split].join(".");
        if let Some(exports) = std_module_exports(&candidate) {
            let member = parts[split];
            if exports.contains(&member) {
                let trailing_members = parts[split + 1..]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
                return Ok(ResolvedStdChain::Member {
                    canonical: format!("{candidate}.{member}"),
                    trailing_members,
                });
            }
            return Err(format!("module `{candidate}` does not export `{member}`"));
        }
    }
    Err(format!("unknown standard library module `{full}`"))
}

#[derive(Clone, Debug)]
enum StdBinding {
    Module(String),
    Member(String),
}

struct StdRewriter {
    locals: Vec<BTreeSet<String>>,
    bindings: Vec<BTreeMap<String, Option<StdBinding>>>,
    own_decls: BTreeSet<String>,
    errors: Vec<LoweringError>,
}

/// Standalone rewriter for bare built-in stdlib namespaces (`std.testing`) so
/// single-file compilation (`compile_with_manifest`, `lower_to_hir`) supports
/// the exact same `std.testing.*`, `let t = std.testing`, and
/// `let .{ ... } = std.testing` forms as `compile_project`.
pub(crate) fn rewrite_std_modules(program: &mut Program) -> Result<(), Vec<LoweringError>> {
    let mut own_decls = BTreeSet::new();
    for stmt in &program.statements {
        if let Some((name, _)) = crate::named::declaration(stmt) {
            own_decls.insert(name.to_owned());
        }
    }
    let mut rewriter = StdRewriter {
        locals: Vec::new(),
        bindings: Vec::new(),
        own_decls,
        errors: Vec::new(),
    };
    rewriter.push_scope();
    let mut consumed = vec![false; program.statements.len()];
    for (index, stmt) in program.statements.iter().enumerate() {
        if rewriter.try_bind_static(stmt) {
            consumed[index] = true;
        }
    }
    let mut idx = 0usize;
    program.statements.retain(|_| {
        let keep = !consumed[idx];
        idx += 1;
        keep
    });
    for stmt in &mut program.statements {
        rewriter.stmt(stmt);
    }
    rewriter.pop_scope();
    if rewriter.errors.is_empty() {
        Ok(())
    } else {
        Err(rewriter.errors)
    }
}

impl StdRewriter {
    fn push_scope(&mut self) {
        self.locals.push(BTreeSet::new());
        self.bindings.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        self.locals.pop();
        self.bindings.pop();
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().rev().any(|s| s.contains(name))
    }

    fn lookup_binding(&self, name: &str) -> Option<&StdBinding> {
        for frame in self.bindings.iter().rev() {
            if let Some(entry) = frame.get(name) {
                return entry.as_ref();
            }
        }
        None
    }

    fn bind_runtime(&mut self, name: &str) {
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.to_owned());
        }
        if let Some(frame) = self.bindings.last_mut() {
            frame.insert(name.to_owned(), None);
        }
    }

    fn bind_static(&mut self, name: &str, binding: StdBinding) {
        if let Some(frame) = self.bindings.last_mut() {
            frame.insert(name.to_owned(), Some(binding));
        }
    }

    fn error(&mut self, message: String, span: Span) {
        self.errors.push(LoweringError { message, span });
    }

    fn resolve_std_expr(&mut self, expr: &Expr) -> Option<Option<ResolvedStdChain>> {
        let mut tail: Vec<&str> = Vec::new();
        let mut cursor = expr;
        loop {
            match &cursor.kind {
                ExprKind::Ident(name) => {
                    if let Some(StdBinding::Module(base)) = self.lookup_binding(name).cloned() {
                        let segments: Vec<&str> = tail.into_iter().rev().collect();
                        return Some(match resolve_std_segments(&base, &segments) {
                            Ok(chain) => Some(chain),
                            Err(msg) => {
                                self.error(msg, expr.span);
                                None
                            }
                        });
                    }
                    if name == STD_ROOT
                        && !self.is_local(STD_ROOT)
                        && !self.own_decls.contains(STD_ROOT)
                        && self.lookup_binding(STD_ROOT).is_none()
                    {
                        let segments: Vec<&str> = tail.into_iter().rev().collect();
                        return Some(match resolve_std_segments(STD_ROOT, &segments) {
                            Ok(chain) => Some(chain),
                            Err(msg) => {
                                self.error(msg, expr.span);
                                None
                            }
                        });
                    }
                    return None;
                }
                ExprKind::Member { object, name } => {
                    tail.push(name.as_str());
                    cursor = object;
                }
                _ => return None,
            }
        }
    }

    fn try_bind_static(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Let {
                mutable: false,
                name,
                type_annotation: None,
                value,
                ..
            } => {
                let Some(resolved) = self.resolve_std_expr(value) else {
                    return false;
                };
                match resolved {
                    Some(ResolvedStdChain::Folder { canonical })
                    | Some(ResolvedStdChain::Module { canonical }) => {
                        self.bind_static(name, StdBinding::Module(canonical));
                        true
                    }
                    Some(ResolvedStdChain::Member { .. }) => false,
                    None => true,
                }
            }
            Stmt::LetDestructure { names, value, span } => {
                let Some(resolved) = self.resolve_std_expr(value) else {
                    return false;
                };
                let Some(resolved) = resolved else {
                    return true;
                };
                match resolved {
                    ResolvedStdChain::Module { canonical } => {
                        let exports = std_module_exports(&canonical).unwrap_or(&[]);
                        for (member, member_span) in names {
                            if exports.contains(&member.as_str()) {
                                self.bind_static(
                                    member,
                                    StdBinding::Member(format!("{canonical}.{member}")),
                                );
                            } else {
                                self.error(
                                    format!("module `{canonical}` does not export `{member}`"),
                                    *member_span,
                                );
                            }
                        }
                    }
                    ResolvedStdChain::Folder { canonical } => {
                        let children = std_folder_children(&canonical).unwrap_or(&[]);
                        for (child, child_span) in names {
                            if children.contains(&child.as_str()) {
                                self.bind_static(
                                    child,
                                    StdBinding::Module(format!("{canonical}.{child}")),
                                );
                            } else {
                                self.error(
                                    format!(
                                        "standard library namespace `{canonical}` has no module `{child}`"
                                    ),
                                    *child_span,
                                );
                            }
                        }
                    }
                    ResolvedStdChain::Member { canonical, .. } => {
                        self.error(
                            format!(
                                "`{canonical}` is a member, not a module; cannot destructure with `let .{{ ... }}`"
                            ),
                            *span,
                        );
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn block(&mut self, block: &mut Block) {
        self.push_scope();
        let mut consumed = vec![false; block.statements.len()];
        for (index, stmt) in block.statements.iter_mut().enumerate() {
            if self.try_bind_static(stmt) {
                consumed[index] = true;
            } else {
                self.stmt(stmt);
            }
        }
        let mut idx = 0usize;
        block.statements.retain(|_| {
            let keep = !consumed[idx];
            idx += 1;
            keep
        });
        self.pop_scope();
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let { name, value, .. } => {
                self.expr(value);
                self.bind_runtime(name);
            }
            Stmt::LetTuple { pattern, value, .. } => {
                self.expr(value);
                pattern.for_each_binding(|name, _, _| self.bind_runtime(name));
            }
            Stmt::LetDestructure { value, .. } => {
                self.expr(value);
            }
            Stmt::Global { value, .. } => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            Stmt::Function {
                context_parameters,
                parameters,
                body,
                ..
            } => {
                self.push_scope();
                for param in context_parameters.iter_mut().chain(parameters.iter_mut()) {
                    if let Some(default) = &mut param.default {
                        self.expr(default);
                    }
                    self.bind_runtime(&param.name);
                }
                self.block(body);
                self.pop_scope();
            }
            Stmt::Extend { methods, .. } => {
                for method in methods {
                    self.stmt(method);
                }
            }
            Stmt::Property {
                getter,
                setter,
                instance,
                ..
            } => {
                self.push_scope();
                if *instance {
                    self.bind_runtime("self");
                }
                self.block(getter);
                if let Some((name, body)) = setter {
                    self.bind_runtime(name);
                    self.block(body);
                }
                self.pop_scope();
            }
            Stmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Expr(expr) => self.expr(expr),
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                self.push_scope();
                for clause in clauses {
                    match clause {
                        IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value);
                            pattern.for_each_binding(|b, _, _| {
                                self.bind_runtime(b);
                            });
                        }
                        IfLetClause::Condition(expr) => {
                            self.expr(expr);
                        }
                    }
                }
                self.block(body);
                self.pop_scope();
            }
            Stmt::Struct { .. }
            | Stmt::Enum { .. }
            | Stmt::TypeAlias { .. }
            | Stmt::Protocol { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. } => {}
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        if let Some(resolved) = self.resolve_std_expr(expr) {
            match resolved {
                Some(ResolvedStdChain::Member {
                    canonical,
                    trailing_members,
                }) => {
                    let mut value = Expr {
                        kind: ExprKind::Ident(canonical),
                        span: expr.span,
                    };
                    for member in trailing_members {
                        value = Expr {
                            kind: ExprKind::Member {
                                object: Box::new(value),
                                name: member,
                            },
                            span: expr.span,
                        };
                    }
                    *expr = value;
                }
                Some(ResolvedStdChain::Folder { canonical })
                | Some(ResolvedStdChain::Module { canonical }) => {
                    self.error(
                        format!(
                            "`{canonical}` is a standard library module, not a runtime value"
                        ),
                        expr.span,
                    );
                    *expr = Expr {
                        kind: ExprKind::Unit,
                        span: expr.span,
                    };
                }
                None => {
                    *expr = Expr {
                        kind: ExprKind::Unit,
                        span: expr.span,
                    };
                }
            }
            return;
        }
        if let ExprKind::Ident(name) = &expr.kind
            && !self.is_local(name)
            && let Some(StdBinding::Member(canonical)) = self.lookup_binding(name).cloned()
        {
            expr.kind = ExprKind::Ident(canonical);
            return;
        }
        match &mut expr.kind {
            ExprKind::String {
                interpolations,
                env,
                ..
            } => {
                for interp in interpolations {
                    self.expr(interp);
                }
                for reference in env {
                    self.expr(&mut reference.value);
                }
            }
            ExprKind::Member { object, .. }
            | ExprKind::SafeMember { object, .. }
            | ExprKind::TupleIndex { object, .. }
            | ExprKind::UnaryMinus(object)
            | ExprKind::Not(object)
            | ExprKind::NonNull(object) => self.expr(object),
            ExprKind::Cast { value, .. } => self.expr(value),
            ExprKind::Elvis { value, fallback } => {
                self.expr(value);
                self.expr(fallback);
            }
            ExprKind::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            ExprKind::Tuple(values) | ExprKind::List(values) => {
                for value in values {
                    self.expr(value);
                }
            }
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
                for field in fields {
                    self.expr(&mut field.value);
                }
            }
            ExprKind::Call {
                callee,
                arguments,
                trailing_block,
                ..
            } => {
                self.expr(callee);
                for arg in arguments {
                    self.expr(&mut arg.value);
                }
                if let Some(block) = trailing_block {
                    self.block(block);
                }
            }
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                self.expr(condition);
                self.block(then_block);
                if let Some(else_block) = else_block {
                    self.block(else_block);
                }
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                self.push_scope();
                for clause in clauses {
                    match clause {
                        IfLetClause::Let { pattern, value, .. } => {
                            self.expr(value);
                            pattern.for_each_binding(|b, _, _| {
                                self.bind_runtime(b);
                            });
                        }
                        IfLetClause::Condition(expr) => {
                            self.expr(expr);
                        }
                    }
                }
                self.block(then_block);
                self.pop_scope();
                if let Some(else_block) = else_block {
                    self.block(else_block);
                }
            }
            ExprKind::When { value, arms } => {
                self.expr(value);
                for arm in arms {
                    self.push_scope();
                    arm.for_each_binding(|b, _, _| {
                        self.bind_runtime(b);
                    });
                    if let Some(guard) = &mut arm.guard {
                        self.expr(guard);
                    }
                    self.block(&mut arm.body);
                    self.pop_scope();
                }
            }
            ExprKind::Lambda { parameters, body } => {
                self.push_scope();
                for param in parameters {
                    if let Some(default) = &mut param.default {
                        self.expr(default);
                    }
                    self.bind_runtime(&param.name);
                }
                self.block(body);
                self.pop_scope();
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::ModuleRef { .. }
            | ExprKind::ModuleValue(_)
            | ExprKind::Unit
            | ExprKind::Null
            | ExprKind::Ellipsis
            | ExprKind::Ident(_)
            | ExprKind::Symbol(_)
            | ExprKind::Bool(_)
            | ExprKind::Integer(_)
            | ExprKind::Duration(_)
            | ExprKind::Number { .. } => {}
        }
    }
}
