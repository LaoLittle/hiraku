//! Conservative source-level effects for library initialization and domain sharing.
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Block, BuiltinId, BuiltinManifest, CompileError, Expr, ExprKind, FunctionParameter,
    NativeEffect, Program, ScriptType, Stmt, TypeExpr, TypeExprKind,
};

#[derive(Clone, Copy, Default)]
struct Effects {
    forbidden: bool,
    nonneutral: bool,
}

#[derive(Default)]
struct Summary {
    effects: Effects,
    // Deferred bodies affect neutrality, but not initializer execution.
    calls: Vec<(usize, bool)>,
}

struct Function<'a> {
    module: usize,
    exported: bool,
    context_parameters: &'a [FunctionParameter],
    parameters: &'a [FunctionParameter],
    setter_parameter: Option<&'a str>,
    body: &'a Block,
    receiver: Option<String>,
    result: Option<&'a TypeExpr>,
    inferred_result: Option<String>,
    intrinsic: bool,
    hook: bool,
}

#[derive(Clone, Default)]
struct Binding {
    owner: Option<String>,
    // Only fresh, entirely local object graphs may be mutated neutrally.
    owned: bool,
}

type Members = BTreeMap<(String, String), Vec<usize>>;

struct Index<'a> {
    natives: &'a BuiltinManifest,
    core: usize,
    namespaces: &'a [Option<String>],
    dependencies: &'a [Vec<usize>],
    functions: Vec<Function<'a>>,
    names: Vec<BTreeMap<String, usize>>,
    exports: BTreeMap<String, usize>,
    methods: Members,
    getters: Members,
    setters: Members,
    globals: BTreeMap<String, (bool, Binding)>,
    constructors: BTreeSet<String>,
    variants: BTreeSet<String>,
    native_names: BTreeMap<String, BuiltinId>,
}

/// Programs have already had their project namespace references resolved.
/// Fixed points deliberately start optimistic: recursive pure helpers and
/// function-only import cycles remain neutral, while effects propagate through
/// every call/import edge until stable.
#[cfg(test)]
pub(crate) fn analyze(
    programs: &[Program],
    namespaces: &[Option<String>],
    dependencies: &[Vec<usize>],
    natives: &BuiltinManifest,
) -> (Vec<bool>, Vec<(usize, CompileError)>) {
    let require_library_init = namespaces.iter().map(Option::is_some).collect::<Vec<_>>();
    analyze_with_init_requirements(
        programs,
        namespaces,
        dependencies,
        &require_library_init,
        natives,
    )
}

fn ast_type_can_accept_callable(ty: &TypeExpr) -> bool {
    match &ty.kind {
        TypeExprKind::Function { .. } => true,
        TypeExprKind::Nullable(inner) => ast_type_can_accept_callable(inner),
        TypeExprKind::Union(arms) => arms.iter().any(ast_type_can_accept_callable),
        TypeExprKind::Named(name) => !matches!(
            name.as_str(),
            "Bool"
                | "Int"
                | "UInt"
                | "Float"
                | "Duration"
                | "String"
                | "TextTemplate"
                | "Symbol"
                | "Selector"
                | "Module"
                | "Task"
                | "Unit"
                | "Never"
                | "List"
                | "Map"
                | "Set"
        ),
        _ => false,
    }
}

pub(crate) fn analyze_with_init_requirements(
    programs: &[Program],
    namespaces: &[Option<String>],
    dependencies: &[Vec<usize>],
    require_library_init: &[bool],
    natives: &BuiltinManifest,
) -> (Vec<bool>, Vec<(usize, CompileError)>) {
    static CORE: std::sync::LazyLock<Program> = std::sync::LazyLock::new(|| {
        crate::parse_program(include_str!("std/core.hks")).expect("bundled core library parses")
    });
    let mut index = Index {
        natives,
        core: programs.len(),
        namespaces,
        dependencies,
        functions: Vec::new(),
        names: vec![BTreeMap::new(); programs.len() + 1],
        exports: BTreeMap::new(),
        methods: BTreeMap::new(),
        getters: BTreeMap::new(),
        setters: BTreeMap::new(),
        globals: BTreeMap::new(),
        constructors: BTreeSet::new(),
        variants: BTreeSet::new(),
        native_names: natives.callable_name_candidates().collect(),
    };
    index.declarations(programs.len(), &CORE.statements, None);
    index.declarations(
        programs.len(),
        &crate::std_modules::parsed_testing_program().statements,
        None,
    );
    for (module, program) in programs.iter().enumerate() {
        index.declarations(module, &program.statements, None);
    }
    // Resolve receiver types through inferred globals and simple factory
    // functions, without assuming that an unknown receiver is a pure native.
    loop {
        let mut changed = false;
        for (module, program) in programs.iter().enumerate() {
            for statement in &program.statements {
                let (name, value) = match statement {
                    Stmt::Let { name, value, .. } => (name, value),
                    Stmt::Global { name, value: Some(value), .. } => (name, value),
                    _ => continue,
                };
                if index.globals.get(name).is_some_and(|(_, binding)| binding.owner.is_none()) {
                    let scanner = Scanner::new(&index, module);
                    let owner = scanner.committed_owner(scanner.binding(value).owner.as_deref());
                    if owner.is_some() {
                        index.globals.get_mut(name).unwrap().1.owner = owner;
                        changed = true;
                    }
                }
            }
        }
        for id in 0..index.functions.len() {
            let function = &index.functions[id];
            if function.result.is_some() || function.inferred_result.is_some() { continue; }
            let mut scanner = Scanner::new(&index, function.module);
            scanner.parameters(
                function.parameters,
                function.context_parameters,
                function.receiver.as_deref(),
            );
            if let Some(parameter) = function.setter_parameter {
                scanner.bind(parameter.into(), Binding::default());
            }
            scanner.function_body(function);
            let owner = function.body.statements.last().and_then(|statement| match statement {
                Stmt::Expr(value) | Stmt::Return { value: Some(value), .. } =>
                    scanner.binding(value).owner,
                _ => None,
            });
            if owner.is_some() {
                index.functions[id].inferred_result = owner;
                changed = true;
            }
        }
        if !changed { break; }
    }
    let mut summaries = Vec::with_capacity(index.functions.len());
    for function in &index.functions {
        let mut scanner = Scanner::new(&index, function.module);
        scanner.intrinsic = function.intrinsic;
        scanner.inside_hook = function.hook;
        scanner.initializer = false;
        scanner.parameters(
            function.parameters,
            function.context_parameters,
            function.receiver.as_deref(),
        );
        if let Some(parameter) = function.setter_parameter {
            scanner.bind(parameter.into(), Binding::default());
        }
        scanner.function_body(function);
        summaries.push(scanner.summary);
    }
    loop {
        let mut changed = false;
        for i in 0..summaries.len() {
            let mut effects = summaries[i].effects;
            for &(callee, executes) in &summaries[i].calls {
                effects.forbidden |= executes && summaries[callee].effects.forbidden;
                effects.nonneutral |= summaries[callee].effects.nonneutral;
            }
            changed |= effects.forbidden != summaries[i].effects.forbidden
                || effects.nonneutral != summaries[i].effects.nonneutral;
            summaries[i].effects = effects;
        }
        if !changed { break; }
    }
    let mut neutral = vec![false; programs.len()];
    let mut errors = Vec::new();
    for (module, program) in programs.iter().enumerate() {
        if namespaces[module].is_none() { continue; }
        let mut scanner = Scanner::new(&index, module);
        for statement in &program.statements {
            scanner.statement(statement, true);
            let forbidden = scanner.summary.effects.forbidden || scanner.summary.calls.iter()
                .any(|&(callee, executes)| executes && summaries[callee].effects.forbidden);
            if forbidden && require_library_init.get(module).copied().unwrap_or(false) {
                errors.push((module, CompileError {
                    message: "library initializer cannot execute control flow, a suspending native, or an unknown/indirect call (including through script helpers)".into(),
                    span: Some(crate::cst::statement_span(statement)),
                }));
            }
            scanner.summary.effects.forbidden = false;
            for &(callee, _) in &scanner.summary.calls {
                scanner.summary.effects.nonneutral |= summaries[callee].effects.nonneutral;
            }
            scanner.summary.calls.clear();
        }
        neutral[module] = !scanner.summary.effects.nonneutral
            && index.functions.iter().enumerate().all(|(id, function)| {
                function.module != module || !summaries[id].effects.nonneutral
            });
    }
    loop {
        let mut changed = false;
        for module in 0..programs.len() {
            if neutral[module] && dependencies[module].iter().any(|&dependency| !neutral[dependency]) {
                neutral[module] = false;
                changed = true;
            }
        }
        if !changed { break; }
    }
    (neutral, errors)
}

impl<'a> Index<'a> {
    fn declarations(&mut self, module: usize, statements: &'a [Stmt], owner: Option<&str>) {
        for statement in statements {
            match statement {
                Stmt::Function { name, context_parameters, parameters, body, return_type, compiler_intrinsics, attributes, exported, .. } => {
                    let id = self.functions.len();
                    self.functions.push(Function {
                        module, context_parameters, parameters, body, result: return_type.as_ref(), inferred_result: None,
                        exported: *exported,
                        setter_parameter: None,
                        receiver: owner.map(str::to_owned),
                        intrinsic: *compiler_intrinsics || module == self.core,
                        hook: attributes.iter().any(|attribute| attribute.name == "statementCommit"),
                    });
                    if let Some(owner) = owner {
                        self.methods.entry((owner.into(), name.clone())).or_default().push(id);
                        let stem = self.namespaces.get(module).and_then(Option::as_deref)
                            .filter(|namespace| !owner.strip_prefix(namespace)
                                .is_some_and(|suffix| suffix.starts_with('.')))
                            .map_or_else(|| owner.to_owned(), |namespace| format!("{namespace}.__extend#{owner}"));
                        let identity = format!("{stem}::{name}");
                        self.names[module].insert(identity.clone(), id);
                        if *exported { self.exports.insert(identity, id); }
                    } else {
                        self.names[module].insert(name.clone(), id);
                        if *exported || name.contains('.') { self.exports.insert(name.clone(), id); }
                    }
                }
                Stmt::Extend { target, methods, .. } => {
                    if let Some(owner) = type_name(target) {
                        self.declarations(module, methods, Some(&owner));
                    }
                }
                Stmt::Protocol { name, methods, .. } => {
                    self.declarations(module, methods, Some(name));
                }
                Stmt::Property { name, ty, getter, setter, exported, .. } => {
                    let id = self.functions.len();
                    self.functions.push(Function {
                        module, context_parameters: &[], parameters: &[], body: getter, receiver: owner.map(str::to_owned),
                        exported: *exported,
                        result: Some(ty), inferred_result: None, intrinsic: false, hook: false,
                        setter_parameter: None,
                    });
                    if let Some(owner) = owner {
                        self.getters.entry((owner.into(), name.clone())).or_default().push(id);
                    }
                    if let Some((parameter, body)) = setter {
                        if let Some(owner) = owner {
                            self.setters.entry((owner.into(), name.clone())).or_default().push(self.functions.len());
                        }
                        self.functions.push(Function {
                            module, context_parameters: &[], parameters: &[], body, receiver: owner.map(str::to_owned),
                            exported: *exported,
                            result: None, inferred_result: None, intrinsic: false, hook: false,
                            setter_parameter: Some(parameter),
                        });
                    }
                }
                Stmt::Struct { name, .. } | Stmt::TypeAlias { name, .. } => {
                    self.constructors.insert(name.clone());
                }
                Stmt::Enum { name, variants, .. } => {
                    for variant in variants {
                        self.variants.insert(variant.name.clone());
                        self.constructors.insert(format!("{name}.{}", variant.name));
                    }
                }
                Stmt::Global { name, mutable, type_annotation, .. } => {
                    self.globals.insert(name.clone(), (*mutable, Binding {
                        owner: type_annotation.as_ref().and_then(type_name),
                        owned: false,
                    }));
                }
                Stmt::Let { name, mutable, type_annotation, .. } => {
                    self.globals.insert(name.clone(), (*mutable, Binding {
                        owner: type_annotation.as_ref().and_then(type_name),
                        owned: false,
                    }));
                }
                Stmt::LetTuple { mutable, pattern, .. } => {
                    pattern.for_each_binding(|name, pat_mut, _| {
                        self.globals.insert(name.to_owned(), (*mutable || pat_mut, Binding {
                            owner: None,
                            owned: false,
                        }));
                    });
                }
                _ => {}
            }
        }
    }
}

struct Scanner<'a, 'b> {
    index: &'b Index<'a>,
    module: usize,
    scopes: Vec<BTreeMap<String, Binding>>,
    summary: Summary,
    deferred: bool,
    borrowed_scopes: usize,
    intrinsic: bool,
    inside_hook: bool,
    initializer: bool,
}

impl<'a, 'b> Scanner<'a, 'b> {
    fn new(index: &'b Index<'a>, module: usize) -> Self {
        Self { index, module, scopes: vec![BTreeMap::new()], summary: Summary::default(),
            deferred: false, borrowed_scopes: 0, intrinsic: false, inside_hook: false,
            initializer: true }
    }

    fn bind(&mut self, name: String, binding: Binding) {
        self.scopes.last_mut().unwrap().insert(name, binding);
    }

    fn local(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    fn local_is_uncaptured(&self, name: &str) -> bool {
        self.scopes.iter().enumerate().rev()
            .find(|(_, scope)| scope.contains_key(name))
            .is_some_and(|(depth, _)| depth >= self.borrowed_scopes)
    }

    fn parameters(
        &mut self,
        parameters: &[FunctionParameter],
        context_parameters: &[FunctionParameter],
        receiver: Option<&str>,
    ) {
        for parameter in context_parameters.iter().chain(parameters) {
            self.bind(parameter.name.clone(), Binding {
                owner: parameter.ty.as_ref().and_then(type_name), owned: false,
            });
        }
        if let Some(owner) = receiver {
            self.bind("self".into(), Binding { owner: Some(owner.into()), owned: false });
        }
    }

    fn is_with_context_intrinsic(&self, callee: &Expr) -> bool {
        matches!(&callee.kind, ExprKind::Ident(name) if name == "withContext")
            && self.local("withContext").is_none()
            && !self.index.globals.contains_key("withContext")
            && self.function("withContext").is_none()
    }

    fn direct_name(&self, expression: &Expr) -> Option<String> {
        match &expression.kind {
            ExprKind::Ident(name) if self.local(name).is_none()
                && !self.index.globals.contains_key(name) => Some(name.clone()),
            ExprKind::Member { object, name } =>
                Some(format!("{}.{name}", self.direct_name(object)?)),
            _ => None,
        }
    }

    fn member(&self, members: &Members, owner: &str, name: &str) -> Result<Option<usize>, ()> {
        let Some(candidates) = members.get(&(owner.into(), name.into())) else { return Ok(None); };
        // Local declarations (including the compiler-injected core) precede
        // imported extension interfaces, just as they do during HIR lowering.
        for module in [self.module, self.index.core] {
            let mut local = candidates.iter().copied()
                .filter(|&id| self.index.functions[id].module == module);
            if let Some(id) = local.next() {
                return if local.next().is_some() { Err(()) } else { Ok(Some(id)) };
            }
        }
        let mut visible = candidates.iter().copied().filter(|&id| {
            let function = &self.index.functions[id];
            self.module != self.index.core && function.exported
                && (self.index.namespaces[function.module].is_none()
                    || self.index.dependencies[self.module].contains(&function.module))
        });
        let result = visible.next();
        if visible.next().is_some() { Err(()) } else { Ok(result) }
    }

    fn resolved_call(&self, callee: &Expr) -> (Option<usize>, Option<BuiltinId>) {
        if let Some(name) = self.direct_name(callee) {
            if let Some(id) = self.function(&name) { return (Some(id), None); }
            if let Some(&id) = self.index.native_names.get(&name) { return (None, Some(id)); }
        }
        if let ExprKind::Member { object, name } = &callee.kind
            && let Some(owner) = self.binding(object).owner {
            let Ok(function) = self.member(&self.index.methods, &owner, name) else {
                return (None, None);
            };
            return (
                function,
                self.index.natives.resolve_selector(&owner, name)
                    .or_else(|| self.index.native_names.get(&format!("{owner}.{name}")).copied()),
            );
        }
        (None, None)
    }

    fn deferred_body(
        &mut self,
        parameters: &[FunctionParameter],
        context_parameters: &[FunctionParameter],
        body: &Block,
    ) {
        let deferred = self.deferred;
        let initializer = self.initializer;
        self.initializer = false;
        let borrowed_scopes = self.borrowed_scopes;
        self.deferred = true;
        self.borrowed_scopes = self.scopes.len();
        self.scopes.push(BTreeMap::new());
        self.parameters(parameters, context_parameters, None);
        self.statements(&body.statements, false);
        self.scopes.pop();
        self.borrowed_scopes = borrowed_scopes;
        self.deferred = deferred;
        self.initializer = initializer;
    }

    fn unknown(&mut self) {
        self.summary.effects.forbidden |= !self.deferred;
        self.summary.effects.nonneutral = true;
    }

    fn native(&mut self, id: BuiltinId) {
        match self.index.natives.effect(id) {
            Some(NativeEffect::Pure) => {}
            Some(NativeEffect::Query | NativeEffect::Effect | NativeEffect::EventHandler) => {
                self.summary.effects.nonneutral = true;
            }
            Some(NativeEffect::Control) | None => self.unknown(),
        }
    }

    fn call(&mut self, id: usize) {
        self.summary.calls.push((id, !self.deferred));
    }

    fn commit(&mut self, owner: Option<&str>, string_literal: bool) {
        if self.inside_hook || owner.is_none() { return; }
        for id in 0..self.index.functions.len() {
            let function = &self.index.functions[id];
            let visible = function.module == self.module || function.module == self.index.core
                || function.exported && self.module != self.index.core
                    && (self.index.namespaces[function.module].is_none()
                        || self.index.dependencies[self.module].contains(&function.module));
            if visible && function.hook && function.parameters.first()
                .and_then(|parameter| parameter.ty.as_ref()).and_then(type_name)
                .is_some_and(|parameter| owner == Some(parameter.as_str())
                    || string_literal && parameter == "TextTemplate" && owner == Some("String")
                    || parameter == "Tuple" && owner.is_some_and(|o| o.starts_with('('))) {
                self.call(id);
            }
        }
        for &builtin in self.index.natives.statement_commits() {
            let signature = self.index.natives.signature(builtin).expect("registered hook signature");
            if let Some(expected) = signature.receiver.as_ref().or_else(|| signature.parameters.first())
                .and_then(|ty| native_type_name(ty, self.index.natives))
                && (owner == Some(expected.as_str())
                    || expected == "Tuple" && owner.is_some_and(|o| o.starts_with('(')))
            {
                self.native(builtin);
            }
        }
    }

    fn committed_owner(&self, owner: Option<&str>) -> Option<String> {
        if self.inside_hook || owner.is_none() { return owner.map(str::to_owned); }
        for function in &self.index.functions {
            let visible = function.module == self.module || function.module == self.index.core
                || function.exported && self.module != self.index.core
                    && (self.index.namespaces[function.module].is_none()
                        || self.index.dependencies[self.module].contains(&function.module));
            if visible && function.hook && function.parameters.first()
                .and_then(|parameter| parameter.ty.as_ref()).and_then(type_name).as_deref() == owner {
                let result = function.result.and_then(type_name);
                if result.as_deref().is_some_and(|name| name != "Unit") { return result; }
            }
        }
        for &builtin in self.index.natives.statement_commits() {
            let signature = self.index.natives.signature(builtin).expect("registered hook signature");
            if signature.result != ScriptType::Unit
                && signature.receiver.as_ref().or_else(|| signature.parameters.first())
                    .and_then(|ty| native_type_name(ty, self.index.natives)).as_deref() == owner {
                return native_type_name(&signature.result, self.index.natives);
            }
        }
        owner.map(str::to_owned)
    }

    fn function_body(&mut self, function: &Function<'_>) {
        // HIR returns a value-producing function's tail expression directly;
        // only discarded expressions and initialized bindings run commit hooks.
        let value_tail = !function.hook && function.setter_parameter.is_none()
            && function.result.is_none_or(|ty| !matches!(ty.kind, TypeExprKind::Unit)
                && !matches!(&ty.kind, TypeExprKind::Named(name) if name == "Unit" || name == "Never"));
        for (position, statement) in function.body.statements.iter().enumerate() {
            if value_tail && position + 1 == function.body.statements.len()
                && let Stmt::Expr(value) = statement
                && (function.result.is_some()
                    || !matches!(value.kind, ExprKind::If { .. } | ExprKind::IfLet { .. }))
            {
                self.expression(value);
            } else {
                self.statement(statement, false);
            }
        }
    }

    fn function(&self, name: &str) -> Option<usize> {
        if self.local(name).is_some() { return None; }
        self.index.names[self.module].get(name).or_else(|| self.index.exports.get(name))
            .or_else(|| self.index.names[self.index.core].get(name)).copied()
    }

    fn block(&mut self, block: &Block) {
        self.scopes.push(BTreeMap::new());
        self.statements(&block.statements, false);
        self.scopes.pop();
    }

    fn value_block(&mut self, block: &Block) {
        self.scopes.push(BTreeMap::new());
        if let Some((Stmt::Expr(value), preceding)) = block.statements.split_last() {
            self.statements(preceding, false);
            self.expression(value);
        } else {
            self.statements(&block.statements, false);
        }
        self.scopes.pop();
    }

    fn statements(&mut self, statements: &[Stmt], top: bool) {
        for statement in statements { self.statement(statement, top); }
    }

    fn statement(&mut self, statement: &Stmt, top: bool) {
        match statement {
            Stmt::Let { name, mutable, value, type_annotation, .. } => {
                self.expression(value);
                self.summary.effects.nonneutral |= top && *mutable;
                let mut binding = self.binding(value);
                self.commit(binding.owner.as_deref(), false);
                binding.owner = type_annotation.as_ref().and_then(type_name)
                    .or_else(|| self.committed_owner(binding.owner.as_deref()));
                self.bind(name.clone(), binding);
            }
            Stmt::LetTuple { mutable, pattern, value, .. } => {
                self.expression(value);
                let mut any_mut = *mutable;
                pattern.for_each_binding(|_, pat_mut, _| any_mut |= pat_mut);
                self.summary.effects.nonneutral |= top && any_mut;
                let binding = self.binding(value);
                self.commit(binding.owner.as_deref(), false);
                pattern.for_each_binding(|name, _, _| {
                    self.bind(name.to_owned(), Binding::default());
                });
            }
            Stmt::Global { name, mutable, value, .. } => {
                self.summary.effects.nonneutral |= *mutable || !top;
                if let Some(value) = value {
                    self.expression(value);
                    if !name.contains("::static#") {
                        let owner = self.binding(value).owner;
                        self.commit(owner.as_deref(), false);
                    }
                }
            }
            Stmt::Assign { target, value, .. } => {
                if top { self.unknown(); }
                self.expression(target);
                self.expression(value);
                let owner = self.binding(value).owner;
                // Assignment RHSs commit just like declaration initializers.
                if self.committed_owner(owner.as_deref()).as_deref() != owner.as_deref() {
                    self.commit(owner.as_deref(), false);
                }
                let local_assignment = match &target.kind {
                    ExprKind::Ident(name) => self.local_is_uncaptured(name),
                    ExprKind::Member { object, .. } => self.binding(object).owned,
                    _ => false,
                };
                self.summary.effects.nonneutral |= !local_assignment;
                if let ExprKind::Member { object, name } = &target.kind
                    && let Some(owner) = self.binding(object).owner {
                    match self.member(&self.index.setters, &owner, name) {
                        Ok(Some(id)) => self.call(id),
                        Ok(None) => {}
                        Err(()) => self.unknown(),
                    }
                }
                // A branch or loop must not upgrade an alias to fresh ownership.
                if let ExprKind::Ident(name) = &target.kind {
                    let mut binding = self.binding(value);
                    binding.owner = self.committed_owner(binding.owner.as_deref());
                    for scope in self.scopes.iter_mut().rev() {
                        if let Some(previous) = scope.get_mut(name) {
                            previous.owned &= binding.owned;
                            if previous.owner != binding.owner { previous.owner = None; }
                            break;
                        }
                    }
                }
            }
            Stmt::Return { value, .. } => {
                if top || self.initializer { self.unknown(); }
                if let Some(value) = value { self.expression(value); }
            }
            Stmt::Expr(Expr { kind: ExprKind::If { condition, then_block, else_block }, .. }) => {
                if top { self.unknown(); }
                self.expression(condition);
                self.block(then_block);
                if let Some(block) = else_block { self.block(block); }
            }
            Stmt::Expr(Expr { kind: ExprKind::IfLet { clauses, then_block, else_block }, .. }) => {
                if top { self.unknown(); }
                self.scopes.push(BTreeMap::new());
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expression(value);
                            pattern.for_each_binding(|name, _, _| {
                                self.bind(name.to_owned(), Binding::default());
                            });
                        }
                        crate::ast::IfLetClause::Condition(expr) => self.expression(expr),
                    }
                }
                self.statements(&then_block.statements, false);
                self.scopes.pop();
                if let Some(block) = else_block { self.block(block); }
            }
            Stmt::Expr(expression) => {
                self.expression(expression);
                let owner = self.binding(expression).owner;
                self.commit(owner.as_deref(), matches!(expression.kind, ExprKind::String { .. }));
            }
            Stmt::While { condition, body, .. } => {
                if top { self.unknown(); }
                self.expression(condition);
                self.block(body);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                if top { self.unknown(); }
                self.scopes.push(BTreeMap::new());
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expression(value);
                            pattern.for_each_binding(|name, _, _| {
                                self.bind(name.to_owned(), Binding::default());
                            });
                        }
                        crate::ast::IfLetClause::Condition(expr) => self.expression(expr),
                    }
                }
                self.statements(&body.statements, false);
                self.scopes.pop();
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Extend { methods, .. } => {
                // Static constants execute at initialization; method bodies do not.
                for method in methods {
                    if matches!(method, Stmt::Let { .. } | Stmt::Global { .. }) {
                        self.statement(method, top);
                    }
                }
            }
            Stmt::Function { name, context_parameters, parameters, body, .. } if !top => {
                self.deferred_body(parameters, context_parameters, body);
                self.bind(name.clone(), Binding::default());
            }
            Stmt::Function { .. } | Stmt::Property { .. } | Stmt::Protocol { .. }
            | Stmt::Struct { .. } | Stmt::Enum { .. }
            | Stmt::TypeAlias { .. } | Stmt::LetDestructure { .. } => {}
        }
    }

    fn expression(&mut self, expression: &Expr) {
        match &expression.kind {
            ExprKind::Ident(name) => {
                if self.local(name).is_none() {
                    self.summary.effects.nonneutral |= self.index.globals.get(name)
                        .is_some_and(|(mutable, _)| *mutable)
                        || self.index.natives.globals().contains_key(name);
                    if let Some(id) = self.function(name) {
                        self.summary.calls.push((id, false));
                    } else if let Some(&id) = self.index.native_names.get(name) {
                        self.summary.effects.nonneutral |= self.index.natives.effect(id) != Some(NativeEffect::Pure);
                    }
                }
            }
            ExprKind::Call { callee, arguments, trailing_block, .. } => {
                if self.is_with_context_intrinsic(callee)
                    && let Some(block) = trailing_block
                {
                    for argument in arguments {
                        self.expression(&argument.value);
                        let owner = self.binding(&argument.value).owner;
                        self.commit(owner.as_deref(), false);
                    }
                    self.value_block(block);
                    return;
                }
                self.expression(callee);
                for argument in arguments { self.expression(&argument.value); }
                let intrinsic = self.intrinsic && qualified_name(callee).is_some_and(|name| {
                    crate::intrinsics::resolve(&name).is_some()
                        || crate::intrinsics::resolve_binary(&name).is_some()
                        || crate::intrinsics::binary(&name).is_some()
                });
                let (function, native) = self.resolved_call(callee);
                let has_trailing_callable = trailing_block.is_some()
                    || arguments.last().is_some_and(|arg| arg.trailing);
                let total_args = arguments.len() + usize::from(trailing_block.is_some());
                if intrinsic {
                    // Compiler intrinsics are resolved from their canonical
                    // definitions, never from a public callable-name whitelist.
                } else if let Some(id) = function {
                    self.call(id);
                    let ctx_params = self.index.functions[id].context_parameters;
                    let mut override_count = 0usize;
                    for argument in arguments {
                        if let Some(label) = argument.label.as_deref()
                            && ctx_params.iter().any(|p| p.name == label)
                        {
                            override_count += 1;
                            let owner = self.binding(&argument.value).owner;
                            self.commit(owner.as_deref(), false);
                        }
                    }
                    let ordinary_args = total_args.saturating_sub(override_count);
                    let non_self_params: Vec<_> = self.index.functions[id]
                        .parameters
                        .iter()
                        .filter(|p| p.name != "self")
                        .collect();
                    let direct_params = non_self_params.len();
                    let last_accepts_callable = non_self_params
                        .last()
                        .is_some_and(|p| p.ty.as_ref().is_none_or(ast_type_can_accept_callable));
                    if has_trailing_callable
                        && (ordinary_args > direct_params || !last_accepts_callable)
                    {
                        if let Some(owner) = self.binding(expression).owner
                            && let Ok(Some(call_id)) = self.member(&self.index.methods, &owner, "call")
                        {
                            self.call(call_id);
                        } else {
                            self.unknown();
                        }
                    }
                } else if let Some(id) = native {
                    self.native(id);
                    let direct_accepts = self.index.natives.signature(id).is_none_or(|sig| {
                        sig.variadic.is_some() || total_args <= sig.parameters.len()
                    });
                    if has_trailing_callable && !direct_accepts {
                        if let Some(owner) = self.binding(expression).owner
                            && let Ok(Some(call_id)) = self.member(&self.index.methods, &owner, "call")
                        {
                            self.call(call_id);
                        } else {
                            self.unknown();
                        }
                    }
                } else if self.direct_name(callee)
                    .is_some_and(|name| self.index.constructors.contains(&name))
                    || matches!(&callee.kind, ExprKind::Symbol(name) if self.index.variants.contains(name)) {
                    // Nominal/enum construction only evaluates its arguments, unless a trailing
                    // callable invokes `Callable.call` on the constructed value.
                    if has_trailing_callable {
                        if let Some(owner) = self.binding(expression).owner
                            && let Ok(Some(call_id)) = self.member(&self.index.methods, &owner, "call")
                        {
                            self.call(call_id);
                        } else {
                            self.unknown();
                        }
                    }
                } else {
                    self.unknown();
                }
                if let Some(block) = trailing_block {
                    // The block is a callable argument, not executed merely by
                    // constructing it. Dynamic invocation is rejected at its call.
                    self.deferred_body(&[], &[], block);
                }
            }
            ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                self.expression(object);
                if let Some(qname) = self.direct_name(expression) {
                    if let Some(id) = self.function(&qname) {
                        self.summary.calls.push((id, false));
                    } else if let Some(&id) = self.index.native_names.get(&qname) {
                        self.summary.effects.nonneutral |=
                            self.index.natives.effect(id) != Some(NativeEffect::Pure);
                    }
                }
                if let Some(owner) = self.binding(object).owner {
                    match self.member(&self.index.getters, &owner, name) {
                        Ok(Some(id)) => self.call(id),
                        Err(()) => self.unknown(),
                        Ok(None) => {
                            if let Some(owner) = self.index.natives.symbols().find(&owner)
                                && let Some(getter) = self.index.natives.resolve_getter_for(owner, name) {
                                self.native(getter.builtin);
                            }
                        }
                    }
                }
            }
            ExprKind::Lambda { parameters, body } => self.deferred_body(parameters, &[], body),
            ExprKind::UnaryMinus(value) | ExprKind::Not(value) => {
                self.expression(value);
                let method = if matches!(expression.kind, ExprKind::Not(_)) { "not" } else { "negate" };
                if let Some(owner) = self.binding(value).owner
                    && let Ok(Some(id)) = self.member(&self.index.methods, &owner, method) {
                    self.call(id);
                } else { self.unknown(); }
            }
            ExprKind::NonNull(value)
            | ExprKind::Cast { value, .. }
            | ExprKind::TupleIndex { object: value, .. } => self.expression(value),
            ExprKind::Elvis { value, fallback } => {
                self.expression(value);
                self.expression(fallback);
            }
            ExprKind::Binary { left, op, right } => {
                self.expression(left);
                self.expression(right);
                if let Some((_, method)) = crate::intrinsics::binary_protocol(*op) {
                    if let Some(owner) = self.binding(left).owner
                        && let Ok(Some(id)) = self.member(&self.index.methods, &owner, method) {
                        self.call(id);
                    } else if *op == crate::BinaryOp::Colon {
                        if let Some(id) = self.index.natives.resolve_operator(":") { self.native(id); }
                        else { self.unknown(); }
                    }
                    else { self.unknown(); }
                }
            }
            ExprKind::If { condition, then_block, else_block } => {
                self.expression(condition);
                self.value_block(then_block);
                if let Some(block) = else_block { self.value_block(block); }
            }
            ExprKind::IfLet { clauses, then_block, else_block } => {
                self.scopes.push(BTreeMap::new());
                for clause in clauses {
                    match clause {
                        crate::ast::IfLetClause::Let { pattern, value, .. } => {
                            self.expression(value);
                            pattern.for_each_binding(|name, _, _| {
                                self.bind(name.to_owned(), Binding::default());
                            });
                        }
                        crate::ast::IfLetClause::Condition(expr) => self.expression(expr),
                    }
                }
                self.value_block(then_block);
                self.scopes.pop();
                if let Some(block) = else_block { self.value_block(block); }
            }
            ExprKind::When { value, arms } => {
                self.expression(value);
                for arm in arms {
                    self.scopes.push(BTreeMap::new());
                    arm.for_each_binding(|name, _, _| {
                        self.bind(name.to_owned(), Binding::default());
                    });
                    if let Some(guard) = &arm.guard {
                        self.expression(guard);
                    }
                    self.statements(&arm.body.statements, false);
                    self.scopes.pop();
                }
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Tuple(values) | ExprKind::List(values) => {
                for value in values { self.expression(value); }
            }
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
                for field in fields { self.expression(&field.value); }
            }
            ExprKind::String { interpolations, env, .. } => {
                for reference in env { self.expression(&reference.value); }
                for value in interpolations { self.expression(value); }
            }
            ExprKind::Unit | ExprKind::Null | ExprKind::Ellipsis | ExprKind::Symbol(_)
            | ExprKind::Bool(_) | ExprKind::Integer(_) | ExprKind::Duration(_) | ExprKind::Number { .. }
            | ExprKind::ModuleRef { .. } | ExprKind::ModuleValue(_) => {}
        }
    }

    fn binding(&self, expression: &Expr) -> Binding {
        let owner = match &expression.kind {
            ExprKind::Ident(name) => {
                if let Some(binding) = self.local(name) {
                    let mut binding = binding.clone();
                    binding.owned &= self.local_is_uncaptured(name);
                    return binding;
                }
                if let Some((_, binding)) = self.index.globals.get(name) { return binding.clone(); }
                if let Some(ty) = self.index.natives.globals().get(name) { native_type_name(ty, self.index.natives) }
                else { Some(name.clone()) }
            }
            ExprKind::If { then_block, else_block: Some(other), .. }
            | ExprKind::IfLet { then_block, else_block: Some(other), .. } => {
                let tail_owner = |block: &Block| match block.statements.last() {
                    Some(Stmt::Expr(value)) => self.binding(value).owner,
                    _ => None,
                };
                let owner = tail_owner(then_block);
                owner.filter(|name| tail_owner(other).as_ref() == Some(name))
            }
            ExprKind::Cast { ty, mode, .. } => {
                if mode.is_type_test() {
                    Some("Bool".into())
                } else {
                    type_name(ty)
                }
            }
            ExprKind::NonNull(value) => self.binding(value).owner,
            ExprKind::Call { callee, trailing_block, .. } => {
                if self.is_with_context_intrinsic(callee)
                    && let Some(block) = trailing_block
                {
                    match block.statements.last() {
                        Some(Stmt::Expr(value)) => self.binding(value).owner,
                        _ => None,
                    }
                } else {
                    let (function, native) = self.resolved_call(callee);
                    function.and_then(|id| {
                        let function = &self.index.functions[id];
                        function.result.and_then(type_name).or_else(|| function.inferred_result.clone())
                    }).or_else(|| native.and_then(|id| self.index.natives.signature(id))
                        .and_then(|signature| native_type_name(&signature.result, self.index.natives)))
                }
            }
            ExprKind::UnaryMinus(value) => self.binding(value).owner,
            ExprKind::Binary { left, op, right } => {
                let left = self.binding(left).owner;
                let right = self.binding(right).owner;
                duration_result_owner(*op, left.as_deref(), right.as_deref()).or(left)
            }
            ExprKind::Tuple(values) => {
                let items: Option<Vec<String>> = values
                    .iter()
                    .map(|value| self.binding(value).owner)
                    .collect();
                match items {
                    Some(items) => Some(format_tuple_owner(&items)),
                    None => Some("Tuple".into()),
                }
            }
            _ => literal_owner(expression),
        };
        let owned = match &expression.kind {
            ExprKind::Unit | ExprKind::Null | ExprKind::Bool(_) | ExprKind::Integer(_)
            | ExprKind::Duration(_) | ExprKind::Number { .. } | ExprKind::String { .. } | ExprKind::Symbol(_) => true,
            ExprKind::Tuple(values) | ExprKind::List(values) => values.iter().all(|value| self.binding(value).owned),
            ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } =>
                fields.iter().all(|field| self.binding(&field.value).owned),
            ExprKind::Cast { value, mode, .. } => mode.is_type_test() || self.binding(value).owned,
            ExprKind::NonNull(value) => self.binding(value).owned,
            ExprKind::UnaryMinus(value) if owner.as_deref() == Some("Duration") => self.binding(value).owned,
            ExprKind::Binary { left, op, right }
                if duration_result_owner(*op, self.binding(left).owner.as_deref(), self.binding(right).owner.as_deref()).is_some() =>
                self.binding(left).owned && self.binding(right).owned,
            _ => false,
        };
        Binding { owner, owned }
    }
}

fn format_tuple_owner(items: &[String]) -> String {
    match items {
        [] => "Unit".into(),
        [only] => format!("({only},)"),
        many => format!("({})", many.join(", ")),
    }
}

fn type_name(ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Named(name) | TypeExprKind::Applied { name, .. } => Some(name.clone()),
        TypeExprKind::Member { object, name } => Some(format!("{}.{name}", type_name(object)?)),
        TypeExprKind::Nullable(inner) => type_name(inner),
        TypeExprKind::Unit => Some("Unit".into()),
        TypeExprKind::Tuple(items) => {
            let names: Option<Vec<String>> = items.iter().map(type_name).collect();
            Some(names.map_or_else(|| "Tuple".into(), |ns| format_tuple_owner(&ns)))
        }
        _ => None,
    }
}

fn literal_owner(expression: &Expr) -> Option<String> {
    Some(match &expression.kind {
        ExprKind::TypedStructLiteral { type_name, .. } => return Some(type_name.clone()),
        ExprKind::Integer(_) => "Int",
        ExprKind::Duration(_) => "Duration",
        ExprKind::Number { .. } => "Float",
        ExprKind::String { .. } => "String",
        ExprKind::Bool(_) => "Bool",
        ExprKind::Unit => "Unit",
        ExprKind::UnaryMinus(value) => return literal_owner(value),
        ExprKind::Binary { left, op, right } => return duration_result_owner(*op, literal_owner(left).as_deref(), literal_owner(right).as_deref()),
        _ => return None,
    }.into())
}

fn duration_result_owner(op: crate::BinaryOp, left: Option<&str>, right: Option<&str>) -> Option<String> {
    use crate::BinaryOp::*;
    let scalar = |owner| matches!(owner, Some("Int" | "UInt" | "Float"));
    Some(match op {
        Add | Subtract if left == Some("Duration") && right == Some("Duration") => "Duration",
        Multiply if (left == Some("Duration") && scalar(right)) || (scalar(left) && right == Some("Duration")) => "Duration",
        Divide if left == Some("Duration") && right == Some("Duration") => "Float",
        Divide if left == Some("Duration") && scalar(right) => "Duration",
        Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual
            if left == Some("Duration") && right == Some("Duration") => "Bool",
        _ => return None,
    }.into())
}

fn qualified_name(expression: &Expr) -> Option<String> {
    match &expression.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Member { object, name } => Some(format!("{}.{name}", qualified_name(object)?)),
        _ => None,
    }
}

fn native_type_name(ty: &ScriptType, natives: &BuiltinManifest) -> Option<String> {
    match ty {
        ScriptType::Named(name) | ScriptType::Struct { name, .. } | ScriptType::Enum { name, .. } =>
            natives.symbols().resolve(*name).map(str::to_owned),
        ScriptType::Optional(inner) => native_type_name(inner, natives),
        ScriptType::Int => Some("Int".into()),
        ScriptType::UInt => Some("UInt".into()),
        ScriptType::Float => Some("Float".into()),
        ScriptType::Duration => Some("Duration".into()),
        ScriptType::Bool => Some("Bool".into()),
        ScriptType::String => Some("String".into()),
        ScriptType::TextTemplate => Some("TextTemplate".into()),
        ScriptType::Module => Some("Module".into()),
        ScriptType::Unit => Some("Unit".into()),
        ScriptType::Tuple => Some("Tuple".into()),
        ScriptType::TupleOf(items) => {
            let names: Option<Vec<String>> = items
                .iter()
                .map(|item| native_type_name(item, natives))
                .collect();
            Some(names.map_or_else(|| "Tuple".into(), |ns| format_tuple_owner(&ns)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> BuiltinManifest {
        BuiltinManifest::new([("pure", BuiltinId(0)), ("query", BuiltinId(1)),
            ("construct", BuiltinId(2)), ("suspend", BuiltinId(3)), ("unknown", BuiltinId(4)),
            ("onEvent", BuiltinId(5))])
            .with_effects(BTreeMap::from([(BuiltinId(0), NativeEffect::Pure),
                (BuiltinId(1), NativeEffect::Query), (BuiltinId(2), NativeEffect::Effect),
                (BuiltinId(3), NativeEffect::Control), (BuiltinId(5), NativeEffect::EventHandler)]))
    }

    fn library(source: &str) -> (Vec<bool>, Vec<(usize, CompileError)>) {
        analyze(&[crate::parse_program(source).unwrap()], &[Some("library".into())], &[vec![]], &manifest())
    }

    #[test]
    fn initializer_effects_follow_metadata_and_transitive_helpers() {
        for source in ["let value = pure()", "let value = query()", "let value = construct()"] {
            assert!(library(source).1.is_empty(), "{source}");
        }
        for source in ["let value = suspend()", "let value = unknown()",
            "fn outer() { inner() }\nfn inner() { suspend() }\nlet value = outer()",
            "fn indirect(callback) { callback() }\nlet value = indirect(pure)"] {
            assert!(!library(source).1.is_empty(), "{source}");
        }
        assert!(library("fn later() { suspend() }").1.is_empty());
        let constructors = r#"
            struct Builder { identity: Int, name: String }
            fn make(identity: Int, name: String) -> Builder {
                Builder.{ identity: identity, name: name }
            }
            fn create(name: String) -> Builder { make(construct(), name) }
            extend Builder {
                fn alias(self, name: String) -> Builder {
                    onCommit(self)
                    make(construct(), name)
                }
                fn clone(self, name: String) -> Builder { self.alias(name) }
            }
            @:statementCommit
            fn onCommit(value: Builder) { construct() }
        "#;
        for initializer in [
            "global let value: Builder = create(\"first\")",
            "let value = create(\"first\").alias(\"second\").clone(\"third\")",
        ] {
            let (neutral, errors) = library(&format!("{constructors}\n{initializer}"));
            assert!(errors.is_empty(), "{initializer}: {errors:?}");
            assert!(!neutral[0]);
        }
        let control_hook = constructors.replace(
            "fn onCommit(value: Builder) { construct() }",
            "fn onCommit(value: Builder) { suspend() }",
        );
        for initializer in [
            "global let value = create(\"first\")",
            "let value: Builder = create(\"first\")",
            "create(\"first\")",
            "fn discard() -> Unit { create(\"first\") }\nlet value = discard()",
        ] {
            assert!(!library(&format!("{control_hook}\n{initializer}")).1.is_empty(), "{initializer}");
        }
        // Returning a builder is not a discarded statement: only the caller's
        // actual binding/statement may commit it.
        for result in [" -> Builder", ""] {
            let source = format!("{control_hook}\nfn factory(){result} {{ create(\"first\") }}\nfn inspect() -> Int {{ factory().identity }}\nlet value = inspect()");
            assert!(library(&source).1.is_empty(), "{source}");
        }
        let mut symbols = crate::SymbolInterner::new();
        let builder = ScriptType::Named(symbols.intern("NativeBuilder"));
        let operation = ScriptType::Named(symbols.intern("NativeOperation"));
        for effect in [NativeEffect::Pure, NativeEffect::Effect, NativeEffect::Control] {
            let natives = BuiltinManifest::with_selectors(
                BTreeMap::from([("build".into(), BuiltinId(10))]),
                BTreeMap::from([(("NativeBuilder".into(), "commit".into()), BuiltinId(11)),
                    (("NativeOperation".into(), "await".into()), BuiltinId(12))]),
            ).with_type_metadata(symbols.manifest(), BTreeMap::from([
                (BuiltinId(10), crate::FunctionSignature { receiver: None, parameters: vec![], variadic: None, result: builder.clone(), auto_bounds: Vec::new() }),
                (BuiltinId(11), crate::FunctionSignature { receiver: Some(builder.clone()), parameters: vec![], variadic: None, result: operation.clone(), auto_bounds: Vec::new() }),
                (BuiltinId(12), crate::FunctionSignature { receiver: Some(operation.clone()), parameters: vec![], variadic: None, result: ScriptType::Unit, auto_bounds: Vec::new() }),
            ]), vec![]).with_statement_commits(BTreeSet::from([BuiltinId(11)]))
                .with_effects(BTreeMap::from([(BuiltinId(10), NativeEffect::Pure),
                    (BuiltinId(11), effect), (BuiltinId(12), NativeEffect::Control)]));
            let programs = [crate::parse_program("let operation = build()").unwrap()];
            let (neutral, errors) = analyze(&programs, &[Some("library".into())], &[vec![]], &natives);
            assert_eq!(errors.is_empty(), effect != NativeEffect::Control);
            assert_eq!(neutral[0], effect == NativeEffect::Pure);
            let programs = [crate::parse_program("let operation = build()\noperation.await()").unwrap()];
            assert!(!analyze(&programs, &[Some("library".into())], &[vec![]], &natives).1.is_empty(),
                "inferred operations must use the operation method's control effect");
        }
    }

    #[test]
    fn neutrality_inspects_uncalled_bodies_and_alias_mutations() {
        assert!(library("let answer = 42\nfn add(value: Int) { value + 1 }").0[0]);
        assert!(library("fn local() { var result = 1\nresult = 2\nreturn result }").0[0]);
        assert!(library("let text = (1).toString()\nlet optional: Int? = .some(1)").0[0]);
        for source in ["var state = 0", "fn later() { query() }", "fn later() { suspend() }",
            "fn change(value) { let alias = value\nalias.field = 1 }",
            "global var state = 0\nfn change() { state = 1 }"] {
            assert!(!library(source).0[0], "{source}");
        }
    }

    #[test]
    fn dependency_cycles_propagate_only_actual_effects() {
        let programs = [crate::parse_program("fn first() { second() }").unwrap(),
            crate::parse_program("global fn second() { 1 }").unwrap(),
            crate::parse_program("suspend()").unwrap()];
        let namespaces = [Some("first".into()), Some("second".into()), None];
        let dependencies = [vec![1], vec![0], vec![]];
        let (neutral, errors) = analyze(&programs, &namespaces, &dependencies, &manifest());
        assert_eq!(neutral, vec![true, true, false]);
        assert!(errors.is_empty());
        let mut programs = programs;
        programs[1] = crate::parse_program("global fn second() { query() }").unwrap();
        assert_eq!(analyze(&programs, &namespaces, &dependencies, &manifest()).0, vec![false; 3]);
        programs[0] = crate::parse_program("let value = second()").unwrap();
        programs[1] = crate::parse_program("global fn second() { suspend() }").unwrap();
        let (_, errors) = analyze(&programs, &namespaces, &dependencies, &manifest());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, 0);
        let extensions = [
            crate::parse_program("extend Int { global fn custom(self) { 1 } }").unwrap(),
            crate::parse_program("extend Int { global fn custom(self) { suspend() } }\nglobal fn wrapper() { (1).custom() }").unwrap(),
            crate::parse_program("let result = (1).custom()").unwrap(),
        ];
        let namespaces = [Some("pure".into()), Some("control".into()), Some("consumer".into())];
        let (neutral, errors) = analyze(&extensions, &namespaces, &[vec![], vec![], vec![0]], &manifest());
        assert_eq!(neutral, vec![true, false, true]);
        assert!(errors.is_empty());
        for imports in [vec![1], vec![0, 1], vec![]] {
            let (_, errors) = analyze(&extensions, &namespaces, &[vec![], vec![], imports], &manifest());
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].0, 2);
        }
        let mut extensions = extensions;
        extensions[2] = crate::parse_program("let result = wrapper()").unwrap();
        assert_eq!(analyze(&extensions, &namespaces, &[vec![], vec![], vec![1]], &manifest()).1.len(), 1);
    }

    #[test]
    fn initializer_rejects_top_level_flow_and_shadowed_calls() {
        for source in ["if true { pure() }", "while false { pure() }", "return 1",
            "let value = { return 1 }",
            "fn pure() { 1 }\nfn call(pure) { pure() }\nlet value = call(pure)"] {
            assert!(!library(source).1.is_empty(), "{source}");
        }
        assert!(!library("let value = f\"{suspend()}\"").1.is_empty());
        assert!(library("let value = \"${suspend()}\"").1.is_empty());
        let natives = BuiltinManifest::with_selectors(
            BTreeMap::from([("construct".into(), BuiltinId(0))]),
            BTreeMap::from([(("Builder".into(), "step".into()), BuiltinId(1))]),
        ).with_effects(BTreeMap::from([
            (BuiltinId(0), NativeEffect::Effect), (BuiltinId(1), NativeEffect::Effect),
        ]));
        let program = crate::parse_program("let builder: Builder = construct()\nlet result = builder.step()").unwrap();
        assert!(analyze(&[program], &[Some("builders".into())], &[vec![]], &natives).1.is_empty());
    }

    #[test]
    fn deferred_bodies_do_not_suspend_initialization() {
        let (neutral, errors) = library("let callback = { -> suspend() }");
        assert!(!neutral[0]);
        assert!(errors.is_empty());
        let (neutral, errors) = library("let registration = onEvent { suspend() }");
        assert!(!neutral[0]);
        assert!(errors.is_empty());
        assert!(!library("let value = .{ field: 0 }\nlet callback = { -> value.field = 1 }").0[0]);
        assert!(!library("fn outer() { fn inner() { query() }\n1 }").0[0]);
    }
}
